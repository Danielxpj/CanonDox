//! Vista en grande: zoom, anterior/siguiente y datos de la toma.
use crate::{
    bus::{Act, Bus},
    exif_info, fmt,
    gallery::display_path,
    imaging,
    item::PhotoItem,
    thumbs::Thumbs,
    zoom::ZoomView,
};
use adw::prelude::*;
use canondox_core::{
    FileId, FileKind,
    session::{Command, Event},
};
use gtk::{gio, glib};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

/// Pausa antes de pedir el original, para no bajar cada foto al pasar rápido.
const DWELL: Duration = Duration::from_millis(280);

type Shortcut = fn(&Viewer);

struct Inner {
    page: adw::NavigationPage,
    split: adw::OverlaySplitView,
    title: adw::WindowTitle,
    bus: Bus,
    thumbs: Thumbs,
    model: gio::ListModel,
    current: RefCell<Option<PhotoItem>>,
    position: Cell<u32>,
    /// Original ya visible; una miniatura tardía no debe taparlo.
    full: Cell<bool>,
    orientation: Cell<Option<u8>>,
    turn: Cell<u64>,
    view: ZoomView,
    note: gtk::Label,
    progress: gtk::ProgressBar,
    zoom_label: gtk::Button,
    previous: gtk::Button,
    next: gtk::Button,
    delete: gtk::Button,
    play: gtk::Button,
    shot: adw::PreferencesGroup,
    shot_rows: RefCell<Vec<adw::ActionRow>>,
    file: adw::PreferencesGroup,
    file_rows: RefCell<Vec<adw::ActionRow>>,
}

#[derive(Clone)]
pub struct Viewer(Rc<Inner>);

fn button(icon: &str, tip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tip)
        .build()
}

