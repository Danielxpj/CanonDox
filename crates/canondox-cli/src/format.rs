//! Presentación de tamaños, tablas y datos de la cámara.
use canondox_core::{ConfigKind, ConfigNode, FileEntry, FileKind};
use chrono::{Local, TimeZone};

pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 999.95 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit]).replace('.', ",")
    }
}

pub fn count(n: usize, singular: &str, plural: &str) -> String {
    format!("{n} {}", if n == 1 { singular } else { plural })
}

pub fn files(n: usize) -> String {
    count(n, "archivo", "archivos")
}

pub fn yes_no(value: bool) -> &'static str {
    if value { "sí" } else { "no" }
}

pub fn kind(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Jpeg => "JPEG",
        FileKind::Heif => "HEIF",
        FileKind::Raw => "RAW",
        FileKind::Video => "Video",
        FileKind::Audio => "Audio",
        FileKind::Other => "Otro",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
}

/// Tabla de texto alineada con espacios, cómoda para leer y para `awk`.
pub fn table(columns: &[(&str, Align)], rows: &[Vec<String>]) -> String {
    let clean = |text: &str| text.replace(char::is_control, " ");
    let header = columns.iter().map(|(name, _)| (*name).to_owned()).collect();
    let rows: Vec<Vec<String>> = std::iter::once(&header)
        .chain(rows)
        .map(|row: &Vec<String>| row.iter().map(|c| clean(c)).collect())
        .collect();
    let widths: Vec<usize> = (0..columns.len())
        .map(|i| {
            rows.iter()
                .filter_map(|r| r.get(i))
                .map(|c| c.chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut text = String::new();
    for row in &rows {
        let mut line = String::new();
        for ((cell, width), (_, align)) in row.iter().zip(&widths).zip(columns) {
            if !line.is_empty() {
                line.push_str("  ");
            }
            match align {
                Align::Left => line.push_str(&format!("{cell:<width$}")),
                Align::Right => line.push_str(&format!("{cell:>width$}")),
            }
        }
        text.push_str(line.trim_end());
        text.push('\n');
    }
    text
}

pub fn file_table(entries: &[FileEntry]) -> String {
    use Align::{Left, Right};
    let rows: Vec<_> = entries
        .iter()
        .map(|f| {
            vec![
                f.id.name.clone(),
                kind(f.kind).into(),
                size(f.size),
                f.modified
                    .map_or("—".into(), |d| d.format("%Y-%m-%d %H:%M:%S").to_string()),
                f.id.folder.clone(),
            ]
        })
        .collect();
    table(
        &[
            ("ARCHIVO", Left),
            ("TIPO", Left),
            ("TAMAÑO", Right),
            ("FECHA", Left),
            ("CARPETA", Left),
        ],
        &rows,
    )
}

/// Valor de un ajuste; None en secciones y botones.
pub fn config_value(node: &ConfigNode) -> Option<String> {
    Some(match &node.kind {
        ConfigKind::Section { .. } | ConfigKind::Button => return None,
        ConfigKind::Text { value } | ConfigKind::Choice { value, .. } => value.clone(),
        ConfigKind::Range { value, .. } => value.to_string(),
        ConfigKind::Toggle { value } => value.map_or("desconocido", yes_no).into(),
        ConfigKind::Date { value } => Local.timestamp_opt(*value, 0).single().map_or_else(
            || value.to_string(),
            |d| d.format("%Y-%m-%d %H:%M:%S").to_string(),
        ),
    })
}

/// Hojas del árbol con el nombre de su sección inmediata.
pub fn config_leaves(root: &ConfigNode) -> Vec<(&str, &ConfigNode)> {
    fn walk<'a>(section: &'a str, node: &'a ConfigNode, out: &mut Vec<(&'a str, &'a ConfigNode)>) {
        match &node.kind {
            ConfigKind::Section { children } => {
                for child in children {
                    walk(&node.label, child, out);
                }
            }
            _ => out.push((section, node)),
        }
    }
    let mut out = Vec::new();
    walk("", root, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        for (bytes, text) in [
            (0, "0 B"),
            (999, "999 B"),
            (1000, "1,0 kB"),
            (999_999, "1,0 MB"),
            (24_300_000, "24,3 MB"),
            (u64::MAX, "18446744,1 TB"),
        ] {
            assert_eq!(size(bytes), text);
        }
    }

    #[test]
    fn tables_align_and_neutralize_control_characters() {
        let text = table(
            &[("A", Align::Left), ("NÚM", Align::Right)],
            &[
                vec!["ñandú".into(), "1".into()],
                vec!["b\x1b[2J\n".into(), "2222".into()],
            ],
        );
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(
            lines
                .iter()
                .all(|l| l.chars().count() == lines[0].chars().count())
        );
        assert!(!text.contains('\x1b'));
    }
}
