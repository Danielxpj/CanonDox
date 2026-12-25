//! Disparo, video, vista en vivo y secuencias.
use super::{
    camera::done,
    files,
    transfer::{Watch, exit_code},
};
use crate::{
    args::{CaptureArgs, LiveArgs, SequenceCommand, SequenceOutput, VideoCommand},
    client::{Client, failed},
    failure::{CANCELLED, Failure, GENERAL, OK, Outcome, PARTIAL},
    output::{Output, note},
    progress, select, values,
};
use canondox_core::{
    ConfigKind, ConfigNode, Error, FileEntry, FileId, FileKind,
    download::DownloadOptions,
    session::{Command, Event, Sequence},
};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(100);

fn path_of(id: &FileId) -> String {
    select::full_path(&FileEntry {
        id: id.clone(),
        kind: FileKind::Other,
        size: 0,
        modified: None,
        width: None,
        height: None,
    })
}

fn captured(out: &mut Output, id: Option<&FileId>, shot: u32, total: Option<u32>) -> Outcome<()> {
    if out.json {
        return out.record(&serde_json::json!({ "event": "captured", "shot": shot, "file": id }));
    }
    let of = total.map(|t| format!("/{t}")).unwrap_or_default();
    let file = id.map_or_else(|| "hecho".into(), path_of);
    out.text(&format!("Disparo {shot}{of}: {file}"))
}

pub fn capture(
    client: &mut Client,
    out: &mut Output,
    args: &CaptureArgs,
    options: Option<DownloadOptions>,
) -> Outcome {
    let mut watch = match &options {
        Some(options) => Some(Watch::start(client, options)?),
        None => None,
    };
    let result =
        (1..=args.cantidad).try_for_each(|shot| take_shot(client, out, args, shot, &mut watch));
    let (Some(watch), Some(options)) = (watch, options) else {
        return result.map(|()| OK);
    };
    // Aunque algo falle a medias, las fotos ya hechas se descargan o al menos se enumeran.
    if client.is_closed() {
        return result.map(|()| OK);
    }
    let summary = watch.finish(client, out, options);
    result?;
    Ok(exit_code(&summary?, client.interrupted()))
}

fn take_shot(
    client: &mut Client,
    out: &mut Output,
    args: &CaptureArgs,
    shot: u32,
    watch: &mut Option<Watch>,
) -> Outcome<()> {
    /// La orden de enfocar no avisa al terminar, y el disparo la anula.
    const FOCUS_TIME: Duration = Duration::from_secs(1);
    let mut observe = |event: &Event| {
        if let Some(watch) = watch {
            watch.observe(event, out);
        }
    };
    if args.enfocar {
        let failures = client.settle(Command::Autofocus, &mut observe)?;
        if !failures.is_empty() {
            return Err(Failure::general(failures.join("; ")));
        }
        client.pause(FOCUS_TIME, &mut observe)?;
    }
    let id = client.capture(&mut observe)?;
    if let Some(watch) = watch {
        watch.count_shots(1, None);
        watch.check()?;
    }
    captured(out, id.as_ref(), shot, Some(args.cantidad))
}

pub fn movie(client: &mut Client, out: &mut Output, command: &VideoCommand) -> Outcome {
    let VideoCommand::Iniciar { duracion } = command else {
        stop_movie(client)?;
        return done(
            out,
            &serde_json::json!({ "recording": false }),
            "Grabación detenida.",
        );
    };
    client.request(Command::Movie(true), |event| {
        matches!(event, Event::MovieState(true)).then_some(())
    })?;
    let start = Instant::now();
    note(&match duracion {
        Some(limit) => format!(
            "Grabando {} s; Ctrl+C para detener antes.",
            limit.as_secs_f32()
        ),
        None => "Grabando; Ctrl+C para detener.".into(),
    });
    let result = record(client, start, *duracion);
    match result {
        Ok(true) => stop_movie(client)?,
        Ok(false) => {}
        Err(error) => {
            // La cámara no debe quedar grabando por un fallo ajeno a la grabación.
            client.send(Command::Movie(false));
            return Err(error);
        }
    }
    let seconds = start.elapsed().as_secs_f32();
    done(
        out,
        &serde_json::json!({ "recording": false, "seconds": seconds }),
        &format!("Grabación detenida tras {seconds:.1} s."),
    )
}

/// Devuelve `false` si la cámara terminó de grabar por su cuenta.
fn record(client: &mut Client, start: Instant, limit: Option<Duration>) -> Outcome<bool> {
    while !client.interrupted() && limit.is_none_or(|l| start.elapsed() < l) {
        match client.poll(TICK)? {
            Some(Event::MovieState(false)) => return Ok(false),
            Some(Event::Failed { action, message }) => return Err(failed(&action, &message)),
            _ => {}
        }
    }
    Ok(true)
}

