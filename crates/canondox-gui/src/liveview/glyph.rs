//! Iconos propios trazados con GSK: no dependen del tema de iconos y siguen el color del texto.
use gtk::{glib, graphene, gsk, prelude::*, subclass::prelude::*};
use std::cell::RefCell;

const SIZE: i32 = 16;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Glyph {
        pub path: RefCell<Option<gsk::Path>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Glyph {
        const NAME: &'static str = "CanondoxGlyph";
        type Type = super::Glyph;
        type ParentType = gtk::Widget;
        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("image");
            klass.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl ObjectImpl for Glyph {}

    impl WidgetImpl for Glyph {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (SIZE, SIZE, -1, -1)
        }
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let path = self.path.borrow();
            let Some(path) = path.as_ref() else { return };
            let w = self.obj();
            snapshot.save();
            snapshot.translate(&graphene::Point::new(
                ((w.width() - SIZE) / 2) as f32,
                ((w.height() - SIZE) / 2) as f32,
            ));
            let stroke = gsk::Stroke::new(1.5);
            stroke.set_line_join(gsk::LineJoin::Round);
            stroke.set_line_cap(gsk::LineCap::Round);
            snapshot.append_stroke(path, &stroke, &w.color());
            snapshot.restore();
        }
    }
}

glib::wrapper! {
    pub struct Glyph(ObjectSubclass<imp::Glyph>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Glyph {
    pub const GRID: &str =
        "M1.5 2.5H14.5V13.5H1.5Z M6 2.5V13.5 M10 2.5V13.5 M1.5 6H14.5 M1.5 10H14.5";
    pub const ASPECT: &str =
        "M1.5 5V2.5H4 M12 2.5H14.5V5 M14.5 11V13.5H12 M4 13.5H1.5V11 M5 5.5H11V10.5H5Z";
    pub const HISTOGRAM: &str =
        "M1.5 13.5C4.5 13.5 4 3 6.5 3C9 3 8.5 9 10.5 9C12.5 9 12 13.5 14.5 13.5Z";
    pub const ZEBRA: &str =
        "M2.5 2.5H13.5V13.5H2.5Z M2.5 8L8 2.5 M2.5 13.5L13.5 2.5 M8 13.5L13.5 8";
    pub const PEAKING: &str = "M1.5 13L6 4.5L8.8 9.5L10.6 6.8L14.5 13Z M11.5 2.5H11.6";

    /// `path` en sintaxis SVG sobre un lienzo de 16×16.
    pub fn new(path: &str) -> Self {
        let glyph: Self = glib::Object::new();
        match gsk::Path::parse(path) {
            Ok(p) => {
                glyph.imp().path.replace(Some(p));
            }
            Err(e) => tracing::warn!("icono no válido: {e}"),
        }
        glyph
    }
}
