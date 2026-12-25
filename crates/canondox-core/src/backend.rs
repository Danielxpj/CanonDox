use crate::{Result, types::*};
use std::{path::Path, time::Duration};

/// Progreso de transferencia `(hechos, total)`; devolver `false` cancela.
pub type Progress<'a> = &'a mut dyn FnMut(u64, u64) -> bool;

/// Cámara abierta. Todas las llamadas bloquean y se hacen desde el hilo de sesión.
pub trait CameraBackend: Send {
    fn info(&mut self) -> Result<CameraInfo>;
    fn storages(&mut self) -> Result<Vec<StorageInfo>>;
    /// Recorre toda la tarjeta entregando lotes; `on_batch` devuelve `false` para cancelar.
    fn list_files(&mut self, on_batch: &mut dyn FnMut(Vec<FileEntry>) -> bool) -> Result<()>;
    fn file_entry(&mut self, id: &FileId) -> Result<FileEntry>;
    /// Miniatura codificada (normalmente JPEG).
    fn thumbnail(&mut self, id: &FileId) -> Result<Vec<u8>>;
    /// Bloque EXIF crudo, si la cámara lo entrega sin bajar el archivo.
    fn exif(&mut self, id: &FileId) -> Result<Vec<u8>>;
    /// Escribe el original en `dest` (ruta temporal, no debe existir) sin cargarlo entero en RAM si es posible.
    fn download(&mut self, id: &FileId, dest: &Path, progress: Progress<'_>) -> Result<()>;
    fn upload(&mut self, folder: &str, name: &str, source: &Path) -> Result<()>;
    fn delete(&mut self, id: &FileId) -> Result<()>;
    fn make_dir(&mut self, parent: &str, name: &str) -> Result<()>;
    fn remove_dir(&mut self, parent: &str, name: &str) -> Result<()>;
    fn config(&mut self) -> Result<ConfigNode>;
    fn set_config(&mut self, name: &str, value: &ConfigValue) -> Result<()>;
    fn capture_image(&mut self) -> Result<FileId>;
    fn trigger_capture(&mut self) -> Result<()>;
    /// Un fotograma JPEG de la vista en vivo.
    fn preview_frame(&mut self) -> Result<Vec<u8>>;
    fn wait_event(&mut self, timeout: Duration) -> Result<CameraSignal>;
}
