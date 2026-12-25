//! Errores de la línea de comandos y sus códigos de salida.
use canondox_core::Error;
use std::fmt;

pub const OK: u8 = 0;
pub const GENERAL: u8 = 1;
pub const USAGE: u8 = 2;
pub const NO_CAMERA: u8 = 3;
pub const PARTIAL: u8 = 4;
pub const NO_MATCH: u8 = 5;
pub const CANCELLED: u8 = 130;
pub const BROKEN_PIPE: u8 = 141;

pub const HELP: &str = "\
Códigos de salida:
  0    todo correcto
  1    error general o de la cámara
  2    uso incorrecto (opciones o valores no válidos)
  3    no se pudo conectar: sin cámara, ocupada, en modo iPhone o desconectada
  4    terminó, pero falló al menos un archivo
  5    ningún archivo coincide con la selección
  130  cancelado con Ctrl+C o por no confirmar
  141  el programa que leía la salida cerró la tubería";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: u8,
    /// Vacío: salir sin mostrar nada.
    pub message: String,
}

pub type Outcome<T = u8> = Result<T, Failure>;

impl Failure {
    pub fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    pub fn general(message: impl Into<String>) -> Self {
        Self::new(GENERAL, message)
    }
    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(USAGE, message)
    }
    pub fn no_match() -> Self {
        Self::new(NO_MATCH, "ningún archivo coincide con la selección")
    }
    pub fn cancelled() -> Self {
        Self::from(Error::Cancelled)
    }
    /// La sesión solo transmite el texto del motivo, así que se compara con los errores conocidos.
    pub fn from_close_reason(reason: Option<String>) -> Self {
        let Some(message) = reason else {
            return Self::new(NO_CAMERA, "la sesión con la cámara se cerró");
        };
        let connection = [
            Error::NoCamera,
            Error::IphoneMode,
            Error::Busy,
            Error::Disconnected,
        ]
        .iter()
        .any(|e| message.contains(&e.to_string()));
        Self::new(if connection { NO_CAMERA } else { GENERAL }, message)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        let code = match error {
            Error::NoCamera | Error::IphoneMode | Error::Busy | Error::Disconnected => NO_CAMERA,
            Error::Cancelled => CANCELLED,
            _ => GENERAL,
        };
        Self::new(code, error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_reasons_map_to_exit_codes() {
        let code = |s: &str| Failure::from_close_reason(Some(s.into())).code;
        assert_eq!(code(&Error::Busy.to_string()), NO_CAMERA);
        assert_eq!(code("otra cosa"), GENERAL);
        assert_eq!(Failure::from_close_reason(None).code, NO_CAMERA);
        assert_eq!(Failure::from(Error::Cancelled).code, CANCELLED);
    }
}
