//! Botón de la barra superior con el estado de la cámara: batería, objetivo y tarjetas.
use crate::fmt;
use adw::prelude::*;
use canondox_core::{CameraInfo, StorageInfo};
use gtk::pango;

#[derive(Clone)]
pub struct CameraMenu {
    button: gtk::MenuButton,
    model: gtk::Label,
    battery: gtk::Image,
    battery_text: gtk::Label,
    title: gtk::Label,
    facts: gtk::Box,
    cards: gtk::Box,
}

/// Icono según el texto de la cámara ("75%", "Low"...).
fn battery_icon(text: &str) -> Option<String> {
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    let level: u32 = digits.parse().ok()?;
    Some(format!(
        "battery-level-{}-symbolic",
        (level.min(100) + 5) / 10 * 10
    ))
}

fn fact(label: &str, value: &str) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.append(
        &gtk::Label::builder()
            .label(label)
            .xalign(0.0)
            .css_classes(["dim-label"])
            .build(),
    );
    row.append(
        &gtk::Label::builder()
            .label(value)
            .xalign(1.0)
            .hexpand(true)
            .selectable(true)
            .focusable(false)
            .ellipsize(pango::EllipsizeMode::End)
            .tooltip_text(value)
            .build(),
    );
    row
}

fn card(storage: &StorageInfo) -> gtk::Box {
    let title = if storage.label.trim().is_empty() {
        "Tarjeta"
    } else {
        storage.label.trim()
    };
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    head.append(&gtk::Image::from_icon_name("media-flash-symbolic"));
    head.append(
        &gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["heading"])
            .build(),
    );
    if storage.read_only {
        head.append(
            &gtk::Image::builder()
                .icon_name("changes-prevent-symbolic")
                .tooltip_text("Protegida contra escritura")
                .build(),
        );
    }
    let box_ = gtk::Box::new(gtk::Orientation::Vertical, 6);
    box_.append(&head);
    let mut parts = Vec::new();
    if let (Some(total), Some(free)) = (storage.capacity_bytes, storage.free_bytes)
        && total > 0
    {
        let used = 1.0 - free.min(total) as f64 / total as f64;
        let bar = gtk::LevelBar::builder().value(used).build();
        // Los umbrales de fábrica pintan de verde lo lleno; aquí lleno es lo malo.
        bar.remove_offset_value(Some("low"));
        bar.remove_offset_value(Some("high"));
        bar.remove_offset_value(Some("full"));
        if used > 0.9 {
            bar.add_css_class("casi-llena");
        }
        box_.append(&bar);
        parts.push(format!(
            "{} libres de {}",
            fmt::size(free),
            fmt::size(total)
        ));
    }
    if let Some(images) = storage.free_images {
        parts.push(format!("≈ {} fotos", fmt::count(images as usize)));
    }
    if !parts.is_empty() {
        box_.append(
            &gtk::Label::builder()
                .label(parts.join(" · "))
                .xalign(0.0)
                .css_classes(["caption", "dim-label", "numeric"])
                .build(),
        );
    }
    box_
}

impl CameraMenu {
    pub fn new() -> Self {
        let model = gtk::Label::builder()
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        let battery = gtk::Image::new();
        let battery_text = gtk::Label::builder().css_classes(["numeric"]).build();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.append(&gtk::Image::from_icon_name("camera-photo-symbolic"));
        content.append(&model);
        content.append(&battery);
        content.append(&battery_text);

        let title = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["title-4"])
            .build();
        let facts = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let cards = gtk::Box::new(gtk::Orientation::Vertical, 14);
        let buttons = gtk::Box::new(gtk::Orientation::Vertical, 0);
        for (label, action) in [
            ("Actualizar la lista de archivos", "win.actualizar"),
            ("Ajustar el reloj de la cámara al del equipo", "win.reloj"),
            ("Desconectar", "win.desconectar"),
        ] {
            let button = gtk::Button::builder()
                .action_name(action)
                .css_classes(["flat"])
                .child(&gtk::Label::builder().label(label).xalign(0.0).build())
                .build();
            buttons.append(&button);
        }
        let body = gtk::Box::new(gtk::Orientation::Vertical, 14);
        body.add_css_class("menu-camara");
        body.append(&title);
        body.append(&facts);
        body.append(&cards);
        body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        body.append(&buttons);
        let popover = gtk::Popover::builder().child(&body).build();
        for button in std::iter::successors(buttons.first_child(), |w| w.next_sibling()) {
            if let Some(button) = button.downcast_ref::<gtk::Button>() {
                let popover = popover.downgrade();
                button.connect_clicked(move |_| {
                    if let Some(popover) = popover.upgrade() {
                        popover.popdown();
                    }
                });
            }
        }
        let button = gtk::MenuButton::builder()
            .child(&content)
            .popover(&popover)
            .tooltip_text("Estado de la cámara")
            .visible(false)
            .build();
        Self {
            button,
            model,
            battery,
            battery_text,
            title,
            facts,
            cards,
        }
    }

    pub fn widget(&self) -> &gtk::MenuButton {
        &self.button
    }

    pub fn set_info(&self, info: &CameraInfo) {
        self.button.set_visible(true);
        self.model
            .set_label(info.model.trim_start_matches("Canon ").trim());
        self.title.set_label(&info.model);
        let icon = info.battery.as_deref().and_then(battery_icon);
        self.battery.set_visible(icon.is_some());
        self.battery.set_icon_name(icon.as_deref());
        self.battery_text.set_visible(info.battery.is_some());
        self.battery_text
            .set_label(info.battery.as_deref().unwrap_or_default());
        clear(&self.facts);
        for (label, value) in [
            ("Batería", &info.battery),
            ("Objetivo", &info.lens),
            ("Firmware", &info.firmware),
            ("Número de serie", &info.serial),
            ("Puerto", &Some(info.port.clone())),
        ] {
            if let Some(value) = value.as_deref().filter(|v| !v.trim().is_empty()) {
                self.facts.append(&fact(label, value));
            }
        }
    }

    pub fn set_storages(&self, storages: &[StorageInfo]) {
        clear(&self.cards);
        for storage in storages {
            self.cards.append(&card(storage));
        }
    }

    pub fn hide(&self) {
        self.button.popdown();
        self.button.set_visible(false);
        clear(&self.cards);
    }

    #[doc(hidden)]
    pub fn popup(&self) {
        self.button.popup();
    }
}

fn clear(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_levels() {
        assert_eq!(
            battery_icon("75%").as_deref(),
            Some("battery-level-80-symbolic")
        );
        assert_eq!(
            battery_icon("100%").as_deref(),
            Some("battery-level-100-symbolic")
        );
        assert_eq!(battery_icon("Low"), None);
    }
}
