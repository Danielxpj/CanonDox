use super::{jobs::Fetcher, jobs::FetcherFactory, *};
use crate::{
    CameraSignal, Error,
    mock::{MockBuilder, MockCamera, MockHandle},
};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Instant,
};

/// Descargador mínimo: escribe en `destination` y anota lo que hace.
struct FakeFetcher {
    options: DownloadOptions,
    counter: u64,
    counters: Arc<Mutex<Vec<u64>>>,
    confirmed: bool,
}

impl Fetcher for FakeFetcher {
    fn fetch(
        &mut self,
        backend: &mut dyn CameraBackend,
        file: &FileEntry,
        progress: &mut dyn FnMut(u64, u64) -> bool,
    ) -> Result<(FileOutcome, bool)> {
        self.counter += 1;
        self.counters.lock().unwrap().push(self.counter);
        let path = self.options.destination.join(&file.id.name);
        let _ = std::fs::remove_file(&path);
        self.confirmed = false;
        if self.options.session == "omitir" {
            let reason = "ya existe un archivo distinto".into();
            return Ok((FileOutcome::Skipped { reason }, false));
        }
        if let Some(limit) = self.options.session.strip_prefix("disco lleno tras ")
            && self.counter > limit.parse().unwrap()
        {
            // Avanza un poco antes de fallar, como una transferencia real.
            for done in 0..20 {
                progress(done, file.size);
                std::thread::sleep(Duration::from_millis(5));
            }
            return Err(Error::Io(std::io::ErrorKind::StorageFull.into()));
        }
        match backend.download(&file.id, &path, progress) {
            Ok(()) => {
                if self.options.delete_after {
                    backend.delete(&file.id)?;
                }
                self.confirmed = true;
                Ok((FileOutcome::Saved { path }, self.options.delete_after))
            }
            Err(error @ (Error::Cancelled | Error::Disconnected)) => Err(error),
            Err(error) => Ok((
                FileOutcome::Failed {
                    message: error.to_string(),
                },
                false,
            )),
        }
    }
    fn counter(&self) -> u64 {
        self.counter
    }
    fn set_counter(&mut self, value: u64) {
        self.counter = value;
    }
    fn copy_confirmed(&self) -> bool {
        self.confirmed
    }
}

struct Rig {
    session: Option<Session>,
    events: async_channel::Receiver<Event>,
    camera: MockHandle,
    log: Vec<Event>,
    dir: tempfile::TempDir,
    counters: Arc<Mutex<Vec<u64>>>,
}