impl Viewer {
    pub fn new(bus: Bus, thumbs: Thumbs, model: gio::ListModel) -> Self {
        let view = ZoomView::default();
        let previous = button("go-previous-symbolic", "Anterior (←)");
        previous.set_css_classes(&["osd", "circular"]);
        previous.set_halign(gtk::Align::Start);
        previous.set_valign(gtk::Align::Center);
        previous.set_margin_start(12);
        let next = button("go-next-symbolic", "Siguiente (→)");
        next.set_css_classes(&["osd", "circular"]);
        next.set_halign(gtk::Align::End);
        next.set_valign(gtk::Align::Center);
        next.set_margin_end(12);

        let note = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build();
        let play = gtk::Button::builder()
            .label("Abrir la copia local")
            .halign(gtk::Align::Center)
            .visible(false)
            .build();
        let progress = gtk::ProgressBar::builder()
            .width_request(180)
            .visible(false)
            .build();
        let status = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .css_classes(["osd", "nota"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::End)
            .margin_bottom(18)
            .build();
        status.append(&note);
        status.append(&progress);
        status.append(&play);
        note.bind_property("visible", &status, "visible")
            .sync_create()
            .build();
        note.set_visible(false);

        let overlay = gtk::Overlay::builder()
            .child(&view)
            .css_classes(["visor"])
            .build();
        for widget in [
            previous.upcast_ref::<gtk::Widget>(),
            next.upcast_ref(),
            status.upcast_ref(),
        ] {
            overlay.add_overlay(widget);
        }

        let shot = adw::PreferencesGroup::builder().title("Toma").build();
        let file = adw::PreferencesGroup::builder().title("Archivo").build();
        let info = gtk::Box::new(gtk::Orientation::Vertical, 18);
        info.add_css_class("ficha-foto");
        info.append(&shot);
        info.append(&file);
        let split = adw::OverlaySplitView::builder()
            .content(&overlay)
            .sidebar(
                &gtk::ScrolledWindow::builder()
                    .child(&info)
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .build(),
            )
            .sidebar_position(gtk::PackType::End)
            .min_sidebar_width(270.0)
            .max_sidebar_width(330.0)
            .build();

        let title = adw::WindowTitle::new("", "");
        let header = adw::HeaderBar::builder().title_widget(&title).build();
        let out = button("zoom-out-symbolic", "Alejar (−)");
        let zoom_label = gtk::Button::builder()
            .label("100 %")
            .tooltip_text("Alternar entre ajustar y tamaño real")
            .css_classes(["flat", "numeric"])
            .width_request(72)
            .build();
        let zoom_in = button("zoom-in-symbolic", "Acercar (+)");
        header.pack_start(&out);
        header.pack_start(&zoom_label);
        header.pack_start(&zoom_in);
        let info_button = gtk::ToggleButton::builder()
            .icon_name("help-about-symbolic")
            .tooltip_text("Datos de la toma (I)")
            .build();
        info_button
            .bind_property("active", &split, "show-sidebar")
            .bidirectional()
            .sync_create()
            .build();
        info_button.set_active(true);
        let download = button("folder-download-symbolic", "Descargar (D)");
        let delete = button("user-trash-symbolic", "Eliminar de la cámara (Supr)");
        header.pack_end(&info_button);
        header.pack_end(&delete);
        header.pack_end(&download);

        let toolbar = adw::ToolbarView::builder().content(&split).build();
        toolbar.add_top_bar(&header);
        let page = adw::NavigationPage::builder()
            .tag("visor")
            .title("Vista en grande")
            .child(&toolbar)
            .build();

        let this = Self(Rc::new(Inner {
            page,
            split,
            title,
            bus,
            thumbs,
            model,
            current: RefCell::default(),
            position: Cell::new(0),
            full: Cell::new(false),
            orientation: Cell::new(None),
            turn: Cell::new(0),
            view,
            note,
            progress,
            zoom_label,
            previous,
            next,
            delete,
            play,
            shot,
            shot_rows: RefCell::default(),
            file,
            file_rows: RefCell::default(),
        }));
        this.connect(&out, &zoom_in, &download);
        this
    }

    pub fn page(&self) -> &adw::NavigationPage {
        &self.0.page
    }
    pub fn split(&self) -> &adw::OverlaySplitView {
        &self.0.split
    }

    fn on_click(&self, button: &gtk::Button, run: fn(&Viewer)) {
        let weak = Rc::downgrade(&self.0);
        button.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                run(&Viewer(inner));
            }
        });
    }

    fn connect(&self, out: &gtk::Button, zoom_in: &gtk::Button, download: &gtk::Button) {
        self.on_click(out, |v| v.0.view.zoom_by(1.0 / 1.25, None));
        self.on_click(zoom_in, |v| v.0.view.zoom_by(1.25, None));
        self.on_click(&self.0.zoom_label, Self::toggle_zoom);
        self.on_click(&self.0.previous, |v| v.step(-1));
        self.on_click(&self.0.next, |v| v.step(1));
        self.on_click(download, Self::download);
        self.on_click(&self.0.delete, Self::delete);
        self.on_click(&self.0.play, |v| {
            if let Some(path) = v.current().and_then(|i| i.local()) {
                v.0.bus.send(Act::OpenPath(path));
            }
        });
        let label = self.0.zoom_label.clone();
        self.0
            .view
            .connect_scale(move |scale| label.set_label(&format!("{:.0} %", scale * 100.0)));

        let keys = gtk::ShortcutController::new();
        // Flechas y letras deben ganar al desplazamiento de foco entre botones.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let actions: [(&str, Shortcut); 10] = [
            ("Left|Page_Up", |v| v.step(-1)),
            ("Right|Page_Down|space", |v| v.step(1)),
            ("plus|equal|KP_Add", |v| v.0.view.zoom_by(1.25, None)),
            ("minus|KP_Subtract", |v| v.0.view.zoom_by(0.8, None)),
            ("0|KP_0", |v| v.0.view.fit()),
            ("1|KP_1", |v| v.0.view.zoom_to(1.0, None)),
            ("d|<Control>d", Self::download),
            ("Delete", Self::delete),
            ("i|F9", |v| {
                v.0.split.set_show_sidebar(!v.0.split.shows_sidebar());
            }),
            ("Home", |v| v.go_to(0)),
        ];
        for (trigger, run) in actions {
            let weak = Rc::downgrade(&self.0);
            keys.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string(trigger),
                Some(gtk::CallbackAction::new(move |_, _| {
                    if let Some(inner) = weak.upgrade() {
                        run(&Viewer(inner));
                    }
                    glib::Propagation::Stop
                })),
            ));
        }
        self.0.page.add_controller(keys);

        let viewer = Rc::downgrade(&self.0);
        self.0.thumbs.on_ready(move |id, texture| {
            if let (Some(inner), Some(texture)) = (viewer.upgrade(), texture)
                && !inner.full.get()
                && inner
                    .current
                    .borrow()
                    .as_ref()
                    .is_some_and(|i| i.id() == id)
            {
                inner.view.set_texture(Some(texture), false);
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.page.connect_hidden(move |_| {
            if let Some(inner) = weak.upgrade() {
                // Un original de 24 MP ocupa ~70 MB; no hay por qué retenerlo.
                inner.turn.set(inner.turn.get() + 1);
                inner.view.set_texture(None, false);
                inner.full.set(false);
                inner.current.take();
            }
        });
    }

    fn current(&self) -> Option<PhotoItem> {
        self.0.current.borrow().clone()
    }

    fn toggle_zoom(&self) {
        if (self.0.view.effective_scale() - 1.0).abs() < 0.001 {
            self.0.view.fit();
        } else {
            self.0.view.zoom_to(1.0, None);
        }
    }

    fn download(&self) {
        if let Some(item) = self.current() {
            self.0.bus.send(Act::Download {
                files: with_pair(&item).iter().map(|i| i.entry().clone()).collect(),
                options: None,
            });
        }
    }

    fn delete(&self) {
        if let Some(item) = self.current().filter(|_| self.0.delete.is_sensitive()) {
            self.0.bus.send(Act::Delete(with_pair(&item)));
        }
    }

    pub fn set_can_delete(&self, can: bool) {
        self.0.delete.set_sensitive(can);
    }

    fn step(&self, by: i32) {
        let count = self.0.model.n_items();
        let Some(target) = self.0.position.get().checked_add_signed(by) else {
            return;
        };
        if target < count {
            self.go_to(target);
        }
    }

    fn go_to(&self, position: u32) {
        if let Some(item) = self.0.model.item(position).and_downcast::<PhotoItem>() {
            self.show(&item);
        }
    }

    pub fn show(&self, item: &PhotoItem) {
        let inner = &self.0;
        let turn = inner.turn.get() + 1;
        inner.turn.set(turn);
        inner.current.replace(Some(item.clone()));
        inner.full.set(false);
        inner.orientation.set(None);
        self.sync_position();
        inner.note.set_visible(false);
        inner.progress.set_visible(false);
        inner.play.set_visible(false);

        let entry = item.entry();
        inner.title.set_title(&entry.id.name);
        inner
            .view
            .set_texture(inner.thumbs.request(entry).as_ref(), false);
        inner.view.grab_focus();
        self.fill_file(item);
        if matches!(entry.kind, FileKind::Jpeg | FileKind::Heif | FileKind::Raw) {
            self.fill_shot(&[("Leyendo…", String::new())]);
            inner.bus.send(Act::Send(Command::Exif(entry.id.clone())));
        } else {
            self.fill_shot(&[]);
        }
        inner.shot.set_visible(!inner.shot_rows.borrow().is_empty());

        let weak = Rc::downgrade(inner);
        let item = item.clone();
        glib::timeout_add_local_once(DWELL, move || {
            if let Some(inner) = weak.upgrade().filter(|i| i.turn.get() == turn) {
                Viewer(inner).load_original(&item);
            }
        });
    }

    fn sync_position(&self) {
        let inner = &self.0;
        let Some(item) = self.current() else { return };
        let total = inner.model.n_items();
        let position =
            (0..total).find(|i| inner.model.item(*i).as_ref() == Some(item.upcast_ref()));
        if let Some(position) = position {
            inner.position.set(position);
        }
        let position = inner.position.get();
        inner.previous.set_visible(position > 0);
        inner.next.set_visible(position + 1 < total);
        inner.title.set_subtitle(&format!(
            "{} de {}",
            fmt::count(position as usize + 1),
            fmt::count(total as usize)
        ));
    }

    /// Elige la mejor fuente: copia local, JPEG hermano, o el propio archivo en la cámara.
    fn load_original(&self, item: &PhotoItem) {
        let source = match item.kind() {
            FileKind::Raw => item
                .sibling()
                .filter(|s| s.kind() == FileKind::Jpeg)
                .unwrap_or_else(|| item.clone()),
            _ => item.clone(),
        };
        if !matches!(source.kind(), FileKind::Jpeg | FileKind::Raw) {
            self.0.play.set_visible(item.local().is_some());
            self.say(match source.kind() {
                FileKind::Video if item.local().is_some() => "Ya tienes este video en el equipo.",
                FileKind::Video => "Descarga el video para reproducirlo.",
                FileKind::Heif => "HEIF: solo se muestra la miniatura de la cámara.",
                _ => "Este tipo de archivo no tiene vista previa.",
            });
            return;
        }
        if let Some(path) = source.local().filter(|p| p.is_file()) {
            self.load_file(item.id().clone(), path, false);
            return;
        }
        self.say("Trayendo la imagen completa…");
        self.0.progress.set_fraction(0.0);
        self.0.progress.set_visible(true);
        self.0.bus.send(Act::FetchOriginal(source.entry().clone()));
    }

    fn say(&self, text: &str) {
        self.0.note.set_label(text);
        self.0.note.set_visible(true);
    }

    /// ¿El original de `source` sirve para lo que se está mirando?
    fn wants(&self, source: &FileId) -> Option<FileId> {
        let item = self.current()?;
        let matches = item.id() == source
            || (item.kind() == FileKind::Raw && item.sibling().is_some_and(|s| s.id() == source));
        matches.then(|| item.id().clone())
    }

    pub fn exif_failed(&self) {
        self.fill_shot(&[("Sin datos", "La cámara no los informó".into())]);
    }

    pub fn fetch_progress(&self, source: &FileId, fraction: f64) {
        if self.wants(source).is_some() {
            self.0.progress.set_fraction(fraction.clamp(0.0, 1.0));
        }
    }

    /// Llegó el original a la caché; se borra apenas se lee.
    pub fn fetched(&self, source: &FileId, path: PathBuf) {
        match self.wants(source) {
            Some(shown) => self.load_file(shown, path, true),
            None => {
                gio::spawn_blocking(move || std::fs::remove_file(path));
            }
        }
    }

    pub fn fetch_failed(&self, source: &FileId, message: &str) {
        if self.wants(source).is_some() {
            self.0.progress.set_visible(false);
            self.say(message);
        }
    }

    fn load_file(&self, shown: FileId, path: PathBuf, temporary: bool) {
        let weak = Rc::downgrade(&self.0);
        let orientation = self.0.orientation.get();
        glib::spawn_future_local(async move {
            let pixels = gio::spawn_blocking(move || {
                let data = std::fs::read(&path).ok();
                if temporary && let Err(e) = std::fs::remove_file(&path) {
                    tracing::warn!("quedó un temporal en {}: {e}", path.display());
                }
                let data = data?;
                imaging::decode(&data, None, orientation)
                    .or_else(|| imaging::decode(imaging::embedded_jpeg(&data)?, None, orientation))
            })
            .await
            .ok()
            .flatten();
            let Some(inner) = weak.upgrade() else { return };
            if inner.current.borrow().as_ref().map(|i| i.id()) != Some(&shown) {
                return;
            }
            inner.progress.set_visible(false);
            let viewer = Viewer(inner);
            match pixels {
                Some(pixels) => {
                    viewer.0.full.set(true);
                    viewer.0.note.set_visible(false);
                    viewer
                        .0
                        .view
                        .set_texture(Some(&pixels.into_texture()), false);
                }
                None => viewer.say("No se pudo interpretar la imagen; se muestra la miniatura."),
            }
        });
    }

    fn fill(
        group: &adw::PreferencesGroup,
        store: &RefCell<Vec<adw::ActionRow>>,
        rows: &[(&str, String)],
    ) {
        for old in store.take() {
            group.remove(&old);
        }
        let fresh: Vec<adw::ActionRow> = rows
            .iter()
            .map(|(label, value)| {
                let row = adw::ActionRow::builder()
                    .title(*label)
                    .css_classes(["property"])
                    .subtitle(glib::markup_escape_text(value))
                    .subtitle_selectable(true)
                    .build();
                group.add(&row);
                row
            })
            .collect();
        store.replace(fresh);
    }

    fn fill_shot(&self, rows: &[(&str, String)]) {
        Self::fill(&self.0.shot, &self.0.shot_rows, rows);
    }

    fn fill_file(&self, item: &PhotoItem) {
        let entry = item.entry();
        let mut rows = vec![("Nombre", entry.id.name.clone())];
        if let Some(when) = entry.modified {
            rows.push(("Fecha", fmt::date_time(when)));
        }
        rows.push(("Tipo", fmt::kind(entry.kind).to_owned()));
        rows.push(("Tamaño", fmt::size(entry.size)));
        if let (Some(w), Some(h)) = (entry.width, entry.height) {
            let mp = f64::from(w) * f64::from(h) / 1e6;
            rows.push((
                "Dimensiones",
                format!("{w} × {h} · {} MP", fmt::decimal(mp, 1)),
            ));
        }
        if let Some(sibling) = item.sibling() {
            rows.push(("Pareja", sibling.id().name.clone()));
        }
        rows.push(("Carpeta en la cámara", entry.id.folder.clone()));
        rows.push((
            "En este equipo",
            item.local()
                .as_deref()
                .map_or("Sin descargar".into(), display_path),
        ));
        Self::fill(&self.0.file, &self.0.file_rows, &rows);
    }

    /// Algo cambió en la galería (borrados, descargas): actualiza posición y ficha.
    pub fn gallery_changed(&self) {
        if let Some(item) = self.current() {
            self.sync_position();
            self.fill_file(&item);
        }
    }

    pub fn handle_event(&self, event: &Event) {
        let Some(item) = self.current() else { return };
        match event {
            Event::Exif { id, data } if id == item.id() => {
                let (weak, data, id) = (Rc::downgrade(&self.0), data.clone(), id.clone());
                glib::spawn_future_local(async move {
                    let info = gio::spawn_blocking(move || exif_info::parse(data))
                        .await
                        .ok()
                        .flatten();
                    let Some(inner) = weak.upgrade() else { return };
                    if inner.current.borrow().as_ref().map(|i| i.id()) != Some(&id) {
                        return;
                    }
                    inner
                        .orientation
                        .set(info.as_ref().and_then(|i| i.orientation));
                    match info.filter(|i| !i.rows.is_empty()) {
                        Some(info) => Viewer(inner).fill_shot(&info.rows),
                        None => Viewer(inner).exif_failed(),
                    }
                });
            }
            Event::FileDeleted(id) if id == item.id() => {
                // El modelo ya no lo contiene: el siguiente ocupa su posición.
                let count = self.0.model.n_items();
                if count == 0 {
                    self.0.current.take();
                    let _ = self.0.page.activate_action("navigation.pop", None);
                } else {
                    self.go_to(self.0.position.get().min(count - 1));
                }
            }
            _ => {}
        }
    }
}

fn with_pair(item: &PhotoItem) -> Vec<PhotoItem> {
    let mut items = vec![item.clone()];
    if item.grouped() {
        items.extend(item.sibling());
    }
    items
}
