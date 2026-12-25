//! Plantillas de ruta, p. ej. `{year}/{year}-{month}-{day}/{name}.{ext}`.
use crate::{FileEntry, Result};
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

pub fn validate(template: &str) -> Result<()> {
    let _ = template;
    todo!()
}
/// Ruta relativa y saneada: nunca absoluta ni con `..`.
pub fn render(template: &str, file: &FileEntry, ctx: &TemplateContext) -> Result<PathBuf> {
    let _ = (template, file, ctx);
    todo!()
}
