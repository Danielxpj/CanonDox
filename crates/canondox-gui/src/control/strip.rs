//! Tira con las últimas capturas. Une en una sola miniatura el RAW y el JPEG de la misma toma.
use adw::prelude::*;
use canondox_core::{
    FileEntry, FileId, FileKind,
    download::FileOutcome,
    session::{Command, Event, Session},
};
use gtk::{gdk, gio, glib};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

const LIMIT: usize = 40;
const WIDTH: i32 = 102;
const HEIGHT: i32 = 68;

struct File {
    id: FileId,
    entry: Option<FileEntry>,
    saved: Option<PathBuf>,
}

struct Shot {
    folder: String,
    stem: String,
    button: gtk::Button,
    picture: gtk::Picture,
    waiting: gtk::Widget,
    kinds: gtk::Label,
    saved: gtk::Image,
    files: RefCell<Vec<File>>,
    /// Archivos cuya miniatura ya falló.
    failed: RefCell<Vec<FileId>>,
}

type Callback<T> = RefCell<Option<Box<dyn Fn(T)>>>;

pub struct CaptureStrip {
    pub root: gtk::Stack,
    list: gtk::Box,
    scroll: gtk::ScrolledWindow,
    shots: RefCell<Vec<Rc<Shot>>>,
    session: RefCell<Option<Session>>,
    on_download: Callback<Vec<FileEntry>>,
    on_delete: Callback<Vec<FileId>>,
    on_error: Callback<String>,
}

impl CaptureStrip {
    pub fn new() -> Rc<Self> {
        let list = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let scroll = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .child(&list)
            .build();
        let empty = gtk::Label::builder()
            .label("Las fotos que tomes aparecerán aquí")
            .css_classes(["dim-label"])
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let root = gtk::Stack::builder()
            .height_request(HEIGHT + 4)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        root.add_named(&empty, Some("empty"));
        root.add_named(&scroll, Some("list"));
        Rc::new(Self {
            root,
            list,
            scroll,
            shots: RefCell::default(),
            session: RefCell::default(),
            on_download: RefCell::default(),
            on_delete: RefCell::default(),
            on_error: RefCell::default(),
        })
    }

    pub fn connect_download(&self, f: impl Fn(Vec<FileEntry>) + 'static) {
        self.on_download.replace(Some(Box::new(f)));
    }

    pub fn connect_delete(&self, f: impl Fn(Vec<FileId>) + 'static) {
        self.on_delete.replace(Some(Box::new(f)));
    }

    pub fn connect_error(&self, f: impl Fn(String) + 'static) {
        self.on_error.replace(Some(Box::new(f)));
    }

    pub fn set_session(&self, session: Option<Session>) {
        self.session.replace(session);
        self.shots.borrow_mut().clear();
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.root.set_visible_child_name("empty");
    }

    pub fn handle_event(self: &Rc<Self>, event: &Event) {
        match event {
            Event::Captured(id) => self.add(id, None),
            Event::FileAdded(entry) => self.add(&entry.id, Some(entry)),
            Event::FileDeleted(id) => self.remove(id),
            Event::Thumbnail { id, data } => {
                if let Some(shot) = self.find(id) {
                    decode(shot, data.clone());
                }
            }
            Event::ThumbnailFailed(id) => {
                if let Some(shot) = self.find(id) {
                    shot.failed.borrow_mut().push(id.clone());
                    self.request_thumbnail(&shot);
                }
            }
            Event::FileFinished {
                file,
                outcome: FileOutcome::Saved { path },
            } => {
                if let Some(shot) = self.find(file) {
                    for f in shot.files.borrow_mut().iter_mut() {
                        if f.id == *file {
                            f.saved = Some(path.clone());
                        }
                    }
                    shot.refresh();
                }
            }
            _ => {}
        }
    }

    fn find(&self, id: &FileId) -> Option<Rc<Shot>> {
        self.shots
            .borrow()
            .iter()
            .find(|s| s.files.borrow().iter().any(|f| f.id == *id))
            .cloned()
    }

    fn add(self: &Rc<Self>, id: &FileId, entry: Option<&FileEntry>) {
        let stem = stem(&id.name);
        let existing = self
            .shots
            .borrow()
            .iter()
            .find(|s| s.folder == id.folder && s.stem == stem)
            .cloned();
        let shot = existing.unwrap_or_else(|| self.insert(id, stem));
        let is_new = {
            let mut files = shot.files.borrow_mut();
            match files.iter_mut().find(|f| f.id == *id) {
                Some(file) => {
                    if let Some(entry) = entry {
                        file.entry = Some(entry.clone());
                    }
                    false
                }
                None => {
                    files.push(File {
                        id: id.clone(),
                        entry: entry.cloned(),
                        saved: None,
                    });
                    true
                }
            }
        };
        shot.refresh();
        if is_new && shot.picture.paintable().is_none() {
            self.request_thumbnail(&shot);
        }
    }

