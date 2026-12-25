//! Escenario: visor con sus indicadores y la barra de herramientas de composición.
use crate::liveview::{Aspect, Glyph, Grid, HistogramView, LiveView};
use adw::prelude::*;
use gtk::glib;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

const PEAKING_COLORS: [(&str, &str, [u8; 3]); 5] = [
    ("red", "Rojo", [255, 48, 64]),
    ("yellow", "Amarillo", [255, 214, 10]),
    ("green", "Verde", [48, 224, 96]),
    ("cyan", "Celeste", [32, 200, 255]),
    ("white", "Blanco", [255, 255, 255]),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Grid,
    Histogram,
    Zebra,
    Peaking,
    ActualSize,
    Mirror,
    Rotate,
    Fullscreen,
}

pub struct Stage {
    pub root: gtk::Overlay,
    pub view: LiveView,
    placeholder: gtk::Box,
    message: gtk::Label,
    pub start: gtk::Button,
    /// En una ventana angosta se apilan para no quedar bajo el histograma.
    pub badges: gtk::Box,
    live: gtk::Label,
    fps: gtk::Label,
    zoom: gtk::Label,
    recording: gtk::Label,
    panel: gtk::Box,
    histogram: HistogramView,
    highlights: gtk::Label,
    shadows: gtk::Label,
    tools: Tools,
    is_live: Cell<bool>,
    timing: Cell<bool>,
    on_fullscreen: RefCell<Option<Box<dyn Fn()>>>,
}

struct Tools {
    bar: adw::WrapBox,
    grid: gtk::MenuButton,
    grids: Vec<(Grid, gtk::CheckButton)>,
    aspect: gtk::MenuButton,
    aspects: Vec<(Option<Aspect>, gtk::CheckButton)>,
    histogram: gtk::ToggleButton,
    zebra: gtk::ToggleButton,
    threshold: gtk::Scale,
    peaking: gtk::ToggleButton,
    sensitivity: gtk::Scale,
    colors: Vec<gtk::ToggleButton>,
    fit: gtk::Button,
    actual: gtk::Button,
    mirror: gtk::ToggleButton,
    rotate: gtk::Button,
    fullscreen: gtk::Button,
}

impl Stage {
    pub fn new() -> Rc<Self> {
        let view = LiveView::new();
        view.set_hexpand(true);
        view.set_vexpand(true);
        let root = gtk::Overlay::builder()
            .child(&view)
            .css_classes(["cx-stage"])
            .overflow(gtk::Overflow::Hidden)
            .build();

        let message = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["title-4"])
            .build();
        let start = gtk::Button::builder()
            .label("Iniciar vista en vivo")
            .css_classes(["pill", "suggested-action"])
            .halign(gtk::Align::Center)
            .build();
        let placeholder = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        placeholder.append(
            &gtk::Image::builder()
                .icon_name("camera-photo-symbolic")
                .pixel_size(72)
                .opacity(0.45)
                .build(),
        );
        placeholder.append(&message);
        placeholder.append(&start);
        root.add_overlay(&placeholder);

        let badge = |text: &str| {
            gtk::Label::builder()
                .label(text)
                .css_classes(["cx-badge", "numeric"])
                .visible(false)
                .build()
        };
        let (live, fps, zoom, recording) = (badge("EN VIVO"), badge(""), badge(""), badge(""));
        live.add_css_class("live");
        recording.add_css_class("live");
        let badges = gtk::Box::builder()
            .spacing(6)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .margin_start(12)
            .margin_top(12)
            .can_target(false)
            .build();
        for b in [&live, &recording, &fps, &zoom] {
            b.set_halign(gtk::Align::Start);
            badges.append(b);
        }
        root.add_overlay(&badges);

