//! Fila editable para cada tipo de ajuste. Actualizarla desde la cámara nunca emite cambios.
use super::{labels, sync::Verdict};
use adw::prelude::*;
use canondox_core::{ConfigKind, ConfigNode, ConfigValue};
use gtk::glib;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Duration,
};

pub type OnChange = Rc<dyn Fn(&str, ConfigValue)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Idle,
    Pending,
    Applied,
    /// La cámara se quedó con otro valor.
    Adjusted,
    Failed,
}

/// Indicador pequeño del resultado de una escritura.
#[derive(Clone)]
pub struct StatusIcon {
    pub widget: gtk::Stack,
    icon: gtk::Image,
    generation: Rc<Cell<u32>>,
}

impl StatusIcon {
    pub fn new() -> Self {
        let widget = gtk::Stack::builder()
            .valign(gtk::Align::Center)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .hhomogeneous(false)
            .visible(false)
            .build();
        let icon = gtk::Image::new();
        widget.add_named(&adw::Spinner::new(), Some("spinner"));
        widget.add_named(&icon, Some("icon"));
        Self {
            widget,
            icon,
            generation: Rc::default(),
        }
    }

    pub fn set(&self, status: Status) {
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        self.widget.set_visible(status != Status::Idle);
        self.icon.set_css_classes(&[]);
        let (icon, class, tip) = match status {
            Status::Idle => return,
            Status::Pending => {
                self.widget.set_visible_child_name("spinner");
                self.widget.set_tooltip_text(Some("Aplicando…"));
                return;
            }
            Status::Applied => ("object-select-symbolic", "success", "Aplicado"),
            Status::Adjusted => (
                "dialog-warning-symbolic",
                "warning",
                "La cámara conservó otro valor",
            ),
            Status::Failed => (
                "dialog-error-symbolic",
                "error",
                "No se pudo aplicar el cambio",
            ),
        };
        self.icon.set_icon_name(Some(icon));
        self.icon.add_css_class(class);
        self.widget.set_tooltip_text(Some(tip));
        self.widget.set_visible_child_name("icon");
        let this = self.clone();
        let seconds = if status == Status::Applied { 2 } else { 6 };
        glib::timeout_add_local_once(Duration::from_secs(seconds), move || {
            if this.generation.get() == generation {
                this.set(Status::Idle);
            }
        });
    }
}

enum Editor {
    ReadOnly(gtk::Label),
    Choice {
        row: adw::ComboRow,
        values: Rc<RefCell<Vec<String>>>,
    },
    Toggle(adw::SwitchRow),
    Range(gtk::Scale),
    Text(adw::EntryRow),
    Date(DateEditor),
    Button,
}

pub struct SettingRow {
    pub widget: gtk::Widget,
    pub name: String,
    node: RefCell<ConfigNode>,
    editor: Editor,
    status: StatusIcon,
    updating: Rc<Cell<bool>>,
}

impl SettingRow {
    pub fn new(node: &ConfigNode, on_change: &OnChange) -> Self {
        let status = StatusIcon::new();
        let updating = Rc::new(Cell::new(false));
        let name = node.name.clone();
        let title = labels::label(node);
        let emit: Rc<dyn Fn(ConfigValue)> = {
            let (updating, on_change, name) = (updating.clone(), on_change.clone(), name.clone());
            Rc::new(move |value| {
                if !updating.get() {
                    on_change(&name, value);
                }
            })
        };
        let (widget, editor) = if node.read_only {
            read_only(&title, &name)
        } else {
            match &node.kind {
                ConfigKind::Choice { .. } => choice(&title, &name, &status, emit),
                // Un interruptor sugeriría un estado que estas órdenes no tienen.
                ConfigKind::Toggle { .. } if labels::is_action(node) => {
                    button(&title, &name, &status, emit)
                }
                ConfigKind::Toggle { .. } => toggle(&title, &status, emit),
                ConfigKind::Range { min, max, step, .. } => {
                    range(&title, &name, (*min, *max, *step), &status, emit)
                }
                ConfigKind::Text { .. } => text(&title, &status, emit),
                ConfigKind::Date { .. } => date(&title, &name, &status, emit),
                ConfigKind::Button => button(&title, &name, &status, emit),
                ConfigKind::Section { .. } => read_only(&title, &name),
            }
        };
        widget.set_tooltip_text(Some(&format!("Clave: {name}")));
        let row = Self {
            widget,
            name,
            node: RefCell::new(node.clone()),
            editor,
            status,
            updating,
        };
        row.show(node);
        row
    }