fn stop_movie(client: &mut Client) -> Outcome<()> {
    client.send(Command::Movie(false));
    client.wait(|event| match event {
        Event::MovieState(false) => Ok(Some(())),
        Event::Failed { action, message } => Err(failed(&action, &message)),
        _ => Ok(None),
    })
}

/// Comprobaciones que no necesitan la cámara.
pub fn check_live_args(args: &LiveArgs, out: &Output) -> Outcome<()> {
    if args.continuo && out.json {
        return Err(Failure::usage(
            "--continuo escribe MJPEG en stdout y no se puede combinar con --json",
        ));
    }
    if args.continuo && out.terminal {
        return Err(Failure::usage(
            "stdout es una terminal; redirige la salida, p. ej. canondox vista --continuo | ffplay -f mjpeg -",
        ));
    }
    if let Some(path) = &args.salida
        && !args.reemplazar
        && path.exists()
    {
        return Err(Failure::usage(format!(
            "{} ya existe; usa --reemplazar",
            path.display()
        )));
    }
    Ok(())
}

pub fn live_view(client: &mut Client, out: &mut Output, args: &LiveArgs) -> Outcome {
    if client
        .info
        .as_ref()
        .is_some_and(|i| !i.capabilities.live_view)
    {
        return Err(Error::Unsupported("vista en vivo".into()).into());
    }
    client.start(Command::LiveView(true))?;
    let result = match &args.salida {
        Some(path) => next_frame(client).and_then(|frame| {
            files::save_local(path, &frame, args.reemplazar)?;
            done(
                out,
                &serde_json::json!({ "path": path, "bytes": frame.len() }),
                &format!("Fotograma guardado en {}", path.display()),
            )
        }),
        None => stream(client, out, args.cuadros),
    };
    client.send(Command::LiveView(false));
    result
}

fn live_event(event: Event) -> Outcome<Option<Vec<u8>>> {
    match event {
        Event::LiveFrame(frame) => Ok(Some(frame)),
        Event::LiveViewState(false) => Err(Failure::general("la cámara detuvo la vista en vivo")),
        Event::Failed { action, message } => Err(failed(&action, &message)),
        _ => Ok(None),
    }
}

fn next_frame(client: &mut Client) -> Outcome<Vec<u8>> {
    let interrupt = client.interrupt().clone();
    client.wait(|event| {
        if interrupt.is_set() {
            return Err(Failure::cancelled());
        }
        live_event(event)
    })
}

fn stream(client: &mut Client, out: &mut Output, limit: Option<u64>) -> Outcome {
    /// Evita quedarse vaciando la cola si los fotogramas llegan más rápido que la lectura.
    const MAX_SKIPPED: usize = 256;
    let mut written = 0;
    while !client.interrupted() && limit.is_none_or(|l| written < l) {
        let Some(event) = client.poll(TICK)? else {
            continue;
        };
        let Some(mut frame) = live_event(event)? else {
            continue;
        };
        // Si el lector va lento se descartan fotogramas viejos para no acumular retraso.
        for _ in 0..MAX_SKIPPED {
            let Some(event) = client.poll(Duration::ZERO)? else {
                break;
            };
            if let Some(newer) = live_event(event)? {
                frame = newer;
            }
        }
        out.bytes(&frame)?;
        written += 1;
    }
    Ok(OK)
}

pub fn sequence_output(command: &SequenceCommand) -> &SequenceOutput {
    match command {
        SequenceCommand::Timelapse { output, .. }
        | SequenceCommand::Bracketing { output, .. }
        | SequenceCommand::Apilado { output, .. }
        | SequenceCommand::Bulb { output, .. } => output,
    }
}

fn bracket(root: &ConfigNode, command: &SequenceCommand) -> Outcome<Option<Sequence>> {
    let SequenceCommand::Bracketing {
        ajuste,
        valores,
        disparos,
        salto,
        ..
    } = command
    else {
        return Ok(None);
    };
    let node = values::find(root, ajuste)?;
    let ConfigKind::Choice { value, choices } = &node.kind else {
        return Err(Failure::usage(format!(
            "{} no tiene una lista de valores que recorrer",
            node.name
        )));
    };
    if node.read_only {
        return Err(Failure::general(format!(
            "el ajuste {} no se puede cambiar en el modo actual de la cámara",
            node.name
        )));
    }
    let values = match disparos {
        Some(shots) => values::centered(choices, value, *shots, *salto)?,
        None => valores
            .iter()
            .map(|text| {
                values::choice(choices, text).ok_or_else(|| {
                    Failure::usage(format!(
                        "valor no válido «{text}» para {}; valores posibles: {}",
                        node.name,
                        choices.join(", ")
                    ))
                })
            })
            .collect::<Outcome<_>>()?,
    };
    Ok(Some(Sequence::Bracket {
        key: node.name.clone(),
        values,
    }))
}

