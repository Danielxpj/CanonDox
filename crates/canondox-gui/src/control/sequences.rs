//! Secuencias: intervalos, horquillado, apilado de foco y Bulb.
use super::exposure_math::{self as math, Dial};
use adw::prelude::*;
use canondox_core::{
    ConfigKind, ConfigNode,
    session::{Command, FocusStep, Sequence, Session},
};
use gtk::glib;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

const VIDEO_FPS: [u32; 5] = [24, 25, 30, 50, 60];
const EV_STEPS: [(f64, &str); 6] = [
    (1.0 / 3.0, "1/3 EV"),
    (2.0 / 3.0, "2/3 EV"),
    (1.0, "1 EV"),
    (4.0 / 3.0, "1 1/3 EV"),
    (2.0, "2 EV"),
    (3.0, "3 EV"),
];
const FOCUS_STEPS: [(FocusStep, &str); 6] = [
    (FocusStep::Far1, "Hacia el fondo, fino"),
    (FocusStep::Far2, "Hacia el fondo, medio"),
    (FocusStep::Far3, "Hacia el fondo, grueso"),
    (FocusStep::Near1, "Hacia la cámara, fino"),
    (FocusStep::Near2, "Hacia la cámara, medio"),
    (FocusStep::Near3, "Hacia la cámara, grueso"),
];
/// Si la cámara no confirma la cancelación en este plazo, se devuelve el panel al usuario.
const CANCEL_GRACE: Duration = Duration::from_secs(8);

struct Run {
    sequence: Sequence,
    started: Instant,
    done: u32,
    total: Option<u32>,
    last_shot: Option<Instant>,
    cancelled: Option<Instant>,
}

struct Interval {
    interval: adw::SpinRow,
    endless: adw::SwitchRow,
    count: adw::SpinRow,
    delay: adw::SpinRow,
    fps: adw::ComboRow,
    duration: adw::ActionRow,
    video: adw::ActionRow,
    warning: gtk::Label,
}

struct Bracket {
    dial: adw::ComboRow,
    shots: adw::SpinRow,
    step: adw::ComboRow,
    expander: adw::ExpanderRow,
    chips: adw::WrapBox,
    note: gtk::Label,
    /// Botón y valor original de cada opción.
    options: RefCell<Vec<(gtk::ToggleButton, String)>>,
    current: RefCell<String>,
    key: RefCell<Option<String>>,
    /// El usuario eligió valores a mano; no se regeneran al cambiar la exposición.
    manual: Cell<bool>,
}

struct Stack {
    shots: adw::SpinRow,
    step: adw::ComboRow,
    between: adw::SpinRow,
    settle: adw::SpinRow,
}

struct Bulb {
    minutes: adw::SpinRow,
    seconds: adw::SpinRow,
    mode: adw::ActionRow,
    choose: gtk::Button,
}

/// Si la cámara puede hacer una exposición larga, según sus ajustes.
#[derive(Debug, PartialEq)]
enum BulbState {
    /// Ya está en Bulb, o no hay forma de saberlo.
    Ready,
    /// Está en otra velocidad, pero se puede elegir Bulb: (clave, valor).
    Selectable(String, String),
    /// Hay que mover el dial.
    Unavailable,
}

fn bulb_state(tree: Option<&ConfigNode>) -> BulbState {
    let Some(tree) = tree else {
        return BulbState::Ready;
    };
    let choice = |node: Option<&ConfigNode>| match &node?.kind {
        ConfigKind::Choice { value, choices } => Some((value.clone(), choices.clone())),
        ConfigKind::Text { value } => Some((value.clone(), Vec::new())),
        _ => None,
    };
    let shutter = find_dial(tree, Dial::Shutter);
    let speed = choice(shutter);
    let mode = choice(tree.find("autoexposuremode"));
    if speed.is_none() && mode.is_none()
        || [&speed, &mode]
            .into_iter()
            .flatten()
            .any(|(v, _)| math::is_bulb(v))
    {
        return BulbState::Ready;
    }
    let option = shutter
        .filter(|n| !n.read_only)
        .zip(speed)
        .and_then(|(node, (_, choices))| {
            let bulb = choices.into_iter().find(|c| math::is_bulb(c))?;
            Some(BulbState::Selectable(node.name.clone(), bulb))
        });
    option.unwrap_or(BulbState::Unavailable)
}

