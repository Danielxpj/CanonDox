//! Galería: archivos de la cámara con filtros, selección y acciones.
use crate::{
    bus::{Act, Bus},
    dialogs, fmt,
    item::{PhotoItem, pair_key},
    query::{Facts, KindFilter, Place, Query, SortKey, compare},
    store::Store,
    thumbs::Thumbs,
    tile::Tile,
};
use adw::prelude::*;
use canondox_core::{
    Capabilities, FileEntry, FileId, FileKind, StorageInfo,
    history::History,
    session::{Command, Event, Session},
};
use chrono::NaiveDate;
use gtk::{gdk, gio, glib};
use std::{
    cell::{Cell, RefCell},
    cmp::Ordering,
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

const SIZES: std::ops::RangeInclusive<i32> = 90..=360;

pub struct Inner {
    root: adw::OverlaySplitView,
    bus: Bus,
    store: Store,
    thumbs: Thumbs,
    session: RefCell<Option<Session>>,
    capabilities: RefCell<Capabilities>,
    camera_ids: RefCell<Vec<String>>,

    files: gio::ListStore,
    by_id: RefCell<HashMap<FileId, PhotoItem>>,
    pairs: RefCell<HashMap<(String, String), Vec<PhotoItem>>>,
    /// Lotes recibidos que aún no pasan al modelo; insertar de a muchos evita reordenar cien veces.
    incoming: RefCell<Vec<PhotoItem>>,
    flush_pending: Cell<bool>,
    refresh_pending: Cell<bool>,
    listing: Cell<bool>,
    /// Motivo por el que la última lectura de la tarjeta quedó incompleta.
    list_error: RefCell<Option<String>>,
    /// Lo que estaba seleccionado antes de volver a leer la lista.
    remembered: RefCell<HashSet<FileId>>,
    /// Hay una consulta al historial en marcha.
    checking: Cell<bool>,
    /// El usuario ya se movió por la lista; hasta entonces se mantiene arriba mientras carga.
    touched: Cell<bool>,
    roots: RefCell<Vec<String>>,
    /// Carpetas creadas aquí que siguen vacías, y por eso no aparecen en la lista de archivos.
    made: RefCell<Vec<String>>,

    query: Rc<RefCell<Query>>,
    sort: Rc<Cell<(SortKey, bool)>>,
    filter: gtk::CustomFilter,
    sorter: gtk::CustomSorter,
    selection: gtk::MultiSelection,
    tiles: Rc<RefCell<HashMap<FileId, glib::WeakRef<Tile>>>>,
    all_tiles: RefCell<Vec<glib::WeakRef<Tile>>>,
    size: Rc<Cell<i32>>,

    stack: gtk::Stack,
    grid: gtk::GridView,
    empty: adw::StatusPage,
    clear_filters: gtk::Button,
    retry: gtk::Button,
    day_pill: gtk::Label,
    pill_timer: RefCell<Option<glib::SourceId>>,
    places: gtk::ListBox,
    place_rows: RefCell<Vec<Place>>,
    /// Título de sección que precede a cada fila del panel lateral.
    place_titles: RefCell<Vec<Option<&'static str>>>,
    syncing_places: Cell<bool>,
    search_bar: gtk::SearchBar,
    search: gtk::SearchEntry,
    kinds: adw::ToggleGroup,
    only_new: gtk::ToggleButton,
    size_scale: gtk::Scale,
    status: gtk::Label,
    spinner: adw::Spinner,
    destination: gtk::Label,
    wide_only: [gtk::Widget; 2],
    download: adw::SplitButton,
    delete: gtk::Button,
    clear: gtk::Button,
    actions: gio::SimpleActionGroup,
}

#[derive(Clone)]
pub struct Gallery(Rc<Inner>);

fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tip)
        .css_classes(["flat"])
        .build()
}

fn menu_button(icon: &str, tip: &str, menu: &gio::Menu) -> gtk::MenuButton {
    gtk::MenuButton::builder()
        .icon_name(icon)
        .tooltip_text(tip)
        .menu_model(menu)
        .css_classes(["flat"])
        .build()
}

/// Título opcional y pares (etiqueta, acción).
type MenuSection<'a> = (Option<&'a str>, &'a [(&'a str, &'a str)]);

fn menu(sections: &[MenuSection]) -> gio::Menu {
    let menu = gio::Menu::new();
    for (title, items) in sections {
        let section = gio::Menu::new();
        for (label, action) in *items {
            section.append(Some(label), Some(action));
        }
        menu.append_section(*title, &section);
    }
    menu
}

