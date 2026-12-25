//! Backend real sobre libgphoto2.
use crate::{CameraBackend, CameraDescriptor, Result};

/// Cámaras PTP detectadas. Si no hay ninguna pero sí una Canon en modo iPhone, `Error::IphoneMode`.
pub fn detect() -> Result<Vec<CameraDescriptor>> {
    todo!()
}
/// Abre la indicada, o la primera detectada.
pub fn open(camera: Option<&CameraDescriptor>) -> Result<Box<dyn CameraBackend>> {
    let _ = camera;
    todo!()
}
