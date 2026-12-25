//! Motor de descarga: rutas, conflictos, verificación, copia de respaldo e historial.
use crate::{CameraBackend, FileEntry, Result, history::History};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Conflict {
    /** agrega -1, -2... */
    Rename,
    Skip,
    Overwrite,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadOptions {
    pub destination: PathBuf,
    pub template: String,
    pub session: String,
    pub conflict: Conflict,
    /// Omite lo registrado en el historial cuyo destino aún existe.
    pub skip_downloaded: bool,
    /// Relee el archivo escrito y compara su hash además del tamaño.
    pub verify: bool,
    /// Segunda copia, con la misma ruta relativa.
    pub backup: Option<PathBuf>,
    /// Borra de la cámara SOLO tras verificar todas las copias. Desactivado por defecto.
    pub delete_after: bool,
    /// Programa que se ejecuta por archivo: recibe la ruta como último argumento (sin shell).
    pub hook: Option<Vec<String>>,
}
impl Default for DownloadOptions {
    fn default() -> Self {
        let pictures = directories::UserDirs::new()
            .and_then(|d| d.picture_dir().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            destination: pictures.join("CanonDox"),
            template: "{year}/{date}/{name}.{ext}".into(),
            session: String::new(),
            conflict: Conflict::Rename,
            skip_downloaded: true,
            verify: true,
            backup: None,
            delete_after: false,
            hook: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum FileOutcome {
    Saved { path: PathBuf },
    Skipped { reason: String },
    Failed { message: String },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DownloadSummary {
    pub saved: usize,
    pub skipped: usize,
    pub failed: usize,
    pub deleted: usize,
    pub bytes: u64,
    pub cancelled: bool,
}

/// Descarga un archivo completo. El trabajo por lotes y los eventos los maneja la sesión,
/// que llama aquí archivo por archivo para poder atender otros comandos entre medio.
pub struct Downloader {
    pub options: DownloadOptions,
    pub camera: String,
    pub model: String,
    pub history: Option<History>,
    pub counter: u64,
}
impl Downloader {
    /// Valida opciones y prepara el destino.
    pub fn new(
        options: DownloadOptions,
        camera: String,
        model: String,
        history: Option<History>,
    ) -> Result<Self> {
        let _ = (options, camera, model, history);
        todo!()
    }
    /// El segundo valor indica si se borró de la cámara. Err solo si hay que detener el lote
    /// (Cancelled, Disconnected, disco lleno); lo demás va en `FileOutcome::Failed`.
    pub fn fetch(
        &mut self,
        backend: &mut dyn CameraBackend,
        file: &FileEntry,
        progress: &mut dyn FnMut(u64, u64) -> bool,
    ) -> Result<(FileOutcome, bool)> {
        let _ = (backend, file, progress);
        todo!()
    }
    /// Ruta final prevista, para la vista previa en las interfaces.
    pub fn preview(options: &DownloadOptions, file: &FileEntry, model: &str) -> Result<PathBuf> {
        let _ = (options, file, model);
        todo!()
    }
}
