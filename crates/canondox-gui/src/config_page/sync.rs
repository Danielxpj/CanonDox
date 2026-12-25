//! Coordinación entre lo que pide el usuario y lo que informa la cámara.
use super::labels;
use canondox_core::{
    ConfigKind, ConfigNode, ConfigValue,
    session::{Command, Session},
};
use gtk::glib;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

/// La sesión ya relee por su cuenta tras cada cambio; esto solo cubre que no llegue nada.
const FIRST_DELAY: Duration = Duration::from_millis(1500);
const MIN_GAP: Duration = Duration::from_millis(1500);
const MAX_GAP: Duration = Duration::from_secs(12);
/// Tiempo que se le da a la cámara para reflejar una escritura antes de creerle otra cosa.
const SETTLE: Duration = Duration::from_millis(3500);
const PER_WRITE: Duration = Duration::from_millis(400);
const GIVE_UP: Duration = Duration::from_secs(6);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// La cámara avisó de un cambio.
    Camera,
    /// Escribimos algo y queremos confirmarlo.
    Write,
}

/// Ritmo de recargas. Con luz cambiante la cámara avisa sin parar y releer el árbol completo
/// interrumpe la vista en vivo, así que las recargas que nadie pidió se van espaciando.
#[derive(Debug)]
struct Pace {
    last: Option<Instant>,
    gap: Duration,
}

impl Pace {
    fn delay(&mut self, cause: Cause, now: Instant) -> Duration {
        let since = self.last.map(|l| now.duration_since(l));
        if cause == Cause::Write || since.is_none_or(|s| s > self.gap + MIN_GAP * 2) {
            self.gap = MIN_GAP;
        }
        let wait = since.map_or(Duration::ZERO, |s| self.gap.saturating_sub(s));
        if cause == Cause::Camera {
            self.gap = (self.gap * 2).min(MAX_GAP);
        }
        wait.max(FIRST_DELAY)
    }
}

struct Reload {
    pace: Pace,
    timer: Option<(glib::SourceId, Instant)>,
    paused: bool,
}

thread_local! {
    static RELOAD: RefCell<Reload> = const {
        RefCell::new(Reload {
            pace: Pace { last: None, gap: MIN_GAP },
            timer: None,
            paused: false,
        })
    };
}

/// Pide releer la configuración. Une en una sola lectura los pedidos de todas las páginas.
pub fn request_reload(session: &Session, cause: Cause) {
    RELOAD.with_borrow_mut(|r| {
        let now = Instant::now();
        // Una escritura puede adelantar una recarga que estaba muy espaciada.
        if let Some((_, due)) = &r.timer
            && (cause == Cause::Camera || *due <= now + MIN_GAP)
        {
            return;
        }
        if let Some((timer, _)) = r.timer.take() {
            timer.remove();
        }
        let wait = r.pace.delay(cause, now);
        // Referencia débil: el temporizador no debe mantener viva la sesión.
        let commands = session.commands.downgrade();
        let id = glib::timeout_add_local_once(wait, move || fire(commands));
        r.timer = Some((id, now + wait));
    });
}

fn fire(commands: async_channel::WeakSender<Command>) {
    let paused = RELOAD.with_borrow_mut(|r| {
        r.timer = None;
        if !r.paused {
            r.pace.last = Some(Instant::now());
        }
        r.paused
    });
    if !paused && let Some(commands) = commands.upgrade() {
        let _ = commands.try_send(Command::LoadConfig);
    }
}

/// Acaba de llegar una lectura completa: la que estuviera programada ya sobra.
pub fn config_arrived() {
    RELOAD.with_borrow_mut(|r| {
        if let Some((timer, _)) = r.timer.take() {
            timer.remove();
        }
        r.pace.last = Some(Instant::now());
    });
}

pub fn cancel_reload() {
    RELOAD.with_borrow_mut(|r| {
        if let Some((timer, _)) = r.timer.take() {
            timer.remove();
        }
        r.paused = false;
    });
}

/// Durante una secuencia no se relee nada: alteraría el ritmo de los disparos.
pub fn pause_reload(paused: bool) {
    RELOAD.with_borrow_mut(|r| r.paused = paused);
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// No había nada pendiente: manda la cámara.
    Idle,
    /// Aún puede ser una lectura anterior a la escritura.
    Waiting,
    Confirmed,
    /// La cámara se quedó con otro valor.
    Adjusted,
}

/// Por clave: valor pedido y momento a partir del cual manda lo que diga la cámara.
#[derive(Default)]
struct PendingWrites(HashMap<String, (ConfigValue, Instant)>);

