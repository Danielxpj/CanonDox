//! Configuración completa de la cámara: secciones, búsqueda, identidad, reloj y preajustes.
pub mod labels;
mod presets;
mod restore;
pub mod rows;
pub mod sync;

use adw::prelude::*;
use canondox_core::{
    ConfigKind, ConfigNode, ConfigValue,
    session::{Command, Event, Session},
};
use gtk::glib;
use presets::Preset;
use rows::{OnChange, SettingRow, Status};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
    time::Duration,
};
use sync::{Cause, Verdict, Writes};

const GENERAL: &str = "general";
const SEARCH: &str = "search";
/// Más filas que estas en una búsqueda no ayudan a encontrar nada.
const SEARCH_LIMIT: usize = 60;
const IDENTITY: [&str; 3] = ["artist", "copyright", "ownername"];
/// Alternativas para lo mismo; se muestra la primera que exista.
const CLOCK: [&str; 2] = ["datetimeutc", "datetime"];

#[derive(Clone)]
pub struct ConfigPage(Rc<Inner>);

struct Group {
    title: String,
    nodes: Vec<ConfigNode>,
}

/// Página de una sección (o de la búsqueda); se construye al visitarla por primera vez.
struct SectionPage {
    root: gtk::ScrolledWindow,
    body: gtk::Box,
    rows: Vec<SettingRow>,
    titles: Vec<(String, usize)>,
}

struct Batch {
    total: usize,
    rejected: Vec<String>,
}

struct Inner {
    root: adw::ToastOverlay,
    state: gtk::Stack,
    status: adw::StatusPage,
    split: adw::OverlaySplitView,
    sidebar: gtk::ListBox,
    content: gtk::Stack,
    search: gtk::SearchEntry,
    only_writable: gtk::ToggleButton,
    reload: gtk::Button,
    identity: adw::PreferencesGroup,
    clock: adw::PreferencesGroup,
    drift: adw::ActionRow,
    preset_group: adw::PreferencesGroup,
    save_preset: gtk::Button,

    writes: Writes,
    model: RefCell<String>,
    tree: RefCell<Option<ConfigNode>>,
    pages: RefCell<HashMap<String, SectionPage>>,
    general_rows: RefCell<Vec<SettingRow>>,
    preset_rows: RefCell<Vec<gtk::Widget>>,
    sections: RefCell<Vec<String>>,
    batch: RefCell<Option<Batch>>,
    syncing_clock: Cell<bool>,
}

impl ConfigPage {
    pub fn new() -> Self {
        let inner = Rc::new(Inner::build());
        inner.connect();
        inner.refresh_presets();
        inner.show_state();
        Self(inner)
    }

    pub fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    pub fn set_session(&self, session: Option<Session>) {
        let this = &self.0;
        sync::cancel_reload();
        this.batch.take();
        this.tree.take();
        this.pages.borrow_mut().clear();
        this.sections.borrow_mut().clear();
        this.clear_general_rows();
        this.search.set_text("");
        this.reload.set_sensitive(session.is_some());
        this.syncing_clock.set(false);
        if let Some(session) = &session {
            sync::request_reload(session, Cause::Write);
        }
        this.writes.set_session(session);
        this.show_state();
    }

    pub fn handle_event(&self, event: &Event) {
        let this = &self.0;
        match event {
            Event::Info(info) => {
                this.model.replace(info.model.clone());
                if !info.capabilities.config && this.tree.borrow().is_none() {
                    this.status.set_title("Sin configuración disponible");
                    this.status
                        .set_description(Some("Esta cámara no permite leer sus ajustes por USB."));
                }
            }
            Event::Config(tree) => this.on_config(tree),
            Event::ConfigChanged { .. } => {
                if let Some(session) = this.writes.session() {
                    sync::request_reload(&session, Cause::Camera);
                }
            }
            Event::Failed { action, message } => this.on_failed(action, message),
            Event::Closed { .. } => {
                this.writes.clear();
                this.batch.take();
            }
            _ => {}
        }
    }
}