impl Rig {
    fn new(builder: MockBuilder) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (backend, camera) = builder.build();
        let counters = Arc::new(Mutex::new(Vec::new()));
        let shared = counters.clone();
        let factory: FetcherFactory = Box::new(move |options, _, _| {
            if options.template == "mala" {
                return Err(Error::InvalidPath("mala".into()));
            }
            Ok(Box::new(FakeFetcher {
                options,
                counter: 0,
                counters: shared.clone(),
                confirmed: false,
            }))
        });
        let session = Session::spawn_with(move || Ok(backend), factory);
        Self {
            events: session.events.clone(),
            session: Some(session),
            camera,
            log: Vec::new(),
            dir,
            counters,
        }
    }

    fn fast() -> Self {
        Self::new(MockCamera::builder().latency(0.0))
    }

    fn send(&self, command: Command) {
        self.session.as_ref().unwrap().send(command);
    }

    fn options(&self) -> DownloadOptions {
        DownloadOptions {
            destination: self.dir.path().to_owned(),
            ..Default::default()
        }
    }

    fn files(&self, ext: &str, count: usize) -> Vec<FileEntry> {
        let files = self.camera.files().into_iter();
        files
            .filter(|f| f.id.name.ends_with(ext))
            .take(count)
            .collect()
    }

    fn download(&self, files: Vec<FileEntry>) {
        let options = self.options();
        self.send(Command::Download { files, options });
    }

    fn next(&mut self, deadline: Instant) -> Option<Event> {
        loop {
            match self.events.try_recv() {
                Ok(event) => {
                    self.log.push(event.clone());
                    return Some(event);
                }
                Err(error) if error.is_closed() || Instant::now() >= deadline => return None,
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }

    #[track_caller]
    fn until(&mut self, what: &str, matches: impl Fn(&Event) -> bool) -> Event {
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Some(event) = self.next(deadline) {
            if matches(&event) {
                return event;
            }
        }
        let seen: Vec<_> = self.log.iter().map(brief).collect();
        panic!("no llegó {what}; hubo {seen:#?}");
    }

    fn listen(&mut self, time: Duration) {
        let deadline = Instant::now() + time;
        while self.next(deadline).is_some() {}
    }

    fn count(&self, matches: impl Fn(&Event) -> bool) -> usize {
        self.log.iter().filter(|e| matches(e)).count()
    }

    /// Escucha hasta reunir `total` eventos, y un poco más por si sobrara alguno.
    #[track_caller]
    fn gather(&mut self, total: usize, matches: impl Fn(&Event) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.count(&matches) < total && self.next(deadline).is_some() {}
        self.listen(Duration::from_millis(150));
        assert_eq!(self.count(&matches), total);
    }

    fn position(&self, matches: impl Fn(&Event) -> bool) -> usize {
        self.log.iter().position(matches).unwrap()
    }

    #[track_caller]
    fn summary(&mut self) -> DownloadSummary {
        match self.until("DownloadFinished", |e| {
            matches!(e, Event::DownloadFinished(_))
        }) {
            Event::DownloadFinished(summary) => summary,
            _ => unreachable!(),
        }
    }

    #[track_caller]
    fn finished(&mut self) -> bool {
        match self.until("SequenceFinished", |e| {
            matches!(e, Event::SequenceFinished { .. })
        }) {
            Event::SequenceFinished { cancelled } => cancelled,
            _ => unreachable!(),
        }
    }

    #[track_caller]
    fn closed(&mut self) -> Option<String> {
        match self.until("Closed", |e| matches!(e, Event::Closed { .. })) {
            Event::Closed { reason } => reason,
            _ => unreachable!(),
        }
    }
}

fn brief(event: &Event) -> String {
    let mut text = format!("{event:?}");
    if let Some((cut, _)) = text.char_indices().nth(120) {
        text.truncate(cut);
    }
    text
}

fn is_saved(event: &Event) -> bool {
    matches!(
        event,
        Event::FileFinished {
            outcome: FileOutcome::Saved { .. },
            ..
        }
    )
}

fn is_added(event: &Event) -> bool {
    matches!(event, Event::FileAdded(_))
}

fn is_failed(event: &Event) -> bool {
    matches!(event, Event::Failed { .. })
}

#[test]
fn opens_and_closes_in_order() {
    let mut rig = Rig::fast();
    rig.send(Command::Close);
    assert_eq!(rig.closed(), None);
    assert!(matches!(rig.log[0], Event::Info(_)));
    assert!(matches!(rig.log[1], Event::Storages(_)));
    assert!(rig.next(Instant::now()).is_none());
    assert!(rig.events.is_closed());
}

#[test]
fn dropping_every_handle_ends_the_thread() {
    let mut rig = Rig::fast();
    let copy = rig.session.clone();
    rig.session = None;
    rig.listen(Duration::from_millis(150));
    assert_eq!(rig.count(|e| matches!(e, Event::Closed { .. })), 0);
    drop(copy);
    assert_eq!(rig.closed(), None);
}

#[test]
fn failures_at_opening_are_reported() {
    let session = Session::spawn(|| Err(Error::NoCamera));
    let event = session.events.recv_blocking().unwrap();
    assert!(matches!(event, Event::Closed { reason: Some(r) } if r == Error::NoCamera.to_string()));

    let session = Session::spawn(|| panic!("fallo de prueba"));
    let event = session.events.recv_blocking().unwrap();
    assert!(matches!(event, Event::Closed { reason: Some(_) }));
}

#[test]
fn lists_every_file_even_when_interrupted() {
    let mut rig = Rig::new(MockCamera::builder());
    rig.send(Command::ListFiles);
    for _ in 0..3 {
        rig.until("un lote", |e| matches!(e, Event::FilesBatch(_)));
        rig.send(Command::Refresh);
    }
    let done = rig.until("FilesDone", |e| matches!(e, Event::FilesDone { .. }));
    assert!(matches!(done, Event::FilesDone { total: 60 }));
    let mut names: Vec<_> = rig
        .log
        .iter()
        .filter_map(|e| match e {
            Event::FilesBatch(files) => Some(files),
            _ => None,
        })
        .flatten()
        .map(|f| f.id.clone())
        .collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 60);
    // Las órdenes se atendieron sin esperar a que terminara.
    let done = rig.position(|e| matches!(e, Event::FilesDone { .. }));
    let infos = rig.log[..done].iter();
    assert!(infos.filter(|e| matches!(e, Event::Info(_))).count() >= 3);
}

#[test]
fn listing_can_be_cancelled() {
    let mut rig = Rig::new(MockCamera::builder());
    rig.send(Command::ListFiles);
    rig.until("un lote", |e| matches!(e, Event::FilesBatch(_)));
    rig.send(Command::Cancel);
    let done = rig.until("FilesDone", |e| matches!(e, Event::FilesDone { .. }));
    assert!(matches!(done, Event::FilesDone { total } if total < 60));
}

#[test]
fn downloads_a_batch_with_throttled_progress() {
    let mut rig = Rig::new(MockCamera::builder().latency(0.5).failing("IMG_0002.CR3"));
    let files = rig.files("CR3", 4);
    let bytes: u64 = files.iter().map(|f| f.size).sum();
    let started = Instant::now();
    rig.download(files.clone());
    let summary = rig.summary();
    let elapsed = started.elapsed();
    assert_eq!((summary.saved, summary.failed), (3, 1));
    assert!(!summary.cancelled);
    assert_eq!(summary.bytes, bytes - files[1].size);
    let progress = rig.count(|e| matches!(e, Event::DownloadProgress { .. }));
    assert!(
        progress as u128 <= elapsed.as_millis() / 50 + 2,
        "{progress} en {elapsed:?}"
    );
    let last = rig
        .log
        .iter()
        .rev()
        .find(|e| matches!(e, Event::DownloadProgress { .. }));
    assert!(matches!(
        last,
        Some(Event::DownloadProgress { total_done, total_bytes, .. })
            if *total_done == bytes && *total_bytes == bytes
    ));
}

#[test]
fn cancel_works_inside_a_file() {
    let mut rig = Rig::new(MockCamera::builder().latency(5.0));
    rig.download(rig.files("MP4", 2));
    rig.download(rig.files("JPG", 1));
    rig.until("avance", |e| matches!(e, Event::DownloadProgress { .. }));
    let started = Instant::now();
    rig.send(Command::Cancel);
    // Lo enviado después de cancelar sí se hace.
    rig.download(rig.files("JPG", 1));
    assert!(rig.summary().cancelled);
    assert!(started.elapsed() < Duration::from_millis(300));
    assert!(rig.summary().cancelled, "el segundo lote también se anula");
    let third = rig.summary();
    assert_eq!((third.saved, third.cancelled), (1, false));
}