struct Progress {
    title: gtk::Label,
    big: gtk::Label,
    bar: gtk::ProgressBar,
    detail: gtk::Label,
    next: gtk::Label,
    cancel: gtk::Button,
}

pub struct SequencePanel {
    pub root: gtk::Stack,
    forms: gtk::Stack,
    kinds: adw::ToggleGroup,
    start: gtk::Button,
    interval: Interval,
    bracket: Bracket,
    stack: Stack,
    bulb: Bulb,
    progress: Progress,
    session: RefCell<Option<Session>>,
    tree: RefCell<Option<ConfigNode>>,
    run: RefCell<Option<Run>>,
    on_running: RefCell<Option<RunningCallback>>,
    on_write: RefCell<Option<WriteCallback>>,
}

type RunningCallback = Box<dyn Fn(bool)>;
type WriteCallback = Box<dyn Fn(&str, &str)>;

impl SequencePanel {
    pub fn new() -> Rc<Self> {
        let interval = Interval::new();
        let bracket = Bracket::new();
        let stack = Stack::new();
        let bulb = Bulb::new();
        let forms = gtk::Stack::builder()
            .vhomogeneous(false)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(120)
            .build();
        forms.add_named(&interval.form(), Some("interval"));
        forms.add_named(&bracket.form(), Some("bracket"));
        forms.add_named(&stack.form(), Some("stack"));
        forms.add_named(&bulb.form(), Some("bulb"));

        let kinds = adw::ToggleGroup::builder()
            .homogeneous(true)
            .can_shrink(false)
            .build();
        for (name, label, tip) in [
            ("interval", "Intervalos", "Fotos a intervalos regulares"),
            ("bracket", "EV ±", "Horquillado de exposición"),
            ("stack", "Foco", "Apilado de enfoque"),
            ("bulb", "Bulb", "Larga exposición"),
        ] {
            kinds.add(
                adw::Toggle::builder()
                    .name(name)
                    .label(label)
                    .tooltip(tip)
                    .build(),
            );
        }
        let start = gtk::Button::builder()
            .label("Iniciar secuencia")
            .css_classes(["suggested-action", "pill"])
            .halign(gtk::Align::Center)
            .sensitive(false)
            .build();
        let setup = gtk::Box::new(gtk::Orientation::Vertical, 18);
        setup.append(&kinds);
        setup.append(&forms);
        setup.append(&start);

        let progress = Progress::new();
        let root = gtk::Stack::builder()
            .vhomogeneous(false)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        root.add_named(&setup, Some("setup"));
        root.add_named(&progress.form(), Some("progress"));

        let panel = Rc::new(Self {
            root,
            forms,
            kinds,
            start,
            interval,
            bracket,
            stack,
            bulb,
            progress,
            session: RefCell::default(),
            tree: RefCell::default(),
            run: RefCell::default(),
            on_running: RefCell::default(),
            on_write: RefCell::default(),
        });
        panel.connect();
        panel.refresh_interval();
        panel.refresh_start();
        panel
    }

    pub fn connect_running(&self, f: impl Fn(bool) + 'static) {
        self.on_running.replace(Some(Box::new(f)));
    }

