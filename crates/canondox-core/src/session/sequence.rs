//! Secuencias automáticas. Todas menos bulb avanzan por pasos dentro del bucle principal, de
//! modo que la vista en vivo y los demás comandos siguen atendidos.
use super::{
    Event, FocusStep, Sequence,
    eos::{Action, parse_value, pick, value_of},
    worker::{Step, Worker},
};
use crate::{ConfigNode, ConfigValue, Error, Result};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// Fallos seguidos que hacen abandonar un timelapse; uno suelto no debe arruinar la noche.
const MAX_FAILURES: u32 = 5;
const LIVE_WARMUP: Duration = Duration::from_millis(600);
/// Los motores de enfoque ignoran órdenes demasiado seguidas.
const FOCUS_GAP: Duration = Duration::from_millis(120);
const MAX_WAIT: Duration = Duration::from_secs(30 * 24 * 3600);

pub(super) struct ActiveSequence {
    kind: Kind,
    done: u32,
    total: Option<u32>,
    pub due: Instant,
}

enum Kind {
    Timelapse {
        start: Instant,
        interval: Duration,
        slot: u32,
        failures: u32,
        late: bool,
    },
    Bracket {
        key: String,
        values: VecDeque<ConfigValue>,
        original: ConfigValue,
    },
    FocusStack {
        step: FocusStep,
        steps_between: u32,
        settle: Duration,
        moves_left: u32,
        /// La vista en vivo la encendió la secuencia.
        own_live: bool,
    },
}

impl ActiveSequence {
    /// Mientras dure, nadie más debe disparar, enfocar ni transferir archivos.
    pub fn exclusive(&self) -> bool {
        !matches!(self.kind, Kind::Timelapse { .. })
    }
    pub fn uses(&self, name: &str) -> bool {
        matches!(&self.kind, Kind::Bracket { key, .. } if key == name)
    }
}

impl Worker {
    pub(super) fn start_sequence(&mut self, sequence: Sequence) -> Step {
        self.hold_noticed = false;
        let now = Instant::now();
        let (kind, total, due) = match sequence {
            Sequence::Bulb { exposure } => return self.run_bulb(exposure.min(MAX_WAIT)),
            Sequence::Timelapse {
                interval,
                count,
                start_delay,
            } => {
                let start = now + start_delay.min(MAX_WAIT);
                let kind = Kind::Timelapse {
                    start,
                    interval: interval.clamp(Duration::from_millis(1), MAX_WAIT),
                    slot: 0,
                    failures: 0,
                    late: false,
                };
                (kind, count, start)
            }
            Sequence::Bracket { key, values } => match self.prepare_bracket(&key, &values) {
                Ok((original, values)) => {
                    let total = values.len() as u32;
                    let kind = Kind::Bracket {
                        key,
                        values,
                        original,
                    };
                    (kind, Some(total), now)
                }
                Err(error) => return self.reject("Horquillado", error),
            },
            Sequence::FocusStack {
                shots,
                step,
                steps_between,
                settle,
            } => {
                if let Err(error) = self.node("manualfocusdrive") {
                    return self.reject("Apilado de enfoque", error);
                }
                self.release_autofocus()?;
                let own_live = !self.live.on;
                if own_live {
                    self.set_live(true)?;
                }
                let kind = Kind::FocusStack {
                    step,
                    steps_between,
                    settle: settle.min(MAX_WAIT),
                    moves_left: 0,
                    own_live,
                };
                let warmup = if own_live {
                    LIVE_WARMUP
                } else {
                    Duration::ZERO
                };
                (kind, Some(shots), now + warmup)
            }
        };
        self.out.emit(Event::SequenceProgress { done: 0, total });
        self.sequence = Some(ActiveSequence {
            kind,
            done: 0,
            total,
            due,
        });
        if total == Some(0) {
            return self.end_sequence(false);
        }
        Ok(())
    }

    fn reject(&mut self, action: &str, error: Error) -> Step {
        let result = self.fail(action, error);
        self.out.emit(Event::SequenceFinished { cancelled: true });
        result
    }

    fn prepare_bracket(
        &mut self,
        key: &str,
        values: &[String],
    ) -> Result<(ConfigValue, VecDeque<ConfigValue>)> {
        // Se relee: hay que restaurar lo que la cámara tiene ahora, no una copia vieja.
        self.load_config()?;
        let node = self.node(key)?;
        if node.read_only {
            return Err(Error::Unsupported(format!(
                "cambiar «{}» en el modo actual de la cámara",
                node.label
            )));
        }
        if values.is_empty() {
            return Err(Error::Settings("no hay valores que recorrer".into()));
        }
        let original = value_of(&node)
            .ok_or_else(|| Error::Unsupported(format!("recorrer «{}»", node.label)))?;
        let values = values
            .iter()
            .map(|text| parse_value(&node, text))
            .collect::<Result<_>>()?;
        Ok((original, values))
    }

