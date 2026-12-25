//! Conversión de los valores que escribe el usuario.
use chrono::{Duration as Days, NaiveDate, NaiveDateTime, NaiveTime};
use std::{path::PathBuf, time::Duration};

/// Acepta `5` (segundos), `500ms`, `2.5s`, `10m`, `1h30m`.
pub fn duration(text: &str) -> Result<Duration, String> {
    let invalid = || format!("duración no válida «{text}»; ejemplos: 5s, 500ms, 2.5s, 10m, 1h30m");
    let source = text.trim().to_ascii_lowercase().replace(',', ".");
    let mut rest = source.as_str();
    if rest.is_empty() {
        return Err(invalid());
    }
    let mut seconds = 0.0;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let number: f64 = rest[..digits].parse().map_err(|_| invalid())?;
        rest = &rest[digits..];
        let letters = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        seconds += number
            * match &rest[..letters] {
                "ms" => 0.001,
                "" | "s" => 1.0,
                "m" | "min" => 60.0,
                "h" => 3600.0,
                _ => return Err(invalid()),
            };
        rest = &rest[letters..];
    }
    Duration::try_from_secs_f64(seconds).map_err(|_| invalid())
}

pub fn positive_duration(text: &str) -> Result<Duration, String> {
    match duration(text)? {
        d if d.is_zero() => Err("la duración debe ser mayor que cero".into()),
        d => Ok(d),
    }
}

/// Extremo de un intervalo de fechas; un día sin hora abarca el día completo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    Day(NaiveDate),
    At(NaiveDateTime),
}

impl Moment {
    pub fn start(self) -> NaiveDateTime {
        match self {
            Self::Day(day) => day.and_time(NaiveTime::MIN),
            Self::At(at) => at,
        }
    }
    /// Límite superior excluido.
    pub fn end(self) -> NaiveDateTime {
        match self {
            Self::Day(day) => day
                .succ_opt()
                .map_or(NaiveDateTime::MAX, |d| d.and_time(NaiveTime::MIN)),
            Self::At(at) => at
                .checked_add_signed(Days::seconds(1))
                .unwrap_or(NaiveDateTime::MAX),
        }
    }
}

pub fn moment(text: &str) -> Result<Moment, String> {
    moment_at(text, chrono::Local::now().date_naive())
}

fn moment_at(text: &str, today: NaiveDate) -> Result<Moment, String> {
    let source = text.trim().to_lowercase();
    let ago = |days: i64| {
        Days::try_days(days)
            .and_then(|d| today.checked_sub_signed(d))
            .map(Moment::Day)
    };
    let relative = match source.as_str() {
        "hoy" => ago(0),
        "ayer" => ago(1),
        s => s
            .strip_suffix('d')
            .and_then(|n| n.parse::<u32>().ok())
            .and_then(|n| ago(n.into())),
    };
    if let Some(moment) = relative {
        return Ok(moment);
    }
    if let Ok(day) = NaiveDate::parse_from_str(&source, "%Y-%m-%d") {
        return Ok(Moment::Day(day));
    }
    let with_space = source.replace('t', " ");
    ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(&with_space, f).ok())
        .map(Moment::At)
        .ok_or_else(|| {
            format!(
                "fecha no válida «{text}»; ejemplos: 2026-05-31, \"2026-05-31 18:30\", hoy, ayer, 7d (hace 7 días)"
            )
        })
}

/// Separa un comando en argumentos respetando comillas; nunca interviene un shell.
pub fn command_line(text: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None | Some('"'), '\\') => {
                let escaped = chars.next().ok_or("el comando termina en «\\»")?;
                word.get_or_insert_default().push(escaped);
            }
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (_, c) => word.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return Err("faltan comillas de cierre en el comando".into());
    }
    words.extend(word);
    match words.first() {
        Some(program) if !program.is_empty() => Ok(words),
        _ => Err("el comando está vacío".into()),
    }
}