impl Inner {
    fn build() -> Self {
        let sidebar = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Browse)
            .css_classes(["navigation-sidebar"])
            .build();
        let sidebar_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&sidebar)
            .build();

        let toggle_sidebar = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text("Secciones")
            .visible(false)
            .build();
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Buscar en todos los ajustes")
            .hexpand(true)
            .search_delay(200)
            .build();
        let only_writable = gtk::ToggleButton::builder()
            .icon_name("document-edit-symbolic")
            .tooltip_text("Mostrar solo los ajustes modificables")
            .build();
        let reload = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text("Volver a leer la configuración")
            .sensitive(false)
            .build();
        let bar = gtk::Box::builder()
            .spacing(6)
            .margin_top(12)
            .margin_bottom(6)
            .margin_start(12)
            .margin_end(12)
            .build();
        bar.append(&toggle_sidebar);
        bar.append(&search);
        bar.append(&only_writable);
        bar.append(&reload);
        let bar = adw::Clamp::builder().maximum_size(864).child(&bar).build();

        let content = gtk::Stack::builder()
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(120)
            .build();
        let main = gtk::Box::new(gtk::Orientation::Vertical, 0);
        main.append(&bar);
        main.append(&content);

        let identity = adw::PreferencesGroup::builder()
            .title("Autoría")
            .description("Se graba en los metadatos de cada foto que tomes.")
            .build();
        let clock = adw::PreferencesGroup::builder().title("Reloj").build();
        let drift = adw::ActionRow::builder()
            .title("Sincronizar con este equipo")
            .subtitle("Pone la cámara en la fecha y hora actuales")
            .build();
        clock.add(&drift);
        let save_preset = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("list-add-symbolic")
                    .label("Guardar actual")
                    .build(),
            )
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let preset_group = adw::PreferencesGroup::builder()
            .title("Preajustes")
            .description("Guarda todos los ajustes modificables y recupéralos cuando quieras.")
            .header_suffix(&save_preset)
            .build();
        let general = gtk::Box::new(gtk::Orientation::Vertical, 24);
        general.append(&preset_group);
        general.append(&identity);
        general.append(&clock);
        content.add_named(&scrolled(&general), Some(GENERAL));

        let split = adw::OverlaySplitView::builder()
            .sidebar(&sidebar_scroll)
            .content(&main)
            .min_sidebar_width(200.0)
            .max_sidebar_width(260.0)
            .build();
        split
            .bind_property("show-sidebar", &toggle_sidebar, "active")
            .bidirectional()
            .sync_create()
            .build();
        let bin = adw::BreakpointBin::builder()
            .width_request(320)
            .height_request(240)
            .child(&split)
            .build();
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            680.0,
            adw::LengthUnit::Sp,
        ));
        narrow.add_setters(&[(&split, "collapsed", true)]);
        narrow.add_setters(&[(&toggle_sidebar, "visible", true)]);
        bin.add_breakpoint(narrow);

        let status = adw::StatusPage::new();
        let state = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        let loading = adw::StatusPage::builder()
            .title("Leyendo la configuración")
            .description("Puede tardar unos segundos la primera vez.")
            .paintable(&adw::SpinnerPaintable::new(Some(&state)))
            .build();
        state.add_named(&status, Some("status"));
        state.add_named(&loading, Some("loading"));
        state.add_named(&bin, Some("content"));
        let root = adw::ToastOverlay::new();
        root.set_child(Some(&state));

        Self {
            root,
            state,
            status,
            split,
            sidebar,
            content,
            search,
            only_writable,
            reload,
            identity,
            clock,
            drift,
            preset_group,
            save_preset,
            writes: Writes::default(),
            model: RefCell::default(),
            tree: RefCell::default(),
            pages: RefCell::default(),
            general_rows: RefCell::default(),
            preset_rows: RefCell::default(),
            sections: RefCell::default(),
            batch: RefCell::default(),
            syncing_clock: Cell::default(),
        }
    }

    fn connect(self: &Rc<Self>) {
        let sync_clock = gtk::Button::builder()
            .label("Sincronizar")
            .valign(gtk::Align::Center)
            .build();
        self.drift.add_suffix(&sync_clock);
        self.drift.set_activatable_widget(Some(&sync_clock));
        let weak = Rc::downgrade(self);
        sync_clock.connect_clicked(move |_| {
            let Some(this) = weak.upgrade() else { return };
            if let Some(session) = this.writes.session() {
                session.send(Command::SyncClock);
                this.syncing_clock.set(true);
                sync::request_reload(&session, Cause::Write);
            }
        });
        let weak = Rc::downgrade(self);
        self.reload.connect_clicked(move |button| {
            let Some(this) = weak.upgrade() else { return };
            if let Some(session) = this.writes.session() {
                session.send(Command::LoadConfig);
                // Se vuelve a habilitar al llegar la respuesta; el plazo cubre un fallo.
                button.set_sensitive(false);
                let button = button.clone();
                glib::timeout_add_local_once(Duration::from_secs(8), move || {
                    button.set_sensitive(true);
                });
            }
        });
        let weak = Rc::downgrade(self);
        self.sidebar.connect_row_selected(move |_, row| {
            if let (Some(this), Some(row)) = (weak.upgrade(), row) {
                this.open(&row.widget_name());
            }
        });
        // Aparte de la selección: también debe salir de la búsqueda si la fila ya estaba elegida.
        let weak = Rc::downgrade(self);
        self.sidebar.connect_row_activated(move |_, row| {
            let Some(this) = weak.upgrade() else { return };
            this.search.set_text("");
            this.open(&row.widget_name());
            if this.split.is_collapsed() {
                this.split.set_show_sidebar(false);
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.on_search();
            }
        });
        self.search.connect_stop_search(|entry| entry.set_text(""));
        let weak = Rc::downgrade(self);
        self.only_writable.connect_toggled(move |_| {
            if let Some(this) = weak.upgrade() {
                this.refresh_visible(&HashMap::new());
            }
        });
        let weak = Rc::downgrade(self);
        self.save_preset.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.ask_preset_name();
            }
        });
    }

    fn show_state(&self) {
        let has_tree = self.tree.borrow().is_some();
        let connected = self.writes.is_connected();
        if has_tree {
            self.state.set_visible_child_name("content");
        } else if connected {
            self.state.set_visible_child_name("loading");
        } else {
            self.status.set_icon_name(Some("camera-disabled-symbolic"));
            self.status.set_title("Sin cámara");
            self.status
                .set_description(Some("Conecta una cámara para ver y cambiar sus ajustes."));
            self.state.set_visible_child_name("status");
        }
    }

    fn toast(&self, text: &str) {
        self.root.add_toast(
            adw::Toast::builder()
                .title(text)
                .use_markup(false)
                .timeout(4)
                .build(),
        );
    }

    // --- Datos de la cámara ---

    fn on_config(self: &Rc<Self>, tree: &ConfigNode) {
        self.reload.set_sensitive(self.writes.is_connected());
        sync::config_arrived();
        let verdicts = self.settle(tree);
        self.tree.replace(Some(tree.clone()));
        self.refresh_sidebar(tree);
        self.refresh_general(tree, &verdicts);
        self.refresh_visible(&verdicts);
        self.show_state();
        self.finish_batch();
    }

    fn settle(&self, tree: &ConfigNode) -> HashMap<String, Verdict> {
        let verdicts = self.writes.settle(tree);
        if let Some(batch) = self.batch.borrow_mut().as_mut() {
            batch.rejected.extend(
                verdicts
                    .iter()
                    .filter(|(_, v)| **v == Verdict::Adjusted)
                    .map(|(name, _)| name.clone()),
            );
        }
        verdicts
    }

    fn on_failed(&self, action: &str, message: &str) {
        self.reload.set_sensitive(self.writes.is_connected());
        self.syncing_clock.set(false);
        let names = self
            .writes
            .failed(action, message, self.tree.borrow().as_ref());
        self.fail(&names);
    }

    fn fail(&self, names: &[String]) {
        if names.is_empty() {
            return;
        }
        for name in names {
            self.writes.forget(name);
            self.for_rows(name, |row| {
                row.revert();
                row.set_status(Status::Failed);
            });
        }
        if let Some(batch) = self.batch.borrow_mut().as_mut() {
            batch.rejected.extend_from_slice(names);
        }
        self.finish_batch();
    }

    fn finish_batch(&self) {
        if !self.writes.is_idle() {
            return;
        }
        let Some(batch) = self.batch.take() else {
            return;
        };
        if batch.rejected.is_empty() {
            self.toast(&match batch.total {
                1 => "Preajuste aplicado: 1 cambio".to_string(),
                n => format!("Preajuste aplicado: {n} cambios"),
            });
            return;
        }
        let tree = self.tree.borrow();
        let names: Vec<String> = batch
            .rejected
            .iter()
            .map(|n| {
                tree.as_ref()
                    .and_then(|t| t.find(n))
                    .map_or_else(|| n.clone(), labels::label)
            })
            .collect();
        self.toast(&format!(
            "Se aplicaron {} de {}. Sin aplicar: {}",
            batch.total.saturating_sub(batch.rejected.len()),
            batch.total,
            names.join(", ")
        ));
    }

    // --- Escritura ---

    fn write(self: &Rc<Self>, name: &str, value: ConfigValue, ahead: u32) {
        if !self.writes.is_connected() {
            return;
        }
        let action = self
            .tree
            .borrow()
            .as_ref()
            .and_then(|t| t.find(name))
            .is_some_and(labels::is_action);
        self.writes.send(name, value, !action, ahead);
        if !action {
            self.for_rows(name, |row| row.set_status(Status::Pending));
            sync::watch(self, |this| &this.writes, |this, names| this.fail(names));
            return;
        }
        // La orden ya salió: el control vuelve a su reposo para poder repetirla.
        let (weak, name) = (Rc::downgrade(self), name.to_string());
        glib::timeout_add_local_once(Duration::from_millis(600), move || {
            if let Some(this) = weak.upgrade() {
                this.for_rows(&name, SettingRow::revert);
            }
        });
    }

    fn on_change(self: &Rc<Self>) -> OnChange {
        let weak: Weak<Self> = Rc::downgrade(self);
        Rc::new(move |name, value| {
            if let Some(this) = weak.upgrade() {
                this.write(name, value, 0);
            }
        })
    }

    fn for_rows(&self, name: &str, f: impl Fn(&SettingRow)) {
        let pages = self.pages.borrow();
        let general = self.general_rows.borrow();
        pages
            .values()
            .flat_map(|p| p.rows.iter())
            .chain(general.iter())
            .filter(|r| r.name == name)
            .for_each(f);
    }

    // --- Presentación ---

    fn refresh_sidebar(&self, tree: &ConfigNode) {
        let sections: Vec<&ConfigNode> = children(tree)
            .iter()
            .filter(|n| matches!(n.kind, ConfigKind::Section { .. }))
            .collect();
        let names: Vec<String> = std::iter::once(GENERAL.to_string())
            .chain(sections.iter().map(|n| n.name.clone()))
            .collect();
        if *self.sections.borrow() == names {
            return;
        }
        self.sections.replace(names);
        self.pages.borrow_mut().clear();
        self.sidebar.remove_all();
        self.sidebar
            .append(&sidebar_row(GENERAL, "General", "starred-symbolic", None));
        for node in sections {
            let (title, icon) = labels::section(node);
            self.sidebar
                .append(&sidebar_row(&node.name, &title, icon, Some(count(node))));
        }
        self.sidebar
            .select_row(self.sidebar.row_at_index(0).as_ref());
    }

    fn refresh_general(self: &Rc<Self>, tree: &ConfigNode, verdicts: &HashMap<String, Verdict>) {
        let nodes: Vec<&ConfigNode> = IDENTITY
            .iter()
            .filter_map(|n| tree.find(n))
            .chain(CLOCK.iter().find_map(|n| tree.find(n)))
            .collect();
        let mut rows = self.general_rows.borrow_mut();
        if rows.len() == nodes.len() && rows.iter().zip(&nodes).all(|(r, n)| r.fits(n)) {
            SettingRow::update_all(&rows, &nodes, verdicts);
        } else {
            drop(rows);
            self.clear_general_rows();
            rows = self.general_rows.borrow_mut();
            let on_change = self.on_change();
            *rows = nodes
                .iter()
                .map(|n| SettingRow::new(n, &on_change))
                .collect();
            for row in rows.iter() {
                if CLOCK.contains(&row.name.as_str()) {
                    self.clock.add(&row.widget);
                } else {
                    self.identity.add(&row.widget);
                }
            }
        }
        self.identity
            .set_visible(IDENTITY.iter().any(|n| tree.find(n).is_some()));
        let camera_time = CLOCK.iter().find_map(|n| match tree.find(n)?.kind {
            ConfigKind::Date { value } => Some(value),
            _ => None,
        });
        if let Some(time) = camera_time {
            let drift = time - chrono::Utc::now().timestamp();
            self.drift.set_subtitle(&describe_drift(drift));
            if self.syncing_clock.replace(false) {
                self.toast(if drift.abs() <= 5 {
                    "Reloj de la cámara sincronizado"
                } else {
                    "Se envió la hora, pero la cámara todavía informa otra"
                });
            }
        }
    }

    fn clear_general_rows(&self) {
        for row in self.general_rows.take() {
            for group in [&self.identity, &self.clock] {
                if row.widget.is_ancestor(group) {
                    group.remove(&row.widget);
                }
            }
        }
    }

    fn on_search(self: &Rc<Self>) {
        if self.search.text().trim().is_empty() {
            let name = self
                .sidebar
                .selected_row()
                .map_or_else(|| GENERAL.into(), |r| r.widget_name().to_string());
            self.open(&name);
        } else {
            self.open(SEARCH);
            if let Some(page) = self.pages.borrow().get(SEARCH) {
                page.root.vadjustment().set_value(0.0);
            }
        }
    }

    fn open(self: &Rc<Self>, name: &str) {
        if name != GENERAL {
            let missing = !self.pages.borrow().contains_key(name);
            if missing {
                let body = gtk::Box::new(gtk::Orientation::Vertical, 24);
                let root = scrolled(&body);
                if let Some(old) = self.content.child_by_name(name) {
                    self.content.remove(&old);
                }
                self.content.add_named(&root, Some(name));
                let page = SectionPage {
                    root,
                    body,
                    rows: Vec::new(),
                    titles: Vec::new(),
                };
                self.pages.borrow_mut().insert(name.into(), page);
            }
            self.refresh_page(name, &HashMap::new());
        }
        self.content.set_visible_child_name(name);
    }

    /// Solo la página a la vista; las demás se ponen al día al abrirlas.
    fn refresh_visible(self: &Rc<Self>, verdicts: &HashMap<String, Verdict>) {
        if let Some(name) = self.content.visible_child_name()
            && name != GENERAL
        {
            self.refresh_page(&name, verdicts);
        }
    }

    fn refresh_page(self: &Rc<Self>, name: &str, verdicts: &HashMap<String, Verdict>) {
        let tree = self.tree.borrow();
        let Some(tree) = tree.as_ref() else { return };
        let groups = self.groups(tree, name);
        let titles: Vec<(String, usize)> = groups
            .iter()
            .map(|g| (g.title.clone(), g.nodes.len()))
            .collect();
        let nodes: Vec<&ConfigNode> = groups.iter().flat_map(|g| &g.nodes).collect();
        let mut pages = self.pages.borrow_mut();
        let Some(page) = pages.get_mut(name) else {
            return;
        };
        let reusable = !nodes.is_empty()
            && page.titles == titles
            && page.rows.iter().zip(&nodes).all(|(r, n)| r.fits(n));
        if reusable {
            SettingRow::update_all(&page.rows, &nodes, verdicts);
            return;
        }
        while let Some(child) = page.body.first_child() {
            page.body.remove(&child);
        }
        page.rows.clear();
        page.titles = titles;
        let on_change = self.on_change();
        for group in &groups {
            let list = adw::PreferencesGroup::new();
            list.set_title(&glib::markup_escape_text(&group.title));
            for node in &group.nodes {
                let row = SettingRow::new(node, &on_change);
                if self.writes.is_pending(&row.name) {
                    row.set_status(Status::Pending);
                }
                list.add(&row.widget);
                page.rows.push(row);
            }
            page.body.append(&list);
        }
        if nodes.is_empty() {
            let (icon, title, text) = if name == SEARCH {
                (
                    "system-search-symbolic",
                    "Sin resultados",
                    "Prueba con otra palabra o con la clave técnica del ajuste.",
                )
            } else {
                (
                    "changes-prevent-symbolic",
                    "Nada que modificar aquí",
                    "Todos los ajustes de esta sección son de solo lectura.",
                )
            };
            page.body.append(
                &adw::StatusPage::builder()
                    .icon_name(icon)
                    .title(title)
                    .description(text)
                    .vexpand(true)
                    .build(),
            );
        }
    }

    fn groups(&self, tree: &ConfigNode, name: &str) -> Vec<Group> {
        let writable = self.only_writable.is_active();
        let visible = |n: &ConfigNode| !writable || !n.read_only;
        let mut groups = Vec::new();
        if name != SEARCH {
            if let Some(section) = children(tree).iter().find(|n| n.name == name) {
                collect(section, &labels::section(section).0, &visible, &mut groups);
            }
            return groups;
        }
        let query = labels::fold(self.search.text().trim());
        let words: Vec<&str> = query.split_whitespace().collect();
        let matches = |n: &ConfigNode| {
            let mut text = format!("{} {} {}", n.name, n.label, labels::label(n));
            if let Some(value) = labels::current(n) {
                text.push(' ');
                text.push_str(&labels::value(&value));
            }
            let text = labels::fold(&text);
            visible(n) && words.iter().all(|w| text.contains(w))
        };
        for section in children(tree) {
            collect(section, &labels::section(section).0, &matches, &mut groups);
        }
        let mut left = SEARCH_LIMIT;
        for group in &mut groups {
            group.nodes.truncate(left);
            left -= group.nodes.len();
        }
        groups.retain(|g| !g.nodes.is_empty());
        groups
    }

    // --- Preajustes ---

    fn refresh_presets(self: &Rc<Self>) {
        for row in self.preset_rows.take() {
            self.preset_group.remove(&row);
        }
        let mut rows: Vec<gtk::Widget> = Vec::new();
        for (path, preset) in presets::list(&presets::directory()) {
            let row = adw::ActionRow::builder()
                .title(&preset.name)
                .subtitle(describe_preset(&preset))
                .use_markup(false)
                .build();
            let delete = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text("Eliminar preajuste")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            let restore = gtk::Button::builder()
                .label("Restaurar…")
                .valign(gtk::Align::Center)
                .build();
            row.add_suffix(&delete);
            row.add_suffix(&restore);
            let weak = Rc::downgrade(self);
            let name = preset.name.clone();
            delete.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.confirm_delete(&name, path.clone());
                }
            });
            let weak = Rc::downgrade(self);
            restore.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.preview_restore(&preset);
                }
            });
            rows.push(row.upcast());
        }
        if rows.is_empty() {
            rows.push(
                adw::ActionRow::builder()
                    .title("Todavía no hay preajustes")
                    .subtitle("Deja la cámara a tu gusto y pulsa «Guardar actual»")
                    .css_classes(["dim-label"])
                    .build()
                    .upcast(),
            );
        }
        for row in &rows {
            self.preset_group.add(row);
        }
        self.preset_rows.replace(rows);
    }

    fn ask_preset_name(self: &Rc<Self>) {
        let entry = adw::EntryRow::builder()
            .title("Nombre")
            .activates_default(true)
            .build();
        let hint = gtk::Label::builder()
            .css_classes(["caption", "warning"])
            .wrap(true)
            .label("Ya existe un preajuste con ese nombre: se reemplazará.")
            .visible(false)
            .margin_top(6)
            .build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        list.append(&entry);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
        body.append(&list);
        body.append(&hint);
        let dialog = adw::AlertDialog::builder()
            .heading("Guardar preajuste")
            .body("Se guardarán los ajustes modificables tal como están ahora en la cámara.")
            .extra_child(&body)
            .default_response("save")
            .close_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "Cancelar"), ("save", "Guardar")]);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("save", false);
        let target = dialog.downgrade();
        entry.connect_changed(move |entry| {
            let slug = presets::slug(&entry.text());
            hint.set_visible(
                slug.as_ref()
                    .is_ok_and(|s| presets::directory().join(format!("{s}.toml")).exists()),
            );
            if let Some(dialog) = target.upgrade() {
                dialog.set_response_enabled("save", slug.is_ok());
            }
        });
        let weak = Rc::downgrade(self);
        let name = entry.clone();
        dialog.connect_response(Some("save"), move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.store_preset(&name.text());
            }
        });
        dialog.set_focus(Some(&entry));
        dialog.present(Some(&self.root));
    }

    fn store_preset(self: &Rc<Self>, name: &str) {
        let saved = {
            let tree = self.tree.borrow();
            let Some(tree) = tree.as_ref() else { return };
            let preset = Preset::capture(name, &self.model.borrow(), tree);
            preset
                .save(&presets::directory())
                .map(|_| preset.values.len())
        };
        match saved {
            Ok(n) => self.toast(&format!("Preajuste guardado con {n} ajustes")),
            Err(e) => self.toast(&format!("No se pudo guardar el preajuste: {e:#}")),
        }
        self.refresh_presets();
    }

    fn confirm_delete(self: &Rc<Self>, name: &str, path: std::path::PathBuf) {
        let dialog = adw::AlertDialog::builder()
            .heading("¿Eliminar el preajuste?")
            .body(format!(
                "«{name}» se borrará de este equipo. La cámara no cambia."
            ))
            .close_response("cancel")
            .default_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "Cancelar"), ("delete", "Eliminar")]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("delete"), move |_, _| {
            let Some(this) = weak.upgrade() else { return };
            if let Err(e) = std::fs::remove_file(&path) {
                this.toast(&format!("No se pudo eliminar: {e}"));
            }
            this.refresh_presets();
        });
        dialog.present(Some(&self.root));
    }

    fn preview_restore(self: &Rc<Self>, preset: &Preset) {
        let diff = {
            let tree = self.tree.borrow();
            let Some(tree) = tree.as_ref() else {
                self.toast("Conecta la cámara para restaurar un preajuste");
                return;
            };
            preset.diff(tree)
        };
        let other_model = {
            let model = self.model.borrow();
            !preset.model.is_empty() && !model.is_empty() && preset.model != *model
        };
        let weak = Rc::downgrade(self);
        let dialog = restore::dialog(preset, &diff, other_model, move |values| {
            if let Some(this) = weak.upgrade() {
                this.apply(values);
            }
        });
        dialog.present(Some(&self.root));
    }

    fn apply(self: &Rc<Self>, values: Vec<(String, ConfigValue)>) {
        if !self.writes.is_connected() || values.is_empty() {
            return;
        }
        self.batch.replace(Some(Batch {
            total: values.len(),
            rejected: Vec::new(),
        }));
        let last = values.len() as u32;
        for (name, value) in values {
            self.write(&name, value, last);
        }
    }
}

