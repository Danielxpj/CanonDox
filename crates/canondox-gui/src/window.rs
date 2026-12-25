//! Ventana principal: conexión con la cámara, reparto de sucesos y navegación.
use crate::{
    APP_ID,
    bus::{Act, Bus},
    camera_menu::CameraMenu,
    config_page::ConfigPage,
    connection::{Detection, Detector, device_node},
    control::ControlPage,
    dialogs::{self, Busy},
    downloads::{Downloads, choose_folder},
    fmt,
    gallery::{Gallery, display_path},
    item::PhotoItem,
    prefs,
    store::Store,
    thumbs::Thumbs,
    viewer::Viewer,
};
use adw::prelude::*;
use canondox_core::{
    CameraDescriptor, CameraInfo, Error,
    download::{DownloadOptions, DownloadSummary, FileOutcome},
    gphoto, mock,
    session::{Command, Event, Session},
};
use gtk::{gio, glib};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

/// Una conexión que dura menos que esto cuenta como fallida para no reconectar sin fin.
const STABLE: Duration = Duration::from_secs(10);
const MAX_RETRIES: u32 = 2;
/// Cuánto se espera sin ventana a que la cámara se cierre antes de explicar la demora.
const CLOSE_PATIENCE: Duration = Duration::from_secs(4);

/// Lo que muestra la ventana cuando no hay cámara abierta.
#[derive(Debug, Clone, PartialEq)]
pub enum Situation {
    Searching,
    NoCamera,
    Iphone,
    Busy,
    Available(Vec<CameraDescriptor>),
    Connecting(String),
    Lost(String),
    /// Se pidió salir y la cámara todavía no ha terminado.
    Closing,
}

pub struct Inner {
    app: adw::Application,
    pub window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    pub nav: adw::NavigationView,
    root: gtk::Stack,
    status: adw::StatusPage,
    status_extra: gtk::Box,
    pages: adw::ViewStack,
    downloads_page: adw::ViewStackPage,
    pub camera: CameraMenu,
    header: adw::HeaderBar,
    switcher: adw::ViewSwitcher,
    activity: gtk::Revealer,
    activity_label: gtk::Label,
    activity_bar: gtk::ProgressBar,

    pub gallery: Gallery,
    pub downloads: Downloads,
    viewer: Viewer,
    pub control: ControlPage,
    config: ConfigPage,

    pub bus: Bus,
    pub store: Store,
    thumbs: Thumbs,
    demo: bool,
    detector: Option<Detector>,
    session: RefCell<Option<Session>>,
    /// Aumenta con cada sesión; los sucesos de una anterior se descartan.
    generation: Cell<u64>,
    opened: Cell<Option<Instant>>,
    failures: Cell<u32>,
    busy_tries: Cell<u32>,
    /// El usuario desconectó a propósito; no reconectar sola.
    parked: Cell<bool>,
    last_camera: RefCell<Option<CameraDescriptor>>,
    info: RefCell<Option<CameraInfo>>,
    missing_since: Cell<Option<Instant>>,
    inhibit: Cell<u32>,
    closing: Cell<bool>,
    /// Subidas y borrados pedidos que aún no terminan, y fotos por bajar de la descarga automática.
    uploads: Cell<usize>,
    deletes: Cell<usize>,
    automatic: Cell<usize>,
}

#[derive(Clone)]
pub struct Window(pub Rc<Inner>);

fn preview_dir() -> PathBuf {
    glib::user_cache_dir().join("canondox/originales")
}

impl Window {
    pub fn new(app: &adw::Application, demo: bool) -> Self {
        let (store, warning) = Store::load(demo);
        let ui = store.ui();
        prefs::apply_theme(&ui.theme);
        // Restos de un cierre brusco mientras se veía una foto.
        gio::spawn_blocking(|| std::fs::remove_dir_all(preview_dir()));
        let bus = Bus::default();
        let thumbs = Thumbs::new();
        let gallery = Gallery::new(bus.clone(), store.clone(), thumbs.clone());
        let downloads = Downloads::new(bus.clone(), store.clone());
        let viewer = Viewer::new(bus.clone(), thumbs.clone(), gallery.model());
        let control = ControlPage::new(bus.clone(), store.clone());
        let config = ConfigPage::new();

        let pages = adw::ViewStack::new();
        pages.set_vexpand(true);
        pages.add_titled_with_icon(
            gallery.widget(),
            Some("galeria"),
            "Galería",
            "view-grid-symbolic",
        );
        let downloads_page = pages.add_titled_with_icon(
            downloads.widget(),
            Some("descargas"),
            "Descargas",
            "folder-download-symbolic",
        );
        pages.add_titled_with_icon(
            &control.widget(),
            Some("control"),
            "Control",
            "camera-photo-symbolic",
        );
        pages.add_titled_with_icon(
            &config.widget(),
            Some("ajustes"),
            "Ajustes",
            "emblem-system-symbolic",
        );

        let status_extra = gtk::Box::new(gtk::Orientation::Vertical, 12);
        status_extra.set_halign(gtk::Align::Center);
        let status = adw::StatusPage::builder().child(&status_extra).build();
        let root = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        root.add_named(&status, Some("estado"));

        let switcher = adw::ViewSwitcher::builder()
            .stack(&pages)
            .policy(adw::ViewSwitcherPolicy::Wide)
            .build();
        // Va con las páginas: sin cámara no hay ninguna entre la que elegir.
        let switcher_bar = adw::ViewSwitcherBar::builder().stack(&pages).build();
        let paged = adw::ToolbarView::builder().content(&pages).build();
        paged.add_bottom_bar(&switcher_bar);
        root.add_named(&paged, Some("paginas"));
        let camera = CameraMenu::new();
        let header = adw::HeaderBar::builder().build();
        header.pack_start(camera.widget());
        let menu = gio::Menu::new();
        let section = gio::Menu::new();
        section.append(Some("Actualizar la lista"), Some("win.actualizar"));
        section.append(Some("Desconectar la cámara"), Some("win.desconectar"));
        menu.append_section(None, &section);
        let section = gio::Menu::new();
        section.append(Some("Preferencias"), Some("win.preferencias"));
        section.append(Some("Atajos de teclado"), Some("win.atajos"));
        section.append(Some("Acerca de CanonDox"), Some("win.acerca"));
        menu.append_section(None, &section);
        header.pack_end(
            &gtk::MenuButton::builder()
                .icon_name("open-menu-symbolic")
                .tooltip_text("Menú principal")
                .menu_model(&menu)
                .primary(true)
                .build(),
        );

        let activity_label = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["numeric"])
            .build();
        let activity_bar = gtk::ProgressBar::builder()
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let activity_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        activity_box.add_css_class("actividad");
        activity_box.append(&activity_label);
        activity_box.append(&activity_bar);
        activity_box.append(
            &gtk::Button::builder()
                .label("Cancelar")
                .action_name("win.cancelar")
                .css_classes(["flat"])
                .build(),
        );
        let activity = gtk::Revealer::builder()
            .child(&activity_box)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .build();