impl Gallery {
    pub fn new(bus: Bus, store: Store, thumbs: Thumbs) -> Self {
        let ui = store.ui();
        let query = Rc::new(RefCell::new(Query {
            group_pairs: ui.group_pairs,
            ..Query::default()
        }));
        let sort = Rc::new(Cell::new((SortKey::Date, ui.newest_first)));
        let files = gio::ListStore::new::<PhotoItem>();

        let q = query.clone();
        let filter = gtk::CustomFilter::new(move |object| {
            object.downcast_ref::<PhotoItem>().is_some_and(|item| {
                let facts = Facts {
                    downloaded: item.downloaded(),
                    sibling_downloaded: item.sibling().map(|s| s.downloaded()),
                };
                let today = || chrono::Local::now().date_naive();
                q.borrow().matches(item.entry(), facts, today)
            })
        });
        let s = sort.clone();
        let sorter = gtk::CustomSorter::new(move |a, b| {
            let (key, descending) = s.get();
            match (a.downcast_ref::<PhotoItem>(), b.downcast_ref::<PhotoItem>()) {
                (Some(a), Some(b)) => compare(a.entry(), b.entry(), key, descending).into(),
                _ => Ordering::Equal.into(),
            }
        });
        let filtered = gtk::FilterListModel::new(Some(files.clone()), Some(filter.clone()));
        let sorted = gtk::SortListModel::new(Some(filtered), Some(sorter.clone()));
        let selection = gtk::MultiSelection::new(Some(sorted));

        let grid = gtk::GridView::builder()
            .model(&selection)
            .min_columns(1)
            .max_columns(24)
            .enable_rubberband(true)
            .css_classes(["galeria"])
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .child(&grid)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let day_pill = gtk::Label::builder()
            .css_classes(["osd", "pildora-dia"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Start)
            .margin_top(10)
            .can_target(false)
            .visible(false)
            .build();
        let overlay = gtk::Overlay::builder().child(&scroller).build();
        overlay.add_overlay(&day_pill);

        let clear_filters = gtk::Button::builder()
            .label("Quitar filtros")
            .halign(gtk::Align::Center)
            .css_classes(["pill"])
            .build();
        let retry = gtk::Button::builder()
            .label("Reintentar")
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build();
        let empty_buttons = gtk::Box::new(gtk::Orientation::Vertical, 12);
        empty_buttons.append(&retry);
        empty_buttons.append(&clear_filters);
        let empty = adw::StatusPage::builder().child(&empty_buttons).build();
        let loading = adw::StatusPage::builder()
            .title("Leyendo la tarjeta")
            .description("Las fotos aparecen a medida que la cámara las informa.")
            .paintable(&adw::SpinnerPaintable::new(None::<&gtk::Widget>))
            .build();
        if let Some(paintable) = loading.paintable().and_downcast::<adw::SpinnerPaintable>() {
            paintable.set_widget(Some(&loading));
        }
        let stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(120)
            .build();
        stack.add_named(&loading, Some("cargando"));
        stack.add_named(&empty, Some("vacio"));
        stack.add_named(&overlay, Some("fotos"));

        // Barra de filtros.
        let sidebar_button = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text("Panel lateral (F9)")
            .css_classes(["flat"])
            .build();
        let kinds = adw::ToggleGroup::builder().css_classes(["flat"]).build();
        for (name, label, tip) in [
            ("todo", "Todo", "Todos los tipos"),
            ("fotos", "Fotos", "JPEG y HEIF"),
            ("raw", "RAW", "CR3, CR2 y otros RAW"),
            ("video", "Video", "MP4, MOV y otros videos"),
        ] {
            kinds.add(
                adw::Toggle::builder()
                    .name(name)
                    .label(label)
                    .tooltip(tip)
                    .build(),
            );
        }
        kinds.set_active_name(Some("todo"));
        let only_new_label = gtk::Label::new(Some("Sin descargar"));
        let only_new_content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        only_new_content.append(&gtk::Image::from_icon_name("starred-symbolic"));
        only_new_content.append(&only_new_label);
        let only_new = gtk::ToggleButton::builder()
            .child(&only_new_content)
            .tooltip_text("Mostrar solo lo que aún no está en este equipo")
            .css_classes(["flat"])
            .build();
        let start = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        start.append(&sidebar_button);
        start.append(&kinds);
        start.append(&only_new);

        let search_button = gtk::ToggleButton::builder()
            .icon_name("system-search-symbolic")
            .tooltip_text("Buscar por nombre (Ctrl+F)")
            .css_classes(["flat"])
            .build();
        let selection_menu = menu(&[
            (
                None,
                &[
                    ("Seleccionar todo", "galeria.todo"),
                    ("Quitar la selección", "galeria.nada"),
                    ("Invertir la selección", "galeria.invertir"),
                ],
            ),
            (None, &[("Solo lo no descargado", "galeria.nuevas")]),
        ]);
        let view_menu = menu(&[
            (
                Some("Ordenar por"),
                &[
                    ("Fecha", "galeria.orden::fecha"),
                    ("Nombre", "galeria.orden::nombre"),
                    ("Tamaño", "galeria.orden::tamano"),
                    ("Tipo", "galeria.orden::tipo"),
                ],
            ),
            (None, &[("Orden descendente", "galeria.descendente")]),
            (None, &[("Agrupar RAW + JPEG", "galeria.parejas")]),
        ]);
        let add_menu = menu(&[(
            None,
            &[
                ("Subir archivos a la cámara…", "galeria.subir"),
                ("Crear carpeta…", "galeria.crear-carpeta"),
            ],
        )]);
        let size_scale = gtk::Scale::with_range(
            gtk::Orientation::Horizontal,
            f64::from(*SIZES.start()),
            f64::from(*SIZES.end()),
            10.0,
        );
        size_scale.set_width_request(110);
        size_scale.set_draw_value(false);
        size_scale.set_tooltip_text(Some("Tamaño de las miniaturas"));
        let end = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        end.append(&size_scale);
        end.append(&search_button);
        end.append(&menu_button(
            "selection-mode-symbolic",
            "Selección",
            &selection_menu,
        ));
        end.append(&menu_button(
            "view-sort-descending-symbolic",
            "Orden y agrupación",
            &view_menu,
        ));
        end.append(&menu_button(
            "list-add-symbolic",
            "Agregar a la cámara",
            &add_menu,
        ));
        let bar = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(4)
            .justify(adw::JustifyMode::Spread)
            .justify_last_line(true)
            .css_classes(["toolbar"])
            .build();
        bar.append(&start);
        bar.append(&end);

        let search = gtk::SearchEntry::builder()
            .placeholder_text("Buscar por nombre, p. ej. IMG_12 o .cr3")
            .hexpand(true)
            .build();
        let search_bar = gtk::SearchBar::builder()
            .child(
                &adw::Clamp::builder()
                    .maximum_size(420)
                    .child(&search)
                    .build(),
            )
            .build();
        search_bar.connect_entry(&search);
        search_button
            .bind_property("active", &search_bar, "search-mode-enabled")
            .bidirectional()
            .build();

        // Barra inferior.
        let spinner = adw::Spinner::builder().visible(false).build();
        let status = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["numeric"])
            .build();
        let clear = icon_button("edit-clear-symbolic", "Quitar la selección");
        clear.set_action_name(Some("galeria.nada"));
        let delete = icon_button("user-trash-symbolic", "Eliminar de la cámara (Supr)");
        delete.set_action_name(Some("galeria.eliminar"));
        let destination = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .max_width_chars(34)
            .build();
        let destination_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        destination_box.append(&gtk::Image::from_icon_name("folder-download-symbolic"));
        destination_box.append(&destination);
        let destination_button = gtk::Button::builder()
            .child(&destination_box)
            .tooltip_text("Cambiar el destino y las opciones de descarga")
            .css_classes(["flat"])
            .build();
        let b = bus.clone();
        destination_button.connect_clicked(move |_| b.send(Act::ShowPage("descargas")));
        let download_menu = menu(&[(
            None,
            &[
                ("Descargar en otra carpeta…", "galeria.descargar-en"),
                ("Descargar solo lo nuevo", "galeria.descargar-nuevas"),
                ("Descargar todo lo visible", "galeria.descargar-todo"),
            ],
        )]);
        let download = adw::SplitButton::builder()
            .label("Descargar")
            .menu_model(&download_menu)
            .dropdown_tooltip("Más formas de descargar")
            .css_classes(["suggested-action"])
            .build();
        let left = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        left.set_hexpand(true);
        left.append(&spinner);
        left.append(&status);
        left.append(&clear);
        let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        bottom.add_css_class("toolbar");
        bottom.append(&left);
        bottom.append(&delete);
        bottom.append(&destination_button);
        bottom.append(&download);

        let content = adw::ToolbarView::builder()
            .content(&stack)
            .top_bar_style(adw::ToolbarStyle::Raised)
            .bottom_bar_style(adw::ToolbarStyle::Raised)
            .build();
        content.add_top_bar(&bar);
        content.add_top_bar(&search_bar);
        content.add_bottom_bar(&bottom);

        let places = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        let sidebar = gtk::ScrolledWindow::builder()
            .child(&places)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let root = adw::OverlaySplitView::builder()
            .content(&content)
            .sidebar(&sidebar)
            .min_sidebar_width(190.0)
            .max_sidebar_width(240.0)
            .sidebar_width_fraction(0.2)
            .build();
        root.bind_property("show-sidebar", &sidebar_button, "active")
            .bidirectional()
            .sync_create()
            .build();

        let this = Self(Rc::new(Inner {
            root,
            bus,
            store,
            thumbs,
            session: RefCell::default(),
            capabilities: RefCell::default(),
            camera_ids: RefCell::default(),
            files,
            by_id: RefCell::default(),
            pairs: RefCell::default(),
            incoming: RefCell::default(),
            flush_pending: Cell::new(false),
            refresh_pending: Cell::new(false),
            listing: Cell::new(false),
            list_error: RefCell::default(),
            remembered: RefCell::default(),
            checking: Cell::new(false),
            touched: Cell::new(false),
            roots: RefCell::default(),
            made: RefCell::default(),
            query,
            sort,
            filter,
            sorter,
            selection,
            tiles: Rc::default(),
            all_tiles: RefCell::default(),
            size: Rc::new(Cell::new(180)),
            stack,
            grid,
            empty,
            clear_filters,
            retry,
            day_pill,
            pill_timer: RefCell::default(),
            places,
            place_rows: RefCell::default(),
            place_titles: RefCell::default(),
            syncing_places: Cell::new(false),
            search_bar,
            search,
            kinds,
            only_new,
            size_scale,
            status,
            spinner,
            destination,
            wide_only: [only_new_label.upcast(), destination_button.upcast()],
            download,
            delete,
            clear,
            actions: gio::SimpleActionGroup::new(),
        }));
        this.setup_factory();
        this.setup_actions();
        this.setup_signals(&scroller);
        this.setup_drop();
        this.sync_settings();
        this.refresh();
        this
    }

