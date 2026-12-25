#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no hay ninguna cámara conectada")]
    NoCamera,
    /// La cámara se anuncia como accesorio de iPhone (interfaz iAP) y no como PTP.
    #[error(
        "la cámara está en modo «App(s) de Canon para iPhone»: desconecta el cable, elige «Importar fotos/Control remoto» en «Elegir app de conexión USB» y vuelve a conectarla"
    )]
    IphoneMode,
    #[error("otro programa está usando la cámara")]
    Busy,
    #[error("se perdió la conexión con la cámara")]
    Disconnected,
    #[error("la cámara no admite: {0}")]
    Unsupported(String),
    #[error("operación cancelada")]
    Cancelled,
    #[error("la verificación falló: {0}")]
    Verification(String),
    #[error("ruta no válida: {0}")]
    InvalidPath(String),
    #[error("error de la cámara: {0}")]
    Camera(String),
    /// Está disparando, enfocando o escribiendo en la tarjeta: se puede volver a intentar.
    #[error("error de la cámara: {0}")]
    CameraBusy(String),
    #[error("error de ajustes: {0}")]
    Settings(String),
    #[error("error de historial: {0}")]
    History(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
pub type Result<T, E = Error> = std::result::Result<T, E>;