#[test]
fn settings_go_before_downloads_and_these_before_thumbnails() {
    let mut rig = Rig::new(MockCamera::builder().latency(0.3));
    rig.download(rig.files("CR3", 4));
    for file in rig.files("JPG", 5) {
        rig.send(Command::Thumbnail(file.id));
    }
    rig.until("avance", |e| matches!(e, Event::DownloadProgress { .. }));
    rig.send(Command::SetConfig {
        name: "iso".into(),
        value: ConfigValue::Choice("800".into()),
    });
    for _ in 0..5 {
        rig.until("miniatura", |e| matches!(e, Event::Thumbnail { .. }));
    }
    let changed = rig.position(|e| matches!(e, Event::ConfigChanged { .. }));
    let finished = rig.position(|e| matches!(e, Event::DownloadFinished(_)));
    let thumbnail = rig.position(|e| matches!(e, Event::Thumbnail { .. }));
    assert!(changed < finished && finished < thumbnail);
}

#[test]
fn thumbnails_can_be_dropped() {
    let mut rig = Rig::new(MockCamera::builder().latency(2.0));
    for file in rig.files("JPG", 20) {
        rig.send(Command::Thumbnail(file.id));
    }
    rig.until("miniatura", |e| matches!(e, Event::Thumbnail { .. }));
    rig.send(Command::CancelThumbnails);
    rig.listen(Duration::from_millis(300));
    assert!(rig.count(|e| matches!(e, Event::Thumbnail { .. })) < 5);
}

#[test]
fn delete_never_overtakes_a_pending_download() {
    let mut rig = Rig::new(MockCamera::builder().latency(0.2));
    let files = rig.files("CR3", 3);
    let ids: Vec<_> = files.iter().map(|f| f.id.clone()).collect();
    rig.download(files);
    rig.send(Command::Delete(ids));
    assert_eq!(rig.summary().saved, 3);
    for _ in 0..3 {
        rig.until("borrado", |e| matches!(e, Event::FileDeleted(_)));
    }
    assert!(
        rig.position(|e| matches!(e, Event::DownloadFinished(_)))
            < rig.position(|e| matches!(e, Event::FileDeleted(_)))
    );
    assert_eq!(rig.camera.files().len(), 57);
}

#[test]
fn cancelling_a_download_also_cancels_the_delete_behind_it() {
    let mut rig = Rig::new(MockCamera::builder().latency(2.0));
    let files = rig.files("CR3", 3);
    let ids: Vec<_> = files.iter().map(|f| f.id.clone()).collect();
    rig.download(files);
    rig.send(Command::Delete(ids));
    rig.until("avance", |e| matches!(e, Event::DownloadProgress { .. }));
    rig.send(Command::Cancel);
    assert!(rig.summary().cancelled);
    rig.listen(Duration::from_millis(200));
    assert_eq!(rig.camera.files().len(), 60);
}

#[test]
fn cancelling_downloads_leaves_the_sequence_alone() {
    let mut rig = Rig::new(
        MockCamera::builder()
            .latency(2.0)
            .setting("imageformat", "RAW"),
    );
    let files = rig.files("CR3", 3);
    let ids: Vec<_> = files.iter().map(|f| f.id.clone()).collect();
    rig.download(files);
    rig.send(Command::Delete(ids));
    rig.until("avance", |e| matches!(e, Event::DownloadProgress { .. }));
    rig.send(timelapse(200, Some(3)));
    let started = Instant::now();
    rig.send(Command::CancelDownloads);
    assert!(rig.summary().cancelled);
    assert!(started.elapsed() < Duration::from_millis(300));
    assert!(!rig.finished());
    assert_eq!(rig.camera.captures().len(), 3);
    assert_eq!(rig.camera.files().len(), 63, "no se borró nada");
}

#[test]
fn cancelling_a_sequence_keeps_its_downloads() {
    let mut rig = Rig::new(
        MockCamera::builder()
            .latency(1.0)
            .setting("imageformat", "RAW"),
    );
    let options = rig.options();
    rig.send(Command::Tether(Some(options)));
    // Con tan poco margen las fotos se acumulan sin bajar hasta que termine.
    rig.send(timelapse(100, None));
    rig.until("tres disparos", |e| {
        matches!(e, Event::SequenceProgress { done: 3, .. })
    });
    rig.send(Command::CancelSequence);
    assert!(rig.finished());
    let shots = rig.camera.captures().len();
    rig.gather(shots, is_saved);
}

#[test]
fn delete_after_is_announced() {
    let mut rig = Rig::fast();
    let files = rig.files("JPG", 1);
    let options = DownloadOptions {
        delete_after: true,
        ..rig.options()
    };
    rig.send(Command::Download { files, options });
    assert_eq!(rig.summary().deleted, 1);
    assert_eq!(rig.count(|e| matches!(e, Event::FileDeleted(_))), 1);
}

#[test]
fn unplugging_ends_the_session() {
    let mut rig = Rig::fast();
    rig.until("Storages", |e| matches!(e, Event::Storages(_)));
    rig.camera.disconnect();
    assert_eq!(rig.closed(), Some(Error::Disconnected.to_string()));

    let mut rig = Rig::new(
        MockCamera::builder()
            .latency(0.0)
            .disconnect_after(8_000_000),
    );
    rig.download(rig.files("CR3", 3));
    assert!(rig.summary().cancelled);
    assert_eq!(rig.closed(), Some(Error::Disconnected.to_string()));
}

