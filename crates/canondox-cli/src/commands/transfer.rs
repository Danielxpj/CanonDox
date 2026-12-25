//! Descarga de archivos existentes y descarga automática de fotos nuevas.
use super::{Downloaded, files};
use crate::{
    args::DownloadArgs,
    client::{Client, failed},
    failure::{CANCELLED, Failure, OK, Outcome, PARTIAL},
    format,
    interrupt::confirm,
    output::{Output, note},
    plan, progress, select,
};
use canondox_core::{
    FileEntry, FileId,
    download::{DownloadOptions, DownloadSummary, Downloader, FileOutcome},
    session::{Command, Event},
};
use indicatif::ProgressBar;
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

/// Pausa máxima sin noticias antes de dar por perdida una descarga automática.
const STALLED: Duration = Duration::from_secs(10);
/// Cuánto puede tardar en aparecer un disparo que la cámara dio por hecho sin decir qué archivo
/// creó. Con la exposición conocida se cuenta otro tanto, por la reducción de ruido.
const UNKNOWN_SHOT: Duration = Duration::from_secs(45);
const SHOT_MARGIN: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 15 });
const BAR: &str =
    "{wide_msg} {bar:24} {decimal_bytes}/{decimal_total_bytes} {decimal_bytes_per_sec} {eta}";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileReport {
    pub file: FileId,
    #[serde(flatten)]
    pub outcome: FileOutcome,
}

fn show(out: &mut Output, bar: &ProgressBar, report: &FileReport) -> Outcome<()> {
    let name = &report.file.name;
    bar.suspend(|| match &report.outcome {
        FileOutcome::Saved { path } => out.text(&format!("{name} -> {}", path.display())),
        FileOutcome::Skipped { reason } => out.text(&format!("{name}: omitido, {reason}")),
        FileOutcome::Failed { message } => {
            note(&format!("{name}: {message}"));
            Ok(())
        }
    })
}

pub fn download(
    client: &mut Client,
    out: &mut Output,
    args: &DownloadArgs,
    options: DownloadOptions,
) -> Outcome {
    let (files, _) = files::select(client, &args.names, &args.filter)?;
    if files.is_empty() && !args.filter.nuevas && select::is_restricted(&args.names, &args.filter) {
        return Err(Failure::no_match());
    }
    if args.simular {
        return simulate(client, out, &files, &options);
    }
    if files.is_empty() {
        if out.json {
            out.document(&serde_json::json!({
                "files": [], "summary": DownloadSummary::default(),
            }))?;
        }
        note("No hay nada que descargar.");
        return Ok(OK);
    }
    if options.delete_after {
        confirm(
            &format!(
                "Se descargarán {} y se borrarán de la cámara tras verificarlos. ¿Continuar?",
                format::files(files.len())
            ),
            args.output.si,
            client.interrupt(),
        )?;
    }
    let (reports, summary) = download_files(client, out, files, options)?;
    if out.json {
        out.document(&serde_json::json!({ "files": reports, "summary": summary }))?;
    }
    note(&summary_text(&summary));
    Ok(exit_code(&summary, client.interrupted()))
}

/// Un lote también se corta sin intervención de nadie, p. ej. si se llena el disco.
pub fn exit_code(summary: &DownloadSummary, interrupted: bool) -> u8 {
    if summary.cancelled && interrupted {
        CANCELLED
    } else if summary.cancelled || summary.failed > 0 {
        PARTIAL
    } else {
        OK
    }
}

fn summary_text(s: &DownloadSummary) -> String {
    let mut text = format!(
        "{} ({}), {}, {}",
        format::count(s.saved, "guardado", "guardados"),
        format::size(s.bytes),
        format::count(s.skipped, "omitido", "omitidos"),
        format::count(s.failed, "con error", "con error"),
    );
    if s.deleted > 0 {
        text += &format!(
            ", {} de la cámara",
            format::count(s.deleted, "borrado", "borrados")
        );
    }
    if s.cancelled {
        text = format!("Descarga interrumpida: {text}");
    }
    text + "."
}

