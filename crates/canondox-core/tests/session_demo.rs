//! Sesión pública contra la cámara simulada, como la usan las interfaces.
use canondox_core::{
    FileEntry,
    download::{Conflict, DownloadOptions, DownloadSummary, FileOutcome},
    mock::{self, MockBuilder, MockCamera, MockHandle},
    session::{Command, Event, Session},
};
use std::{
    path::Path,
    sync::OnceLock,
    time::{Duration, Instant},
};

/// El historial vive en `XDG_DATA_HOME`: nunca el del usuario.
fn isolate() {
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    HOME.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        for key in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"] {
            // SAFETY: todas las pruebas pasan por aquí antes de crear hilos que lean el entorno.
            unsafe { std::env::set_var(key, dir.path()) };
        }
        dir
    });
}

fn start(builder: MockBuilder) -> (Session, MockHandle) {
    isolate();
    let (backend, handle) = builder.build();
    (Session::spawn(move || Ok(backend)), handle)
}

fn wait<T>(session: &Session, mut pick: impl FnMut(Event) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        match session.events.try_recv() {
            Ok(event) => {
                if let Some(found) = pick(event) {
                    return found;
                }
            }
            Err(error) if error.is_closed() => break,
            Err(_) => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    panic!("no llegó el evento esperado");
}

fn options(destination: &Path) -> DownloadOptions {
    DownloadOptions {
        destination: destination.join("fotos"),
        template: "{name}.{ext}".into(),
        conflict: Conflict::Rename,
        ..Default::default()
    }
}

fn download(
    session: &Session,
    files: Vec<FileEntry>,
    options: DownloadOptions,
) -> (DownloadSummary, Vec<FileOutcome>) {
    session.send(Command::Download { files, options });
    let mut outcomes = Vec::new();
    let summary = wait(session, |event| match event {
        Event::FileFinished { outcome, .. } => {
            outcomes.push(outcome);
            None
        }
        Event::DownloadFinished(summary) => Some(summary),
        _ => None,
    });
    (summary, outcomes)
}

fn pick(handle: &MockHandle, names: &[&str]) -> Vec<FileEntry> {
    let files = handle.files().into_iter();
    files
        .filter(|f| names.contains(&f.id.name.as_str()))
        .collect()
}

#[test]
fn the_demo_lists_and_shows_thumbnails() {
    isolate();
    let session = Session::spawn(mock::open);
    session.send(Command::ListFiles);
    let mut files = Vec::new();
    let total = wait(&session, |event| match event {
        Event::FilesBatch(batch) => {
            files.extend(batch);
            None
        }
        Event::FilesDone { total } => Some(total),
        _ => None,
    });
    assert_eq!((total, files.len()), (60, 60));
    for file in files.iter().take(3) {
        session.send(Command::Thumbnail(file.id.clone()));
    }
    for _ in 0..3 {
        let data = wait(&session, |event| match event {
            Event::Thumbnail { data, .. } => Some(data),
            _ => None,
        });
        assert_eq!(image::load_from_memory(&data).unwrap().width(), 160);
    }
    session.send(Command::Close);
    wait(&session, |event| match event {
        Event::Closed { reason } => {
            assert_eq!(reason, None);
            Some(())
        }
        _ => None,
    });
}

#[test]
fn downloads_and_then_skips_what_it_already_has() {
    let dir = tempfile::tempdir().unwrap();
    let (session, handle) = start(MockCamera::builder().latency(0.0));
    let files = pick(&handle, &["IMG_0001.JPG", "IMG_0001.CR3"]);
    let (summary, outcomes) = download(&session, files.clone(), options(dir.path()));
    assert_eq!((summary.saved, summary.failed), (2, 0));
    for (file, outcome) in files.iter().zip(&outcomes) {
        let FileOutcome::Saved { path } = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(std::fs::metadata(path).unwrap().len(), file.size);
    }
    let (summary, _) = download(&session, files, options(dir.path()));
    assert_eq!((summary.saved, summary.skipped), (0, 2));
}

#[test]
fn hook_problems_reach_the_user_without_failing_the_photo() {
    let dir = tempfile::tempdir().unwrap();
    // Con la tarjeta ya elegida no hay aviso de haberla cambiado.
    let camera = MockCamera::builder()
        .latency(0.0)
        .setting("capturetarget", "Memory card");
    let (session, handle) = start(camera);
    session.send(Command::Download {
        // Una que ninguna otra prueba baja: comparten el historial.
        files: pick(&handle, &["IMG_0006.CR3"]),
        options: DownloadOptions {
            hook: Some(vec!["false".into()]),
            ..options(dir.path())
        },
    });
    let mut notices = Vec::new();
    let summary = wait(&session, |event| match event {
        Event::Notice(text) => {
            notices.push(text);
            None
        }
        Event::DownloadFinished(summary) => Some(summary),
        _ => None,
    });
    assert_eq!((summary.saved, summary.failed), (1, 0));
    assert_eq!(notices.len(), 1, "{notices:?}");
}

#[test]
fn bad_files_do_not_stop_the_batch_nor_get_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let names = ["IMG_0002.JPG", "IMG_0003.CR3", "IMG_0004.CR3"];
    let (session, handle) = start(
        MockCamera::builder()
            .latency(0.0)
            .failing(names[0])
            .truncate(names[1]),
    );
    let options = DownloadOptions {
        delete_after: true,
        ..options(dir.path())
    };
    let (summary, _) = download(&session, pick(&handle, &names), options);
    assert_eq!((summary.saved, summary.failed, summary.deleted), (1, 2, 1));
    let left: Vec<_> = pick(&handle, &names)
        .into_iter()
        .map(|f| f.id.name)
        .collect();
    assert_eq!(left, names[..2]);
}

