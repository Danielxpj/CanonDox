//! Trabajo por lotes: descargas, tether, subidas, borrados y listado.
use super::{
    Command, Event,
    inbox::{Inbox, Out},
    worker::{Known, Step, Worker},
};
use crate::{
    CameraBackend, CameraInfo, Error, FileEntry, FileId, Result,
    download::{Claims, DownloadOptions, DownloadSummary, Downloader, FileOutcome},
    history::History,
};
use std::{
    collections::{HashSet, VecDeque},
    path::PathBuf,
    time::{Duration, Instant},
};

const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);
/// Con vista en vivo, cada cuánto se interrumpe el listado para pedir un fotograma.
const LISTING_SLICE: Duration = Duration::from_millis(200);

/// Lo que la sesión necesita de `Downloader`; permite probar los lotes por separado.
pub(super) trait Fetcher {
    fn fetch(
        &mut self,
        backend: &mut dyn CameraBackend,
        file: &FileEntry,
        progress: &mut dyn FnMut(u64, u64) -> bool,
    ) -> Result<(FileOutcome, bool)>;
    /// Problemas que no impidieron guardar la última foto.
    fn take_warnings(&mut self) -> Vec<String> {
        Vec::new()
    }
    fn counter(&self) -> u64;
    fn set_counter(&mut self, value: u64);
    /// Consta que la última foto tiene copia en este equipo; si no, no se debe borrar.
    fn copy_confirmed(&self) -> bool;
    /// Pasa de un lote al siguiente qué foto ocupa cada ruta.
    fn swap_claims(&mut self, _: &mut Claims) {}
}

impl Fetcher for Downloader {
    fn fetch(
        &mut self,
        backend: &mut dyn CameraBackend,
        file: &FileEntry,
        progress: &mut dyn FnMut(u64, u64) -> bool,
    ) -> Result<(FileOutcome, bool)> {
        Downloader::fetch(self, backend, file, progress)
    }
    fn take_warnings(&mut self) -> Vec<String> {
        Downloader::take_warnings(self)
    }
    fn counter(&self) -> u64 {
        self.counter
    }
    fn set_counter(&mut self, value: u64) {
        self.counter = value;
    }
    fn copy_confirmed(&self) -> bool {
        Downloader::copy_confirmed(self)
    }
    fn swap_claims(&mut self, claims: &mut Claims) {
        std::mem::swap(&mut self.claims, claims);
    }
}

/// Crea el descargador de un lote; el segundo argumento recibe avisos no fatales.
pub(super) type FetcherFactory = Box<
    dyn FnMut(DownloadOptions, &CameraInfo, &mut Vec<String>) -> Result<Box<dyn Fetcher>> + Send,
>;

pub(super) fn downloader_factory() -> FetcherFactory {
    let mut warned = false;
    Box::new(move |options, info, warnings| {
        let history = match History::default_path().and_then(|path| History::open(&path)) {
            Ok(history) => Some(history),
            Err(error) => {
                if !warned {
                    warned = true;
                    warnings.push(format!("Se descargará sin historial: {error}"));
                }
                None
            }
        };
        let camera = info
            .serial
            .clone()
            .filter(|serial| !serial.trim().is_empty())
            .unwrap_or_else(|| info.model.clone());
        let downloader = Downloader::new(options, camera, info.model.clone(), history)?;
        Ok(Box::new(downloader))
    })
}

pub(super) struct PendingJob {
    pub files: Vec<FileEntry>,
    pub options: DownloadOptions,
    /// Quedó de la descarga automática al desactivarla.
    pub automatic: bool,
}

pub(super) struct Job {
    fetcher: Box<dyn Fetcher>,
    files: Vec<FileEntry>,
    index: usize,
    done_bytes: u64,
    total_bytes: u64,
    summary: DownloadSummary,
    last_progress: Option<Instant>,
    automatic: bool,
}

