//! Registro SQLite de lo ya descargado, en `$XDG_DATA_HOME/canondox/history.db`.
use crate::{FileEntry, Result};
use std::path::{Path, PathBuf};

pub struct History {
    #[allow(dead_code)]
    db: rusqlite::Connection,
}
impl History {
    pub fn default_path() -> Result<PathBuf> {
        todo!()
    }
    pub fn open(path: &Path) -> Result<Self> {
        let _ = path;
        todo!()
    }
    /// La identidad incluye cámara, carpeta, nombre, tamaño y fecha (los nombres IMG_xxxx se repiten).
    pub fn find(&self, camera: &str, file: &FileEntry) -> Result<Option<PathBuf>> {
        let _ = (camera, file);
        todo!()
    }
    pub fn record(&self, camera: &str, file: &FileEntry, dest: &Path, hash: &str) -> Result<()> {
        let _ = (camera, file, dest, hash);
        todo!()
    }
}
