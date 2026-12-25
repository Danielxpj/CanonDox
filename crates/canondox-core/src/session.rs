//! Hilo dueño de la cámara. La interfaz envía `Command` y escucha `Event`.
use crate::{
    CameraBackend, Result,
    download::{DownloadOptions, DownloadSummary, FileOutcome},
    types::*,
};
use std::{path::PathBuf, time::Duration};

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
    DownloadFinished(DownloadSummary),
    UploadProgress {
        done: usize,
        total: usize,
    },
    Config(ConfigNode),
    ConfigChanged {
        name: String,
    },
    Captured(FileId),
    LiveFrame(Vec<u8>),
    LiveViewState(bool),
    MovieState(bool),
    TetherState(bool),
    SequenceProgress {
        done: u32,
        total: Option<u32>,
    },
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
        let _ = open;
        todo!()
    }
    pub fn send(&self, command: Command) {
        let _ = self.commands.try_send(command);
    }
}
