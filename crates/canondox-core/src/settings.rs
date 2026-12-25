//! Ajustes persistentes en `$XDG_CONFIG_HOME/canondox/config.toml`.
use crate::{Result, download::DownloadOptions};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Perfil de rutas con nombre ("Viajes", "Estudio"...).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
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
            profiles: vec![Profile {
                name: "Predeterminado".into(),
                options: DownloadOptions::default(),
            }],
            connect_on_start: true,
            thumbnail_size: 180,
        }
    }
}
impl Settings {
    pub fn default_path() -> Result<PathBuf> {
        todo!()
    }
    pub fn load(path: &Path) -> Result<Self> {
        let _ = path;
        todo!()
    }
    /// Escritura atómica.
    pub fn save(&self, path: &Path) -> Result<()> {
        let _ = path;
        todo!()
    }
    pub fn active(&self) -> &Profile {
        self.profiles
            .iter()
            .find(|p| p.name == self.active_profile)
            .unwrap_or(&self.profiles[0])
    }
}
