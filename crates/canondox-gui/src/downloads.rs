//! Página «Descargas»: perfil de destino con vista previa de rutas y, al lado, la cola.
use crate::{
    bus::{Act, Bus},
    dialogs, fmt,
    gallery::display_path,
    queue::Queue,
    store::{Store, free_name},
};
use adw::prelude::*;
use canondox_core::{
    FileEntry, FileId, FileKind,
    download::{Conflict, DownloadOptions},
    settings::Profile,
    template::{self, TOKENS, TemplateContext},
};
use gtk::{gio, glib, pango};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

/// (nombre, plantilla)
const PRESETS: &[(&str, &str)] = &[
    (
        "Una carpeta por día, como EOS Utility",
        "{year}_{month}_{day}/{name}.{ext}",
    ),
    ("Año y fecha", "{year}/{date}/{name}.{ext}"),
    ("Año, mes y día", "{year}/{month}/{day}/{name}.{ext}"),
    ("Una carpeta por sesión", "{session}/{name}.{ext}"),
    ("Fecha y sesión", "{year}/{date} {session}/{name}.{ext}"),
    ("Fecha y tipo de archivo", "{date}/{kind}/{name}.{ext}"),
    (
        "Renombrar con fecha y hora",
        "{date}/{date}_{time}_{name}.{ext}",
    ),
    ("Sesión numerada", "{session}/{session}_{counter:4}.{ext}"),
    ("Igual que en la cámara", "{folder}/{name}.{ext}"),
    ("Todo en una carpeta", "{name}.{ext}"),
];

const CONFLICTS: [(Conflict, &str); 3] = [
    (Conflict::Rename, "Conservar ambos (agrega -1, -2…)"),
    (Conflict::Skip, "Omitir el archivo"),
    (Conflict::Overwrite, "Reemplazar el existente"),
];

const PREVIEW_ROWS: usize = 5;

struct Inner {
    root: gtk::Box,
    options_pane: gtk::Widget,
    switcher: adw::ToggleGroup,
    bus: Bus,
    store: Store,
    queue: Queue,
    /// Los widgets se están rellenando desde los ajustes; no hay que devolverles el eco.
    loading: Cell<bool>,
    narrow: Cell<bool>,
    model: RefCell<String>,
    files: RefCell<Vec<FileEntry>>,
    selected: Cell<bool>,
    preview_turn: Cell<u64>,

    profile: adw::ComboRow,
    destination: adw::ActionRow,
    session: adw::EntryRow,
    template: adw::EntryRow,
    template_error: gtk::Label,
    preview: gtk::Box,
    preview_title: gtk::Label,
    conflict: adw::ComboRow,
    skip: adw::SwitchRow,
    verify: adw::SwitchRow,
    backup: adw::ExpanderRow,
    backup_path: adw::ActionRow,
    delete_after: adw::SwitchRow,
    hook: adw::EntryRow,
    start: gtk::Button,
}

#[derive(Clone)]
pub struct Downloads(Rc<Inner>);

fn suffix_button(icon: &str, tip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tip)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build()
}

