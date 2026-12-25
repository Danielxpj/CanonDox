//! Diálogo de preferencias.
use crate::{fmt, store::Store, thumbs};
use adw::prelude::*;
use gtk::{gio, glib};

const THEMES: [(&str, &str); 3] = [
    ("sistema", "Seguir al sistema"),
    ("claro", "Claro"),
    ("oscuro", "Oscuro"),
];

pub fn apply_theme(name: &str) {
    adw::StyleManager::default().set_color_scheme(match name {
        "claro" => adw::ColorScheme::ForceLight,
        "oscuro" => adw::ColorScheme::ForceDark,
        _ => adw::ColorScheme::Default,
    });
}

pub fn show(parent: &impl IsA<gtk::Widget>, store: &Store) {
    let (settings, ui) = (store.settings(), store.ui());

    let connect = adw::SwitchRow::builder()
        .title("Conectar automáticamente")
        .subtitle("Abre la cámara en cuanto se detecta")
        .active(settings.connect_on_start)
        .build();
    let s = store.clone();
    connect.connect_active_notify(move |row| {
        let on = row.is_active();
        s.update(|x| x.connect_on_start = on);
    });
    let camera = adw::PreferencesGroup::builder().title("Cámara").build();
    camera.add(&connect);

    let theme = adw::ComboRow::builder()
        .title("Estilo")
        .model(&gtk::StringList::new(&THEMES.map(|t| t.1)))
        .build();
    if let Some(at) = THEMES.iter().position(|t| t.0 == ui.theme) {
        theme.set_selected(at as u32);
    }
    let s = store.clone();
    theme.connect_selected_notify(move |row| {
        if let Some((name, _)) = THEMES.get(row.selected() as usize) {
            apply_theme(name);
            s.update_ui(|u| u.theme = (*name).into());
        }
    });
    let notify = adw::SwitchRow::builder()
        .title("Avisar al terminar una descarga")
        .subtitle("Con una notificación si la ventana no está a la vista")
        .active(ui.notify)
        .build();
    let s = store.clone();
    notify.connect_active_notify(move |row| {
        let on = row.is_active();
        s.update_ui(|u| u.notify = on);
    });
    let look = adw::PreferencesGroup::builder().title("Interfaz").build();
    look.add(&theme);
    look.add(&notify);

    let cache = adw::ActionRow::builder()
        .title("Miniaturas guardadas")
        .subtitle("Calculando…")
        .build();
    let clear = gtk::Button::builder()
        .label("Vaciar")
        .valign(gtk::Align::Center)
        .build();
    cache.add_suffix(&clear);
    let measure = |row: &adw::ActionRow| {
        let row = row.clone();
        glib::spawn_future_local(async move {
            if let Ok(bytes) = gio::spawn_blocking(thumbs::disk_usage).await {
                row.set_subtitle(&format!(
                    "{} en el equipo; evitan volver a leerlas de la cámara",
                    fmt::size(bytes)
                ));
            }
        });
    };
    measure(&cache);
    let row = cache.clone();
    clear.connect_clicked(move |_| {
        let row = row.clone();
        glib::spawn_future_local(async move {
            if gio::spawn_blocking(thumbs::clear_disk).await.is_ok() {
                measure(&row);
            }
        });
    });
    let storage = adw::PreferencesGroup::builder()
        .title("Almacenamiento")
        .description("El destino y los perfiles de descarga se configuran en la página Descargas.")
        .build();
    storage.add(&cache);

    let page = adw::PreferencesPage::new();
    for group in [&camera, &look, &storage] {
        page.add(group);
    }
    let dialog = adw::PreferencesDialog::builder()
        .title("Preferencias")
        .build();
    dialog.add(&page);
    dialog.present(Some(parent));
}
