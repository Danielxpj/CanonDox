//! Cola de descargas: estado del lote en curso, velocidad y resultados.
use crate::{
    bus::{Act, Bus},
    fmt,
    gallery::display_path,
    store::Store,
};
use adw::prelude::*;
use canondox_core::{
    FileEntry, FileId,
    download::{Conflict, DownloadOptions, DownloadSummary, FileOutcome},
    session::{Command, Event},
};
use gtk::{gio, glib, pango, subclass::prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Status {
    #[default]
    Waiting,
    /// Fracción hecha, de 0 a 1.
    Active(f64),
    Saved(PathBuf),
    Skipped(String),
    Cancelled,
    Failed(String),
}

mod imp {
    use super::*;

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::QueueItem)]
    pub struct QueueItem {
        pub entry: std::cell::OnceCell<FileEntry>,
        pub status: RefCell<Status>,
        /// Cambia con cada actualización; las filas visibles lo observan.
        #[property(get, set)]
        pub revision: Cell<u32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for QueueItem {
        const NAME: &'static str = "CanondoxQueueItem";
        type Type = super::QueueItem;
    }

    #[glib::derived_properties]
    impl ObjectImpl for QueueItem {}
}

glib::wrapper! {
    pub struct QueueItem(ObjectSubclass<imp::QueueItem>);
}

impl QueueItem {
    fn new(entry: FileEntry) -> Self {
        let this: Self = glib::Object::new();
        let _ = this.imp().entry.set(entry);
        this
    }
    fn entry(&self) -> &FileEntry {
        self.imp()
            .entry
            .get()
            .expect("QueueItem siempre se crea con su archivo")
    }
    fn status(&self) -> Status {
        self.imp().status.borrow().clone()
    }
    fn set_status(&self, status: Status) {
        self.imp().status.replace(status);
        self.set_revision(self.revision().wrapping_add(1));
    }
}

/// Velocidad media de los últimos segundos.
#[derive(Debug, Default)]
pub struct Speed(VecDeque<(Instant, u64)>);

impl Speed {
    const WINDOW: Duration = Duration::from_secs(5);

    pub fn push(&mut self, at: Instant, total: u64) {
        self.0.push_back((at, total));
        while self.0.len() > 2 && self.0.front().is_some_and(|f| at - f.0 > Self::WINDOW) {
            self.0.pop_front();
        }
    }
    pub fn bytes_per_second(&self) -> Option<f64> {
        let (first, last) = (self.0.front()?, self.0.back()?);
        let time = (last.0 - first.0).as_secs_f64();
        (time > 0.3).then(|| last.1.saturating_sub(first.1) as f64 / time)
    }
    pub fn eta(&self, left: u64) -> Option<Duration> {
        let speed = self.bytes_per_second().filter(|s| *s > 1.0)?;
        Duration::try_from_secs_f64(left as f64 / speed).ok()
    }
}

struct Job {
    files: Vec<FileEntry>,
    options: DownloadOptions,
    /// Trae un original para la vista en grande; no aparece en la cola.
    preview: bool,
    finished: usize,
    result: Option<FileOutcome>,
}

/// La sesión también emite lotes propios (descarga automática de fotos nuevas), sin identificarlos:
/// se reconocen por los archivos que mencionan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Batch {
    #[default]
    None,
    /// Comenzó un lote de tantos archivos, aún sin saber de quién es.
    Started(usize),
    Ours,
    Foreign,
}

/// Lote en espera; `custom` indica que sus opciones no vienen del perfil activo.
struct Batched {
    files: Vec<FileEntry>,
    options: DownloadOptions,
    custom: bool,
    /// Archivos por eliminar de la cámara que esperan a este lote.
    deletes: Vec<FileId>,
}

/// Reparte lo que hay que eliminar: lo que espera una descarga se va con el último lote que lo
/// incluye. Devuelve lo que se puede eliminar ya.
fn defer_deletes(pending: &mut VecDeque<Batched>, ids: Vec<FileId>) -> Vec<FileId> {
    ids.into_iter()
        .filter_map(|id| {
            let last = pending
                .iter_mut()
                .rev()
                .find(|batch| batch.files.iter().any(|f| f.id == id));
            match last {
                Some(batch) => {
                    batch.deletes.push(id);
                    None
                }
                None => Some(id),
            }
        })
        .collect()
}

