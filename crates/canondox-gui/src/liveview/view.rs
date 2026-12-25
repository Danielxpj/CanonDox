use super::{
    analysis::{Histogram, Rgb},
    decoder::{AnalysisOptions, DecodedFrame, Decoder},
    geometry::{self, Rect},
};
use gtk::{gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_SCALE: f64 = 16.0;
const FPS_WINDOW: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grid {
    None,
    Thirds,
    Square,
    Diagonal,
}

impl Grid {
    pub const ALL: [(Self, &str); 4] = [
        (Self::None, "Sin cuadrícula"),
        (Self::Thirds, "Tercios"),
        (Self::Square, "Cuadros"),
        (Self::Diagonal, "Diagonales"),
    ];
}

/// Proporción del encuadre mostrado (ancho, alto).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Aspect(pub u32, pub u32);

impl Aspect {
    pub const ALL: [(Option<Self>, &str); 8] = [
        (None, "Completo"),
        (Some(Self(1, 1)), "1:1"),
        (Some(Self(4, 5)), "4:5"),
        (Some(Self(4, 3)), "4:3"),
        (Some(Self(16, 9)), "16:9"),
        (Some(Self(9, 16)), "9:16"),
        (Some(Self(185, 100)), "1,85:1"),
        (Some(Self(239, 100)), "2,39:1"),
    ];
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewOptions {
    pub grid: Grid,
    pub aspect: Option<Aspect>,
    pub histogram: bool,
    pub zebra: bool,
    pub zebra_threshold: u8,
    pub peaking: bool,
    pub peaking_sensitivity: u8,
    pub peaking_color: Rgb,
    pub mirror: bool,
    /// Cuartos de vuelta en sentido horario.
    pub rotation: u8,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            grid: Grid::Thirds,
            aspect: None,
            histogram: true,
            zebra: false,
            zebra_threshold: 245,
            peaking: false,
            peaking_sensitivity: 55,
            peaking_color: [255, 48, 64],
            mirror: false,
            rotation: 0,
        }
    }
}

impl ViewOptions {
    fn analysis(&self) -> AnalysisOptions {
        AnalysisOptions {
            histogram: self.histogram,
            zebra: self.zebra.then_some(self.zebra_threshold),
            peaking: self
                .peaking
                .then_some((self.peaking_sensitivity, self.peaking_color)),
        }
    }
}