pub(super) struct Tether {
    options: DownloadOptions,
    counter: Option<u64>,
    pub pending: VecDeque<FileEntry>,
}

pub(super) struct Listing {
    /// Ya entregados: el listado puede pausarse y volver a empezar sin repetirlos.
    pub seen: HashSet<FileId>,
}

pub(super) enum FileOp {
    Delete {
        ids: VecDeque<FileId>,
        deleted: usize,
        /// Conservados porque su descarga no dejó una copia comprobada.
        kept: usize,
        failures: Vec<String>,
    },
    Upload {
        folder: String,
        sources: VecDeque<PathBuf>,
        done: usize,
        total: usize,
    },
    MakeDir {
        parent: String,
        name: String,
    },
    RemoveDir {
        parent: String,
        name: String,
    },
}

/// Velocidad observada, para saber si un archivo cabe antes del próximo disparo del timelapse.
pub(super) struct Rate(f64);

impl Rate {
    pub fn new() -> Self {
        Self(35e6)
    }
    fn estimate(&self, bytes: u64) -> Duration {
        Duration::from_secs_f64((bytes as f64 / self.0).min(1e6)) + Duration::from_millis(200)
    }
    fn observe(&mut self, bytes: u64, elapsed: Duration) {
        if bytes > 500_000 && !elapsed.is_zero() {
            let sample = (bytes as f64 / elapsed.as_secs_f64()).clamp(1e5, 1e9);
            self.0 = self.0 * 0.6 + sample * 0.4;
        }
    }
}

impl Worker {
    pub(super) fn set_tether(&mut self, options: Option<DownloadOptions>) {
        let Some(options) = options else {
            // Lo que ya había llegado se termina de bajar en su propio lote.
            if let Some(tether) = self.tether.take()
                && !tether.pending.is_empty()
            {
                self.jobs.push_front(PendingJob {
                    files: tether.pending.into(),
                    options: tether.options,
                    automatic: true,
                });
            }
            self.out.emit(Event::TetherState(false));
            return;
        };
        // Se valida ahora para no descubrir una ruta mala al llegar la primera foto.
        match self.make_fetcher(options.clone()) {
            Ok(_) => {
                let pending = self
                    .tether
                    .take()
                    .map(|previous| previous.pending)
                    .unwrap_or_default();
                self.tether = Some(Tether {
                    options,
                    counter: None,
                    pending,
                });
                self.out.emit(Event::TetherState(true));
            }
            Err(error) => {
                self.out.failed("Activar descarga automática", error);
                self.out.emit(Event::TetherState(self.tether.is_some()));
            }
        }
    }

    fn make_fetcher(&mut self, options: DownloadOptions) -> Result<Box<dyn Fetcher>> {
        let mut warnings = Vec::new();
        let result = (self.factory)(options, &self.info, &mut warnings);
        for warning in warnings {
            self.out.notice(warning);
        }
        result
    }

    pub(super) fn has_downloads(&self) -> bool {
        self.job.is_some()
            || !self.jobs.is_empty()
            || self.tether.as_ref().is_some_and(|t| !t.pending.is_empty())
    }

    fn start_next_job(&mut self) {
        let tethered = self
            .tether
            .as_mut()
            .filter(|tether| !tether.pending.is_empty())
            .map(|tether| {
                let files: Vec<_> = tether.pending.drain(..).collect();
                (files, tether.options.clone(), tether.counter)
            });
        let (files, options, counter, automatic) = match tethered {
            Some((files, options, counter)) => (files, options, counter, true),
            None => match self.jobs.pop_front() {
                Some(job) => (job.files, job.options, None, job.automatic),
                None => return,
            },
        };
        match self.make_fetcher(options) {
            Ok(mut fetcher) => {
                if let Some(counter) = counter {
                    fetcher.set_counter(counter);
                }
                fetcher.swap_claims(&mut self.claims);
                let total_bytes = files.iter().map(|f| f.size).sum();
                self.out.emit(Event::DownloadStarted {
                    files: files.len(),
                    bytes: total_bytes,
                });
                self.job = Some(Job {
                    fetcher,
                    files,
                    index: 0,
                    done_bytes: 0,
                    total_bytes,
                    summary: DownloadSummary {
                        automatic,
                        ..Default::default()
                    },
                    last_progress: None,
                    automatic,
                });
            }
            Err(error) => {
                self.out.failed("Descargar", error);
                self.out.emit(Event::DownloadFinished(DownloadSummary {
                    failed: files.len(),
                    automatic,
                    ..Default::default()
                }));
                self.withhold(files.into_iter().map(|f| f.id));
            }
        }
    }

