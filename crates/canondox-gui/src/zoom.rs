//! Lienzo con zoom y desplazamiento para la vista grande.
use gtk::{gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};
use std::cell::{Cell, RefCell};

const MAX_SCALE: f64 = 8.0;

type ScaleChanged = Box<dyn Fn(f64)>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ZoomView {
        pub texture: RefCell<Option<gdk::Texture>>,
        /// 0 = ajustar a la ventana; si no, píxeles de pantalla por píxel de imagen.
        pub scale: Cell<f64>,
        /// Punto de la imagen (0..1) que queda en el centro.
        pub center: Cell<(f64, f64)>,
        pub changed: RefCell<Option<ScaleChanged>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ZoomView {
        const NAME: &'static str = "CanondoxZoomView";
        type Type = super::ZoomView;
        type ParentType = gtk::Widget;
        fn class_init(class: &mut Self::Class) {
            class.set_css_name("lienzo");
        }
    }

    impl ObjectImpl for ZoomView {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_hexpand(true);
            obj.set_vexpand(true);
            obj.set_overflow(gtk::Overflow::Hidden);
            obj.set_focusable(true);
            self.center.set((0.5, 0.5));
            obj.add_gestures();
        }
    }

    impl WidgetImpl for ZoomView {
        fn measure(&self, _orientation: gtk::Orientation, _for: i32) -> (i32, i32, i32, i32) {
            (80, 400, -1, -1)
        }
        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            self.obj().clamp_center();
            // Avisar aquí mismo cambiaría una etiqueta en plena asignación de tamaños.
            let weak = self.obj().downgrade();
            glib::idle_add_local_once(move || {
                if let Some(view) = weak.upgrade() {
                    view.notify_scale();
                }
            });
        }
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(texture) = &*self.texture.borrow() else {
                return;
            };
            let rect = self.obj().image_rect(texture);
            let filter = if self.obj().effective_scale() > 2.0 {
                gsk::ScalingFilter::Nearest
            } else {
                gsk::ScalingFilter::Trilinear
            };
            snapshot.append_scaled_texture(texture, filter, &rect);
        }
    }
}