    fn insert(self: &Rc<Self>, id: &FileId, stem: &str) -> Rc<Shot> {
        let shot = Rc::new(Shot::new(&id.folder, stem));
        let (strip, weak) = (Rc::downgrade(self), Rc::downgrade(&shot));
        shot.button.connect_clicked(move |_| {
            if let (Some(strip), Some(shot)) = (strip.upgrade(), weak.upgrade()) {
                strip.show_details(&shot);
            }
        });
        self.list.prepend(&shot.button);
        let mut shots = self.shots.borrow_mut();
        shots.insert(0, shot.clone());
        let keep = LIMIT.min(shots.len());
        for old in shots.drain(keep..) {
            self.list.remove(&old.button);
        }
        self.root.set_visible_child_name("list");
        self.scroll.hadjustment().set_value(0.0);
        shot
    }

    fn remove(&self, id: &FileId) {
        let Some(shot) = self.find(id) else { return };
        shot.files.borrow_mut().retain(|f| f.id != *id);
        if !shot.files.borrow().is_empty() {
            shot.refresh();
            return;
        }
        self.list.remove(&shot.button);
        let mut shots = self.shots.borrow_mut();
        shots.retain(|s| !Rc::ptr_eq(s, &shot));
        if shots.is_empty() {
            self.root.set_visible_child_name("empty");
        }
    }

    /// Pide la del archivo más liviano que no haya fallado; el JPEG responde antes que el RAW.
    fn request_thumbnail(&self, shot: &Shot) {
        let candidate = {
            let (files, failed) = (shot.files.borrow(), shot.failed.borrow());
            files
                .iter()
                .filter(|f| !failed.contains(&f.id))
                .min_by_key(|f| FileKind::from_name(&f.id.name) != FileKind::Jpeg)
                .map(|f| f.id.clone())
        };
        if let (Some(id), Some(session)) = (candidate, self.session.borrow().as_ref()) {
            session.send(Command::Thumbnail(id));
        }
    }

    fn show_details(self: &Rc<Self>, shot: &Rc<Shot>) {
        let popover = gtk::Popover::builder()
            .position(gtk::PositionType::Top)
            .build();
        popover.set_parent(&shot.button);
        popover.connect_closed(|p| {
            // Tras cerrar, para que los botones alcancen a procesar su propio clic.
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .width_request(280)
            .build();
        if let Some(image) = shot.picture.paintable() {
            content.append(
                &gtk::Picture::builder()
                    .paintable(&image)
                    .height_request(180)
                    .css_classes(["cx-stage"])
                    .build(),
            );
        }
        let files = shot.files.borrow();
        let grid = gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(4)
            .build();
        for (i, file) in files.iter().enumerate() {
            let name = gtk::Label::builder()
                .label(&file.id.name)
                .css_classes(["heading"])
                .xalign(0.0)
                .hexpand(true)
                .build();
            let size = file
                .entry
                .as_ref()
                .map_or_else(String::new, |e| glib::format_size(e.size).to_string());
            let detail = if file.saved.is_some() {
                format!("{size} · descargada")
            } else {
                size
            };
            grid.attach(&name, 0, i as i32, 1, 1);
            grid.attach(
                &gtk::Label::builder()
                    .label(detail.trim_start_matches(" · "))
                    .css_classes(["dim-label"])
                    .build(),
                1,
                i as i32,
                1,
                1,
            );
        }
        content.append(&grid);

        let buttons = gtk::Box::builder().spacing(6).homogeneous(true).build();
        let saved = files.iter().find_map(|f| f.saved.clone());
        let entries: Vec<FileEntry> = files.iter().filter_map(|f| f.entry.clone()).collect();
        let action = |label: &str, class: &str| {
            let button = gtk::Button::with_label(label);
            if !class.is_empty() {
                button.add_css_class(class);
            }
            buttons.append(&button);
            button
        };
        if let Some(path) = saved {
            let (strip, popover) = (Rc::downgrade(self), popover.downgrade());
            action("Abrir", "suggested-action").connect_clicked(move |button| {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                let window = button.root().and_downcast::<gtk::Window>();
                let strip = strip.clone();
                gtk::FileLauncher::new(Some(&gio::File::for_path(&path))).launch(
                    window.as_ref(),
                    gio::Cancellable::NONE,
                    move |result| {
                        if let (Err(e), Some(strip)) = (result, strip.upgrade()) {
                            strip.report(format!("No se pudo abrir la foto: {e}"));
                        }
                    },
                );
            });
        } else {
            let button = action("Descargar", "suggested-action");
            button.set_sensitive(!entries.is_empty());
            let (strip, popover) = (Rc::downgrade(self), popover.downgrade());
            button.connect_clicked(move |_| {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                if let Some(strip) = strip.upgrade()
                    && let Some(f) = strip.on_download.borrow().as_ref()
                {
                    f(entries.clone());
                }
            });
        }
        let ids: Vec<FileId> = files.iter().map(|f| f.id.clone()).collect();
        let (strip, weak) = (Rc::downgrade(self), popover.downgrade());
        action("Eliminar…", "").connect_clicked(move |_| {
            if let Some(popover) = weak.upgrade() {
                popover.popdown();
            }
            if let Some(strip) = strip.upgrade() {
                strip.confirm_delete(ids.clone());
            }
        });
        content.append(&buttons);
        popover.set_child(Some(&content));
        popover.popup();
    }

    #[cfg(test)]
    pub fn has_picture(&self) -> bool {
        let shots = self.shots.borrow();
        shots.iter().any(|s| s.picture.paintable().is_some())
    }

    fn report(&self, message: String) {
        if let Some(f) = self.on_error.borrow().as_ref() {
            f(message);
        }
    }

    fn confirm_delete(self: &Rc<Self>, ids: Vec<FileId>) {
        let names: Vec<&str> = ids.iter().map(|i| i.name.as_str()).collect();
        let dialog = adw::AlertDialog::builder()
            .heading("¿Eliminar de la cámara?")
            .body(format!(
                "Se borrará {} de la tarjeta. No se puede deshacer.",
                names.join(" y ")
            ))
            .default_response("cancel")
            .close_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "Cancelar"), ("delete", "Eliminar")]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        let strip = Rc::downgrade(self);
        dialog.connect_response(Some("delete"), move |_, _| {
            if let Some(strip) = strip.upgrade()
                && let Some(f) = strip.on_delete.borrow().as_ref()
            {
                f(ids.clone());
            }
        });
        dialog.present(Some(&self.root));
    }
}