type HistogramCallback = Box<dyn Fn(Option<Box<Histogram>>)>;
type ZoomCallback = Box<dyn Fn()>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct LiveView {
        pub options: RefCell<ViewOptions>,
        pub texture: RefCell<Option<gdk::Texture>>,
        pub jpeg: RefCell<Option<Arc<Vec<u8>>>>,
        pub decoder: OnceCell<Decoder>,
        /// Píxeles lógicos por píxel de imagen; None = ajustar al visor.
        pub scale: Cell<Option<f64>>,
        pub pan: Cell<(f64, f64)>,
        pub drag_origin: Cell<(f64, f64)>,
        pub pinch_origin: Cell<f64>,
        pub pointer: Cell<Option<(f64, f64)>>,
        pub shown: RefCell<VecDeque<Instant>>,
        pub on_histogram: OnceCell<HistogramCallback>,
        pub on_zoom: OnceCell<ZoomCallback>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LiveView {
        const NAME: &'static str = "CanondoxLiveView";
        type Type = super::LiveView;
        type ParentType = gtk::Widget;
        fn class_init(klass: &mut Self::Class) {
            klass.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for LiveView {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_overflow(gtk::Overflow::Hidden);
            obj.set_focusable(true);
            obj.update_property(&[gtk::accessible::Property::Label("Vista en vivo")]);
            obj.start_decoder();
            obj.add_gestures();
        }
    }

    impl WidgetImpl for LiveView {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Horizontal {
                (240, 720, -1, -1)
            } else {
                (160, 480, -1, -1)
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let texture = self.texture.borrow();
            let Some(texture) = texture.as_ref() else {
                return;
            };
            let options = *self.options.borrow();
            let rect = obj.image_rect(texture, &options);
            let area = obj.area();
            let (tw, th) = if options.rotation.is_multiple_of(2) {
                (rect.w, rect.h)
            } else {
                (rect.h, rect.w)
            };
            let magnified = rect.w.max(rect.h) / f64::from(texture.width().max(texture.height()));
            // Ampliado al doble o más interesa ver el píxel real para juzgar el enfoque.
            let filter = if magnified >= 2.0 {
                gsk::ScalingFilter::Nearest
            } else {
                gsk::ScalingFilter::Linear
            };
            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, area.0 as f32, area.1 as f32));
            snapshot.save();
            snapshot.translate(&graphene::Point::new(
                (rect.x + rect.w / 2.0) as f32,
                (rect.y + rect.h / 2.0) as f32,
            ));
            if options.mirror {
                snapshot.scale(-1.0, 1.0);
            }
            snapshot.rotate(90.0 * f32::from(options.rotation % 4));
            snapshot.append_scaled_texture(
                texture,
                filter,
                &graphene::Rect::new((-tw / 2.0) as f32, (-th / 2.0) as f32, tw as f32, th as f32),
            );
            snapshot.restore();
            let frame = match options.aspect {
                Some(Aspect(w, h)) => {
                    let inner = geometry::crop_to_ratio(rect, f64::from(w) / f64::from(h));
                    draw_mask(snapshot, rect, inner);
                    inner
                }
                None => rect,
            };
            draw_grid(snapshot, options.grid, frame);
            snapshot.pop();
        }
    }

    fn draw_mask(snapshot: &gtk::Snapshot, outer: Rect, inner: Rect) {
        let shade = gdk::RGBA::new(0.0, 0.0, 0.0, 0.72);
        let path = gsk::PathBuilder::new();
        path.add_rect(&to_graphene(outer));
        path.add_rect(&to_graphene(inner));
        snapshot.append_fill(&path.to_path(), gsk::FillRule::EvenOdd, &shade);
        let border = gsk::PathBuilder::new();
        border.add_rect(&to_graphene(inner));
        snapshot.append_stroke(
            &border.to_path(),
            &gsk::Stroke::new(1.0),
            &gdk::RGBA::new(1.0, 1.0, 1.0, 0.65),
        );
    }

    fn draw_grid(snapshot: &gtk::Snapshot, grid: Grid, r: Rect) {
        let path = gsk::PathBuilder::new();
        let line = |x1: f64, y1: f64, x2: f64, y2: f64| {
            // Centrada en el píxel, para que una línea de 1 px no se reparta entre dos.
            let snap = |v: f64| (v.floor() + 0.5) as f32;
            path.move_to(snap(x1), snap(y1));
            path.line_to(snap(x2), snap(y2));
        };
        let (right, bottom) = (r.x + r.w, r.y + r.h);
        match grid {
            Grid::None => return,
            Grid::Thirds => {
                for i in 1..3 {
                    let f = f64::from(i) / 3.0;
                    line(r.x + r.w * f, r.y, r.x + r.w * f, bottom);
                    line(r.x, r.y + r.h * f, right, r.y + r.h * f);
                }
            }
            Grid::Square => {
                let step = r.w.min(r.h) / 4.0;
                if step < 4.0 {
                    return;
                }
                // Desde el centro, para que la cuadrícula quede simétrica.
                let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                line(cx, r.y, cx, bottom);
                line(r.x, cy, right, cy);
                let mut d = step;
                while d < r.w.max(r.h) / 2.0 {
                    if d < r.w / 2.0 {
                        line(cx - d, r.y, cx - d, bottom);
                        line(cx + d, r.y, cx + d, bottom);
                    }
                    if d < r.h / 2.0 {
                        line(r.x, cy - d, right, cy - d);
                        line(r.x, cy + d, right, cy + d);
                    }
                    d += step;
                }
            }
            Grid::Diagonal => {
                let s = r.w.min(r.h);
                line(r.x, r.y, r.x + s, r.y + s);
                line(right, r.y, right - s, r.y + s);
                line(r.x, bottom, r.x + s, bottom - s);
                line(right, bottom, right - s, bottom - s);
            }
        }
        let path = path.to_path();
        // Doble trazo: legible tanto en cielos claros como en sombras.
        for (width, color) in [
            (2.5, gdk::RGBA::new(0.0, 0.0, 0.0, 0.28)),
            (1.0, gdk::RGBA::new(1.0, 1.0, 1.0, 0.62)),
        ] {
            snapshot.append_stroke(&path, &gsk::Stroke::new(width), &color);
        }
    }

    fn to_graphene(r: Rect) -> graphene::Rect {
        graphene::Rect::new(r.x as f32, r.y as f32, r.w as f32, r.h as f32)
    }
}

