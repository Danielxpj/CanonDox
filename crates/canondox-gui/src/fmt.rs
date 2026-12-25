//! Formatos de texto en español.
use canondox_core::FileKind;
use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike};
use std::time::Duration;

const MONTHS: [&str; 12] = [
    "enero",
    "febrero",
    "marzo",
    "abril",
    "mayo",
    "junio",
    "julio",
    "agosto",
    "septiembre",
    "octubre",
    "noviembre",
    "diciembre",
];
const DAYS: [&str; 7] = ["lun", "mar", "mié", "jue", "vie", "sáb", "dom"];

pub fn decimal(value: f64, digits: usize) -> String {
    format!("{value:.digits$}").replace('.', ",")
}

pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 999.5 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    let digits = usize::from(unit > 0 && value < 99.95);
    format!("{} {}", decimal(value, digits), UNITS[unit])
}

pub fn count(n: usize) -> String {
    let digits = n.to_string();
    if digits.len() < 5 {
        return digits;
    }
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}

pub fn files(n: usize) -> String {
    if n == 1 {
        "1 archivo".into()
    } else {
        format!("{} archivos", count(n))
    }
}

/// "jue 24 dic" y, si no es el año en curso, "jue 24 dic 2025".
pub fn day(date: NaiveDate, today: NaiveDate) -> String {
    match (today - date).num_days() {
        0 => return "Hoy".into(),
        1 => return "Ayer".into(),
        _ => {}
    }
    let weekday = DAYS[date.weekday().num_days_from_monday() as usize];
    let month: String = MONTHS[date.month0() as usize].chars().take(3).collect();
    let base = format!("{weekday} {} {month}", date.day());
    if date.year() == today.year() {
        base
    } else {
        format!("{base} {}", date.year())
    }
}

pub fn date_time(when: NaiveDateTime) -> String {
    format!(
        "{} de {} de {}, {:02}:{:02}:{:02}",
        when.day(),
        MONTHS[when.month0() as usize],
        when.year(),
        when.hour(),
        when.minute(),
        when.second()
    )
}

pub fn duration(value: Duration) -> String {
    let s = value.as_secs();
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min {:02} s", s / 60, s % 60),
        _ => format!("{} h {:02} min", s / 3600, s % 3600 / 60),
    }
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

pub fn kind_icon(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Jpeg | FileKind::Heif | FileKind::Raw => "image-x-generic-symbolic",
        FileKind::Video => "video-x-generic-symbolic",
        FileKind::Audio => "audio-x-generic-symbolic",
        FileKind::Other => "text-x-generic-symbolic",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(999), "999 B");
        assert_eq!(size(8_400_000), "8,4 MB");
        assert_eq!(size(128_000_000_000), "128 GB");
    }

    #[test]
    fn counts() {
        assert_eq!(count(1234), "1234");
        assert_eq!(count(12345), "12.345");
        assert_eq!(count(1234567), "1.234.567");
        assert_eq!(files(1), "1 archivo");
    }

    #[test]
    fn days() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        assert_eq!(day(today, today), "Hoy");
        assert_eq!(day(today.pred_opt().unwrap(), today), "Ayer");
        assert_eq!(
            day(NaiveDate::from_ymd_opt(2026, 9, 2).unwrap(), today),
            "mié 2 sep"
        );
        assert_eq!(
            day(NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(), today),
            "mié 1 ene 2025"
        );
    }

    #[test]
    fn durations() {
        assert_eq!(duration(Duration::from_secs(9)), "9 s");
        assert_eq!(duration(Duration::from_secs(80)), "1 min 20 s");
        assert_eq!(duration(Duration::from_secs(3700)), "1 h 01 min");
    }
}
