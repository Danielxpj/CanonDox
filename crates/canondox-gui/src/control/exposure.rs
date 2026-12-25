//! Panel de exposición: cuatro diales grandes, ajustes de toma y accionamiento del foco.
use super::exposure_math::Dial;
use crate::config_page::{
    labels,
    rows::{OnChange, SettingRow, Status, StatusIcon},
    sync::{self, Verdict, Writes},
};
use adw::prelude::*;
use canondox_core::{
    ConfigKind, ConfigNode, ConfigValue,
    session::{Command, FocusStep, Session},
};
use gtk::glib;
use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Duration};

/// Ajustes secundarios, con los nombres que usan distintos modelos.
const SETTINGS: [&[&str]; 8] = [
    &["autoexposuremodedial", "autoexposuremode", "expprogram"],
    &["whitebalance"],
    &["meteringmode", "exposuremetermode"],
    &["focusmode", "focusmode2"],
    &["drivemode", "capturemode"],
    &["imageformat", "imagequality", "imageformatsd"],
    &["picturestyle"],
    &["capturetarget"],
];

const FOCUS: [(FocusStep, &str, &str); 6] = [
    (FocusStep::Near3, "‹‹‹", "Acercar mucho"),
    (FocusStep::Near2, "‹‹", "Acercar"),
    (FocusStep::Near1, "‹", "Acercar un poco"),
    (FocusStep::Far1, "›", "Alejar un poco"),
    (FocusStep::Far2, "››", "Alejar"),
    (FocusStep::Far3, "›››", "Alejar mucho"),
];

struct Tile {
    dial: Dial,
    root: gtk::Box,
    value: gtk::MenuButton,
    previous: gtk::Button,
    next: gtk::Button,
    list: gtk::ListBox,
    status: StatusIcon,
    state: RefCell<TileState>,
}

#[derive(Default)]
struct TileState {
    /// Clave con la que esta cámara expone el dial.
    key: Option<String>,
    choices: Vec<String>,
    current: String,
    read_only: bool,
    timer: Option<glib::SourceId>,
}

pub struct ExposurePanel {
    pub root: gtk::Box,
    tiles: Vec<Rc<Tile>>,
    settings: adw::PreferencesGroup,
    empty: gtk::Label,
    rows: RefCell<Vec<SettingRow>>,
    focus: gtk::Box,
    focus_hint: gtk::Label,
    tree: RefCell<Option<ConfigNode>>,
    writes: Writes,
}

impl ExposurePanel {
    pub fn new() -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .row_spacing(8)
            .column_spacing(8)
            .build();
        let tiles: Vec<Rc<Tile>> = Dial::ALL.iter().map(|d| Rc::new(Tile::new(*d))).collect();
        for (i, tile) in tiles.iter().enumerate() {
            grid.attach(&tile.root, i as i32 % 2, i as i32 / 2, 1, 1);
        }
        root.append(&grid);

        let focus_group = adw::PreferencesGroup::builder().title("Enfoque").build();
        let focus = gtk::Box::builder()
            .homogeneous(true)
            .css_classes(["linked", "cx-focus"])
            .build();
        let ends = gtk::CenterBox::builder().margin_top(4).build();
        for (text, start) in [("Cerca", true), ("Lejos", false)] {
            let label = gtk::Label::builder()
                .label(text)
                .css_classes(["caption", "dim-label"])
                .build();
            if start {
                ends.set_start_widget(Some(&label));
            } else {
                ends.set_end_widget(Some(&label));
            }
        }
        let focus_hint = gtk::Label::builder()
            .label("Requiere la vista en vivo")
            .css_classes(["caption", "dim-label"])
            .build();
        ends.set_center_widget(Some(&focus_hint));
        focus_group.add(&focus);
        focus_group.add(&ends);
        root.append(&focus_group);

        let settings = adw::PreferencesGroup::builder().title("Toma").build();
        let empty = gtk::Label::builder()
            .label("Los ajustes aparecerán al conectar la cámara.")
            .css_classes(["dim-label"])
            .wrap(true)
            .build();
        settings.add(&empty);
        root.append(&settings);