fn simulate(
    client: &Client,
    out: &mut Output,
    files: &[FileEntry],
    options: &DownloadOptions,
) -> Outcome {
    let history = Downloaded::open(client.info.as_ref())?;
    let planned = plan::plan(
        files,
        options,
        |file| Ok(Downloader::preview(options, file, client.model())?),
        |path| path.exists(),
        |file| Ok(history.copy_of(file)?.is_some()),
    )?;
    if out.json {
        out.document(&serde_json::json!({ "simulated": true, "files": planned }))?;
    } else if !planned.is_empty() {
        out.text(&plan::table(&planned))?;
    }
    let transfers: Vec<_> = planned.iter().filter(|p| p.action.transfers()).collect();
    note(&format!(
        "Simulación: se descargarían {} de {} ({}).",
        transfers.len(),
        format::files(planned.len()),
        format::size(transfers.iter().map(|p| p.size).sum())
    ));
    Ok(OK)
}

/// Descarga una lista y espera el resumen. En modo legible muestra cada archivo al terminar.
fn download_files(
    client: &mut Client,
    out: &mut Output,
    files: Vec<FileEntry>,
    options: DownloadOptions,
) -> Outcome<(Vec<FileReport>, DownloadSummary)> {
    let bar = progress::bar(files.iter().map(|f| f.size).sum(), BAR);
    let mut reports = Vec::new();
    let mut started = false;
    let mut rejected: Option<Failure> = None;
    client.start(Command::Download { files, options })?;
    let result = client.wait(|event| {
        match event {
            Event::DownloadStarted { bytes, .. } => {
                started = true;
                bar.set_length(bytes);
            }
            Event::DownloadProgress {
                file,
                total_done,
                total_bytes,
                ..
            } => {
                bar.set_length(total_bytes);
                bar.set_position(total_done);
                bar.set_message(file.name);
            }
            Event::FileFinished { file, outcome } => {
                let report = FileReport { file, outcome };
                if !out.json {
                    show(out, &bar, &report)?;
                }
                reports.push(report);
            }
            // Llega siempre uno por lote, también si no se pudo empezar.
            Event::DownloadFinished(summary) => {
                return match rejected.take() {
                    Some(failure) if !started => Err(failure),
                    _ => Ok(Some(summary)),
                };
            }
            Event::Failed { action, message } => {
                let failure = failed(&action, &message);
                if started {
                    bar.suspend(|| note(&failure.message));
                } else {
                    rejected.get_or_insert(failure);
                }
            }
            _ => {}
        }
        Ok(None)
    });
    bar.finish_and_clear();
    Ok((reports, result?))
}

/// Seguimiento de la descarga automática mientras se dispara.
pub struct Watch {
    bar: ProgressBar,
    pending: Vec<FileId>,
    finished: HashSet<FileId>,
    entries: HashMap<FileId, FileEntry>,
    /// Disparos hechos, y los que ya tienen algún archivo (carpeta y nombre sin extensión).
    shots: usize,
    seen: HashSet<(String, String)>,
    /// Plazo para que aparezca el archivo de un disparo.
    pub shot_wait: Duration,
    /// Una cancelación ya vació la cola de la sesión: lo pendiente no llegará solo.
    dropped: bool,
    summary: DownloadSummary,
    /// Primer error al escribir la salida; los observadores de eventos no pueden devolverlo.
    error: Option<Failure>,
}

impl Watch {
    pub fn start(client: &mut Client, options: &DownloadOptions) -> Outcome<Self> {
        client.request(Command::Tether(Some(options.clone())), |event| {
            matches!(event, Event::TetherState(true)).then_some(())
        })?;
        Ok(Self {
            bar: progress::bar(0, BAR),
            pending: Vec::new(),
            finished: HashSet::new(),
            entries: HashMap::new(),
            shots: 0,
            seen: HashSet::new(),
            shot_wait: UNKNOWN_SHOT,
            dropped: false,
            summary: DownloadSummary::default(),
            error: None,
        })
    }