#[test]
fn body_shots_appear_once_and_are_tethered_in_pairs() {
    let mut rig = Rig::fast();
    let options = rig.options();
    rig.send(Command::Tether(Some(options)));
    rig.until("TetherState", |e| matches!(e, Event::TetherState(true)));
    for shot in 1..=2 {
        let ids = rig.camera.press_shutter();
        assert_eq!(ids.len(), 2);
        rig.camera.signal(CameraSignal::FileAdded(ids[0].clone()));
        rig.gather(2 * shot, is_saved);
        assert_eq!(rig.count(is_added), 2 * shot);
        for id in ids {
            assert!(rig.dir.path().join(&id.name).exists());
        }
    }
    // El contador de nombres sigue de una foto a la siguiente.
    assert_eq!(*rig.counters.lock().unwrap(), [1, 2, 3, 4]);

    rig.send(Command::Tether(None));
    rig.until("TetherState", |e| matches!(e, Event::TetherState(false)));
    let ids = rig.camera.press_shutter();
    rig.listen(Duration::from_millis(300));
    assert!(!rig.dir.path().join(&ids[0].name).exists());
}

#[test]
fn bad_tether_options_are_rejected_at_once() {
    let mut rig = Rig::fast();
    let options = DownloadOptions {
        template: "mala".into(),
        ..rig.options()
    };
    rig.send(Command::Tether(Some(options)));
    rig.until("Failed", is_failed);
    rig.until("TetherState", |e| matches!(e, Event::TetherState(false)));
}

#[test]
fn remote_capture_goes_to_the_card_and_is_tethered() {
    let mut rig = Rig::fast();
    let options = rig.options();
    rig.send(Command::Tether(Some(options)));
    rig.send(Command::Capture);
    rig.gather(2, is_saved);
    assert_eq!(rig.count(|e| matches!(e, Event::Captured(_))), 1);
    assert_eq!(rig.count(is_added), 2);
    assert_eq!(
        rig.camera.setting("capturetarget").as_deref(),
        Some("Memory card")
    );
    assert_eq!(rig.count(|e| matches!(e, Event::Notice(_))), 1);
}

#[test]
fn an_explicit_capture_target_is_respected() {
    let mut rig = Rig::fast();
    rig.send(Command::SetConfig {
        name: "capturetarget".into(),
        value: ConfigValue::Choice("Internal RAM".into()),
    });
    rig.send(Command::Capture);
    let captured = rig.until("Captured", |e| matches!(e, Event::Captured(_)));
    assert!(matches!(captured, Event::Captured(id) if id.folder == "/"));
}

#[test]
fn live_view_does_not_pile_up_frames() {
    let mut rig = Rig::fast();
    rig.send(Command::LiveView(true));
    rig.until("LiveViewState", |e| matches!(e, Event::LiveViewState(true)));
    std::thread::sleep(Duration::from_millis(600));
    assert!(rig.events.len() <= 4, "{} en cola", rig.events.len());
    rig.send(Command::LiveView(false));
    rig.until("LiveViewState", |e| {
        matches!(e, Event::LiveViewState(false))
    });
    let before = rig.count(|e| matches!(e, Event::LiveFrame(_)));
    rig.listen(Duration::from_millis(150));
    assert_eq!(rig.count(|e| matches!(e, Event::LiveFrame(_))), before);
    assert!(!rig.camera.live_view());
}

#[test]
fn live_view_keeps_going_between_downloads() {
    let mut rig = Rig::new(MockCamera::builder().latency(0.2));
    rig.send(Command::LiveView(true));
    rig.download(rig.files("JPG", 8));
    rig.until("DownloadStarted", |e| {
        matches!(e, Event::DownloadStarted { .. })
    });
    let from = rig.log.len();
    rig.summary();
    let frames = rig.log[from..].iter();
    assert!(frames.filter(|e| matches!(e, Event::LiveFrame(_))).count() >= 4);
}

fn bulb(millis: u64) -> Command {
    Command::RunSequence(Sequence::Bulb {
        exposure: Duration::from_millis(millis),
    })
}

#[test]
fn bulb_opens_closes_and_restores() {
    let mut rig = Rig::fast();
    rig.send(bulb(250));
    assert!(!rig.finished());
    assert!(!rig.camera.shutter_open());
    assert_eq!(rig.camera.shutter_releases(), 1);
    assert_eq!(rig.camera.setting("shutterspeed").as_deref(), Some("1/125"));
    rig.until("la foto", is_added);
}

#[test]
fn bulb_always_releases_the_shutter() {
    for command in [Command::Cancel, Command::CancelSequence, Command::Close] {
        let mut rig = Rig::fast();
        rig.send(bulb(60_000));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !rig.camera.shutter_open() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(rig.camera.shutter_open());
        rig.send(command);
        assert!(rig.finished());
        assert!(!rig.camera.shutter_open());
        assert_eq!(rig.camera.setting("shutterspeed").as_deref(), Some("1/125"));
    }
}

#[test]
fn bulb_falls_back_to_the_toggle_or_explains() {
    let mut rig = Rig::new(
        MockCamera::builder()
            .latency(0.0)
            .without_key("eosremoterelease"),
    );
    rig.send(bulb(20));
    assert!(!rig.finished());
    assert_eq!(rig.camera.shutter_releases(), 1);

    let mut rig = Rig::new(
        MockCamera::builder()
            .latency(0.0)
            .without_key("eosremoterelease")
            .without_key("bulb"),
    );
    rig.send(bulb(20));
    assert!(rig.finished());
    assert_eq!(rig.count(is_failed), 1);
}

