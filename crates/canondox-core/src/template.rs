//! Plantillas de ruta, p. ej. `{year}/{year}-{month}-{day}/{name}.{ext}`.
use crate::{Error, FileEntry, FileKind, Result};
use std::path::PathBuf;

#[derive(Debug, Clone, Default)]
pub struct TemplateContext {
    pub model: String,
    pub session: String,
    pub counter: u64,
}

/// (token, descripción) para mostrar ayuda en las interfaces.
pub const TOKENS: &[(&str, &str)] = &[
    ("year", "Año"),
    ("month", "Mes"),
    ("day", "Día"),
    ("hour", "Hora"),
    ("minute", "Minuto"),
    ("second", "Segundo"),
    ("date", "Fecha AAAA-MM-DD"),
    ("time", "Hora HHMMSS"),
    ("model", "Modelo de cámara"),
    ("folder", "Carpeta en la cámara (100CANON)"),
    ("name", "Nombre original sin extensión"),
    ("ext", "Extensión original"),
    ("kind", "Tipo: jpeg, raw, video..."),
    ("session", "Nombre de la sesión"),
    ("counter", "Contador; {counter:4} rellena con ceros"),
];

const DATE_TOKENS: &[&str] = &[
    "year", "month", "day", "hour", "minute", "second", "date", "time",
];
/// Carpeta (o fragmento de nombre) que reemplaza a la fecha cuando la cámara no la informa.
pub const UNDATED: &str = "sin-fecha";
/// Deja margen bajo los 255 bytes habituales para sufijos como `-12`.
const MAX_SEGMENT: usize = 240;
const MAX_WIDTH: usize = 12;

#[derive(Debug, Clone, PartialEq)]
enum Piece {
    Literal(String),
    Token { name: &'static str, width: usize },
}
impl Piece {
    fn is(&self, token: &str) -> bool {
        matches!(self, Piece::Token { name, .. } if *name == token)
    }
    fn is_date(&self) -> bool {
        matches!(self, Piece::Token { name, .. } if DATE_TOKENS.contains(name))
    }
}

struct Compiled {
    folders: Vec<Vec<Piece>>,
    /// Lo que va antes de `.{ext}`.
    stem: Vec<Piece>,
}

fn invalid(message: impl Into<String>) -> Error {
    Error::InvalidPath(message.into())
}

fn parse_token(body: &str) -> Result<Piece> {
    let (name, width) = match body.split_once(':') {
        Some((name, width)) => (name, Some(width)),
        None => (body, None),
    };
    let Some((name, _)) = TOKENS.iter().find(|(token, _)| *token == name) else {
        let hint = TOKENS
            .iter()
            .find(|(token, _)| token.eq_ignore_ascii_case(name.trim()))
            .map(|(token, _)| format!(" ¿Quisiste decir {{{token}}}?"))
            .unwrap_or_default();
        let known: Vec<_> = TOKENS.iter().map(|(t, _)| format!("{{{t}}}")).collect();
        return Err(invalid(format!(
            "la plantilla usa «{{{body}}}», que no existe.{hint} Disponibles: {}",
            known.join(", ")
        )));
    };
    let width = match width {
        None => 0,
        Some(_) if *name != "counter" => {
            return Err(invalid(format!(
                "«{{{body}}}»: solo {{counter}} admite un ancho, p. ej. {{counter:4}}"
            )));
        }
        Some(w) => w
            .parse::<usize>()
            .ok()
            .filter(|w| (1..=MAX_WIDTH).contains(w))
            .ok_or_else(|| {
                invalid(format!(
                    "«{{{body}}}»: el ancho debe ser un número entre 1 y {MAX_WIDTH}"
                ))
            })?,
    };
    Ok(Piece::Token { name, width })
}

/// Separa por `/` y luego en literales y tokens.
fn parse(template: &str) -> Result<Vec<Vec<Piece>>> {
    fn flush(literal: &mut String, segment: &mut Vec<Piece>) {
        if !literal.is_empty() {
            segment.push(Piece::Literal(std::mem::take(literal)));
        }
    }
    let mut segments = vec![Vec::new()];
    let mut literal = String::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        let segment = segments.last_mut().expect("siempre hay un segmento");
        match c {
            '{' | '}' if chars.peek() == Some(&c) => {
                chars.next();
                literal.push(c);
            }
            '{' => {
                let mut body = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) if c != '{' && c != '/' => body.push(c),
                        _ => {
                            return Err(invalid(format!(
                                "falta cerrar la llave en «{{{body}»; para una llave literal escribe {{{{"
                            )));
                        }
                    }
                }
                flush(&mut literal, segment);
                segment.push(parse_token(&body)?);
            }
            '}' => {
                return Err(invalid(
                    "hay una «}» sin abrir; para una llave literal escribe }}",
                ));
            }
            '/' => {
                flush(&mut literal, segment);
                segments.push(Vec::new());
            }
            c => literal.push(c),
        }
    }
    if let Some(segment) = segments.last_mut() {
        flush(&mut literal, segment);
    }
    Ok(segments)
}