    /// Se hicieron más disparos, cada uno de los cuales tiene que acabar en un archivo.
    pub fn count_shots(&mut self, shots: usize, exposure: Option<Duration>) {
        self.shots += shots;
        if let Some(exposure) = exposure {
            self.shot_wait = exposure + SHOT_MARGIN;
        }
    }

    fn missing(&self) -> usize {
        self.shots.saturating_sub(self.seen.len())
    }

    fn expect(&mut self, id: &FileId) {
        let stem = id.name.rsplit_once('.').map_or(&*id.name, |(stem, _)| stem);
        self.seen.insert((id.folder.clone(), stem.to_owned()));
        if !self.finished.contains(id) && !self.pending.contains(id) {
            self.pending.push(id.clone());
        }
    }

    pub fn observe(&mut self, event: &Event, out: &mut Output) {
        match event {
            Event::DownloadFinished(summary) => {
                self.summary.bytes += summary.bytes;
                self.summary.deleted += summary.deleted;
            }
            Event::Captured(id) => self.expect(id),
            Event::FileAdded(entry) => {
                self.expect(&entry.id);
                self.entries.insert(entry.id.clone(), entry.clone());
            }
            Event::DownloadProgress {
                file,
                file_done,
                file_size,
                ..
            } => {
                self.bar.set_length(*file_size);
                self.bar.set_position(*file_done);
                self.bar.set_message(file.name.clone());
            }
            Event::FileFinished { file, outcome } => {
                self.bar.reset();
                self.record(
                    FileReport {
                        file: file.clone(),
                        outcome: outcome.clone(),
                    },
                    out,
                );
            }
            _ => {}
        }
    }