fn build_sequence(client: &mut Client, command: &SequenceCommand) -> Outcome<Sequence> {
    match command {
        SequenceCommand::Timelapse {
            intervalo,
            cantidad,
            retardo,
            ..
        } => Ok(Sequence::Timelapse {
            interval: *intervalo,
            count: *cantidad,
            start_delay: *retardo,
        }),
        SequenceCommand::Bracketing { .. } => bracket(&client.config()?, command)?
            .ok_or_else(|| Failure::general("no se pudo preparar el bracketing")),
        SequenceCommand::Apilado {
            disparos,
            paso,
            pasos_entre,
            espera,
            ..
        } => Ok(Sequence::FocusStack {
            shots: *disparos,
            step: (*paso).into(),
            steps_between: *pasos_entre,
            settle: *espera,
        }),
        SequenceCommand::Bulb { exposicion, .. } => Ok(Sequence::Bulb {
            exposure: *exposicion,
        }),
    }
}

pub fn sequence(
    client: &mut Client,
    out: &mut Output,
    command: &SequenceCommand,
    options: Option<DownloadOptions>,
) -> Outcome {
    let sequence = build_sequence(client, command)?;
    let endless = matches!(sequence, Sequence::Timelapse { count: None, .. });
    if let Sequence::Bracket { key, values } = &sequence {
        note(&format!("Se recorrerá {key}: {}", values.join(", ")));
    }
    let mut watch = match &options {
        Some(options) => Some(Watch::start(client, options)?),
        None => None,
    };
    let (cancelled, failures) = run_sequence(client, out, sequence, &mut watch)?;
    let mut code = match (cancelled, client.interrupted()) {
        // Un timelapse sin límite siempre termina con Ctrl+C.
        (true, true) if endless => OK,
        (true, true) => CANCELLED,
        (true, false) => GENERAL,
        (false, _) if failures > 0 => PARTIAL,
        (false, _) => OK,
    };
    if let (Some(mut watch), Some(options)) = (watch, options) {
        if endless && client.interrupted() {
            client.resume();
            watch.queue_was_dropped();
        }
        let summary = watch.finish(client, out, options)?;
        if code == OK {
            code = exit_code(&summary, false);
        }
    }
    if out.json {
        out.record(&serde_json::json!({
            "event": "finished", "cancelled": cancelled, "failures": failures,
        }))?;
    } else {
        note(if cancelled {
            "Secuencia interrumpida."
        } else {
            "Secuencia terminada."
        });
    }
    Ok(code)
}

/// Devuelve si se interrumpió y cuántos fallos comunicó la cámara.
fn run_sequence(
    client: &mut Client,
    out: &mut Output,
    sequence: Sequence,
    watch: &mut Option<Watch>,
) -> Outcome<(bool, usize)> {
    // En bulb el progreso son segundos de exposición, no disparos.
    let (label, unit) = match sequence {
        Sequence::Bulb { .. } => ("Exposición (s)", "seconds"),
        _ => ("Disparos", "shots"),
    };
    let exposure = match sequence {
        Sequence::Bulb { exposure } => Some(exposure),
        _ => None,
    };
    let bar = progress::bar(0, "{msg} {pos}/{len} {wide_bar} {elapsed}");
    bar.set_message(label);
    let mut shots = 0;
    let mut failures = 0;
    client.start(Command::RunSequence(sequence))?;
    // `SequenceFinished` llega siempre, también si la secuencia no pudo empezar.
    let mut taken = 0;
    let cancelled = client.wait_shooting(|event| {
        if let Some(watch) = watch {
            watch.observe(&event, out);
            watch.check()?;
        }
        match event {
            Event::Captured(id) => {
                shots += 1;
                bar.suspend(|| captured(out, Some(&id), shots, None))?;
            }
            Event::SequenceProgress { done, total } => {
                taken = done as usize;
                if let Some(total) = total {
                    bar.set_length(total.into());
                }
                bar.set_position(done.into());
                if out.json {
                    out.record(&serde_json::json!({
                        "event": "progress", "unit": unit, "done": done, "total": total,
                    }))?;
                }
            }
            Event::Failed { action, message } => {
                failures += 1;
                bar.suspend(|| note(&failed(&action, &message).message));
            }
            Event::SequenceFinished { cancelled } => return Ok(Some(cancelled)),
            _ => {}
        }
        Ok(None)
    });
    bar.finish_and_clear();
    let cancelled = cancelled?;
    if let Some(watch) = watch {
        if exposure.is_some() {
            taken = usize::from(!cancelled);
        }
        watch.count_shots(taken, exposure);
    }
    Ok((cancelled, failures))
}