/// Ruta absoluta; expande `~/`, que el shell no toca en `--destino=~/Fotos`.
pub fn local_path(text: &str) -> Result<PathBuf, String> {
    if text.is_empty() {
        return Err("la ruta está vacía".into());
    }
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let path = match text.strip_prefix('~') {
        Some("") => home(),
        Some(rest) if rest.starts_with('/') => home().map(|h| h.join(rest.trim_start_matches('/'))),
        _ => None,
    }
    .unwrap_or_else(|| PathBuf::from(text));
    std::path::absolute(&path).map_err(|e| format!("ruta no válida «{text}»: {e}"))
}

/// Separa una ruta de la cámara en carpeta superior y nombre.
pub fn camera_dir(text: &str) -> Result<(String, String), String> {
    let path = text.trim_end_matches('/');
    match path.rsplit_once('/') {
        Some((parent, name)) if path.starts_with('/') && !matches!(name, "" | "." | "..") => {
            let parent = if parent.is_empty() { "/" } else { parent };
            Ok((parent.into(), name.into()))
        }
        _ => Err(format!(
            "«{text}» debe ser una ruta completa de la cámara, p. ej. /store_00010001/DCIM/200VIAJE"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(duration("5"), Ok(Duration::from_secs(5)));
        assert_eq!(duration("500ms"), Ok(Duration::from_millis(500)));
        assert_eq!(duration("1h30m"), Ok(Duration::from_secs(5400)));
        assert_eq!(duration("2,5s"), Ok(Duration::from_millis(2500)));
        for bad in ["", "s", "5x", "-3s", "1..2s", "99999999999999999999999h"] {
            assert!(duration(bad).is_err(), "{bad}");
        }
        assert!(positive_duration("0").is_err());
    }

    #[test]
    fn moments() {
        let today = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        let day = |y, m, d| Moment::Day(NaiveDate::from_ymd_opt(y, m, d).unwrap());
        assert_eq!(moment_at("hoy", today), Ok(day(2026, 3, 1)));
        assert_eq!(moment_at("Ayer", today), Ok(day(2026, 2, 28)));
        assert_eq!(moment_at("7d", today), Ok(day(2026, 2, 22)));
        assert_eq!(moment_at("2026-05-31", today), Ok(day(2026, 5, 31)));
        let at = moment_at("2026-05-31T18:30", today).unwrap();
        assert_eq!(at, moment_at("2026-05-31 18:30:00", today).unwrap());
        assert_eq!((at.end() - at.start()).num_seconds(), 1);
        assert_eq!(
            (day(2026, 1, 1).end() - day(2026, 1, 1).start()).num_hours(),
            24
        );
        for bad in ["", "31/05/2026", "2026-02-30", "mañana", "4000000000d"] {
            assert!(moment_at(bad, today).is_err(), "{bad}");
        }
    }

    #[test]
    fn command_lines_keep_quoted_arguments() {
        let ok = |s| command_line(s).unwrap();
        assert_eq!(ok("exiftool -q  -all="), ["exiftool", "-q", "-all="]);
        assert_eq!(
            ok(r#"p "a b" 'c "d"' e\ f """#),
            ["p", "a b", "c \"d\"", "e f", ""]
        );
        assert_eq!(ok("x $(rm) ; y"), ["x", "$(rm)", ";", "y"]);
        for bad in ["", "  ", "a 'b", "a \\", "''"] {
            assert!(command_line(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn paths() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        assert_eq!(local_path("~/Fotos").unwrap(), home.join("Fotos"));
        assert!(local_path("relativa").unwrap().is_absolute());
        assert!(local_path("~otro").unwrap().ends_with("~otro"));
        assert_eq!(
            camera_dir("/store/DCIM/A/"),
            Ok(("/store/DCIM".into(), "A".into()))
        );
        assert_eq!(camera_dir("/A"), Ok(("/".into(), "A".into())));
        for bad in ["", "/", "DCIM/A", "/a/.."] {
            assert!(camera_dir(bad).is_err(), "{bad}");
        }
    }
}
