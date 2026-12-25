//! Sesión guionizada para probar los comandos sin el núcleo.
use crate::{
    client::Client,
    commands::with_client,
    failure::Outcome,
    interrupt::Interrupt,
    output::Output,
    select::tests::{card, entry},
    values::tests::tree,
};
use canondox_core::{
    CameraInfo, Capabilities, FileEntry, FileId,
    download::{DownloadSummary, FileOutcome},
    session::{Command, Event, Session},
};
use std::{
    cell::RefCell,
    io::{self, Write},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

/// Un aviso con este texto retrasa los sucesos que lo siguen.
const PAUSE: &str = "pausa";

/// Respuesta a una orden: `None` deja la respuesta habitual.
type Script = dyn FnMut(&Command) -> Option<Vec<Event>> + Send;

fn info() -> CameraInfo {
    CameraInfo {
        model: "Canon EOS R10".into(),
        port: "demo".into(),
        serial: Some("1".into()),
        firmware: None,
        lens: None,
        battery: None,
        summary: String::new(),
        capabilities: Capabilities {
            live_view: true,
            ..Default::default()
        },
    }
}

fn saved(file: FileId) -> Event {
    let path = format!("/d/{}", file.name).into();
    Event::FileFinished {
        file,
        outcome: FileOutcome::Saved { path },
    }
}

fn usual(command: &Command) -> Vec<Event> {
    match command {
        Command::Thumbnail(id) => vec![Event::ThumbnailFailed(id.clone())],
        Command::ListFiles => {
            let mut events = vec![Event::FilesReset];
            events.extend(card().chunks(2).map(|c| Event::FilesBatch(c.to_vec())));
            events.push(Event::FilesDone {
                total: card().len(),
            });
            events
        }
        Command::Delete(ids) => ids.iter().cloned().map(Event::FileDeleted).collect(),
        Command::LoadConfig => vec![Event::Config(tree())],
        Command::SetConfig { name, .. } => vec![Event::ConfigChanged { name: name.clone() }],
        Command::Tether(options) => vec![Event::TetherState(options.is_some())],
        Command::Download { files, .. } => {
            let mut events = vec![Event::DownloadStarted {
                files: files.len(),
                bytes: 0,
            }];
            events.extend(files.iter().map(|f| saved(f.id.clone())));
            events.push(Event::DownloadFinished(DownloadSummary {
                saved: files.len(),
                ..Default::default()
            }));
            events
        }
        _ => Vec::new(),
    }
}

#[derive(Clone, Default)]
struct Buffer(Rc<RefCell<Vec<u8>>>);
impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub struct Run {
    pub result: Outcome,
    pub stdout: Vec<u8>,
    pub commands: Vec<Command>,
}

impl Run {
    pub fn text(&self) -> String {
        String::from_utf8(self.stdout.clone()).unwrap()
    }
    pub fn names(&self) -> Vec<String> {
        self.commands
            .iter()
            .filter(|c| !matches!(c, Command::Thumbnail(_)))
            .map(|c| {
                let text = format!("{c:?}");
                text.split([' ', '(', '{']).next().unwrap().to_owned()
            })
            .collect()
    }
}

pub fn run(
    json: bool,
    interrupt: &Interrupt,
    mut script: Box<Script>,
    action: impl FnOnce(&mut Client, &mut Output) -> Outcome,
) -> Run {
    let (commands, command_rx) = async_channel::unbounded::<Command>();
    let (event_tx, events) = async_channel::unbounded();
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        let _ = event_tx.try_send(Event::Info(info()));
        while let Ok(command) = command_rx.recv_blocking() {
            seen.lock().unwrap().push(command.clone());
            if matches!(command, Command::Close) {
                break;
            }
            for event in script(&command).unwrap_or_else(|| usual(&command)) {
                if matches!(&event, Event::Notice(text) if text == PAUSE) {
                    std::thread::sleep(Duration::from_millis(2500));
                }
                let _ = event_tx.try_send(event);
            }
        }
        let _ = event_tx.try_send(Event::Closed { reason: None });
    });
    let client = Client::new(Session { commands, events }, interrupt.clone());
    let buffer = Buffer::default();
    let mut out = Output::to(buffer.clone(), json);
    let result = with_client(client, &mut out, action);
    let commands = log.lock().unwrap().clone();
    Run {
        result,
        stdout: buffer.0.borrow().clone(),
        commands,
    }
}