type JobDone = Rc<dyn Fn(&DownloadSummary, &DownloadOptions)>;
type PreviewProgress = Rc<dyn Fn(&FileId, f64)>;
type PreviewDone = Rc<dyn Fn(&FileId, Result<PathBuf, String>)>;

struct Inner {
    root: gtk::Stack,
    bus: Bus,
    active: RefCell<Option<Job>>,
    pending: RefCell<VecDeque<Batched>>,
    store: Store,
    /// Solo interesa la última foto pedida; las anteriores ya no se están mirando.
    pending_preview: RefCell<Option<(FileEntry, DownloadOptions)>>,
    batch: Cell<Batch>,
    cancelled: Cell<bool>,
    error: RefCell<Option<String>>,
    /// Opciones del último lote y si eran propias de él, no del perfil.
    last_options: RefCell<Option<(DownloadOptions, bool)>>,
    speed: RefCell<Speed>,
    bytes: Cell<(u64, u64)>,
    items: gio::ListStore,
    by_id: RefCell<HashMap<FileId, QueueItem>>,
    filter: gtk::CustomFilter,
    only_failed: Rc<Cell<bool>>,
    title: gtk::Label,
    detail: gtk::Label,
    bar: gtk::ProgressBar,
    cancel: gtk::Button,
    retry: gtk::Button,
    open: gtk::Button,
    errors: gtk::ToggleButton,
    on_change: RefCell<Vec<Rc<dyn Fn()>>>,
    on_done: RefCell<Vec<JobDone>>,
    on_preview: RefCell<Option<PreviewDone>>,
    on_preview_progress: RefCell<Option<PreviewProgress>>,
}

#[derive(Clone)]
pub struct Queue(Rc<Inner>);

impl Queue {
    pub fn new(bus: Bus, store: Store) -> Self {
        let items = gio::ListStore::new::<QueueItem>();
        let only_failed = Rc::new(Cell::new(false));
        let flag = only_failed.clone();
        let filter = gtk::CustomFilter::new(move |object| {
            !flag.get()
                || object
                    .downcast_ref::<QueueItem>()
                    .is_some_and(|i| matches!(i.status(), Status::Failed(_)))
        });
        let filtered = gtk::FilterListModel::new(Some(items.clone()), Some(filter.clone()));
        let list = gtk::ListView::builder()
            .model(&gtk::NoSelection::new(Some(filtered)))
            .factory(&row_factory(&bus))
            .css_classes(["cola"])
            .build();

        let title = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["title-3"])
            .build();
        let detail = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label", "numeric"])
            .build();
        let bar = gtk::ProgressBar::new();
        let cancel = gtk::Button::builder()
            .label("Cancelar")
            .valign(gtk::Align::Center)
            .build();
        let retry = gtk::Button::builder()
            .label("Reintentar")
            .tooltip_text("Descargar solo lo que quedó pendiente o falló")
            .css_classes(["suggested-action"])
            .build();
        let errors = gtk::ToggleButton::builder()
            .label("Ver solo errores")
            .css_classes(["flat"])
            .build();
        let open = gtk::Button::builder().label("Abrir la carpeta").build();
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        head.append(&title);
        head.append(&cancel);
        let buttons = adw::WrapBox::builder()
            .child_spacing(8)
            .line_spacing(8)
            .build();
        buttons.append(&retry);
        buttons.append(&open);
        buttons.append(&errors);
        let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
        card.add_css_class("resumen");
        card.append(&head);
        card.append(&bar);
        card.append(&detail);
        card.append(&buttons);
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.append(&card);
        page.append(
            &gtk::ScrolledWindow::builder()
                .child(&list)
                .vexpand(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build(),
        );
        let empty = adw::StatusPage::builder()
            .icon_name("folder-download-symbolic")
            .title("Sin descargas")
            .description("Elige fotos en la galería y pulsa «Descargar».\nAquí verás el avance y el resultado de cada archivo.")
            .css_classes(["compact"])
            .build();
        let root = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .hexpand(true)
            .build();
        root.add_named(&empty, Some("vacio"));
        root.add_named(&page, Some("cola"));

        let this = Self(Rc::new(Inner {
            root,
            bus,
            active: RefCell::default(),
            pending: RefCell::default(),
            store,
            pending_preview: RefCell::default(),
            batch: Cell::default(),
            cancelled: Cell::default(),
            error: RefCell::default(),
            last_options: RefCell::default(),
            speed: RefCell::default(),
            bytes: Cell::default(),
            items,
            by_id: RefCell::default(),
            filter,
            only_failed,
            title,
            detail,
            bar,
            cancel,
            retry,
            open,
            errors,
            on_change: RefCell::default(),
            on_done: RefCell::default(),
            on_preview: RefCell::default(),
            on_preview_progress: RefCell::default(),
        }));
        this.setup();
        this
    }