glib::wrapper! {
    pub struct LiveView(ObjectSubclass<imp::LiveView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl LiveView {
    pub fn new() -> Self {
        glib::Object::new()
    }

    fn start_decoder(&self) {
        let (decoder, frames) = Decoder::new();
        let _ = self.imp().decoder.set(decoder);
        let weak = self.downgrade();
        glib::spawn_future_local(async move {
            while let Ok(frame) = frames.recv().await {
                let Some(view) = weak.upgrade() else { break };
                view.show_frame(frame);
            }
        });
    }

    fn show_frame(&self, frame: DecodedFrame) {
        let imp = self.imp();
        // Un resultado que llega después de `clear` ya no corresponde a nada.
        if imp.jpeg.borrow().is_none() {
            return;
        }
        if frame.fresh {
            imp.shown.borrow_mut().push_back(Instant::now());
        }
        let resized = imp.texture.borrow().as_ref().is_none_or(|t| {
            (t.width(), t.height()) != (frame.texture.width(), frame.texture.height())
        });
        imp.texture.replace(Some(frame.texture));
        if let Some(callback) = imp.on_histogram.get() {
            callback(frame.histogram);
        }
        if resized {
            self.zoom_changed();
        }
        self.queue_draw();
    }

    pub fn push_frame(&self, jpeg: Vec<u8>) {
        let jpeg = Arc::new(jpeg);
        self.imp().jpeg.replace(Some(jpeg.clone()));
        self.submit(jpeg, true);
    }

    fn submit(&self, jpeg: Arc<Vec<u8>>, fresh: bool) {
        if let Some(decoder) = self.imp().decoder.get() {
            decoder.submit(jpeg, self.options().analysis(), fresh);
        }
    }

    /// JPEG original del último fotograma, tal como lo entregó la cámara.
    pub fn last_jpeg(&self) -> Option<Arc<Vec<u8>>> {
        self.imp().jpeg.borrow().clone()
    }

    pub fn clear(&self) {
        let imp = self.imp();
        if let Some(decoder) = imp.decoder.get() {
            decoder.discard_pending();
        }
        imp.jpeg.replace(None);
        imp.texture.replace(None);
        imp.shown.borrow_mut().clear();
        self.zoom_fit();
    }

    pub fn has_picture(&self) -> bool {
        self.imp().texture.borrow().is_some()
    }

    pub fn options(&self) -> ViewOptions {
        *self.imp().options.borrow()
    }

    pub fn update_options(&self, change: impl FnOnce(&mut ViewOptions)) {
        let imp = self.imp();
        let old = self.options();
        change(&mut imp.options.borrow_mut());
        let new = self.options();
        if old.analysis() != new.analysis() {
            let jpeg = imp.jpeg.borrow().clone();
            if let Some(jpeg) = jpeg {
                self.submit(jpeg, false);
            }
        }
        if (old.rotation, old.mirror) != (new.rotation, new.mirror) {
            imp.pan.set((0.0, 0.0));
            self.zoom_changed();
        }
        self.queue_draw();
    }

    /// Fotogramas mostrados por segundo en la última ventana.
    pub fn fps(&self) -> f64 {
        let mut shown = self.imp().shown.borrow_mut();
        while shown.front().is_some_and(|t| t.elapsed() > FPS_WINDOW) {
            shown.pop_front();
        }
        match (shown.front(), shown.back()) {
            (Some(a), Some(b)) if shown.len() > 1 => {
                (shown.len() - 1) as f64 / b.duration_since(*a).as_secs_f64().max(1e-3)
            }
            _ => 0.0,
        }
    }

    pub fn connect_histogram(&self, f: impl Fn(Option<Box<Histogram>>) + 'static) {
        let _ = self.imp().on_histogram.set(Box::new(f));
    }

    pub fn connect_zoom_changed(&self, f: impl Fn() + 'static) {
        let _ = self.imp().on_zoom.set(Box::new(f));
    }

    fn zoom_changed(&self) {
        if let Some(callback) = self.imp().on_zoom.get() {
            callback();
        }
        self.queue_draw();
    }

    fn area(&self) -> (f64, f64) {
        (f64::from(self.width()), f64::from(self.height()))
    }

    /// Tamaño de la imagen ya girada, en píxeles de imagen.
    fn content_size(&self) -> Option<(f64, f64)> {
        let texture = self.imp().texture.borrow();
        let t = texture.as_ref()?;
        let (w, h) = (f64::from(t.width()), f64::from(t.height()));
        Some(if self.options().rotation.is_multiple_of(2) {
            (w, h)
        } else {
            (h, w)
        })
    }

    fn device_scale(&self) -> f64 {
        self.native()
            .and_then(|n| n.surface())
            .map_or(1.0, |s| s.scale())
            .max(0.1)
    }

    fn current_scale(&self) -> f64 {
        self.imp().scale.get().unwrap_or_else(|| {
            self.content_size()
                .map_or(1.0, |c| geometry::fit_scale(self.area(), c))
        })
    }

    fn image_rect(&self, texture: &gdk::Texture, options: &ViewOptions) -> Rect {
        let (w, h) = (f64::from(texture.width()), f64::from(texture.height()));
        let content = if options.rotation.is_multiple_of(2) {
            (w, h)
        } else {
            (h, w)
        };
        let area = self.area();
        let scale = self
            .imp()
            .scale
            .get()
            .unwrap_or_else(|| geometry::fit_scale(area, content));
        let size = (content.0 * scale, content.1 * scale);
        // Se limita también aquí porque el visor puede cambiar de tamaño con el zoom puesto.
        geometry::centered(
            area,
            geometry::clamp_pan(self.imp().pan.get(), area, size),
            size,
        )
    }

    pub fn is_fit(&self) -> bool {
        self.imp().scale.get().is_none()
    }

    /// Porcentaje respecto de un píxel de imagen por píxel físico de pantalla.
    pub fn zoom_percent(&self) -> f64 {
        self.current_scale() * self.device_scale() * 100.0
    }

    pub fn zoom_fit(&self) {
        self.imp().scale.set(None);
        self.imp().pan.set((0.0, 0.0));
        self.zoom_changed();
    }

    /// `factor` = píxeles físicos por píxel de imagen (1.0 es 1:1).
    pub fn zoom_to(&self, factor: f64) {
        self.set_scale(factor / self.device_scale(), None);
    }

    pub fn zoom_by(&self, ratio: f64) {
        self.set_scale(self.current_scale() * ratio, None);
    }

    fn set_scale(&self, scale: f64, at: Option<(f64, f64)>) {
        let Some(content) = self.content_size() else {
            return;
        };
        let area = self.area();
        let fit = geometry::fit_scale(area, content);
        let old = self.current_scale();
        let scale = scale.clamp(fit.min(1.0 / self.device_scale()), MAX_SCALE);
        let at = at.map_or((0.0, 0.0), |(x, y)| (x - area.0 / 2.0, y - area.1 / 2.0));
        let pan = geometry::zoom_pan(self.imp().pan.get(), at, scale / old);
        self.imp().pan.set(geometry::clamp_pan(
            pan,
            area,
            (content.0 * scale, content.1 * scale),
        ));
        self.imp().scale.set(Some(scale));
        self.zoom_changed();
    }

    fn add_gestures(&self) {
        let motion = gtk::EventControllerMotion::new();
        let weak = self.downgrade();
        motion.connect_motion(move |_, x, y| {
            if let Some(view) = weak.upgrade() {
                view.imp().pointer.set(Some((x, y)));
            }
        });
        let weak = self.downgrade();
        motion.connect_leave(move |_| {
            if let Some(view) = weak.upgrade() {
                view.imp().pointer.set(None);
            }
        });
        self.add_controller(motion);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let weak = self.downgrade();
        scroll.connect_scroll(move |_, _, dy| {
            if let Some(view) = weak.upgrade() {
                let at = view.imp().pointer.get();
                view.set_scale(view.current_scale() * 1.15f64.powf(-dy), at);
            }
            glib::Propagation::Stop
        });
        self.add_controller(scroll);

        let drag = gtk::GestureDrag::new();
        let weak = self.downgrade();
        drag.connect_drag_begin(move |_, _, _| {
            if let Some(view) = weak.upgrade() {
                view.imp().drag_origin.set(view.imp().pan.get());
                view.grab_focus();
            }
        });
        let weak = self.downgrade();
        drag.connect_drag_update(move |_, dx, dy| {
            let Some(view) = weak.upgrade() else { return };
            let Some(content) = view.content_size() else {
                return;
            };
            let (scale, origin) = (view.current_scale(), view.imp().drag_origin.get());
            view.imp().pan.set(geometry::clamp_pan(
                (origin.0 + dx, origin.1 + dy),
                view.area(),
                (content.0 * scale, content.1 * scale),
            ));
            view.queue_draw();
        });
        self.add_controller(drag);

        let click = gtk::GestureClick::new();
        let weak = self.downgrade();
        click.connect_pressed(move |_, presses, x, y| {
            let Some(view) = weak.upgrade() else { return };
            if presses != 2 {
                return;
            }
            if view.is_fit() {
                // En pantallas grandes 1:1 puede ser más chico que el ajuste: se busca ampliar.
                let one = 1.0 / view.device_scale();
                view.set_scale(one.max(view.current_scale() * 2.0), Some((x, y)));
            } else {
                view.zoom_fit();
            }
        });
        self.add_controller(click);

        let pinch = gtk::GestureZoom::new();
        let weak = self.downgrade();
        pinch.connect_begin(move |_, _| {
            if let Some(view) = weak.upgrade() {
                view.imp().pinch_origin.set(view.current_scale());
            }
        });
        let weak = self.downgrade();
        pinch.connect_scale_changed(move |gesture, ratio| {
            if let Some(view) = weak.upgrade() {
                view.set_scale(
                    view.imp().pinch_origin.get() * ratio,
                    gesture.bounding_box_center(),
                );
            }
        });
        self.add_controller(pinch);
    }
}