mod tests {
    use super::*;
    use crate::{
        args::{CaptureArgs, Cli, Command as Sub, SequenceCommand},
        commands::{config, files, shooting, transfer},
        failure::{CANCELLED, Failure, GENERAL, NO_CAMERA, NO_MATCH, OK, PARTIAL, USAGE},
        help,
    };
    use canondox_core::{ConfigValue, download::DownloadOptions};
    use clap::FromArgMatches;

    fn parse(args: &[&str]) -> Sub {
        let matches = help::command()
            .try_get_matches_from([&["canondox"], args].concat())
            .unwrap();
        Cli::from_arg_matches(&matches).unwrap().command
    }

    fn quiet() -> Box<Script> {
        Box::new(|_| None)
    }

    fn list(args: &[&str], json: bool, script: Box<Script>) -> Run {
        let Sub::Listar(args) = parse(&[&["listar"], args].concat()) else {
            panic!()
        };
        run(json, &Interrupt::default(), script, |c, out| {
            files::list(c, out, &args)
        })
    }

    fn delete(args: &[&str], script: Box<Script>) -> Run {
        let Sub::Borrar(args) = parse(&[&["borrar", "--si"], args].concat()) else {
            panic!()
        };
        run(true, &Interrupt::default(), script, |c, out| {
            files::delete(c, out, &args)
        })
    }

    fn download(args: &[&str], script: Box<Script>) -> Run {
        let Sub::Descargar(args) = parse(&[&["descargar"], args].concat()) else {
            panic!()
        };
        run(true, &Interrupt::default(), script, |c, out| {
            transfer::download(c, out, &args, DownloadOptions::default())
        })
    }

    fn capture_with_download(count: u32, script: Box<Script>) -> Run {
        let args = CaptureArgs {
            cantidad: count,
            enfocar: false,
            descargar: true,
            output: Default::default(),
        };
        run(true, &Interrupt::default(), script, |c, out| {
            shooting::capture(c, out, &args, Some(DownloadOptions::default()))
        })
    }

    #[test]
    fn listing_prints_json_or_a_table_and_closes() {
        let run = list(&["--tipo", "raw"], true, quiet());
        assert_eq!(run.result, Ok(OK));
        let files: Vec<FileEntry> = serde_json::from_slice(&run.stdout).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(run.names(), ["ListFiles", "Close"]);
        let run = list(&[], false, quiet());
        assert_eq!(run.text().lines().count(), 6);
    }

    #[test]
    fn camera_failures_become_exit_codes() {
        let failing = |event: Event| -> Box<Script> {
            Box::new(move |c| matches!(c, Command::ListFiles).then(|| vec![event.clone()]))
        };
        let run = list(
            &[],
            true,
            failing(Event::Failed {
                action: "Listar".into(),
                message: "x".into(),
            }),
        );
        assert_eq!(run.result, Err(Failure::general("Listar: x")));
        assert!(run.stdout.is_empty());
        assert_eq!(run.names(), ["ListFiles", "Cancel", "Close"]);

        let reason = Some(canondox_core::Error::Disconnected.to_string());
        let run = list(&[], true, failing(Event::Closed { reason }));
        assert_eq!(run.result.unwrap_err().code, NO_CAMERA);
    }