    /// Baja como mucho un archivo. Devuelve `false` si no hay nada que pueda hacerse ahora.
    pub(super) fn job_step(&mut self) -> Step<bool> {
        if self.job.is_none() {
            self.start_next_job();
        }
        let window = self.window();
        let Some(job) = self.job.as_mut() else {
            return Ok(false);
        };
        let Some(file) = job.files.get(job.index).cloned() else {
            self.finish_job(false);
            return Ok(true);
        };
        // La cámara hace una sola cosa a la vez: antes de bajar un archivo que retrasaría el
        // próximo disparo programado, se espera a que pase.
        if window.is_some_and(|left| left < self.rate.estimate(file.size)) {
            if !self.hold_noticed {
                self.hold_noticed = true;
                self.out
                    .notice("Las descargas esperan para no alterar el ritmo de la secuencia");
            }
            return Ok(false);
        }

        let (inbox, out) = (&mut self.inbox, &self.out);
        let last_progress = &mut job.last_progress;
        let (index, base, total) = (job.index, job.done_bytes, job.total_bytes);
        let automatic = job.automatic;
        let started = Instant::now();
        let result = job
            .fetcher
            .fetch(&mut *self.backend, &file, &mut |done, size| {
                inbox.drain(out);
                if last_progress.is_none_or(|at| at.elapsed() >= PROGRESS_INTERVAL) {
                    *last_progress = Some(Instant::now());
                    out.emit(Event::DownloadProgress {
                        index,
                        file: file.id.clone(),
                        file_done: done,
                        file_size: if file.size > 0 { file.size } else { size },
                        total_done: base + done.min(file.size),
                        total_bytes: total,
                    });
                }
                !(inbox.interrupted() || inbox.cancel_downloads && !automatic)
            });
        for warning in job.fetcher.take_warnings() {
            out.notice(warning);
        }
        match result {
            Ok((outcome, deleted)) => {
                match &outcome {
                    FileOutcome::Saved { .. } => {
                        job.summary.saved += 1;
                        job.summary.bytes += file.size;
                        self.rate.observe(file.size, started.elapsed());
                    }
                    FileOutcome::Skipped { .. } => job.summary.skipped += 1,
                    FileOutcome::Failed { .. } => job.summary.failed += 1,
                }
                job.done_bytes += file.size;
                job.index += 1;
                let last = job.index == job.files.len();
                if last {
                    out.emit(Event::DownloadProgress {
                        index,
                        file: file.id.clone(),
                        file_done: file.size,
                        file_size: file.size,
                        total_done: job.done_bytes,
                        total_bytes: total,
                    });
                }
                out.emit(Event::FileFinished {
                    file: file.id.clone(),
                    outcome,
                });
                let unsaved = !job.fetcher.copy_confirmed();
                if deleted {
                    job.summary.deleted += 1;
                    self.forget(&file.id);
                }
                if unsaved {
                    self.withhold([file.id]);
                }
                if last {
                    self.finish_job(false);
                }
                Ok(true)
            }
            Err(Error::Cancelled) => {
                self.abort_job();
                Ok(true)
            }
            Err(error) => {
                job.summary.failed += 1;
                self.out.emit(Event::FileFinished {
                    file: file.id,
                    outcome: FileOutcome::Failed {
                        message: error.to_string(),
                    },
                });
                self.abort_job();
                self.fail("Descargar", error)?;
                Ok(true)
            }
        }
    }