    pub(super) fn sequence_step(&mut self) -> Step {
        let Some(mut active) = self.sequence.take() else {
            return Ok(());
        };
        let finished = self.advance(&mut active);
        self.sequence = Some(active);
        match finished {
            Ok(None) => Ok(()),
            Ok(Some(cancelled)) => self.end_sequence(cancelled),
            Err(lost) => Err(lost),
        }
    }

    /// Un paso. `Some(cancelled)` indica que la secuencia terminó.
    fn advance(&mut self, active: &mut ActiveSequence) -> Step<Option<bool>> {
        match &mut active.kind {
            Kind::Timelapse {
                start,
                interval,
                slot,
                failures,
                late,
            } => {
                match self.shoot()? {
                    Ok(_) => {
                        *failures = 0;
                        active.done += 1;
                    }
                    Err(error) => {
                        *failures += 1;
                        self.fail("Timelapse", error)?;
                        if *failures >= MAX_FAILURES {
                            return Ok(Some(true));
                        }
                    }
                }
                self.out.emit(Event::SequenceProgress {
                    done: active.done,
                    total: active.total,
                });
                if active.total.is_some_and(|total| active.done >= total) {
                    return Ok(Some(false));
                }
                // Los disparos se atan al inicio y no al anterior, para no acumular deriva. Los
                // turnos que ya pasaron enteros se saltan en vez de recuperarse en ráfaga.
                let passed = start.elapsed().as_nanos() / interval.as_nanos();
                let passed = u32::try_from(passed).unwrap_or(u32::MAX);
                let next = slot.saturating_add(1);
                *slot = next.max(passed);
                if *slot > next && !*late {
                    *late = true;
                    self.out.notice(
                        "La cámara tarda más que el intervalo; se saltarán algunos disparos",
                    );
                }
                let due = interval
                    .checked_mul(*slot)
                    .and_then(|offset| start.checked_add(offset));
                match due {
                    Some(due) => active.due = due,
                    None => return Ok(Some(true)),
                }
                Ok(None)
            }
            Kind::Bracket { key, values, .. } => {
                let Some(value) = values.pop_front() else {
                    return Ok(Some(false));
                };
                let shot = match self.apply(key, &value) {
                    Ok(()) => self.shoot()?.map(|_| ()),
                    Err(error) => Err(error),
                };
                if let Err(error) = shot {
                    self.fail("Horquillado", error)?;
                    return Ok(Some(true));
                }
                active.done += 1;
                self.out.emit(Event::SequenceProgress {
                    done: active.done,
                    total: active.total,
                });
                Ok(values.is_empty().then_some(false))
            }
            Kind::FocusStack {
                step,
                steps_between,
                settle,
                moves_left,
                ..
            } => {
                if !self.live.on {
                    self.out
                        .failed("Apilado de enfoque", "se apagó la vista en vivo");
                    return Ok(Some(true));
                }
                if *moves_left > 0 {
                    if let Err(error) = self.drive_focus(*step) {
                        self.fail("Apilado de enfoque", error)?;
                        return Ok(Some(true));
                    }
                    *moves_left -= 1;
                    let pause = if *moves_left == 0 { *settle } else { FOCUS_GAP };
                    active.due = Instant::now() + pause;
                    return Ok(None);
                }
                if let Err(error) = self.shoot()? {
                    self.fail("Apilado de enfoque", error)?;
                    return Ok(Some(true));
                }
                active.done += 1;
                self.out.emit(Event::SequenceProgress {
                    done: active.done,
                    total: active.total,
                });
                if active.total.is_some_and(|total| active.done >= total) {
                    return Ok(Some(false));
                }
                *moves_left = *steps_between;
                active.due = Instant::now();
                Ok(None)
            }
        }
    }

    /// Termina la secuencia activa, si la hay, devolviendo la cámara a su estado anterior.
    pub(super) fn end_sequence(&mut self, cancelled: bool) -> Step {
        let Some(active) = self.sequence.take() else {
            return Ok(());
        };
        let restored = match active.kind {
            Kind::Timelapse { .. } => Ok(()),
            Kind::Bracket { key, original, .. } => self.restore(&key, &original),
            Kind::FocusStack { own_live, .. } => {
                if own_live && self.live.on {
                    self.set_live(false)
                } else {
                    Ok(())
                }
            }
        };
        self.out.emit(Event::SequenceFinished { cancelled });
        restored
    }

    /// Al perder la cámara no hay nada que restaurar, solo avisar.
    pub(super) fn abandon_sequences(&mut self) {
        let active = usize::from(self.sequence.take().is_some());
        let queued = self.sequences.drain(..).count();
        for _ in 0..active + queued {
            self.out.emit(Event::SequenceFinished { cancelled: true });
        }
    }