        let panel = Rc::new(Self {
            root,
            tiles,
            settings,
            empty,
            rows: RefCell::default(),
            focus,
            focus_hint,
            tree: RefCell::default(),
            writes: Writes::default(),
        });
        panel.connect();
        panel.set_live(false);
        panel
    }

    fn connect(self: &Rc<Self>) {
        for tile in &self.tiles {
            for (button, step) in [(&tile.previous, -1), (&tile.next, 1)] {
                let (panel, tile) = (Rc::downgrade(self), Rc::downgrade(tile));
                button.connect_clicked(move |_| {
                    if let (Some(panel), Some(tile)) = (panel.upgrade(), tile.upgrade()) {
                        panel.step(&tile, step);
                    }
                });
            }
            let (panel, weak) = (Rc::downgrade(self), Rc::downgrade(tile));
            tile.list.connect_row_activated(move |_, row| {
                if let (Some(panel), Some(tile)) = (panel.upgrade(), weak.upgrade()) {
                    tile.value.popdown();
                    panel.choose(&tile, row.index() as usize);
                }
            });
        }
        for (step, text, tip) in FOCUS {
            let button = gtk::Button::builder().label(text).tooltip_text(tip).build();
            button.update_property(&[gtk::accessible::Property::Label(tip)]);
            let panel = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(session) = panel.upgrade().and_then(|p| p.writes.session()) {
                    session.send(Command::Focus(step));
                }
            });
            self.focus.append(&button);
        }
    }

    pub fn set_session(&self, session: Option<Session>) {
        self.writes.set_session(session);
        self.tree.take();
        for tile in &self.tiles {
            tile.reset();
        }
        for row in self.rows.take() {
            self.settings.remove(&row.widget);
        }
        self.empty.set_visible(true);
        self.set_live(false);
    }

    /// El motor de foco solo responde con la vista en vivo encendida.
    pub fn set_live(&self, live: bool) {
        self.focus.set_sensitive(live);
        self.focus_hint.set_opacity(if live { 0.0 } else { 1.0 });
    }

    pub fn on_failed(&self, action: &str, message: &str) {
        let names = self
            .writes
            .failed(action, message, self.tree.borrow().as_ref());
        self.fail(&names);
    }

    fn fail(&self, names: &[String]) {
        for name in names {
            self.writes.forget(name);
            for row in self.rows.borrow().iter().filter(|r| r.name == *name) {
                row.revert();
                row.set_status(Status::Failed);
            }
            let tree = self.tree.borrow();
            for tile in self.tiles.iter().filter(|t| t.is(name)) {
                if let Some(node) = tree.as_ref().and_then(|t| t.find(name)) {
                    tile.show(node);
                }
                tile.status.set(Status::Failed);
            }
        }
    }

    pub fn on_config(self: &Rc<Self>, tree: &ConfigNode) {
        sync::config_arrived();
        let verdicts = self.writes.settle(tree);
        self.tree.replace(Some(tree.clone()));
        for tile in &self.tiles {
            let node = tile.dial.keys().iter().find_map(|k| tree.find(k));
            let Some(node) = node.filter(|n| labels::current(n).is_some()) else {
                tile.reset();
                continue;
            };
            // Con un cambio a punto de enviarse, lo leído ya quedó viejo.
            if tile.state.borrow().timer.is_some() {
                continue;
            }
            match verdicts.get(&node.name).unwrap_or(&Verdict::Idle) {
                Verdict::Waiting => {}
                Verdict::Idle => tile.show(node),
                Verdict::Confirmed => {
                    tile.show(node);
                    tile.status.set(Status::Applied);
                }
                Verdict::Adjusted => {
                    tile.show(node);
                    tile.status.set(Status::Adjusted);
                }
            }
        }
        self.refresh_rows(tree, &verdicts);
    }

    fn refresh_rows(self: &Rc<Self>, tree: &ConfigNode, verdicts: &HashMap<String, Verdict>) {
        let nodes: Vec<&ConfigNode> = SETTINGS
            .iter()
            .filter_map(|keys| keys.iter().find_map(|k| tree.find(k)))
            .collect();
        let reusable = {
            let rows = self.rows.borrow();
            rows.len() == nodes.len() && rows.iter().zip(&nodes).all(|(r, n)| r.fits(n))
        };
        if reusable {
            SettingRow::update_all(&self.rows.borrow(), &nodes, verdicts);
            return;
        }
        for row in self.rows.take() {
            self.settings.remove(&row.widget);
        }
        let weak = Rc::downgrade(self);
        let on_change: OnChange = Rc::new(move |name, value| {
            if let Some(panel) = weak.upgrade() {
                panel.write(name, value);
            }
        });
        let rows: Vec<SettingRow> = nodes
            .iter()
            .map(|n| SettingRow::new(n, &on_change).without_key())
            .collect();
        for row in &rows {
            self.settings.add(&row.widget);
        }
        self.empty.set_visible(rows.is_empty());
        self.rows.replace(rows);
    }

    pub fn write(self: &Rc<Self>, name: &str, value: ConfigValue) {
        if !self.writes.is_connected() {
            return;
        }
        self.writes.send(name, value, true, 0);
        for row in self.rows.borrow().iter().filter(|r| r.name == name) {
            row.set_status(Status::Pending);
        }
        for tile in self.tiles.iter().filter(|t| t.is(name)) {
            tile.status.set(Status::Pending);
        }
        sync::watch(self, |p| &p.writes, |p, names| p.fail(names));
    }

    fn step(self: &Rc<Self>, tile: &Rc<Tile>, step: i64) {
        let target = {
            let state = tile.state.borrow();
            let at = state.choices.iter().position(|c| *c == state.current);
            at.map_or(0, |i| i as i64 + step)
        };
        if let Ok(index) = usize::try_from(target) {
            self.choose(tile, index);
        }
    }

    /// Muestra el valor enseguida y lo envía cuando el usuario deja de cambiarlo.
    fn choose(self: &Rc<Self>, tile: &Rc<Tile>, index: usize) {
        {
            let mut state = tile.state.borrow_mut();
            let Some(value) = state.choices.get(index).cloned() else {
                return;
            };
            if value == state.current {
                return;
            }
            state.current = value;
            if let Some(timer) = state.timer.take() {
                timer.remove();
            }
            let (panel, weak) = (Rc::downgrade(self), Rc::downgrade(tile));
            state.timer = Some(glib::timeout_add_local_once(
                Duration::from_millis(160),
                move || {
                    let (Some(panel), Some(tile)) = (panel.upgrade(), weak.upgrade()) else {
                        return;
                    };
                    let (key, value) = {
                        let mut state = tile.state.borrow_mut();
                        state.timer = None;
                        (state.key.clone(), state.current.clone())
                    };
                    if let Some(key) = key {
                        panel.write(&key, ConfigValue::Choice(value));
                    }
                },
            ));
        }
        tile.render();
    }
}

