//! Celda de la galería: miniatura, insignias y casilla de selección.
use crate::{fmt, item::PhotoItem};
use canondox_core::FileKind;
use gtk::{gdk, glib, graphene, gsk, pango, prelude::*, subclass::prelude::*};
use std::cell::{Cell, RefCell};

mod thumb_imp {
    use super::*;

    #[derive(Default)]
    pub struct Thumb {
        pub texture: RefCell<Option<gdk::Texture>>,
        pub width: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Thumb {
        const NAME: &'static str = "CanondoxThumb";
        type Type = super::Thumb;
        type ParentType = gtk::Widget;
        fn class_init(class: &mut Self::Class) {
            class.set_css_name("miniatura");
        }
    }

    impl ObjectImpl for Thumb {}

    impl WidgetImpl for Thumb {
        fn measure(&self, orientation: gtk::Orientation, _for: i32) -> (i32, i32, i32, i32) {
            let width = self.width.get().max(1);
            let length = if orientation == gtk::Orientation::Horizontal {
                width
            } else {
                super::height_for(width)
            };
            (length, length, -1, -1)
        }
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(texture) = &*self.texture.borrow() else {
                return;
            };
            let (w, h) = (self.obj().width() as f32, self.obj().height() as f32);
            let (tw, th) = (texture.width() as f32, texture.height() as f32);
            // Las verticales se ven enteras; las apaisadas llenan la celda, lo que además tapa las
            // franjas negras que Canon agrega a sus miniaturas de 160x120.
            let scale = if th > tw {
                (w / tw).min(h / th)
            } else {
                (w / tw).max(h / th)
            };
            let (dw, dh) = (tw * scale, th * scale);
            let target = graphene::Rect::new((w - dw) / 2.0, (h - dh) / 2.0, dw, dh);
            let frame = graphene::Rect::new(0.0, 0.0, w, h);
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(frame, 8.0));
            snapshot.append_scaled_texture(texture, gsk::ScalingFilter::Trilinear, &target);
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct Thumb(ObjectSubclass<thumb_imp::Thumb>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

fn height_for(width: i32) -> i32 {
    width * 2 / 3
}

impl Thumb {
    fn set_size(&self, width: i32) {
        self.imp().width.set(width);
        self.queue_resize();
    }
    fn set_texture(&self, texture: Option<&gdk::Texture>) {
        self.imp().texture.replace(texture.cloned());
        self.queue_draw();
    }
}

mod imp {
    use super::*;

    pub struct Tile {
        pub thumb: Thumb,
        pub placeholder: gtk::Image,
        pub name: gtk::Label,
        pub detail: gtk::Label,
        pub kind: gtk::Label,
        pub video: gtk::Image,
        pub local: gtk::Image,
        pub day: gtk::Button,
        pub check: gtk::CheckButton,
        pub item: RefCell<Option<PhotoItem>>,
        pub handlers: RefCell<Vec<glib::SignalHandlerId>>,
        pub syncing: Cell<bool>,
    }

    impl Default for Tile {
        fn default() -> Self {
            Self {
                thumb: glib::Object::new(),
                placeholder: gtk::Image::builder().pixel_size(32).build(),
                name: gtk::Label::builder()
                    .ellipsize(pango::EllipsizeMode::Middle)
                    .css_classes(["caption"])
                    .build(),
                detail: gtk::Label::builder()
                    .ellipsize(pango::EllipsizeMode::End)
                    .css_classes(["caption", "dim-label", "numeric"])
                    .build(),
                kind: gtk::Label::builder().css_classes(["insignia"]).build(),
                video: gtk::Image::builder()
                    .icon_name("media-playback-start-symbolic")
                    .css_classes(["insignia-video"])
                    .halign(gtk::Align::Center)
                    .valign(gtk::Align::Center)
                    .build(),
                local: gtk::Image::builder()
                    .icon_name("object-select-symbolic")
                    .pixel_size(12)
                    .css_classes(["insignia-lista"])
                    .tooltip_text("Ya está en este equipo")
                    .halign(gtk::Align::End)
                    .valign(gtk::Align::End)
                    .margin_end(6)
                    .margin_bottom(6)
                    .build(),
                day: gtk::Button::builder()
                    .css_classes(["insignia-dia"])
                    .tooltip_text("Seleccionar todo este día")
                    .halign(gtk::Align::Start)
                    .valign(gtk::Align::End)
                    .margin_start(6)
                    .margin_bottom(6)
                    .focusable(false)
                    .build(),
                check: gtk::CheckButton::builder()
                    .css_classes(["selection-mode"])
                    .halign(gtk::Align::Start)
                    .valign(gtk::Align::Start)
                    .margin_start(3)
                    .margin_top(3)
                    .focusable(false)
                    .build(),
                item: RefCell::default(),
                handlers: RefCell::default(),
                syncing: Cell::new(false),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Tile {
        const NAME: &'static str = "CanondoxTile";
        type Type = super::Tile;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for Tile {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_orientation(gtk::Orientation::Vertical);
            obj.set_spacing(2);
            obj.set_halign(gtk::Align::Center);
            obj.add_css_class("foto");
            let overlay = gtk::Overlay::builder().child(&self.thumb).build();
            for widget in [
                self.placeholder.upcast_ref::<gtk::Widget>(),
                self.video.upcast_ref(),
                self.local.upcast_ref(),
                self.day.upcast_ref(),
                self.check.upcast_ref(),
            ] {
                overlay.add_overlay(widget);
            }
            self.kind.set_halign(gtk::Align::End);
            self.kind.set_valign(gtk::Align::Start);
            self.kind.set_margin_end(6);
            self.kind.set_margin_top(6);
            overlay.add_overlay(&self.kind);
            obj.append(&overlay);
            // Sin esto un nombre largo ensancharía la columna entera.
            for label in [&self.name, &self.detail] {
                label.set_width_chars(1);
                label.set_max_width_chars(1);
                label.set_hexpand(true);
                label.set_halign(gtk::Align::Fill);
                obj.append(label);
            }
        }
    }
    impl WidgetImpl for Tile {}
    impl BoxImpl for Tile {}
}

glib::wrapper! {
    pub struct Tile(ObjectSubclass<imp::Tile>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl Default for Tile {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Tile {
    pub fn set_size(&self, width: i32) {
        let imp = self.imp();
        imp.thumb.set_size(width);
        imp.detail.set_visible(width >= 150);
        imp.name.set_visible(width >= 110);
    }

    pub fn item(&self) -> Option<PhotoItem> {
        self.imp().item.borrow().clone()
    }

    pub fn set_texture(&self, texture: Option<&gdk::Texture>) {
        let imp = self.imp();
        imp.thumb.set_texture(texture);
        imp.placeholder.set_visible(texture.is_none());
    }

    pub fn set_selected(&self, selected: bool) {
        let imp = self.imp();
        imp.syncing.set(true);
        imp.check.set_active(selected);
        imp.syncing.set(false);
    }

    pub fn connect_check(&self, f: impl Fn(&Self, bool) + 'static) {
        let weak = self.downgrade();
        self.imp().check.connect_toggled(move |check| {
            if let Some(tile) = weak.upgrade()
                && !tile.imp().syncing.get()
            {
                f(&tile, check.is_active());
            }
        });
    }

    pub fn connect_day(&self, f: impl Fn(&PhotoItem) + 'static) {
        let weak = self.downgrade();
        self.imp().day.connect_clicked(move |_| {
            if let Some(item) = weak.upgrade().and_then(|t| t.item()) {
                f(&item);
            }
        });
    }

    pub fn bind(&self, item: &PhotoItem) {
        self.unbind();
        let imp = self.imp();
        let entry = item.entry();
        imp.item.replace(Some(item.clone()));
        imp.placeholder
            .set_icon_name(Some(fmt::kind_icon(entry.kind)));
        imp.video.set_visible(entry.kind == FileKind::Video);
        self.refresh();
        let handlers = ["downloaded", "starts-day", "grouped"].map(|property| {
            let weak = self.downgrade();
            item.connect_notify_local(Some(property), move |_, _| {
                if let Some(tile) = weak.upgrade() {
                    tile.refresh();
                }
            })
        });
        imp.handlers.replace(handlers.into());
    }

    pub fn unbind(&self) {
        let imp = self.imp();
        if let Some(item) = imp.item.take() {
            for handler in imp.handlers.take() {
                item.disconnect(handler);
            }
        }
    }

    fn refresh(&self) {
        let imp = self.imp();
        let Some(item) = self.item() else { return };
        let entry = item.entry();
        let sibling = item.sibling().filter(|_| item.grouped());
        let kind = match (entry.kind, &sibling) {
            (FileKind::Jpeg, None) | (FileKind::Other, None) => None,
            (kind, None) => Some(fmt::kind(kind).to_owned()),
            (kind, Some(other)) => {
                Some(format!("{} + {}", fmt::kind(other.kind()), fmt::kind(kind)))
            }
        };
        imp.kind.set_visible(kind.is_some());
        imp.kind.set_label(kind.as_deref().unwrap_or_default());
        let name = &entry.id.name;
        imp.name.set_label(match &sibling {
            Some(_) => name.rsplit_once('.').map_or(name.as_str(), |(s, _)| s),
            None => name,
        });
        let bytes = entry.size + sibling.as_ref().map_or(0, |s| s.entry().size);
        let time = entry
            .modified
            .map(|m| format!("{} · ", m.format("%H:%M")))
            .unwrap_or_default();
        imp.detail.set_label(&format!("{time}{}", fmt::size(bytes)));
        imp.local
            .set_visible(item.downloaded() && sibling.is_none_or(|s| s.downloaded()));
        let day = item.day().filter(|_| item.starts_day());
        imp.day.set_visible(day.is_some());
        if let Some(day) = day {
            imp.day
                .set_label(&fmt::day(day, chrono::Local::now().date_naive()));
        }
    }
}