fn compile(template: &str) -> Result<Compiled> {
    if template.trim().is_empty() {
        return Err(invalid("la plantilla está vacía"));
    }
    if template.starts_with('/') {
        return Err(invalid(
            "la plantilla es relativa a la carpeta de destino: quita la «/» inicial",
        ));
    }
    let mut folders = parse(template)?;
    for segment in &folders {
        if let [Piece::Literal(text)] = segment.as_slice()
            && matches!(text.trim(), "." | "..")
        {
            return Err(invalid("la plantilla no puede contener «.» ni «..»"));
        }
    }
    let mut stem = folders.pop().unwrap_or_default();
    if stem.is_empty() {
        return Err(invalid(
            "la plantilla termina en «/»: falta el nombre del archivo, p. ej. {name}.{ext}",
        ));
    }
    let ends_in_ext = stem.pop().is_some_and(|p| p.is("ext"));
    let dot = match stem.last_mut() {
        Some(Piece::Literal(text)) if ends_in_ext && text.ends_with('.') => {
            text.pop();
            true
        }
        _ => false,
    };
    if !dot {
        return Err(invalid(
            "el nombre del archivo debe terminar en .{ext}; sin la extensión original no se podría abrir",
        ));
    }
    if matches!(stem.last(), Some(Piece::Literal(text)) if text.is_empty()) {
        stem.pop();
    }
    if stem.is_empty() {
        return Err(invalid(
            "falta el nombre antes de .{ext}, p. ej. {name}.{ext}",
        ));
    }
    Ok(Compiled { folders, stem })
}

/// Comprueba la sintaxis y que el resultado tenga un nombre de archivo terminado en `.{ext}`.
pub fn validate(template: &str) -> Result<()> {
    compile(template).map(|_| ())
}

pub(crate) fn uses_counter(template: &str) -> bool {
    compile(template).is_ok_and(|c| {
        c.folders
            .iter()
            .chain([&c.stem])
            .flatten()
            .any(|p| p.is("counter"))
    })
}

/// Siempre se evitan los caracteres prohibidos en FAT/exFAT/NTFS: el destino o el respaldo suele
/// ser un disco externo, y así ambas copias comparten la misma ruta relativa.
fn clean_chars(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect()
}
fn clean_value(text: &str) -> String {
    clean_chars(text)
        .trim()
        .trim_start_matches(['.', ' '])
        .to_string()
}

fn truncate(text: &mut String, max: usize) {
    if text.len() > max {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
}

/// FAT ignora puntos y espacios finales, y Windows reserva nombres como CON o COM1.
fn finish_segment(text: &str, max: usize) -> String {
    let mut out = text.trim().to_string();
    truncate(&mut out, max);
    out.truncate(out.trim_end_matches(['.', ' ']).len());
    let base = out.split('.').next().unwrap_or_default().trim_end();
    let upper = base.to_ascii_uppercase();
    let numbered = |prefix: &str| {
        upper
            .strip_prefix(prefix)
            .is_some_and(|n| n.len() == 1 && matches!(n.as_bytes()[0], b'1'..=b'9'))
    };
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT")
    {
        out.insert(0, '_');
    }
    out
}

fn split_name(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, ext),
        _ => (name, ""),
    }
}

