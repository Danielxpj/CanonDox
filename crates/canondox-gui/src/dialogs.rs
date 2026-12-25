//! Diálogos cortos: confirmaciones, carpetas, subida, atajos y «Acerca de».
use crate::{APP_ID, fmt};
use adw::prelude::*;
use gtk::glib;
use std::path::PathBuf;

/// Confirma una acción irreversible; `run` solo se llama si se acepta.
pub fn confirm_destructive(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    body: &str,
    accept: &str,
    run: impl FnOnce() + 'static,
) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_responses(&[("no", "Cancelar"), ("si", accept)]);
    dialog.set_response_appearance("si", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("no"));
    dialog.set_close_response("no");
    let parent = parent.clone().upcast::<gtk::Widget>();
    glib::spawn_future_local(async move {
        if dialog.choose_future(Some(&parent)).await == "si" {
            run();
        }
    });
}

/// `waiting` son los que esperan a descargarse: solo se eliminan si eso sale bien.
pub fn delete_text(
    files: usize,
    bytes: u64,
    not_downloaded: usize,
    waiting: usize,
) -> (String, String) {
    let heading = if files == 1 {
        "¿Eliminar 1 archivo de la cámara?".to_owned()
    } else {
        format!("¿Eliminar {} archivos de la cámara?", fmt::count(files))
    };
    let warning = match not_downloaded {
        0 if waiting == files => {
            "Se están descargando: cada uno se eliminará solo cuando tenga su copia.".to_owned()
        }
        0 if waiting > 0 => format!(
            "Los demás tienen copia en este equipo; {} por descargar se eliminarán solo cuando la tengan.",
            fmt::count(waiting)
        ),
        0 => "Todos tienen copia en este equipo.".to_owned(),
        n if n == files && n == 1 => "Todavía no se ha descargado a este equipo.".to_owned(),
        n if n == files => "Ninguno se ha descargado a este equipo.".to_owned(),
        1 => "1 de ellos todavía no se ha descargado a este equipo.".to_owned(),
        n => format!(
            "{} de ellos todavía no se han descargado a este equipo.",
            fmt::count(n)
        ),
    };
    (
        heading,
        format!(
            "Se liberarán {} en la tarjeta. Esta acción no se puede deshacer.\n\n{warning}",
            fmt::size(bytes)
        ),
    )
}

/// Trabajo en curso que se perdería al cerrar la conexión.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Busy {
    /// Archivos por descargar, contando los de la descarga automática.
    pub downloads: usize,
    pub sequence: bool,
    pub recording: bool,
    pub shooting: bool,
    pub uploading: bool,
    pub deleting: bool,
}