impl Tile {
    fn new(dial: Dial) -> Self {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["card", "cx-dial"])
            .build();
        let status = StatusIcon::new();
        let caption = gtk::Label::builder()
            .label(dial.title())
            .css_classes(["dim-label", "cx-caption"])
            .build();
        let head = gtk::Box::builder()
            .spacing(6)
            .halign(gtk::Align::Center)
            .height_request(16)
            .build();
        head.append(&caption);
        head.append(&status.widget);
        let step = |icon: &str, tip: String| {
            gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(tip)
                .css_classes(["flat", "cx-step"])
                .valign(gtk::Align::Center)
                .build()
        };
        let previous = step(
            "go-previous-symbolic",
            format!("{}: valor anterior", dial.title()),
        );
        let next = step(
            "go-next-symbolic",
            format!("{}: valor siguiente", dial.title()),
        );
        let list = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(320)
            .width_request(120)
            .child(&list)
            .build();
        let popover = gtk::Popover::builder()
            .child(&scroll)
            .css_classes(["menu"])
            .build();
        let value = gtk::MenuButton::builder()
            .label("—")
            .popover(&popover)
            .hexpand(true)
            .always_show_arrow(false)
            .css_classes(["flat", "cx-value"])
            .build();
        value.update_property(&[gtk::accessible::Property::Label(dial.title())]);
        let (rows, adjustment) = (list.clone(), scroll.vadjustment());
        popover.connect_map(move |_| {
            // Al abrirse, el popover enfoca su primer elemento; después se lleva la lista al actual.
            let (rows, adjustment) = (rows.clone(), adjustment.clone());
            glib::idle_add_local_once(move || {
                let Some(row) = rows.selected_row() else {
                    return;
                };
                row.grab_focus();
                if let Some(bounds) = row.compute_bounds(&rows) {
                    let middle = f64::from(bounds.y() + bounds.height() / 2.0);
                    adjustment.set_value(middle - adjustment.page_size() / 2.0);
                }
            });
        });
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        line.append(&previous);
        line.append(&value);
        line.append(&next);
        root.append(&head);
        root.append(&line);
        let tile = Self {
            dial,
            root,
            value,
            previous,
            next,
            list,
            status,
            state: RefCell::default(),
        };
        tile.reset();
        tile
    }

    fn is(&self, name: &str) -> bool {
        self.state.borrow().key.as_deref() == Some(name)
    }

    fn reset(&self) {
        let old = self.state.take();
        if let Some(timer) = old.timer {
            timer.remove();
        }
        self.list.remove_all();
        self.status.set(Status::Idle);
        self.render();
    }

    fn show(&self, node: &ConfigNode) {
        let (current, choices) = match &node.kind {
            ConfigKind::Choice { value, choices } => (value.clone(), choices.clone()),
            _ => (
                labels::current(node).map_or_else(String::new, |v| labels::value(&v)),
                Vec::new(),
            ),
        };
        let rebuild = self.state.borrow().choices != choices;
        if rebuild {
            self.list.remove_all();
            for choice in &choices {
                self.list.append(
                    &gtk::Label::builder()
                        .label(self.dial.format(choice))
                        .css_classes(["numeric"])
                        .build(),
                );
            }
        }
        {
            let mut state = self.state.borrow_mut();
            state.key = Some(node.name.clone());
            state.read_only = node.read_only || choices.is_empty();
            state.current = current;
            state.choices = choices;
        }
        self.render();
    }

    fn render(&self) {
        let state = self.state.borrow();
        let known = state.key.is_some();
        self.value.set_label(&if known {
            self.dial.format(&state.current)
        } else {
            "—".into()
        });
        let at = state.choices.iter().position(|c| *c == state.current);
        let editable = known && !state.read_only;
        self.value.set_sensitive(editable);
        self.previous
            .set_sensitive(editable && at.is_none_or(|i| i > 0));
        self.next
            .set_sensitive(editable && at.is_none_or(|i| i + 1 < state.choices.len()));
        self.root.set_tooltip_text(match (known, state.read_only) {
            (false, _) => Some("La cámara no ofrece este ajuste"),
            (true, true) => Some("Fijado por el modo de la cámara"),
            _ => None,
        });
        self.list
            .select_row(at.and_then(|i| self.list.row_at_index(i as i32)).as_ref());
    }
}