impl Downloads {
    pub fn new(bus: Bus, store: Store) -> Self {
        let queue = Queue::new(bus.clone(), store.clone());

        let profile = adw::ComboRow::builder()
            .title("Perfil")
            .subtitle("Guarda destino, plantilla y opciones")
            .build();
        let menu = gio::Menu::new();
        for (label, action) in [
            ("Nuevo perfil…", "descargas.perfil-nuevo"),
            ("Duplicar…", "descargas.perfil-duplicar"),
            ("Cambiar el nombre…", "descargas.perfil-renombrar"),
            ("Eliminar…", "descargas.perfil-eliminar"),
        ] {
            menu.append(Some(label), Some(action));
        }
        profile.add_suffix(
            &gtk::MenuButton::builder()
                .icon_name("view-more-symbolic")
                .tooltip_text("Administrar perfiles")
                .menu_model(&menu)
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build(),
        );
        let profiles = adw::PreferencesGroup::new();
        profiles.add(&profile);

        let destination = adw::ActionRow::builder()
            .title("Carpeta de destino")
            .css_classes(["property"])
            .subtitle_lines(1)
            .build();
        destination.add_prefix(&gtk::Image::from_icon_name("folder-symbolic"));
        let open_button = suffix_button("folder-open-symbolic", "Abrir la carpeta");
        let choose_button = suffix_button("document-edit-symbolic", "Elegir otra carpeta");
        destination.add_suffix(&open_button);
        destination.add_suffix(&choose_button);
        destination.set_activatable_widget(Some(&choose_button));
        let session = adw::EntryRow::builder()
            .title("Nombre de la sesión, p. ej. Boda de Ana")
            .build();
        let place = adw::PreferencesGroup::builder().title("Destino").build();
        place.add(&destination);
        place.add(&session);

        let template = adw::EntryRow::builder().title("Plantilla de ruta").build();
        let presets = gio::Menu::new();
        for (label, value) in PRESETS {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(
                Some("descargas.plantilla"),
                Some(&value.to_variant()),
            );
            presets.append_item(&item);
        }
        template.add_suffix(
            &gtk::MenuButton::builder()
                .label("Modelos")
                .tooltip_text("Plantillas listas para usar")
                .menu_model(&presets)
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build(),
        );
        let template_error = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["error", "caption"])
            .margin_top(6)
            .margin_start(12)
            .visible(false)
            .build();
        let chips = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .margin_top(10)
            .build();
        for (token, description) in TOKENS {
            let text = if *token == "counter" {
                "{counter:4}".to_owned()
            } else {
                format!("{{{token}}}")
            };
            let chip = gtk::Button::builder()
                .label(chip_label(token))
                .tooltip_text(format!("{description}\nInserta {text}"))
                .css_classes(["ficha"])
                // El cursor del campo debe seguir donde el usuario lo dejó.
                .focus_on_click(false)
                .build();
            let entry = template.clone();
            chip.connect_clicked(move |_| {
                let mut at = entry.position();
                if at < 0 {
                    at = entry.text_length() as i32;
                }
                entry.insert_text(&text, &mut at);
                entry.set_position(at);
            });
            chips.append(&chip);
        }
        let preview_title = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["caption-heading", "dim-label"])
            .margin_top(16)
            .margin_bottom(6)
            .build();
        let preview = gtk::Box::new(gtk::Orientation::Vertical, 4);
        preview.add_css_class("rutas");
        let organize = adw::PreferencesGroup::builder()
            .title("Organización")
            .description("Combina campos para crear carpetas y nombres.")
            .build();
        organize.add(&template);
        organize.add(&template_error);
        organize.add(&chips);
        organize.add(&preview_title);
        organize.add(&preview);

        let conflict = adw::ComboRow::builder()
            .title("Si el archivo ya existe")
            .model(&gtk::StringList::new(&CONFLICTS.map(|c| c.1)))
            .build();
        let skip = adw::SwitchRow::builder()
            .title("Omitir lo ya descargado")
            .subtitle("Según el historial, si la copia sigue en su lugar")
            .build();
        let verify = adw::SwitchRow::builder()
            .title("Verificar cada copia")
            .subtitle("Relee el archivo y compara su huella")
            .build();
        let copy = adw::PreferencesGroup::builder().title("Al copiar").build();
        copy.add(&conflict);
        copy.add(&skip);
        copy.add(&verify);

        let backup = adw::ExpanderRow::builder()
            .title("Copia de respaldo")
            .subtitle("Guarda cada archivo también en otra carpeta")
            .show_enable_switch(true)
            .build();
        let backup_path = adw::ActionRow::builder()
            .title("Carpeta de respaldo")
            .css_classes(["property"])
            .subtitle_lines(1)
            .build();
        let backup_button =
            suffix_button("document-edit-symbolic", "Elegir la carpeta de respaldo");
        backup_path.add_suffix(&backup_button);
        backup_path.set_activatable_widget(Some(&backup_button));
        backup.add_row(&backup_path);
        let hook = adw::EntryRow::builder()
            .title("Ejecutar un programa por cada archivo")
            .tooltip_text("Recibe la ruta del archivo como último argumento")
            .build();
        let delete_after = adw::SwitchRow::builder()
            .title("Eliminar de la cámara al terminar")
            .subtitle("Solo después de verificar todas las copias")
            .build();
        delete_after.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
        let after = adw::PreferencesGroup::builder()
            .title("Después de copiar")
            .build();
        after.add(&backup);
        after.add(&hook);
        after.add(&delete_after);

        let form = gtk::Box::new(gtk::Orientation::Vertical, 24);
        form.add_css_class("formulario");
        for group in [&profiles, &place, &organize, &copy, &after] {
            form.append(group);
        }
        let start = gtk::Button::builder()
            .css_classes(["suggested-action", "pill"])
            .halign(gtk::Align::Center)
            .build();
        let pane = adw::ToolbarView::builder()
            .content(
                &gtk::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .vexpand(true)
                    .child(
                        &adw::Clamp::builder()
                            .maximum_size(620)
                            .tightening_threshold(420)
                            .child(&form)
                            .build(),
                    )
                    .build(),
            )
            .bottom_bar_style(adw::ToolbarStyle::Raised)
            .build();
        let start_bar = gtk::Box::builder()
            .halign(gtk::Align::Center)
            .css_classes(["toolbar"])
            .build();
        start_bar.append(&start);
        pane.add_bottom_bar(&start_bar);
        pane.set_hexpand(true);

        let switcher = adw::ToggleGroup::builder()
            .halign(gtk::Align::Center)
            .margin_top(6)
            .margin_bottom(6)
            .visible(false)
            .build();
        for (name, label) in [("opciones", "Opciones"), ("cola", "Cola")] {
            switcher.add(adw::Toggle::builder().name(name).label(label).build());
        }
        switcher.set_active_name(Some("opciones"));
        let columns = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        columns.set_vexpand(true);
        columns.set_homogeneous(true);
        columns.append(&pane);
        queue.widget().add_css_class("panel-cola");
        columns.append(queue.widget());
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&switcher);
        root.append(&columns);

        let this = Self(Rc::new(Inner {
            root,
            options_pane: pane.upcast(),
            switcher,
            bus,
            store,
            queue,
            loading: Cell::new(false),
            narrow: Cell::new(false),
            model: RefCell::new("Canon EOS".into()),
            files: RefCell::default(),
            selected: Cell::new(false),
            preview_turn: Cell::new(0),
            profile,
            destination,
            session,
            template,
            template_error,
            preview,
            preview_title,
            conflict,
            skip,
            verify,
            backup,
            backup_path,
            delete_after,
            hook,
            start,
        }));
        this.setup_actions();
        this.setup_signals(&open_button, &choose_button, &backup_button);
        this.load();
        this.set_files(Vec::new(), false);
        this
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.0.root
    }
    pub fn queue(&self) -> &Queue {
        &self.0.queue
    }
    pub fn set_model(&self, model: &str) {
        self.0.model.replace(model.into());
        self.update_preview();
    }

    /// En pantallas estrechas se ve un panel a la vez.
    pub fn set_narrow(&self, narrow: bool) {
        self.0.narrow.set(narrow);
        self.sync_panes();
    }
    pub fn show_queue(&self) {
        self.0.switcher.set_active_name(Some("cola"));
    }
    fn sync_panes(&self) {
        let narrow = self.0.narrow.get();
        let queue = self.0.switcher.active_name().as_deref() == Some("cola");
        self.0.switcher.set_visible(narrow);
        self.0.options_pane.set_visible(!narrow || !queue);
        self.0.queue.widget().set_visible(!narrow || queue);
    }

    /// Archivos sobre los que se muestra la vista previa y que descargará el botón.
    pub fn set_files(&self, files: Vec<FileEntry>, selected: bool) {
        self.0.start.set_sensitive(!files.is_empty());
        let bytes: u64 = files.iter().map(|f| f.size).sum();
        self.0.start.set_label(&if files.is_empty() {
            "Nada que descargar".to_owned()
        } else if selected {
            format!(
                "Descargar {} · {}",
                fmt::files(files.len()),
                fmt::size(bytes)
            )
        } else {
            format!(
                "Descargar lo nuevo · {} · {}",
                fmt::files(files.len()),
                fmt::size(bytes)
            )
        });
        self.0.selected.set(selected);
        self.0.files.replace(files);
        self.update_preview();
    }

    fn setup_actions(&self) {
        let group = gio::SimpleActionGroup::new();
        let add = |name: &str, run: fn(&Downloads)| {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(&self.0);
            action.connect_activate(move |_, _| {
                if let Some(inner) = weak.upgrade() {
                    run(&Downloads(inner));
                }
            });
            group.add_action(&action);
        };
        add("perfil-nuevo", |d| {
            d.add_profile("Nuevo perfil", "Crear", DownloadOptions::default(), "")
        });
        add("perfil-duplicar", |d| {
            let active = d.0.store.settings().active().clone();
            d.add_profile(
                "Duplicar el perfil",
                "Duplicar",
                active.options,
                &active.name,
            );
        });
        add("perfil-renombrar", Self::rename_profile);
        add("perfil-eliminar", Self::remove_profile);
        let preset = gio::SimpleAction::new("plantilla", Some(glib::VariantTy::STRING));
        let entry = self.0.template.clone();
        preset.connect_activate(move |_, value| {
            if let Some(value) = value.and_then(|v| v.str()) {
                entry.set_text(value);
            }
        });
        group.add_action(&preset);
        self.0.root.insert_action_group("descargas", Some(&group));
    }

    fn name_is_free(&self) -> impl Fn(&str) -> bool + 'static {
        let store = self.0.store.clone();
        move |name| !name.is_empty() && !store.settings().profiles.iter().any(|p| p.name == name)
    }

    fn add_profile(&self, heading: &str, accept: &str, options: DownloadOptions, base: &str) {
        let store = self.0.store.clone();
        let initial = if base.is_empty() {
            String::new()
        } else {
            free_name(&store.settings().profiles, base)
        };
        dialogs::ask_text(
            &self.0.root,
            heading,
            "Nombre del perfil",
            &initial,
            accept,
            self.name_is_free(),
            move |name| {
                store.update(|s| {
                    s.active_profile = name.clone();
                    s.profiles.push(Profile { name, options });
                });
            },
        );
    }

    fn rename_profile(&self) {
        let store = self.0.store.clone();
        let old = store.settings().active().name.clone();
        dialogs::ask_text(
            &self.0.root,
            "Cambiar el nombre del perfil",
            "Nombre del perfil",
            &old.clone(),
            "Guardar",
            self.name_is_free(),
            move |name| {
                store.update(|s| {
                    if let Some(profile) = s.profiles.iter_mut().find(|p| p.name == old) {
                        profile.name.clone_from(&name);
                        s.active_profile = name;
                    }
                });
            },
        );
    }

    fn remove_profile(&self) {
        let store = self.0.store.clone();
        let settings = store.settings();
        if settings.profiles.len() < 2 {
            self.0
                .bus
                .toast("Es el único perfil; crea otro antes de eliminarlo");
            return;
        }
        let name = settings.active().name.clone();
        dialogs::confirm_destructive(
            &self.0.root,
            &format!("¿Eliminar el perfil «{name}»?"),
            "Se pierden su plantilla y sus opciones. Las fotos ya descargadas no se tocan.",
            "Eliminar",
            move || {
                store.update(|s| {
                    s.profiles.retain(|p| p.name != name);
                    if let Some(first) = s.profiles.first() {
                        s.active_profile = first.name.clone();
                    }
                });
            },
        );
    }

    fn setup_signals(&self, open: &gtk::Button, choose: &gtk::Button, backup: &gtk::Button) {
        let inner = &self.0;
        let weak = Rc::downgrade(inner);
        inner.store.subscribe(move |_| {
            if let Some(inner) = weak.upgrade() {
                Downloads(inner).load();
            }
        });
        let weak = Rc::downgrade(inner);
        inner.switcher.connect_active_name_notify(move |_| {
            if let Some(inner) = weak.upgrade() {
                Downloads(inner).sync_panes();
            }
        });
        // `edit` solo corre con cambios del usuario.
        let edit = |change: Rc<dyn Fn(&Inner)>| {
            let weak = Rc::downgrade(inner);
            move || {
                if let Some(inner) = weak.upgrade()
                    && !inner.loading.get()
                {
                    change(&inner);
                }
            }
        };
        let f = edit(Rc::new(|i| {
            let at = i.profile.selected() as usize;
            i.store.update(|s| {
                if let Some(profile) = s.profiles.get(at) {
                    s.active_profile = profile.name.clone();
                }
            });
        }));
        inner.profile.connect_selected_notify(move |_| f());
        let f = edit(Rc::new(|i| {
            let text = i.session.text().to_string();
            i.store.update_options(|o| o.session = text);
        }));
        inner.session.connect_changed(move |_| f());
        let f = edit(Rc::new(|i| {
            let text = i.template.text().trim().to_owned();
            // Una plantilla a medio escribir no debe quedar guardada ni usarse al descargar.
            if show_template_error(i, &text) {
                i.store.update_options(|o| o.template = text);
            }
        }));
        inner.template.connect_changed(move |_| f());
        let f = edit(Rc::new(|i| {
            if let Some((conflict, _)) = CONFLICTS.get(i.conflict.selected() as usize) {
                i.store.update_options(|o| o.conflict = *conflict);
            }
        }));
        inner.conflict.connect_selected_notify(move |_| f());
        let f = edit(Rc::new(|i| {
            let on = i.skip.is_active();
            i.store.update_options(|o| o.skip_downloaded = on);
        }));
        inner.skip.connect_active_notify(move |_| f());
        let f = edit(Rc::new(|i| {
            let on = i.verify.is_active();
            i.store.update_options(|o| o.verify = on);
        }));
        inner.verify.connect_active_notify(move |_| f());
        let f = edit(Rc::new(|i| {
            let text = i.hook.text().to_string();
            match parse_hook(&text) {
                Ok(hook) => {
                    i.hook.remove_css_class("error");
                    i.store.update_options(|o| o.hook = hook);
                }
                Err(()) => i.hook.add_css_class("error"),
            }
        }));
        inner.hook.connect_changed(move |_| f());

        let weak = Rc::downgrade(inner);
        inner.backup.connect_enable_expansion_notify(move |row| {
            let Some(inner) = weak.upgrade().filter(|i| !i.loading.get()) else {
                return;
            };
            if !row.enables_expansion() {
                inner.store.update_options(|o| o.backup = None);
            } else if inner.store.options().backup.is_none() {
                Downloads(inner).choose_backup();
            }
        });
        let weak = Rc::downgrade(inner);
        backup.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                Downloads(inner).choose_backup();
            }
        });
        let weak = Rc::downgrade(inner);
        inner.delete_after.connect_active_notify(move |row| {
            let Some(inner) = weak.upgrade().filter(|i| !i.loading.get()) else {
                return;
            };
            if !row.is_active() {
                inner.store.update_options(|o| o.delete_after = false);
                return;
            }
            // Se apaga hasta que el usuario confirme.
            inner.loading.set(true);
            row.set_active(false);
            inner.loading.set(false);
            let store = inner.store.clone();
            dialogs::confirm_destructive(
                &inner.root,
                "¿Eliminar de la cámara tras cada descarga?",
                "Cada archivo se borrará de la tarjeta cuando sus copias estén verificadas. \
                 No se puede deshacer, y quedará activado en este perfil.",
                "Activar",
                move || store.update_options(|o| o.delete_after = true),
            );
        });

        let weak = Rc::downgrade(inner);
        open.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                let path = inner.store.options().destination;
                inner.bus.send(Act::OpenPath(path));
            }
        });
        let weak = Rc::downgrade(inner);
        choose.connect_clicked(move |button| {
            let Some(inner) = weak.upgrade() else { return };
            let store = inner.store.clone();
            let current = store.options().destination;
            choose_folder(button, "Carpeta de destino", Some(current), move |path| {
                if let Some(path) = path {
                    store.update_options(|o| o.destination = path);
                }
            });
        });
        let weak = Rc::downgrade(inner);
        inner.start.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                let files = inner.files.borrow().clone();
                inner.bus.send(Act::Download {
                    files,
                    options: None,
                });
            }
        });
    }

    fn choose_backup(&self) {
        let store = self.0.store.clone();
        let current = store.options().backup;
        let this = self.clone();
        choose_folder(&self.0.root, "Carpeta de respaldo", current, move |path| {
            if let Some(path) = path {
                store.update_options(|o| o.backup = Some(path));
            }
            // Si canceló, el interruptor vuelve a reflejar lo guardado.
            this.load();
        });
    }

    /// Lleva los ajustes guardados a los widgets.
    fn load(&self) {
        let inner = &self.0;
        let settings = inner.store.settings();
        let active = settings.active();
        let o = &active.options;
        inner.loading.set(true);
        let names: Vec<&str> = settings.profiles.iter().map(|p| p.name.as_str()).collect();
        let shown: Vec<String> = inner
            .profile
            .model()
            .map(|m| strings(&m))
            .unwrap_or_default();
        if shown != names {
            inner.profile.set_model(Some(&gtk::StringList::new(&names)));
        }
        if let Some(at) = names.iter().position(|n| *n == active.name) {
            inner.profile.set_selected(at as u32);
        }
        inner
            .destination
            .set_subtitle(&glib::markup_escape_text(&display_path(&o.destination)));
        set_text(&inner.session, &o.session);
        if inner.template.text().trim() != o.template {
            inner.template.set_text(&o.template);
        }
        show_template_error(inner, &o.template);
        if let Some(at) = CONFLICTS.iter().position(|c| c.0 == o.conflict) {
            inner.conflict.set_selected(at as u32);
        }
        inner.skip.set_active(o.skip_downloaded);
        inner.verify.set_active(o.verify);
        inner.backup.set_enable_expansion(o.backup.is_some());
        inner.backup_path.set_subtitle(&glib::markup_escape_text(
            &o.backup
                .as_deref()
                .map_or("Sin elegir".into(), display_path),
        ));
        inner.delete_after.set_active(o.delete_after);
        if o.delete_after {
            inner.delete_after.add_css_class("peligro");
        } else {
            inner.delete_after.remove_css_class("peligro");
        }
        if parse_hook(&inner.hook.text()) != Ok(o.hook.clone()) {
            set_text(&inner.hook, &hook_text(o.hook.as_deref()));
            inner.hook.remove_css_class("error");
        }
        inner.loading.set(false);
        self.update_preview();
    }

    /// Calcula las rutas en otro hilo; solo se muestra el último pedido.
    fn update_preview(&self) {
        let turn = self.0.preview_turn.get() + 1;
        self.0.preview_turn.set(turn);
        let weak = Rc::downgrade(&self.0);
        glib::spawn_future_local(async move {
            glib::timeout_future(Duration::from_millis(60)).await;
            let Some(inner) = weak.upgrade().filter(|i| i.preview_turn.get() == turn) else {
                return;
            };
            let options = inner.store.options();
            let (total, sample) = {
                let files = inner.files.borrow();
                let sample = files.iter().take(PREVIEW_ROWS).cloned().collect();
                (files.len(), sample)
            };
            let sample: Vec<FileEntry> = if total == 0 { example_files() } else { sample };
            let model = inner.model.borrow().clone();
            drop(inner);
            let rows = gio::spawn_blocking(move || preview_paths(&options, &sample, &model)).await;
            let Some(inner) = weak.upgrade().filter(|i| i.preview_turn.get() == turn) else {
                return;
            };
            if let Ok(rows) = rows {
                Downloads(inner).show_preview(&rows, total);
            }
        });
    }

    fn show_preview(&self, rows: &[(String, Result<PathBuf, String>)], total: usize) {
        let inner = &self.0;
        inner.preview_title.set_label(&match total {
            0 => "Así quedarían, por ejemplo".to_owned(),
            _ if inner.selected.get() => {
                format!("Así quedará la selección ({})", fmt::count(total))
            }
            _ => format!("Así quedará lo nuevo ({})", fmt::count(total)),
        });
        while let Some(child) = inner.preview.first_child() {
            inner.preview.remove(&child);
        }
        for (name, path) in rows {
            let line = gtk::Label::builder()
                .xalign(0.0)
                .use_markup(true)
                .ellipsize(pango::EllipsizeMode::Start)
                .css_classes(["monospace", "caption"])
                .build();
            match path {
                Ok(path) => {
                    line.set_markup(&path_markup(path));
                    line.set_tooltip_text(Some(&format!("{name} → {}", path.display())));
                }
                Err(e) => {
                    line.set_text(&format!("{name}: {e}"));
                    line.add_css_class("error");
                }
            }
            inner.preview.append(&line);
        }
        if total > rows.len() {
            inner.preview.append(
                &gtk::Label::builder()
                    .xalign(0.0)
                    .label(format!("y {} más", fmt::count(total - rows.len())))
                    .css_classes(["caption", "dim-label"])
                    .build(),
            );
        }
    }
}