impl Shot {
    fn new(folder: &str, stem: &str) -> Self {
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .can_shrink(true)
            .build();
        let waiting = adw::Spinner::new();
        waiting.set_halign(gtk::Align::Center);
        waiting.set_valign(gtk::Align::Center);
        waiting.set_size_request(20, 20);
        let kinds = gtk::Label::builder()
            .css_classes(["cx-shot-tag"])
            .halign(gtk::Align::Start)
            .valign(gtk::Align::End)
            .build();
        let saved = gtk::Image::builder()
            .icon_name("folder-download-symbolic")
            .pixel_size(12)
            .css_classes(["cx-shot-tag"])
            .halign(gtk::Align::End)
            .valign(gtk::Align::End)
            .tooltip_text("Descargada")
            .visible(false)
            .build();
        let overlay = gtk::Overlay::builder()
            // La foto va superpuesta para que su tamaño natural no cambie el de la tira.
            .child(&gtk::Box::new(gtk::Orientation::Horizontal, 0))
            .width_request(WIDTH)
            .height_request(HEIGHT)
            .overflow(gtk::Overflow::Hidden)
            .build();
        overlay.add_overlay(&picture);
        overlay.add_overlay(&waiting);
        overlay.add_overlay(&kinds);
        overlay.add_overlay(&saved);
        let button = gtk::Button::builder()
            .child(&overlay)
            .css_classes(["flat", "cx-shot"])
            .overflow(gtk::Overflow::Hidden)
            .valign(gtk::Align::Center)
            .tooltip_text(stem)
            .build();
        Self {
            folder: folder.into(),
            stem: stem.into(),
            button,
            picture,
            waiting: waiting.upcast(),
            kinds,
            saved,
            files: RefCell::default(),
            failed: RefCell::default(),
        }
    }

    fn refresh(&self) {
        let files = self.files.borrow();
        let mut kinds: Vec<&str> = files.iter().map(|f| kind_tag(&f.id.name)).collect();
        kinds.sort_unstable();
        kinds.dedup();
        self.kinds.set_label(&kinds.join("+"));
        self.saved
            .set_visible(!files.is_empty() && files.iter().all(|f| f.saved.is_some()));
    }
}

/// Las miniaturas también se decodifican fuera del hilo de la interfaz.
fn decode(shot: Rc<Shot>, data: Vec<u8>) {
    glib::spawn_future_local(async move {
        let texture =
            gio::spawn_blocking(move || gdk::Texture::from_bytes(&glib::Bytes::from_owned(data)))
                .await;
        match texture {
            Ok(Ok(texture)) => shot.picture.set_paintable(Some(&texture)),
            Ok(Err(e)) => tracing::debug!("miniatura no válida: {e}"),
            Err(_) => tracing::warn!("falló la decodificación de una miniatura"),
        }
        shot.waiting.set_visible(false);
    });
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

fn kind_tag(name: &str) -> &'static str {
    match FileKind::from_name(name) {
        FileKind::Jpeg => "JPG",
        FileKind::Heif => "HEIF",
        FileKind::Raw => "RAW",
        FileKind::Video => "VIDEO",
        FileKind::Audio => "AUDIO",
        FileKind::Other => "OTRO",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_by_stem() {
        assert_eq!(stem("IMG_0001.CR3"), stem("IMG_0001.JPG"));
        assert_eq!(stem("sin_extension"), "sin_extension");
        assert_eq!(kind_tag("IMG_0001.CR3"), "RAW");
    }
}