    /// Para los atajos del panel que cambian un ajuste de la cámara (clave, valor).
    pub fn connect_write(&self, f: impl Fn(&str, &str) + 'static) {
        self.on_write.replace(Some(Box::new(f)));
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.kinds.connect_active_name_notify(move |kinds| {
            let (Some(panel), Some(name)) = (weak.upgrade(), kinds.active_name()) else {
                return;
            };
            panel.forms.set_visible_child_name(&name);
            panel.refresh_start();
        });
        let refresh = {
            let weak = Rc::downgrade(self);
            move || {
                if let Some(panel) = weak.upgrade() {
                    panel.refresh_interval();
                }
            }
        };
        for row in [
            &self.interval.interval,
            &self.interval.count,
            &self.interval.delay,
        ] {
            let refresh = refresh.clone();
            row.connect_value_notify(move |_| refresh());
        }
        let f = refresh.clone();
        self.interval.endless.connect_active_notify(move |_| f());
        self.interval
            .fps
            .connect_selected_notify(move |_| refresh());

        let weak = Rc::downgrade(self);
        self.bracket.dial.connect_selected_notify(move |_| {
            if let Some(panel) = weak.upgrade() {
                panel.bracket.manual.set(false);
                panel.refresh_bracket();
            }
        });
        let generate = {
            let weak = Rc::downgrade(self);
            move || {
                if let Some(panel) = weak.upgrade() {
                    panel.bracket.manual.set(false);
                    panel.generate_bracket();
                }
            }
        };
        let f = generate.clone();
        self.bracket.shots.connect_value_notify(move |_| f());
        self.bracket
            .step
            .connect_selected_notify(move |_| generate());

        for row in [&self.bulb.minutes, &self.bulb.seconds] {
            let weak = Rc::downgrade(self);
            row.connect_value_notify(move |_| {
                if let Some(panel) = weak.upgrade() {
                    panel.refresh_start();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.bulb.choose.connect_clicked(move |_| {
            if let Some(panel) = weak.upgrade()
                && let BulbState::Selectable(key, value) = bulb_state(panel.tree.borrow().as_ref())
                && let Some(write) = panel.on_write.borrow().as_ref()
            {
                write(&key, &value);
            }
        });

        let weak = Rc::downgrade(self);
        self.start.connect_clicked(move |_| {
            if let Some(panel) = weak.upgrade()
                && let Some(sequence) = panel.sequence()
            {
                panel.launch(sequence);
            }
        });
        let weak = Rc::downgrade(self);
        self.progress.cancel.connect_clicked(move |button| {
            let Some(panel) = weak.upgrade() else { return };
            if let Some(session) = panel.session.borrow().as_ref() {
                session.send(Command::CancelSequence);
            }
            button.set_sensitive(false);
            button.set_label("Cancelando…");
            if let Some(run) = panel.run.borrow_mut().as_mut() {
                run.cancelled = Some(Instant::now());
            }
        });
    }

    pub fn set_session(&self, session: Option<Session>) {
        self.session.replace(session);
        self.tree.take();
        self.stop();
        self.bracket.clear();
        self.bulb.mode.set_visible(false);
        self.refresh_start();
    }

    pub fn is_running(&self) -> bool {
        self.run.borrow().is_some()
    }

    pub fn on_config(self: &Rc<Self>, tree: &ConfigNode) {
        self.tree.replace(Some(tree.clone()));
        self.refresh_bracket();
        self.refresh_interval();
        let bulb = bulb_state(Some(tree));
        self.bulb.mode.set_visible(bulb != BulbState::Ready);
        self.bulb
            .mode
            .set_subtitle(if bulb == BulbState::Unavailable {
                "Pon el dial en B, o en M para elegirlo desde aquí"
            } else {
                "Se cambiará al iniciar"
            });
        self.bulb.choose.set_visible(bulb != BulbState::Unavailable);
        self.refresh_start();
    }

    pub fn on_progress(&self, done: u32, total: Option<u32>) {
        if let Some(run) = self.run.borrow_mut().as_mut() {
            if done > run.done {
                run.last_shot = Some(Instant::now());
            }
            run.done = done;
            run.total = total.or(run.total);
        }
        self.render_progress();
    }

    pub fn on_finished(&self) {
        self.stop();
    }

    fn stop(&self) {
        if self.run.take().is_none() {
            return;
        }
        self.root.set_visible_child_name("setup");
        if let Some(f) = self.on_running.borrow().as_ref() {
            f(false);
        }
    }

    fn launch(self: &Rc<Self>, sequence: Sequence) {
        let Some(session) = self.session.borrow().clone() else {
            return;
        };
        let total = match &sequence {
            Sequence::Timelapse { count, .. } => *count,
            Sequence::Bracket { values, .. } => Some(values.len() as u32),
            Sequence::FocusStack { shots, .. } => Some(*shots),
            Sequence::Bulb { .. } => Some(1),
        };
        self.run.replace(Some(Run {
            sequence: sequence.clone(),
            started: Instant::now(),
            done: 0,
            total,
            last_shot: None,
            cancelled: None,
        }));
        if let Some(f) = self.on_running.borrow().as_ref() {
            f(true);
        }
        session.send(Command::RunSequence(sequence));
        self.progress.cancel.set_sensitive(true);
        self.progress.cancel.set_label("Cancelar");
        self.root.set_visible_child_name("progress");
        self.render_progress();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(200), move || {
            let Some(panel) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let abandoned = panel
                .run
                .borrow()
                .as_ref()
                .is_some_and(|r| r.cancelled.is_some_and(|c| c.elapsed() > CANCEL_GRACE));
            if abandoned {
                panel.stop();
            }
            if !panel.is_running() {
                return glib::ControlFlow::Break;
            }
            panel.render_progress();
            glib::ControlFlow::Continue
        });
    }

    fn render_progress(&self) {
        let run = self.run.borrow();
        let Some(run) = run.as_ref() else { return };
        let p = &self.progress;
        let elapsed = run.started.elapsed();
        let mut next = String::new();
        let (title, expected) = match &run.sequence {
            Sequence::Timelapse {
                interval,
                start_delay,
                ..
            } => {
                let due = run.last_shot.unwrap_or(run.started)
                    + run.last_shot.map_or(*start_delay, |_| *interval);
                let left = due.saturating_duration_since(Instant::now());
                if run.total.is_none_or(|t| run.done < t) && left > Duration::from_millis(500) {
                    next = format!("Próxima foto en {}", math::clock(round_up(left)));
                }
                (
                    "Intervalos",
                    run.total
                        .map(|n| math::timelapse_length(*interval, n, *start_delay)),
                )
            }
            Sequence::Bracket { values, .. } => {
                if let Some(value) = values.get(run.done as usize) {
                    next = format!("Ahora: {value}");
                }
                ("Horquillado", None)
            }
            Sequence::FocusStack { .. } => ("Apilado de foco", None),
            Sequence::Bulb { exposure } => ("Larga exposición", Some(*exposure)),
        };
        p.title.set_label(title);
        let bulb = matches!(run.sequence, Sequence::Bulb { .. });
        let by_count = run.total.map(|t| f64::from(run.done) / f64::from(t.max(1)));
        let by_time = expected.map(|e| elapsed.as_secs_f64() / e.as_secs_f64().max(0.001));
        // Las fotos mandan; en Bulb hay una sola, así que solo el tiempo dice algo.
        match if bulb { by_time } else { by_count } {
            Some(fraction) => p.bar.set_fraction(fraction.clamp(0.0, 1.0)),
            None => p.bar.pulse(),
        }
        let left = expected.map(|e| e.saturating_sub(elapsed));
        p.big.set_label(&match (bulb, run.total, left) {
            (true, _, Some(left)) if left.is_zero() => "Guardando…".into(),
            (true, _, Some(left)) => math::clock(round_up(left)),
            (_, Some(total), _) => format!("{} de {total}", run.done),
            _ => match run.done {
                1 => "1 foto".into(),
                n => format!("{n} fotos"),
            },
        });
        let mut detail = format!("Transcurrido {}", math::clock(elapsed));
        if let (false, Some(left)) = (bulb, left) {
            detail.push_str(&format!(" · Restante {}", math::clock(round_up(left))));
        }
        p.detail.set_label(&detail);
        p.next.set_label(&next);
        p.next.set_visible(!next.is_empty());
    }

    // --- Formularios ---

    fn sequence(&self) -> Option<Sequence> {
        match self.kinds.active_name()?.as_str() {
            "interval" => Some(self.interval.sequence()),
            "bracket" => {
                let values = self.bracket.selected();
                let key = self.bracket.key.borrow().clone()?;
                (values.len() > 1).then_some(Sequence::Bracket { key, values })
            }
            "stack" => Some(Sequence::FocusStack {
                shots: self.stack.shots.value() as u32,
                step: FOCUS_STEPS.get(self.stack.step.selected() as usize)?.0,
                steps_between: self.stack.between.value() as u32,
                settle: Duration::from_secs_f64(self.stack.settle.value()),
            }),
            _ => {
                let exposure = self.bulb.exposure();
                let possible = bulb_state(self.tree.borrow().as_ref()) != BulbState::Unavailable;
                (possible && !exposure.is_zero()).then_some(Sequence::Bulb { exposure })
            }
        }
    }

    fn refresh_start(&self) {
        self.start
            .set_sensitive(self.session.borrow().is_some() && self.sequence().is_some());
    }

    fn refresh_interval(&self) {
        let form = &self.interval;
        let Sequence::Timelapse {
            interval,
            count,
            start_delay,
        } = form.sequence()
        else {
            return;
        };
        form.count.set_visible(count.is_some());
        form.duration.set_visible(count.is_some());
        form.video.set_visible(count.is_some());
        form.fps.set_visible(count.is_some());
        if let Some(count) = count {
            let length = math::timelapse_length(interval, count, start_delay);
            let end = chrono::Local::now() + length;
            form.duration.set_subtitle(&format!(
                "{} · termina a las {}",
                math::clock(length),
                end.format("%H:%M")
            ));
            let fps = VIDEO_FPS
                .get(form.fps.selected() as usize)
                .copied()
                .unwrap_or(25);
            let seconds = f64::from(count) / f64::from(fps);
            form.video.set_subtitle(&if seconds < 60.0 {
                format!("{seconds:.1} s a {fps} fps").replace('.', ",")
            } else {
                format!(
                    "{} a {fps} fps",
                    math::clock(Duration::from_secs_f64(seconds))
                )
            });
        }
        let exposure = self.tree.borrow().as_ref().and_then(|tree| {
            match &find_dial(tree, Dial::Shutter)?.kind {
                ConfigKind::Choice { value, .. } => math::seconds(value),
                _ => None,
            }
        });
        let too_fast = exposure.is_some_and(|e| e >= interval.as_secs_f64());
        form.warning.set_visible(too_fast);
        self.refresh_start();
    }

    fn refresh_bracket(self: &Rc<Self>) {
        let form = &self.bracket;
        let dial = form.dial();
        let (key, current, choices) = {
            let tree = self.tree.borrow();
            let node = tree.as_ref().and_then(|t| find_dial(t, dial));
            match node.map(|n| (n, &n.kind)) {
                Some((n, ConfigKind::Choice { value, choices })) if !n.read_only => {
                    (Some(n.name.clone()), value.clone(), choices.clone())
                }
                _ => (None, String::new(), Vec::new()),
            }
        };
        let same_options = {
            let old = form.options.borrow();
            old.len() == choices.len() && old.iter().zip(&choices).all(|((_, a), b)| a == b)
        };
        let changed = *form.key.borrow() != key || *form.current.borrow() != current;
        form.key.replace(key);
        form.current.replace(current);
        if !same_options {
            form.manual.set(false);
            form.clear_chips();
            let options = choices
                .into_iter()
                .map(|value| {
                    let chip = gtk::ToggleButton::builder()
                        .label(dial.format(&value))
                        .css_classes(["cx-chip"])
                        .build();
                    let weak = Rc::downgrade(self);
                    // `clicked` solo lo emite el usuario, no la selección automática.
                    chip.connect_clicked(move |_| {
                        if let Some(panel) = weak.upgrade() {
                            panel.bracket.manual.set(true);
                            panel.describe_bracket(0);
                        }
                    });
                    form.chips.append(&chip);
                    (chip, value)
                })
                .collect();
            form.options.replace(options);
        }
        if (changed || !same_options) && !form.manual.get() {
            self.generate_bracket();
        }
    }

    fn generate_bracket(&self) {
        let form = &self.bracket;
        let step = EV_STEPS
            .get(form.step.selected() as usize)
            .map_or(1.0, |s| s.0);
        let choices: Vec<String> = form
            .options
            .borrow()
            .iter()
            .map(|(_, v)| v.clone())
            .collect();
        let shots = form.shots.value() as u32;
        let plan = math::bracket(form.dial(), &choices, &form.current.borrow(), shots, step);
        let missing = plan.as_ref().map_or(0, |p| p.missing);
        let values = plan.map(|p| p.values).unwrap_or_default();
        for (chip, value) in form.options.borrow().iter() {
            chip.set_active(values.contains(value));
        }
        self.describe_bracket(missing);
    }

    fn describe_bracket(&self, missing: usize) {
        let form = &self.bracket;
        let values = form.selected();
        let dial = form.dial();
        let shown: Vec<String> = values.iter().map(|v| dial.format(v)).collect();
        form.expander.set_title(&match values.len() {
            0 => "Sin valores elegidos".to_string(),
            1 => "1 toma".to_string(),
            n => format!("{n} tomas"),
        });
        form.expander.set_subtitle(&shown.join("  ·  "));
        let known = form.key.borrow().is_some();
        let note = if !known {
            Some("Este ajuste no se puede cambiar en el modo actual de la cámara.".to_string())
        } else if values.is_empty() && !form.manual.get() {
            Some(
                "El valor actual es automático: elige los valores a mano o fija uno en la cámara."
                    .into(),
            )
        } else {
            match missing {
                0 => None,
                1 => Some("1 toma queda fuera de lo que ofrece la cámara.".into()),
                n => Some(format!(
                    "{n} tomas quedan fuera de lo que ofrece la cámara."
                )),
            }
        };
        form.note.set_visible(note.is_some());
        form.note.set_label(note.as_deref().unwrap_or_default());
        self.refresh_start();
    }
}

fn find_dial(tree: &ConfigNode, dial: Dial) -> Option<&ConfigNode> {
    dial.keys().iter().find_map(|k| tree.find(k))
}

/// Una cuenta regresiva debe mostrar 1 hasta el final, no 0.
fn round_up(d: Duration) -> Duration {
    Duration::from_secs(d.as_secs_f64().ceil() as u64)
}

fn spin(
    title: &str,
    subtitle: &str,
    (min, max, step): (f64, f64, f64),
    value: f64,
    digits: u32,
) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(min, max, step);
    row.set_title(title);
    row.set_subtitle(subtitle);
    row.set_digits(digits);
    row.set_value(value);
    row
}

fn combo<'a>(
    title: &str,
    options: impl IntoIterator<Item = &'a str>,
    selected: u32,
) -> adw::ComboRow {
    let options: Vec<&str> = options.into_iter().collect();
    adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(&options))
        .selected(selected)
        .build()
}

