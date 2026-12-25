//! Entrada de comandos y salida de eventos del hilo de sesión.
use super::{Command, Event};
use crate::{Error, FileId, download::DownloadSummary};
use std::{
    collections::{HashSet, VecDeque},
    future::Future,
    pin::pin,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
    thread::Thread,
    time::{Duration, Instant},
};

/// Eventos sin leer a partir de los cuales no se piden más fotogramas.
const LIVE_BACKLOG: usize = 4;
/// Ídem para miniaturas: evita acumular megas si la interfaz está ocupada.
const THUMB_BACKLOG: usize = 200;

pub(super) struct Out(async_channel::Sender<Event>);

impl Out {
    pub fn new(sender: async_channel::Sender<Event>) -> Self {
        Self(sender)
    }
    pub fn emit(&self, event: Event) {
        let _ = self.0.try_send(event);
    }
    pub fn notice(&self, text: impl Into<String>) {
        self.emit(Event::Notice(text.into()));
    }
    pub fn failed(&self, action: impl Into<String>, message: impl ToString) {
        self.emit(Event::Failed {
            action: action.into(),
            message: message.to_string(),
        });
    }
    pub fn accepts_frames(&self) -> bool {
        self.0.len() < LIVE_BACKLOG
    }
    pub fn accepts_thumbnails(&self) -> bool {
        self.0.len() < THUMB_BACKLOG
    }
}

pub(super) struct Inbox {
    commands: async_channel::Receiver<Command>,
    pub queue: VecDeque<Command>,
    thumbs: VecDeque<FileId>,
    thumb_set: HashSet<FileId>,
    /// Hay que detener lo que esté en curso; lo consume el bucle principal.
    pub cancel: bool,
    /// Ídem, solo para las descargas, las subidas o la secuencia.
    pub cancel_downloads: bool,
    pub cancel_uploads: bool,
    pub cancel_sequence: bool,
    pub close: bool,
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

impl Inbox {
    pub fn new(commands: async_channel::Receiver<Command>) -> Self {
        Self {
            commands,
            queue: VecDeque::new(),
            thumbs: VecDeque::new(),
            thumb_set: HashSet::new(),
            cancel: false,
            cancel_downloads: false,
            cancel_uploads: false,
            cancel_sequence: false,
            close: false,
        }
    }

    pub fn interrupted(&self) -> bool {
        self.cancel || self.close
    }

    /// Pasa a las colas todo lo recibido, sin esperar. Se llama también en plena transferencia.
    pub fn drain(&mut self, out: &Out) {
        while !self.close {
            match self.commands.try_recv() {
                Ok(command) => self.accept(command, out),
                Err(error) => {
                    self.close |= error.is_closed();
                    break;
                }
            }
        }
    }

    /// Duerme hasta que llegue un comando o venza el plazo.
    pub fn wait(&mut self, timeout: Duration, out: &Out) {
        if self.close {
            return;
        }
        let started = Instant::now();
        let received = {
            let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
            let mut context = Context::from_waker(&waker);
            let mut future = pin!(self.commands.recv());
            loop {
                if let Poll::Ready(result) = future.as_mut().poll(&mut context) {
                    break Some(result);
                }
                let left = timeout.saturating_sub(started.elapsed());
                if left.is_zero() {
                    break None;
                }
                std::thread::park_timeout(left);
            }
        };
        match received {
            Some(Ok(command)) => {
                self.accept(command, out);
                self.drain(out);
            }
            Some(Err(_)) => self.close = true,
            None => {}
        }
    }

    fn accept(&mut self, command: Command, out: &Out) {
        match command {
            Command::Cancel => {
                self.cancel = true;
                self.discard_queued(out, |_| true);
            }
            Command::CancelDownloads => {
                self.cancel_downloads = true;
                self.discard_queued(out, |c| {
                    matches!(c, Command::Download { .. } | Command::Delete(_))
                });
            }
            Command::CancelUpload => {
                self.cancel_uploads = true;
                self.discard_queued(out, |c| matches!(c, Command::Upload { .. }));
            }
            Command::CancelSequence => {
                self.cancel_sequence = true;
                self.discard_queued(out, |c| matches!(c, Command::RunSequence(_)));
            }
            Command::Close => self.close = true,
            Command::Thumbnail(id) => {
                if self.thumb_set.insert(id.clone()) {
                    self.thumbs.push_back(id);
                }
            }
            Command::CancelThumbnails => {
                self.thumbs.clear();
                self.thumb_set.clear();
            }
            other => self.queue.push_back(other),
        }
    }

    /// Cancela lo encolado antes de la orden de cancelar que esté en `scope`; lo que llegue después
    /// sí se ejecuta. Los borrados también caen: pueden depender de una descarga que ya no terminará.
    fn discard_queued(&mut self, out: &Out, scope: impl Fn(&Command) -> bool) {
        self.queue.retain(|command| {
            if !scope(command) {
                return true;
            }
            let action = match command {
                Command::Download { .. } => {
                    out.emit(Event::DownloadFinished(DownloadSummary {
                        cancelled: true,
                        ..Default::default()
                    }));
                    return false;
                }
                Command::RunSequence(_) => {
                    out.emit(Event::SequenceFinished { cancelled: true });
                    return false;
                }
                Command::Upload { sources, .. } => {
                    out.emit(Event::UploadFinished {
                        done: 0,
                        total: sources.len(),
                        cancelled: true,
                    });
                    "Subir archivos"
                }
                Command::Delete(ids) => {
                    out.emit(Event::DeleteFinished {
                        deleted: 0,
                        kept: ids.len(),
                        cancelled: true,
                    });
                    "Borrar archivos"
                }
                Command::ListFiles => "Listar archivos",
                Command::RemoveDir { .. } => "Borrar carpeta",
                _ => return true,
            };
            out.failed(action, Error::Cancelled);
            false
        });
    }

    /// Saca de la cola las órdenes de descargar y borrar, en su orden. Con una cancelación sin
    /// atender deja las posteriores a ella, que no debe anular.
    pub fn take_transfers(&mut self) -> Vec<Command> {
        if self.interrupted() || self.cancel_downloads {
            return Vec::new();
        }
        let (transfers, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.queue)
            .into_iter()
            .partition(|c| matches!(c, Command::Download { .. } | Command::Delete(_)));
        self.queue = rest.into();
        transfers
    }

    pub fn has_thumbnails(&self) -> bool {
        !self.thumbs.is_empty()
    }

    pub fn next_thumbnail(&mut self) -> Option<FileId> {
        let id = self.thumbs.pop_front()?;
        self.thumb_set.remove(&id);
        Some(id)
    }

    /// Siguiente comando. Al arrastrar un control llegan ráfagas del mismo ajuste: solo cuenta
    /// el último valor.
    pub fn next_command(&mut self) -> Option<Command> {
        while let Some(command) = self.queue.pop_front() {
            if let Command::SetConfig { name, .. } = &command {
                let superseded = self
                    .queue
                    .iter()
                    .map_while(|c| match c {
                        Command::SetConfig { name, .. } => Some(name),
                        _ => None,
                    })
                    .any(|later| later == name);
                if superseded {
                    continue;
                }
            }
            return Some(command);
        }
        None
    }
}
