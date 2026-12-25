//! Provisional: la página real de control remoto reemplaza este archivo.
use canondox_core::session::{Event, Session};
use gtk::prelude::*;

#[derive(Clone)]
pub struct ControlPage {
    root: adw::StatusPage,
}

impl ControlPage {
    pub fn new() -> Self {
        Self {
            root: adw::StatusPage::builder()
                .icon_name("camera-photo-symbolic")
                .title("Control remoto")
                .build(),
        }
    }
    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }
    pub fn set_session(&self, _session: Option<Session>) {}
    pub fn handle_event(&self, _event: &Event) {}
    pub fn set_active(&self, _active: bool) {}
}
