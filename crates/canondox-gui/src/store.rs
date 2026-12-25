//! Ajustes compartidos entre páginas; se guardan en un hilo para no frenar la interfaz.
use canondox_core::{
    download::DownloadOptions,
    settings::{Profile, Settings},
};
use gtk::glib;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc,
    thread::JoinHandle,
    time::Duration,
};

/// Preferencias propias de la ventana, que el núcleo no conoce.
#[derive(Debug, Clone, PartialEq)]
pub struct Ui {
    /// "sistema", "claro" u "oscuro".
    pub theme: String,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
    pub group_pairs: bool,
    pub newest_first: bool,
    pub notify: bool,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            theme: "sistema".into(),
            width: 1240,
            height: 800,
            maximized: false,
            group_pairs: true,
            newest_first: true,
            notify: true,
        }
    }
}

const GROUP: &str = "Interfaz";

impl Ui {
    fn load(path: &std::path::Path) -> Self {
        let mut ui = Self::default();
        let file = glib::KeyFile::new();
        if file.load_from_file(path, glib::KeyFileFlags::NONE).is_err() {
            return ui;
        }
        let flag = |key, or| file.boolean(GROUP, key).unwrap_or(or);
        ui.maximized = flag("maximizada", ui.maximized);
        ui.group_pairs = flag("agrupar-parejas", ui.group_pairs);
        ui.newest_first = flag("recientes-primero", ui.newest_first);
        ui.notify = flag("notificar", ui.notify);
        if let Ok(theme) = file.string(GROUP, "tema") {
            ui.theme = theme.into();
        }
        let length = |key, or| {
            file.integer(GROUP, key)
                .map_or(or, |v: i32| v.clamp(360, 8000))
        };
        ui.width = length("ancho", ui.width);
        ui.height = length("alto", ui.height);
        ui
    }
    fn to_data(&self) -> String {
        let file = glib::KeyFile::new();
        file.set_string(GROUP, "tema", &self.theme);
        file.set_integer(GROUP, "ancho", self.width);
        file.set_integer(GROUP, "alto", self.height);
        file.set_boolean(GROUP, "maximizada", self.maximized);
        file.set_boolean(GROUP, "agrupar-parejas", self.group_pairs);
        file.set_boolean(GROUP, "recientes-primero", self.newest_first);
        file.set_boolean(GROUP, "notificar", self.notify);
        file.to_data().into()
    }
}

type Listener = Rc<dyn Fn(&Settings)>;

struct Inner {
    settings: RefCell<Settings>,
    ui: RefCell<Ui>,
    listeners: RefCell<Vec<Listener>>,
    saver: RefCell<Option<mpsc::Sender<(Settings, Ui)>>>,
    thread: RefCell<Option<JoinHandle<()>>>,
}

#[derive(Clone)]
pub struct Store(Rc<Inner>);

impl Store {
    /// El segundo valor es un aviso si los ajustes no se pudieron leer. La demostración guarda los
    /// suyos aparte, para no tocar los de verdad.
    pub fn load(demo: bool) -> (Self, Option<String>) {
        let mut dir = glib::user_config_dir().join("canondox");
        if demo {
            dir.push("demo");
        }
        Self::load_from(&dir)
    }

    fn load_from(dir: &Path) -> (Self, Option<String>) {
        let ui_path = dir.join("interfaz.ini");
        let path = dir.join("config.toml");
        let ui = Ui::load(&ui_path);
        // Un archivo dañado ya queda apartado: lo que se cambie ahora se guarda con normalidad.
        let (settings, warning) = Settings::load_or_default(&path);
        let (saver, thread) = spawn_saver(path, ui_path, settings.clone(), ui.clone());
        let store = Self(Rc::new(Inner {
            settings: RefCell::new(settings),
            ui: RefCell::new(ui),
            listeners: RefCell::default(),
            saver: RefCell::new(saver),
            thread: RefCell::new(thread),
        }));
        (store, warning)
    }

    pub fn settings(&self) -> Settings {
        self.0.settings.borrow().clone()
    }
    pub fn options(&self) -> DownloadOptions {
        self.0.settings.borrow().active().options.clone()
    }
    pub fn ui(&self) -> Ui {
        self.0.ui.borrow().clone()
    }

    pub fn update_ui(&self, change: impl FnOnce(&mut Ui)) {
        change(&mut self.0.ui.borrow_mut());
        self.save();
    }

    pub fn update(&self, change: impl FnOnce(&mut Settings)) {
        let before = self.settings();
        change(&mut self.0.settings.borrow_mut());
        let now = self.settings();
        if now == before {
            return;
        }
        self.save();
        let listeners = self.0.listeners.borrow().clone();
        for listener in listeners {
            listener(&now);
        }
    }

    /// Cambia las opciones del perfil activo.
    pub fn update_options(&self, change: impl FnOnce(&mut DownloadOptions)) {
        self.update(|s| {
            let name = s.active().name.clone();
            if let Some(profile) = s.profiles.iter_mut().find(|p| p.name == name) {
                change(&mut profile.options);
            }
        });
    }