    /// Corta el lote en curso; lo que faltaba se queda en la cámara.
    fn abort_job(&mut self) {
        let left: Vec<_> = self
            .job
            .iter()
            .flat_map(|job| &job.files[job.index..])
            .map(|file| file.id.clone())
            .collect();
        self.finish_job(true);
        self.withhold(left);
    }

    /// Estas fotos acabaron sin copia comprobada: se sacan de los borrados que las esperaban.
    fn withhold(&mut self, unsaved: impl IntoIterator<Item = FileId>) {
        // Un borrado pedido durante la transferencia puede seguir en la bandeja de entrada.
        self.inbox.drain(&self.out);
        for command in self.inbox.take_transfers() {
            self.queue_transfer(command);
        }
        if !self
            .file_ops
            .iter()
            .any(|op| matches!(op, FileOp::Delete { .. }))
        {
            return;
        }
        let mut unsaved: HashSet<FileId> = unsaved.into_iter().collect();
        // Si otro lote la volverá a intentar, decide ese.
        for id in self.awaited() {
            unsaved.remove(id);
        }
        for op in &mut self.file_ops {
            if let FileOp::Delete { ids, kept, .. } = op {
                let before = ids.len();
                ids.retain(|id| !unsaved.contains(id));
                *kept += before - ids.len();
            }
        }
    }

    pub(super) fn queue_transfer(&mut self, command: Command) {
        match command {
            Command::Download { files, options } => self.jobs.push_back(PendingJob {
                files,
                options,
                automatic: false,
            }),
            Command::Delete(ids) => {
                self.file_ops.push_back(FileOp::Delete {
                    ids: ids.into(),
                    deleted: 0,
                    kept: 0,
                    failures: Vec::new(),
                });
                if !self.file_op_ready() {
                    self.out
                        .notice("El borrado empezará cuando terminen las descargas pendientes");
                }
            }
            _ => {}
        }
    }

    /// Cuántas fotos faltan por bajar de la descarga automática.
    pub(super) fn tether_queue(&self) -> usize {
        let active = self.job.iter().filter(|job| job.automatic);
        let queued = self.jobs.iter().filter(|job| job.automatic);
        active
            .map(|job| job.files.len() - job.index)
            .chain(queued.map(|job| job.files.len()))
            .chain(self.tether.iter().map(|t| t.pending.len()))
            .sum()
    }

    pub(super) fn finish_job(&mut self, cancelled: bool) {
        if let Some(mut job) = self.job.take() {
            job.fetcher.swap_claims(&mut self.claims);
            if job.automatic
                && let Some(tether) = self.tether.as_mut()
            {
                tether.counter = Some(job.fetcher.counter());
            }
            job.summary.cancelled = cancelled;
            self.out.emit(Event::DownloadFinished(job.summary));
        }
    }

    pub(super) fn cancel_downloads(&mut self) {
        self.finish_job(true);
        self.cancel_requested_downloads();
        self.cancel_queued_jobs(true);
        if let Some(tether) = self.tether.as_mut() {
            tether.pending.clear();
        }
    }

    fn cancel_queued_jobs(&mut self, automatic: bool) {
        let out = &self.out;
        self.jobs.retain(|job| {
            if job.automatic != automatic {
                return true;
            }
            out.emit(Event::DownloadFinished(DownloadSummary {
                cancelled: true,
                automatic,
                ..Default::default()
            }));
            false
        });
    }

    pub(super) fn cancel_requested_downloads(&mut self) {
        if self.job.as_ref().is_some_and(|job| !job.automatic) {
            self.finish_job(true);
        }
        self.cancel_queued_jobs(false);
        self.cancel_file_ops(|op| matches!(op, FileOp::Delete { .. }));
    }

