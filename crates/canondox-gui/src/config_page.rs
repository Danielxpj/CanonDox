//! Provisional: la página real de ajustes de la cámara reemplaza este archivo.
use canondox_core::session::{Event, Session};
use gtk::prelude::*;

#[derive(Clone)]
pub struct ConfigPage {
    root: adw::StatusPage,
}

impl ConfigPage {
    pub fn new() -> Self {
        Self {
            root: adw::StatusPage::builder()
                .icon_name("emblem-system-symbolic")
                .title("Ajustes de la cámara")
                .build(),
        }
    }
    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }
    pub fn set_session(&self, _session: Option<Session>) {}
    pub fn handle_event(&self, _event: &Event) {}
}
