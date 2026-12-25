//! Filtro y orden de la galería, separados de los widgets para poder probarlos.
use canondox_core::{FileEntry, FileKind};
use chrono::NaiveDate;
use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Place {
    #[default]
    All,
    LastWeek,
    Day(NaiveDate),
    Undated,
    Folder(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KindFilter {
    #[default]
    All,
    Photo,
    Raw,
    Video,
}

impl KindFilter {
    pub fn from_name(name: &str) -> Self {
        match name {
            "fotos" => Self::Photo,
            "raw" => Self::Raw,
            "video" => Self::Video,
            _ => Self::All,
        }
    }
    fn accepts(self, kind: FileKind) -> bool {
        match self {
            Self::All => true,
            Self::Photo => matches!(kind, FileKind::Jpeg | FileKind::Heif),
            Self::Raw => kind == FileKind::Raw,
            Self::Video => kind == FileKind::Video,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    #[default]
    Date,
    Name,
    Size,
    Kind,
}

impl SortKey {
    pub fn from_name(name: &str) -> Self {
        match name {
            "nombre" => Self::Name,
            "tamano" => Self::Size,
            "tipo" => Self::Kind,
            _ => Self::Date,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Query {
    /// En minúsculas.
    pub text: String,
    pub place: Place,
    pub kind: KindFilter,
    pub only_new: bool,
    pub group_pairs: bool,
}

/// Lo que el filtro necesita saber del archivo además de su ficha.
#[derive(Debug, Clone, Copy, Default)]
pub struct Facts {
    pub downloaded: bool,
    /// `Some(descargado)` si existe el otro archivo de la pareja.
    pub sibling_downloaded: Option<bool>,
}

impl Query {
    /// Las parejas solo se funden cuando se ven todos los tipos.
    pub fn grouping(&self) -> bool {
        self.group_pairs && self.kind == KindFilter::All
    }
    /// `today` se evalúa solo si hace falta: consultar la hora local por archivo es caro.
    pub fn matches(
        &self,
        file: &FileEntry,
        facts: Facts,
        today: impl FnOnce() -> NaiveDate,
    ) -> bool {
        let day = file.modified.map(|m| m.date());
        let place = match &self.place {
            Place::All => true,
            Place::LastWeek => {
                let today = today();
                day.is_some_and(|d| (0..7).contains(&(today - d).num_days()))
            }
            Place::Day(wanted) => day == Some(*wanted),
            Place::Undated => day.is_none(),
            Place::Folder(folder) => file.id.folder == *folder,
        };
        let grouped = self.grouping() && facts.sibling_downloaded.is_some();
        let done = facts.downloaded && (!grouped || facts.sibling_downloaded == Some(true));
        place
            && self.kind.accepts(file.kind)
            && !(grouped && file.kind == FileKind::Raw)
            && !(self.only_new && done)
            && (self.text.is_empty() || file.id.name.to_lowercase().contains(&self.text))
    }
}

pub fn compare(a: &FileEntry, b: &FileEntry, key: SortKey, descending: bool) -> Ordering {
    let main = match key {
        SortKey::Date => a.modified.cmp(&b.modified),
        SortKey::Name => Ordering::Equal,
        SortKey::Size => a.size.cmp(&b.size),
        SortKey::Kind => (a.kind as u8).cmp(&(b.kind as u8)),
    };
    let order = main
        .then_with(|| a.id.name.cmp(&b.id.name))
        .then_with(|| a.id.folder.cmp(&b.id.folder));
    if descending { order.reverse() } else { order }
}

#[cfg(test)]
mod tests {
    use super::*;
    use canondox_core::FileId;

    fn file(name: &str, day: u32, size: u64) -> FileEntry {
        FileEntry {
            id: FileId {
                folder: "/dcim/100CANON".into(),
                name: name.into(),
            },
            kind: FileKind::from_name(name),
            size,
            modified: NaiveDate::from_ymd_opt(2026, 12, day).and_then(|d| d.and_hms_opt(10, 0, 0)),
            width: None,
            height: None,
        }
    }

    #[test]
    fn filters() {
        let today = || NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        let jpg = file("IMG_0001.JPG", 24, 10);
        let raw = file("IMG_0001.CR3", 24, 30);
        let free = Facts::default();
        let pair = |a, b| Facts {
            downloaded: a,
            sibling_downloaded: Some(b),
        };
        let mut q = Query {
            group_pairs: true,
            ..Query::default()
        };
        assert!(q.matches(&jpg, pair(false, false), today));
        assert!(!q.matches(&raw, pair(false, false), today));
        assert!(q.matches(&raw, free, today));
        q.only_new = true;
        assert!(q.matches(&jpg, pair(true, false), today));
        assert!(!q.matches(&jpg, pair(true, true), today));
        q.kind = KindFilter::Raw;
        assert!(q.matches(&raw, pair(false, true), today));
        assert!(!q.matches(&jpg, free, today));
        q = Query {
            text: "0001.j".into(),
            place: Place::LastWeek,
            ..Query::default()
        };
        assert!(q.matches(&jpg, free, today));
        assert!(!q.matches(&file("IMG_0001.JPG", 1, 1), free, today));
    }

    #[test]
    fn sorts() {
        let (a, b) = (file("B.JPG", 1, 5), file("A.JPG", 2, 9));
        assert_eq!(compare(&a, &b, SortKey::Date, false), Ordering::Less);
        assert_eq!(compare(&a, &b, SortKey::Date, true), Ordering::Greater);
        assert_eq!(compare(&a, &b, SortKey::Name, false), Ordering::Greater);
        assert_eq!(compare(&a, &b, SortKey::Size, true), Ordering::Greater);
    }
}
