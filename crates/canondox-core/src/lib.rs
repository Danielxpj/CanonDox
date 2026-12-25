//! Núcleo de CanonDox: acceso a la cámara, sesión, descargas y ajustes.
pub mod backend;
pub mod download;
pub mod error;
pub mod gphoto;
pub mod history;
pub mod mock;
pub mod session;
pub mod settings;
pub mod template;
pub mod types;

pub use backend::CameraBackend;
pub use error::{Error, Result};
pub use types::*;
