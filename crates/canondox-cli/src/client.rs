//! Uso síncrono de `Session` desde la línea de comandos.
use crate::{
    failure::{Failure, GENERAL, Outcome},
    interrupt::Interrupt,
    output::note,
};
use canondox_core::{
    CameraInfo, ConfigNode, FileEntry, FileId, StorageInfo,
    session::{Command, Event, Session},
};
use std::{
    sync::mpsc::{self, RecvTimeoutError},
    time::{Duration, Instant},
};

const TICK: Duration = Duration::from_millis(100);
/// Tras Ctrl+C, cuánto se espera a que la operación en curso confirme la cancelación.
const CANCEL_GRACE: Duration = Duration::from_secs(10);
const CLOSE_GRACE: Duration = Duration::from_secs(20);
/// Ídem si la cámara seguía exponiendo: hasta que no termine no se puede cerrar la sesión, y salir
/// antes la dejaría bloqueada.
const EXPOSURE_CLOSE_GRACE: Duration = Duration::from_secs(20 * 60);
/// Cuánto se espera callado a que acabe una exposición tras Ctrl+C.
const PATIENCE_NOTE: Duration = Duration::from_secs(2);

pub struct Client {
    session: Session,
    events: mpsc::Receiver<Event>,
    interrupt: Interrupt,
    cancelled_at: Option<Instant>,
    /// Plazo para confirmar una cancelación.
    pub grace: Duration,
    /// Hay un disparo en curso: no se puede interrumpir y dura lo que dure la exposición.
    shooting: bool,
    patience_noted: bool,
    closed: bool,
    fences: u32,
    /// Guarda los avisos en `last_notice` en vez de mostrarlos.
    muted: bool,
    last_notice: Option<String>,
    pub info: Option<CameraInfo>,
    pub storages: Vec<StorageInfo>,
}

impl Client {
    pub fn new(session: Session, interrupt: Interrupt) -> Self {
        // Los eventos de Session tienen un único consumidor: este hilo, que los pasa a un canal
        // con espera limitada. Es corto porque la sesión regula los fotogramas de la vista en vivo
        // según lo que queda sin leer en el suyo.
        let (tx, events) = mpsc::sync_channel(4);
        let source = session.events.clone();
        std::thread::spawn(move || {
            while let Ok(event) = source.recv_blocking() {
                if tx.send(event).is_err() {
                    break;
                }
            }
        });
        Self {
            session,
            events,
            interrupt,
            cancelled_at: None,
            grace: CANCEL_GRACE,
            shooting: false,
            patience_noted: false,
            closed: false,
            fences: 0,
            muted: false,
            last_notice: None,
            info: None,
            storages: Vec::new(),
        }
    }