fn children(node: &ConfigNode) -> &[ConfigNode] {
    match &node.kind {
        ConfigKind::Section { children } => children,
        _ => &[],
    }
}

fn count(node: &ConfigNode) -> usize {
    match &node.kind {
        ConfigKind::Section { children } => children.iter().map(count).sum(),
        _ => 1,
    }
}

/// Aplana una sección en grupos: sus hojas primero y cada subsección con su propio título.
fn collect(
    section: &ConfigNode,
    title: &str,
    keep: &dyn Fn(&ConfigNode) -> bool,
    out: &mut Vec<Group>,
) {
    let (inner, leaves): (Vec<&ConfigNode>, Vec<&ConfigNode>) = children(section)
        .iter()
        .partition(|n| matches!(n.kind, ConfigKind::Section { .. }));
    let nodes: Vec<ConfigNode> = leaves.into_iter().filter(|n| keep(n)).cloned().collect();
    if !nodes.is_empty() {
        out.push(Group {
            title: title.into(),
            nodes,
        });
    }
    for child in inner {
        collect(child, &labels::label(child), keep, out);
    }
}

fn describe_drift(seconds: i64) -> String {
    let abs = seconds.abs();
    if abs <= 2 {
        return "La cámara y este equipo marcan la misma hora".into();
    }
    let amount = match abs {
        3..60 => format!("{abs} s"),
        60..3600 => format!("{} min {} s", abs / 60, abs % 60),
        3600..86400 => format!("{} h {} min", abs / 3600, abs % 3600 / 60),
        _ => format!("{} días", abs / 86400),
    };
    let side = if seconds > 0 {
        "adelantada"
    } else {
        "atrasada"
    };
    format!("La cámara va {side} {amount}")
}