    /// Repone un ajuste; recién hecha la foto la cámara puede estar ocupada unos instantes.
    fn restore(&mut self, key: &str, value: &ConfigValue) -> Step {
        let mut attempt = 0;
        loop {
            match self.apply(key, value) {
                Ok(()) => {
                    self.out.emit(Event::ConfigChanged { name: key.into() });
                    return Ok(());
                }
                Err(Error::Disconnected) => return self.lost(),
                Err(error) if attempt >= 9 => {
                    return self.fail(format!("Restaurar «{key}»"), error);
                }
                Err(_) => {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }

    fn run_bulb(&mut self, exposure: Duration) -> Step {
        self.ensure_capture_target()?;
        self.release_autofocus()?;
        let actions = match self.bulb_actions() {
            Ok(actions) => actions,
            Err(error) => return self.reject("Exposición bulb", error),
        };
        let speed = match self.select_bulb_speed() {
            Ok(original) => original,
            Err(error) => return self.reject("Exposición bulb", error),
        };
        let total = u32::try_from(exposure.as_secs_f64().ceil() as u64).unwrap_or(u32::MAX);
        self.out.emit(Event::SequenceProgress {
            done: 0,
            total: Some(total),
        });

        let mut failure = None;
        let mut completed = None;
        let mut lost = Ok(());
        for (press, releases) in &actions {
            let pressed = self.backend.set_config(press.0, &press.1);
            if pressed.is_ok() {
                completed = Some(self.expose(exposure, total));
            }
            // También si la orden de abrir dio error: pudo haberse ejecutado a medias.
            let spare = actions.iter().flat_map(|(_, others)| others);
            lost = self.release_shutter(releases, &spare.collect::<Vec<_>>(), pressed.is_ok());
            match pressed {
                Ok(()) => break,
                Err(Error::Disconnected) => lost = self.lost(),
                Err(error) => failure = Some(error),
            }
            if lost.is_err() {
                break;
            }
        }
        if lost.is_ok()
            && let Some(original) = speed
        {
            lost = self.restore("shutterspeed", &original);
        }
        if lost.is_ok()
            && completed.is_none()
            && let Some(error) = failure
        {
            self.out.failed("Exposición bulb", error);
        }
        self.out.emit(Event::SequenceFinished {
            cancelled: completed != Some(true),
        });
        lost
    }

    /// Espera con el obturador abierto. Devuelve `false` si se interrumpió.
    fn expose(&mut self, exposure: Duration, total: u32) -> bool {
        let started = Instant::now();
        let mut shown = 0;
        loop {
            self.inbox.drain(&self.out);
            if self.inbox.interrupted() || self.inbox.cancel_sequence {
                return false;
            }
            let elapsed = started.elapsed();
            if elapsed >= exposure {
                break;
            }
            let seconds = elapsed.as_secs() as u32;
            if seconds > shown {
                shown = seconds;
                self.out.emit(Event::SequenceProgress {
                    done: seconds,
                    total: Some(total),
                });
            }
            let next_second = Duration::from_secs(u64::from(seconds) + 1);
            self.inbox
                .wait(next_second.min(exposure) - elapsed, &self.out);
        }
        self.out.emit(Event::SequenceProgress {
            done: total,
            total: Some(total),
        });
        true
    }

    /// Insiste hasta cerrar el obturador: dejarlo abierto agota la batería y calienta el sensor.
    /// Tras varios intentos prueba también `spare`, las demás formas de cerrarlo. Con
    /// `opened` = false solo es una precaución: un intento y sin quejarse.
    fn release_shutter(&mut self, own: &[Action], spare: &[&Action], opened: bool) -> Step {
        const ATTEMPTS: u32 = 10;
        let attempts = if opened { ATTEMPTS } else { 1 };
        let mut last = None;
        for attempt in 0..attempts {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(200));
            }
            let actions: Vec<&Action> = if attempt < ATTEMPTS / 2 {
                own.iter().collect()
            } else {
                spare.to_vec()
            };
            let mut released = false;
            for (key, value) in actions {
                match self.backend.set_config(key, value) {
                    Ok(()) => released = true,
                    Err(Error::Disconnected) => return self.lost(),
                    Err(error) => last = Some(error),
                }
            }
            if released {
                return Ok(());
            }
        }
        if opened && let Some(error) = last {
            self.out.failed(
                "Cerrar el obturador",
                format!("{error}. Apaga la cámara si sigue exponiendo"),
            );
        }
        Ok(())
    }

    /// Pone la velocidad en bulb si la cámara lo ofrece; devuelve el valor que hay que reponer.
    fn select_bulb_speed(&mut self) -> Result<Option<ConfigValue>> {
        self.load_config()?;
        let node: ConfigNode = match self.node("shutterspeed") {
            Ok(node) => node,
            Err(Error::Unsupported(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        // Con el dial en «B» no aparece como opción, y tampoco hace falta.
        let Some(bulb) = pick(&node, &["bulb"], (0, 0)).map(ConfigValue::Choice) else {
            return Ok(None);
        };
        let original = value_of(&node);
        if node.read_only || original.as_ref() == Some(&bulb) {
            return Ok(None);
        }
        self.apply("shutterspeed", &bulb)?;
        Ok(original)
    }
}
