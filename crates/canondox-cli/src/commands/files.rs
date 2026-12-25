//! Archivos de la cámara: listar, borrar, subir y carpetas.
use super::{Downloaded, camera::done};
use crate::{
    args::{DeleteArgs, FilterArgs, FolderCommand, ListArgs},
    client::Client,
    failure::{Failure, OK, Outcome, PARTIAL},
    format,
    interrupt::confirm,
    output::{Output, note},
    parse, select,
};
use canondox_core::{
    FileEntry, FileId,
    session::{Command, Event},
};
use std::path::{Path, PathBuf};

/// Lista la tarjeta y aplica la selección. Devuelve también el total de archivos.
pub fn select(
    client: &mut Client,
    names: &[String],
    filter: &FilterArgs,
) -> Outcome<(Vec<FileEntry>, Vec<FileEntry>)> {
    let all = client.list_files()?;
    let history = if filter.nuevas || filter.descargadas {
        Some(Downloaded::open(client.info.as_ref())?)
    } else {
        None
    };
    let selected = select::select(&all, names, filter, |file| match &history {
        Some(history) if filter.descargadas => history.has_intact_copy(file),
        Some(history) => Ok(history.copy_of(file)?.is_some()),
        None => Ok(false),
    })?;
    Ok((selected, all))
}

fn total(files: &[FileEntry]) -> String {
    format!(
        "{}, {}",
        format::files(files.len()),
        format::size(files.iter().map(|f| f.size).sum())
    )
}

pub fn list(client: &mut Client, out: &mut Output, args: &ListArgs) -> Outcome {
    let (files, _) = select(client, &args.names, &args.filter)?;
    if out.json {
        out.document(&files)?;
        return Ok(OK);
    }
    if !files.is_empty() {
        out.text(&format::file_table(&files))?;
    }
    note(&total(&files));
    Ok(OK)
}

/// Comprobaciones que no necesitan la cámara.
pub fn check_delete_args(args: &DeleteArgs) -> Outcome<()> {
    if args.filter.nuevas {
        return Err(Failure::usage(
            "borrar --nuevas eliminaría justo lo que no tiene copia; quizá buscas --descargadas",
        ));
    }
    if !args.todo && !select::is_restricted(&args.names, &args.filter) {
        return Err(Failure::usage(
            "indica qué borrar (nombres o filtros), o usa --todo para vaciar la tarjeta",
        ));
    }
    Ok(())
}

fn check_deletion(selected: &[FileEntry], all: &[FileEntry], args: &DeleteArgs) -> Outcome<()> {
    let ambiguous = select::ambiguous_names(all, &args.names);
    if !ambiguous.is_empty() {
        return Err(Failure::usage(format!(
            "hay más de un archivo con este nombre: {}; indica también la carpeta, p. ej. 100CANON/{}",
            ambiguous.join(", "),
            ambiguous[0].rsplit('/').next().unwrap_or_default()
        )));
    }
    if selected.is_empty() {
        return Err(Failure::no_match());
    }
    if selected.len() == all.len() && !args.todo {
        return Err(Failure::usage(format!(
            "la selección abarca todos los archivos de la cámara ({}); agrega --todo si es lo que quieres",
            total(selected)
        )));
    }
    Ok(())
}