    /// Espera a que la cámara esté abierta y descarta los sucesos propios del arranque.
    pub fn ready(&mut self) -> Outcome<()> {
        let mut failures = self.idle(|_| {})?;
        if self.info.is_none() && failures.is_empty() {
            failures = self.settle(Command::Refresh, |_| {})?;
        }
        for failure in &failures {
            note(&format!("Aviso: {failure}"));
        }
        if self.info.is_none() {
            return Err(Failure::general(
                failures
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| "la cámara no entregó su información".into()),
            ));
        }
        // Un Ctrl+C durante la apertura ya se atendió: la acción no debe llegar a empezar.
        if self.interrupted() {
            return Err(Failure::cancelled());
        }
        Ok(())
    }

    /// Envía una orden que inicia un trabajo, salvo que ya se haya pedido parar. Las que deshacen
    /// algo se envían siempre.
    pub fn start(&self, command: Command) -> Outcome<()> {
        let cleans_up = matches!(
            command,
            Command::Tether(None)
                | Command::Movie(false)
                | Command::LiveView(false)
                | Command::Thumbnail(_)
        );
        if self.interrupted() && !cleans_up {
            return Err(Failure::cancelled());
        }
        self.send(command);
        Ok(())
    }

    /// Espera a que termine un disparo o una secuencia. No hay plazo tras Ctrl+C: la cámara puede
    /// estar en mitad de una exposición larga.
    pub fn wait_shooting<T>(
        &mut self,
        pick: impl FnMut(Event) -> Outcome<Option<T>>,
    ) -> Outcome<T> {
        self.shooting = true;
        let result = self.wait(pick);
        // Si no se llegó a saber cómo acabó, el cierre también tendrá paciencia.
        self.shooting = result.is_err();
        if self.cancelled_at.is_some() {
            self.cancelled_at = Some(Instant::now());
        }
        result
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn send(&self, command: Command) {
        tracing::debug!(?command, "orden");
        self.session.send(command);
    }

    pub fn interrupted(&self) -> bool {
        self.interrupt.is_set()
    }

    /// Sigue trabajando tras un Ctrl+C que solo ponía fin a la etapa anterior.
    pub fn resume(&mut self) {
        self.interrupt.clear();
        self.cancelled_at = None;
    }

    pub fn interrupt(&self) -> &Interrupt {
        &self.interrupt
    }

    pub fn model(&self) -> &str {
        self.info.as_ref().map_or("", |i| i.model.as_str())
    }

    /// Siguiente suceso, o None si no llega antes de `timeout` (o si solo era un aviso).
    pub fn poll(&mut self, timeout: Duration) -> Outcome<Option<Event>> {
        if self.interrupted() {
            match self.cancelled_at {
                None => {
                    self.send(Command::Cancel);
                    self.cancelled_at = Some(Instant::now());
                }
                Some(at) if self.shooting => {
                    if at.elapsed() > PATIENCE_NOTE && !self.patience_noted {
                        self.patience_noted = true;
                        note("Esperando a que la cámara termine la exposición...");
                    }
                }
                Some(at) if at.elapsed() > self.grace => return Err(Failure::cancelled()),
                Some(_) => {}
            }
        }
        let event = match self.events.recv_timeout(timeout) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => return Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                self.closed = true;
                return Err(Failure::from_close_reason(None));
            }
        };
        match event {
            Event::Closed { reason } => {
                self.closed = true;
                Err(Failure::from_close_reason(reason))
            }
            Event::Notice(text) => {
                if !self.muted {
                    note(&text);
                }
                self.last_notice = Some(text);
                Ok(None)
            }
            Event::Info(info) => {
                self.info = Some(info.clone());
                Ok(Some(Event::Info(info)))
            }
            Event::Storages(storages) => {
                self.storages = storages.clone();
                Ok(Some(Event::Storages(storages)))
            }
            event => Ok(Some(event)),
        }
    }

    pub fn wait<T>(&mut self, mut pick: impl FnMut(Event) -> Outcome<Option<T>>) -> Outcome<T> {
        loop {
            if let Some(event) = self.poll(TICK)?
                && let Some(value) = pick(event)?
            {
                return Ok(value);
            }
        }
    }

    /// Envía una orden con respuesta propia; `Failed` se convierte en error.
    pub fn request<T>(
        &mut self,
        command: Command,
        mut pick: impl FnMut(Event) -> Option<T>,
    ) -> Outcome<T> {
        self.start(command)?;
        let interrupt = self.interrupt.clone();
        self.wait(|event| match event {
            Event::Failed { action, message } => Err(if interrupt.is_set() {
                Failure::cancelled()
            } else {
                failed(&action, &message)
            }),
            event => Ok(pick(event)),
        })
    }

    /// Envía una orden y espera a que la sesión quede desocupada; devuelve los fallos.
    ///
    /// Varias órdenes no tienen un suceso final (crear carpeta, borrar, reloj...). La miniatura de
    /// un archivo inexistente sirve de marca: se atiende con prioridad baja, después de la orden,
    /// y su respuesta es inconfundible.
    pub fn settle(
        &mut self,
        command: Command,
        observe: impl FnMut(&Event),
    ) -> Outcome<Vec<String>> {
        self.start(command)?;
        self.idle(observe)
    }

    fn mark(&mut self) -> FileId {
        self.fences += 1;
        let mark = FileId {
            folder: "/".into(),
            name: format!(".canondox-marca-{}", self.fences),
        };
        self.send(Command::Thumbnail(mark.clone()));
        mark
    }

    fn idle(&mut self, mut observe: impl FnMut(&Event)) -> Outcome<Vec<String>> {
        let mark = self.mark();
        let mut failures = Vec::new();
        self.wait(|event| {
            match &event {
                event if reached(event, &mark) => return Ok(Some(())),
                Event::Failed { action, message } => {
                    failures.push(failed(action, message).message);
                }
                event => observe(event),
            }
            Ok(None)
        })?;
        Ok(failures)
    }

    /// Como `settle`, pero cualquier fallo es un error. Devuelve el aviso de éxito de la sesión.
    pub fn settle_ok(&mut self, command: Command) -> Outcome<Option<String>> {
        self.last_notice = None;
        self.muted = true;
        let result = self.settle(command, |_| {});
        self.muted = false;
        match result? {
            failures if failures.is_empty() => Ok(self.last_notice.take()),
            failures => Err(Failure::general(failures.join("; "))),
        }
    }

    /// Dispara. None si la cámara disparó sin decir todavía qué archivo creó.
    pub fn capture(&mut self, mut observe: impl FnMut(&Event)) -> Outcome<Option<FileId>> {
        self.start(Command::Capture)?;
        let mark = self.mark();
        let interrupt = self.interrupt.clone();
        self.wait_shooting(|event| {
            observe(&event);
            Ok(match event {
                Event::Captured(id) => Some(Ok(Some(id))),
                Event::Failed { .. } if interrupt.is_set() => Some(Err(Failure::cancelled())),
                Event::Failed { action, message } => Some(Err(failed(&action, &message))),
                event if reached(&event, &mark) => Some(Ok(None)),
                _ => None,
            })
        })?
    }

    /// Atiende sucesos durante un tiempo fijo.
    pub fn pause(&mut self, time: Duration, mut observe: impl FnMut(&Event)) -> Outcome<()> {
        let end = Instant::now() + time;
        while !self.interrupted() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            if let Some(event) = self.poll(left.min(TICK))? {
                observe(&event);
            }
        }
        Ok(())
    }

    pub fn list_files(&mut self) -> Outcome<Vec<FileEntry>> {
        let mut files = Vec::new();
        self.request(Command::ListFiles, |event| {
            match event {
                Event::FilesReset => files.clear(),
                Event::FilesBatch(batch) => files.extend(batch),
                Event::FilesDone { .. } => return Some(()),
                _ => {}
            }
            None
        })?;
        if self.interrupted() {
            return Err(Failure::cancelled());
        }
        Ok(files)
    }

    pub fn config(&mut self) -> Outcome<ConfigNode> {
        self.request(Command::LoadConfig, |event| match event {
            Event::Config(root) => Some(root),
            _ => None,
        })
    }

    /// Cierra la sesión y espera a que la cámara quede liberada.
    pub fn close(self, abort: bool) {
        if self.closed {
            return;
        }
        if abort && self.cancelled_at.is_none() {
            self.send(Command::Cancel);
        }
        self.send(Command::Close);
        let grace = if self.shooting {
            note("Esperando a que la cámara termine la exposición...");
            EXPOSURE_CLOSE_GRACE
        } else {
            CLOSE_GRACE
        };
        let deadline = Instant::now() + grace;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.events.recv_timeout(left) {
                Ok(Event::Closed { reason }) => {
                    if let Some(reason) = reason {
                        note(&format!("Aviso al cerrar: {reason}"));
                    }
                    return;
                }
                Ok(_) => {}
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => break,
            }
        }
        note("La cámara no respondió al cierre; si queda bloqueada, apágala y enciéndela.");
    }
}

fn reached(event: &Event, mark: &FileId) -> bool {
    matches!(event, Event::ThumbnailFailed(id) | Event::Thumbnail { id, .. } if id == mark)
}

pub fn failed(action: &str, message: &str) -> Failure {
    Failure::new(
        GENERAL,
        if action.is_empty() {
            message.to_owned()
        } else {
            format!("{action}: {message}")
        },
    )
}