/// Texto para confirmar el cierre, o `None` si no hay nada que interrumpir.
pub fn busy_text(busy: &Busy) -> Option<String> {
    let mut lines = Vec::new();
    match busy.downloads {
        0 => {}
        1 => lines.push("Falta 1 archivo por descargar; seguirá en la cámara.".to_owned()),
        n => lines.push(format!(
            "Faltan {} archivos por descargar; seguirán en la cámara.",
            fmt::count(n)
        )),
    }
    for (on, text) in [
        (
            busy.sequence,
            "Hay una secuencia de disparo en marcha; se interrumpirá.",
        ),
        (
            busy.recording,
            "La cámara está grabando; se detendrá la grabación.",
        ),
        (
            busy.shooting,
            "Hay un disparo en curso; se esperará a que termine.",
        ),
        (
            busy.uploading,
            "Hay archivos subiendo; los que falten no se subirán.",
        ),
        (
            busy.deleting,
            "Hay archivos eliminándose; los que falten seguirán en la cámara.",
        ),
    ] {
        if on {
            lines.push(text.to_owned());
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Pide un texto; `valid` decide si se puede aceptar.
pub fn ask_text(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    label: &str,
    initial: &str,
    accept: &str,
    valid: impl Fn(&str) -> bool + 'static,
    run: impl FnOnce(String) + 'static,
) {
    let entry = adw::EntryRow::builder().title(label).text(initial).build();
    let list = boxed_list();
    list.append(&entry);
    let dialog = input_dialog(heading, None, accept, &list);
    dialog.set_response_enabled("si", valid(initial.trim()));
    let weak = dialog.downgrade();
    entry.connect_changed(move |e| {
        if let Some(dialog) = weak.upgrade() {
            dialog.set_response_enabled("si", valid(e.text().trim()));
        }
    });
    entry.set_activates_default(true);
    let parent = parent.clone().upcast::<gtk::Widget>();
    glib::spawn_future_local(async move {
        if dialog.choose_future(Some(&parent)).await == "si" {
            run(entry.text().trim().to_owned());
        }
    });
}

fn boxed_list() -> gtk::ListBox {
    gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build()
}

fn input_dialog(
    heading: &str,
    body: Option<&str>,
    accept: &str,
    child: &impl IsA<gtk::Widget>,
) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::new(Some(heading), body);
    dialog.set_extra_child(Some(child));
    dialog.add_responses(&[("no", "Cancelar"), ("si", accept)]);
    dialog.set_response_appearance("si", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("si"));
    dialog.set_close_response("no");
    dialog
}

fn folder_row(title: &str, folders: &[String], selected: Option<&str>) -> adw::ComboRow {
    let names: Vec<&str> = folders.iter().map(String::as_str).collect();
    let row = adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(&names))
        .build();
    if let Some(at) = selected.and_then(|s| folders.iter().position(|f| f == s)) {
        row.set_selected(at as u32);
    }
    row
}

pub fn valid_folder_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
}

/// `run` recibe la carpeta superior y el nombre nuevo.
pub fn new_folder(
    parent: &impl IsA<gtk::Widget>,
    parents: Vec<String>,
    selected: Option<String>,
    run: impl FnOnce(String, String) + 'static,
) {
    let list = boxed_list();
    let place = folder_row("Dentro de", &parents, selected.as_deref());
    let name = adw::EntryRow::builder()
        .title("Nombre de la carpeta")
        .activates_default(true)
        .build();
    list.append(&place);
    list.append(&name);
    let dialog = input_dialog(
        "Crear carpeta en la cámara",
        Some("La cámara solo muestra en su pantalla las carpetas con nombres como 101CANON."),
        "Crear",
        &list,
    );
    dialog.set_response_enabled("si", false);
    let weak = dialog.downgrade();
    name.connect_changed(move |e| {
        if let Some(dialog) = weak.upgrade() {
            dialog.set_response_enabled("si", valid_folder_name(e.text().trim()));
        }
    });
    let widget = parent.clone().upcast::<gtk::Widget>();
    glib::spawn_future_local(async move {
        if dialog.choose_future(Some(&widget)).await == "si"
            && let Some(folder) = parents.get(place.selected() as usize)
        {
            run(folder.clone(), name.text().trim().to_owned());
        }
    });
}