pub fn delete(client: &mut Client, out: &mut Output, args: &DeleteArgs) -> Outcome {
    let (selected, all) = select(client, &args.names, &args.filter)?;
    check_deletion(&selected, &all, args)?;
    if args.simular {
        if out.json {
            out.document(&serde_json::json!({ "simulated": true, "files": selected }))?;
        } else {
            out.text(&format::file_table(&selected))?;
        }
        note(&format!("Se borrarían {}.", total(&selected)));
        return Ok(OK);
    }
    if !args.si {
        const SHOWN: usize = 10;
        for file in selected.iter().take(SHOWN) {
            note(&format!("  {}", select::full_path(file)));
        }
        if selected.len() > SHOWN {
            note(&format!("  ... y {} más", selected.len() - SHOWN));
        }
    }
    confirm(
        &format!(
            "Se borrarán de la cámara {}. No se puede deshacer. ¿Continuar?",
            total(&selected)
        ),
        args.si,
        client.interrupt(),
    )?;

    let ids: Vec<FileId> = selected.iter().map(|f| f.id.clone()).collect();
    let mut deleted: Vec<FileId> = Vec::new();
    let mut failures = client.settle(Command::Delete(ids.clone()), |event| {
        if let Event::FileDeleted(id) = event {
            deleted.push(id.clone());
        }
    })?;
    let remaining: Vec<_> = ids.iter().filter(|id| !deleted.contains(id)).collect();
    if failures.is_empty() && !remaining.is_empty() && !client.interrupted() {
        failures.push(format!(
            "la cámara no confirmó el borrado de {}",
            format::files(remaining.len())
        ));
    }
    if out.json {
        out.document(&serde_json::json!({
            "deleted": deleted, "remaining": remaining, "errors": failures,
        }))?;
    } else {
        out.text(&format!("Borrados: {}", format::files(deleted.len())))?;
    }
    for failure in &failures {
        note(failure);
    }
    if client.interrupted() && !remaining.is_empty() {
        return Err(Failure::cancelled());
    }
    Ok(if remaining.is_empty() { OK } else { PARTIAL })
}

pub fn upload_sources(files: &[PathBuf]) -> Outcome<Vec<PathBuf>> {
    let mut names = std::collections::HashSet::new();
    files
        .iter()
        .map(|file| {
            let shown = file.display();
            let metadata = file
                .metadata()
                .map_err(|e| Failure::usage(format!("no se puede leer {shown}: {e}")))?;
            if !metadata.is_file() {
                return Err(Failure::usage(format!("{shown} no es un archivo")));
            }
            if !names.insert(file.file_name().map(|n| n.to_ascii_lowercase())) {
                return Err(Failure::usage(format!(
                    "hay dos archivos con el mismo nombre que {shown}"
                )));
            }
            std::path::absolute(file).map_err(Failure::from_io)
        })
        .collect()
}

impl Failure {
    pub fn from_io(error: std::io::Error) -> Self {
        Self::from(canondox_core::Error::Io(error))
    }
}

pub fn upload(
    client: &mut Client,
    out: &mut Output,
    folder: &str,
    sources: Vec<PathBuf>,
) -> Outcome {
    let total = sources.len();
    let bar = crate::progress::bar(total as u64, "{pos}/{len} archivos {wide_bar}");
    let mut uploaded = 0;
    let failures = client.settle(
        Command::Upload {
            folder: folder.trim_end_matches('/').into(),
            sources,
        },
        |event| {
            if let Event::UploadProgress { done, .. } = event {
                uploaded = *done;
                bar.set_position(*done as u64);
            }
        },
    );
    bar.finish_and_clear();
    let failures = failures?;
    if client.interrupted() && uploaded < total {
        return Err(Failure::cancelled());
    }
    for failure in &failures {
        note(failure);
    }
    // `done` cuenta archivos procesados; los fallos llegan aparte.
    let complete = failures.is_empty() && uploaded == total;
    if out.json {
        out.document(&serde_json::json!({
            "folder": folder, "processed": uploaded, "total": total, "errors": failures,
        }))?;
    } else if complete {
        out.text(&format!("Subidos a {folder}: {}", format::files(total)))?;
    } else if failures.is_empty() {
        note("La cámara no confirmó todos los archivos.");
    }
    Ok(if complete { OK } else { PARTIAL })
}

pub enum FolderJob {
    Create {
        parent: String,
        name: String,
    },
    Remove {
        parent: String,
        name: String,
        yes: bool,
    },
}

pub fn folder_job(command: &FolderCommand) -> Outcome<FolderJob> {
    match command {
        FolderCommand::Crear { path } => {
            let (parent, name) = parse::camera_dir(path).map_err(Failure::usage)?;
            Ok(FolderJob::Create { parent, name })
        }
        FolderCommand::Eliminar { path, si } => {
            let (parent, name) = parse::camera_dir(path).map_err(Failure::usage)?;
            Ok(FolderJob::Remove {
                parent,
                name,
                yes: *si,
            })
        }
    }
}