        let histogram = HistogramView::new();
        let clip = |icon: &str, align: f32| {
            gtk::Label::builder()
                .css_classes(["caption", "numeric"])
                .label(icon)
                .xalign(align)
                .hexpand(true)
                .build()
        };
        let (shadows, highlights) = (clip("", 0.0), clip("", 1.0));
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        line.append(&shadows);
        line.append(&highlights);
        let panel = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .css_classes(["cx-panel"])
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_end(12)
            .margin_top(12)
            .can_target(false)
            .visible(false)
            .build();
        panel.append(&histogram);
        panel.append(&line);
        root.add_overlay(&panel);

        let tools = Tools::new();
        root.add_overlay(&tools.bar);

        let stage = Rc::new(Self {
            root,
            view,
            placeholder,
            message,
            start,
            badges,
            live,
            fps,
            zoom,
            recording,
            panel,
            histogram,
            highlights,
            shadows,
            tools,
            is_live: Cell::default(),
            timing: Cell::default(),
            on_fullscreen: RefCell::default(),
        });
        stage.connect();
        stage.sync_tools();
        stage.set_available(false, "Conecta una cámara para ver en vivo");
        stage
    }

    pub fn connect_fullscreen(&self, f: impl Fn() + 'static) {
        self.on_fullscreen.replace(Some(Box::new(f)));
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.view.connect_histogram(move |data| {
            let Some(stage) = weak.upgrade() else { return };
            if let Some(h) = &data {
                let threshold = stage.view.options().zebra_threshold;
                stage
                    .shadows
                    .set_label(&format!("▼ {}", percent(h.shadows())));
                stage
                    .highlights
                    .set_label(&format!("{} ▲", percent(h.highlights(threshold))));
            }
            stage.histogram.set_data(data);
            stage.refresh_visibility();
        });
        let weak = Rc::downgrade(self);
        self.view.connect_zoom_changed(move || {
            let Some(stage) = weak.upgrade() else { return };
            let fit = stage.view.is_fit();
            stage.zoom.set_visible(!fit && stage.view.has_picture());
            stage
                .zoom
                .set_label(&format!("{:.0} %", stage.view.zoom_percent()));
        });

        let t = &self.tools;
        for (grid, check) in &t.grids {
            let (weak, grid) = (Rc::downgrade(self), *grid);
            check.connect_toggled(move |c| {
                if let (true, Some(stage)) = (c.is_active(), weak.upgrade()) {
                    stage.view.update_options(|o| o.grid = grid);
                    stage.sync_tools();
                }
            });
        }
        for (aspect, check) in &t.aspects {
            let (weak, aspect) = (Rc::downgrade(self), *aspect);
            check.connect_toggled(move |c| {
                if let (true, Some(stage)) = (c.is_active(), weak.upgrade()) {
                    stage.view.update_options(|o| o.aspect = aspect);
                    stage.sync_tools();
                }
            });
        }
        // Los botones pasan por `activate`, igual que los atajos de teclado.
        let click = |button: &gtk::Button, tool: Tool| {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(stage) = weak.upgrade() {
                    stage.activate(tool);
                }
            });
        };
        click(t.histogram.upcast_ref(), Tool::Histogram);
        click(t.zebra.upcast_ref(), Tool::Zebra);
        click(t.peaking.upcast_ref(), Tool::Peaking);
        click(t.mirror.upcast_ref(), Tool::Mirror);
        click(&t.actual, Tool::ActualSize);
        click(&t.rotate, Tool::Rotate);
        click(&t.fullscreen, Tool::Fullscreen);
        let view = self.view.downgrade();
        t.fit.connect_clicked(move |_| {
            if let Some(view) = view.upgrade() {
                view.zoom_fit();
            }
        });
        let view = self.view.downgrade();
        t.threshold.connect_value_changed(move |s| {
            if let Some(view) = view.upgrade() {
                // El control va en porcentaje de luminancia, como en las cámaras.
                let level = (s.value() * 2.55).round().clamp(0.0, 255.0) as u8;
                view.update_options(|o| o.zebra_threshold = level);
            }
        });
        let view = self.view.downgrade();
        t.sensitivity.connect_value_changed(move |s| {
            if let Some(view) = view.upgrade() {
                view.update_options(|o| o.peaking_sensitivity = s.value() as u8);
            }
        });
        for (button, (_, _, color)) in t.colors.iter().zip(PEAKING_COLORS) {
            let view = self.view.downgrade();
            button.connect_toggled(move |b| {
                if let (true, Some(view)) = (b.is_active(), view.upgrade()) {
                    view.update_options(|o| o.peaking_color = color);
                }
            });
        }
    }

    pub fn activate(&self, tool: Tool) {
        let view = &self.view;
        match tool {
            Tool::Grid => view.update_options(|o| {
                let at = Grid::ALL.iter().position(|(g, _)| *g == o.grid);
                let next = at.map_or(0, |i| (i + 1) % Grid::ALL.len());
                o.grid = Grid::ALL[next].0;
            }),
            Tool::Histogram => view.update_options(|o| o.histogram ^= true),
            Tool::Zebra => view.update_options(|o| o.zebra ^= true),
            Tool::Peaking => view.update_options(|o| o.peaking ^= true),
            Tool::Mirror => view.update_options(|o| o.mirror ^= true),
            Tool::Rotate => view.update_options(|o| o.rotation = (o.rotation + 1) % 4),
            Tool::ActualSize => {
                // Con la imagen ya a 1:1, el segundo toque amplía al doble.
                let factor = if !view.is_fit() && (view.zoom_percent() - 100.0).abs() < 1.0 {
                    2.0
                } else {
                    1.0
                };
                view.zoom_to(factor);
            }
            Tool::Fullscreen => {
                if let Some(f) = self.on_fullscreen.borrow().as_ref() {
                    f();
                }
            }
        }
        self.sync_tools();
    }

    /// Refleja las opciones en los controles. Es idempotente, así que no hay ciclos.
    fn sync_tools(&self) {
        let o = self.view.options();
        let t = &self.tools;
        t.histogram.set_active(o.histogram);
        t.zebra.set_active(o.zebra);
        t.peaking.set_active(o.peaking);
        t.mirror.set_active(o.mirror);
        for (menu, on) in [
            (&t.grid, o.grid != Grid::None),
            (&t.aspect, o.aspect.is_some()),
        ] {
            if on {
                menu.add_css_class("cx-on");
            } else {
                menu.remove_css_class("cx-on");
            }
        }
        if let Some((_, check)) = t.grids.iter().find(|(g, _)| *g == o.grid) {
            check.set_active(true);
        }
        if let Some((_, check)) = t.aspects.iter().find(|(a, _)| *a == o.aspect) {
            check.set_active(true);
        }
        self.refresh_visibility();
    }

    fn refresh_visibility(&self) {
        let picture = self.view.has_picture();
        self.placeholder.set_visible(!picture);
        self.tools.bar.set_visible(picture);
        self.panel
            .set_visible(picture && self.view.options().histogram);
    }

    /// `can_start`: hay una cámara con vista en vivo.
    pub fn set_available(&self, can_start: bool, message: &str) {
        self.start.set_visible(can_start);
        self.message.set_label(message);
        self.refresh_visibility();
    }

    pub fn set_starting(&self, starting: bool) {
        self.start.set_sensitive(!starting);
        self.start.set_label(if starting {
            "Iniciando…"
        } else {
            "Iniciar vista en vivo"
        });
    }

    pub fn set_live(self: &Rc<Self>, live: bool) {
        self.is_live.set(live);
        self.live.set_visible(live);
        self.fps.set_visible(false);
        if !live || self.timing.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(500), move || {
            let Some(stage) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !stage.is_live.get() {
                stage.timing.set(false);
                return glib::ControlFlow::Break;
            }
            let fps = stage.view.fps();
            stage.fps.set_visible(fps > 0.0);
            stage
                .fps
                .set_label(&format!("{fps:.1} fps").replace('.', ","));
            glib::ControlFlow::Continue
        });
    }

    pub fn set_recording(&self, time: Option<Duration>) {
        self.recording.set_visible(time.is_some());
        if let Some(time) = time {
            self.recording
                .set_label(&format!("● REC {}", super::exposure_math::clock(time)));
        }
    }

    pub fn set_fullscreen(&self, on: bool) {
        let (icon, tip) = if on {
            (
                "view-restore-symbolic",
                "Salir de pantalla completa (F u Esc)",
            )
        } else {
            ("view-fullscreen-symbolic", "Pantalla completa (F)")
        };
        self.tools.fullscreen.set_icon_name(icon);
        self.tools.fullscreen.set_tooltip_text(Some(tip));
    }

    pub fn clear(self: &Rc<Self>) {
        self.set_live(false);
        self.view.clear();
        self.histogram.set_data(None);
        self.refresh_visibility();
    }
}