glib::wrapper! {
    pub struct ZoomView(ObjectSubclass<imp::ZoomView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for ZoomView {
    fn default() -> Self {
        glib::Object::new()
    }
}

/// Escala que hace caber la imagen; las pequeñas no se agrandan más de tres veces.
fn fit_scale(view: (f64, f64), image: (f64, f64)) -> f64 {
    if image.0 <= 0.0 || image.1 <= 0.0 {
        return 1.0;
    }
    (view.0 / image.0).min(view.1 / image.1).min(3.0)
}

/// Centro permitido en un eje para no dejar espacio vacío si la imagen es más grande que la vista.
fn clamp_axis(center: f64, view: f64, image: f64) -> f64 {
    if image <= view {
        return 0.5;
    }
    let half = view / image / 2.0;
    center.clamp(half, 1.0 - half)
}

impl ZoomView {
    pub fn set_texture(&self, texture: Option<&gdk::Texture>, keep_view: bool) {
        self.imp().texture.replace(texture.cloned());
        if !keep_view {
            self.imp().scale.set(0.0);
            self.imp().center.set((0.5, 0.5));
        }
        self.clamp_center();
        self.queue_draw();
        self.notify_scale();
    }
    pub fn connect_scale(&self, f: impl Fn(f64) + 'static) {
        self.imp().changed.replace(Some(Box::new(f)));
    }
    fn notify_scale(&self) {
        if let Some(f) = &*self.imp().changed.borrow() {
            f(self.effective_scale());
        }
    }
    fn image_size(&self) -> (f64, f64) {
        self.imp()
            .texture
            .borrow()
            .as_ref()
            .map_or((0.0, 0.0), |t| (t.width().into(), t.height().into()))
    }
    fn view_size(&self) -> (f64, f64) {
        (self.width().max(1).into(), self.height().max(1).into())
    }
    pub fn effective_scale(&self) -> f64 {
        match self.imp().scale.get() {
            0.0 => fit_scale(self.view_size(), self.image_size()),
            s => s,
        }
    }
    fn image_rect(&self, texture: &gdk::Texture) -> graphene::Rect {
        let scale = self.effective_scale();
        let (vw, vh) = self.view_size();
        let (w, h) = (
            f64::from(texture.width()) * scale,
            f64::from(texture.height()) * scale,
        );
        let (cx, cy) = self.imp().center.get();
        graphene::Rect::new(
            (vw / 2.0 - cx * w) as f32,
            (vh / 2.0 - cy * h) as f32,
            w as f32,
            h as f32,
        )
    }
    fn clamp_center(&self) {
        let scale = self.effective_scale();
        let ((vw, vh), (w, h)) = (self.view_size(), self.image_size());
        let (x, y) = self.imp().center.get();
        self.imp()
            .center
            .set((clamp_axis(x, vw, w * scale), clamp_axis(y, vh, h * scale)));
    }

    pub fn fit(&self) {
        self.imp().scale.set(0.0);
        self.clamp_center();
        self.queue_draw();
        self.notify_scale();
    }

    /// Cambia la escala manteniendo fijo el punto `at` de la vista (por defecto, el centro).
    pub fn zoom_to(&self, scale: f64, at: Option<(f64, f64)>) {
        let (w, h) = self.image_size();
        if w == 0.0 {
            return;
        }
        let (vw, vh) = self.view_size();
        let old = self.effective_scale();
        let fit = fit_scale((vw, vh), (w, h));
        let new = scale.clamp(fit.min(1.0) / 2.0, MAX_SCALE);
        let (ax, ay) = at.unwrap_or((vw / 2.0, vh / 2.0));
        let (dx, dy) = (ax - vw / 2.0, ay - vh / 2.0);
        let (cx, cy) = self.imp().center.get();
        self.imp().center.set((
            cx + dx / (w * old) - dx / (w * new),
            cy + dy / (h * old) - dy / (h * new),
        ));
        self.imp().scale.set(new);
        self.clamp_center();
        self.queue_draw();
        self.notify_scale();
    }

    pub fn zoom_by(&self, factor: f64, at: Option<(f64, f64)>) {
        self.zoom_to(self.effective_scale() * factor, at);
    }

    fn pan_from(&self, start: (f64, f64), dx: f64, dy: f64) {
        let scale = self.effective_scale();
        let (w, h) = self.image_size();
        if w == 0.0 {
            return;
        }
        self.imp()
            .center
            .set((start.0 - dx / (w * scale), start.1 - dy / (h * scale)));
        self.clamp_center();
        self.queue_draw();
    }

    fn add_gestures(&self) {
        let pointer = std::rc::Rc::new(Cell::new((0.0, 0.0)));
        let motion = gtk::EventControllerMotion::new();
        let p = pointer.clone();
        motion.connect_motion(move |_, x, y| p.set((x, y)));
        self.add_controller(motion);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let weak = self.downgrade();
        scroll.connect_scroll(move |_, _, dy| {
            if let Some(view) = weak.upgrade() {
                view.zoom_by(1.2f64.powf(-dy), Some(pointer.get()));
            }
            glib::Propagation::Stop
        });
        self.add_controller(scroll);

        let drag = gtk::GestureDrag::new();
        let start = std::rc::Rc::new(Cell::new((0.5, 0.5)));
        let (weak, s) = (self.downgrade(), start.clone());
        drag.connect_drag_begin(move |_, _, _| {
            if let Some(view) = weak.upgrade() {
                view.grab_focus();
                s.set(view.imp().center.get());
            }
        });
        let weak = self.downgrade();
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(view) = weak.upgrade() {
                view.pan_from(start.get(), dx, dy);
            }
        });
        self.add_controller(drag);

        let pinch = gtk::GestureZoom::new();
        let base = std::rc::Rc::new(Cell::new(1.0));
        let (weak, b) = (self.downgrade(), base.clone());
        pinch.connect_begin(move |_, _| {
            if let Some(view) = weak.upgrade() {
                b.set(view.effective_scale());
            }
        });
        let weak = self.downgrade();
        pinch.connect_scale_changed(move |gesture, delta| {
            if let Some(view) = weak.upgrade() {
                view.zoom_to(base.get() * delta, gesture.bounding_box_center());
            }
        });
        self.add_controller(pinch);

        let click = gtk::GestureClick::new();
        let weak = self.downgrade();
        click.connect_pressed(move |_, presses, x, y| {
            if presses == 2
                && let Some(view) = weak.upgrade()
            {
                if view.imp().scale.get() == 0.0 {
                    view.zoom_to(1.0, Some((x, y)));
                } else {
                    view.fit();
                }
            }
        });
        self.add_controller(click);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_and_clamps() {
        assert_eq!(fit_scale((600.0, 400.0), (6000.0, 4000.0)), 0.1);
        assert_eq!(fit_scale((6000.0, 4000.0), (160.0, 120.0)), 3.0);
        assert_eq!(clamp_axis(0.9, 100.0, 50.0), 0.5);
        assert_eq!(clamp_axis(0.0, 100.0, 200.0), 0.25);
        assert_eq!(clamp_axis(1.0, 100.0, 200.0), 0.75);
    }
}