fn column(children: &[&gtk::Widget]) -> gtk::Box {
    let form = gtk::Box::new(gtk::Orientation::Vertical, 12);
    for child in children {
        form.append(*child);
    }
    form
}

fn group(rows: &[&gtk::Widget]) -> gtk::Widget {
    let group = adw::PreferencesGroup::new();
    for row in rows {
        group.add(*row);
    }
    group.upcast()
}

fn note(text: &str, class: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .xalign(0.0)
        .css_classes(["caption", class])
        .build()
}

impl Interval {
    fn new() -> Self {
        let fps: Vec<String> = VIDEO_FPS.iter().map(|f| format!("{f} fps")).collect();
        let property = |title: &str| {
            adw::ActionRow::builder()
                .title(title)
                .css_classes(["property"])
                .build()
        };
        Self {
            interval: spin(
                "Intervalo",
                "Segundos entre fotos",
                (0.5, 86400.0, 1.0),
                5.0,
                1,
            ),
            endless: adw::SwitchRow::builder()
                .title("Sin límite")
                .subtitle("Hasta que la canceles")
                .build(),
            count: spin("Cantidad", "Fotos", (2.0, 99999.0, 10.0), 250.0, 0),
            delay: spin("Espera inicial", "Segundos", (0.0, 86400.0, 1.0), 0.0, 0),
            fps: combo("Video a", fps.iter().map(String::as_str), 1),
            duration: property("Duración"),
            video: property("Video resultante"),
            warning: {
                let label = note(
                    "La exposición actual dura tanto o más que el intervalo: las fotos se atrasarán.",
                    "warning",
                );
                label.set_visible(false);
                label
            },
        }
    }

