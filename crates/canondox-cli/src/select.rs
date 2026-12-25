//! Selección de archivos de la cámara por nombre, patrón y filtros.
use crate::{
    args::FilterArgs,
    failure::{Failure, NO_MATCH, Outcome},
};
use canondox_core::{FileEntry, FileKind};

/// Comodines `*` y `?`, sin distinguir mayúsculas.
fn glob(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    let text: Vec<char> = text.to_lowercase().chars().collect();
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if pattern.get(p) == Some(&'*') {
            star = Some((p, t));
            p += 1;
        } else if pattern.get(p).is_some_and(|c| *c == '?' || *c == text[t]) {
            p += 1;
            t += 1;
        } else if let Some((star_p, star_t)) = star {
            p = star_p + 1;
            t = star_t + 1;
            star = Some((star_p, star_t + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

fn is_pattern(name: &str) -> bool {
    name.contains(['*', '?'])
}

pub fn full_path(entry: &FileEntry) -> String {
    format!(
        "{}/{}",
        entry.id.folder.trim_end_matches('/'),
        entry.id.name
    )
}

/// `nombre`, `100CANON/nombre` o ruta completa; el patrón se compara por el final de la ruta.
fn matches_name(pattern: &str, entry: &FileEntry) -> bool {
    if pattern.starts_with('/') {
        glob(pattern, &full_path(entry))
    } else if pattern.contains('/') {
        glob(&format!("*/{pattern}"), &full_path(entry))
    } else {
        glob(pattern, &entry.id.name)
    }
}

fn in_folder(folder: &str, entry: &FileEntry) -> bool {
    let wanted = folder.trim_matches('/').to_lowercase();
    let actual = entry.id.folder.trim_matches('/').to_lowercase();
    if folder.starts_with('/') {
        wanted.is_empty()
            || actual == wanted
            || actual
                .strip_prefix(&wanted)
                .is_some_and(|rest| rest.starts_with('/'))
    } else {
        format!("/{actual}/").contains(&format!("/{wanted}/"))
    }
}

/// Indica si la persona acotó la selección de alguna manera.
pub fn is_restricted(names: &[String], filter: &FilterArgs) -> bool {
    !names.is_empty()
        || filter.desde.is_some()
        || filter.hasta.is_some()
        || !filter.tipo.is_empty()
        || !filter.carpeta.is_empty()
        || filter.nuevas
        || filter.descargadas
        || filter.ultimas.is_some()
}

/// Aplica nombres y filtros. `downloaded` solo se consulta con `--nuevas` o `--descargadas`.
pub fn select(
    entries: &[FileEntry],
    names: &[String],
    filter: &FilterArgs,
    mut downloaded: impl FnMut(&FileEntry) -> Outcome<bool>,
) -> Outcome<Vec<FileEntry>> {
    if let (Some(from), Some(to)) = (filter.desde, filter.hasta)
        && from.start() >= to.end()
    {
        return Err(Failure::usage("--desde es posterior a --hasta"));
    }
    let missing: Vec<_> = names
        .iter()
        .filter(|n| !entries.iter().any(|e| matches_name(n, e)))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(Failure::new(
            NO_MATCH,
            format!("no está en la cámara: {}", missing.join(", ")),
        ));
    }
    let kinds: Vec<FileKind> = filter.tipo.iter().map(|k| (*k).into()).collect();
    let mut selected = Vec::new();
    for entry in entries {
        let dated = |test: &dyn Fn(chrono::NaiveDateTime) -> bool| entry.modified.is_some_and(test);
        let matches = (names.is_empty() || names.iter().any(|n| matches_name(n, entry)))
            && (kinds.is_empty() || kinds.contains(&entry.kind))
            && (filter.carpeta.is_empty() || filter.carpeta.iter().any(|f| in_folder(f, entry)))
            && filter.desde.is_none_or(|m| dated(&|d| d >= m.start()))
            && filter.hasta.is_none_or(|m| dated(&|d| d < m.end()));
        if !matches {
            continue;
        }
        if (filter.nuevas || filter.descargadas) && downloaded(entry)? != filter.descargadas {
            continue;
        }
        selected.push(entry.clone());
    }
    if let Some(limit) = filter.ultimas {
        selected.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| b.id.cmp(&a.id)));
        selected.truncate(limit as usize);
    }
    selected.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(selected)
}

/// Un nombre exacto repetido en varias carpetas es ambiguo: para borrar hay que precisarlo.
pub fn ambiguous_names(entries: &[FileEntry], names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|n| {
            !is_pattern(n)
                && entries
                    .iter()
                    .filter(|e| matches_name(n, e))
                    .nth(1)
                    .is_some()
        })
        .cloned()
        .collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::{args::KindArg, parse};
    use canondox_core::FileId;

    pub fn entry(folder: &str, name: &str, date: &str) -> FileEntry {
        FileEntry {
            id: FileId {
                folder: folder.into(),
                name: name.into(),
            },
            kind: FileKind::from_name(name),
            size: 1000,
            modified: parse::moment(date).ok().map(parse::Moment::start),
            width: None,
            height: None,
        }
    }

    pub fn card() -> Vec<FileEntry> {
        vec![
            entry("/s/DCIM/100CANON", "IMG_0001.JPG", "2026-01-01 10:00"),
            entry("/s/DCIM/100CANON", "IMG_0001.CR3", "2026-01-01 10:00"),
            entry("/s/DCIM/100CANON", "MVI_0002.MP4", "2026-01-02 23:59"),
            entry("/s/DCIM/101CANON", "IMG_0001.JPG", "2026-01-03 00:00"),
            entry("/s/DCIM/101CANON", "IMG_0003.JPG", ""),
        ]
    }

    fn pick(names: &[&str], filter: FilterArgs) -> Vec<String> {
        let names: Vec<_> = names.iter().map(|n| (*n).to_owned()).collect();
        select(&card(), &names, &filter, |e| Ok(e.kind == FileKind::Raw))
            .unwrap()
            .iter()
            .map(|e| format!("{}/{}", &e.id.folder[8..11], e.id.name))
            .collect()
    }

    #[test]
    fn names_and_patterns() {
        let none = FilterArgs::default;
        assert_eq!(pick(&["img_0001.jpg"], none()).len(), 2);
        assert_eq!(
            pick(&["101CANON/IMG_0001.JPG"], none()),
            ["101/IMG_0001.JPG"]
        );
        let partial = ["01CANON/IMG_0001.JPG".to_owned()];
        assert!(select(&card(), &partial, &none(), |_| Ok(false)).is_err());
    }

    #[test]
    fn wildcards() {
        assert!(glob("*.cr3", "IMG_1.CR3"));
        assert!(glob("IMG_???1*", "IMG_0001.JPG"));
        assert!(glob("a*b*c", "aXbXbc"));
        assert!(!glob("*.CR", "IMG_1.CR3"));
        assert!(!glob("?", ""));
        assert!(glob("*", ""));
        assert_eq!(pick(&["*.CR3", "MVI*"], FilterArgs::default()).len(), 2);
        assert_eq!(
            pick(&["/s/DCIM/100CANON/*"], FilterArgs::default()).len(),
            3
        );
    }

    #[test]
    fn filters() {
        let day = |s| Some(parse::moment(s).unwrap());
        let by = |f: FilterArgs| pick(&[], f);
        assert_eq!(
            by(FilterArgs {
                desde: day("2026-01-02"),
                hasta: day("2026-01-02"),
                ..Default::default()
            }),
            ["100/MVI_0002.MP4"]
        );
        assert_eq!(
            by(FilterArgs {
                tipo: vec![KindArg::Raw, KindArg::Video],
                ..Default::default()
            })
            .len(),
            2
        );
        for folder in ["101canon", "/s/DCIM/101CANON", "DCIM/101CANON/"] {
            let filter = FilterArgs {
                carpeta: vec![folder.into()],
                ..Default::default()
            };
            assert_eq!(by(filter).len(), 2, "{folder}");
        }
        assert_eq!(
            by(FilterArgs {
                ultimas: Some(1),
                ..Default::default()
            }),
            ["101/IMG_0001.JPG"]
        );
        assert_eq!(
            by(FilterArgs {
                nuevas: true,
                ..Default::default()
            })
            .len(),
            4
        );
        assert_eq!(
            by(FilterArgs {
                descargadas: true,
                ..Default::default()
            }),
            ["100/IMG_0001.CR3"]
        );
    }

    #[test]
    fn missing_names_and_reversed_dates_fail() {
        let run = |names: &[String], filter: &FilterArgs| {
            select(&card(), names, filter, |_| Ok(false)).unwrap_err()
        };
        let missing = run(
            &["IMG_0001.JPG".into(), "NO.JPG".into()],
            &FilterArgs::default(),
        );
        assert_eq!(missing.code, NO_MATCH);
        assert!(missing.message.contains("NO.JPG") && !missing.message.contains("IMG_0001"));
        let reversed = FilterArgs {
            desde: parse::moment("2026-02-01").ok(),
            hasta: parse::moment("2026-01-01").ok(),
            ..Default::default()
        };
        assert_eq!(run(&[], &reversed).code, crate::failure::USAGE);
    }

    #[test]
    fn ambiguity_only_concerns_literal_names() {
        let names = ["IMG_0001.JPG".into(), "*.JPG".into(), "MVI_0002.MP4".into()];
        assert_eq!(ambiguous_names(&card(), &names), ["IMG_0001.JPG"]);
    }
}
