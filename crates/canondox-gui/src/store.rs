//! Ajustes compartidos entre páginas; se guardan en un hilo para no frenar la interfaz.
use canondox_core::{
    download::DownloadOptions,
    settings::{Profile, Settings},
};
use gtk::glib;
use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::mpsc, thread::JoinHandle, time::Duration};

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
    /// El segundo valor es un aviso si los ajustes no se pudieron leer.
    pub fn load() -> (Self, Option<String>) {
        let ui_path = glib::user_config_dir().join("canondox/interfaz.ini");
        let ui = Ui::load(&ui_path);
        let (path, settings, warning) = match Settings::default_path() {
            Err(e) => (None, Settings::default(), Some(e.to_string())),
            Ok(path) => match Settings::load(&path) {
                Ok(settings) => (Some(path), settings, None),
                Err(e) => {
                    // El archivo dañado se conserva: guardar encima borraría los perfiles del usuario.
                    let aside = path.with_extension("toml.dañado");
                    let kept = std::fs::rename(&path, &aside).is_ok();
                    let text = if kept {
                        format!("{e}. Se guardó una copia en {}", aside.display())
                    } else {
                        e.to_string()
                    };
                    (kept.then_some(path), Settings::default(), Some(text))
                }
            },
        };
        let (saver, thread) = spawn_saver(path, ui_path);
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

fn spawn_saver(path: Option<PathBuf>, ui_path: PathBuf) -> Saver {
    let (tx, rx) = mpsc::channel::<(Settings, Ui)>();
    let spawned = std::thread::Builder::new()
        .name("ajustes".into())
        .spawn(move || {
            while let Ok(mut last) = rx.recv() {
                // Junta las pulsaciones seguidas en una sola escritura.
                while let Ok(newer) = rx.recv_timeout(Duration::from_millis(250)) {
                    last = newer;
                }
                if let Some(path) = &path
                    && let Err(e) = last.0.save(path)
                {
                    tracing::error!("no se guardaron los ajustes: {e}");
                }
                if let Some(dir) = ui_path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                if let Err(e) = std::fs::write(&ui_path, last.1.to_data()) {
                    tracing::warn!("no se guardó la interfaz: {e}");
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
}