    fn form(&self) -> gtk::Box {
        column(&[
            &group(&[
                self.interval.upcast_ref(),
                self.endless.upcast_ref(),
                self.count.upcast_ref(),
                self.delay.upcast_ref(),
            ]),
            self.warning.upcast_ref(),
            &group(&[
                self.duration.upcast_ref(),
                self.video.upcast_ref(),
                self.fps.upcast_ref(),
            ]),
        ])
    }

    fn sequence(&self) -> Sequence {
        Sequence::Timelapse {
            interval: Duration::from_secs_f64(self.interval.value().max(0.1)),
            count: (!self.endless.is_active()).then(|| self.count.value() as u32),
            start_delay: Duration::from_secs_f64(self.delay.value().max(0.0)),
        }
    }
}

impl Bracket {
    fn new() -> Self {
        let chips = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        let expander = adw::ExpanderRow::builder()
            .title("Sin valores elegidos")
            .use_markup(false)
            .build();
        expander.add_row(
            &gtk::ListBoxRow::builder()
                .activatable(false)
                .focusable(false)
                .child(&chips)
                .build(),
        );
        Self {
            dial: combo("Variar", Dial::ALL.iter().map(|d| d.title()), 0),
            shots: spin(
                "Tomas",
                "Centradas en el valor actual",
                (2.0, 15.0, 1.0),
                3.0,
                0,
            ),
            step: combo("Separación", EV_STEPS.iter().map(|s| s.1), 2),
            expander,
            chips,
            note: {
                let label = note("", "warning");
                label.set_visible(false);
                label
            },
            options: RefCell::default(),
            current: RefCell::default(),
            key: RefCell::default(),
            manual: Cell::default(),
        }
    }

