//! Previsión de una descarga, para `descargar --simular`.
use crate::{
    failure::Outcome,
    format::{self, Align},
};
use canondox_core::{
    FileEntry, FileId,
    download::{Conflict, DownloadOptions},
};
use serde::Serialize;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Download,
    Rename,
    Overwrite,
    /// Ya descargado según el historial.
    Downloaded,
    /// El destino existe y el modo de conflicto es omitir.
    Exists,
}

impl Action {
    pub fn transfers(self) -> bool {
        !matches!(self, Self::Downloaded | Self::Exists)
    }
    fn label(self) -> &'static str {
        match self {
            Self::Download => "descargar",
            Self::Rename => "descargar con otro nombre (ya existe)",
            Self::Overwrite => "sobrescribir",
            Self::Downloaded => "omitir (ya descargado)",
            Self::Exists => "omitir (ya existe)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Planned {
    pub file: FileId,
    pub size: u64,
    pub action: Action,
    pub path: PathBuf,
}

pub fn plan(
    files: &[FileEntry],
    options: &DownloadOptions,
    mut preview: impl FnMut(&FileEntry) -> Outcome<PathBuf>,
    exists: impl Fn(&Path) -> bool,
    mut downloaded: impl FnMut(&FileEntry) -> Outcome<bool>,
) -> Outcome<Vec<Planned>> {
    // El contador real se asigna al descargar, así que dos rutas previstas iguales no chocan.
    let counted = options.template.contains("{counter");
    let mut claimed = HashSet::new();
    files
        .iter()
        .map(|file| {
            let path = preview(file)?;
            let action = if options.skip_downloaded && downloaded(file)? {
                Action::Downloaded
            } else if exists(&path) || (!counted && claimed.contains(&path)) {
                match options.conflict {
                    Conflict::Rename => Action::Rename,
                    Conflict::Skip => Action::Exists,
                    Conflict::Overwrite => Action::Overwrite,
                }
            } else {
                Action::Download
            };
            if action.transfers() {
                claimed.insert(path.clone());
            }
            Ok(Planned {
                file: file.id.clone(),
                size: file.size,
                action,
                path,
            })
        })
        .collect()
}

pub fn table(planned: &[Planned]) -> String {
    let rows: Vec<_> = planned
        .iter()
        .map(|p| {
            vec![
                p.file.name.clone(),
                format::size(p.size),
                p.action.label().into(),
                p.path.display().to_string(),
            ]
        })
        .collect();
    format::table(
        &[
            ("ARCHIVO", Align::Left),
            ("TAMAÑO", Align::Right),
            ("ACCIÓN", Align::Left),
            ("RUTA PREVISTA", Align::Left),
        ],
        &rows,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::select::tests::card;

    fn actions(options: &DownloadOptions) -> Vec<Action> {
        plan(
            &card(),
            options,
            |f| Ok(PathBuf::from("/d").join(&f.id.name)),
            |p| p.ends_with("MVI_0002.MP4"),
            |f| Ok(f.id.name == "IMG_0003.JPG"),
        )
        .unwrap()
        .iter()
        .map(|p| p.action)
        .collect()
    }

    #[test]
    fn conflicts_cover_disk_and_batch() {
        use Action::*;
        let options = |conflict| DownloadOptions {
            conflict,
            ..Default::default()
        };
        // Los dos IMG_0001.JPG chocan entre sí; el video ya está en disco.
        assert_eq!(
            actions(&options(Conflict::Rename)),
            [Download, Download, Rename, Rename, Downloaded]
        );
        assert_eq!(
            actions(&options(Conflict::Skip)),
            [Download, Download, Exists, Exists, Downloaded]
        );
        assert_eq!(
            actions(&options(Conflict::Overwrite)),
            [Download, Download, Overwrite, Overwrite, Downloaded]
        );
    }

    #[test]
    fn counter_and_repeat_options() {
        let options = DownloadOptions {
            template: "{counter:4}.{ext}".into(),
            skip_downloaded: false,
            ..Default::default()
        };
        assert_eq!(
            actions(&options),
            [
                Action::Download,
                Action::Download,
                Action::Rename,
                Action::Download,
                Action::Download
            ]
        );
    }
}
