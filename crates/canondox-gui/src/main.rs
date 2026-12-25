//! CanonDox: interfaz gráfica.
mod bus;
mod camera_menu;
mod captura;
mod config_page;
mod connection;
mod control;
mod dialogs;
mod downloads;
mod exif_info;
mod fmt;
mod gallery;
mod imaging;
mod item;
mod liveview;
mod prefs;
mod query;
mod queue;
mod store;
mod thumbs;
mod tile;
mod viewer;
mod window;
mod zoom;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;

pub const APP_ID: &str = "dev.canondox.CanonDox";

fn main() -> glib::ExitCode {
    // La aplicación está solo en español: así también lo están los textos que pone GTK.
    // SAFETY: todavía no hay otros hilos que puedan leer el entorno.
    unsafe { std::env::set_var("LANGUAGE", "es") };
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                "canondox=info,canondox_core=info,canondox_gui=info,warn".into()
            }),
        )
        .with_writer(std::io::stderr)
        .init();

    let demo = std::env::args().skip(1).any(|a| a == "--demo");
    // La demostración convive con una ventana real ya abierta.
    let flags = if demo {
        gio::ApplicationFlags::NON_UNIQUE
    } else {
        gio::ApplicationFlags::empty()
    };
    glib::set_application_name("CanonDox");
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(flags)
        .build();
    app.add_main_option(
        "demo",
        glib::Char::from(0),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        "Usa una cámara simulada, sin hardware",
        None,
    );
    app.connect_startup(|_| load_resources());

    let open: RefCell<Option<window::Window>> = RefCell::default();
    app.connect_activate(move |app| {
        let mut open = open.borrow_mut();
        if let Some(window) = &*open {
            window.present();
            return;
        }
        let window = window::Window::new(app, demo);
        window.present();
        if let Some(dir) = captura::requested() {
            captura::run(window.clone(), dir);
        }
        *open = Some(window);
    });
    app.run()
}

fn load_resources() {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let css = gtk::CssProvider::new();
    css.load_from_string(include_str!("style.css"));
    gtk::style_context_add_provider_for_display(
        &display,
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    // Al ejecutar desde el código fuente el icono aún no está instalado en el sistema.
    if cfg!(debug_assertions) {
        gtk::IconTheme::for_display(&display)
            .add_search_path(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/icons"));
    }
}