fn chip_label(token: &str) -> &'static str {
    match token {
        "year" => "Año",
        "month" => "Mes",
        "day" => "Día",
        "hour" => "Hora",
        "minute" => "Minuto",
        "second" => "Segundo",
        "date" => "Fecha",
        "time" => "Hora HHMMSS",
        "model" => "Cámara",
        "folder" => "Carpeta",
        "name" => "Nombre",
        "ext" => "Extensión",
        "kind" => "Tipo",
        "session" => "Sesión",
        "counter" => "Contador",
        _ => "Otro",
    }
}

/// Carpeta atenuada y nombre de archivo destacado.
fn path_markup(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let folder = path.parent().map(display_path).unwrap_or_default();
    format!(
        "<span alpha=\"60%\">{}/</span><b>{}</b>",
        glib::markup_escape_text(folder.trim_end_matches('/')),
        glib::markup_escape_text(&name)
    )
}

fn show_template_error(inner: &Inner, text: &str) -> bool {
    let error = template::validate(text).err();
    inner.template_error.set_visible(error.is_some());
    if let Some(e) = &error {
        inner.template_error.set_label(&e.to_string());
        inner.template.add_css_class("error");
    } else {
        inner.template.remove_css_class("error");
    }
    error.is_none()
}

fn set_text(entry: &adw::EntryRow, text: &str) {
    if entry.text() != text {
        entry.set_text(text);
    }
}