    #[test]
    fn deletion_reports_what_remains() {
        let run = delete(&["MVI_0002.MP4"], quiet());
        assert_eq!(run.result, Ok(OK));
        assert_eq!(delete(&["*"], quiet()).result.unwrap_err().code, USAGE);

        let partial: Box<Script> = Box::new(|c| match c {
            Command::Delete(ids) => Some(vec![
                Event::FileDeleted(ids[0].clone()),
                Event::Failed {
                    action: "Borrar".into(),
                    message: "protegido".into(),
                },
            ]),
            _ => None,
        });
        let run = delete(&["--carpeta", "101CANON"], partial);
        assert_eq!(run.result, Ok(PARTIAL));
        let report: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
        assert_eq!(report["deleted"].as_array().unwrap().len(), 1);
        assert_eq!(report["remaining"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn downloads_report_every_file() {
        let run = download(&["100CANON/*.JPG", "*.CR3"], quiet());
        assert_eq!(run.result, Ok(OK));
        let report: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
        assert_eq!(report["files"][0]["status"], "saved");
        assert_eq!(report["files"].as_array().unwrap().len(), 2);
        assert_eq!(report["summary"]["saved"], 2);
        let none = download(&["--desde", "2027-01-01"], quiet());
        assert_eq!(none.result.unwrap_err().code, NO_MATCH);

        let rejected: Box<Script> = Box::new(|c| {
            matches!(c, Command::Download { .. }).then(|| {
                vec![
                    Event::Failed {
                        action: "Descargar".into(),
                        message: "destino no válido".into(),
                    },
                    Event::DownloadFinished(DownloadSummary::default()),
                ]
            })
        });
        assert_eq!(download(&[], rejected).result.unwrap_err().code, GENERAL);
    }

    #[test]
    fn capture_waits_for_raw_and_jpeg() {
        let raw = entry("/s/DCIM/101CANON", "IMG_0009.CR3", "hoy");
        let jpeg = entry("/s/DCIM/101CANON", "IMG_0009.JPG", "hoy");
        let run = capture_with_download(
            1,
            Box::new(move |c| {
                matches!(c, Command::Capture).then(|| {
                    vec![
                        Event::Captured(raw.id.clone()),
                        Event::FileAdded(raw.clone()),
                        saved(raw.id.clone()),
                        Event::FileAdded(jpeg.clone()),
                        saved(jpeg.id.clone()),
                    ]
                })
            }),
        );
        assert_eq!(run.result, Ok(OK));
        assert_eq!(run.names(), ["Tether", "Capture", "Tether", "Close"]);
        let events: Vec<serde_json::Value> = run
            .text()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0]["event"], "captured");
        assert_eq!(events[2]["file"]["name"], "IMG_0009.JPG");
    }

    #[test]
    fn a_shot_without_file_does_not_block() {
        let args = CaptureArgs {
            cantidad: 1,
            enfocar: false,
            descargar: false,
            output: Default::default(),
        };
        let run = run(true, &Interrupt::default(), quiet(), |c, out| {
            shooting::capture(c, out, &args, None)
        });
        assert_eq!(run.result, Ok(OK));
        assert!(run.text().contains("\"file\":null"));
    }

    #[test]
    fn settings_are_matched_before_sending() {
        let set = |key: &str, value: &str| {
            let Sub::Ajustes(command) = parse(&["ajustes", "poner", key, value]) else {
                panic!()
            };
            run(false, &Interrupt::default(), quiet(), |c, out| {
                config::run(c, out, &command)
            })
        };
        let done = set("apertura", "f/2.8");
        assert_eq!(done.text(), "aperture = 2.8\n");
        assert!(done.commands.iter().any(|c| matches!(
            c,
            Command::SetConfig { name, value: ConfigValue::Choice(v) } if name == "aperture" && v == "2.8"
        )));
        let wrong = set("iso", "123");
        assert_eq!(wrong.result.unwrap_err().code, USAGE);
        assert!(
            !wrong
                .commands
                .iter()
                .any(|c| matches!(c, Command::SetConfig { .. }))
        );
    }

    fn timelapse(args: &[&str]) -> Run {
        let Sub::Secuencia(command) =
            parse(&[&["secuencia", "timelapse", "--intervalo", "1s"], args].concat())
        else {
            panic!()
        };
        assert!(matches!(command, SequenceCommand::Timelapse { .. }));
        let interrupt = Interrupt::default();
        let press = interrupt.clone();
        let script: Box<Script> = Box::new(move |c| match c {
            Command::RunSequence(_) => {
                press.trigger();
                Some(vec![Event::SequenceProgress {
                    done: 1,
                    total: None,
                }])
            }
            Command::Cancel => Some(vec![Event::SequenceFinished { cancelled: true }]),
            _ => None,
        });
        run(true, &interrupt, script, |c, out| {
            shooting::sequence(c, out, &command, None)
        })
    }

    #[test]
    fn interrupting_sends_cancel_then_close() {
        let endless = timelapse(&[]);
        assert_eq!(endless.result, Ok(OK));
        assert_eq!(endless.names(), ["RunSequence", "Cancel", "Close"]);
        assert_eq!(timelapse(&["-n", "9"]).result, Ok(CANCELLED));
    }

    /// La cámara termina la exposición mucho después de la paciencia habitual.
    #[test]
    fn an_interrupted_capture_waits_for_the_exposure() {
        let interrupt = Interrupt::default();
        let press = interrupt.clone();
        let shot = entry("/s/DCIM/101CANON", "IMG_0009.CR3", "hoy");
        let id = shot.id.clone();
        let script: Box<Script> = Box::new(move |c| {
            matches!(c, Command::Capture).then(|| {
                press.trigger();
                std::thread::sleep(Duration::from_millis(600));
                vec![Event::Captured(id.clone()), Event::FileAdded(shot.clone())]
            })
        });
        let args = CaptureArgs {
            cantidad: 3,
            enfocar: false,
            descargar: true,
            output: Default::default(),
        };
        let run = run(true, &interrupt, script, |c, out| {
            c.grace = Duration::from_millis(100);
            let result = shooting::capture(c, out, &args, Some(DownloadOptions::default()));
            assert!(!c.is_closed());
            result
        });
        assert_eq!(run.result, Err(Failure::cancelled()));
        assert!(
            run.text().contains("IMG_0009.CR3"),
            "se informa del disparo"
        );
        assert_eq!(
            run.names(),
            ["Tether", "Capture", "Cancel", "Tether", "Close"]
        );
    }

    #[test]
    fn an_interrupt_while_opening_prevents_the_action() {
        let interrupt = Interrupt::default();
        interrupt.trigger();
        let run = run(true, &interrupt, quiet(), |c, _| {
            c.start(Command::Capture).map(|()| OK)
        });
        assert_eq!(run.result, Err(Failure::cancelled()));
        assert_eq!(run.names(), ["Cancel", "Close"]);
    }

    #[test]
    fn a_failed_capture_still_downloads_the_previous_ones() {
        let shot = entry("/s/DCIM/101CANON", "IMG_0009.CR3", "hoy");
        let mut shots = 0;
        let script: Box<Script> = Box::new(move |c| {
            matches!(c, Command::Capture).then(|| {
                shots += 1;
                if shots == 1 {
                    vec![
                        Event::Captured(shot.id.clone()),
                        Event::FileAdded(shot.clone()),
                    ]
                } else {
                    // Su descarga termina cuando el segundo disparo ya falló.
                    vec![
                        Event::Failed {
                            action: "Capturar".into(),
                            message: "sin enfoque".into(),
                        },
                        saved(shot.id.clone()),
                    ]
                }
            })
        });
        let run = capture_with_download(3, script);
        assert_eq!(run.result, Err(Failure::general("Capturar: sin enfoque")));
        assert!(
            run.text().contains("\"status\":\"saved\""),
            "{}",
            run.text()
        );
        assert_eq!(
            run.names(),
            ["Tether", "Capture", "Capture", "Tether", "Cancel", "Close"]
        );
    }

    fn bulb(events: Vec<Event>) -> Run {
        let Sub::Secuencia(command) =
            parse(&["secuencia", "bulb", "--exposicion", "1s", "--descargar"])
        else {
            panic!()
        };
        let script: Box<Script> = Box::new(move |c| {
            matches!(c, Command::RunSequence(_)).then(|| {
                let end = Event::SequenceFinished { cancelled: false };
                [vec![end], events.clone()].concat()
            })
        });
        run(true, &Interrupt::default(), script, |c, out| {
            shooting::sequence(c, out, &command, Some(DownloadOptions::default()))
        })
    }

    #[test]
    fn a_bulb_photo_is_waited_for() {
        // Más de lo que se espera por el segundo archivo de una toma.
        let shot = entry("/s/DCIM/101CANON", "IMG_0009.CR3", "hoy");
        let late = bulb(vec![
            Event::Notice(PAUSE.into()),
            Event::FileAdded(shot.clone()),
            saved(shot.id),
        ]);
        assert_eq!(late.result, Ok(OK));
        assert!(late.text().contains("IMG_0009.CR3"));
        assert_eq!(bulb(Vec::new()).result, Ok(PARTIAL), "no llegó nada");
    }

    #[test]
    fn continuous_view_writes_raw_frames() {
        let Sub::Vista(args) = parse(&["vista", "--continuo", "--cuadros", "1"]) else {
            panic!()
        };
        let script: Box<Script> = Box::new(|c| {
            matches!(c, Command::LiveView(true)).then(|| {
                vec![
                    Event::LiveViewState(true),
                    Event::LiveFrame(b"\xff\xd8\xff\xd9".to_vec()),
                ]
            })
        });
        let run = run(false, &Interrupt::default(), script, |c, out| {
            shooting::live_view(c, out, &args)
        });
        assert_eq!(run.result, Ok(OK));
        assert_eq!(run.stdout, b"\xff\xd8\xff\xd9");
        assert_eq!(run.names(), ["LiveView", "LiveView", "Close"]);
    }
}
