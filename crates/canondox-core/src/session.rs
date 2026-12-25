//! Hilo dueño de la cámara. La interfaz envía `Command` y escucha `Event`.
use crate::{
    CameraBackend, Result,
    download::{DownloadOptions, DownloadSummary, FileOutcome},
    types::*,
};
use std::{path::PathBuf, time::Duration};

mod eos;
mod inbox;
mod jobs;
mod sequence;
#[cfg(test)]
mod tests;
mod worker;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusStep {
    Near1,
    Near2,
    Near3,
    Far1,
    Far2,
    Far3,
}

/// Secuencias automáticas de disparo.
#[derive(Debug, Clone, PartialEq)]
pub enum Sequence {
    /// `count` = None: hasta cancelar.
    Timelapse {
        interval: Duration,
        count: Option<u32>,
        start_delay: Duration,
    },
    /// Recorre `values` del ajuste `key` (p. ej. shutterspeed) y restaura el original.
    Bracket {
        key: String,
        values: Vec<String>,
    },
    FocusStack {
        shots: u32,
        step: FocusStep,
        steps_between: u32,
        settle: Duration,
    },
    Bulb {
        exposure: Duration,
    },
}

#[derive(Debug, Clone)]
pub enum Command {
    Refresh,
    ListFiles,
    /// Prioridad baja; se pueden pedir muchas y cancelar con `CancelThumbnails`.
    Thumbnail(FileId),
    CancelThumbnails,
    Exif(FileId),
    Download {
        files: Vec<FileEntry>,
        options: DownloadOptions,
    },
    Upload {
        folder: String,
        sources: Vec<PathBuf>,
    },
    /// Espera a las descargas pedidas antes para esos archivos, y conserva en la cámara los que
    /// acaben sin una copia comprobada en este equipo.
    Delete(Vec<FileId>),
    MakeDir {
        parent: String,
        name: String,
    },
    RemoveDir {
        parent: String,
        name: String,
    },
    LoadConfig,
    SetConfig {
        name: String,
        value: ConfigValue,
    },
    Capture,
    Autofocus,
    Focus(FocusStep),
    LiveView(bool),
    /// Grabación en la tarjeta de la cámara.
    Movie(bool),
    /// Descarga automática de cada foto nueva; None la desactiva.
    Tether(Option<DownloadOptions>),
    RunSequence(Sequence),
    SyncClock,
    /// Cancela descarga, subida, listado o secuencia en curso.
    Cancel,
    /// Cancela las descargas pedidas, y los borrados pendientes, que pueden depender de ellas.
    /// No toca la secuencia ni la descarga automática, tampoco la que ya esté en curso.
    CancelDownloads,
    /// Cancela las subidas en curso y en espera.
    CancelUpload,
    /// Detiene la secuencia en curso y las que esperan; las descargas siguen.
    CancelSequence,
    Close,
}

#[derive(Debug, Clone)]
pub enum Event {
    Info(CameraInfo),
    Storages(Vec<StorageInfo>),
    FilesReset,
    FilesBatch(Vec<FileEntry>),
    FilesDone {
        total: usize,
    },
    FileAdded(FileEntry),
    FileDeleted(FileId),
    Thumbnail {
        id: FileId,
        data: Vec<u8>,
    },
    ThumbnailFailed(FileId),
    Exif {
        id: FileId,
        data: Vec<u8>,
    },
    DownloadStarted {
        files: usize,
        bytes: u64,
    },
    DownloadProgress {
        index: usize,
        file: FileId,
        file_done: u64,
        file_size: u64,
        total_done: u64,
        total_bytes: u64,
    },
    FileFinished {
        file: FileId,
        outcome: FileOutcome,
    },
    /// Exactamente uno por cada `Command::Download`, también si se canceló antes de empezar, y uno
    /// por cada lote de la descarga automática (`automatic`).
    DownloadFinished(DownloadSummary),
    UploadProgress {
        done: usize,
        total: usize,
    },
    /// Exactamente uno por cada `Command::Upload`. `done` cuenta los archivos ya intentados.
    UploadFinished {
        done: usize,
        total: usize,
        cancelled: bool,
    },
    /// Exactamente uno por cada `Command::Delete`. `kept` = conservados por no tener copia.
    DeleteFinished {
        deleted: usize,
        kept: usize,
        cancelled: bool,
    },
    /// Fotos que la descarga automática tiene por bajar; llega cada vez que cambia.
    TetherQueue(usize),
    Config(ConfigNode),
    ConfigChanged {
        name: String,
    },
    Captured(FileId),
    LiveFrame(Vec<u8>),
    LiveViewState(bool),
    /// No llega si falla la orden de detener una grabación que no empezó esta sesión: se ignora si
    /// la cámara sigue grabando.
    MovieState(bool),
    TetherState(bool),
    /// Disparos hechos; en `Sequence::Bulb`, segundos de exposición.
    SequenceProgress {
        done: u32,
        total: Option<u32>,
    },
    /// Exactamente uno por cada `Command::RunSequence`. `cancelled` = no llegó al final,
    /// por orden del usuario o por un error (que llega antes como `Failed`).
    SequenceFinished {
        cancelled: bool,
    },
    /// Mensaje informativo para el usuario.
    Notice(String),
    /// Falló un comando; la sesión sigue viva.
    Failed {
        action: String,
        message: String,
    },
    /// Fin de la sesión. `reason` = None si la cerró el usuario.
    Closed {
        reason: Option<String>,
    },
}

/// Asa clonable; soltar la última cierra la sesión.
///
/// Lo que mantiene viva la sesión es `commands`. Una tarea que solo escuche debe quedarse con
/// un clon de `events` y no del `Session` entero: así, al soltar la interfaz su asa, el hilo
/// termina, emite `Closed` y el canal de eventos se cierra solo.
#[derive(Debug, Clone)]
pub struct Session {
    pub commands: async_channel::Sender<Command>,
    pub events: async_channel::Receiver<Event>,
}

impl Session {
    /// Arranca el hilo. `open` se ejecuta en él; si falla se emite `Closed` con el motivo.
    pub fn spawn<F>(open: F) -> Self
    where
        F: FnOnce() -> Result<Box<dyn CameraBackend>> + Send + 'static,
    {
        Self::spawn_with(open, jobs::downloader_factory())
    }

    fn spawn_with<F>(open: F, factory: jobs::FetcherFactory) -> Self
    where
        F: FnOnce() -> Result<Box<dyn CameraBackend>> + Send + 'static,
    {
        let (commands, command_rx) = async_channel::unbounded();
        let (event_tx, events) = async_channel::unbounded();
        let fallback = event_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("canondox-sesion".into())
            .spawn(move || worker::run(open, factory, command_rx, event_tx));
        if let Err(error) = spawned {
            let _ = fallback.try_send(Event::Closed {
                reason: Some(format!("no se pudo iniciar la sesión: {error}")),
            });
        }
        Self { commands, events }
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.try_send(command);
    }
}