    fn form(&self) -> gtk::Box {
        column(&[
            &group(&[
                self.dial.upcast_ref(),
                self.shots.upcast_ref(),
                self.step.upcast_ref(),
            ]),
            &group(&[self.expander.upcast_ref()]),
            self.note.upcast_ref(),
        ])
    }

    fn dial(&self) -> Dial {
        Dial::ALL
            .get(self.dial.selected() as usize)
            .copied()
            .unwrap_or(Dial::Shutter)
    }

    /// Valores elegidos, de más oscuro a más claro.
    fn selected(&self) -> Vec<String> {
        let dial = self.dial();
        let mut values: Vec<String> = self
            .options
            .borrow()
            .iter()
            .filter(|(chip, _)| chip.is_active())
            .map(|(_, value)| value.clone())
            .collect();
        values.sort_by(|a, b| {
            let stops = |v: &str| dial.stops(v).unwrap_or(f64::MAX);
            stops(a).total_cmp(&stops(b))
        });
        values
    }

    fn clear_chips(&self) {
        for (chip, _) in self.options.take() {
            self.chips.remove(&chip);
        }
    }

    fn clear(&self) {
        self.clear_chips();
        self.current.borrow_mut().clear();
        self.key.take();
        self.manual.set(false);
        self.note.set_visible(false);
        self.expander.set_title("Sin valores elegidos");
        self.expander.set_subtitle("");
    }
}