    pub fn widget(&self) -> &adw::OverlaySplitView {
        &self.0.root
    }
    pub fn size_scale(&self) -> &gtk::Scale {
        &self.0.size_scale
    }
    /// Lo que se oculta en las ventanas más angostas.
    pub fn wide_only(&self) -> [gtk::Widget; 2] {
        self.0.wide_only.clone()
    }
    pub fn model(&self) -> gio::ListModel {
        self.0.selection.clone().upcast()
    }
    pub fn focus(&self) {
        self.0.grid.grab_focus();
    }

    fn setup_factory(&self) {
        let factory = gtk::SignalListItemFactory::new();
        let this = Rc::downgrade(&self.0);
        factory.connect_setup(move |_, object| {
            let (Some(inner), Some(cell)) =
                (this.upgrade(), object.downcast_ref::<gtk::ListItem>())
            else {
                return;
            };
            let gallery = Gallery(inner);
            let tile = Tile::default();
            tile.set_size(gallery.0.size.get());
            cell.set_child(Some(&tile));
            let weak = tile.downgrade();
            cell.connect_selected_notify(move |cell| {
                if let Some(tile) = weak.upgrade() {
                    tile.set_selected(cell.is_selected());
                }
            });
            let selection = gallery.0.selection.clone();
            let weak_cell = cell.downgrade();
            tile.connect_check(move |_, active| {
                if let Some(cell) = weak_cell.upgrade() {
                    if active {
                        selection.select_item(cell.position(), false);
                    } else {
                        selection.unselect_item(cell.position());
                    }
                }
            });
            let weak = Rc::downgrade(&gallery.0);
            tile.connect_day(move |item| {
                if let Some(inner) = weak.upgrade() {
                    Gallery(inner).select_day(item.day());
                }
            });
            gallery.add_context_menu(&tile, cell);
            gallery.0.all_tiles.borrow_mut().push(tile.downgrade());
        });
        let this = Rc::downgrade(&self.0);
        factory.connect_bind(move |_, object| {
            let (Some(inner), Some(cell)) =
                (this.upgrade(), object.downcast_ref::<gtk::ListItem>())
            else {
                return;
            };
            let (Some(tile), Some(item)) = (
                cell.child().and_downcast::<Tile>(),
                cell.item().and_downcast::<PhotoItem>(),
            ) else {
                return;
            };
            tile.bind(&item);
            tile.set_selected(cell.is_selected());
            inner
                .tiles
                .borrow_mut()
                .insert(item.id().clone(), tile.downgrade());
            tile.set_texture(inner.thumbs.request(item.entry()).as_ref());
        });
        let this = Rc::downgrade(&self.0);
        factory.connect_unbind(move |_, object| {
            let Some(tile) = object
                .downcast_ref::<gtk::ListItem>()
                .and_then(|c| c.child())
                .and_downcast::<Tile>()
            else {
                return;
            };
            if let (Some(inner), Some(item)) = (this.upgrade(), tile.item()) {
                let mut tiles = inner.tiles.borrow_mut();
                // Otra celda pudo quedarse con el mismo archivo antes de soltar esta.
                if tiles.get(item.id()).and_then(|t| t.upgrade()).as_ref() == Some(&tile) {
                    tiles.remove(item.id());
                    inner.thumbs.release(item.id());
                }
            }
            tile.unbind();
            tile.set_texture(None);
        });
        self.0.grid.set_factory(Some(&factory));

        let tiles = self.0.tiles.clone();
        self.0.thumbs.on_ready(move |id, texture| {
            let tile = tiles.borrow().get(id).and_then(|t| t.upgrade());
            if let Some(tile) = tile {
                tile.set_texture(texture);
            }
        });
    }

    fn add_context_menu(&self, tile: &Tile, cell: &gtk::ListItem) {
        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let weak = Rc::downgrade(&self.0);
        let cell = cell.downgrade();
        click.connect_pressed(move |gesture, _, x, y| {
            let (Some(inner), Some(cell), Some(widget)) =
                (weak.upgrade(), cell.upgrade(), gesture.widget())
            else {
                return;
            };
            gesture.set_state(gtk::EventSequenceState::Claimed);
            if !cell.is_selected() {
                inner.selection.select_item(cell.position(), true);
            }
            let Some(point) =
                widget.compute_point(&inner.grid, &gtk::graphene::Point::new(x as f32, y as f32))
            else {
                return;
            };
            Gallery(inner).show_context_menu(&cell, point.x() as i32, point.y() as i32);
        });
        tile.add_controller(click);
    }

