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
#[cfg(test)]
mod window_test;
mod zoom;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::{cell::RefCell, rc::Rc};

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

    let open: Rc<RefCell<Option<window::Window>>> = Rc::default();
    close_on_signals(&app, open.clone());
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

/// Un SIGINT, SIGTERM o SIGHUP (Ctrl+C, cierre de sesión) cierra la cámara antes de salir: si el
/// proceso muere sin más, puede quedar bloqueada, grabando o con el obturador abierto. El segundo
/// no espera.
fn close_on_signals(app: &adw::Application, open: Rc<RefCell<Option<window::Window>>>) {
    let (tx, rx) = async_channel::bounded(1);
    let handler = move || {
        if tx.try_send(()).is_err() {
            std::process::exit(130);
        }
    };
    if let Err(e) = ctrlc::set_handler(handler) {
        tracing::warn!("no se atenderán las señales de cierre: {e}");
        return;
    }
    let app = app.clone();
    glib::spawn_future_local(async move {
        // Solo se lee una vez: con el canal lleno o cerrado, la siguiente señal fuerza la salida.
        if rx.recv().await.is_ok() {
            drop(rx);
            let window = open.borrow().clone();
            match window {
                Some(window) => window.begin_close(),
                None => app.quit(),
            }
        }
    });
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