impl Stack {
    fn new() -> Self {
        Self {
            shots: spin("Fotos", "Total de la pila", (2.0, 500.0, 1.0), 10.0, 0),
            step: combo("Movimiento", FOCUS_STEPS.iter().map(|s| s.1), 0),
            between: spin("Pasos entre fotos", "", (1.0, 100.0, 1.0), 1.0, 0),
            settle: spin(
                "Reposo",
                "Segundos antes de cada foto",
                (0.0, 30.0, 0.5),
                1.0,
                1,
            ),
        }
    }

    fn form(&self) -> gtk::Box {
        column(&[
            &group(&[
                self.shots.upcast_ref(),
                self.step.upcast_ref(),
                self.between.upcast_ref(),
                self.settle.upcast_ref(),
            ]),
            note(
                "Usa trípode, objetivo en AF y enfoca primero el extremo por donde empieza la pila.",
                "dim-label",
            )
            .upcast_ref(),
        ])
    }
}

impl Bulb {
    fn new() -> Self {
        let choose = gtk::Button::builder()
            .label("Cambiar a Bulb")
            .valign(gtk::Align::Center)
            .build();
        let mode = adw::ActionRow::builder()
            .title("La cámara no está en Bulb")
            .visible(false)
            .build();
        mode.add_suffix(&choose);
        Self {
            minutes: spin("Minutos", "", (0.0, 600.0, 1.0), 0.0, 0),
            seconds: spin("Segundos", "", (0.0, 59.0, 1.0), 30.0, 0),
            mode,
            choose,
        }
    }

