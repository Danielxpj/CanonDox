//! Depuración: con `CANONDOX_CAPTURA=<carpeta>` recorre la interfaz y guarda cada página en PNG.
//!
//! Pensado para `--demo` con un `XDG_CONFIG_HOME` de usar y tirar: descarga unos archivos.
use crate::{
    bus::Act,
    dialogs, prefs,
    window::{Situation, Window},
};
use adw::prelude::*;
use canondox_core::{CameraDescriptor, session::Command};
use gtk::{gio, glib};
use std::{path::PathBuf, time::Duration};

pub fn requested() -> Option<PathBuf> {
    std::env::var_os("CANONDOX_CAPTURA").map(PathBuf::from)
}

/// Busca en el árbol la pila que contiene la página `child`.
fn stack_with(root: &gtk::Widget, child: &str) -> Option<adw::ViewStack> {
    if let Some(stack) = root.downcast_ref::<adw::ViewStack>()
        && stack.child_by_name(child).is_some()
    {
        return Some(stack.clone());
    }
    let mut next = root.first_child();
    while let Some(widget) = next {
        if let Some(found) = stack_with(&widget, child) {
            return Some(found);
        }
        next = widget.next_sibling();
    }
    None
}

async fn wait(ms: u64) {
    glib::timeout_future(Duration::from_millis(ms)).await;
}

struct Camera {
    window: Window,
    dir: PathBuf,
}

impl Camera {
    async fn shot(&self, name: &str) {
        self.shot_of(self.window.0.window.upcast_ref(), name).await;
    }

    /// Un menú emergente tiene su propia superficie y no aparece en la ventana.
    async fn shot_of(&self, window: &gtk::Widget, name: &str) {
        wait(1200).await;
        let paintable = gtk::WidgetPaintable::new(Some(window));
        // Mientras hay cambios de tamaño pendientes el widget no entrega ningún nodo.
        let mut node = None;
        for _ in 0..60 {
            let snapshot = gtk::Snapshot::new();
            let (width, height) = (window.width(), window.height());
            paintable.snapshot(&snapshot, f64::from(width), f64::from(height));
            node = snapshot.to_node();
            if node.is_some() {
                break;
            }
            window.queue_draw();
            wait(50).await;
        }
        let (Some(node), Some(renderer)) = (node, window.native().and_then(|n| n.renderer()))
        else {
            tracing::error!("nada que capturar en {name}");
            return;
        };
        let path = self.dir.join(format!("{name}.png"));
        if let Err(e) = renderer.render_texture(node, None).save_to_png(&path) {
            tracing::error!("no se guardó {}: {e}", path.display());
        }
    }

    fn page(&self, name: &'static str) {
        self.window.0.bus.send(Act::ShowPage(name));
    }

    async fn dialog(&self, name: &str) {
        wait(1800).await;
        self.shot(name).await;
        if let Some(dialog) = self.window.0.window.visible_dialog() {
            dialog.force_close();
        }
        wait(1000).await;
    }

    async fn tour(&self) {
        let inner = &self.window.0;
        self.shot("01-galeria").await;
        inner.gallery.select_first(6);
        self.shot("02-seleccion").await;
        inner.camera.popup();
        if let Some(popover) = inner.camera.widget().popover() {
            self.shot_of(popover.upcast_ref(), "03-camara").await;
        }
        inner.camera.widget().popdown();
        self.page("descargas");
        self.shot("04-descargas").await;
        if let Some(item) = inner.gallery.model().item(2).and_downcast() {
            inner.bus.send(Act::Open(item));
            wait(2500).await;
            self.shot("05-visor").await;
            inner.nav.pop_to_tag("inicio");
        }
        inner.bus.send(Act::Download {
            files: inner.gallery.new_files().into_iter().take(40).collect(),
            options: None,
        });
        wait(400).await;
        self.shot("06-cola").await;
        for _ in 0..60 {
            if !inner.downloads.queue().busy() {
                break;
            }
            wait(500).await;
        }
        self.shot("07-terminada").await;
        self.page("control");
        self.shot("08-control").await;
        inner.bus.send(Act::Send(Command::LiveView(true)));
        for _ in 0..2 {
            inner.bus.send(Act::Send(Command::Capture));
        }
        wait(1500).await;
        self.shot("08-en-vivo").await;
        if let Some(panels) = stack_with(inner.window.upcast_ref(), "sequences") {
            panels.set_visible_child_name("sequences");
            self.shot("08-secuencias").await;
        }
        self.page("ajustes");
        self.shot("09-ajustes").await;
        self.page("galeria");
        prefs::show(&inner.window, &inner.store);
        self.dialog("10-preferencias").await;
        dialogs::shortcuts(&inner.window);
        self.dialog("11-atajos").await;
        dialogs::about(&inner.window);
        self.dialog("12-acerca").await;
        inner.bus.send(Act::Delete(inner.gallery.selected()));
        self.dialog("13-eliminar").await;

        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
        self.shot("20-galeria-oscura").await;
        self.page("descargas");
        self.shot("21-descargas-oscura").await;
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight);

        inner.window.set_default_size(400, 760);
        wait(2500).await;
        self.shot("30-descargas-estrecha").await;
        self.page("galeria");
        self.shot("31-galeria-estrecha").await;
        inner.window.set_default_size(1240, 800);
        wait(500).await;

        let camera = |port: &str| CameraDescriptor {
            model: "Canon EOS R10".into(),
            port: port.into(),
        };
        for (name, situation) in [
            ("40-sin-camara", Situation::NoCamera),
            ("41-iphone", Situation::Iphone),
            ("42-ocupada", Situation::Busy),
            (
                "43-perdida",
                Situation::Lost("se perdió la conexión".into()),
            ),
            (
                "44-varias",
                Situation::Available(vec![camera("usb:001,007"), camera("usb:002,003")]),
            ),
            (
                "45-conectando",
                Situation::Connecting("Canon EOS R10".into()),
            ),
            ("46-cerrando", Situation::Closing),
        ] {
            self.window.show_situation(&situation);
            self.shot(name).await;
        }
        inner.window.set_default_size(400, 760);
        wait(2500).await;
        self.window.show_situation(&Situation::NoCamera);
        self.shot("47-sin-camara-estrecha").await;
    }
}

pub fn run(window: Window, dir: PathBuf) {
    glib::spawn_future_local(async move {
        let target = dir.clone();
        if !matches!(
            gio::spawn_blocking(move || std::fs::create_dir_all(target)).await,
            Ok(Ok(()))
        ) {
            tracing::error!("no se pudo crear {}", dir.display());
            return;
        }
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }
        wait(5000).await;
        let camera = Camera { window, dir };
        camera.tour().await;
        camera.window.begin_close();
    });
}