    fn record(&mut self, report: FileReport, out: &mut Output) {
        self.pending.retain(|id| *id != report.file);
        self.finished.insert(report.file.clone());
        match &report.outcome {
            FileOutcome::Saved { .. } => self.summary.saved += 1,
            FileOutcome::Skipped { .. } => self.summary.skipped += 1,
            FileOutcome::Failed { .. } => self.summary.failed += 1,
        }
        let result = if out.json {
            #[derive(Serialize)]
            struct Record<'a> {
                event: &'static str,
                #[serde(flatten)]
                report: &'a FileReport,
            }
            out.record(&Record {
                event: "file",
                report: &report,
            })
        } else {
            show(out, &self.bar, &report)
        };
        if let Err(error) = result {
            self.error.get_or_insert(error);
        }
    }

    /// Tras cancelar una secuencia: lo que quedó en cola se pedirá de forma explícita.
    pub fn queue_was_dropped(&mut self) {
        self.dropped = true;
        if !self.pending.is_empty() {
            note(&format!(
                "Descargando lo pendiente ({}); Ctrl+C para dejarlo en la cámara.",
                format::files(self.pending.len())
            ));
        }
    }

    pub fn check(&mut self) -> Outcome<()> {
        self.error.take().map_or(Ok(()), Err)
    }

    /// Espera lo que falta por llegar tras el último disparo y desactiva la descarga automática.
    pub fn finish(
        mut self,
        client: &mut Client,
        out: &mut Output,
        options: DownloadOptions,
    ) -> Outcome<DownloadSummary> {
        // Con RAW+JPEG el segundo archivo se anuncia después del primero.
        const COMPANIONS: Duration = Duration::from_secs(2);
        let mut quiet_since = Instant::now();
        while !client.interrupted() {
            let limit = if self.missing() > 0 {
                self.shot_wait
            } else if self.pending.is_empty() || self.dropped {
                COMPANIONS
            } else {
                STALLED
            };
            if quiet_since.elapsed() >= limit {
                break;
            }
            match client.poll(Duration::from_millis(100))? {
                Some(Event::Failed { action, message }) => {
                    note(&failed(&action, &message).message);
                }
                Some(event) => {
                    self.observe(&event, out);
                    self.check()?;
                    quiet_since = Instant::now();
                }
                None => {}
            }
        }
        client.send(Command::Tether(None));
        client.wait(|event| {
            self.observe(&event, out);
            Ok(match event {
                Event::TetherState(false) => Some(()),
                Event::Failed { action, message } => {
                    note(&failed(&action, &message).message);
                    None
                }
                _ => None,
            })
        })?;
        self.check()?;
        let missing = self.missing();
        if missing > 0 && !client.interrupted() {
            note(&format!(
                "La cámara no entregó {}; búscalas en la tarjeta con «canondox descargar --nuevas».",
                format::count(missing, "foto", "fotos")
            ));
            self.summary.failed += missing;
        }
        if !client.interrupted() && !self.pending.is_empty() {
            self.recover(client, out, options)?;
        }
        self.bar.finish_and_clear();
        self.summary.cancelled = client.interrupted() && !self.pending.is_empty();
        if self.summary.cancelled {
            note(&format!(
                "Sin descargar: {}. Siguen en la cámara; usa «canondox descargar --nuevas».",
                format::files(self.pending.len())
            ));
        }
        Ok(self.summary)
    }

    /// Descarga de forma explícita las fotos que la descarga automática no entregó.
    fn recover(
        &mut self,
        client: &mut Client,
        out: &mut Output,
        options: DownloadOptions,
    ) -> Outcome<()> {
        if self.pending.iter().any(|id| !self.entries.contains_key(id)) {
            for entry in client.list_files()? {
                self.entries.insert(entry.id.clone(), entry);
            }
        }
        let pending = std::mem::take(&mut self.pending);
        let (known, lost): (Vec<_>, Vec<_>) = pending
            .into_iter()
            .partition(|id| self.entries.contains_key(id));
        for id in lost {
            note(&format!("{}: no se encontró en la cámara", id.name));
            self.summary.failed += 1;
        }
        let files: Vec<_> = known
            .iter()
            .filter_map(|id| self.entries.get(id).cloned())
            .collect();
        if files.is_empty() {
            return Ok(());
        }
        client.start(Command::Download { files, options })?;
        self.pending = known;
        client.wait(|event| {
            self.observe(&event, out);
            self.check()?;
            match event {
                Event::DownloadFinished(_) => Ok(Some(())),
                Event::Failed { action, message } => {
                    note(&failed(&action, &message).message);
                    Ok(None)
                }
                _ => Ok(None),
            }
        })?;
        if !client.interrupted() {
            self.summary.failed += std::mem::take(&mut self.pending).len();
        }
        Ok(())
    }
}

pub fn tether(client: &mut Client, out: &mut Output, options: DownloadOptions) -> Outcome {
    let mut watch = Watch::start(client, &options)?;
    note(&format!(
        "Esperando fotos nuevas; se guardan en {}. Ctrl+C para terminar.",
        options.destination.display()
    ));
    while !client.interrupted() {
        match client.poll(Duration::from_millis(100))? {
            Some(Event::TetherState(false)) => {
                return Err(Failure::general("la cámara detuvo la descarga automática"));
            }
            Some(Event::Failed { action, message }) => note(&failed(&action, &message).message),
            Some(event) => {
                watch.observe(&event, out);
                watch.check()?;
            }
            None => {}
        }
    }
    let summary = watch.finish(client, out, options)?;
    if out.json {
        out.record(&serde_json::json!({ "event": "finished", "summary": summary }))?;
    }
    note(&summary_text(&summary));
    // Ctrl+C es la forma normal de terminar: solo cuenta como fallo si algo no se guardó.
    Ok(exit_code(&summary, false))
}
