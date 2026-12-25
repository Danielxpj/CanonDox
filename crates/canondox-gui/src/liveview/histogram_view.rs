//! Panel del histograma: RGB mezclado en modo pantalla y luma como línea.
use super::analysis::Histogram;
use gtk::{gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};
use std::cell::RefCell;

const WIDTH: i32 = 224;
const HEIGHT: i32 = 92;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct HistogramView {
        pub data: RefCell<Option<Box<Histogram>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for HistogramView {
        const NAME: &'static str = "CanondoxHistogram";
        type Type = super::HistogramView;
        type ParentType = gtk::Widget;
        fn class_init(klass: &mut Self::Class) {
            klass.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for HistogramView {}

    impl WidgetImpl for HistogramView {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let size = if orientation == gtk::Orientation::Horizontal {
                WIDTH
            } else {
                HEIGHT
            };
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let (w, h) = (self.obj().width() as f32, self.obj().height() as f32);
            let guide = gdk::RGBA::new(1.0, 1.0, 1.0, 0.10);
            for i in 1..4 {
                let x = (w * i as f32 / 4.0).round();
                snapshot.append_color(&guide, &graphene::Rect::new(x, 0.0, 1.0, h));
            }
            let data = self.data.borrow();
            let Some(data) = data.as_ref() else { return };
            let peak = data.peak() as f32;
            let fill = |bins: &[u32; 256], color: gdk::RGBA| {
                snapshot.append_fill(
                    &curve(bins, peak, w, h, true),
                    gsk::FillRule::Winding,
                    &color,
                );
            };
            snapshot.push_blend(gsk::BlendMode::Screen);
            snapshot.push_blend(gsk::BlendMode::Screen);
            fill(&data.red, gdk::RGBA::new(0.88, 0.20, 0.22, 1.0));
            snapshot.pop();
            fill(&data.green, gdk::RGBA::new(0.16, 0.70, 0.32, 1.0));
            snapshot.pop();
            snapshot.pop();
            fill(&data.blue, gdk::RGBA::new(0.18, 0.42, 0.95, 1.0));
            snapshot.pop();
            snapshot.append_stroke(
                &curve(&data.luma, peak, w, h, false),
                &gsk::Stroke::new(1.25),
                &gdk::RGBA::new(1.0, 1.0, 1.0, 0.9),
            );
        }
    }

    /// Agrupa de a dos niveles y usa raíz cuadrada para que las zonas con pocos píxeles se vean.
    fn curve(bins: &[u32; 256], peak: f32, w: f32, h: f32, closed: bool) -> gsk::Path {
        let path = gsk::PathBuilder::new();
        let point = |i: usize, pair: &[u32]| {
            let v = (pair.iter().copied().max().unwrap_or(0) as f32 / peak)
                .min(1.0)
                .sqrt();
            (w * i as f32 / 127.0, h - v * (h - 2.0))
        };
        if closed {
            path.move_to(0.0, h);
        }
        for (i, pair) in bins.as_chunks::<2>().0.iter().enumerate() {
            let (x, y) = point(i, pair);
            if i == 0 && !closed {
                path.move_to(x, y);
            } else {
                path.line_to(x, y);
            }
        }
        if closed {
            path.line_to(w, h);
            path.close();
        }
        path.to_path()
    }
}

glib::wrapper! {
    pub struct HistogramView(ObjectSubclass<imp::HistogramView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl HistogramView {
    pub fn new() -> Self {
        let view: Self = glib::Object::new();
        view.set_overflow(gtk::Overflow::Hidden);
        view.update_property(&[gtk::accessible::Property::Label("Histograma")]);
        view
    }

    pub fn set_data(&self, data: Option<Box<Histogram>>) {
        self.imp().data.replace(data);
        self.queue_draw();
    }
}