    fn setup(&self) {
        let weak = Rc::downgrade(&self.0);
        self.0.cancel.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                Queue(inner).cancel();
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.retry.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                Queue(inner).retry();
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.open.connect_clicked(move |_| {
            let Some(inner) = weak.upgrade() else { return };
            let options = inner.last_options.borrow().clone();
            if let Some((options, _)) = options {
                inner.bus.send(Act::OpenPath(options.destination));
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.errors.connect_toggled(move |button| {
            if let Some(inner) = weak.upgrade() {
                inner.only_failed.set(button.is_active());
                inner.filter.changed(gtk::FilterChange::Different);
            }
        });
    }

    pub fn widget(&self) -> &gtk::Stack {
        &self.0.root
    }
    pub fn on_change(&self, f: impl Fn() + 'static) {
        self.0.on_change.borrow_mut().push(Rc::new(f));
    }
    pub fn on_done(&self, f: impl Fn(&DownloadSummary, &DownloadOptions) + 'static) {
        self.0.on_done.borrow_mut().push(Rc::new(f));
    }
    /// `f` recibe la ruta del original pedido con `fetch_preview`, o el motivo del fallo.
    pub fn on_preview(
        &self,
        done: impl Fn(&FileId, Result<PathBuf, String>) + 'static,
        progress: impl Fn(&FileId, f64) + 'static,
    ) {
        self.0.on_preview.replace(Some(Rc::new(done)));
        self.0.on_preview_progress.replace(Some(Rc::new(progress)));
    }

    /// Hay lotes del usuario en curso o en espera.
    pub fn busy(&self) -> bool {
        self.0.active.borrow().as_ref().is_some_and(|j| !j.preview)
            || !self.0.pending.borrow().is_empty()
    }
    /// Archivos que faltan, contando los lotes en espera.
    pub fn remaining(&self) -> usize {
        let active = self
            .0
            .active
            .borrow()
            .as_ref()
            .filter(|j| !j.preview)
            .map_or(0, |j| j.files.len().saturating_sub(j.finished));
        active
            + self
                .0
                .pending
                .borrow()
                .iter()
                .map(|p| p.files.len())
                .sum::<usize>()
    }

    /// Trae un original a `dir` para verlo; los lotes del usuario tienen prioridad.
    pub fn fetch_preview(&self, entry: FileEntry, dir: PathBuf) {
        let options = DownloadOptions {
            destination: dir,
            template: "{name}.{ext}".into(),
            session: String::new(),
            conflict: Conflict::Overwrite,
            skip_downloaded: false,
            verify: false,
            backup: None,
            delete_after: false,
            hook: None,
            record: false,
        };
        self.0.pending_preview.replace(Some((entry, options)));
        self.start_next();
    }

    /// Con `options` = None se usa el perfil activo.
    pub fn enqueue(&self, files: Vec<FileEntry>, options: Option<DownloadOptions>) {
        if files.is_empty() {
            return;
        }
        // Un lote nuevo sobre una cola terminada empieza con la lista limpia.
        if !self.busy() {
            self.0.items.remove_all();
            self.0.by_id.borrow_mut().clear();
            self.0.errors.set_active(false);
        }
        self.show_files(&files);
        self.push(files, options);
    }

    fn push(&self, files: Vec<FileEntry>, options: Option<DownloadOptions>) {
        self.0.pending.borrow_mut().push_back(Batched {
            files,
            deletes: Vec::new(),
            custom: options.is_some(),
            options: options.unwrap_or_else(|| self.0.store.options()),
        });
        self.start_next();
        self.refresh();
    }

    fn show_files(&self, files: &[FileEntry]) {
        let mut fresh = Vec::new();
        for entry in files {
            let known = self.0.by_id.borrow().get(&entry.id).cloned();
            if let Some(item) = known {
                item.set_status(Status::Waiting);
            } else {
                let item = QueueItem::new(entry.clone());
                self.0
                    .by_id
                    .borrow_mut()
                    .insert(entry.id.clone(), item.clone());
                fresh.push(item);
            }
        }
        self.0.items.extend_from_slice(&fresh);
        self.0.filter.changed(gtk::FilterChange::Different);
    }

    fn start_next(&self) {
        let inner = &self.0;
        if inner.active.borrow().is_some() {
            return;
        }
        let next = inner.pending.borrow_mut().pop_front();
        let (files, options, deletes, preview) = match next {
            Some(Batched {
                files,
                options,
                custom,
                deletes,
            }) => {
                inner.speed.replace(Speed::default());
                inner.bytes.set((0, files.iter().map(|f| f.size).sum()));
                inner.last_options.replace(Some((options.clone(), custom)));
                (files, options, deletes, false)
            }
            None => match inner.pending_preview.take() {
                Some((entry, options)) => (vec![entry], options, Vec::new(), true),
                None => return,
            },
        };
        inner.batch.set(Batch::None);
        inner.cancelled.set(false);
        inner.error.take();
        inner.active.replace(Some(Job {
            files: files.clone(),
            options: options.clone(),
            preview,
            finished: 0,
            result: None,
        }));
        inner
            .bus
            .send(Act::Send(Command::Download { files, options }));
        // La sesión conserva en la cámara lo que no llegue a descargarse.
        if !deletes.is_empty() {
            inner.bus.send(Act::Send(Command::Delete(deletes)));
        }
        self.refresh();
    }

    /// Elimina de la cámara; lo que esté en espera de descargarse, solo después de eso.
    pub fn delete(&self, ids: Vec<FileId>) {
        let now = defer_deletes(&mut self.0.pending.borrow_mut(), ids);
        if !now.is_empty() {
            self.0.bus.send(Act::Send(Command::Delete(now)));
        }
    }

    /// Está por descargarse, en curso o en espera.
    pub fn awaits(&self, id: &FileId) -> bool {
        let has = |files: &[FileEntry]| files.iter().any(|f| f.id == *id);
        self.0
            .active
            .borrow()
            .as_ref()
            .is_some_and(|job| !job.preview && has(&job.files))
            || self.0.pending.borrow().iter().any(|b| has(&b.files))
    }

    pub fn cancel(&self) {
        let waiting: Vec<_> = self.0.pending.borrow_mut().drain(..).collect();
        for entry in waiting.iter().flat_map(|w| &w.files) {
            self.set_status(&entry.id, Status::Cancelled);
        }
        if self.busy() {
            self.0.cancelled.set(true);
            self.0.bus.send(Act::Send(Command::CancelDownloads));
            self.0.cancel.set_sensitive(false);
        }
        self.refresh();
    }

    pub fn retry(&self) {
        let failed: Vec<FileEntry> = self
            .0
            .items
            .iter::<QueueItem>()
            .filter_map(Result::ok)
            .filter(|i| matches!(i.status(), Status::Failed(_) | Status::Cancelled))
            .map(|i| i.entry().clone())
            .collect();
        if failed.is_empty() {
            return;
        }
        // Si el lote usó el perfil, se toma el actual: quizá se corrigió la carpeta que fallaba.
        let options = self
            .0
            .last_options
            .borrow()
            .as_ref()
            .filter(|(_, custom)| *custom)
            .map(|(options, _)| options.clone());
        self.0.errors.set_active(false);
        self.show_files(&failed);
        self.push(failed, options);
    }

    fn set_status(&self, id: &FileId, status: Status) {
        let item = self.0.by_id.borrow().get(id).cloned();
        if let Some(item) = item {
            item.set_status(status);
        }
    }

    /// Averigua si el lote en curso de la sesión es el nuestro.
    fn is_ours(&self, file: &FileId) -> bool {
        let inner = &self.0;
        if let Batch::Started(_) | Batch::None = inner.batch.get() {
            let ours = inner
                .active
                .borrow()
                .as_ref()
                .is_some_and(|j| j.files.iter().any(|f| f.id == *file));
            inner
                .batch
                .set(if ours { Batch::Ours } else { Batch::Foreign });
        }
        inner.batch.get() == Batch::Ours
    }

    pub fn handle_event(&self, event: &Event) {
        let inner = &self.0;
        match event {
            Event::DownloadStarted { files, .. } => {
                inner.batch.set(Batch::Started(*files));
                inner.speed.borrow_mut().push(Instant::now(), 0);
            }
            Event::DownloadProgress {
                file,
                file_done,
                file_size,
                total_done,
                total_bytes,
                ..
            } => {
                let fraction = if *file_size == 0 {
                    0.0
                } else {
                    (*file_done as f64 / *file_size as f64).clamp(0.0, 1.0)
                };
                if self.is_ours(file) {
                    if self.previewing() {
                        let listener = inner.on_preview_progress.borrow().clone();
                        if let Some(listener) = listener {
                            listener(file, fraction);
                        }
                        return;
                    }
                    inner.bytes.set((*total_done, *total_bytes));
                    inner.speed.borrow_mut().push(Instant::now(), *total_done);
                }
                self.set_status(file, Status::Active(fraction));
            }
            Event::FileFinished { file, outcome } => {
                if self.is_ours(file)
                    && let Some(job) = &mut *inner.active.borrow_mut()
                {
                    job.finished += 1;
                    job.result = Some(outcome.clone());
                    if job.preview {
                        return;
                    }
                }
                self.finished(file, outcome);
            }
            Event::DownloadFinished(summary) => {
                let batch = inner.batch.replace(Batch::None);
                let ours = match batch {
                    _ if summary.automatic => false,
                    Batch::Ours => true,
                    Batch::Foreign => false,
                    // Rechazado antes de comenzar.
                    Batch::None => true,
                    Batch::Started(n) => inner
                        .active
                        .borrow()
                        .as_ref()
                        .is_some_and(|j| j.files.len() == n),
                };
                if ours {
                    self.job_done(summary);
                }
            }
            Event::Failed { action, message } if action == "Descargar" => {
                inner.error.replace(Some(message.clone()));
            }
            _ => return,
        }
        self.refresh();
    }

    /// La sesión terminó, con o sin aviso: nada de lo pendiente va a llegar.
    pub fn session_lost(&self, reason: Option<&str>) {
        let inner = &self.0;
        let message = reason.unwrap_or("se cerró la conexión");
        self.settle_unfinished(|| Status::Failed(message.to_owned()));
        inner.pending.borrow_mut().clear();
        inner.pending_preview.take();
        let job = inner.active.take();
        if let Some(job) = job.filter(|j| j.preview) {
            self.preview_done(&job);
        }
        inner.batch.set(Batch::None);
        self.refresh();
    }

    /// Sucesos de la vista en grande, que el resto de la interfaz no debe tomar por descargas.
    pub fn is_preview_event(&self, event: &Event) -> bool {
        self.previewing()
            && match event {
                Event::DownloadStarted { files, .. } => *files == 1,
                Event::DownloadProgress { file, .. } | Event::FileFinished { file, .. } => {
                    self.is_ours(file)
                }
                Event::DownloadFinished(_) => self.0.batch.get() != Batch::Foreign,
                _ => false,
            }
    }

    fn previewing(&self) -> bool {
        self.0.active.borrow().as_ref().is_some_and(|j| j.preview)
    }

    fn preview_done(&self, job: &Job) {
        let Some(file) = job.files.first() else {
            return;
        };
        let result = match &job.result {
            Some(FileOutcome::Saved { path }) => Ok(path.clone()),
            Some(FileOutcome::Failed { message }) => Err(message.clone()),
            Some(FileOutcome::Skipped { reason }) => Err(reason.clone()),
            None => Err(self
                .0
                .error
                .take()
                .unwrap_or_else(|| "No se pudo traer la imagen completa".into())),
        };
        let listener = self.0.on_preview.borrow().clone();
        if let Some(listener) = listener {
            listener(&file.id, result);
        }
    }

    fn finished(&self, id: &FileId, outcome: &FileOutcome) {
        let status = match outcome {
            FileOutcome::Saved { path } => Status::Saved(path.clone()),
            FileOutcome::Skipped { reason } => Status::Skipped(reason.clone()),
            FileOutcome::Failed { message } => Status::Failed(message.clone()),
        };
        if !self.0.by_id.borrow().contains_key(id) {
            // Lo trajo la descarga automática de fotos nuevas.
            let entry = FileEntry {
                id: id.clone(),
                kind: canondox_core::FileKind::from_name(&id.name),
                size: 0,
                modified: None,
                width: None,
                height: None,
            };
            self.show_files(&[entry]);
        }
        self.set_status(id, status);
    }

    /// Da un desenlace a lo que quedó sin terminar.
    fn settle_unfinished(&self, status: impl Fn() -> Status) {
        for item in self.0.items.iter::<QueueItem>().filter_map(Result::ok) {
            if matches!(item.status(), Status::Waiting | Status::Active(_)) {
                item.set_status(status());
            }
        }
    }

    fn job_done(&self, summary: &DownloadSummary) {
        let Some(job) = self.0.active.take() else {
            return;
        };
        if job.preview {
            self.preview_done(&job);
            self.start_next();
            return;
        }
        let error = self.0.error.take();
        for entry in &job.files {
            let item = self.0.by_id.borrow().get(&entry.id).cloned();
            if let Some(item) = item
                && matches!(item.status(), Status::Waiting | Status::Active(_))
            {
                // La sesión marca como cancelado también el lote que un error detuvo.
                item.set_status(if self.0.cancelled.get() {
                    Status::Cancelled
                } else {
                    Status::Failed(error.clone().unwrap_or_else(|| {
                        "Sin descargar: el lote se detuvo por un error anterior".into()
                    }))
                });
            }
        }
        self.0.filter.changed(gtk::FilterChange::Different);
        let listeners = self.0.on_done.borrow().clone();
        for listener in listeners {
            listener(summary, &job.options);
        }
        self.start_next();
    }

    pub fn refresh(&self) {
        let inner = &self.0;
        let (mut saved, mut skipped, mut failed, mut cancelled) = (0, 0, 0, 0);
        for item in inner.items.iter::<QueueItem>().filter_map(Result::ok) {
            match &*item.imp().status.borrow() {
                Status::Saved(_) => saved += 1,
                Status::Skipped(_) => skipped += 1,
                Status::Failed(_) => failed += 1,
                Status::Cancelled => cancelled += 1,
                _ => {}
            }
        }
        let active = inner.active.borrow();
        inner
            .root
            .set_visible_child_name(if inner.items.n_items() == 0 {
                "vacio"
            } else {
                "cola"
            });
        let running = active.as_ref().is_some_and(|j| !j.preview);
        inner.bar.set_visible(running);
        inner.cancel.set_visible(self.busy());
        if !self.busy() {
            inner.cancel.set_sensitive(true);
        }
        inner
            .retry
            .set_visible(!self.busy() && failed + cancelled > 0);
        inner.retry.set_label(if failed == 0 {
            "Reanudar"
        } else {
            "Reintentar"
        });
        inner.errors.set_visible(failed > 0);
        inner.open.set_visible(!running && saved > 0);
        if let Some(job) = active.as_ref().filter(|j| !j.preview) {
            let (done, total) = inner.bytes.get();
            let n = (job.finished + 1).min(job.files.len());
            inner.title.set_label(&format!(
                "Descargando {} de {}",
                fmt::count(n),
                fmt::count(job.files.len())
            ));
            inner.bar.set_fraction(if total == 0 {
                0.0
            } else {
                (done as f64 / total as f64).clamp(0.0, 1.0)
            });
            let mut parts = vec![format!("{} de {}", fmt::size(done), fmt::size(total))];
            let speed = inner.speed.borrow();
            if let Some(rate) = speed.bytes_per_second() {
                parts.push(format!("{}/s", fmt::size(rate as u64)));
            }
            if let Some(eta) = speed.eta(total.saturating_sub(done)) {
                parts.push(format!("quedan {}", fmt::duration(eta)));
            }
            let waiting = inner.pending.borrow().len();
            if waiting > 0 {
                parts.push(match waiting {
                    1 => "1 lote en espera".into(),
                    n => format!("{n} lotes en espera"),
                });
            }
            inner.detail.set_label(&parts.join(" · "));
        } else if !inner.pending.borrow().is_empty() {
            inner.title.set_label("En espera");
            inner
                .detail
                .set_label("Comenzará cuando la cámara termine lo que está haciendo.");
        } else {
            inner.title.set_label(match (saved, failed) {
                _ if cancelled > 0 => "Descarga cancelada",
                (_, 0) if saved > 0 => "Descarga completa",
                (0, 0) => "No se guardó nada nuevo",
                (0, _) => "La descarga falló",
                _ => "Descarga completa con errores",
            });
            let mut parts = vec![match saved {
                1 => "1 guardado".to_owned(),
                n => format!("{} guardados", fmt::count(n)),
            }];
            if skipped > 0 {
                parts.push(format!("{} omitidos", fmt::count(skipped)));
            }
            if cancelled > 0 {
                parts.push(format!("{} sin descargar", fmt::count(cancelled)));
            }
            if failed > 0 {
                parts.push(format!("{} con error", fmt::count(failed)));
            }
            if let Some((options, _)) = &*inner.last_options.borrow() {
                parts.push(display_path(&options.destination));
            }
            inner.detail.set_label(&parts.join(" · "));
        }
        drop(active);
        let listeners = inner.on_change.borrow().clone();
        for listener in listeners {
            listener();
        }
    }
}

struct Row {
    icon: gtk::Image,
    name: gtk::Label,
    detail: gtk::Label,
    bar: gtk::ProgressBar,
    reveal: gtk::Button,
    item: RefCell<Option<(QueueItem, glib::SignalHandlerId)>>,
}

impl Row {
    fn show(&self, item: &QueueItem) {
        let entry = item.entry();
        self.name.set_label(&entry.id.name);
        let status = item.status();
        let (icon, class, detail) = match &status {
            Status::Waiting => (
                "content-loading-symbolic",
                "dim-label",
                fmt::size(entry.size),
            ),
            Status::Active(f) => (
                "folder-download-symbolic",
                "accent",
                format!("{} %", (f * 100.0) as u32),
            ),
            Status::Saved(path) => ("object-select-symbolic", "success", display_path(path)),
            Status::Skipped(reason) => ("media-seek-forward-symbolic", "dim-label", reason.clone()),
            Status::Cancelled => ("process-stop-symbolic", "dim-label", "Cancelado".into()),
            Status::Failed(message) => ("dialog-warning-symbolic", "error", message.clone()),
        };
        self.icon.set_icon_name(Some(icon));
        self.icon.set_css_classes(&[class]);
        self.detail.set_label(&detail);
        self.detail.set_tooltip_text(Some(&detail));
        self.detail
            .set_ellipsize(if matches!(status, Status::Saved(_)) {
                pango::EllipsizeMode::Middle
            } else {
                pango::EllipsizeMode::End
            });
        self.bar.set_visible(matches!(status, Status::Active(_)));
        if let Status::Active(f) = status {
            self.bar.set_fraction(f);
        }
        self.reveal.set_visible(matches!(status, Status::Saved(_)));
    }
}

fn row_factory(bus: &Bus) -> gtk::SignalListItemFactory {
    // Los widgets de cada celda se guardan aparte para no recorrer sus hijos en cada cambio.
    let rows: Rc<RefCell<HashMap<gtk::ListItem, Rc<Row>>>> = Rc::default();
    let factory = gtk::SignalListItemFactory::new();
    let (map, bus) = (rows.clone(), bus.clone());
    factory.connect_setup(move |_, object| {
        let Some(cell) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let row = Rc::new(Row {
            icon: gtk::Image::new(),
            name: gtk::Label::builder().xalign(0.0).build(),
            detail: gtk::Label::builder()
                .xalign(0.0)
                .css_classes(["caption", "dim-label", "numeric"])
                .build(),
            bar: gtk::ProgressBar::builder()
                .valign(gtk::Align::Center)
                .build(),
            reveal: gtk::Button::builder()
                .icon_name("folder-open-symbolic")
                .tooltip_text("Mostrar en la carpeta")
                .valign(gtk::Align::Center)
                .css_classes(["flat", "circular"])
                .build(),
            item: RefCell::default(),
        });
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&row.name);
        text.append(&row.detail);
        text.append(&row.bar);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(&row.icon);
        line.append(&text);
        line.append(&row.reveal);
        cell.set_child(Some(&line));
        cell.set_activatable(false);
        let (weak, bus) = (Rc::downgrade(&row), bus.clone());
        row.reveal.connect_clicked(move |_| {
            let status = weak
                .upgrade()
                .and_then(|r| r.item.borrow().as_ref().map(|i| i.0.status()));
            if let Some(Status::Saved(path)) = status {
                bus.send(Act::RevealPath(path));
            }
        });
        map.borrow_mut().insert(cell.clone(), row);
    });
    let map = rows.clone();
    factory.connect_bind(move |_, object| {
        let Some(cell) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let (Some(row), Some(item)) = (
            map.borrow().get(cell).cloned(),
            cell.item().and_downcast::<QueueItem>(),
        ) else {
            return;
        };
        row.show(&item);
        let weak = Rc::downgrade(&row);
        let handler = item.connect_revision_notify(move |item| {
            if let Some(row) = weak.upgrade() {
                row.show(item);
            }
        });
        row.item.replace(Some((item, handler)));
    });
    let map = rows.clone();
    factory.connect_unbind(move |_, object| {
        let row = object
            .downcast_ref::<gtk::ListItem>()
            .and_then(|c| map.borrow().get(c).cloned());
        if let Some((item, handler)) = row.and_then(|r| r.item.take()) {
            item.disconnect(handler);
        }
    });
    factory.connect_teardown(move |_, object| {
        if let Some(cell) = object.downcast_ref::<gtk::ListItem>() {
            rows.borrow_mut().remove(cell);
        }
    });
    factory
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletes_wait_for_their_batch() {
        let entry = |name: &str| FileEntry {
            id: FileId {
                folder: "/DCIM".into(),
                name: name.into(),
            },
            kind: canondox_core::FileKind::Jpeg,
            size: 1,
            modified: None,
            width: None,
            height: None,
        };
        let batch = |names: &[&str]| Batched {
            files: names.iter().map(|n| entry(n)).collect(),
            options: DownloadOptions::default(),
            custom: false,
            deletes: Vec::new(),
        };
        let mut pending = VecDeque::from([batch(&["a", "b"]), batch(&["b", "c"])]);
        let ids = ["a", "b", "z"].map(|n| entry(n).id).to_vec();
        let now = defer_deletes(&mut pending, ids);
        let names = |ids: &[FileId]| ids.iter().map(|i| i.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&now), ["z"]);
        assert_eq!(names(&pending[0].deletes), ["a"]);
        assert_eq!(names(&pending[1].deletes), ["b"]);
    }

    #[test]
    fn speed_and_eta() {
        let start = Instant::now();
        let mut speed = Speed::default();
        assert_eq!(speed.bytes_per_second(), None);
        for s in 0..20u64 {
            speed.push(start + Duration::from_secs(s), s * 1000);
        }
        assert_eq!(speed.bytes_per_second(), Some(1000.0));
        assert_eq!(speed.eta(5000), Some(Duration::from_secs(5)));
        assert!(speed.0.len() < 10);
    }
}