    fn show_context_menu(&self, cell: &gtk::ListItem, x: i32, y: i32) {
        let Some(item) = cell.item().and_downcast::<PhotoItem>() else {
            return;
        };
        let n = self.0.selection.selection().size();
        let download = if n > 1 {
            format!("Descargar {}", fmt::files(self.selected().len()))
        } else {
            "Descargar".to_owned()
        };
        let local: &[(&str, &str)] = if item.local().is_some() {
            &[
                ("Abrir la copia local", "galeria.abrir-local"),
                ("Mostrar en la carpeta", "galeria.mostrar-local"),
            ]
        } else {
            &[]
        };
        let model = menu(&[
            (None, &[("Ver en grande", "galeria.ver")]),
            (
                None,
                &[
                    (&download, "galeria.descargar"),
                    ("Descargar en otra carpeta…", "galeria.descargar-en"),
                ],
            ),
            (None, local),
            (
                None,
                &[
                    ("Seleccionar este día", "galeria.dia"),
                    ("Copiar el nombre", "galeria.copiar-nombre"),
                ],
            ),
            (None, &[("Eliminar de la cámara…", "galeria.eliminar")]),
        ]);
        let popover = gtk::PopoverMenu::from_model(Some(&model));
        popover.set_parent(&self.0.grid);
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x, y, 1, 1)));
        // Soltarlo en el acto cancelaría la acción recién elegida.
        popover.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
        popover.popup();
    }

    fn action(&self, name: &str, run: impl Fn(&Gallery) + 'static) {
        let action = gio::SimpleAction::new(name, None);
        let weak = Rc::downgrade(&self.0);
        action.connect_activate(move |_, _| {
            if let Some(inner) = weak.upgrade() {
                run(&Gallery(inner));
            }
        });
        self.0.actions.add_action(&action);
    }

    fn toggle_action(&self, name: &str, initial: bool, run: impl Fn(&Gallery, bool) + 'static) {
        let action = gio::SimpleAction::new_stateful(name, None, &initial.to_variant());
        let weak = Rc::downgrade(&self.0);
        action.connect_change_state(move |action, value| {
            let Some(value) = value else { return };
            action.set_state(value);
            if let (Some(inner), Some(on)) = (weak.upgrade(), value.get::<bool>()) {
                run(&Gallery(inner), on);
            }
        });
        self.0.actions.add_action(&action);
    }

    fn setup_actions(&self) {
        self.action("todo", |g| {
            g.0.selection.select_all();
        });
        self.action("nada", |g| {
            g.0.selection.unselect_all();
        });
        self.action("invertir", |g| {
            let all = gtk::Bitset::new_range(0, g.0.selection.n_items());
            let wanted = all.copy();
            wanted.subtract(&g.0.selection.selection());
            g.0.selection.set_selection(&wanted, &all);
        });
        self.action("nuevas", |g| {
            g.select_where(|i| {
                !i.downloaded() || (i.grouped() && i.sibling().is_some_and(|s| !s.downloaded()))
            });
        });
        self.action("dia", |g| {
            if let Some(item) = g.first_selected() {
                g.select_day(item.day());
            }
        });
        self.action("ver", |g| {
            if let Some(item) = g.first_selected() {
                g.0.bus.send(Act::Open(item));
            }
        });
        self.action("descargar", |g| {
            let files = g.entries_to_download();
            g.download(files);
        });
        self.action("descargar-en", |g| {
            let files = g.entries_to_download();
            if !files.is_empty() {
                g.0.bus.send(Act::DownloadTo(files));
            }
        });
        self.action("descargar-nuevas", |g| g.download(g.new_files()));
        self.action("descargar-todo", |g| {
            let files = g.expand(g.visible());
            g.download(files);
        });
        self.action("eliminar", |g| {
            let items = g.selected();
            if !items.is_empty() {
                g.0.bus.send(Act::Delete(items));
            }
        });
        self.action("copiar-nombre", |g| {
            let names: Vec<String> = g.selected().iter().map(|i| i.id().name.clone()).collect();
            g.0.root.clipboard().set_text(&names.join("\n"));
            g.0.bus.toast("Nombre copiado");
        });
        self.action("abrir-local", |g| {
            if let Some(path) = g.first_selected().and_then(|i| i.local()) {
                g.0.bus.send(Act::OpenPath(path));
            }
        });
        self.action("mostrar-local", |g| {
            if let Some(path) = g.first_selected().and_then(|i| i.local()) {
                g.0.bus.send(Act::RevealPath(path));
            }
        });
        self.action("buscar", |g| {
            g.0.search_bar.set_search_mode(true);
            g.0.search.grab_focus();
        });
        self.action("panel", |g| {
            g.0.root.set_show_sidebar(!g.0.root.shows_sidebar());
        });
        self.action("agrandar", |g| {
            g.0.size_scale.set_value(g.0.size_scale.value() + 30.0);
        });
        self.action("reducir", |g| {
            g.0.size_scale.set_value(g.0.size_scale.value() - 30.0);
        });
        self.action("subir", Self::choose_upload);
        self.action("crear-carpeta", Self::create_folder);

        let ui = self.0.store.ui();
        self.toggle_action("descendente", ui.newest_first, |g, on| {
            g.0.sort.set((g.0.sort.get().0, on));
            g.0.store.update_ui(|u| u.newest_first = on);
            g.resort();
        });
        self.toggle_action("parejas", ui.group_pairs, |g, on| {
            g.0.store.update_ui(|u| u.group_pairs = on);
            g.change_query(|q| q.group_pairs = on);
        });
        let order = gio::SimpleAction::new_stateful(
            "orden",
            Some(glib::VariantTy::STRING),
            &"fecha".to_variant(),
        );
        let weak = Rc::downgrade(&self.0);
        order.connect_activate(move |action, value| {
            let (Some(inner), Some(value)) = (weak.upgrade(), value) else {
                return;
            };
            action.set_state(value);
            let key = SortKey::from_name(value.str().unwrap_or_default());
            inner.sort.set((key, inner.sort.get().1));
            Gallery(inner).resort();
        });
        self.0.actions.add_action(&order);
        self.0
            .root
            .insert_action_group("galeria", Some(&self.0.actions));

        // Fase de burbuja: en un campo de texto Ctrl+A y Supr siguen siendo del campo.
        let keys = gtk::ShortcutController::new();
        for (trigger, action) in [
            ("<Control>a", "galeria.todo"),
            ("<Control><Shift>a", "galeria.nada"),
            ("Escape", "galeria.nada"),
            ("<Control>i", "galeria.invertir"),
            ("<Control>n", "galeria.nuevas"),
            ("<Control>d", "galeria.descargar"),
            ("<Control><Shift>d", "galeria.descargar-en"),
            ("Delete", "galeria.eliminar"),
            ("<Control>f", "galeria.buscar"),
            ("F9", "galeria.panel"),
            (
                "<Control>plus|<Control>equal|<Control>KP_Add",
                "galeria.agrandar",
            ),
            ("<Control>minus|<Control>KP_Subtract", "galeria.reducir"),
        ] {
            keys.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string(trigger),
                Some(gtk::NamedAction::new(action)),
            ));
        }
        self.0.root.add_controller(keys);
    }

    fn setup_signals(&self, scroller: &gtk::ScrolledWindow) {
        let inner = &self.0;
        let weak = Rc::downgrade(inner);
        inner.grid.connect_activate(move |_, position| {
            if let Some(inner) = weak.upgrade()
                && let Some(item) = inner.selection.item(position).and_downcast::<PhotoItem>()
            {
                inner.bus.send(Act::Open(item));
            }
        });
        let weak = Rc::downgrade(inner);
        inner.selection.connect_selection_changed(move |_, _, _| {
            if let Some(inner) = weak.upgrade() {
                Gallery(inner).schedule_refresh();
            }
        });
        let weak = Rc::downgrade(inner);
        inner.selection.connect_items_changed(move |_, _, _, _| {
            if let Some(inner) = weak.upgrade() {
                Gallery(inner).schedule_refresh();
            }
        });
        let weak = Rc::downgrade(inner);
        inner.search.connect_search_changed(move |entry| {
            if let Some(inner) = weak.upgrade() {
                let text = entry.text().trim().to_lowercase();
                Gallery(inner).change_query(|q| q.text = text);
            }
        });
        let weak = Rc::downgrade(inner);
        inner.kinds.connect_active_name_notify(move |group| {
            if let Some(inner) = weak.upgrade() {
                let kind =
                    KindFilter::from_name(group.active_name().as_deref().unwrap_or_default());
                Gallery(inner).change_query(|q| q.kind = kind);
            }
        });
        let weak = Rc::downgrade(inner);
        inner.only_new.connect_toggled(move |button| {
            if let Some(inner) = weak.upgrade() {
                Gallery(inner).change_query(|q| q.only_new = button.is_active());
            }
        });
        let weak = Rc::downgrade(inner);
        inner.places.set_header_func(move |row, _| {
            let title = weak.upgrade().and_then(|inner| {
                let titles = inner.place_titles.borrow();
                titles.get(row.index() as usize).copied().flatten()
            });
            let header = title.map(|title| {
                gtk::Label::builder()
                    .label(title)
                    .xalign(0.0)
                    .css_classes(["caption-heading", "dim-label"])
                    .margin_top(14)
                    .margin_bottom(4)
                    .margin_start(12)
                    .build()
            });
            row.set_header(header.as_ref());
        });
        let weak = Rc::downgrade(inner);
        inner.places.connect_row_selected(move |_, row| {
            let (Some(inner), Some(row)) = (weak.upgrade(), row) else {
                return;
            };
            if inner.syncing_places.get() {
                return;
            }
            let place = inner.place_rows.borrow().get(row.index() as usize).cloned();
            if let Some(place) = place {
                Gallery(inner).change_query(|q| q.place = place);
            }
        });
        let weak = Rc::downgrade(inner);
        inner.size_scale.connect_value_changed(move |scale| {
            if let Some(inner) = weak.upgrade() {
                let size = scale.value() as i32;
                Gallery(inner.clone()).set_tile_size(size);
                inner.store.update(|s| s.thumbnail_size = size as u32);
            }
        });
        let weak = Rc::downgrade(inner);
        inner.clear_filters.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                Gallery(inner).reset_filters();
            }
        });
        let weak = Rc::downgrade(inner);
        inner.retry.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.list_error.take();
                inner.listing.set(true);
                inner.bus.send(Act::Send(Command::ListFiles));
                Gallery(inner).refresh();
            }
        });
        let weak = Rc::downgrade(inner);
        inner.download.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                let gallery = Gallery(inner);
                let files = if gallery.0.selection.selection().is_empty() {
                    gallery.new_files()
                } else {
                    gallery.entries_to_download()
                };
                gallery.download(files);
            }
        });
        let input = gtk::EventControllerLegacy::new();
        input.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(inner);
        input.connect_event(move |_, event| {
            if matches!(
                event.event_type(),
                gdk::EventType::Scroll
                    | gdk::EventType::ButtonPress
                    | gdk::EventType::KeyPress
                    | gdk::EventType::TouchBegin
            ) && let Some(inner) = weak.upgrade()
            {
                inner.touched.set(true);
            }
            glib::Propagation::Proceed
        });
        scroller.add_controller(input);
        let weak = Rc::downgrade(inner);
        scroller.vadjustment().connect_value_changed(move |_| {
            if let Some(inner) = weak.upgrade() {
                Gallery(inner).show_day_pill();
            }
        });
        let weak = Rc::downgrade(inner);
        inner.store.subscribe(move |_| {
            if let Some(inner) = weak.upgrade() {
                Gallery(inner).sync_settings();
            }
        });
    }

    /// Mientras se desplaza, una píldora recuerda en qué día está.
    fn show_day_pill(&self) {
        let inner = &self.0;
        if inner.sort.get().0 != SortKey::Date {
            return;
        }
        let day = inner
            .grid
            .pick(
                f64::from(inner.size.get()) / 2.0 + 12.0,
                24.0,
                gtk::PickFlags::DEFAULT,
            )
            .and_then(|w| {
                w.downcast_ref::<Tile>()
                    .cloned()
                    .or_else(|| w.ancestor(Tile::static_type()).and_downcast())
            })
            .and_then(|tile| tile.item())
            .and_then(|item| item.day());
        let Some(day) = day else { return };
        inner
            .day_pill
            .set_label(&fmt::day(day, chrono::Local::now().date_naive()));
        inner.day_pill.set_visible(true);
        if let Some(old) = inner.pill_timer.take() {
            old.remove();
        }
        let weak = Rc::downgrade(inner);
        let timer = glib::timeout_add_local_once(Duration::from_millis(900), move || {
            if let Some(inner) = weak.upgrade() {
                inner.pill_timer.take();
                inner.day_pill.set_visible(false);
            }
        });
        inner.pill_timer.replace(Some(timer));
    }

    fn sync_settings(&self) {
        let settings = self.0.store.settings();
        let size = (settings.thumbnail_size as i32).clamp(*SIZES.start(), *SIZES.end());
        if size != self.0.size.get() {
            self.set_tile_size(size);
        }
        self.0.size_scale.set_value(f64::from(size));
        let options = &settings.active().options;
        self.0
            .destination
            .set_label(&display_path(&options.destination));
    }

    fn set_tile_size(&self, size: i32) {
        self.0.size.set(size);
        let mut tiles = self.0.all_tiles.borrow_mut();
        tiles.retain(|t| t.upgrade().is_some());
        for tile in tiles.iter().filter_map(|t| t.upgrade()) {
            tile.set_size(size);
        }
    }

    fn change_query(&self, change: impl FnOnce(&mut Query)) {
        let (before, now) = {
            let mut query = self.0.query.borrow_mut();
            let before = query.clone();
            change(&mut query);
            (before, query.clone())
        };
        if before == now {
            return;
        }
        if before.grouping() != now.grouping() {
            self.apply_grouping();
        }
        self.0.filter.changed(gtk::FilterChange::Different);
        self.schedule_refresh();
    }

    pub fn reset_filters(&self) {
        self.0.search.set_text("");
        self.0.search_bar.set_search_mode(false);
        self.0.kinds.set_active_name(Some("todo"));
        self.0.only_new.set_active(false);
        self.change_query(|q| {
            q.text.clear();
            q.place = Place::All;
        });
        self.rebuild_places();
    }

    fn apply_grouping(&self) {
        let grouping = self.0.query.borrow().grouping();
        for item in self.0.by_id.borrow().values() {
            let grouped = grouping && item.kind() != FileKind::Raw && item.sibling().is_some();
            if item.grouped() != grouped {
                item.set_grouped(grouped);
            }
        }
    }

    fn resort(&self) {
        self.0.sorter.changed(gtk::SorterChange::Different);
        self.schedule_refresh();
    }

    fn visible(&self) -> Vec<PhotoItem> {
        // El modelo de selección se declara de GObject, así que no admite iter::<PhotoItem>.
        self.0
            .selection
            .iter::<glib::Object>()
            .filter_map(|o| o.ok().and_downcast())
            .collect()
    }

    fn picked(&self) -> Vec<PhotoItem> {
        let set = self.0.selection.selection();
        (0..set.size() as u32)
            .filter_map(|i| self.0.selection.item(set.nth(i)).and_downcast())
            .collect()
    }

    /// Lo seleccionado, con las parejas RAW+JPEG completas.
    pub fn selected(&self) -> Vec<PhotoItem> {
        with_siblings(self.picked())
    }

    fn first_selected(&self) -> Option<PhotoItem> {
        let set = self.0.selection.selection();
        if set.is_empty() {
            return None;
        }
        self.0.selection.item(set.nth(0)).and_downcast()
    }

    fn expand(&self, items: Vec<PhotoItem>) -> Vec<FileEntry> {
        with_siblings(items)
            .iter()
            .map(|i| i.entry().clone())
            .collect()
    }

    pub fn entries_to_download(&self) -> Vec<FileEntry> {
        self.selected().iter().map(|i| i.entry().clone()).collect()
    }

    /// Todo lo visible que aún no está en el equipo.
    pub fn new_files(&self) -> Vec<FileEntry> {
        with_siblings(self.visible())
            .iter()
            .filter(|i| !i.downloaded())
            .map(|i| i.entry().clone())
            .collect()
    }

    fn download(&self, files: Vec<FileEntry>) {
        if files.is_empty() {
            self.0.bus.toast("No hay nada que descargar");
        } else {
            self.0.bus.send(Act::Download {
                files,
                options: None,
            });
        }
    }

    fn select_where(&self, wanted: impl Fn(&PhotoItem) -> bool) {
        let set = gtk::Bitset::new_empty();
        for (i, item) in self.visible().iter().enumerate() {
            if wanted(item) {
                set.add(i as u32);
            }
        }
        let all = gtk::Bitset::new_range(0, self.0.selection.n_items());
        self.0.selection.set_selection(&set, &all);
    }

    fn select_day(&self, day: Option<NaiveDate>) {
        self.select_where(|i| i.day() == day);
    }

    /// Agrupa los cambios seguidos en una sola actualización de contadores y barras.
    fn schedule_refresh(&self) {
        if self.0.refresh_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(&self.0);
        glib::timeout_add_local_once(Duration::from_millis(30), move || {
            if let Some(inner) = weak.upgrade() {
                inner.refresh_pending.set(false);
                Gallery(inner).refresh();
            }
        });
    }

    fn refresh(&self) {
        let inner = &self.0;
        let visible = self.visible();
        let by_day = inner.sort.get().0 == SortKey::Date;
        let mut previous = None;
        for item in &visible {
            let day = item.day();
            let starts = by_day && day.is_some() && day != previous;
            if item.starts_day() != starts {
                item.set_starts_day(starts);
            }
            previous = day;
        }

        let selected = self.selected();
        let bytes = |items: &[PhotoItem]| items.iter().map(|i| i.entry().size).sum::<u64>();
        let listing = inner.listing.get();
        let shown = with_siblings(visible.clone());
        let fresh = shown.iter().filter(|i| !i.downloaded()).count();
        inner.status.set_label(&if !selected.is_empty() {
            format!(
                "{} · {}",
                match selected.len() {
                    1 => "1 seleccionado".to_owned(),
                    n => format!("{} seleccionados", fmt::count(n)),
                },
                fmt::size(bytes(&selected))
            )
        } else if listing {
            format!(
                "Leyendo la tarjeta… {}",
                fmt::files(inner.files.n_items() as usize)
            )
        } else if inner.list_error.borrow().is_some() {
            format!("Lista incompleta: {}", fmt::files(shown.len()))
        } else {
            format!(
                "{} · {} · {} sin descargar",
                fmt::files(shown.len()),
                fmt::size(bytes(&shown)),
                fmt::count(fresh)
            )
        });
        inner.spinner.set_visible(listing);
        inner.clear.set_visible(!selected.is_empty());
        inner.delete.set_visible(!selected.is_empty());
        inner.download.set_label(&match selected.len() {
            0 if fresh > 0 => format!("Descargar lo nuevo ({})", fmt::count(fresh)),
            0 => "Descargar".to_owned(),
            n => format!("Descargar {}", fmt::count(n)),
        });
        let connected = inner.session.borrow().is_some();
        inner
            .download
            .set_sensitive(connected && !(selected.is_empty() && fresh == 0));

        let has = !selected.is_empty();
        let caps = inner.capabilities.borrow();
        for (name, enabled) in [
            ("descargar", connected && has),
            ("descargar-en", connected && has),
            ("descargar-nuevas", connected && fresh > 0),
            ("descargar-todo", connected && !visible.is_empty()),
            ("eliminar", connected && has && caps.delete),
            ("ver", has),
            ("dia", has),
            ("copiar-nombre", has),
            ("subir", connected && caps.upload),
            ("crear-carpeta", connected && caps.make_dir),
        ] {
            if let Some(action) = inner
                .actions
                .lookup_action(name)
                .and_downcast::<gio::SimpleAction>()
            {
                action.set_enabled(enabled);
            }
        }

        let total = inner.files.n_items();
        let page = if !visible.is_empty() {
            "fotos"
        } else if listing {
            "cargando"
        } else {
            let error = inner.list_error.borrow().clone();
            let filtered = total > 0;
            inner.retry.set_visible(error.is_some());
            inner.empty.set_icon_name(Some(if filtered {
                "system-search-symbolic"
            } else {
                "image-x-generic-symbolic"
            }));
            inner.empty.set_title(if filtered {
                "Nada coincide con los filtros"
            } else {
                "La tarjeta está vacía"
            });
            inner.empty.set_description(Some(if filtered {
                "Prueba con otra fecha, otro tipo o borra la búsqueda."
            } else {
                "Las fotos nuevas aparecerán aquí en cuanto dispares."
            }));
            inner.clear_filters.set_visible(filtered);
            if let Some(error) = error.filter(|_| !filtered) {
                inner.empty.set_icon_name(Some("dialog-warning-symbolic"));
                inner.empty.set_title("No se pudo leer la tarjeta");
                inner
                    .empty
                    .set_description(Some(&glib::markup_escape_text(&error)));
            }
            "vacio"
        };
        inner.stack.set_visible_child_name(page);
        inner.bus.send(Act::SelectionChanged);
    }

    fn known_folders(&self) -> Vec<String> {
        let mut folders: Vec<String> = self
            .0
            .by_id
            .borrow()
            .keys()
            .map(|id| id.folder.clone())
            .chain(self.0.made.borrow().iter().cloned())
            .collect();
        folders.sort();
        folders.dedup();
        folders
    }

    fn rebuild_places(&self) {
        let inner = &self.0;
        let today = chrono::Local::now().date_naive();
        let mut days: BTreeMap<NaiveDate, usize> = BTreeMap::new();
        let mut folders: BTreeMap<String, usize> = BTreeMap::new();
        for folder in inner.made.borrow().iter() {
            folders.insert(folder.clone(), 0);
        }
        let (mut undated, mut week) = (0, 0);
        for item in inner.by_id.borrow().values() {
            *folders.entry(item.id().folder.clone()).or_default() += 1;
            match item.day() {
                Some(day) => {
                    *days.entry(day).or_default() += 1;
                    week += usize::from((0..7).contains(&(today - day).num_days()));
                }
                None => undated += 1,
            }
        }
        let total = inner.by_id.borrow().len();
        let mut rows: Vec<(Place, String, &str, usize, Option<&'static str>)> = vec![(
            Place::All,
            "Toda la tarjeta".into(),
            "media-flash-symbolic",
            total,
            None,
        )];
        if week > 0 || inner.query.borrow().place == Place::LastWeek {
            rows.push((
                Place::LastWeek,
                "Últimos 7 días".into(),
                "document-open-recent-symbolic",
                week,
                None,
            ));
        }
        let mut header = Some("Días");
        for (day, n) in days.iter().rev() {
            rows.push((
                Place::Day(*day),
                fmt::day(*day, today),
                "x-office-calendar-symbolic",
                *n,
                header.take(),
            ));
        }
        if undated > 0 {
            rows.push((
                Place::Undated,
                "Sin fecha".into(),
                "x-office-calendar-symbolic",
                undated,
                header.take(),
            ));
        }
        let mut header = Some("Carpetas");
        for (folder, n) in &folders {
            let name = folder.rsplit('/').next().unwrap_or(folder).to_owned();
            rows.push((
                Place::Folder(folder.clone()),
                name,
                "folder-symbolic",
                *n,
                header.take(),
            ));
        }

        let current = inner.query.borrow().place.clone();
        inner.syncing_places.set(true);
        inner.places.remove_all();
        inner
            .place_titles
            .replace(rows.iter().map(|r| r.4).collect());
        let mut found = false;
        for (place, label, icon, n, _) in &rows {
            let row = self.place_row(place, label, icon, *n);
            inner.places.append(&row);
            if *place == current {
                inner.places.select_row(Some(&row));
                found = true;
            }
        }
        inner
            .place_rows
            .replace(rows.into_iter().map(|r| r.0).collect());
        if !found {
            inner
                .places
                .select_row(inner.places.row_at_index(0).as_ref());
        }
        inner.syncing_places.set(false);
        if !found {
            self.change_query(|q| q.place = Place::All);
        }
    }

    fn place_row(&self, place: &Place, label: &str, icon: &str, n: usize) -> gtk::ListBoxRow {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        content.append(&gtk::Image::from_icon_name(icon));
        content.append(
            &gtk::Label::builder()
                .label(label)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build(),
        );
        let removable = match place {
            Place::Folder(folder) if n == 0 && self.0.capabilities.borrow().remove_dir => {
                Some(folder.clone())
            }
            _ => None,
        };
        if let Some(folder) = removable {
            let button = icon_button("user-trash-symbolic", "Quitar esta carpeta vacía");
            button.add_css_class("circular");
            let weak = Rc::downgrade(&self.0);
            button.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Gallery(inner).remove_folder(&folder);
                }
            });
            content.append(&button);
        } else {
            content.append(
                &gtk::Label::builder()
                    .label(fmt::count(n))
                    .css_classes(["dim-label", "numeric", "caption"])
                    .build(),
            );
        }
        let row = gtk::ListBoxRow::builder().child(&content).build();
        if let Place::Folder(folder) = place {
            row.set_tooltip_text(Some(folder));
        }
        row
    }

    fn remove_folder(&self, folder: &str) {
        let Some((parent, name)) = folder.rsplit_once('/') else {
            return;
        };
        let parent = if parent.is_empty() { "/" } else { parent }.to_owned();
        let (name, folder) = (name.to_owned(), folder.to_owned());
        let weak = Rc::downgrade(&self.0);
        dialogs::confirm_destructive(
            &self.0.root,
            &format!("¿Quitar la carpeta {name}?"),
            "Está vacía. Solo se elimina de la cámara.",
            "Quitar",
            move || {
                if let Some(inner) = weak.upgrade() {
                    inner
                        .bus
                        .send(Act::Send(Command::RemoveDir { parent, name }));
                    inner.made.borrow_mut().retain(|f| *f != folder);
                    Gallery(inner).rebuild_places();
                }
            },
        );
    }

    fn create_folder(&self) {
        let mut parents = self.0.roots.borrow().clone();
        for folder in self.known_folders() {
            if let Some((parent, _)) = folder.rsplit_once('/')
                && !parent.is_empty()
            {
                parents.push(parent.to_owned());
            }
            parents.push(folder);
        }
        parents.sort();
        parents.dedup();
        if parents.is_empty() {
            self.0
                .bus
                .toast("La cámara todavía no informa sus carpetas");
            return;
        }
        // Lo habitual es crear junto a 100CANON, dentro de DCIM.
        let selected = parents
            .iter()
            .find(|p| p.to_ascii_uppercase().ends_with("/DCIM"))
            .cloned();
        let weak = Rc::downgrade(&self.0);
        dialogs::new_folder(&self.0.root, parents, selected, move |parent, name| {
            if let Some(inner) = weak.upgrade() {
                let folder = format!("{}/{name}", parent.trim_end_matches('/'));
                inner.made.borrow_mut().push(folder);
                inner.bus.send(Act::Send(Command::MakeDir { parent, name }));
                Gallery(inner).rebuild_places();
            }
        });
    }

    fn choose_upload(&self) {
        let dialog = gtk::FileDialog::builder()
            .title("Elige archivos para subir a la cámara")
            .accept_label("Elegir")
            .build();
        let window = self.0.root.root().and_downcast::<gtk::Window>();
        let weak = Rc::downgrade(&self.0);
        glib::spawn_future_local(async move {
            if let Ok(list) = dialog.open_multiple_future(window.as_ref()).await
                && let Some(inner) = weak.upgrade()
            {
                let paths = list
                    .iter::<gio::File>()
                    .filter_map(Result::ok)
                    .filter_map(|f| f.path())
                    .collect();
                Gallery(inner).offer_upload(paths);
            }
        });
    }

    fn offer_upload(&self, sources: Vec<PathBuf>) {
        let sources: Vec<PathBuf> = sources.into_iter().filter(|p| p.is_file()).collect();
        if sources.is_empty() {
            self.0
                .bus
                .toast("Solo se pueden subir archivos, no carpetas");
            return;
        }
        let folders = self.known_folders();
        if folders.is_empty() {
            self.0
                .bus
                .toast("Crea primero una carpeta en la cámara para poder subir");
            return;
        }
        let selected = match &self.0.query.borrow().place {
            Place::Folder(folder) => Some(folder.clone()),
            _ => folders.last().cloned(),
        };
        let bus = self.0.bus.clone();
        dialogs::upload(
            &self.0.root,
            &sources.clone(),
            folders,
            selected,
            move |folder| bus.send(Act::Send(Command::Upload { folder, sources })),
        );
    }

    fn setup_drop(&self) {
        let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let weak = Rc::downgrade(&self.0);
        target.connect_drop(move |_, value, _, _| {
            let (Some(inner), Ok(list)) = (weak.upgrade(), value.get::<gdk::FileList>()) else {
                return false;
            };
            let gallery = Gallery(inner);
            if gallery.0.session.borrow().is_none() || !gallery.0.capabilities.borrow().upload {
                gallery
                    .0
                    .bus
                    .toast("Esta cámara no acepta archivos por USB");
                return false;
            }
            gallery.offer_upload(list.files().iter().filter_map(|f| f.path()).collect());
            true
        });
        self.0.stack.add_controller(target);
    }

    // --- Sesión y eventos ---

    pub fn set_session(&self, session: Option<Session>) {
        let connected = session.is_some();
        self.0.session.replace(session);
        self.clear_files();
        self.0.made.borrow_mut().clear();
        self.0.listing.set(connected);
        self.0.list_error.take();
        self.0.remembered.borrow_mut().clear();
        if !connected {
            self.0.capabilities.replace(Capabilities::default());
            self.0.roots.borrow_mut().clear();
        }
        self.rebuild_places();
        self.refresh();
    }

    fn clear_files(&self) {
        self.0.incoming.borrow_mut().clear();
        self.0.files.remove_all();
        self.0.by_id.borrow_mut().clear();
        self.0.pairs.borrow_mut().clear();
    }

    pub fn item(&self, id: &FileId) -> Option<PhotoItem> {
        self.0.by_id.borrow().get(id).cloned()
    }

    pub fn handle_event(&self, event: &Event) {
        let inner = &self.0;
        match event {
            Event::Info(info) => {
                inner.capabilities.replace(info.capabilities.clone());
                // El historial puede identificar a la cámara por serie o por modelo.
                let mut ids: Vec<String> = info.serial.iter().cloned().collect();
                ids.push(info.model.clone());
                let changed = *inner.camera_ids.borrow() != ids;
                inner.camera_ids.replace(ids);
                if changed && !inner.listing.get() {
                    self.look_up_history();
                }
                self.schedule_refresh();
            }
            Event::Storages(list) => self.set_storages(list),
            Event::FilesReset => {
                let selected: HashSet<_> = self.picked().iter().map(|i| i.id().clone()).collect();
                // Si se vuelve a leer antes de terminar no hay selección, pero sí algo recordado.
                if !selected.is_empty() {
                    inner.remembered.replace(selected);
                }
                inner.list_error.take();
                inner.touched.set(false);
                inner.listing.set(true);
                self.clear_files();
                self.schedule_refresh();
            }
            Event::FilesBatch(batch) => {
                for entry in batch {
                    self.add(entry);
                }
                self.schedule_flush();
            }
            Event::FileAdded(entry) => {
                self.add(entry);
                self.schedule_flush();
            }
            Event::FilesDone { .. } => self.listed(),
            Event::Failed { action, message } if action == "Listar archivos" => {
                inner.list_error.replace(Some(message.clone()));
                self.listed();
            }
            Event::FileDeleted(id) => self.remove(id),
            Event::Closed { .. } => inner.listing.set(false),
            _ => {}
        }
    }

    /// Terminó la lectura, completa o no.
    fn listed(&self) {
        let inner = &self.0;
        self.flush();
        inner.listing.set(false);
        let remembered = inner.remembered.take();
        if !remembered.is_empty() && inner.selection.selection().is_empty() {
            self.select_where(|item| remembered.contains(item.id()));
        }
        self.look_up_history();
        self.schedule_refresh();
    }

    fn set_storages(&self, list: &[StorageInfo]) {
        self.0
            .roots
            .replace(list.iter().map(|s| s.path.clone()).collect());
    }

    /// Una operación sobre carpetas falló: las que se dieron por creadas quizá no existen.
    pub fn folder_operation_failed(&self) {
        if self.0.made.borrow_mut().pop().is_some() {
            self.rebuild_places();
        }
    }

    fn add(&self, entry: &FileEntry) {
        let inner = &self.0;
        if inner.by_id.borrow().contains_key(&entry.id) {
            return;
        }
        let item = PhotoItem::new(entry.clone());
        inner
            .by_id
            .borrow_mut()
            .insert(entry.id.clone(), item.clone());
        if matches!(entry.kind, FileKind::Raw | FileKind::Jpeg | FileKind::Heif) {
            let mut pairs = inner.pairs.borrow_mut();
            let group = pairs.entry(pair_key(&entry.id)).or_default();
            let is_raw = entry.kind == FileKind::Raw;
            if let Some(other) = group
                .iter()
                .find(|o| (o.kind() == FileKind::Raw) != is_raw && o.sibling().is_none())
            {
                item.set_sibling(Some(other));
                other.set_sibling(Some(&item));
                if inner.query.borrow().grouping() {
                    if is_raw {
                        other.set_grouped(true);
                    } else {
                        item.set_grouped(true);
                    }
                }
            }
            group.push(item.clone());
        }
        inner.incoming.borrow_mut().push(item);
    }

    fn schedule_flush(&self) {
        if self.0.flush_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(&self.0);
        glib::timeout_add_local_once(Duration::from_millis(200), move || {
            if let Some(inner) = weak.upgrade()
                && inner.flush_pending.get()
            {
                Gallery(inner).flush();
            }
        });
    }

    fn flush(&self) {
        let inner = &self.0;
        inner.flush_pending.set(false);
        let items = inner.incoming.take();
        if !items.is_empty() {
            // Un RAW visible puede tener que ocultarse porque acaba de llegar su JPEG.
            let regroup = inner.query.borrow().grouping()
                && inner.files.n_items() > 0
                && items.iter().any(|i| i.sibling().is_some());
            inner.files.extend_from_slice(&items);
            if regroup {
                inner.filter.changed(gtk::FilterChange::Different);
            }
            // La cuadrícula se ancla al primer elemento que vio, y lo reciente llega después.
            if inner.listing.get() && !inner.touched.get() && inner.selection.n_items() > 0 {
                inner.grid.scroll_to(0, gtk::ListScrollFlags::NONE, None);
            }
        }
        self.rebuild_places();
    }

    fn remove(&self, id: &FileId) {
        let inner = &self.0;
        let Some(item) = inner.by_id.borrow_mut().remove(id) else {
            return;
        };
        inner.incoming.borrow_mut().retain(|i| i != &item);
        if let Some(group) = inner.pairs.borrow_mut().get_mut(&pair_key(id)) {
            group.retain(|i| i != &item);
        }
        let sibling = item.sibling();
        if let Some(other) = &sibling {
            other.set_sibling(None);
            other.set_grouped(false);
        }
        if let Some(position) = inner.files.find(&item) {
            inner.files.remove(position);
        }
        if sibling.is_some() {
            inner.filter.changed(gtk::FilterChange::Different);
        }
        self.schedule_flush();
    }

    /// Marca un archivo como guardado en `path`.
    pub fn mark_saved(&self, id: &FileId, path: PathBuf) {
        if let Some(item) = self.item(id) {
            item.set_local(Some(path));
            self.downloaded_changed();
        }
    }

    fn downloaded_changed(&self) {
        if self.0.query.borrow().only_new {
            self.0.filter.changed(gtk::FilterChange::MoreStrict);
        }
        self.schedule_refresh();
    }

    /// Las copias pudieron moverse o borrarse mientras se usaba otro programa.
    pub fn recheck(&self) {
        if !self.0.listing.get() && !self.0.checking.get() {
            self.look_up_history();
        }
    }

    /// Comprueba que las copias de `items` sigan en el equipo y desmarca las que no.
    pub async fn confirm_copies(&self, items: &[PhotoItem]) {
        let copies: Vec<_> = items
            .iter()
            .map(|i| i.local().map(|path| (path, i.entry().size)))
            .collect();
        let check = move || -> Vec<bool> {
            copies
                .iter()
                .map(|copy| {
                    copy.as_ref()
                        .is_none_or(|(path, size)| is_copy(path, *size))
                })
                .collect()
        };
        // Si no se pudo comprobar, no consta que haya copia.
        let present = gio::spawn_blocking(check)
            .await
            .unwrap_or_else(|_| vec![false; items.len()]);
        let mut changed = false;
        for (item, present) in items.iter().zip(present) {
            if !present {
                item.set_local(None);
                changed = true;
            }
        }
        if changed {
            self.copies_lost();
        }
    }

    fn copies_lost(&self) {
        if self.0.query.borrow().only_new {
            self.0.filter.changed(gtk::FilterChange::Different);
        }
        self.schedule_refresh();
    }

    /// Consulta en otro hilo qué archivos ya se descargaron y siguen en el disco.
    pub fn look_up_history(&self) {
        let cameras = self.0.camera_ids.borrow().clone();
        let entries: Vec<(FileEntry, Option<PathBuf>)> = self
            .0
            .by_id
            .borrow()
            .values()
            .map(|i| (i.entry().clone(), i.local()))
            .collect();
        if cameras.is_empty() || entries.is_empty() {
            return;
        }
        self.0.checking.set(true);
        let weak = Rc::downgrade(&self.0);
        glib::spawn_future_local(async move {
            let found = gio::spawn_blocking(move || find_downloaded(&cameras, &entries)).await;
            let Some(inner) = weak.upgrade() else { return };
            let gallery = Gallery(inner);
            gallery.0.checking.set(false);
            match found {
                Ok(Ok(found)) => {
                    let mut lost = false;
                    for (id, copy) in found {
                        let Some(item) = gallery.item(&id) else {
                            continue;
                        };
                        match copy {
                            Copy::Found(path) => item.set_local(Some(path)),
                            // Entre tanto pudo descargarse de nuevo.
                            Copy::Gone(path) if item.local().as_ref() == Some(&path) => {
                                item.set_local(None);
                                lost = true;
                            }
                            Copy::Gone(_) => {}
                        }
                    }
                    if lost {
                        gallery.copies_lost();
                    } else {
                        gallery.downloaded_changed();
                    }
                }
                Ok(Err(e)) => tracing::warn!("no se pudo leer el historial: {e}"),
                Err(_) => tracing::error!("falló la consulta del historial"),
            }
        });
    }

    #[cfg(test)]
    pub fn offers_retry(&self) -> bool {
        self.0.stack.visible_child_name().as_deref() == Some("vacio") && self.0.retry.is_visible()
    }

    #[doc(hidden)]
    pub fn select_first(&self, n: u32) {
        let all = gtk::Bitset::new_range(0, self.0.selection.n_items());
        self.0
            .selection
            .set_selection(&gtk::Bitset::new_range(1, n), &all);
    }
}