#[test]
fn cancelling_leaves_no_partial_file() {
    let dir = tempfile::tempdir().unwrap();
    let (session, handle) = start(MockCamera::builder().latency(5.0));
    session.send(Command::Download {
        files: pick(&handle, &["MVI_0009.MP4"]),
        options: options(dir.path()),
    });
    wait(&session, |event| {
        matches!(event, Event::DownloadProgress { .. }).then_some(())
    });
    session.send(Command::Cancel);
    let summary = wait(&session, |event| match event {
        Event::DownloadFinished(summary) => Some(summary),
        _ => None,
    });
    assert!(summary.cancelled);
    let folder = dir.path().join("fotos");
    assert!(!folder.join("MVI_0009.MP4").exists());
    let left = std::fs::read_dir(folder).map_or(0, |entries| entries.count());
    assert_eq!(left, 0);
}

#[test]
fn tether_saves_both_files_of_a_remote_shot() {
    let dir = tempfile::tempdir().unwrap();
    let (session, _handle) = start(MockCamera::builder().latency(0.0));
    session.send(Command::Tether(Some(options(dir.path()))));
    session.send(Command::Capture);
    let mut saved = 0;
    wait(&session, |event| {
        saved += u32::from(matches!(
            event,
            Event::FileFinished {
                outcome: FileOutcome::Saved { .. },
                ..
            }
        ));
        (saved == 2).then_some(())
    });
}

/// Originales que una versión anterior anotó desde la caché del visor.
#[test]
fn a_cached_original_does_not_count_as_downloaded() {
    let dir = tempfile::tempdir().unwrap();
    let (session, camera) = start(MockCamera::builder().latency(0.0));
    let files = pick(&camera, &["IMG_0003.JPG"]);
    let cache = directories::BaseDirs::new().unwrap().cache_dir().to_owned();
    let preview = DownloadOptions {
        destination: cache.join("canondox/originales"),
        ..options(dir.path())
    };
    let (summary, _) = download(&session, files.clone(), preview);
    assert_eq!(summary.saved, 1);
    let (summary, outcomes) = download(&session, files, options(dir.path()));
    assert_eq!(summary.saved, 1, "{outcomes:?}");
    assert!(dir.path().join("fotos/IMG_0003.JPG").exists());
}