impl PendingWrites {
    /// `ahead`: escrituras que la cámara debe procesar antes que esta.
    fn begin(&mut self, name: &str, value: ConfigValue, ahead: u32) {
        let deadline = Instant::now() + SETTLE + PER_WRITE * ahead;
        self.0.insert(name.into(), (value, deadline));
    }

    /// La cámara lleva demasiado sin confirmar ni desmentir.
    fn is_stuck(&self) -> bool {
        let now = Instant::now();
        !self.0.is_empty() && self.0.values().all(|(_, d)| *d + GIVE_UP < now)
    }

    fn names(&self) -> Vec<String> {
        self.0.keys().cloned().collect()
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn settle(&mut self, name: &str, reported: Option<&ConfigValue>) -> Verdict {
        let Some((wanted, deadline)) = self.0.get(name) else {
            return Verdict::Idle;
        };
        let verdict = if reported.is_some_and(|r| same_value(r, wanted)) {
            Verdict::Confirmed
        } else if Instant::now() < *deadline {
            return Verdict::Waiting;
        } else {
            Verdict::Adjusted
        };
        self.0.remove(name);
        verdict
    }
}

/// Escrituras en curso de una página, con la sesión por la que viajan.
#[derive(Default)]
pub struct Writes {
    session: RefCell<Option<Session>>,
    pending: RefCell<PendingWrites>,
    watching: Cell<bool>,
}

impl Writes {
    pub fn session(&self) -> Option<Session> {
        self.session.borrow().clone()
    }

    pub fn is_connected(&self) -> bool {
        self.session.borrow().is_some()
    }

    pub fn set_session(&self, session: Option<Session>) {
        self.clear();
        self.session.replace(session);
    }

    pub fn clear(&self) {
        self.pending.borrow_mut().0.clear();
    }

    pub fn is_idle(&self) -> bool {
        self.pending.borrow().is_empty()
    }

    pub fn is_pending(&self, name: &str) -> bool {
        self.pending.borrow().0.contains_key(name)
    }

    pub fn forget(&self, name: &str) {
        self.pending.borrow_mut().0.remove(name);
    }

    /// Envía el cambio y pide releer para confirmarlo.
    pub fn send(&self, name: &str, value: ConfigValue, track: bool, ahead: u32) {
        let Some(session) = self.session() else {
            return;
        };
        session.send(Command::SetConfig {
            name: name.into(),
            value: value.clone(),
        });
        if track {
            self.pending.borrow_mut().begin(name, value, ahead);
        }
        request_reload(&session, Cause::Write);
    }

    /// Contrasta todo lo pendiente con el árbol recién leído.
    pub fn settle(&self, tree: &ConfigNode) -> HashMap<String, Verdict> {
        let mut pending = self.pending.borrow_mut();
        pending
            .names()
            .into_iter()
            .map(|name| {
                let reported = tree.find(&name).and_then(labels::current);
                // Hay interruptores cuyo estado la cámara nunca informa: si no falló, quedó hecho.
                let silent = matches!(
                    tree.find(&name).map(|n| &n.kind),
                    Some(ConfigKind::Toggle { value: None })
                );
                let verdict = if silent {
                    pending.0.remove(&name);
                    Verdict::Confirmed
                } else {
                    pending.settle(&name, reported.as_ref())
                };
                (name, verdict)
            })
            .collect()
    }

    /// Escrituras a las que se refiere un `Event::Failed`, que no trae la clave del ajuste: se
    /// toman las nombradas en el texto, por clave o por la etiqueta que les da la cámara, y si es
    /// un fallo de configuración en general, todas.
    pub fn failed(&self, action: &str, message: &str, tree: Option<&ConfigNode>) -> Vec<String> {
        let names = self.pending.borrow().names();
        let text = format!("{action} {message}");
        let named: Vec<String> = names
            .iter()
            .filter(|n| {
                let label = tree.and_then(|t| t.find(n)).map(|n| &n.label);
                mentions(&text, n) || label.is_some_and(|l| action.contains(&format!("«{l}»")))
            })
            .cloned()
            .collect();
        let action = labels::fold(action);
        if named.is_empty() && (action.contains("ajust") || action.contains("config")) {
            names
        } else {
            named
        }
    }
}

/// Insiste en releer mientras quede algo por confirmar, y se rinde si la cámara calla.
pub fn watch<T: 'static>(owner: &Rc<T>, writes: fn(&T) -> &Writes, give_up: fn(&Rc<T>, &[String])) {
    if writes(owner).watching.replace(true) {
        return;
    }
    let weak = Rc::downgrade(owner);
    glib::timeout_add_local(MIN_GAP, move || {
        let Some(owner) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let w = writes(&owner);
        let stuck = w.pending.borrow().is_stuck();
        if stuck {
            let names = w.pending.borrow().names();
            give_up(&owner, &names);
        }
        match w.session() {
            Some(session) if !w.is_idle() => {
                request_reload(&session, Cause::Write);
                glib::ControlFlow::Continue
            }
            _ => {
                w.watching.set(false);
                glib::ControlFlow::Break
            }
        }
    });
}

