//! La ventana entera con la cámara de demostración. Necesita un servidor gráfico:
//!
//! ```sh
//! gtk4-broadwayd :9 &
//! GDK_BACKEND=broadway BROADWAY_DISPLAY=:9 cargo test -p canondox-gui -- --ignored la_ventana
//! ```
use crate::{bus::Act, control::takes_space, dialogs, window::Window};
use adw::prelude::*;
use canondox_core::{
    FileId,
    session::{Command, Event},
};
use gtk::{gio, glib};
use std::{
    path::Path,
    time::{Duration, Instant},
};

/// Atiende la interfaz hasta que se cumpla `done`.
#[track_caller]
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    let context = glib::MainContext::default();
    // Un temporizador propio evita que `iteration` se quede esperando.
    let tick = glib::timeout_add_local(Duration::from_millis(20), || glib::ControlFlow::Continue);
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "no llegó: {what}"
        );
        context.iteration(true);
    }
    tick.remove();
}

fn selected(window: &Window) -> Vec<FileId> {
    let items = window.0.gallery.selected();
    items.iter().map(|i| i.id().clone()).collect()
}

fn names_under(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        if entry.path().is_dir() {
            names.extend(names_under(&entry.path()));
        } else {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    names
}

/// GTK solo funciona en un hilo, así que todo va en una prueba.
#[test]
#[ignore = "necesita un servidor gráfico"]
fn la_ventana_con_la_demostracion() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"] {
        // SAFETY: con el filtro indicado arriba no hay otras pruebas leyendo el entorno.
        unsafe { std::env::set_var(name, dir.path().join(name)) };
    }
    let app = adw::Application::builder()
        .application_id("dev.canondox.Prueba")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let window = Window::new(&app, true);
    window.present();
    let inner = &window.0;
    let gallery = &inner.gallery;
    until("la lista", || gallery.new_files().len() > 40);
    assert!(!gallery.offers_retry());

    // Un cambio de ajustes recarga la lista de perfiles.
    inner.store.update_options(|o| {
        o.session = "Boda".into();
        o.destination = dir.path().join("fotos");
    });

    // Volver a leer la tarjeta conserva la selección.
    gallery.select_first(3);
    let before = selected(&window);
    assert!(!before.is_empty());
    let old = gallery.item(&before[0]);
    inner.bus.send(Act::Send(Command::ListFiles));
    until("la lista nueva", || {
        let item = gallery.item(&before[0]);
        item.is_some() && item != old
    });
    until("la selección repuesta", || !selected(&window).is_empty());
    assert_eq!(selected(&window), before);

    // Una lectura fallida se explica y se puede repetir.
    window.dispatch(&Event::FilesReset);
    window.dispatch(&Event::Failed {
        action: "Listar archivos".into(),
        message: "tarjeta dañada".into(),
    });
    until("el botón de reintentar", || gallery.offers_retry());
    inner.bus.send(Act::Send(Command::ListFiles));
    until("la lista otra vez", || {
        gallery.new_files().len() > 40 && !gallery.offers_retry()
    });

    // La tira de capturas recibe sus miniaturas.
    inner.bus.send(Act::ShowPage("control"));
    inner.bus.send(Act::Send(Command::Capture));
    until("la miniatura", || inner.control.strip_has_picture());

    // Subir y eliminar cuentan como trabajo en curso hasta que terminan.
    let source = dir.path().join("SUBIR.TXT");
    std::fs::write(&source, "hola").unwrap();
    inner.bus.send(Act::Send(Command::Upload {
        folder: before[0].folder.clone(),
        sources: vec![source],
    }));
    inner.bus.send(Act::DeleteConfirmed(before.clone()));
    assert!(window.busy().uploading && window.busy().deleting);
    until("el final", || dialogs::busy_text(&window.busy()).is_none());
    assert!(gallery.item(&before[0]).is_none());

    // Lo que se elimina mientras espera su descarga se elimina después de descargarse.
    let files: Vec<_> = gallery.new_files().into_iter().take(6).collect();
    let ids: Vec<_> = files.iter().map(|f| f.id.clone()).collect();
    for batch in files.chunks(3) {
        inner.bus.send(Act::Download {
            files: batch.to_vec(),
            options: None,
        });
    }
    inner.bus.send(Act::DeleteConfirmed(ids.clone()));
    until("las descargas y los borrados", || {
        dialogs::busy_text(&window.busy()).is_none()
    });
    until("la galería sin ellos", || {
        ids.iter().all(|id| gallery.item(id).is_none())
    });
    let copies = names_under(&dir.path().join("fotos"));
    assert!(ids.iter().all(|id| copies.contains(&id.name)), "{copies:?}");

    // Quién se queda con la barra espaciadora.
    assert!(takes_space(gtk::Button::new().upcast_ref()));
    assert!(takes_space(adw::SwitchRow::new().upcast_ref()));
    assert!(!takes_space(gtk::DrawingArea::new().upcast_ref()));

    // Perder la cámara sin aviso no deja la cola a medias.
    inner.bus.send(Act::Download {
        files: gallery.new_files(),
        options: None,
    });
    assert!(inner.downloads.queue().busy());
    window.session_ended(Some("se perdió la conexión".into()));
    assert!(!inner.downloads.queue().busy());
    assert_eq!(dialogs::busy_text(&window.busy()), None);

    // Salir mientras graba lo explica, y espera a que la cámara termine.
    let window = Window::new(&app, true);
    window.present();
    let inner = &window.0;
    until("la segunda conexión", || {
        inner.gallery.new_files().len() > 10
    });
    inner.bus.send(Act::Send(Command::Movie(true)));
    until("la grabación", || window.busy().recording);
    window.begin_close();
    assert!(inner.window.is_visible(), "se explica la espera");
    until("el cierre", || !window.busy().recording);
}