/// `run` recibe la carpeta elegida.
pub fn upload(
    parent: &impl IsA<gtk::Widget>,
    sources: &[PathBuf],
    folders: Vec<String>,
    selected: Option<String>,
    run: impl FnOnce(String) + 'static,
) {
    let list = boxed_list();
    let row = folder_row("Carpeta de destino", &folders, selected.as_deref());
    list.append(&row);
    let mut names: Vec<String> = sources
        .iter()
        .take(4)
        .filter_map(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
        .collect();
    if sources.len() > 4 {
        names.push(format!("y {} más", sources.len() - 4));
    }
    let dialog = input_dialog(
        &format!("Subir {} a la cámara", fmt::files(sources.len())),
        Some(&names.join("\n")),
        "Subir",
        &list,
    );
    let widget = parent.clone().upcast::<gtk::Widget>();
    glib::spawn_future_local(async move {
        if dialog.choose_future(Some(&widget)).await == "si"
            && let Some(folder) = folders.get(row.selected() as usize)
        {
            run(folder.clone());
        }
    });
}

pub fn about(parent: &impl IsA<gtk::Widget>) {
    adw::AboutDialog::builder()
        .application_name("CanonDox")
        .application_icon(APP_ID)
        .version(env!("CARGO_PKG_VERSION"))
        .developer_name("Proyecto CanonDox")
        .comments(
            "Descarga, organiza y controla tu cámara Canon por USB: fotos y videos, \
             vista en vivo, ajustes y secuencias de disparo.",
        )
        .license_type(gtk::License::Gpl30)
        .build()
        .present(Some(parent));
}

const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    (
        "General",
        &[
            ("Galería", "<Control>1"),
            ("Descargas", "<Control>2"),
            ("Control remoto", "<Control>3"),
            ("Ajustes de la cámara", "<Control>4"),
            ("Actualizar la lista", "F5"),
            ("Preferencias", "<Control>comma"),
            ("Atajos de teclado", "<Control>question"),
            ("Salir", "<Control>q"),
        ],
    ),
    (
        "Galería",
        &[
            ("Buscar", "<Control>f"),
            ("Ver en grande", "Return"),
            ("Descargar la selección", "<Control>d"),
            ("Descargar en otra carpeta", "<Shift><Control>d"),
            ("Eliminar de la cámara", "Delete"),
            ("Seleccionar todo", "<Control>a"),
            ("Quitar la selección", "<Shift><Control>a"),
            ("Invertir la selección", "<Control>i"),
            ("Seleccionar lo no descargado", "<Control>n"),
            ("Agrandar miniaturas", "<Control>plus"),
            ("Reducir miniaturas", "<Control>minus"),
            ("Mostrar el panel lateral", "F9"),
        ],
    ),
    (
        "Vista en grande",
        &[
            ("Anterior", "Left"),
            ("Siguiente", "Right"),
            ("Acercar", "plus"),
            ("Alejar", "minus"),
            ("Ajustar a la ventana", "0"),
            ("Tamaño real", "1"),
            ("Descargar", "d"),
            ("Mostrar los datos de la toma", "i"),
            ("Volver a la galería", "Escape"),
        ],
    ),
];

pub fn shortcuts(parent: &impl IsA<gtk::Widget>) {
    let dialog = adw::ShortcutsDialog::new();
    for (title, items) in SHORTCUTS {
        let section = adw::ShortcutsSection::new(Some(title));
        for (label, accelerator) in *items {
            section.add(adw::ShortcutsItem::new(label, accelerator));
        }
        dialog.add(section);
    }
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_states_count_and_risk() {
        let (heading, body) = delete_text(12, 1_000_000, 3, 0);
        assert_eq!(heading, "¿Eliminar 12 archivos de la cámara?");
        assert!(body.contains("3 de ellos todavía no"));
        assert!(delete_text(1, 1, 0, 0).0.contains("1 archivo "));
    }

    #[test]
    fn deleting_says_what_is_still_downloading() {
        assert!(delete_text(2, 1, 0, 0).1.contains("Todos tienen copia"));
        assert!(!delete_text(2, 1, 0, 2).1.contains("tienen copia"));
        assert!(!delete_text(3, 1, 0, 1).1.contains("Todos tienen copia"));
    }

    #[test]
    fn closing_mentions_everything_in_progress() {
        assert_eq!(busy_text(&Busy::default()), None);
        let text = |change: fn(&mut Busy)| {
            let mut busy = Busy::default();
            change(&mut busy);
            busy_text(&busy).unwrap()
        };
        assert!(text(|b| b.downloads = 1).contains("1 archivo por"));
        assert!(text(|b| b.sequence = true).contains("secuencia"));
        assert!(text(|b| b.recording = true).contains("grabando"));
        assert!(text(|b| b.shooting = true).contains("disparo"));
        assert!(text(|b| b.uploading = true).contains("subiendo"));
        let both = text(|b| {
            b.downloads = 3;
            b.deleting = true;
        });
        assert_eq!(both.lines().count(), 2);
    }

    #[test]
    fn folder_names() {
        assert!(valid_folder_name("101CANON"));
        for bad in ["", ".", "..", "a/b", "a\\b"] {
            assert!(!valid_folder_name(bad));
        }
    }
}