/// Lo averiguado sobre la copia de un archivo.
#[derive(Debug, PartialEq)]
enum Copy {
    Found(PathBuf),
    /// La que se conocía ya no está.
    Gone(PathBuf),
}

fn is_copy(path: &Path, size: u64) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && (size == 0 || m.len() == size))
}

/// `entries` lleva la copia que se conocía de cada archivo.
fn find_downloaded(
    cameras: &[String],
    entries: &[(FileEntry, Option<PathBuf>)],
) -> canondox_core::Result<Vec<(FileId, Copy)>> {
    let path = History::default_path()?;
    let history = if path.exists() {
        Some(History::open(&path)?)
    } else {
        None
    };
    let mut found = Vec::new();
    for (entry, known) in entries {
        let mut copy = None;
        for camera in cameras {
            if let Some(history) = &history
                && let Some(dest) = history.find(camera, entry)?
                && dest.exists()
            {
                copy = Some(Copy::Found(dest));
                break;
            }
        }
        let gone = || known.clone().filter(|p| !p.exists()).map(Copy::Gone);
        if let Some(copy) = copy.or_else(gone) {
            found.push((entry.id.clone(), copy));
        }
    }
    Ok(found)
}

fn with_siblings(items: Vec<PhotoItem>) -> Vec<PhotoItem> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let sibling = item.sibling().filter(|_| item.grouped());
        out.push(item);
        out.extend(sibling);
    }
    out
}

/// Acorta la carpeta personal a "~".
pub fn display_path(path: &std::path::Path) -> String {
    match path.strip_prefix(glib::home_dir()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_must_still_be_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        assert!(!is_copy(&path, 4));
        std::fs::write(&path, "foto").unwrap();
        assert!(is_copy(&path, 4));
        assert!(!is_copy(&path, 5));
        assert!(!is_copy(dir.path(), 0));
    }

    #[test]
    fn missing_copies_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path().join("a.jpg");
        std::fs::write(&here, "foto").unwrap();
        let entry = |name: &str| FileEntry {
            id: FileId {
                folder: "/prueba-copias".into(),
                name: name.into(),
            },
            kind: FileKind::Jpeg,
            size: 4,
            modified: None,
            width: None,
            height: None,
        };
        let gone = dir.path().join("b.jpg");
        let entries = [
            (entry("a"), Some(here)),
            (entry("b"), Some(gone.clone())),
            (entry("c"), None),
        ];
        let found = find_downloaded(&["cámara de prueba".into()], &entries).unwrap();
        assert_eq!(found, [(entry("b").id, Copy::Gone(gone))]);
    }
}