    fn form(&self) -> gtk::Box {
        column(&[
            &group(&[self.minutes.upcast_ref(), self.seconds.upcast_ref()]),
            &group(&[self.mode.upcast_ref()]),
        ])
    }

    fn exposure(&self) -> Duration {
        Duration::from_secs((self.minutes.value() * 60.0 + self.seconds.value()) as u64)
    }
}

impl Progress {
    fn new() -> Self {
        let label = |classes: &[&str]| {
            gtk::Label::builder()
                .css_classes(classes.iter().map(|c| c.to_string()).collect::<Vec<_>>())
                .wrap(true)
                .justify(gtk::Justification::Center)
                .build()
        };
        Self {
            title: label(&["heading"]),
            big: label(&["title-1", "numeric"]),
            bar: gtk::ProgressBar::new(),
            detail: label(&["dim-label", "numeric"]),
            next: label(&["numeric"]),
            cancel: gtk::Button::builder()
                .label("Cancelar")
                .css_classes(["destructive-action", "pill"])
                .halign(gtk::Align::Center)
                .margin_top(12)
                .build(),
        }
    }

    fn form(&self) -> gtk::Box {
        let form = column(&[
            self.title.upcast_ref(),
            self.big.upcast_ref(),
            self.bar.upcast_ref(),
            self.next.upcast_ref(),
            self.detail.upcast_ref(),
            self.cancel.upcast_ref(),
        ]);
        form.add_css_class("card");
        form.set_valign(gtk::Align::Start);
        self.title.set_margin_top(24);
        self.bar.set_margin_start(24);
        self.bar.set_margin_end(24);
        self.cancel.set_margin_bottom(24);
        form
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(speed: Option<(&str, &[&str])>, mode: Option<&str>) -> ConfigNode {
        let node = |name: &str, kind| ConfigNode {
            name: name.into(),
            label: name.into(),
            read_only: false,
            kind,
        };
        let mut children = Vec::new();
        if let Some((value, choices)) = speed {
            children.push(node(
                "shutterspeed",
                ConfigKind::Choice {
                    value: value.into(),
                    choices: choices.iter().map(|c| c.to_string()).collect(),
                },
            ));
        }
        if let Some(mode) = mode {
            let value = mode.to_owned();
            children.push(node("autoexposuremode", ConfigKind::Text { value }));
        }
        node("main", ConfigKind::Section { children })
    }

    #[test]
    fn bulb_is_offered_only_when_possible() {
        let state = |speed, mode| bulb_state(Some(&tree(speed, mode)));
        assert_eq!(bulb_state(None), BulbState::Ready);
        assert_eq!(state(None, None), BulbState::Ready);
        assert_eq!(state(Some(("bulb", &["30"])), None), BulbState::Ready);
        assert_eq!(state(Some(("30", &["30"])), Some("Bulb")), BulbState::Ready);
        assert_eq!(
            state(Some(("30", &["bulb", "30"])), Some("Manual")),
            BulbState::Selectable("shutterspeed".into(), "bulb".into())
        );
        assert_eq!(
            state(Some(("30", &["30", "15"])), Some("Av")),
            BulbState::Unavailable
        );
        assert_eq!(state(None, Some("Av")), BulbState::Unavailable);
    }
}
