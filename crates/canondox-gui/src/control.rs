//! Cabina de control: vista en vivo, exposición, disparo, secuencias y últimas capturas.
mod exposure;
mod exposure_math;
mod sequences;
mod stage;
mod strip;
mod style;

use crate::{
    bus::{Act, Bus},
    config_page::sync::{self, Cause},
    store::Store,
};
use adw::prelude::*;
use canondox_core::{
    ConfigValue,
    session::{Command, Event, Session},
    settings::Profile,
};
use exposure::ExposurePanel;
use gtk::{gdk, gio, glib};
use sequences::SequencePanel;
use stage::{Stage, Tool};
use std::{
    cell::{Cell, RefCell},
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use strip::CaptureStrip;

/// Si la cámara no responde a un disparo en este plazo se vuelve a permitir disparar.
const SHOT_TIMEOUT: Duration = Duration::from_secs(45);
const SNAPSHOT_FOLDER: &str = "Vista en vivo";

#[derive(Clone)]
pub struct ControlPage(Rc<Inner>);

struct Inner {
    bus: Bus,
    store: Store,
    root: adw::ToastOverlay,
    /// Lugar del cockpit en la página; queda vacío mientras está a pantalla completa.
    dock: adw::Bin,
    cockpit: gtk::Box,
    stage: Rc<Stage>,
    strip: Rc<CaptureStrip>,
    exposure: Rc<ExposurePanel>,
    sequences: Rc<SequencePanel>,
    live_button: gtk::ToggleButton,
    tether_button: gtk::ToggleButton,
    focus_button: gtk::Button,
    shutter: gtk::Button,
    shutter_icon: gtk::Stack,
    record: gtk::Button,
    save: gtk::Button,
    sidebar_button: gtk::ToggleButton,

    session: RefCell<Option<Session>>,
    active: Cell<bool>,
    can_live: Cell<bool>,
    can_shoot: Cell<bool>,
    live: Cell<bool>,
    /// Lo que quiere el usuario, aunque la vista esté pausada por no estar a la vista.
    live_wanted: Cell<bool>,
    tether: Cell<bool>,
    shooting: Cell<Option<Instant>>,
    recording: Cell<Option<Instant>>,
    fullscreen: RefCell<Option<gtk::Window>>,
    space_down: Cell<bool>,
}

impl ControlPage {
    pub fn new(bus: Bus, store: Store) -> Self {
        style::ensure();
        let inner = Rc::new(Inner::build(bus, store));
        inner.connect();
        inner.refresh();
        Self(inner)
    }

    pub fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    pub fn set_session(&self, session: Option<Session>) {
        let this = &self.0;
        sync::cancel_reload();
        this.leave_fullscreen();
        this.stop_live();
        this.live_wanted.set(false);
        this.live.set(false);
        this.tether.set(false);
        this.shooting.set(None);
        this.recording.set(None);
        this.can_live.set(session.is_some());
        this.can_shoot.set(session.is_some());
        this.stage.clear();
        this.stage.set_starting(false);
        this.stage.set_recording(None);
        this.record.set_sensitive(session.is_some());
        this.exposure.set_session(session.clone());
        this.sequences.set_session(session.clone());
        this.strip.set_session(session.clone());
        if let Some(session) = &session {
            sync::request_reload(session, Cause::Write);
        }
        this.session.replace(session);
        this.refresh();
    }

    /// Al ocultar la página se detiene la vista en vivo; al volver se reanuda si estaba encendida.
    pub fn set_active(&self, active: bool) {
        let this = &self.0;
        if this.active.replace(active) == active {
            return;
        }
        if active {
            if this.live_wanted.get() {
                this.send(Command::LiveView(true));
            }
            this.stage.view.grab_focus();
        } else {
            this.leave_fullscreen();
            this.stop_live();
        }
        this.refresh();
    }

    #[cfg(test)]
    pub fn strip_has_picture(&self) -> bool {
        self.0.strip.has_picture()
    }

    /// Qué hay en marcha: secuencia, grabación y disparo.
    pub fn activity(&self) -> (bool, bool, bool) {
        (
            self.0.sequences.is_running(),
            self.0.recording.get().is_some(),
            self.0.shooting.get().is_some(),
        )
    }

    pub fn handle_event(&self, event: &Event) {
        let this = &self.0;
        this.strip.handle_event(event);
        match event {
            Event::Info(info) => {
                this.can_live.set(info.capabilities.live_view);
                this.can_shoot
                    .set(info.capabilities.capture_image || info.capabilities.trigger_capture);
                this.refresh();
            }
            Event::Config(tree) => {
                this.exposure.on_config(tree);
                this.sequences.on_config(tree);
            }
            Event::ConfigChanged { .. } => {
                if let Some(session) = this.session.borrow().as_ref() {
                    sync::request_reload(session, Cause::Camera);
                }
            }
            Event::LiveFrame(jpeg) => {
                if this.active.get() && this.live_wanted.get() {
                    this.stage.view.push_frame(jpeg.clone());
                    this.save.set_sensitive(true);
                }
            }
            Event::LiveViewState(on) => {
                this.live.set(*on);
                // Apagada mientras la página está a la vista: fue la cámara u otro control.
                if this.active.get() {
                    this.live_wanted.set(*on);
                }
                this.stage.set_starting(false);
                this.stage.set_live(*on);
                this.exposure.set_live(*on);
                this.refresh();
            }
            Event::MovieState(on) => {
                this.recording.set(on.then(Instant::now));
                this.record.set_sensitive(true);
                if *on {
                    this.tick_recording();
                }
                this.refresh();
            }
            Event::TetherState(on) => {
                this.tether.set(*on);
                this.refresh();
            }
            Event::Captured(_) => this.shot_done(),
            Event::SequenceProgress { done, total } => {
                this.sequences.on_progress(*done, *total);
            }
            Event::SequenceFinished { .. } => this.sequences.on_finished(),
            Event::Failed { action, message } => {
                this.exposure.on_failed(action, message);
                this.shot_done();
                // El fallo pudo ser de cualquier orden: los botones vuelven al estado real.
                if !this.live.get() {
                    this.live_wanted.set(false);
                }
                this.stage.set_starting(false);
                this.record.set_sensitive(true);
                this.refresh();
            }
            Event::Closed { .. } => {
                this.sequences.on_finished();
                this.shot_done();
            }
            _ => {}
        }
    }
}

impl Inner {
    fn build(bus: Bus, store: Store) -> Self {
        let stage = Stage::new();
        stage.root.set_vexpand(true);

        let labelled = |icon: &str, text: &str, tip: &str| {
            gtk::ToggleButton::builder()
                .child(
                    &adw::ButtonContent::builder()
                        .icon_name(icon)
                        .label(text)
                        .can_shrink(true)
                        .build(),
                )
                .tooltip_text(tip)
                .valign(gtk::Align::Center)
                .can_shrink(true)
                .build()
        };
        let live_button = labelled(
            "camera-web-symbolic",
            "En vivo",
            "Encender o apagar la vista en vivo (L)",
        );
        let tether_button = labelled(
            "folder-download-symbolic",
            "Descarga automática",
            "Descargar cada foto nueva con el perfil activo (T)",
        );
        let round = |icon: &str, tip: &str| {
            gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(tip)
                .css_classes(["circular"])
                .valign(gtk::Align::Center)
                .build()
        };
        let focus_button = gtk::Button::builder()
            .label("AF")
            .tooltip_text("Autoenfocar (A)")
            .css_classes(["circular", "heading"])
            .valign(gtk::Align::Center)
            .build();
        let record = round("media-record-symbolic", "Grabar video (V)");
        record.add_css_class("cx-record");
        let shutter_icon = gtk::Stack::new();
        shutter_icon.add_named(
            &gtk::Image::builder()
                .icon_name("camera-photo-symbolic")
                .pixel_size(20)
                .build(),
            Some("ready"),
        );
        let busy = adw::Spinner::new();
        busy.set_size_request(24, 24);
        busy.set_halign(gtk::Align::Center);
        busy.set_valign(gtk::Align::Center);
        shutter_icon.add_named(&busy, Some("busy"));
        let shutter = gtk::Button::builder()
            .child(&shutter_icon)
            .tooltip_text("Disparar (Espacio)")
            .css_classes(["cx-shutter"])
            .valign(gtk::Align::Center)
            .build();
        shutter.update_property(&[gtk::accessible::Property::Label("Disparar")]);
        let save = round(
            "insert-image-symbolic",
            "Guardar el fotograma actual de la vista en vivo (S)",
        );
        let sidebar_button = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-right-symbolic")
            .tooltip_text("Mostrar u ocultar los controles")
            .css_classes(["circular"])
            .valign(gtk::Align::Center)
            .build();

        let left = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        left.append(&live_button);
        left.append(&tether_button);
        let center = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        // En ventanas estrechas el centro se arrima a los lados.
        center.set_margin_start(8);
        center.set_margin_end(8);
        center.append(&focus_button);
        center.append(&shutter);
        center.append(&record);
        let right = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        right.append(&save);
        right.append(&sidebar_button);
        let bar = gtk::CenterBox::builder()
            .start_widget(&left)
            .center_widget(&center)
            .end_widget(&right)
            .shrink_center_last(true)
            .css_classes(["cx-bar"])
            .build();

        let cockpit = gtk::Box::new(gtk::Orientation::Vertical, 10);
        cockpit.append(&stage.root);
        cockpit.append(&bar);
        let dock = adw::Bin::builder().child(&cockpit).vexpand(true).build();
        let strip = CaptureStrip::new();
        let main = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        main.append(&dock);
        main.append(&strip.root);

        let exposure = ExposurePanel::new();
        let sequences = SequencePanel::new();
        let pages = adw::ViewStack::builder().vhomogeneous(false).build();
        pages.add_titled(&exposure.root, Some("exposure"), "Exposición");
        pages.add_titled(&sequences.root, Some("sequences"), "Secuencias");
        let switcher = adw::InlineViewSwitcher::builder()
            .stack(&pages)
            .homogeneous(true)
            .margin_top(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        for side in [
            &exposure.root.clone().upcast::<gtk::Widget>(),
            sequences.root.upcast_ref(),
        ] {
            side.set_margin_top(12);
            side.set_margin_bottom(18);
            side.set_margin_start(12);
            side.set_margin_end(12);
        }
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&pages)
            .build();
        let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sidebar.append(&switcher);
        sidebar.append(&scroll);

        let split = adw::OverlaySplitView::builder()
            .content(&main)
            .sidebar(&sidebar)
            .sidebar_position(gtk::PackType::End)
            .min_sidebar_width(320.0)
            .max_sidebar_width(380.0)
            .sidebar_width_fraction(0.3)
            .build();
        split
            .bind_property("show-sidebar", &sidebar_button, "active")
            .bidirectional()
            .sync_create()
            .build();
        let bin = adw::BreakpointBin::builder()
            .width_request(340)
            .height_request(320)
            .child(&split)
            .build();
        let breakpoint = |width: f64| {
            adw::Breakpoint::new(adw::BreakpointCondition::new_length(
                adw::BreakpointConditionLengthType::MaxWidth,
                width,
                adw::LengthUnit::Sp,
            ))
        };
        let content = |b: &gtk::ToggleButton| b.child().and_downcast::<adw::ButtonContent>();
        let (medium, narrow) = (breakpoint(1000.0), breakpoint(760.0));
        narrow.add_setters(&[(&split, "collapsed", true)]);
        narrow.add_setters(&[(&stage.badges, "orientation", gtk::Orientation::Vertical)]);
        for b in [&live_button, &tether_button] {
            if let Some(c) = content(b) {
                medium.add_setters(&[(&c, "label", "")]);
                narrow.add_setters(&[(&c, "label", "")]);
            }
        }
        bin.add_breakpoint(medium);
        bin.add_breakpoint(narrow);
        let root = adw::ToastOverlay::new();
        root.set_child(Some(&bin));

        // Tras pulsarlos con el ratón, Espacio sigue disparando en vez de repetir el botón.
        for button in [
            live_button.upcast_ref::<gtk::Widget>(),
            tether_button.upcast_ref(),
            focus_button.upcast_ref(),
            shutter.upcast_ref(),
            record.upcast_ref(),
            save.upcast_ref(),
            sidebar_button.upcast_ref(),
        ] {
            button.set_focus_on_click(false);
        }

        Self {
            bus,
            store,
            root,
            dock,
            cockpit,
            stage,
            strip,
            exposure,
            sequences,
            live_button,
            tether_button,
            focus_button,
            shutter,
            shutter_icon,
            record,
            save,
            sidebar_button,
            session: RefCell::default(),
            active: Cell::new(true),
            can_live: Cell::default(),
            can_shoot: Cell::default(),
            live: Cell::default(),
            live_wanted: Cell::default(),
            tether: Cell::default(),
            shooting: Cell::default(),
            recording: Cell::default(),
            fullscreen: RefCell::default(),
            space_down: Cell::default(),
        }
    }

    fn connect(self: &Rc<Self>) {
        // `clicked` y no `toggled`: solo lo emite el usuario, nunca un cambio de estado reflejado.
        let on = |button: &gtk::Button, f: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    f(&this);
                }
            });
        };
        on(self.live_button.upcast_ref(), Self::toggle_live);
        on(self.tether_button.upcast_ref(), Self::toggle_tether);
        on(&self.stage.start, Self::toggle_live);
        on(&self.focus_button, |this| this.send(Command::Autofocus));
        on(&self.shutter, Self::shoot);
        on(&self.record, Self::toggle_movie);
        on(&self.save, Self::save_frame);

        let weak = Rc::downgrade(self);
        self.stage.connect_fullscreen(move || {
            if let Some(this) = weak.upgrade() {
                this.toggle_fullscreen();
            }
        });
        let weak = Rc::downgrade(self);
        self.sequences.connect_running(move |running| {
            let Some(this) = weak.upgrade() else { return };
            sync::pause_reload(running);
            if !running {
                if let Some(session) = this.session.borrow().as_ref() {
                    sync::request_reload(session, Cause::Write);
                }
                // La secuencia retuvo la vista en vivo aunque la página ya no esté a la vista.
                if !this.active.get() {
                    this.stop_live();
                }
            }
            this.refresh();
        });
        let exposure = Rc::downgrade(&self.exposure);
        self.sequences.connect_write(move |key, value| {
            if let Some(exposure) = exposure.upgrade() {
                exposure.write(key, ConfigValue::Choice(value.into()));
            }
        });
        let weak = Rc::downgrade(self);
        self.strip.connect_download(move |files| {
            if let Some(this) = weak.upgrade() {
                let options = None;
                this.bus.send(Act::Download { files, options });
            }
        });
        let bus = self.bus.clone();
        self.strip
            .connect_delete(move |ids| bus.send(Act::DeleteConfirmed(ids)));
        let weak = Rc::downgrade(self);
        self.strip.connect_error(move |message| {
            if let Some(this) = weak.upgrade() {
                this.toast(&message);
            }
        });

        // El teclado se escucha en la ventana, no en la página: así Espacio dispara aunque el
        // foco esté en la barra de título, y deja de hacerlo en cuanto la página se oculta.
        let installed: Rc<RefCell<Option<(gtk::Widget, gtk::EventControllerKey)>>> = Rc::default();
        let (weak, slot) = (Rc::downgrade(self), installed.clone());
        self.root.connect_map(move |page| {
            let (Some(this), Some(window)) = (weak.upgrade(), page.root()) else {
                return;
            };
            let keys = this.key_controller();
            let window: gtk::Widget = window.upcast();
            window.add_controller(keys.clone());
            slot.replace(Some((window, keys)));
        });
        self.root.connect_unmap(move |_| {
            if let Some((window, keys)) = installed.take() {
                window.remove_controller(&keys);
            }
        });
    }

    fn send(&self, command: Command) {
        if let Some(session) = self.session.borrow().as_ref() {
            session.send(command);
        }
    }

    fn toast(&self, text: &str) {
        self.show_toast(adw::Toast::builder().title(text).timeout(4));
    }

    fn show_toast(&self, toast: adw::builders::ToastBuilder) {
        self.root.add_toast(toast.use_markup(false).build());
    }

    fn refresh(&self) {
        let connected = self.session.borrow().is_some();
        let sequence = self.sequences.is_running();
        let shooting = self.shooting.get().is_some();
        let can_shoot = connected && self.can_shoot.get();
        self.live_button
            .set_sensitive(connected && self.can_live.get() && !sequence);
        self.live_button.set_active(self.live_wanted.get());
        self.tether_button.set_sensitive(connected);
        self.tether_button.set_active(self.tether.get());
        self.focus_button.set_sensitive(connected && !sequence);
        self.shutter
            .set_sensitive(can_shoot && !sequence && !shooting);
        self.shutter_icon
            .set_visible_child_name(if shooting { "busy" } else { "ready" });
        let recording = self.recording.get().is_some();
        if !connected {
            self.record.set_sensitive(false);
        }
        self.record.set_icon_name(if recording {
            "media-playback-stop-symbolic"
        } else {
            "media-record-symbolic"
        });
        self.record.set_tooltip_text(Some(if recording {
            "Detener la grabación (V)"
        } else {
            "Grabar video (V)"
        }));
        if recording {
            self.record.add_css_class("recording");
        } else {
            self.record.remove_css_class("recording");
        }
        self.save.set_sensitive(self.stage.view.has_picture());
        self.stage.set_available(
            connected && self.can_live.get(),
            match (connected, self.can_live.get()) {
                (false, _) => "Conecta una cámara para ver en vivo",
                (true, false) => "Esta cámara no ofrece vista en vivo por USB",
                (true, true) => "Vista en vivo apagada",
            },
        );
    }

    // --- Acciones ---

    fn toggle_live(self: &Rc<Self>) {
        if self.session.borrow().is_none() || !self.can_live.get() || self.sequences.is_running() {
            self.refresh();
            return;
        }
        let on = !self.live_wanted.get();
        self.live_wanted.set(on);
        self.stage.set_starting(on);
        self.send(Command::LiveView(on));
        self.refresh();
    }

    /// Apaga la vista en la cámara sin olvidar que el usuario la quería encendida.
    fn stop_live(&self) {
        // El apilado de foco necesita la vista en vivo: se apaga al terminar.
        let needed = self.live.get() || self.live_wanted.get();
        if needed && !self.sequences.is_running() {
            self.send(Command::LiveView(false));
        }
    }

    fn toggle_tether(self: &Rc<Self>) {
        if self.tether.get() {
            self.send(Command::Tether(None));
        } else {
            let Profile { name, options } = self.store.settings().active().clone();
            self.toast(&format!(
                "Las fotos nuevas se descargarán con el perfil «{name}»"
            ));
            self.send(Command::Tether(Some(options)));
        }
        // El botón refleja lo que confirme la cámara, no el clic.
        self.refresh();
    }

    fn shoot(self: &Rc<Self>) {
        if !self.shutter.is_sensitive() {
            return;
        }
        let now = Instant::now();
        self.shooting.set(Some(now));
        self.send(Command::Capture);
        self.refresh();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(SHOT_TIMEOUT, move || {
            if let Some(this) = weak.upgrade()
                && this.shooting.get() == Some(now)
            {
                this.shot_done();
            }
        });
    }

    fn shot_done(&self) {
        if self.shooting.take().is_some() {
            self.refresh();
        }
    }

    fn toggle_movie(self: &Rc<Self>) {
        if !self.record.is_sensitive() {
            return;
        }
        self.record.set_sensitive(false);
        self.send(Command::Movie(self.recording.get().is_none()));
        // Por si la cámara no contesta: que siempre se pueda volver a intentar detener.
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_secs(6), move || {
            if let Some(this) = weak.upgrade() {
                this.record.set_sensitive(this.session.borrow().is_some());
            }
        });
    }

    fn tick_recording(self: &Rc<Self>) {
        let started = self.recording.get();
        self.stage.set_recording(started.map(|s| s.elapsed()));
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(250), move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            // Otra grabación tiene su propio temporizador.
            let current = this.recording.get();
            if current.is_some() && current != started {
                return glib::ControlFlow::Break;
            }
            this.stage.set_recording(current.map(|s| s.elapsed()));
            if current.is_some() {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
    }

    fn save_frame(self: &Rc<Self>) {
        let Some(jpeg) = self.stage.view.last_jpeg() else {
            return;
        };
        let folder = self.store.options().destination.join(SNAPSHOT_FOLDER);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let saved = gio::spawn_blocking(move || write_frame(&folder, &jpeg)).await;
            let Some(this) = weak.upgrade() else { return };
            match saved {
                Ok(Ok(path)) => this.offer_folder(path),
                Ok(Err(e)) => this.toast(&format!("No se pudo guardar el fotograma: {e}")),
                Err(_) => this.toast("No se pudo guardar el fotograma"),
            }
        });
    }

    fn offer_folder(self: &Rc<Self>, path: PathBuf) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let toast = adw::Toast::builder()
            .title(format!("Fotograma guardado: {name}"))
            .use_markup(false)
            .button_label("Mostrar")
            .build();
        let weak = Rc::downgrade(self);
        toast.connect_button_clicked(move |_| {
            let Some(this) = weak.upgrade() else { return };
            let window = this.root.root().and_downcast::<gtk::Window>();
            let weak = Rc::downgrade(&this);
            gtk::FileLauncher::new(Some(&gio::File::for_path(&path))).open_containing_folder(
                window.as_ref(),
                gio::Cancellable::NONE,
                move |result| {
                    if let (Err(e), Some(this)) = (result, weak.upgrade()) {
                        this.toast(&format!("No se pudo abrir la carpeta: {e}"));
                    }
                },
            );
        });
        self.root.add_toast(toast);
    }

    // --- Pantalla completa y teclado ---

    fn toggle_fullscreen(self: &Rc<Self>) {
        if self.fullscreen.borrow().is_some() {
            self.leave_fullscreen();
            return;
        }
        self.dock.set_child(Some(
            &adw::StatusPage::builder()
                .icon_name("view-fullscreen-symbolic")
                .title("En pantalla completa")
                .build(),
        ));
        let window = gtk::Window::builder()
            .title("CanonDox")
            .css_classes(["cx-cockpit-full"])
            .child(&self.cockpit)
            .build();
        if let Some(main) = self.root.root().and_downcast::<gtk::Window>() {
            window.set_application(main.application().as_ref());
            window.set_transient_for(Some(&main));
        }
        self.cockpit.set_margin_bottom(10);
        window.add_controller(self.key_controller());
        let weak = Rc::downgrade(self);
        window.connect_close_request(move |_| {
            if let Some(this) = weak.upgrade() {
                this.leave_fullscreen();
            }
            glib::Propagation::Stop
        });
        window.fullscreen();
        window.present();
        self.stage.set_fullscreen(true);
        self.sidebar_button.set_visible(false);
        self.stage.view.grab_focus();
        self.fullscreen.replace(Some(window));
    }

    fn leave_fullscreen(&self) {
        let Some(window) = self.fullscreen.take() else {
            return;
        };
        window.set_child(gtk::Widget::NONE);
        self.cockpit.set_margin_bottom(0);
        self.dock.set_child(Some(&self.cockpit));
        self.stage.set_fullscreen(false);
        self.sidebar_button.set_visible(true);
        window.destroy();
        self.stage.view.grab_focus();
    }

    fn key_controller(self: &Rc<Self>) -> gtk::EventControllerKey {
        let keys = gtk::EventControllerKey::new();
        // Captura: si no, el botón con el foco se quedaría con la barra espaciadora.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |controller, key, _, modifiers| {
            let Some(this) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let command = gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK;
            if modifiers.intersects(command) || typing(controller) {
                return glib::Propagation::Proceed;
            }
            if key == gdk::Key::space
                && let Some(focus) = focused(controller)
                && focus != *this.shutter.upcast_ref::<gtk::Widget>()
                && takes_space(&focus)
            {
                return glib::Propagation::Proceed;
            }
            this.on_key(key)
        });
        let weak = Rc::downgrade(self);
        keys.connect_key_released(move |_, key, _, _| {
            if let (gdk::Key::space, Some(this)) = (key, weak.upgrade()) {
                this.space_down.set(false);
            }
        });
        keys
    }

    fn on_key(self: &Rc<Self>, key: gdk::Key) -> glib::Propagation {
        match key {
            gdk::Key::space => {
                // Mantener la tecla apretada no es pedir una ráfaga.
                if !self.space_down.replace(true) {
                    self.shoot();
                }
            }
            gdk::Key::Escape if self.fullscreen.borrow().is_some() => self.leave_fullscreen(),
            gdk::Key::F11 => self.toggle_fullscreen(),
            gdk::Key::plus | gdk::Key::KP_Add => self.stage.view.zoom_by(1.25),
            gdk::Key::minus | gdk::Key::KP_Subtract => self.stage.view.zoom_by(0.8),
            _ => match key.to_unicode().map(|c| c.to_ascii_lowercase()) {
                Some('l') => self.toggle_live(),
                Some('a') if self.focus_button.is_sensitive() => self.send(Command::Autofocus),
                Some('v') => self.toggle_movie(),
                Some('t') if self.tether_button.is_sensitive() => self.toggle_tether(),
                Some('s') => self.save_frame(),
                Some('f') => self.toggle_fullscreen(),
                Some('g') => self.stage.activate(Tool::Grid),
                Some('h') => self.stage.activate(Tool::Histogram),
                Some('z') => self.stage.activate(Tool::Zebra),
                Some('p') => self.stage.activate(Tool::Peaking),
                Some('m') => self.stage.activate(Tool::Mirror),
                Some('r') => self.stage.activate(Tool::Rotate),
                Some('1') => self.stage.activate(Tool::ActualSize),
                Some('0') => self.stage.view.zoom_fit(),
                _ => return glib::Propagation::Proceed,
            },
        }
        glib::Propagation::Stop
    }
}