    /// Sin la clave técnica como subtítulo; sigue disponible al pasar el puntero.
    pub fn without_key(self) -> Self {
        if let Some(row) = self.widget.downcast_ref::<adw::ActionRow>() {
            row.set_subtitle("");
        }
        self
    }

    /// Si el mismo widget sirve para mostrar este nodo.
    pub fn fits(&self, node: &ConfigNode) -> bool {
        let old = self.node.borrow();
        if old.name != node.name || old.read_only != node.read_only {
            return false;
        }
        match (&old.kind, &node.kind) {
            (
                ConfigKind::Range {
                    min: a,
                    max: b,
                    step: c,
                    ..
                },
                ConfigKind::Range { min, max, step, .. },
            ) => (a, b, c) == (min, max, step),
            (a, b) => std::mem::discriminant(a) == std::mem::discriminant(b),
        }
    }

    pub fn update(&self, node: &ConfigNode) {
        if *self.node.borrow() != *node {
            self.node.replace(node.clone());
            self.show(node);
        }
    }

    /// Refleja una lectura de la cámara según lo que resultó de cada escritura pendiente.
    pub fn update_all(rows: &[Self], nodes: &[&ConfigNode], verdicts: &HashMap<String, Verdict>) {
        for (row, node) in rows.iter().zip(nodes) {
            match verdicts.get(&row.name).unwrap_or(&Verdict::Idle) {
                Verdict::Waiting => {}
                Verdict::Idle if row.is_editing() => {}
                Verdict::Idle => row.update(node),
                Verdict::Confirmed => {
                    row.update(node);
                    row.set_status(Status::Applied);
                }
                Verdict::Adjusted => {
                    row.update(node);
                    row.revert();
                    row.set_status(Status::Adjusted);
                }
            }
        }
    }

    /// Vuelve a mostrar el último valor informado por la cámara.
    pub fn revert(&self) {
        let node = self.node.borrow().clone();
        self.show(&node);
    }

    pub fn set_status(&self, status: Status) {
        self.status.set(status);
    }

    fn show(&self, node: &ConfigNode) {
        self.updating.set(true);
        match (&self.editor, &node.kind) {
            (Editor::ReadOnly(label), _) => {
                let text = labels::current(node)
                    .map_or_else(|| "Sin valor".to_string(), |v| labels::value(&v));
                label.set_label(&text);
            }
            (Editor::Choice { row, values }, ConfigKind::Choice { value, choices }) => {
                let mut list = choices.clone();
                // Algunas cámaras informan un valor que no figura entre sus opciones.
                if !list.contains(value) {
                    list.push(value.clone());
                }
                if *values.borrow() != list {
                    let shown: Vec<String> = list.iter().map(|c| labels::choice(c)).collect();
                    let shown: Vec<&str> = shown.iter().map(String::as_str).collect();
                    values.replace(list);
                    row.set_model(Some(&gtk::StringList::new(&shown)));
                    row.set_enable_search(shown.len() > 12);
                }
                let index = values.borrow().iter().position(|c| c == value);
                if let Some(i) = index {
                    row.set_selected(i as u32);
                }
            }
            (Editor::Toggle(row), ConfigKind::Toggle { value }) => {
                row.set_active(value.unwrap_or(false));
                row.set_subtitle(if value.is_none() {
                    "La cámara no informa su estado"
                } else {
                    &self.name
                });
            }
            (Editor::Range(scale), ConfigKind::Range { value, .. }) => {
                scale.set_value(f64::from(*value));
            }
            (Editor::Text(row), ConfigKind::Text { value }) => {
                if row.text() != value.as_str() {
                    row.set_text(value);
                }
            }
            (Editor::Date(editor), ConfigKind::Date { value }) => editor.set(*value),
            _ => {}
        }
        self.updating.set(false);
    }

    /// El usuario está escribiendo: una lectura de la cámara no debe pisarlo.
    pub fn is_editing(&self) -> bool {
        match &self.editor {
            Editor::Text(row) => {
                let node = self.node.borrow();
                row.delegate().is_some_and(|d| d.has_focus())
                    && !matches!(&node.kind, ConfigKind::Text { value } if row.text() == value.as_str())
            }
            Editor::Date(editor) => editor.popover.is_visible(),
            _ => false,
        }
    }
}