    pub fn subscribe(&self, listener: impl Fn(&Settings) + 'static) {
        self.0.listeners.borrow_mut().push(Rc::new(listener));
    }

    fn save(&self) {
        if let Some(saver) = &*self.0.saver.borrow() {
            let _ = saver.send((self.settings(), self.ui()));
        }
    }

    /// Espera a que se escriba lo pendiente; se llama al salir.
    pub fn flush(&self) {
        self.0.saver.take();
        if let Some(thread) = self.0.thread.take() {
            let _ = thread.join();
        }
    }
}

type Saver = (Option<mpsc::Sender<(Settings, Ui)>>, Option<JoinHandle<()>>);

fn spawn_saver(path: PathBuf, ui_path: PathBuf, settings: Settings, ui: Ui) -> Saver {
    let (tx, rx) = mpsc::channel::<(Settings, Ui)>();
    let spawned = std::thread::Builder::new()
        .name("ajustes".into())
        .spawn(move || {
            let mut saved = (settings, ui);
            while let Ok(mut last) = rx.recv() {
                // Junta las pulsaciones seguidas en una sola escritura.
                while let Ok(newer) = rx.recv_timeout(Duration::from_millis(250)) {
                    last = newer;
                }
                if last.0 != saved.0 {
                    match save_settings(&path, &saved.0, &last.0) {
                        Ok(()) => saved.0 = last.0,
                        Err(e) => tracing::error!("no se guardaron los ajustes: {e}"),
                    }
                }
                if last.1 != saved.1 {
                    if let Some(dir) = ui_path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    match std::fs::write(&ui_path, last.1.to_data()) {
                        Ok(()) => saved.1 = last.1,
                        Err(e) => tracing::warn!("no se guardó la interfaz: {e}"),
                    }
                }
            }
        });
    match spawned {
        Ok(thread) => (Some(tx), Some(thread)),
        Err(e) => {
            tracing::error!("no se pudo iniciar el guardado de ajustes: {e}");
            (None, None)
        }
    }
}

/// Guarda los cambios sin deshacer los que otro programa (la terminal, un editor) haya hecho al
/// archivo desde que se leyó.
fn save_settings(path: &Path, base: &Settings, mine: &Settings) -> canondox_core::Result<()> {
    // Sin archivo, o si está dañado y `save` lo aparta, vale entero lo de esta ventana.
    let merged = match Settings::load(path) {
        Ok(disk) if path.exists() => Settings::merged(base, mine, disk),
        _ => mine.clone(),
    };
    merged.save(path)
}

/// Nombre libre a partir de `base`: "Viajes", "Viajes 2", "Viajes 3"...
pub fn free_name(profiles: &[Profile], base: &str) -> String {
    let taken = |n: &str| profiles.iter().any(|p| p.name == n);
    if !taken(base) {
        return base.into();
    }
    (2..)
        .map(|i| format!("{base} {i}"))
        .find(|n| !taken(n))
        .unwrap_or_else(|| base.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_profile_names() {
        let make = |name: &str| Profile {
            name: name.into(),
            options: DownloadOptions::default(),
        };
        let list = [make("Viajes"), make("Viajes 2")];
        assert_eq!(free_name(&list, "Viajes"), "Viajes 3");
        assert_eq!(free_name(&list, "Estudio"), "Estudio");
    }

    #[test]
    fn ui_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("interfaz.ini");
        let ui = Ui {
            theme: "oscuro".into(),
            width: 900,
            group_pairs: false,
            ..Ui::default()
        };
        std::fs::write(&path, ui.to_data()).unwrap();
        assert_eq!(Ui::load(&path), ui);
        assert_eq!(Ui::load(&dir.path().join("nada")), Ui::default());
    }

    #[test]
    fn a_damaged_file_does_not_prevent_saving() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "active_profile = [").unwrap();
        let (store, warning) = Store::load_from(dir.path());
        assert!(warning.is_some());
        store.update(|s| s.thumbnail_size = 222);
        store.flush();
        assert_eq!(Settings::load(&path).unwrap().thumbnail_size, 222);
    }

    #[test]
    fn closing_does_not_undo_changes_made_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let (store, _) = Store::load_from(dir.path());
        let outside = Settings {
            connect_on_start: false,
            ..Settings::default()
        };
        outside.save(&path).unwrap();
        // Al salir solo cambia el tamaño de la ventana.
        store.update_ui(|u| u.width = 900);
        store.flush();
        assert_eq!(Settings::load(&path).unwrap(), outside);
        assert_eq!(Ui::load(&dir.path().join("interfaz.ini")).width, 900);

        let (store, _) = Store::load_from(dir.path());
        Settings {
            thumbnail_size: 99,
            ..outside.clone()
        }
        .save(&path)
        .unwrap();
        store.update_options(|o| o.session = "boda".into());
        store.flush();
        let now = Settings::load(&path).unwrap();
        assert_eq!(now.thumbnail_size, 99);
        assert_eq!(now.active().options.session, "boda");
    }
}