fn focused(controller: &gtk::EventControllerKey) -> Option<gtk::Widget> {
    controller.widget()?.root()?.focus()
}

/// El control con el foco usa la barra espaciadora: al recorrerlos con Tab debe seguir haciéndolo.
pub fn takes_space(focus: &gtk::Widget) -> bool {
    [
        gtk::Button::static_type(),
        gtk::CheckButton::static_type(),
        gtk::Switch::static_type(),
        gtk::ListBoxRow::static_type(),
        gtk::DropDown::static_type(),
        gtk::Expander::static_type(),
        adw::ToggleGroup::static_type(),
        adw::InlineViewSwitcher::static_type(),
    ]
    .into_iter()
    .any(|kind| focus.type_().is_a(kind) || focus.ancestor(kind).is_some())
}

/// Hay un campo de texto, una lista desplegada o un diálogo esperando el teclado.
fn typing(controller: &gtk::EventControllerKey) -> bool {
    let Some(root) = controller.widget().and_then(|w| w.root()) else {
        return false;
    };
    // Con un diálogo delante nada de la página debe reaccionar, tenga o no el foco.
    if root
        .downcast_ref::<adw::ApplicationWindow>()
        .is_some_and(|w| w.visible_dialog().is_some())
    {
        return true;
    }
    let Some(focus) = root.focus() else {
        return false;
    };
    focus.is::<gtk::Editable>()
        || focus.is::<gtk::TextView>()
        || focus.ancestor(gtk::Popover::static_type()).is_some()
        || focus.ancestor(adw::Dialog::static_type()).is_some()
}

/// Nunca sobrescribe: dos guardados en el mismo milisegundo fallan en vez de pisarse.
fn write_frame(folder: &Path, jpeg: &Arc<Vec<u8>>) -> std::io::Result<PathBuf> {
    fs::create_dir_all(folder)?;
    let stamp = chrono::Local::now().format("%Y-%m-%d_%H%M%S_%3f");
    let path = folder.join(format!("vivo_{stamp}.jpg"));
    let mut file = fs::File::create_new(&path)?;
    let written = file.write_all(jpeg).and_then(|()| file.sync_all());
    if let Err(e) = written {
        // No dejar un JPEG a medias; importa el error original, no el de la limpieza.
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_written_whole_and_never_overwritten() {
        let dir = std::env::temp_dir().join(format!("canondox-frames-{}", std::process::id()));
        let data = Arc::new(vec![7u8; 1000]);
        let first = write_frame(&dir, &data).unwrap();
        std::thread::sleep(Duration::from_millis(3));
        let second = write_frame(&dir, &data).unwrap();
        let content = fs::read(&first).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert_ne!(first, second);
        assert_eq!(content, *data);
    }
}