fn read_only(title: &str, name: &str) -> (gtk::Widget, Editor) {
    let row = adw::ActionRow::builder()
        .title(title)
        .use_markup(false)
        .subtitle(name)
        .build();
    let label = gtk::Label::builder()
        .css_classes(["dim-label"])
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(34)
        .xalign(1.0)
        .selectable(true)
        .build();
    let lock = gtk::Image::from_icon_name("changes-prevent-symbolic");
    lock.add_css_class("dim-label");
    lock.set_tooltip_text(Some("Solo lectura"));
    row.add_suffix(&label);
    row.add_suffix(&lock);
    (row.upcast(), Editor::ReadOnly(label))
}

fn choice(
    title: &str,
    name: &str,
    status: &StatusIcon,
    emit: Rc<dyn Fn(ConfigValue)>,
) -> (gtk::Widget, Editor) {
    let row = adw::ComboRow::builder()
        .title(title)
        .use_markup(false)
        .subtitle(name)
        .expression(gtk::PropertyExpression::new(
            gtk::StringObject::static_type(),
            gtk::Expression::NONE,
            "string",
        ))
        .search_match_mode(gtk::StringFilterMatchMode::Substring)
        .build();
    row.add_suffix(&status.widget);
    let values: Rc<RefCell<Vec<String>>> = Rc::default();
    let list = values.clone();
    row.connect_selected_notify(move |row| {
        let value = list.borrow().get(row.selected() as usize).cloned();
        if let Some(value) = value {
            emit(ConfigValue::Choice(value));
        }
    });
    (row.clone().upcast(), Editor::Choice { row, values })
}

fn toggle(
    title: &str,
    status: &StatusIcon,
    emit: Rc<dyn Fn(ConfigValue)>,
) -> (gtk::Widget, Editor) {
    let row = adw::SwitchRow::builder()
        .title(title)
        .use_markup(false)
        .build();
    row.add_suffix(&status.widget);
    row.connect_active_notify(move |row| emit(ConfigValue::Toggle(row.is_active())));
    (row.clone().upcast(), Editor::Toggle(row))
}

fn range(
    title: &str,
    name: &str,
    (min, max, step): (f32, f32, f32),
    status: &StatusIcon,
    emit: Rc<dyn Fn(ConfigValue)>,
) -> (gtk::Widget, Editor) {
    let row = adw::ActionRow::builder()
        .title(title)
        .use_markup(false)
        .subtitle(name)
        .build();
    let (min, max) = (f64::from(min), f64::from(max.max(min + f32::EPSILON)));
    let step = if step > 0.0 {
        f64::from(step)
    } else {
        (max - min) / 100.0
    };
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min, max, step);
    scale.set_width_request(220);
    scale.set_draw_value(true);
    scale.set_value_pos(gtk::PositionType::Left);
    scale.set_format_value_func(|_, v| labels::number(v as f32));
    scale.set_valign(gtk::Align::Center);
    scale.update_property(&[gtk::accessible::Property::Label(title)]);
    row.add_suffix(&status.widget);
    row.add_suffix(&scale);
    let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    // El arrastre genera decenas de valores: solo se envía el último.
    scale.connect_change_value(move |scale, _, _| {
        if let Some(old) = timer.take() {
            old.remove();
        }
        let (scale, emit, slot) = (scale.clone(), emit.clone(), timer.clone());
        let id = glib::timeout_add_local_once(Duration::from_millis(250), move || {
            slot.take();
            emit(ConfigValue::Range(scale.value() as f32));
        });
        timer.replace(Some(id));
        glib::Propagation::Proceed
    });
    (row.upcast(), Editor::Range(scale))
}

fn text(title: &str, status: &StatusIcon, emit: Rc<dyn Fn(ConfigValue)>) -> (gtk::Widget, Editor) {
    let row = adw::EntryRow::builder()
        .title(title)
        .use_markup(false)
        .show_apply_button(true)
        .build();
    row.add_suffix(&status.widget);
    row.connect_apply(move |row| emit(ConfigValue::Text(row.text().into())));
    (row.clone().upcast(), Editor::Text(row))
}

fn button(
    title: &str,
    name: &str,
    status: &StatusIcon,
    emit: Rc<dyn Fn(ConfigValue)>,
) -> (gtk::Widget, Editor) {
    let row = adw::ActionRow::builder()
        .title(title)
        .use_markup(false)
        .subtitle(name)
        .build();
    let button = gtk::Button::builder()
        .label("Ejecutar")
        .valign(gtk::Align::Center)
        .build();
    // libgphoto2 no define un valor para los botones; basta con escribir cualquiera.
    button.connect_clicked(move |_| emit(ConfigValue::Toggle(true)));
    row.add_suffix(&status.widget);
    row.add_suffix(&button);
    (row.upcast(), Editor::Button)
}