/// El nombre aparece como palabra completa, para no confundir `iso` con «aviso».
fn mentions(text: &str, name: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
        .any(|word| word == name)
}

pub fn same_value(a: &ConfigValue, b: &ConfigValue) -> bool {
    match (a, b) {
        (ConfigValue::Range(a), ConfigValue::Range(b)) => {
            (a - b).abs() <= f32::EPSILON.max(a.abs().max(b.abs()) * 1e-4)
        }
        (ConfigValue::Text(a), ConfigValue::Text(b)) => a.trim_end() == b.trim_end(),
        // El reloj sigue avanzando entre que se escribe y se relee.
        (ConfigValue::Date(a), ConfigValue::Date(b)) => (a - b).abs() < 30,
        (a, b) => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pace() -> Pace {
        Pace {
            last: None,
            gap: MIN_GAP,
        }
    }

    #[test]
    fn camera_reloads_back_off_and_writes_reset() {
        let mut p = pace();
        let start = Instant::now();
        let mut now = start;
        let mut waits = Vec::new();
        for _ in 0..6 {
            let wait = p.delay(Cause::Camera, now);
            waits.push(wait);
            now += wait;
            p.last = Some(now);
        }
        assert_eq!(waits[0], FIRST_DELAY);
        assert!(waits.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(waits[5], MAX_GAP);
        assert_eq!(p.delay(Cause::Write, now), MIN_GAP);
    }

    #[test]
    fn quiet_period_restores_fast_reload() {
        let mut p = pace();
        let now = Instant::now();
        p.gap = MAX_GAP;
        p.last = Some(now);
        assert_eq!(
            p.delay(Cause::Camera, now + Duration::from_secs(60)),
            FIRST_DELAY
        );
        assert_eq!(p.gap, MIN_GAP * 2);
    }

    #[test]
    fn stale_reads_do_not_undo_a_write() {
        let mut w = PendingWrites::default();
        let iso = |v: &str| ConfigValue::Choice(v.into());
        assert_eq!(w.settle("iso", Some(&iso("100"))), Verdict::Idle);
        w.begin("iso", iso("400"), 0);
        assert_eq!(w.settle("iso", Some(&iso("100"))), Verdict::Waiting);
        assert_eq!(w.settle("iso", Some(&iso("400"))), Verdict::Confirmed);
        assert!(w.is_empty());
        w.0.insert("iso".into(), (iso("800"), Instant::now()));
        assert_eq!(w.settle("iso", Some(&iso("100"))), Verdict::Adjusted);
    }

    #[test]
    fn compares_with_tolerance() {
        assert!(same_value(
            &ConfigValue::Range(0.1 + 0.2),
            &ConfigValue::Range(0.3)
        ));
        assert!(!same_value(
            &ConfigValue::Range(1.0),
            &ConfigValue::Range(1.1)
        ));
        assert!(same_value(
            &ConfigValue::Date(1000),
            &ConfigValue::Date(1002)
        ));
    }

    #[test]
    fn failure_matches_whole_words() {
        assert!(mentions("ajustar iso: no permitido", "iso"));
        assert!(!mentions("aviso de la cámara", "iso"));
        assert!(mentions("cambiar «f-number»", "f-number"));
    }

    #[test]
    fn failures_only_touch_what_they_refer_to() {
        let w = Writes::default();
        for name in ["iso", "aperture"] {
            let value = ConfigValue::Choice("1".into());
            w.pending.borrow_mut().begin(name, value, 0);
        }
        assert_eq!(w.failed("Cambiar iso", "rechazado", None), ["iso"]);
        assert_eq!(w.failed("Leer ajustes", "ocupada", None).len(), 2);
        assert!(w.failed("Miniatura", "no existe", None).is_empty());
        let tree = ConfigNode {
            name: "iso".into(),
            label: "ISO Speed".into(),
            read_only: false,
            kind: ConfigKind::Button,
        };
        let failed = w.failed("Cambiar «ISO Speed»", "ocupada", Some(&tree));
        assert_eq!(failed, ["iso"]);
    }
}