fn describe_preset(preset: &Preset) -> String {
    let mut parts = vec![match preset.values.len() {
        1 => "1 ajuste".to_string(),
        n => format!("{n} ajustes"),
    }];
    if !preset.model.is_empty() {
        parts.push(preset.model.clone());
    }
    if let Ok(date) = chrono::NaiveDateTime::parse_from_str(&preset.created, "%Y-%m-%dT%H:%M:%S") {
        parts.push(date.format("%d/%m/%Y %H:%M").to_string());
    }
    parts.join(" · ")
}

fn sidebar_row(name: &str, title: &str, icon: &str, count: Option<usize>) -> gtk::ListBoxRow {
    let content = gtk::Box::builder()
        .spacing(12)
        .margin_top(9)
        .margin_bottom(9)
        .margin_start(3)
        .margin_end(3)
        .build();
    content.append(&gtk::Image::from_icon_name(icon));
    content.append(
        &gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build(),
    );
    if let Some(count) = count {
        content.append(
            &gtk::Label::builder()
                .label(count.to_string())
                .css_classes(["dim-label", "caption", "numeric"])
                .build(),
        );
    }
    let row = gtk::ListBoxRow::builder().child(&content).build();
    row.set_widget_name(name);
    row
}

fn scrolled(child: &gtk::Box) -> gtk::ScrolledWindow {
    child.set_margin_top(12);
    child.set_margin_bottom(24);
    child.set_margin_start(12);
    child.set_margin_end(12);
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&adw::Clamp::builder().maximum_size(864).child(child).build())
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drift_is_readable() {
        assert_eq!(
            describe_drift(1),
            "La cámara y este equipo marcan la misma hora"
        );
        assert_eq!(describe_drift(-75), "La cámara va atrasada 1 min 15 s");
        assert_eq!(describe_drift(7200), "La cámara va adelantada 2 h 0 min");
        assert_eq!(describe_drift(-864_000), "La cámara va atrasada 10 días");
    }

    #[test]
    fn nested_sections_become_groups() {
        let leaf = |n: &str, ro: bool| ConfigNode {
            name: n.into(),
            label: n.into(),
            read_only: ro,
            kind: ConfigKind::Button,
        };
        let section = |n: &str, children| ConfigNode {
            name: n.into(),
            label: n.into(),
            read_only: false,
            kind: ConfigKind::Section { children },
        };
        let tree = section(
            "a",
            vec![
                section("b", vec![leaf("x", false), leaf("y", true)]),
                leaf("z", true),
            ],
        );
        assert_eq!(count(&tree), 3);
        let mut all = Vec::new();
        collect(&tree, "A", &|_| true, &mut all);
        let titles: Vec<_> = all
            .iter()
            .map(|g| (g.title.as_str(), g.nodes.len()))
            .collect();
        assert_eq!(titles, [("A", 1), ("b", 2)]);
        let mut writable = Vec::new();
        collect(&tree, "A", &|n| !n.read_only, &mut writable);
        assert_eq!(writable.len(), 1);
    }
}