#[test]
fn bulb_insists_until_the_shutter_closes() {
    let mut rig = Rig::new(
        MockCamera::builder()
            .latency(0.0)
            .flaky("eosremoterelease", "Release Full", 2)
            .flaky("eosremoterelease", "Release", 2)
            .flaky("shutterspeed", "1/125", 2),
    );
    rig.send(bulb(20));
    assert!(!rig.finished());
    assert_eq!(rig.camera.shutter_releases(), 1);
    assert_eq!(rig.camera.setting("shutterspeed").as_deref(), Some("1/125"));

    // Si el disparador remoto deja de responder, queda el cierre alternativo.
    let mut rig = Rig::new(
        MockCamera::builder()
            .latency(0.0)
            .flaky("eosremoterelease", "Release Full", 100)
            .flaky("eosremoterelease", "Release", 100),
    );
    rig.send(bulb(20));
    assert!(!rig.finished());
    assert!(!rig.camera.shutter_open());
    assert_eq!(rig.count(is_failed), 0);
}

fn bracket(values: &[&str]) -> Command {
    Command::RunSequence(Sequence::Bracket {
        key: "shutterspeed".into(),
        values: values.iter().map(|v| (*v).to_owned()).collect(),
    })
}

#[test]
fn bracket_restores_the_original_value() {
    let mut rig = Rig::fast();
    rig.send(bracket(&["1/60", "1/125", "1/250"]));
    assert!(!rig.finished());
    assert_eq!(rig.camera.captures().len(), 3);
    assert_eq!(rig.camera.setting("shutterspeed").as_deref(), Some("1/125"));
    let speeds: Vec<_> = rig
        .camera
        .writes()
        .into_iter()
        .filter(|(key, _)| key == "shutterspeed")
        .map(|(_, value)| value)
        .collect();
    let expected = ["1/60", "1/125", "1/250", "1/125"];
    assert_eq!(speeds, expected.map(|v| ConfigValue::Choice(v.into())));

    // «bulb» no se puede disparar así: la secuencia se corta, pero también restaura.
    rig.send(bracket(&["1/60", "bulb", "1/250"]));
    assert!(rig.finished());
    assert_eq!(rig.camera.captures().len(), 4);
    assert_eq!(rig.camera.setting("shutterspeed").as_deref(), Some("1/125"));

    // Un valor inválido se rechaza antes de disparar nada.
    rig.send(bracket(&["1/60", "1/61"]));
    assert!(rig.finished());
    assert_eq!(rig.camera.captures().len(), 4);
}

#[test]
fn bracket_restores_when_cancelled() {
    let mut rig = Rig::new(MockCamera::builder());
    rig.send(bracket(&["1/60"; 30]));
    rig.until("un disparo", |e| {
        matches!(e, Event::SequenceProgress { done: 1, .. })
    });
    rig.send(Command::Cancel);
    assert!(rig.finished());
    assert!(rig.camera.captures().len() < 5);
    assert_eq!(rig.camera.setting("shutterspeed").as_deref(), Some("1/125"));
}

fn timelapse(interval: u64, count: Option<u32>) -> Command {
    Command::RunSequence(Sequence::Timelapse {
        interval: Duration::from_millis(interval),
        count,
        start_delay: Duration::ZERO,
    })
}

#[test]
fn timelapse_does_not_drift() {
    // Solo RAW: generar los JPEG simulados sin optimizar dura más que el intervalo.
    let mut rig = Rig::new(
        MockCamera::builder()
            .latency(0.3)
            .setting("imageformat", "RAW"),
    );
    let options = rig.options();
    rig.send(Command::Tether(Some(options)));
    rig.send(timelapse(400, Some(6)));
    assert!(!rig.finished());
    let shots = rig.camera.captures();
    assert_eq!(shots.len(), 6);
    for (i, shot) in shots.iter().enumerate() {
        let expected = Duration::from_millis(400) * i as u32;
        let error = shot.duration_since(shots[0]).abs_diff(expected);
        assert!(error < Duration::from_millis(80), "disparo {i}: {error:?}");
    }
}

#[test]
fn timelapse_cancels_while_waiting() {
    let mut rig = Rig::fast();
    rig.send(timelapse(60_000, None));
    rig.until("un disparo", |e| {
        matches!(e, Event::SequenceProgress { done: 1, .. })
    });
    let started = Instant::now();
    rig.send(Command::Cancel);
    assert!(rig.finished());
    assert!(started.elapsed() < Duration::from_millis(200));
}

#[test]
fn focus_stack_moves_between_shots_and_leaves_live_view_as_it_was() {
    let mut rig = Rig::fast();
    rig.send(Command::RunSequence(Sequence::FocusStack {
        shots: 3,
        step: FocusStep::Far2,
        steps_between: 2,
        settle: Duration::from_millis(20),
    }));
    assert!(!rig.finished());
    assert_eq!(rig.camera.captures().len(), 3);
    let moves = rig
        .camera
        .writes()
        .into_iter()
        .filter(|(key, value)| {
            key == "manualfocusdrive" && *value == ConfigValue::Choice("Far 2".into())
        })
        .count();
    assert_eq!(moves, 4);
    assert!(!rig.camera.live_view());
}

#[test]
fn focus_needs_live_view() {
    let mut rig = Rig::fast();
    rig.send(Command::Focus(FocusStep::Near1));
    rig.until("Failed", is_failed);
    rig.send(Command::LiveView(true));
    rig.send(Command::Autofocus);
    // Suelta antes el autofoco, que si no bloquearía el movimiento.
    rig.send(Command::Focus(FocusStep::Near1));
    rig.send(Command::Refresh);
    rig.until("Storages", |e| matches!(e, Event::Storages(_)));
    assert_eq!(rig.count(is_failed), 1);
    let last = rig.camera.writes().pop().unwrap();
    assert_eq!(last.1, ConfigValue::Choice("Near 1".into()));
}