struct DateEditor {
    label: gtk::Label,
    popover: gtk::Popover,
    calendar: gtk::Calendar,
    time: [gtk::SpinButton; 3],
}

impl DateEditor {
    fn set(&self, seconds: i64) {
        self.label.set_label(&labels::date(seconds));
        if !self.popover.is_visible() {
            self.edit(seconds);
        }
    }

    fn edit(&self, seconds: i64) {
        let Ok(date) = glib::DateTime::from_unix_local(seconds) else {
            return;
        };
        self.calendar.set_date(Some(&date));
        for (spin, value) in self
            .time
            .iter()
            .zip([date.hour(), date.minute(), date.second()])
        {
            spin.set_value(f64::from(value));
        }
    }
}

fn chosen(calendar: &gtk::Calendar, time: &[gtk::SpinButton]) -> Option<i64> {
    let [h, m, s] = time else { return None };
    let day = calendar.date();
    glib::DateTime::from_local(
        day.year(),
        day.month(),
        day.day_of_month(),
        h.value_as_int(),
        m.value_as_int(),
        f64::from(s.value_as_int()),
    )
    .ok()
    .map(|d| d.to_unix())
}

fn date(
    title: &str,
    name: &str,
    status: &StatusIcon,
    emit: Rc<dyn Fn(ConfigValue)>,
) -> (gtk::Widget, Editor) {
    let row = adw::ActionRow::builder()
        .title(title)
        .use_markup(false)
        .subtitle(name)
        .build();
    let spin = |max: f64, tip: &str| {
        let spin = gtk::SpinButton::with_range(0.0, max, 1.0);
        spin.set_orientation(gtk::Orientation::Vertical);
        spin.set_wrap(true);
        spin.set_width_chars(2);
        spin.set_tooltip_text(Some(tip));
        spin.connect_output(|s| {
            s.set_text(&format!("{:02}", s.value_as_int()));
            glib::Propagation::Stop
        });
        spin
    };
    let label = gtk::Label::builder().css_classes(["numeric"]).build();
    let editor = DateEditor {
        label: label.clone(),
        popover: gtk::Popover::new(),
        calendar: gtk::Calendar::new(),
        time: [
            spin(23.0, "Hora"),
            spin(59.0, "Minutos"),
            spin(59.0, "Segundos"),
        ],
    };
    let clock = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    clock.set_halign(gtk::Align::Center);
    for (i, s) in editor.time.iter().enumerate() {
        if i > 0 {
            clock.append(&gtk::Label::new(Some(":")));
        }
        clock.append(s);
    }
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    buttons.set_homogeneous(true);
    let now = gtk::Button::with_label("Ahora");
    let apply = gtk::Button::with_label("Aplicar");
    apply.add_css_class("suggested-action");
    buttons.append(&now);
    buttons.append(&apply);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    for side in [
        &editor.calendar.clone().upcast::<gtk::Widget>(),
        clock.upcast_ref(),
        buttons.upcast_ref(),
    ] {
        content.append(side);
    }
    editor.popover.set_child(Some(&content));
    let menu = gtk::MenuButton::builder()
        .icon_name("x-office-calendar-symbolic")
        .tooltip_text("Cambiar fecha y hora")
        .popover(&editor.popover)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    // Referencias débiles: los botones viven dentro del propio popover.
    let calendar = editor.calendar.downgrade();
    let time = editor.time.each_ref().map(|t| t.downgrade());
    let popover = editor.popover.downgrade();
    let upgrade = move || -> Option<(gtk::Popover, gtk::Calendar, Vec<gtk::SpinButton>)> {
        Some((
            popover.upgrade()?,
            calendar.upgrade()?,
            time.iter().map(|t| t.upgrade()).collect::<Option<_>>()?,
        ))
    };
    let widgets = upgrade.clone();
    now.connect_clicked(move |_| {
        if let (Some((_, calendar, time)), Ok(now)) = (widgets(), glib::DateTime::now_local()) {
            calendar.set_date(Some(&now));
            for (spin, value) in time.iter().zip([now.hour(), now.minute(), now.second()]) {
                spin.set_value(f64::from(value));
            }
        }
    });
    apply.connect_clicked(move |_| {
        if let Some((popover, calendar, time)) = upgrade()
            && let Some(seconds) = chosen(&calendar, &time)
        {
            popover.popdown();
            emit(ConfigValue::Date(seconds));
        }
    });
    row.add_suffix(&status.widget);
    row.add_suffix(&label);
    row.add_suffix(&menu);
    (row.upcast(), Editor::Date(editor))
}