fn parse_hook(text: &str) -> Result<Option<Vec<String>>, ()> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let words = glib::shell_parse_argv(text).map_err(|_| ())?;
    Ok(Some(
        words
            .iter()
            .map(|w| w.to_string_lossy().into_owned())
            .collect(),
    ))
}

fn hook_text(hook: Option<&[String]>) -> String {
    hook.unwrap_or_default()
        .iter()
        .map(|word| {
            let plain = !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_alphanumeric() || "/._-+=:,@%~".contains(c));
            if plain {
                word.clone()
            } else {
                glib::shell_quote(word).to_string_lossy().into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn preview_paths(
    options: &DownloadOptions,
    files: &[FileEntry],
    model: &str,
) -> Vec<(String, Result<PathBuf, String>)> {
    files
        .iter()
        .enumerate()
        .map(|(i, file)| {
            let context = TemplateContext {
                model: model.to_owned(),
                session: options.session.clone(),
                counter: i as u64 + 1,
            };
            let path = template::render(&options.template, file, &context)
                .map(|p| options.destination.join(p))
                .map_err(|e| e.to_string());
            (file.id.name.clone(), path)
        })
        .collect()
}

fn example_files() -> Vec<FileEntry> {
    ["IMG_0001.JPG", "IMG_0001.CR3", "MVI_0002.MP4"]
        .into_iter()
        .map(|name| FileEntry {
            id: FileId {
                folder: "/store_00020001/DCIM/100CANON".into(),
                name: name.into(),
            },
            kind: FileKind::from_name(name),
            size: 0,
            modified: Some(chrono::Local::now().naive_local()),
            width: None,
            height: None,
        })
        .collect()
}

/// Diálogo de carpeta; `run` recibe `None` si se cancela.
/// Textos de una lista desplegable. El modelo declara sus elementos como GObject, y pedirle otro
/// tipo a `iter` termina el programa.
fn strings(model: &gio::ListModel) -> Vec<String> {
    model
        .iter::<glib::Object>()
        .filter_map(|o| o.ok().and_downcast::<gtk::StringObject>())
        .map(|s| s.string().to_string())
        .collect()
}

pub fn choose_folder(
    parent: &impl IsA<gtk::Widget>,
    title: &str,
    current: Option<PathBuf>,
    run: impl FnOnce(Option<PathBuf>) + 'static,
) {
    let dialog = gtk::FileDialog::builder()
        .title(title)
        .accept_label("Elegir")
        .build();
    // La carpeta configurada puede no existir todavía.
    if let Some(folder) = current
        .as_deref()
        .and_then(|p| p.ancestors().find(|a| a.is_dir()))
    {
        dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
    }
    let window = parent.root().and_downcast::<gtk::Window>();
    glib::spawn_future_local(async move {
        let chosen = dialog.select_folder_future(window.as_ref()).await;
        run(chosen.ok().and_then(|f| f.path()));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hooks_round_trip() {
        assert_eq!(parse_hook("  "), Ok(None));
        assert_eq!(parse_hook("sin 'cerrar"), Err(()));
        let words = vec![
            "/usr/bin/convertir".into(),
            "con espacios".into(),
            "-q".into(),
        ];
        let text = hook_text(Some(&words));
        assert_eq!(parse_hook(&text), Ok(Some(words)));
    }

    #[test]
    fn markup_is_escaped() {
        let text = path_markup(Path::new("/a & b/<c>.jpg"));
        assert!(text.contains("/a &amp; b/"));
        assert!(text.contains("&lt;c&gt;.jpg"));
    }

    #[test]
    fn every_token_has_a_chip() {
        for (token, _) in TOKENS {
            assert_ne!(chip_label(token), "Otro", "{token}");
        }
    }
}