#[test]
fn missing_keys_fail_clearly_and_the_session_survives() {
    let mut rig = Rig::new(
        [
            "autofocusdrive",
            "movierecordtarget",
            "manualfocusdrive",
            "syncdatetime",
            "syncdatetimeutc",
            "datetime",
        ]
        .into_iter()
        .fold(MockCamera::builder().latency(0.0), |b, key| {
            b.without_key(key)
        }),
    );
    rig.send(Command::LiveView(true));
    let commands = [
        Command::Autofocus,
        Command::Movie(true),
        Command::Focus(FocusStep::Far1),
        Command::SyncClock,
        Command::SetConfig {
            name: "nada".into(),
            value: ConfigValue::Toggle(true),
        },
    ];
    for command in commands {
        rig.send(command);
        rig.until("Failed", is_failed);
    }
    rig.send(Command::Close);
    assert_eq!(rig.closed(), None);
}

#[test]
fn movies_and_clock() {
    let mut rig = Rig::fast();
    rig.send(Command::Movie(true));
    rig.until("grabando", |e| matches!(e, Event::MovieState(true)));
    rig.send(Command::Movie(false));
    rig.until("detenido", |e| matches!(e, Event::MovieState(false)));
    rig.until(
        "el vídeo",
        |e| matches!(e, Event::FileAdded(f) if f.kind == FileKind::Video),
    );
    assert!(!rig.camera.live_view());
    rig.send(Command::SyncClock);
    rig.until("aviso", |e| matches!(e, Event::Notice(_)));
    assert!(
        rig.camera
            .writes()
            .iter()
            .any(|(key, _)| key == "syncdatetimeutc")
    );
}

#[test]
fn dial_changes_reload_the_settings_once() {
    let mut rig = Rig::fast();
    rig.send(Command::LoadConfig);
    rig.until("Config", |e| matches!(e, Event::Config(_)));
    for iso in ["200", "800", "1600"] {
        rig.camera.turn_dial("iso", iso);
    }
    let event = rig.until("Config", |e| matches!(e, Event::Config(_)));
    let Event::Config(config) = event else {
        unreachable!()
    };
    let iso = config.find("iso").unwrap();
    assert!(matches!(&iso.kind, ConfigKind::Choice { value, .. } if value == "1600"));
    // Sin cambios reales no se molesta a la interfaz.
    rig.camera
        .signal(CameraSignal::Other("PTP Property d1d3 changed".into()));
    rig.listen(Duration::from_millis(2500));
    assert_eq!(rig.count(|e| matches!(e, Event::Config(_))), 2);
}

#[test]
fn a_dragged_slider_only_writes_the_last_value() {
    let mut rig = Rig::new(MockCamera::builder().latency(3.0));
    rig.send(Command::Capture);
    for iso in ["100", "200", "800", "1600"] {
        rig.send(Command::SetConfig {
            name: "iso".into(),
            value: ConfigValue::Choice(iso.into()),
        });
    }
    rig.until(
        "ConfigChanged",
        |e| matches!(e, Event::ConfigChanged { name } if name == "iso"),
    );
    let writes = rig.camera.writes();
    assert_eq!(writes.iter().filter(|(key, _)| key == "iso").count(), 1);
    assert_eq!(rig.camera.setting("iso").as_deref(), Some("1600"));
}

#[test]
fn uploads_are_announced_but_not_downloaded_back() {
    let mut rig = Rig::fast();
    let options = rig.options();
    let source = rig.dir.path().join("origen/SUBIDA.TXT");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, b"hola").unwrap();
    rig.send(Command::Tether(Some(options)));
    rig.send(Command::Upload {
        folder: "/store_00020001/DCIM/100CANON".into(),
        sources: vec![source, Path::new("/no/existe.jpg").into()],
    });
    rig.until("fin", |e| {
        matches!(e, Event::UploadProgress { done: 2, total: 2 })
    });
    rig.listen(Duration::from_millis(200));
    assert_eq!(rig.count(is_added), 1);
    assert_eq!(rig.count(is_failed), 1);
    assert!(!rig.dir.path().join("SUBIDA.TXT").exists());
}

fn fetch_and_delete(rig: &Rig, files: Vec<FileEntry>, options: DownloadOptions) {
    let ids = files.iter().map(|f| f.id.clone()).collect();
    rig.send(Command::Download { files, options });
    rig.send(Command::Delete(ids));
}

fn is_deleted(event: &Event) -> bool {
    matches!(event, Event::DeleteFinished { .. })
}

#[test]
fn what_was_not_downloaded_is_not_deleted() {
    // Falla un archivo suelto: los demás sí se borran.
    let mut rig = Rig::new(MockCamera::builder().latency(0.0).failing("IMG_0002.CR3"));
    fetch_and_delete(&rig, rig.files("CR3", 3), rig.options());
    let end = rig.until("DeleteFinished", is_deleted);
    assert!(matches!(
        end,
        Event::DeleteFinished {
            deleted: 2,
            kept: 1,
            cancelled: false
        }
    ));
    let left = rig.camera.files();
    assert_eq!(left.len(), 58);
    assert!(left.iter().any(|f| f.id.name == "IMG_0002.CR3"));
    assert_eq!(rig.count(is_failed), 0, "no se intentó borrar el que falló");

    // El lote no puede ni empezar.
    let mut rig = Rig::fast();
    let options = DownloadOptions {
        template: "mala".into(),
        ..rig.options()
    };
    fetch_and_delete(&rig, rig.files("CR3", 3), options);
    rig.until("DeleteFinished", is_deleted);
    assert_eq!(rig.camera.files().len(), 60);

    // Un error corta el lote por la mitad: solo se borra lo que llegó antes.
    let mut rig = Rig::fast();
    let options = DownloadOptions {
        session: "disco lleno tras 1".into(),
        ..rig.options()
    };
    fetch_and_delete(&rig, rig.files("CR3", 3), options);
    assert!(rig.summary().cancelled);
    let end = rig.until("DeleteFinished", is_deleted);
    assert!(matches!(
        end,
        Event::DeleteFinished {
            deleted: 1,
            kept: 2,
            ..
        }
    ));
    assert_eq!(rig.camera.files().len(), 59);
}