impl Tools {
    fn new() -> Self {
        let bar = adw::WrapBox::builder()
            .css_classes(["cx-tools"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::End)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .child_spacing(2)
            .align(0.5)
            .build();
        let glyph = |button: &gtk::Widget, path: &str, tip: &str| {
            let icon = Glyph::new(path);
            if let Some(b) = button.downcast_ref::<gtk::Button>() {
                b.set_child(Some(&icon));
            } else if let Some(b) = button.downcast_ref::<gtk::MenuButton>() {
                b.set_child(Some(&icon));
            }
            button.set_tooltip_text(Some(tip));
        };
        let grids: Vec<_> = radio(Grid::ALL.iter().map(|(g, label)| (*g, *label)));
        let aspects: Vec<_> = radio(Aspect::ALL.iter().map(|(a, label)| (*a, *label)));
        let grid = menu(&list("Cuadrícula", grids.iter().map(|(_, c)| c)));
        glyph(grid.upcast_ref(), Glyph::GRID, "Cuadrícula (G)");
        let aspect = menu(&list("Encuadre", aspects.iter().map(|(_, c)| c)));
        glyph(aspect.upcast_ref(), Glyph::ASPECT, "Máscara de encuadre");

        let histogram = gtk::ToggleButton::new();
        glyph(histogram.upcast_ref(), Glyph::HISTOGRAM, "Histograma (H)");
        let zebra = gtk::ToggleButton::new();
        glyph(
            zebra.upcast_ref(),
            Glyph::ZEBRA,
            "Cebra en las luces quemadas (Z)",
        );
        let threshold = scale(50.0, 100.0, 96.0, " %");
        let zebra_menu = more(
            &section("Umbral de la cebra", &[threshold.upcast_ref()]),
            "Umbral de la cebra",
        );
        let peaking = gtk::ToggleButton::new();
        glyph(
            peaking.upcast_ref(),
            Glyph::PEAKING,
            "Resaltar lo enfocado (P)",
        );
        let sensitivity = scale(0.0, 100.0, 55.0, "");
        let swatches = gtk::Box::builder()
            .spacing(12)
            .halign(gtk::Align::Center)
            .margin_bottom(6)
            .build();
        let mut colors: Vec<gtk::ToggleButton> = Vec::new();
        for (class, name, _) in PEAKING_COLORS {
            let button = gtk::ToggleButton::builder()
                .css_classes(["cx-swatch", class])
                .tooltip_text(name)
                .active(colors.is_empty())
                .build();
            button.update_property(&[gtk::accessible::Property::Label(name)]);
            button.set_group(colors.first());
            swatches.append(&button);
            colors.push(button);
        }
        let peaking_menu = more(
            &section(
                "Sensibilidad y color",
                &[sensitivity.upcast_ref(), swatches.upcast_ref()],
            ),
            "Ajustar el resaltado de foco",
        );
        let icon = |name: &str, tip: &str| {
            gtk::Button::builder()
                .icon_name(name)
                .tooltip_text(tip)
                .build()
        };
        let fit = icon("zoom-fit-best-symbolic", "Ajustar al visor (0)");
        let actual = icon("zoom-original-symbolic", "Tamaño real 1:1 (1)");
        let mirror = gtk::ToggleButton::builder()
            .icon_name("object-flip-horizontal-symbolic")
            .tooltip_text("Espejo (M)")
            .build();
        let rotate = icon("object-rotate-right-symbolic", "Girar 90° (R)");
        let fullscreen = icon("view-fullscreen-symbolic", "Pantalla completa (F)");
        let separator = || gtk::Separator::new(gtk::Orientation::Vertical);
        let widgets: [gtk::Widget; 14] = [
            grid.clone().upcast(),
            aspect.clone().upcast(),
            separator().upcast(),
            histogram.clone().upcast(),
            pair(&zebra, &zebra_menu),
            pair(&peaking, &peaking_menu),
            separator().upcast(),
            fit.clone().upcast(),
            actual.clone().upcast(),
            separator().upcast(),
            mirror.clone().upcast(),
            rotate.clone().upcast(),
            separator().upcast(),
            fullscreen.clone().upcast(),
        ];
        for widget in &widgets {
            bar.append(widget);
        }
        Self {
            bar,
            grid,
            grids,
            aspect,
            aspects,
            histogram,
            zebra,
            threshold,
            peaking,
            sensitivity,
            colors,
            fit,
            actual,
            mirror,
            rotate,
            fullscreen,
        }
    }
}

fn percent(fraction: f32) -> String {
    format!("{:.1} %", fraction * 100.0).replace('.', ",")
}

fn pair(toggle: &gtk::ToggleButton, menu: &gtk::MenuButton) -> gtk::Widget {
    let both = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    both.append(toggle);
    both.append(menu);
    both.upcast()
}

fn menu(child: &gtk::Widget) -> gtk::MenuButton {
    gtk::MenuButton::builder()
        .popover(&gtk::Popover::builder().child(child).build())
        .direction(gtk::ArrowType::Up)
        .always_show_arrow(false)
        .build()
}

fn more(child: &gtk::Widget, tip: &str) -> gtk::MenuButton {
    let button = menu(child);
    button.set_icon_name("pan-up-symbolic");
    button.set_tooltip_text(Some(tip));
    if let Some(inner) = button.first_child() {
        inner.add_css_class("cx-more");
    }
    button
}

fn radio<T>(options: impl Iterator<Item = (T, &'static str)>) -> Vec<(T, gtk::CheckButton)> {
    let mut checks: Vec<(T, gtk::CheckButton)> = Vec::new();
    for (value, label) in options {
        let check = gtk::CheckButton::with_label(label);
        check.set_group(checks.first().map(|(_, c)| c));
        checks.push((value, check));
    }
    checks
}

fn list<'a>(title: &str, checks: impl Iterator<Item = &'a gtk::CheckButton>) -> gtk::Widget {
    let checks: Vec<&gtk::Widget> = checks.map(|c| c.upcast_ref()).collect();
    section(title, &checks)
}

fn section(title: &str, children: &[&gtk::Widget]) -> gtk::Widget {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    content.append(
        &gtk::Label::builder()
            .label(title)
            .css_classes(["heading"])
            .xalign(0.0)
            .build(),
    );
    for child in children {
        content.append(*child);
    }
    content.upcast()
}

fn scale(min: f64, max: f64, value: f64, unit: &'static str) -> gtk::Scale {
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min, max, 1.0);
    scale.set_value(value);
    scale.set_width_request(220);
    scale.set_draw_value(true);
    scale.set_value_pos(gtk::PositionType::Right);
    scale.set_format_value_func(move |_, v| format!("{v:.0}{unit}"));
    scale
}
