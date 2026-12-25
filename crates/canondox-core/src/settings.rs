//! Ajustes persistentes en `$XDG_CONFIG_HOME/canondox/config.toml`.
use crate::{Error, Result, download::DownloadOptions};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::File,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{
        LazyLock,
        atomic::{AtomicU64, Ordering},
    },
};

/// Perfil de rutas con nombre ("Viajes", "Estudio"...).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub options: DownloadOptions,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub active_profile: String,
    /// Nunca vacío tras `load`.
    pub profiles: Vec<Profile>,
    pub connect_on_start: bool,
    pub thumbnail_size: u32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            active_profile: "Predeterminado".into(),
            profiles: vec![default_profile()],
            connect_on_start: true,
            thumbnail_size: 180,
        }
    }
}
impl Settings {
    pub fn default_path() -> Result<PathBuf> {
        directories::BaseDirs::new()
            .map(|d| d.config_dir().join("canondox/config.toml"))
            .ok_or_else(|| Error::Settings("no se pudo determinar la carpeta personal".into()))
    }

    /// Si el archivo no existe devuelve los valores predeterminados. Si está dañado lo aparta
    /// como `config.toml.bak-…` y devuelve `Err` con la explicación: quien llama debe mostrarla y
    /// seguir con `Settings::default()` (ver [`Settings::load_or_default`]).
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                return Err(Error::Settings(format!(
                    "no se pudo leer «{}»: {e}",
                    path.display()
                )));
            }
        };
        match parse(&bytes) {
            Ok(settings) => Ok(settings.normalized()),
            Err(reason) => {
                let kept = set_aside(path)?;
                Err(Error::Settings(format!(
                    "el archivo de ajustes está dañado ({reason}). Se conservó en «{}» y se usarán los valores predeterminados",
                    kept.display()
                )))
            }
        }
    }

    /// Como `load`, pero siempre entrega ajustes utilizables junto al aviso para el usuario.
    pub fn load_or_default(path: &Path) -> (Self, Option<String>) {
        match Self::load(path) {
            Ok(settings) => (settings, None),
            Err(e) => (Self::default(), Some(e.to_string())),
        }
    }

    /// Escritura atómica. Si lo que hay en disco no se entiende, lo aparta antes de reemplazarlo.
    pub fn save(&self, path: &Path) -> Result<()> {
        let text = toml::to_string_pretty(&self.clone().normalized())
            .map_err(|e| Error::Settings(format!("no se pudieron convertir los ajustes: {e}")))?;
        // Con dotfiles enlazados hay que reemplazar el archivo real, no el enlace.
        let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let dir = match target.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        };
        std::fs::create_dir_all(dir)?;
        let permissions = match std::fs::read(&target) {
            Ok(current) => {
                let permissions = std::fs::metadata(&target)?.permissions();
                if parse(&current).is_err() {
                    set_aside(&target)?;
                }
                Some(permissions)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => {
                return Err(Error::Settings(format!(
                    "no se reemplazó «{}» porque no se puede leer: {e}",
                    target.display()
                )));
            }
        };
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let temp = dir.join(format!(
            ".canondox-config-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let written = (|| {
            let mut file = File::create(&temp)?;
            file.write_all(text.as_bytes())?;
            if let Some(permissions) = permissions {
                file.set_permissions(permissions)?;
            }
            file.sync_all()?;
            std::fs::rename(&temp, &target)
        })();
        if let Err(e) = written {
            let _ = std::fs::remove_file(&temp);
            return Err(e.into());
        }
        if let Err(e) = File::open(dir).and_then(|d| d.sync_all()) {
            tracing::debug!("no se pudo sincronizar {}: {e}", dir.display());
        }
        Ok(())
    }

    /// Lo que hay que guardar cuando otro programa pudo escribir `disk` mientras tanto: de `mine` se
    /// toma solo lo que cambió desde `base`, la última versión que se conocía.
    pub fn merged(base: &Self, mine: &Self, disk: Self) -> Self {
        if disk == *base {
            return mine.clone();
        }
        let mut merged = disk;
        if mine.active_profile != base.active_profile {
            merged.active_profile = mine.active_profile.clone();
        }
        if mine.connect_on_start != base.connect_on_start {
            merged.connect_on_start = mine.connect_on_start;
        }
        if mine.thumbnail_size != base.thumbnail_size {
            merged.thumbnail_size = mine.thumbnail_size;
        }
        let find = |list: &[Profile], name: &str| list.iter().position(|p| p.name == name);
        merged.profiles.retain(|p| {
            find(&base.profiles, &p.name).is_none() || find(&mine.profiles, &p.name).is_some()
        });
        for profile in &mine.profiles {
            if base.profiles.contains(profile) {
                continue;
            }
            match find(&merged.profiles, &profile.name) {
                Some(at) => merged.profiles[at] = profile.clone(),
                None => merged.profiles.push(profile.clone()),
            }
        }
        merged.normalized()
    }

    pub fn active(&self) -> &Profile {
        static FALLBACK: LazyLock<Profile> = LazyLock::new(default_profile);
        self.profiles
            .iter()
            .find(|p| p.name == self.active_profile)
            .or(self.profiles.first())
            .unwrap_or(&FALLBACK)
    }

    /// Garantiza al menos un perfil, nombres únicos y un perfil activo que exista.
    fn normalized(mut self) -> Self {
        if self.profiles.is_empty() {
            self.profiles.push(default_profile());
        }
        let mut used = HashSet::new();
        for profile in &mut self.profiles {
            if profile.name.trim().is_empty() {
                profile.name = "Sin nombre".into();
            }
            let base = profile.name.clone();
            let mut n = 2;
            while !used.insert(profile.name.clone()) {
                profile.name = format!("{base} ({n})");
                n += 1;
            }
        }
        self.active_profile = self.active().name.clone();
        self.thumbnail_size = self.thumbnail_size.clamp(48, 1024);
        self
    }
}

fn default_profile() -> Profile {
    Profile {
        name: "Predeterminado".into(),
        options: DownloadOptions::default(),
    }
}

fn parse(bytes: &[u8]) -> std::result::Result<Settings, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "no es texto UTF-8".to_string())?;
    toml::from_str(text).map_err(|e| {
        let line = e
            .span()
            .map(|s| text.as_bytes()[..s.start.min(text.len())].iter())
            .map(|before| before.filter(|b| **b == b'\n').count() + 1);
        match line {
            Some(line) => format!("línea {line}: {}", e.message()),
            None => e.message().to_string(),
        }
    })
}

/// Aparta el archivo sin pisar respaldos anteriores.
fn set_aside(path: &Path) -> Result<PathBuf> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    for n in 0..1000 {
        let suffix = if n == 0 {
            String::new()
        } else {
            format!("-{n}")
        };
        let backup = path.with_file_name(format!("{name}.bak-{stamp}{suffix}"));
        // Reservar el nombre evita pisar el respaldo que otro proceso cree a la vez.
        match File::options().write(true).create_new(true).open(&backup) {
            Ok(_) => {
                return match std::fs::rename(path, &backup) {
                    Ok(()) => Ok(backup),
                    Err(e) => {
                        let _ = std::fs::remove_file(&backup);
                        Err(Error::Settings(format!(
                            "el archivo de ajustes «{}» está dañado y no se pudo apartar: {e}",
                            path.display()
                        )))
                    }
                };
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(Error::Settings(format!(
                    "el archivo de ajustes «{}» está dañado y no se pudo apartar: {e}",
                    path.display()
                )));
            }
        }
    }
    Err(Error::Settings(format!(
        "hay demasiados respaldos de «{}»",
        path.display()
    )))
}