    /// Archivos con una descarga pendiente.
    fn awaited(&self) -> impl Iterator<Item = &FileId> {
        let active = self.job.iter().flat_map(|job| &job.files[job.index..]);
        let queued = self.jobs.iter().flat_map(|job| &job.files);
        let tethered = self.tether.iter().flat_map(|t| &t.pending);
        active.chain(queued).chain(tethered).map(|file| &file.id)
    }

    /// Un borrado nunca adelanta a la descarga pedida antes para el mismo archivo.
    pub(super) fn file_op_ready(&self) -> bool {
        match self.file_ops.front() {
            None => false,
            Some(FileOp::Delete { ids, .. }) => {
                let ids: HashSet<_> = ids.iter().collect();
                !self.awaited().any(|id| ids.contains(id))
            }
            Some(FileOp::Upload { .. }) => !self.has_downloads(),
            Some(FileOp::MakeDir { .. } | FileOp::RemoveDir { .. }) => true,
        }
    }

    /// Avanza un elemento de la operación en curso.
    pub(super) fn file_op_step(&mut self) -> Step {
        let Some(mut op) = self.file_ops.pop_front() else {
            return Ok(());
        };
        match &mut op {
            FileOp::Delete {
                ids,
                deleted,
                kept,
                failures,
            } => {
                if let Some(id) = ids.pop_front() {
                    match self.backend.delete(&id) {
                        Ok(()) => {
                            *deleted += 1;
                            self.forget(&id);
                        }
                        Err(Error::Disconnected) => return self.lost(),
                        Err(error) => failures.push(format!("{}: {error}", id.name)),
                    }
                }
                if ids.is_empty() {
                    report_failures(&self.out, "Borrar archivos", failures);
                    match *kept {
                        0 => {}
                        1 => self
                            .out
                            .notice("1 archivo no se borró de la cámara porque no se descargó"),
                        n => self.out.notice(format!(
                            "{n} archivos no se borraron de la cámara porque no se descargaron"
                        )),
                    }
                    self.out.emit(Event::DeleteFinished {
                        deleted: *deleted,
                        kept: *kept,
                        cancelled: false,
                    });
                    return Ok(());
                }
            }
            FileOp::Upload {
                folder,
                sources,
                done,
                total,
            } => {
                if let Some(source) = sources.pop_front() {
                    self.upload_one(folder, source)?;
                    *done += 1;
                    self.out.emit(Event::UploadProgress {
                        done: *done,
                        total: *total,
                    });
                }
                if sources.is_empty() {
                    self.out.emit(Event::UploadFinished {
                        done: *done,
                        total: *total,
                        cancelled: false,
                    });
                    return Ok(());
                }
            }
            FileOp::MakeDir { parent, name } => {
                return match self.backend.make_dir(parent, name) {
                    Ok(()) => {
                        self.out.notice(format!("Carpeta «{name}» creada"));
                        Ok(())
                    }
                    Err(error) => self.fail("Crear carpeta", error),
                };
            }
            FileOp::RemoveDir { parent, name } => {
                return match self.backend.remove_dir(parent, name) {
                    Ok(()) => {
                        self.out.notice(format!("Carpeta «{name}» borrada"));
                        Ok(())
                    }
                    Err(error) => self.fail("Borrar carpeta", error),
                };
            }
        }
        self.file_ops.push_front(op);
        Ok(())
    }

    fn upload_one(&mut self, folder: &str, source: PathBuf) -> Step {
        let Some(name) = source.file_name().and_then(|n| n.to_str()) else {
            let error = Error::InvalidPath(source.display().to_string());
            return self.fail("Subir archivos", error);
        };
        if let Err(error) = self.backend.upload(folder, name, &source) {
            return self.fail(format!("Subir {name}"), error);
        }
        let id = FileId {
            folder: folder.to_owned(),
            name: name.to_owned(),
        };
        // Lo subido desde el PC no debe volver por la descarga automática.
        self.add_file(id, false, 0)
    }