        let view = adw::ToolbarView::builder().content(&root).build();
        view.add_top_bar(&header);
        view.add_top_bar(&activity);
        let nav = adw::NavigationView::new();
        nav.add(
            &adw::NavigationPage::builder()
                .tag("inicio")
                .title("CanonDox")
                .child(&view)
                .build(),
        );
        nav.add(viewer.page());
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&nav));

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("CanonDox")
            .icon_name(APP_ID)
            .default_width(ui.width)
            .default_height(ui.height)
            .maximized(ui.maximized)
            .width_request(360)
            .height_request(420)
            .content(&toasts)
            .build();
        if cfg!(debug_assertions) {
            window.add_css_class("devel");
        }

        // Estrecho: el selector de páginas baja y los paneles pasan a superponerse. Solo rige un
        // punto de corte a la vez, por eso el más pequeño repite los cambios del otro.
        for (limit, tiny) in [(900.0, false), (560.0, true)] {
            let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
                adw::BreakpointConditionLengthType::MaxWidth,
                limit,
                adw::LengthUnit::Sp,
            ));
            narrow.add_setter(&switcher_bar, "reveal", Some(&true.to_value()));
            narrow.add_setter(&switcher, "visible", Some(&false.to_value()));
            narrow.add_setter(gallery.widget(), "collapsed", Some(&true.to_value()));
            narrow.add_setter(viewer.split(), "collapsed", Some(&true.to_value()));
            narrow.add_setter(gallery.size_scale(), "visible", Some(&false.to_value()));
            if tiny {
                for widget in gallery.wide_only() {
                    narrow.add_setter(&widget, "visible", Some(&false.to_value()));
                }
            }
            let d = downloads.clone();
            narrow.connect_apply(move |_| d.set_narrow(true));
            let d = downloads.clone();
            narrow.connect_unapply(move |_| d.set_narrow(false));
            window.add_breakpoint(narrow);
        }

        let detector = if demo {
            None
        } else {
            Detector::spawn()
                .inspect_err(|e| tracing::error!("sin detección automática: {e}"))
                .ok()
        };
        let this = Self(Rc::new(Inner {
            app: app.clone(),
            window,
            toasts,
            nav,
            root,
            status,
            status_extra,
            pages,
            downloads_page,
            camera,
            header,
            switcher,
            activity,
            activity_label,
            activity_bar,
            gallery,
            downloads,
            viewer,
            control,
            config,
            bus,
            store,
            thumbs,
            demo,
            detector,
            session: RefCell::default(),
            generation: Cell::new(0),
            opened: Cell::new(None),
            failures: Cell::new(0),
            busy_tries: Cell::new(0),
            parked: Cell::new(false),
            last_camera: RefCell::default(),
            info: RefCell::default(),
            missing_since: Cell::new(None),
            inhibit: Cell::new(0),
            closing: Cell::new(false),
            uploads: Cell::new(0),
            deletes: Cell::new(0),
            automatic: Cell::new(0),
        }));
        this.setup_actions();
        this.setup_bus();
        this.setup_queue();
        this.setup_window();
        this.show_situation(&Situation::Searching);
        if let Some(warning) = warning {
            this.toast(&format!("No se leyeron los ajustes: {warning}"), None);
        }
        this.start();
        this
    }

    pub fn present(&self) {
        self.0.window.present();
    }

    fn start(&self) {
        if self.0.demo {
            self.open_session("Cámara de demostración", mock::open);
            return;
        }
        let Some(detector) = self.0.detector.clone() else {
            self.show_situation(&Situation::Lost(
                "No se pudo iniciar la detección automática.".into(),
            ));
            return;
        };
        let weak = Rc::downgrade(&self.0);
        let results = detector.results.clone();
        glib::spawn_future_local(async move {
            while let Ok(result) = results.recv().await {
                let Some(inner) = weak.upgrade() else { return };
                Window(inner).detected(result);
            }
        });
        detector.scan();

        // Red de seguridad por si el desenchufe no llega a la sesión como error.
        let weak = Rc::downgrade(&self.0);
        glib::timeout_add_local(Duration::from_secs(2), move || {
            let Some(inner) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            Window(inner).check_presence();
            glib::ControlFlow::Continue
        });
    }

    fn check_presence(&self) {
        let inner = &self.0;
        if inner.session.borrow().is_none() {
            return;
        }
        let node = inner
            .last_camera
            .borrow()
            .as_ref()
            .and_then(|c| device_node(&c.port));
        if node.is_none_or(|n| n.exists()) {
            inner.missing_since.set(None);
            return;
        }
        let since = inner.missing_since.get().unwrap_or_else(Instant::now);
        inner.missing_since.set(Some(since));
        if since.elapsed() > Duration::from_secs(4) {
            self.session_ended(Some(Error::Disconnected.to_string()));
        }
    }

    // --- Conexión ---

    fn detected(&self, result: Detection) {
        let inner = &self.0;
        if inner.session.borrow().is_some() || inner.closing.get() {
            return;
        }
        match result {
            Detection::Found(list) => {
                let auto = inner.store.settings().connect_on_start
                    && !inner.parked.get()
                    && inner.failures.get() < MAX_RETRIES;
                match list.as_slice() {
                    [only] if auto => self.connect_camera(only.clone()),
                    _ => self.show_situation(&Situation::Available(list)),
                }
            }
            Detection::None => {
                // Al desenchufarla se olvida lo anterior: la próxima vez conecta sola.
                inner.parked.set(false);
                inner.failures.set(0);
                inner.busy_tries.set(0);
                self.show_situation(&Situation::NoCamera);
            }
            Detection::Iphone => self.show_situation(&Situation::Iphone),
            Detection::Error(e) => self.show_situation(&Situation::Lost(e)),
        }
    }

    fn connect_camera(&self, camera: CameraDescriptor) {
        self.0.parked.set(false);
        self.0.last_camera.replace(Some(camera.clone()));
        let name = camera.model.clone();
        self.open_session(&name, move || gphoto::open(Some(&camera)));
    }

    fn open_session<F>(&self, name: &str, open: F)
    where
        F: FnOnce() -> canondox_core::Result<Box<dyn canondox_core::CameraBackend>>
            + Send
            + 'static,
    {
        let inner = &self.0;
        if let Some(detector) = &inner.detector {
            detector.pause();
        }
        self.show_situation(&Situation::Connecting(name.into()));
        let session = Session::spawn(open);
        let generation = inner.generation.get() + 1;
        inner.generation.set(generation);
        inner.opened.set(Some(Instant::now()));
        inner.missing_since.set(None);
        inner.session.replace(Some(session.clone()));

        // Solo se retiene el receptor: retener la sesión impediría que terminara.
        let events = session.events.clone();
        let weak = Rc::downgrade(inner);
        glib::spawn_future_local(async move {
            while let Ok(event) = events.recv().await {
                let Some(inner) = weak.upgrade() else { return };
                if inner.generation.get() != generation {
                    return;
                }
                Window(inner).dispatch(&event);
            }
            // El hilo murió sin despedirse.
            if let Some(inner) = weak.upgrade()
                && inner.generation.get() == generation
                && inner.session.borrow().is_some()
            {
                Window(inner).session_ended(Some(Error::Disconnected.to_string()));
            }
        });
    }

    /// La cámara respondió: se muestran las páginas y se pide la lista de archivos.
    fn session_ready(&self, info: &CameraInfo) {
        let inner = &self.0;
        let Some(session) = inner.session.borrow().clone() else {
            return;
        };
        if inner.closing.get() {
            return;
        }
        inner.failures.set(0);
        inner.busy_tries.set(0);
        let some = Some(session.clone());
        inner.thumbs.set_session(some.clone());
        inner
            .thumbs
            .set_camera(info.serial.as_deref().unwrap_or(&info.model));
        inner.gallery.set_session(some.clone());
        inner.control.set_session(some.clone());
        inner.config.set_session(some);
        inner.root.set_visible_child_name("paginas");
        inner.header.set_title_widget(Some(&inner.switcher));
        self.enable_connected_actions(true);
        self.page_changed();
        session.send(Command::ListFiles);
    }

    pub fn session_ended(&self, reason: Option<String>) {
        let inner = &self.0;
        inner.generation.set(inner.generation.get() + 1);
        let lasted = inner.opened.take().map(|t| t.elapsed());
        inner.downloads.queue().session_lost(reason.as_deref());
        self.release_session();
        if inner.closing.get() {
            self.finish_close();
            return;
        }
        let Some(reason) = reason else {
            inner.parked.set(true);
            if let Some(detector) = &inner.detector {
                detector.scan();
            }
            self.show_situation(&Situation::Searching);
            if inner.demo {
                self.show_situation(&Situation::Lost("Se cerró la demostración.".into()));
            }
            return;
        };
        if reason.contains(&Error::Busy.to_string()) {
            self.camera_busy();
            return;
        }
        if reason.contains(&Error::IphoneMode.to_string()) {
            self.show_situation(&Situation::Iphone);
        } else {
            if lasted.is_none_or(|l| l < STABLE) {
                inner.failures.set(inner.failures.get() + 1);
            }
            self.show_situation(&Situation::Lost(reason));
        }
        // Da tiempo a leer el motivo antes de que una reconexión lo reemplace.
        let weak = Rc::downgrade(inner);
        glib::timeout_add_local_once(Duration::from_millis(1500), move || {
            if let Some(inner) = weak.upgrade()
                && inner.session.borrow().is_none()
                && inner.failures.get() < MAX_RETRIES
                && let Some(detector) = &inner.detector
            {
                detector.scan();
            }
        });
    }

    /// Suelta todas las copias de la sesión, lo que termina su hilo.
    fn release_session(&self) {
        let inner = &self.0;
        inner.session.take();
        inner.info.take();
        inner.nav.pop_to_tag("inicio");
        inner.control.set_active(false);
        inner.control.set_session(None);
        inner.config.set_session(None);
        inner.gallery.set_session(None);
        inner.thumbs.set_session(None);
        inner.camera.hide();
        inner.activity.set_reveal_child(false);
        inner.uploads.set(0);
        inner.deletes.set(0);
        inner.automatic.set(0);
        self.enable_connected_actions(false);
    }

    /// GNOME monta la cámara por su cuenta (gvfs); se intenta soltarla antes de molestar.
    fn camera_busy(&self) {
        let tries = self.0.busy_tries.get();
        self.0.busy_tries.set(tries + 1);
        if tries < MAX_RETRIES {
            self.show_situation(&Situation::Connecting("la cámara".into()));
            self.free_and_retry();
        } else {
            self.show_situation(&Situation::Busy);
        }
    }

    fn free_and_retry(&self) {
        let weak = Rc::downgrade(&self.0);
        glib::spawn_future_local(async move {
            unmount_cameras().await;
            glib::timeout_future(Duration::from_millis(900)).await;
            let Some(inner) = weak.upgrade() else { return };
            if inner.session.borrow().is_some() || inner.closing.get() {
                return;
            }
            let camera = inner.last_camera.borrow().clone();
            if let Some(camera) = camera {
                Window(inner).connect_camera(camera);
            }
        });
    }

    fn retry_connection(&self) {
        self.0.failures.set(0);
        self.0.busy_tries.set(0);
        self.0.parked.set(false);
        if self.0.demo {
            self.open_session("Cámara de demostración", mock::open);
        } else if let Some(detector) = &self.0.detector {
            self.show_situation(&Situation::Searching);
            detector.scan();
        }
    }

    pub fn show_situation(&self, situation: &Situation) {
        let inner = &self.0;
        inner.root.set_visible_child_name("estado");
        inner
            .header
            .set_title_widget(Some(&adw::WindowTitle::new("CanonDox", "")));
        while let Some(child) = inner.status_extra.first_child() {
            inner.status_extra.remove(&child);
        }
        let set = |icon: &str, title: &str, text: &str| {
            inner.status.set_paintable(None::<&gtk::gdk::Paintable>);
            inner.status.set_icon_name(Some(icon));
            inner.status.set_title(title);
            inner
                .status
                .set_description(Some(&glib::markup_escape_text(text)));
        };
        let button = |label: &str, suggested: bool, run: fn(&Window)| {
            let button = gtk::Button::builder()
                .label(label)
                .halign(gtk::Align::Center)
                .css_classes(if suggested {
                    vec!["pill", "suggested-action"]
                } else {
                    vec!["pill"]
                })
                .build();
            let weak = Rc::downgrade(inner);
            button.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    run(&Window(inner));
                }
            });
            inner.status_extra.append(&button);
        };
        let spin = || {
            inner
                .status
                .set_paintable(Some(&adw::SpinnerPaintable::new(Some(&inner.status))));
        };
        match situation {
            Situation::Searching => {
                set("camera-photo-symbolic", "Buscando la cámara", "");
                spin();
            }
            Situation::Connecting(name) => {
                set(
                    "camera-photo-symbolic",
                    &format!("Conectando con {}", glib::markup_escape_text(name)),
                    "Leyendo el estado de la cámara. No la desconectes.",
                );
                spin();
            }
            Situation::NoCamera => {
                set(
                    "camera-photo-symbolic",
                    "Conecta tu cámara",
                    "Se abrirá sola en cuanto la detecte.",
                );
                inner.status_extra.append(&steps(&[
                    ("Enchúfala por USB", "Usa un cable de datos; los que solo cargan no sirven."),
                    ("Enciéndela", "Si se apagó por inactividad, pulsa el disparador a la mitad."),
                    (
                        "Elige el modo USB",
                        "En la cámara, «Elegir app de conexión USB» debe estar en «Importar fotos/Control remoto».",
                    ),
                ]));
                button("Buscar de nuevo", false, Window::retry_connection);
            }
            Situation::Iphone => {
                set(
                    "phone-symbolic",
                    "La cámara está en modo iPhone",
                    "Con ese modo no habla con el equipo. Se cambia en la propia cámara:",
                );
                inner.status_extra.append(&steps(&[
                    (
                        "Desenchufa el cable USB",
                        "La cámara solo cambia de modo sin conexión.",
                    ),
                    (
                        "Abre el menú de la cámara",
                        "Pulsa MENU y busca «Elegir app de conexión USB» en Configuración.",
                    ),
                    (
                        "Elige «Importar fotos/Control remoto»",
                        "En lugar de «App(s) de Canon para iPhone».",
                    ),
                    ("Vuelve a enchufarla", "CanonDox la reconocerá sola."),
                ]));
            }
            Situation::Busy => {
                set(
                    "changes-prevent-symbolic",
                    "Otro programa usa la cámara",
                    "Suele ser el explorador de archivos, que la abre al enchufarla. Cierra los \
                     programas de fotos y vuelve a intentarlo.",
                );
                button("Liberar la cámara y reintentar", true, |w| {
                    w.0.busy_tries.set(0);
                    w.show_situation(&Situation::Connecting("la cámara".into()));
                    w.free_and_retry();
                });
            }
            Situation::Available(list) => {
                set(
                    "camera-photo-symbolic",
                    if list.len() == 1 {
                        "Cámara lista"
                    } else {
                        "Hay varias cámaras"
                    },
                    "Elige con cuál trabajar.",
                );
                let rows = adw::PreferencesGroup::builder().width_request(320).build();
                for camera in list {
                    let row = adw::ActionRow::builder()
                        .title(glib::markup_escape_text(&camera.model))
                        .subtitle(glib::markup_escape_text(&camera.port))
                        .activatable(true)
                        .build();
                    row.add_prefix(&gtk::Image::from_icon_name("camera-photo-symbolic"));
                    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
                    let (weak, camera) = (Rc::downgrade(inner), camera.clone());
                    row.connect_activated(move |_| {
                        if let Some(inner) = weak.upgrade() {
                            inner.failures.set(0);
                            inner.busy_tries.set(0);
                            Window(inner).connect_camera(camera.clone());
                        }
                    });
                    rows.add(&row);
                }
                inner.status_extra.append(&rows);
            }
            Situation::Closing => {
                set(
                    "camera-photo-symbolic",
                    "Cerrando la cámara",
                    "Está terminando lo que hacía. Si sales sin esperar puede quedar bloqueada hasta \
                     que la apagues.",
                );
                spin();
                button("Salir sin esperar", false, Window::finish_close);
            }
            Situation::Lost(reason) => {
                set(
                    "network-offline-symbolic",
                    "Sin conexión con la cámara",
                    &sentence(reason),
                );
                button("Reconectar", true, Window::retry_connection);
            }
        }
    }

    // --- Sucesos ---

    pub fn dispatch(&self, event: &Event) {
        let inner = &self.0;
        let queue = inner.downloads.queue();
        if queue.is_preview_event(event) {
            queue.handle_event(event);
            return;
        }
        match event {
            Event::Info(info) => {
                let first = inner.info.replace(Some(info.clone())).is_none();
                inner.camera.set_info(info);
                inner.downloads.set_model(&info.model);
                inner.viewer.set_can_delete(info.capabilities.delete);
                if first {
                    self.session_ready(info);
                }
            }
            Event::Storages(list) => inner.camera.set_storages(list),
            Event::Thumbnail { id, data } => {
                inner.thumbs.received(id, data);
                inner.control.handle_event(event);
                return;
            }
            Event::ThumbnailFailed(id) => {
                inner.thumbs.failed(id);
                inner.control.handle_event(event);
                return;
            }
            Event::UploadProgress { done, total } => self.upload_progress(*done, *total),
            Event::UploadFinished {
                total, cancelled, ..
            } => {
                let left = inner.uploads.get().saturating_sub(1);
                inner.uploads.set(left);
                if left == 0 {
                    inner.activity.set_reveal_child(false);
                }
                if !cancelled {
                    self.toast(&format!("Subida terminada: {}", fmt::files(*total)), None);
                }
            }
            Event::DeleteFinished { .. } => {
                inner.deletes.set(inner.deletes.get().saturating_sub(1));
            }
            Event::TetherQueue(left) => {
                inner.automatic.set(*left);
                self.queue_changed();
            }
            Event::Notice(text) => self.toast(text, None),
            Event::Failed { action, message } => match action.as_str() {
                "Leer datos EXIF" => inner.viewer.exif_failed(),
                _ => {
                    if action == "Crear carpeta" {
                        inner.gallery.folder_operation_failed();
                    }
                    self.toast(&format!("{action}: {message}"), None);
                }
            },
            Event::FileFinished {
                file,
                outcome: FileOutcome::Saved { path },
            } => inner.gallery.mark_saved(file, path.clone()),
            _ => {}
        }
        inner.gallery.handle_event(event);
        inner.viewer.handle_event(event);
        queue.handle_event(event);
        inner.control.handle_event(event);
        inner.config.handle_event(event);
        if let Event::Closed { reason } = event {
            self.session_ended(reason.clone());
        }
    }

    fn upload_progress(&self, done: usize, total: usize) {
        let inner = &self.0;
        inner.activity.set_reveal_child(true);
        inner
            .activity_label
            .set_label(&format!("Subiendo {} de {}", (done + 1).min(total), total));
        inner
            .activity_bar
            .set_fraction(done as f64 / total.max(1) as f64);
    }

    // --- Acciones ---

    fn setup_bus(&self) {
        let weak = Rc::downgrade(&self.0);
        self.0.bus.connect(move |act| {
            if let Some(inner) = weak.upgrade() {
                Window(inner).act(act);
            }
        });
    }

    fn act(&self, act: Act) {
        let inner = &self.0;
        match act {
            Act::Send(command) => {
                let session = inner.session.borrow().clone();
                match session {
                    Some(session) => {
                        // La sesión responde a cada una con su suceso final.
                        match &command {
                            Command::Upload { .. } => inner.uploads.set(inner.uploads.get() + 1),
                            Command::Delete(_) => inner.deletes.set(inner.deletes.get() + 1),
                            _ => {}
                        }
                        session.send(command);
                    }
                    None => self.toast("La cámara no está conectada", None),
                }
            }
            Act::Toast(text) => self.toast(&text, None),
            Act::Open(item) => {
                inner.viewer.show(&item);
                inner.nav.push_by_tag("visor");
            }
            Act::Download { files, options } => {
                if inner.session.borrow().is_none() {
                    self.toast("La cámara no está conectada", None);
                    return;
                }
                let text = format!("Descargando {}", fmt::files(files.len()));
                inner.downloads.show_queue();
                inner.downloads.queue().enqueue(files, options.map(|o| *o));
                if inner.pages.visible_child_name().as_deref() != Some("descargas") {
                    self.toast(&text, Some(("Ver", "win.pagina::descargas")));
                }
            }
            Act::DownloadTo(files) => {
                let bus = inner.bus.clone();
                let options = inner.store.options();
                choose_folder(
                    &inner.window,
                    "Descargar en…",
                    Some(options.destination.clone()),
                    move |path| {
                        if let Some(destination) = path {
                            bus.send(Act::Download {
                                files,
                                options: Some(Box::new(DownloadOptions {
                                    destination,
                                    ..options
                                })),
                            });
                        }
                    },
                );
            }
            Act::Delete(items) => {
                let this = self.clone();
                glib::spawn_future_local(async move {
                    // El texto promete copias: hay que mirar que sigan ahí.
                    this.0.gallery.confirm_copies(&items).await;
                    this.confirm_delete(&items);
                });
            }
            Act::DeleteConfirmed(ids) => inner.downloads.queue().delete(ids),
            Act::FetchOriginal(entry) => {
                inner.downloads.queue().fetch_preview(entry, preview_dir());
            }
            Act::SelectionChanged => {
                let selected = inner.gallery.entries_to_download();
                if selected.is_empty() {
                    inner.downloads.set_files(inner.gallery.new_files(), false);
                } else {
                    inner.downloads.set_files(selected, true);
                }
                inner.viewer.gallery_changed();
            }
            Act::ShowPage(name) => inner.pages.set_visible_child_name(name),
            Act::OpenPath(path) => self.open_path(&path),
            Act::RevealPath(path) => self.reveal_path(&path),
        }
    }

    fn confirm_delete(&self, items: &[PhotoItem]) {
        let inner = &self.0;
        let bytes = items.iter().map(|i| i.entry().size).sum();
        let queue = inner.downloads.queue();
        let (waiting, missing): (Vec<_>, Vec<_>) = items
            .iter()
            .filter(|i| !i.downloaded())
            .partition(|i| queue.awaits(i.id()));
        let (heading, body) =
            dialogs::delete_text(items.len(), bytes, missing.len(), waiting.len());
        let ids: Vec<_> = items.iter().map(|i| i.id().clone()).collect();
        let bus = inner.bus.clone();
        dialogs::confirm_destructive(&inner.window, &heading, &body, "Eliminar", move || {
            bus.send(Act::DeleteConfirmed(ids));
        });
    }

    pub fn busy(&self) -> Busy {
        let inner = &self.0;
        let (sequence, recording, shooting) = inner.control.activity();
        Busy {
            downloads: inner.downloads.queue().remaining() + inner.automatic.get(),
            sequence,
            recording,
            shooting,
            uploading: inner.uploads.get() > 0,
            deleting: inner.deletes.get() > 0,
        }
    }

    fn open_path(&self, path: &Path) {
        if !path.exists() {
            self.toast(&format!("Todavía no existe {}", display_path(path)), None);
            return;
        }
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        let weak = Rc::downgrade(&self.0);
        glib::spawn_future_local(async move {
            let Some(window) = weak.upgrade().map(|i| i.window.clone()) else {
                return;
            };
            if let Err(e) = launcher.launch_future(Some(&window)).await
                && !e.matches(gtk::DialogError::Dismissed)
                && let Some(inner) = weak.upgrade()
            {
                Window(inner).toast(&format!("No se pudo abrir: {}", e.message()), None);
            }
        });
    }

    fn reveal_path(&self, path: &Path) {
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        let (this, window) = (self.clone(), self.0.window.clone());
        let folder = path.parent().map(PathBuf::from);
        glib::spawn_future_local(async move {
            // Sin un gestor de archivos que sepa señalar el archivo, basta con abrir su carpeta.
            if launcher
                .open_containing_folder_future(Some(&window))
                .await
                .is_err()
                && let Some(folder) = folder
            {
                this.open_path(&folder);
            }
        });
    }

    fn toast(&self, text: &str, action: Option<(&str, &str)>) {
        let toast = adw::Toast::builder()
            .title(glib::markup_escape_text(&sentence(text)))
            .timeout(4)
            .build();
        if let Some((label, action)) = action {
            toast.set_button_label(Some(label));
            toast.set_detailed_action_name(Some(action));
        }
        self.0.toasts.add_toast(toast);
    }

    fn enable_connected_actions(&self, on: bool) {
        for name in ["actualizar", "desconectar", "reloj", "cancelar"] {
            if let Some(action) = self
                .0
                .window
                .lookup_action(name)
                .and_downcast::<gio::SimpleAction>()
            {
                action.set_enabled(on);
            }
        }
    }

    fn setup_actions(&self) {
        let add = |name: &str, run: fn(&Window)| {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(&self.0);
            action.connect_activate(move |_, _| {
                if let Some(inner) = weak.upgrade() {
                    run(&Window(inner));
                }
            });
            self.0.window.add_action(&action);
        };
        add("actualizar", |w| {
            w.act(Act::Send(Command::Refresh));
            w.act(Act::Send(Command::ListFiles));
        });
        add("reloj", |w| w.act(Act::Send(Command::SyncClock)));
        // Está en la barra de actividad, que solo muestra subidas.
        add("cancelar", |w| w.act(Act::Send(Command::CancelUpload)));
        add("desconectar", |w| {
            if let Some(text) = dialogs::busy_text(&w.busy()) {
                let this = w.clone();
                dialogs::confirm_destructive(
                    &w.0.window,
                    "¿Desconectar la cámara?",
                    &text,
                    "Desconectar",
                    move || this.act(Act::Send(Command::Close)),
                );
            } else {
                w.act(Act::Send(Command::Close));
            }
        });
        add("preferencias", |w| prefs::show(&w.0.window, &w.0.store));
        add("atajos", |w| dialogs::shortcuts(&w.0.window));
        add("acerca", |w| dialogs::about(&w.0.window));
        self.enable_connected_actions(false);

        let page = gio::SimpleAction::new("pagina", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(&self.0);
        page.connect_activate(move |_, value| {
            if let (Some(inner), Some(name)) = (weak.upgrade(), value.and_then(|v| v.str())) {
                inner.nav.pop_to_tag("inicio");
                inner.pages.set_visible_child_name(name);
            }
        });
        self.0.window.add_action(&page);

        let open = gio::SimpleAction::new("abrir-carpeta", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(&self.0);
        open.connect_activate(move |_, value| {
            if let (Some(inner), Some(path)) = (weak.upgrade(), value.and_then(|v| v.str())) {
                Window(inner).open_path(Path::new(path));
            }
        });
        // En la aplicación para que funcione desde la notificación.
        self.0.app.add_action(&open);

        for (action, accel) in [
            ("win.pagina::galeria", "<Control>1"),
            ("win.pagina::descargas", "<Control>2"),
            ("win.pagina::control", "<Control>3"),
            ("win.pagina::ajustes", "<Control>4"),
            ("win.actualizar", "F5"),
            ("win.preferencias", "<Control>comma"),
            ("win.atajos", "<Control>question"),
            ("window.close", "<Control>q"),
        ] {
            self.0.app.set_accels_for_action(action, &[accel]);
        }
    }

    fn setup_queue(&self) {
        let queue = self.0.downloads.queue();
        let weak = Rc::downgrade(&self.0);
        queue.on_change(move || {
            if let Some(inner) = weak.upgrade() {
                Window(inner).queue_changed();
            }
        });
        let weak = Rc::downgrade(&self.0);
        queue.on_done(move |summary, options| {
            if let Some(inner) = weak.upgrade() {
                Window(inner).job_done(summary, options);
            }
        });
        let (done, progress) = (self.0.viewer.clone(), self.0.viewer.clone());
        queue.on_preview(
            move |id, result| match result {
                Ok(path) => done.fetched(id, path),
                Err(message) => done.fetch_failed(id, &message),
            },
            move |id, fraction| progress.fetch_progress(id, fraction),
        );
    }

    fn queue_changed(&self) {
        let inner = &self.0;
        let queue = inner.downloads.queue();
        inner
            .downloads_page
            .set_badge_number(u32::try_from(queue.remaining()).unwrap_or(u32::MAX));
        // Suspender a mitad de una copia cortaría el USB.
        let cookie = inner.inhibit.get();
        let busy = queue.busy() || inner.automatic.get() > 0;
        if busy && cookie == 0 {
            inner.inhibit.set(inner.app.inhibit(
                Some(&inner.window),
                gtk::ApplicationInhibitFlags::SUSPEND | gtk::ApplicationInhibitFlags::LOGOUT,
                Some("Descargando fotos de la cámara"),
            ));
        } else if !busy && cookie != 0 {
            inner.app.uninhibit(cookie);
            inner.inhibit.set(0);
        }
    }

    fn job_done(&self, summary: &DownloadSummary, options: &DownloadOptions) {
        let inner = &self.0;
        if summary.skipped > 0 {
            inner.gallery.look_up_history();
        }
        let visible = inner.pages.visible_child_name().as_deref() == Some("descargas");
        inner
            .downloads_page
            .set_needs_attention(summary.failed > 0 && !visible);
        let mut parts = Vec::new();
        for (n, one, many) in [
            (summary.saved, "guardado", "guardados"),
            (summary.skipped, "omitido", "omitidos"),
            (summary.failed, "con error", "con error"),
        ] {
            if n > 0 {
                parts.push(format!(
                    "{} {}",
                    fmt::count(n),
                    if n == 1 { one } else { many }
                ));
            }
        }
        let text = if parts.is_empty() {
            "Nada que guardar".to_owned()
        } else {
            parts.join(", ")
        };
        let title = if summary.cancelled {
            "Descarga interrumpida"
        } else {
            "Descarga terminada"
        };
        let folder = options.destination.to_string_lossy();
        if inner.window.is_active() || !inner.store.ui().notify {
            let action =
                gio::Action::print_detailed_name("app.abrir-carpeta", Some(&folder.to_variant()));
            let button = (summary.saved > 0).then_some(("Abrir la carpeta", action.as_str()));
            // En la propia página ya está a la vista el resultado.
            if !visible {
                self.toast(&format!("{title}: {text}"), button);
            }
        } else {
            let note = gio::Notification::new(title);
            note.set_body(Some(&format!(
                "{text} · {}",
                display_path(&options.destination)
            )));
            note.add_button_with_target_value(
                "Abrir la carpeta",
                "app.abrir-carpeta",
                Some(&folder.to_variant()),
            );
            inner.app.send_notification(Some("descarga"), &note);
        }
    }

    // --- Ventana ---

    fn page_changed(&self) {
        let inner = &self.0;
        let name = inner.pages.visible_child_name();
        let name = name.as_deref().unwrap_or_default();
        let front = inner
            .nav
            .visible_page_tag()
            .is_some_and(|tag| tag == "inicio");
        let connected = inner.session.borrow().is_some();
        inner
            .control
            .set_active(connected && front && name == "control");
        if name == "descargas" {
            inner.downloads_page.set_needs_attention(false);
        }
        if name == "galeria" && front {
            inner.gallery.focus();
        }
    }

    fn setup_window(&self) {
        let weak = Rc::downgrade(&self.0);
        self.0.pages.connect_visible_child_notify(move |_| {
            if let Some(inner) = weak.upgrade() {
                Window(inner).page_changed();
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.nav.connect_visible_page_notify(move |_| {
            if let Some(inner) = weak.upgrade() {
                Window(inner).page_changed();
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.window.connect_is_active_notify(move |window| {
            if let Some(inner) = weak.upgrade()
                && window.is_active()
                && inner.session.borrow().is_some()
            {
                inner.gallery.recheck();
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.window.connect_close_request(move |_| {
            let Some(inner) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            Window(inner).close_requested()
        });
    }

    fn close_requested(&self) -> glib::Propagation {
        let inner = &self.0;
        if inner.closing.get() {
            return glib::Propagation::Stop;
        }
        if let Some(text) = dialogs::busy_text(&self.busy()) {
            let this = self.clone();
            dialogs::confirm_destructive(
                &inner.window,
                "¿Salir de CanonDox?",
                &text,
                "Salir",
                move || this.begin_close(),
            );
        } else {
            self.begin_close();
        }
        glib::Propagation::Stop
    }

    /// Cierra la cámara como corresponde antes de salir: si no, puede quedar bloqueada. No hay un
    /// plazo, porque una exposición larga no se puede interrumpir; a la vista queda la opción de
    /// salir sin esperar.
    pub fn begin_close(&self) {
        let inner = &self.0;
        if inner.closing.replace(true) {
            return;
        }
        let busy = dialogs::busy_text(&self.busy()).is_some();
        let (width, height) = inner.window.default_size();
        let maximized = inner.window.is_maximized();
        inner.store.update_ui(|u| {
            u.maximized = maximized;
            if !maximized && width > 0 && height > 0 {
                (u.width, u.height) = (width, height);
            }
        });
        let session = inner.session.borrow().clone();
        let Some(session) = session else {
            self.finish_close();
            return;
        };
        session.send(Command::Close);
        if busy {
            self.explain_closing();
            return;
        }
        inner.window.set_visible(false);
        let weak = Rc::downgrade(inner);
        glib::timeout_add_local_once(CLOSE_PATIENCE, move || {
            if let Some(inner) = weak.upgrade() {
                Window(inner).explain_closing();
            }
        });
    }

    fn explain_closing(&self) {
        let inner = &self.0;
        if let Some(dialog) = inner.window.visible_dialog() {
            dialog.force_close();
        }
        inner.nav.pop_to_tag("inicio");
        inner.control.set_active(false);
        self.show_situation(&Situation::Closing);
        inner.window.present();
    }

    fn finish_close(&self) {
        self.0.store.flush();
        self.0.app.quit();
    }
}

/// Lista numerada de pasos para las páginas de estado.
fn steps(items: &[(&str, &str)]) -> gtk::ListBox {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .width_request(320)
        .build();
    for (i, (title, detail)) in items.iter().enumerate() {
        let row = adw::ActionRow::builder()
            .title(*title)
            .subtitle(*detail)
            .activatable(false)
            .build();
        row.add_prefix(
            &gtk::Label::builder()
                .label((i + 1).to_string())
                .valign(gtk::Align::Center)
                .css_classes(["paso"])
                .build(),
        );
        list.append(&row);
    }
    list
}

/// Los mensajes del núcleo empiezan en minúscula; aquí encabezan una frase.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>() + chars.as_str()
    })
}

/// Desmonta las cámaras que GNOME haya montado. Sin forzar: si alguien copia de ella, se respeta.
async fn unmount_cameras() {
    for mount in gio::VolumeMonitor::get().mounts() {
        if mount.root().uri_scheme().as_deref() != Some("gphoto2") {
            continue;
        }
        if let Err(e) = mount
            .unmount_with_operation_future(
                gio::MountUnmountFlags::NONE,
                None::<&gio::MountOperation>,
            )
            .await
        {
            tracing::warn!("no se pudo desmontar la cámara: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences() {
        assert_eq!(sentence("ñandú"), "Ñandú");
        assert_eq!(sentence(""), "");
    }
}