#[test]
fn a_delete_sent_during_the_failing_transfer_also_waits() {
    let mut rig = Rig::new(MockCamera::builder().latency(1.0));
    let files = rig.files("CR3", 1);
    let id = files[0].id.clone();
    let options = DownloadOptions {
        session: "disco lleno tras 0".into(),
        ..rig.options()
    };
    rig.send(Command::Download { files, options });
    rig.until("avance", |e| matches!(e, Event::DownloadProgress { .. }));
    rig.send(Command::Delete(vec![id]));
    rig.until("DeleteFinished", is_deleted);
    assert_eq!(rig.camera.files().len(), 60);
}

#[test]
fn cancelling_a_download_also_spares_its_files() {
    let mut rig = Rig::new(MockCamera::builder().latency(5.0));
    let files = rig.files("MP4", 1);
    let id = files[0].id.clone();
    rig.download(files);
    rig.until("avance", |e| matches!(e, Event::DownloadProgress { .. }));
    rig.send(Command::Delete(vec![id]));
    rig.send(Command::CancelDownloads);
    // Lo pedido después de cancelar sí se hace.
    rig.download(rig.files("JPG", 1));
    assert!(rig.summary().cancelled);
    assert_eq!(rig.summary().saved, 1);
    assert_eq!(rig.count(is_deleted), 1);
    assert_eq!(rig.camera.files().len(), 60);
}

#[test]
fn a_skipped_name_is_not_a_copy() {
    let mut rig = Rig::fast();
    let options = DownloadOptions {
        session: "omitir".into(),
        ..rig.options()
    };
    fetch_and_delete(&rig, rig.files("CR3", 1), options);
    rig.until("DeleteFinished", is_deleted);
    assert_eq!(rig.camera.files().len(), 60);
}

#[test]
fn every_photo_goes_to_the_card_from_the_start() {
    // La cámara rechaza el cambio un par de veces mientras termina de despertar.
    let mut rig = Rig::new(MockCamera::builder().latency(0.0).flaky(
        "capturetarget",
        "Memory card",
        2,
    ));
    rig.until(
        "el destino",
        |e| matches!(e, Event::ConfigChanged { name } if name == "capturetarget"),
    );
    let ids = rig.camera.press_shutter();
    assert!(ids.iter().all(|id| id.folder.ends_with("CANON")), "{ids:?}");
    rig.gather(2, is_added);
}

#[test]
fn a_bracket_keeps_both_files_of_every_shot() {
    let mut rig = Rig::fast();
    let options = rig.options();
    rig.send(Command::Tether(Some(options)));
    rig.send(bracket(&["1/60", "1/125", "1/250"]));
    assert!(!rig.finished());
    rig.gather(6, is_saved);
    assert_eq!(rig.count(is_added), 6);

    // Y dos disparos sueltos seguidos.
    rig.send(Command::Capture);
    rig.send(Command::Capture);
    rig.gather(10, is_saved);
}

#[test]
fn sequences_insist_while_the_camera_is_busy() {
    let mut rig = Rig::new(
        MockCamera::builder()
            .latency(0.0)
            .flaky("shutterspeed", "1/250", 3)
            .flaky("manualfocusdrive", "Far 1", 2)
            .flaky("eosremoterelease", "Press Full MF", 2),
    );
    rig.send(bracket(&["1/60", "1/250", "1/125"]));
    assert!(!rig.finished());
    assert_eq!(rig.camera.captures().len(), 3);
    rig.send(Command::RunSequence(Sequence::FocusStack {
        shots: 2,
        step: FocusStep::Far1,
        steps_between: 1,
        settle: Duration::ZERO,
    }));
    assert!(!rig.finished());
    assert_eq!(rig.camera.captures().len(), 5);
    assert_eq!(rig.count(is_failed), 0);
}

fn stack() -> Command {
    Command::RunSequence(Sequence::FocusStack {
        shots: 4,
        step: FocusStep::Far2,
        steps_between: 1,
        settle: Duration::ZERO,
    })
}

#[test]
fn a_focus_stack_does_not_refocus() {
    let mut rig = Rig::fast();
    rig.send(stack());
    assert!(!rig.finished());
    let focus = rig.camera.focused_at();
    assert_eq!(focus.len(), 4);
    assert!(focus.windows(2).all(|w| w[1] == w[0] + 9), "{focus:?}");
    assert_eq!(rig.count(|e| matches!(e, Event::Captured(_))), 4);
    rig.gather(8, is_added);

    // Sin esa forma de disparar se avisa, porque la pila puede salir mal.
    let mut rig = Rig::new(
        MockCamera::builder()
            .latency(0.0)
            .without_key("eosremoterelease"),
    );
    rig.send(stack());
    assert!(!rig.finished());
    assert_eq!(
        rig.count(|e| matches!(e, Event::Notice(text) if text.contains("autoenfocar"))),
        1
    );
}