    pub(super) fn cancel_file_ops(&mut self, scope: impl Fn(&FileOp) -> bool) {
        for op in std::mem::take(&mut self.file_ops) {
            if !scope(&op) {
                self.file_ops.push_back(op);
                continue;
            }
            match op {
                FileOp::Delete {
                    ids,
                    deleted,
                    kept,
                    failures,
                } => {
                    report_failures(&self.out, "Borrar archivos", &failures);
                    let kept = kept + ids.len();
                    self.out.notice(format!(
                        "Borrado cancelado: {deleted} borrados, {kept} sin tocar"
                    ));
                    self.out.emit(Event::DeleteFinished {
                        deleted,
                        kept,
                        cancelled: true,
                    });
                }
                FileOp::Upload { done, total, .. } => {
                    self.out
                        .notice(format!("Subida cancelada: {done} de {total} archivos"));
                    self.out.emit(Event::UploadFinished {
                        done,
                        total,
                        cancelled: true,
                    });
                }
                FileOp::MakeDir { .. } => self.out.failed("Crear carpeta", Error::Cancelled),
                FileOp::RemoveDir { .. } => self.out.failed("Borrar carpeta", Error::Cancelled),
            }
        }
    }

    pub(super) fn start_listing(&mut self) {
        self.known.retain(|_, known| known.handled);
        self.listing = Some(Listing {
            seen: HashSet::new(),
        });
        self.out.emit(Event::FilesReset);
    }

    /// Recorre la tarjeta, cediendo el paso en cuanto hay algo más urgente. libgphoto2 guarda en
    /// memoria lo ya recorrido, así que retomar es barato.
    pub(super) fn listing_step(&mut self) -> Step {
        let sequence_due = self.sequence.as_ref().map(|s| s.due);
        let Some(listing) = self.listing.as_mut() else {
            return Ok(());
        };
        let (inbox, out, known): (&mut Inbox, &Out, _) =
            (&mut self.inbox, &self.out, &mut self.known);
        let live = self.live.on;
        let started = Instant::now();
        let mut progressed = false;
        let mut paused = false;
        let result = self.backend.list_files(&mut |batch| {
            inbox.drain(out);
            if inbox.interrupted() {
                paused = true;
                return false;
            }
            let fresh: Vec<_> = batch
                .into_iter()
                .filter(|file| listing.seen.insert(file.id.clone()))
                .collect();
            for file in &fresh {
                known
                    .entry(file.id.clone())
                    .or_insert_with(|| Known::new(file, false));
            }
            if !fresh.is_empty() {
                progressed = true;
                out.emit(Event::FilesBatch(fresh));
            }
            // Sin exigir avance, un flujo continuo de urgencias impediría terminar.
            paused = progressed
                && (!inbox.queue.is_empty()
                    || (live && started.elapsed() >= LISTING_SLICE)
                    || sequence_due.is_some_and(|due| due <= Instant::now()));
            !paused
        });
        match result {
            Ok(()) | Err(Error::Cancelled) if paused => Ok(()),
            Ok(()) => {
                let total = listing.seen.len();
                self.listing = None;
                self.out.emit(Event::FilesDone { total });
                Ok(())
            }
            Err(error) => {
                self.listing = None;
                self.fail("Listar archivos", error)
            }
        }
    }

    pub(super) fn cancel_listing(&mut self) {
        if let Some(listing) = self.listing.take() {
            self.out.notice("Listado cancelado");
            self.out.emit(Event::FilesDone {
                total: listing.seen.len(),
            });
        }
    }
}

fn report_failures(out: &Out, action: &str, failures: &[String]) {
    match failures {
        [] => {}
        [only] => out.failed(action, only),
        [first, rest @ ..] => out.failed(action, format!("{first} (y {} más)", rest.len())),
    }
}
