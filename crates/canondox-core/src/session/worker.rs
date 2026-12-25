//! Bucle principal: reparte el tiempo de la cámara, que solo atiende una cosa a la vez.
//!
//! Orden de prioridad en cada vuelta: cancelar o cerrar, disparo programado, fotograma en vivo,
//! órdenes directas, avisos de la cámara, borrados, descargas, subidas, listado y miniaturas.
use super::{
    Command, Event, Sequence,
    inbox::{Inbox, Out},
    jobs::{FetcherFactory, FileOp, Job, Listing, PendingJob, Rate, Tether},
    sequence::ActiveSequence,
};
use crate::{
    CameraBackend, CameraInfo, CameraSignal, Capabilities, ConfigKind, ConfigNode, Error,
    FileEntry, FileId, Result, download::Claims,
};
use chrono::NaiveDateTime;
use std::{
    collections::{HashMap, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    time::{Duration, Instant},
};

const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const IDLE_POLL: Duration = Duration::from_millis(60);
const BUSY_POLL: Duration = Duration::from_millis(100);
const POLL_WAIT: Duration = Duration::from_millis(20);
const MAX_LIVE_FAILURES: u32 = 10;
const MAX_POLL_ERRORS: u32 = 20;
const ADD_RETRIES: u32 = 4;
/// Tras el primer archivo de un disparo, cuánto se espera a que la cámara dé la toma por terminada.
/// No todas lo avisan.
const SETTLE_LIMIT: Duration = Duration::from_secs(2);
const SETTLE_TAIL: Duration = Duration::from_millis(100);
const TARGET_RETRY: Duration = Duration::from_millis(500);

/// La cámara ya no está; termina la sesión.
#[derive(Debug)]
pub(super) struct Lost(pub String);
pub(super) type Step<T = ()> = std::result::Result<T, Lost>;

pub(super) struct Known {
    size: u64,
    modified: Option<NaiveDateTime>,
    /// Ya se anunció con `FileAdded` (y pasó por la descarga automática si estaba activa).
    pub handled: bool,
}

impl Known {
    pub fn new(file: &FileEntry, handled: bool) -> Self {
        Self {
            size: file.size,
            modified: file.modified,
            handled,
        }
    }
    fn is_same(&self, file: &FileEntry) -> bool {
        self.modified == file.modified && (self.handled || self.size == file.size)
    }
}

pub(super) struct Live {
    pub on: bool,
    next: Instant,
    failures: u32,
}

struct Poll {
    next: Instant,
    supported: bool,
    errors: u32,
}

/// Relectura diferida de los ajustes. Las EOS avisan de cambios sin parar, así que las
/// lecturas que no encuentran novedades se van espaciando.
struct Reload {
    due: Option<Instant>,
    first: Option<Instant>,
    forced: bool,
    earliest: Instant,
    gap: Duration,
}

struct Retry {
    id: FileId,
    attempt: u32,
    due: Instant,
}

pub(super) struct Worker {
    pub backend: Box<dyn CameraBackend>,
    pub inbox: Inbox,
    pub out: Out,
    pub factory: FetcherFactory,
    pub info: CameraInfo,
    pub config: Option<ConfigNode>,
    pub known: HashMap<FileId, Known>,
    pub listing: Option<Listing>,
    pub jobs: VecDeque<PendingJob>,
    pub job: Option<Job>,
    pub tether: Option<Tether>,
    pub rate: Rate,
    pub hold_noticed: bool,
    pub file_ops: VecDeque<FileOp>,
    pub sequences: VecDeque<Sequence>,
    pub sequence: Option<ActiveSequence>,
    pub live: Live,
    pub movie: bool,
    /// Momento en que hay que soltar el autofoco.
    pub af_release: Option<Instant>,
    /// Ya se revisó (o lo eligió el usuario) dónde guarda la cámara los disparos remotos.
    pub target_checked: bool,
    pub target_retries: u32,
    target_due: Option<Instant>,
    /// La cámara todavía puede estar entregando la última toma, como mucho hasta este momento.
    settling: Option<Instant>,
    /// Falta saber qué archivo creó el último disparo: será el próximo que anuncie la cámara.
    pub unnamed_shot: bool,
    /// Qué foto ocupa cada ruta de destino, para todos los lotes de la sesión.
    pub claims: Claims,
    /// Último valor comunicado con `TetherQueue`.
    tether_queue: usize,
    /// El turno anterior fue de la secuencia.
    sequence_ran: bool,
    retries: Vec<Retry>,
    poll: Poll,
    reload: Reload,
    storages_due: Option<Instant>,
}

pub(super) fn run<F>(
    open: F,
    factory: FetcherFactory,
    commands: async_channel::Receiver<Command>,
    events: async_channel::Sender<Event>,
) where
    F: FnOnce() -> Result<Box<dyn CameraBackend>>,
{
    let closing = events.clone();
    // Un pánico en el backend no debe dejar la interfaz esperando para siempre. La cámara se
    // cierra antes de avisar, para que se pueda volver a abrir en cuanto llegue `Closed`.
    let reason = catch_unwind(AssertUnwindSafe(move || match open() {
        Ok(backend) => Worker::new(backend, factory, Inbox::new(commands), Out::new(events)).run(),
        Err(error) => Some(error.to_string()),
    }))
    .unwrap_or_else(|_| Some("error interno en la sesión con la cámara".into()));
    let _ = closing.try_send(Event::Closed { reason });
}

impl Worker {
    fn new(
        backend: Box<dyn CameraBackend>,
        factory: FetcherFactory,
        inbox: Inbox,
        out: Out,
    ) -> Self {
        let now = Instant::now();
        Self {
            backend,
            inbox,
            out,
            factory,
            info: CameraInfo {
                model: "Cámara".into(),
                port: String::new(),
                serial: None,
                firmware: None,
                lens: None,
                battery: None,
                summary: String::new(),
                capabilities: Capabilities::default(),
            },
            config: None,
            known: HashMap::new(),
            listing: None,
            jobs: VecDeque::new(),
            job: None,
            tether: None,
            rate: Rate::new(),
            hold_noticed: false,
            file_ops: VecDeque::new(),
            sequences: VecDeque::new(),
            sequence: None,
            live: Live {
                on: false,
                next: now,
                failures: 0,
            },
            movie: false,
            af_release: None,
            target_checked: false,
            target_retries: 0,
            target_due: None,
            settling: None,
            unnamed_shot: false,
            claims: Claims::default(),
            tether_queue: 0,
            sequence_ran: false,
            retries: Vec::new(),
            poll: Poll {
                next: now,
                supported: true,
                errors: 0,
            },
            reload: Reload {
                due: None,
                first: None,
                forced: false,
                earliest: now,
                gap: Duration::from_secs(2),
            },
            storages_due: None,
        }
    }

    fn run(&mut self) -> Option<String> {
        match self.serve() {
            Ok(()) => {
                // La cámara puede desaparecer mientras se recoge; ya da igual.
                if let Err(Lost(reason)) = self.shutdown() {
                    tracing::debug!(reason, "la cámara se fue durante el cierre");
                }
                None
            }
            Err(Lost(reason)) => {
                self.finish_job(true);
                self.abandon_sequences();
                Some(reason)
            }
        }
    }

    fn serve(&mut self) -> Step {
        self.refresh()?;
        // Cuanto antes: hasta entonces también las fotos hechas con el botón de la cámara pueden
        // quedarse sin escribir en la tarjeta.
        if self.info.capabilities.config {
            self.ensure_capture_target()?;
        }
        loop {
            let tether_queue = self.tether_queue();
            if tether_queue != self.tether_queue {
                self.tether_queue = tether_queue;
                self.out.emit(Event::TetherQueue(tether_queue));
            }
            self.inbox.drain(&self.out);
            if self.inbox.close {
                return Ok(());
            }
            if std::mem::take(&mut self.inbox.cancel) {
                self.cancel_active()?;
            }
            if std::mem::take(&mut self.inbox.cancel_downloads) {
                self.cancel_requested_downloads();
            }
            if std::mem::take(&mut self.inbox.cancel_uploads) {
                self.cancel_file_ops(|op| matches!(op, FileOp::Upload { .. }));
            }
            if std::mem::take(&mut self.inbox.cancel_sequence) {
                self.cancel_sequences()?;
            }
            self.step()?;
        }
    }

    fn step(&mut self) -> Step {
        let now = Instant::now();
        if self.sequence.is_none()
            && let Some(sequence) = self.sequences.pop_front()
        {
            return self.start_sequence(sequence);
        }
        if self.sequence.as_ref().is_some_and(|s| s.due <= now) {
            // Si la cámara va justa los disparos se encadenan: entre uno y otro se atiende al menos
            // una orden, para que los controles no queden muertos.
            let yields = self.sequence_ran && !self.exclusive() && !self.inbox.queue.is_empty();
            if !yields {
                self.sequence_ran = true;
                return self.sequence_step();
            }
        }
        self.sequence_ran = false;
        if self.live.on && self.live.next <= now {
            self.live_step()?;
        }
        if self.af_release.is_some_and(|due| due <= now) {
            self.release_autofocus()?;
        }
        if let Some(command) = self.inbox.next_command() {
            return self.execute(command);
        }
        if self.poll.supported && self.poll.next + (BUSY_POLL - IDLE_POLL) <= now {
            self.poll_signals(Duration::from_millis(1))?;
        }
        if let Some(position) = self.retries.iter().position(|r| r.due <= now) {
            let retry = self.retries.swap_remove(position);
            return self.add_file(retry.id, true, retry.attempt);
        }
        let calm = self.window().is_none_or(|w| w > Duration::from_secs(1));
        if calm {
            if self.target_due.is_some_and(|due| due <= now) {
                return self.ensure_capture_target();
            }
            if self.reload.due.is_some_and(|due| due <= now) {
                return self.reload_config();
            }
            if self.storages_due.is_some_and(|due| due <= now) {
                self.storages_due = None;
                match self.backend.storages() {
                    Ok(storages) => self.out.emit(Event::Storages(storages)),
                    Err(Error::Disconnected) => return self.lost(),
                    Err(error) => tracing::debug!(%error, "no se pudo leer el almacenamiento"),
                }
                return Ok(());
            }
        }
        if !self.exclusive() {
            if self.file_op_ready() {
                return self.file_op_step();
            }
            if self.has_downloads() && self.job_step()? {
                return Ok(());
            }
            let calm = self.window().is_none_or(|w| w > Duration::from_millis(300));
            if calm && self.listing.is_some() {
                return self.listing_step();
            }
            if calm && self.inbox.has_thumbnails() && self.out.accepts_thumbnails() {
                return self.thumbnail_step();
            }
        }
        self.idle()
    }

    /// Tiempo libre hasta el próximo disparo programado; None si no hay secuencia.
    pub(super) fn window(&self) -> Option<Duration> {
        let sequence = self.sequence.as_ref()?;
        if sequence.exclusive() {
            return Some(Duration::ZERO);
        }
        Some(sequence.due.saturating_duration_since(Instant::now()))
    }

    pub(super) fn exclusive(&self) -> bool {
        self.sequence.as_ref().is_some_and(|s| s.exclusive())
    }

    fn idle(&mut self) -> Step {
        let now = Instant::now();
        let calm = self.window().is_none_or(|w| w > Duration::from_secs(1));
        let mut next = now + Duration::from_secs(1);
        for due in [
            self.sequence.as_ref().map(|s| s.due),
            self.live.on.then_some(self.live.next),
            self.af_release,
            self.reload.due.filter(|_| calm),
            self.storages_due.filter(|_| calm),
            self.target_due.filter(|_| calm),
            self.retries.iter().map(|r| r.due).min(),
        ]
        .into_iter()
        .flatten()
        {
            next = next.min(due);
        }
        if self.poll.supported && self.poll.next <= now {
            let wait = next.saturating_duration_since(now).min(POLL_WAIT);
            return self.poll_signals(wait.max(Duration::from_millis(1)));
        }
        if self.poll.supported {
            next = next.min(self.poll.next);
        }
        let wait = next
            .saturating_duration_since(now)
            .max(Duration::from_millis(1));
        self.inbox.wait(wait, &self.out);
        Ok(())
    }

    fn poll_signals(&mut self, timeout: Duration) -> Step {
        let mut wait = timeout;
        // Límite por si la cámara encadena avisos sin fin.
        for _ in 0..32 {
            match self.backend.wait_event(wait) {
                Ok(signal) => {
                    self.poll.errors = 0;
                    if signal == CameraSignal::Timeout {
                        break;
                    }
                    self.handle_signal(signal)?;
                }
                Err(Error::Disconnected) => return self.lost(),
                Err(Error::Unsupported(_)) => {
                    self.poll.supported = false;
                    self.out
                        .notice("La cámara no avisa de fotos nuevas; actualiza la lista a mano");
                    return Ok(());
                }
                Err(error) => {
                    tracing::debug!(%error, "falló la consulta de sucesos");
                    self.poll.errors += 1;
                    if self.poll.errors >= MAX_POLL_ERRORS {
                        // Algunos fallos de USB no se distinguen de una desconexión.
                        self.poll.errors = 0;
                        if let Err(error) = self.backend.info() {
                            return Err(Lost(error.to_string()));
                        }
                    }
                    self.poll.next = Instant::now() + Duration::from_millis(250);
                    return Ok(());
                }
            }
            wait = Duration::from_millis(1);
        }
        self.poll.next = Instant::now() + IDLE_POLL;
        Ok(())
    }

    fn handle_signal(&mut self, signal: CameraSignal) -> Step {
        match signal {
            CameraSignal::Timeout => {}
            CameraSignal::FileAdded(id) => {
                if std::mem::take(&mut self.unnamed_shot) {
                    self.out.emit(Event::Captured(id.clone()));
                    if self.settling.is_some() {
                        self.shot_taken();
                    }
                }
                self.add_file(id, true, 0)?;
            }
            CameraSignal::CaptureComplete => {
                // Puede llegar justo antes que el segundo archivo de la toma.
                let end = Instant::now() + SETTLE_TAIL;
                self.settling = self.settling.map(|until| until.min(end));
                self.schedule_storages();
            }
            CameraSignal::Other(text) => {
                if is_config_change(&text) {
                    self.schedule_reload(Duration::from_millis(700), false);
                }
            }
        }
        Ok(())
    }

    /// Se acaba de disparar: en RAW+JPEG el segundo archivo está por llegar.
    pub(super) fn shot_taken(&mut self) {
        self.settling = Some(Instant::now() + SETTLE_LIMIT);
        self.poll.next = Instant::now();
    }

    /// Conviene esperar antes del siguiente paso de una secuencia: la cámara no ha terminado.
    pub(super) fn is_settling(&self) -> bool {
        self.poll.supported && self.settling.is_some_and(|until| until > Instant::now())
    }

    /// Recoge todo lo anunciado por la cámara antes de volver a disparar: libgphoto2 descarta los
    /// avisos sin leer al empezar cada captura, y con ellos el segundo archivo de la toma anterior.
    pub(super) fn settle_capture(&mut self) -> Step {
        while self.is_settling() {
            self.inbox.drain(&self.out);
            if self.inbox.interrupted() {
                break;
            }
            self.poll_blocking()?;
        }
        self.settling = None;
        if self.poll.supported {
            self.poll_signals(Duration::from_millis(1))?;
        }
        Ok(())
    }

    /// Se disparó sin que la cámara diga qué archivo creó; llegará antes de `limit`.
    pub(super) fn expect_shot(&mut self, limit: Duration) {
        self.unnamed_shot = true;
        self.settling = Some(Instant::now() + limit);
        self.poll.next = Instant::now();
    }

    /// Al final no hubo disparo.
    pub(super) fn no_shot(&mut self) {
        self.unnamed_shot = false;
        self.settling = None;
    }

    /// Espera el archivo de `expect_shot`. Devuelve `false` si se interrumpió.
    pub(super) fn wait_for_shot(&mut self, limit: Duration) -> Step<Result<bool>> {
        let until = Instant::now() + limit;
        while self.unnamed_shot && self.poll.supported {
            self.inbox.drain(&self.out);
            if self.inbox.interrupted() || self.inbox.cancel_sequence {
                return Ok(Ok(false));
            }
            if Instant::now() >= until {
                self.no_shot();
                return Ok(Err(Error::Camera("la cámara no entregó la foto".into())));
            }
            self.poll_blocking()?;
        }
        Ok(Ok(true))
    }

    fn poll_blocking(&mut self) -> Step {
        let started = Instant::now();
        self.poll_signals(POLL_WAIT)?;
        // Un error vuelve al instante; sin pausa se insistiría sin descanso.
        if started.elapsed() < Duration::from_millis(1) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    pub(super) fn retry_target(&mut self, retry: bool) {
        self.target_due = retry.then(|| Instant::now() + TARGET_RETRY);
    }

    /// Anuncia un archivo nuevo una sola vez, aunque lo comuniquen la captura y un aviso.
    pub(super) fn add_file(&mut self, id: FileId, tether: bool, attempt: u32) -> Step {
        let file = match self.backend.file_entry(&id) {
            Ok(file) => file,
            Err(Error::Disconnected) => return self.lost(),
            Err(error) => {
                // La cámara puede avisar antes de terminar de escribir en la tarjeta.
                if attempt < ADD_RETRIES {
                    let attempt = attempt + 1;
                    self.retries.push(Retry {
                        id,
                        attempt,
                        due: Instant::now() + Duration::from_millis(300) * attempt,
                    });
                } else {
                    self.out.failed(format!("Leer {}", id.name), error);
                }
                return Ok(());
            }
        };
        let known = self.known.get(&id).filter(|known| known.is_same(&file));
        let (seen, handled) = (known.is_some(), known.is_some_and(|k| k.handled));
        if handled {
            return Ok(());
        }
        self.known.insert(id.clone(), Known::new(&file, true));
        if let Some(listing) = self.listing.as_mut() {
            listing.seen.insert(id);
        }
        if !seen {
            self.out.emit(Event::FileAdded(file.clone()));
        }
        if tether && let Some(active) = self.tether.as_mut() {
            active.pending.push_back(file);
        }
        self.schedule_storages();
        Ok(())
    }

    /// Anota y anuncia que un archivo ya no está en la cámara.
    pub(super) fn forget(&mut self, id: &FileId) {
        self.known.remove(id);
        self.out.emit(Event::FileDeleted(id.clone()));
        self.schedule_storages();
    }

    fn execute(&mut self, command: Command) -> Step {
        match command {
            Command::Refresh => self.refresh(),
            Command::ListFiles => {
                self.start_listing();
                Ok(())
            }
            Command::Exif(id) => match self.backend.exif(&id) {
                Ok(data) => {
                    self.out.emit(Event::Exif { id, data });
                    Ok(())
                }
                Err(error) => self.fail("Leer datos EXIF", error),
            },
            Command::Download { .. } | Command::Delete(_) => {
                self.queue_transfer(command);
                Ok(())
            }
            Command::Upload { folder, sources } => {
                let total = sources.len();
                self.out.emit(Event::UploadProgress { done: 0, total });
                self.file_ops.push_back(FileOp::Upload {
                    folder,
                    sources: sources.into(),
                    done: 0,
                    total,
                });
                Ok(())
            }
            Command::MakeDir { parent, name } => {
                self.file_ops.push_back(FileOp::MakeDir { parent, name });
                Ok(())
            }
            Command::RemoveDir { parent, name } => {
                self.file_ops.push_back(FileOp::RemoveDir { parent, name });
                Ok(())
            }
            Command::LoadConfig => match self.load_config() {
                Ok(()) => {
                    self.emit_config();
                    Ok(())
                }
                Err(error) => self.fail("Leer ajustes", error),
            },
            Command::SetConfig { name, value } => self.set_config(name, value),
            Command::Capture => self.capture_command(),
            Command::Autofocus => self.autofocus(),
            Command::Focus(step) => self.focus(step),
            Command::LiveView(on) => self.live_view(on),
            Command::Movie(on) => self.set_movie(on),
            Command::Tether(options) => {
                self.set_tether(options);
                Ok(())
            }
            Command::RunSequence(sequence) => {
                self.sequences.push_back(sequence);
                Ok(())
            }
            Command::SyncClock => self.sync_clock(),
            // Los resuelve la bandeja de entrada antes de llegar aquí.
            Command::Thumbnail(_)
            | Command::CancelThumbnails
            | Command::Cancel
            | Command::CancelDownloads
            | Command::CancelUpload
            | Command::CancelSequence
            | Command::Close => Ok(()),
        }
    }

    fn refresh(&mut self) -> Step {
        match self.backend.info() {
            Ok(info) => {
                self.info = info.clone();
                self.out.emit(Event::Info(info));
            }
            Err(error) => self.fail("Leer datos de la cámara", error)?,
        }
        self.storages_due = None;
        match self.backend.storages() {
            Ok(storages) => self.out.emit(Event::Storages(storages)),
            Err(error) => self.fail("Leer almacenamiento", error)?,
        }
        Ok(())
    }

    fn thumbnail_step(&mut self) -> Step {
        let Some(id) = self.inbox.next_thumbnail() else {
            return Ok(());
        };
        match self.backend.thumbnail(&id) {
            Ok(data) => self.out.emit(Event::Thumbnail { id, data }),
            Err(Error::Disconnected) => return self.lost(),
            Err(error) => {
                tracing::debug!(%error, archivo = %id.name, "sin miniatura");
                self.out.emit(Event::ThumbnailFailed(id));
            }
        }
        Ok(())
    }

    fn live_step(&mut self) -> Step {
        let now = Instant::now();
        // Sin ráfagas para recuperar fotogramas perdidos: solo interesa el más reciente.
        self.live.next = (self.live.next + FRAME_INTERVAL).max(now);
        if !self.out.accepts_frames() {
            self.live.next = now + FRAME_INTERVAL;
            return Ok(());
        }
        match self.backend.preview_frame() {
            Ok(frame) => {
                self.live.failures = 0;
                self.out.emit(Event::LiveFrame(frame));
            }
            Err(Error::Disconnected) => return self.lost(),
            Err(error) => {
                // Es normal que falle un momento mientras enfoca o dispara.
                self.live.failures += 1;
                self.live.next = Instant::now() + Duration::from_millis(100);
                if self.live.failures >= MAX_LIVE_FAILURES {
                    self.out.failed("Vista en vivo", error);
                    self.set_live(false)?;
                }
            }
        }
        Ok(())
    }

    fn live_view(&mut self, on: bool) -> Step {
        if !on && self.exclusive() {
            self.out.failed("Vista en vivo", BUSY_SEQUENCE);
            self.out.emit(Event::LiveViewState(self.live.on));
            return Ok(());
        }
        if on && !self.info.capabilities.live_view {
            self.out.emit(Event::LiveViewState(false));
            return self.fail("Vista en vivo", Error::Unsupported("vista en vivo".into()));
        }
        self.set_live(on)
    }

    pub(super) fn set_live(&mut self, on: bool) -> Step {
        if self.live.on != on {
            // Grabar necesita el visor de la cámara; se apagará al detener la grabación.
            if on || !self.movie {
                self.toggle_viewfinder(on)?;
            }
            self.live = Live {
                on,
                next: Instant::now(),
                failures: 0,
            };
        }
        self.out.emit(Event::LiveViewState(on));
        Ok(())
    }

    pub(super) fn schedule_reload(&mut self, delay: Duration, forced: bool) {
        let now = Instant::now();
        let first = *self.reload.first.get_or_insert(now);
        self.reload.forced |= forced;
        // Con avisos continuos la espera no se alarga indefinidamente.
        let mut due = (now + delay).min(first + Duration::from_secs(3));
        if !self.reload.forced {
            due = due.max(self.reload.earliest);
        }
        self.reload.due = Some(due);
    }

    fn schedule_storages(&mut self) {
        self.storages_due = Some(Instant::now() + Duration::from_millis(1500));
    }

    fn reload_config(&mut self) -> Step {
        let forced = std::mem::take(&mut self.reload.forced);
        let previous = self.config.take();
        let result = self.load_config();
        let changed = match (&previous, &self.config) {
            (Some(old), Some(new)) => !same_config(old, new),
            _ => true,
        };
        self.reload.gap = if changed {
            Duration::from_secs(2)
        } else {
            (self.reload.gap * 2).min(Duration::from_secs(30))
        };
        self.reload.earliest = Instant::now() + self.reload.gap;
        match result {
            Ok(()) => {
                if forced || changed {
                    self.emit_config();
                }
                Ok(())
            }
            Err(error) => {
                self.config = previous;
                self.fail("Leer ajustes", error)
            }
        }
    }

    /// Lee los ajustes de la cámara y da por atendida cualquier relectura pendiente.
    pub(super) fn load_config(&mut self) -> Result<()> {
        self.reload.due = None;
        self.reload.first = None;
        self.config = Some(self.backend.config()?);
        Ok(())
    }

    pub(super) fn emit_config(&self) {
        if let Some(config) = &self.config {
            self.out.emit(Event::Config(config.clone()));
        }
    }

    /// Informa del fallo de un comando, salvo que signifique el fin de la sesión.
    pub(super) fn fail(&mut self, action: impl Into<String>, error: Error) -> Step {
        if matches!(error, Error::Disconnected) {
            return self.lost();
        }
        self.out.failed(action, error);
        Ok(())
    }

    pub(super) fn lost<T>(&self) -> Step<T> {
        Err(Lost(Error::Disconnected.to_string()))
    }

    fn cancel_active(&mut self) -> Step {
        self.cancel_downloads();
        self.cancel_file_ops(|_| true);
        self.cancel_listing();
        self.cancel_sequences()
    }

    fn cancel_sequences(&mut self) -> Step {
        self.end_sequence(true)?;
        for _ in self.sequences.drain(..) {
            self.out.emit(Event::SequenceFinished { cancelled: true });
        }
        Ok(())
    }

    fn shutdown(&mut self) -> Step {
        self.cancel_active()?;
        self.release_autofocus()?;
        if self.movie {
            self.set_movie(false)?;
        }
        if self.live.on {
            self.set_live(false)?;
        }
        Ok(())
    }
}

pub(super) const BUSY_SEQUENCE: &str = "hay una secuencia en curso; cancélala primero";

/// Entre los avisos de una EOS solo interesan los de propiedades ("PTP Property d105 changed…");
/// los de enfoque y estado llegan varias veces por segundo.
fn is_config_change(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    let noise = ["focus", "camera status", "button"];
    !noise.iter().any(|n| text.starts_with(n))
        && ["property", "config", "mode", "dial", "ajuste"]
            .iter()
            .any(|word| text.contains(word))
}

/// Igualdad sin contar los relojes, que cambian en cada lectura.
fn same_config(a: &ConfigNode, b: &ConfigNode) -> bool {
    if a.name != b.name || a.read_only != b.read_only {
        return false;
    }
    match (&a.kind, &b.kind) {
        (ConfigKind::Section { children: a }, ConfigKind::Section { children: b }) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_config(a, b))
        }
        (ConfigKind::Date { .. }, ConfigKind::Date { .. }) => true,
        (a, b) => a == b,
    }
}