fn value(token: &str, width: usize, file: &FileEntry, ctx: &TemplateContext) -> String {
    let date = |format: &str| {
        file.modified
            .map(|d| d.format(format).to_string())
            .unwrap_or_default()
    };
    let raw = match token {
        "year" => date("%Y"),
        "month" => date("%m"),
        "day" => date("%d"),
        "hour" => date("%H"),
        "minute" => date("%M"),
        "second" => date("%S"),
        "date" => date("%Y-%m-%d"),
        "time" => date("%H%M%S"),
        "model" => ctx.model.clone(),
        "folder" => file
            .id
            .folder
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_string(),
        "name" => split_name(&file.id.name).0.to_string(),
        "ext" => split_name(&file.id.name).1.to_string(),
        "kind" => match file.kind {
            FileKind::Jpeg => "jpeg",
            FileKind::Heif => "heif",
            FileKind::Raw => "raw",
            FileKind::Video => "video",
            FileKind::Audio => "audio",
            FileKind::Other => "other",
        }
        .to_string(),
        "session" => ctx.session.clone(),
        "counter" => format!("{:0width$}", ctx.counter),
        _ => String::new(),
    };
    clean_value(&raw)
}

fn is_separator(c: char) -> bool {
    matches!(c, ' ' | '-' | '_')
}

fn render_segment(pieces: &[Piece], file: &FileEntry, ctx: &TemplateContext) -> String {
    let mut out = String::new();
    // Bytes finales de `out` que vienen de la plantilla y no de un valor.
    let mut literal_tail = 0;
    let mut after_empty = false;
    let mut i = 0;
    while i < pieces.len() {
        match &pieces[i] {
            Piece::Literal(text) => {
                let mut text = clean_chars(text);
                if after_empty && out.is_empty() {
                    text = text.trim_start_matches(is_separator).to_string();
                }
                literal_tail = text.len();
                out.push_str(&text);
                after_empty = false;
            }
            piece if piece.is_date() && file.modified.is_none() => {
                // «{year}-{month}-{day}» se reemplaza entero por un solo «sin-fecha».
                while let Some(next) = pieces[i + 1..].iter().position(Piece::is_date)
                    && pieces[i + 1..i + 1 + next].iter().all(
                        |p| matches!(p, Piece::Literal(t) if !t.chars().any(char::is_alphanumeric)),
                    )
                {
                    i += next + 1;
                }
                out.push_str(UNDATED);
                literal_tail = 0;
                after_empty = false;
            }
            Piece::Token { name, width } => {
                let text = value(name, *width, file, ctx);
                if text.is_empty() {
                    // Sin sesión, «{date}-{session}» no debe quedar con el guion colgando.
                    let tail = &out[out.len() - literal_tail..];
                    let removed = tail.len() - tail.trim_end_matches(is_separator).len();
                    out.truncate(out.len() - removed);
                    literal_tail -= removed;
                    after_empty = true;
                } else {
                    out.push_str(&text);
                    literal_tail = 0;
                    after_empty = false;
                }
            }
        }
        i += 1;
    }
    out
}

/// Ruta relativa y saneada: nunca absoluta ni con `..`.
pub fn render(template: &str, file: &FileEntry, ctx: &TemplateContext) -> Result<PathBuf> {
    let compiled = compile(template)?;
    let mut path = PathBuf::new();
    let mut previous_undated = false;
    for pieces in &compiled.folders {
        let segment = finish_segment(&render_segment(pieces, file, ctx), MAX_SEGMENT);
        let undated = file.modified.is_none() && segment == UNDATED;
        if !segment.is_empty() && !(undated && previous_undated) {
            path.push(&segment);
            previous_undated = undated;
        }
    }
    let mut ext = value("ext", 0, file, ctx);
    truncate(&mut ext, 32);
    let ext = finish_segment(&ext, 32);
    let room = MAX_SEGMENT - ext.len() - 1;
    let mut stem = finish_segment(&render_segment(&compiled.stem, file, ctx), room);
    if stem.is_empty() {
        stem = finish_segment(&value("name", 0, file, ctx), room);
    }
    if stem.is_empty() {
        stem = "sin-nombre".into();
    }
    path.push(if ext.is_empty() {
        stem
    } else {
        format!("{stem}.{ext}")
    });
    Ok(path)
}