pub fn folder(client: &mut Client, out: &mut Output, job: &FolderJob) -> Outcome {
    let join = |parent: &str, name: &str| format!("{}/{name}", parent.trim_end_matches('/'));
    match job {
        FolderJob::Create { parent, name } => {
            let path = join(parent, name);
            client.settle_ok(Command::MakeDir {
                parent: parent.clone(),
                name: name.clone(),
            })?;
            let report = serde_json::json!({ "created": path });
            done(out, &report, &format!("Carpeta creada: {path}"))
        }
        FolderJob::Remove { parent, name, yes } => {
            let path = join(parent, name);
            // En PTP borrar una carpeta puede arrastrar su contenido: se comprueba antes.
            let inside = FilterArgs {
                carpeta: vec![path.clone()],
                ..Default::default()
            };
            let (files, _) = select(client, &[], &inside)?;
            if !files.is_empty() {
                return Err(Failure::general(format!(
                    "la carpeta {path} no está vacía ({})",
                    total(&files)
                )));
            }
            confirm(
                &format!("Se eliminará de la cámara la carpeta {path}. ¿Continuar?"),
                *yes,
                client.interrupt(),
            )?;
            client.settle_ok(Command::RemoveDir {
                parent: parent.clone(),
                name: name.clone(),
            })?;
            let report = serde_json::json!({ "removed": path });
            done(out, &report, &format!("Carpeta eliminada: {path}"))
        }
    }
}

/// Escritura atómica de un archivo local que no pisa otro salvo permiso.
pub fn save_local(path: &Path, bytes: &[u8], replace: bool) -> Outcome<()> {
    let error = |e: std::io::Error| {
        Failure::general(if e.kind() == std::io::ErrorKind::AlreadyExists {
            format!("{} ya existe; usa --reemplazar", path.display())
        } else {
            format!("no se pudo guardar {}: {e}", path.display())
        })
    };
    let name = path
        .file_name()
        .ok_or_else(|| Failure::usage("la ruta de salida no incluye un nombre de archivo"))?;
    let mut temporary = std::ffi::OsString::from(".");
    temporary.push(name);
    temporary.push(format!(".{}.tmp", std::process::id()));
    let temporary = path.with_file_name(temporary);
    let result = std::fs::write(&temporary, bytes).and_then(|()| {
        if replace {
            std::fs::rename(&temporary, path)
        } else {
            // `hard_link` falla si el destino existe, a diferencia de `rename`.
            match std::fs::hard_link(&temporary, path) {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists && !path.exists() => {
                    std::fs::rename(&temporary, path)
                }
                result => result,
            }
        }
    });
    let _ = std::fs::remove_file(&temporary);
    result.map_err(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{failure::USAGE, select::tests::card};

    fn args(names: &[&str]) -> DeleteArgs {
        DeleteArgs {
            names: names.iter().map(|n| (*n).to_owned()).collect(),
            filter: FilterArgs::default(),
            todo: false,
            simular: false,
            si: true,
        }
    }

    #[test]
    fn deleting_everything_needs_the_flag() {
        assert_eq!(check_delete_args(&args(&[])).unwrap_err().code, USAGE);
        let mut everything = args(&["*"]);
        assert!(check_delete_args(&everything).is_ok());
        assert_eq!(
            check_deletion(&card(), &card(), &everything)
                .unwrap_err()
                .code,
            USAGE
        );
        everything.todo = true;
        assert!(check_deletion(&card(), &card(), &everything).is_ok());
        let mut new = args(&["*"]);
        new.filter.nuevas = true;
        assert!(check_delete_args(&new).is_err());
    }

    #[test]
    fn ambiguous_or_empty_deletions_stop() {
        let one = &card()[..1];
        assert!(check_deletion(one, &card(), &args(&["IMG_0001.JPG"])).is_err());
        assert!(check_deletion(one, &card(), &args(&["100CANON/IMG_0001.JPG"])).is_ok());
        assert!(check_deletion(&[], &card(), &args(&[])).is_err());
    }

    #[test]
    fn local_files_are_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        save_local(&path, b"1", false).unwrap();
        assert!(save_local(&path, b"2", false).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"1");
        save_local(&path, b"3", true).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"3");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