#[test]
fn bulb_needs_the_camera_in_bulb() {
    let builder = || {
        MockCamera::builder()
            .latency(0.0)
            .without_choice("shutterspeed", "bulb")
    };
    for builder in [builder(), builder().without_key("autoexposuremode")] {
        let mut rig = Rig::new(builder);
        rig.send(bulb(20));
        assert!(rig.finished());
        assert_eq!(rig.count(is_failed), 1);
        assert!(
            rig.camera.captures().is_empty(),
            "no se pulsó el disparador"
        );
    }
    // Con el dial en B solo aparece como valor, o como modo.
    let mut rig = Rig::new(builder().setting("shutterspeed", "bulb"));
    rig.send(bulb(20));
    assert!(!rig.finished());
    let mut rig = Rig::new(builder().setting("autoexposuremode", "Bulb"));
    rig.send(bulb(20));
    assert!(!rig.finished());
    assert_eq!(rig.count(is_failed), 0);
}

#[test]
fn cancelling_downloads_spares_the_automatic_ones() {
    let mut rig = Rig::new(MockCamera::builder().latency(0.3));
    let options = rig.options();
    rig.send(Command::Tether(Some(options)));
    rig.until("TetherState", |e| matches!(e, Event::TetherState(true)));
    for _ in 0..4 {
        rig.camera.press_shutter();
    }
    rig.until("avance", |e| matches!(e, Event::DownloadProgress { .. }));
    rig.download(rig.files("MP4", 1));
    // También las que quedaron pendientes al desactivarla.
    rig.send(Command::Tether(None));
    rig.send(Command::CancelDownloads);
    rig.gather(8, is_saved);
    let summaries: Vec<_> = rig
        .log
        .iter()
        .filter_map(|e| match e {
            Event::DownloadFinished(s) => Some((s.automatic, s.cancelled)),
            _ => None,
        })
        .collect();
    assert_eq!(summaries.iter().filter(|s| **s == (false, true)).count(), 1);
    assert!(summaries.iter().all(|s| *s != (true, true)));
    let queue = rig.log.iter().rev().find_map(|e| match e {
        Event::TetherQueue(left) => Some(*left),
        _ => None,
    });
    assert_eq!(queue, Some(0));
}

#[test]
fn a_late_timelapse_still_serves_everything_else() {
    // Cada disparo tarda más que el intervalo.
    let mut rig = Rig::new(MockCamera::builder().setting("imageformat", "RAW"));
    rig.send(timelapse(100, None));
    rig.until("dos disparos", |e| {
        matches!(e, Event::SequenceProgress { done: 2, .. })
    });
    rig.send(Command::SetConfig {
        name: "iso".into(),
        value: ConfigValue::Choice("800".into()),
    });
    rig.send(Command::LiveView(true));
    let from = rig.camera.captures().len();
    rig.until(
        "iso",
        |e| matches!(e, Event::ConfigChanged { name } if name == "iso"),
    );
    rig.until("vista en vivo", |e| matches!(e, Event::LiveViewState(true)));
    assert!(rig.camera.captures().len() <= from + 3);
    rig.send(Command::CancelSequence);
    assert!(rig.finished());
}

#[test]
fn a_recording_never_survives_the_session() {
    let mut rig = Rig::new(MockCamera::builder().latency(0.0).flaky(
        "movierecordtarget",
        "None",
        3,
    ));
    rig.send(Command::Movie(true));
    rig.until("grabando", |e| matches!(e, Event::MovieState(true)));
    rig.send(Command::Close);
    assert_eq!(rig.closed(), None);
    assert_eq!(
        rig.camera.setting("movierecordtarget").as_deref(),
        Some("None")
    );
}

#[test]
fn a_failed_stop_is_never_reported_as_stopped() {
    let mut rig = Rig::new(MockCamera::builder().latency(0.0).flaky(
        "movierecordtarget",
        "None",
        100,
    ));
    rig.send(Command::Movie(false));
    rig.until("Failed", is_failed);
    rig.listen(Duration::from_millis(100));
    assert_eq!(rig.count(|e| matches!(e, Event::MovieState(_))), 0);
}

#[test]
fn hiding_live_view_does_not_disturb_a_recording() {
    let mut rig = Rig::fast();
    rig.send(Command::LiveView(true));
    rig.send(Command::Movie(true));
    rig.send(Command::LiveView(false));
    rig.until("vista apagada", |e| {
        matches!(e, Event::LiveViewState(false))
    });
    assert!(rig.camera.live_view(), "grabar necesita el visor");
    rig.send(Command::Movie(false));
    rig.until("detenido", |e| matches!(e, Event::MovieState(false)));
    assert!(!rig.camera.live_view());
}

#[test]
fn uploads_end_exactly_once_and_can_be_cancelled_alone() {
    let mut rig = Rig::new(MockCamera::builder());
    let sources: Vec<_> = (0..40)
        .map(|n| {
            let path = rig.dir.path().join(format!("SUBIDA{n}.TXT"));
            std::fs::write(&path, b"hola").unwrap();
            path
        })
        .collect();
    let folder = "/store_00020001/DCIM/100CANON".to_owned();
    for sources in [sources[..30].to_vec(), sources[30..].to_vec()] {
        rig.send(Command::Upload {
            folder: folder.clone(),
            sources,
        });
    }
    rig.until("avance", |e| {
        matches!(e, Event::UploadProgress { done: 2, .. })
    });
    rig.send(timelapse(60_000, None));
    rig.send(Command::CancelUpload);
    let is_end = |e: &Event| {
        matches!(
            e,
            Event::UploadFinished {
                cancelled: true,
                ..
            }
        )
    };
    rig.gather(2, is_end);
    assert_eq!(
        rig.count(|e| matches!(e, Event::SequenceFinished { .. })),
        0
    );
    rig.send(Command::Upload {
        folder,
        sources: sources[38..].to_vec(),
    });
    rig.until("fin", |e| {
        matches!(
            e,
            Event::UploadFinished {
                done: 2,
                total: 2,
                cancelled: false
            }
        )
    });
}
