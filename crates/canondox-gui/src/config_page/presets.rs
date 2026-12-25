//! Preajustes de cámara: un archivo TOML por preajuste en `$XDG_CONFIG_HOME/canondox/presets`.
use super::{
    labels,
    sync::{self},
};
use anyhow::{Context, Result, anyhow, bail};
use canondox_core::{ConfigKind, ConfigNode, ConfigValue};
use std::{
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

/// Claves que provocan acciones o dependen del momento: nunca forman parte de un preajuste.
const EXCLUDED: &[&str] = &[
    "autofocusdrive",
    "cancelautofocus",
    "manualfocusdrive",
    "eosremoterelease",
    "bulb",
    "uilock",
    "popupflash",
    "viewfinder",
    "movierecordtarget",
    "eosmoviemode",
    "opcode",
    "output",
    "remotemode",
    "capture",
    "capturetarget",
    "evfmode",
    "eoszoom",
    "eoszoomposition",
    "syncdatetime",
    "syncdatetimeutc",
    "autoexposuremodedial",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub name: String,
    pub model: String,
    pub created: String,
    pub values: Vec<(String, ConfigValue)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub name: String,
    pub label: String,
    pub from: Option<ConfigValue>,
    pub to: ConfigValue,
}

/// Comparación entre un preajuste y el estado actual de la cámara.
#[derive(Debug, Default, PartialEq)]
pub struct Diff {
    pub changes: Vec<Change>,
    pub equal: usize,
    /// (nombre visible, motivo) de lo que no se puede aplicar ahora.
    pub unavailable: Vec<(String, String)>,
}

impl Preset {
    pub fn capture(name: &str, model: &str, root: &ConfigNode) -> Self {
        let mut values = Vec::new();
        collect(root, &mut values);
        // El modo de exposición condiciona qué opciones existen para los demás ajustes.
        values.sort_by_key(|(name, _)| !name.starts_with("autoexposuremode"));
        Self {
            name: name.trim().into(),
            model: model.into(),
            created: chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
            values,
        }
    }

    pub fn diff(&self, root: &ConfigNode) -> Diff {
        let mut diff = Diff::default();
        for (name, to) in &self.values {
            let Some(node) = root.find(name) else {
                diff.unavailable
                    .push((name.clone(), "la cámara no tiene este ajuste".into()));
                continue;
            };
            let label = labels::label(node);
            let from = labels::current(node);
            if from.as_ref().is_some_and(|f| sync::same_value(f, to)) {
                diff.equal += 1;
            } else if let Some(reason) = obstacle(node, to) {
                diff.unavailable.push((label, reason));
            } else {
                diff.changes.push(Change {
                    name: name.clone(),
                    label,
                    from,
                    to: to.clone(),
                });
            }
        }
        diff
    }

    pub fn to_toml(&self) -> String {
        let mut out = String::from("# Preajuste de cámara de CanonDox\n");
        for (key, value) in [
            ("name", &self.name),
            ("model", &self.model),
            ("created", &self.created),
        ] {
            let _ = writeln!(out, "{key} = {}", quote(value));
        }
        for (key, value) in &self.values {
            let (kind, text) = match value {
                ConfigValue::Text(t) => ("text", quote(t)),
                ConfigValue::Choice(c) => ("choice", quote(c)),
                ConfigValue::Toggle(b) => ("toggle", b.to_string()),
                // `{:?}` siempre incluye punto decimal o exponente, como exige TOML.
                ConfigValue::Range(v) => ("range", format!("{v:?}").to_lowercase()),
                ConfigValue::Date(d) => ("date", d.to_string()),
            };
            let _ = write!(
                out,
                "\n[[setting]]\nkey = {}\ntype = \"{kind}\"\nvalue = {text}\n",
                quote(key)
            );
        }
        out
    }

    /// Lee el subconjunto de TOML que produce `to_toml`: pares clave-valor y `[[setting]]`.
    pub fn from_toml(text: &str) -> Result<Self> {
        let mut header = Table::default();
        let mut settings: Vec<Table> = Vec::new();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("[[setting]]") {
                if !blank(rest) {
                    bail!("línea {}: texto inesperado", n + 1);
                }
                settings.push(Table::default());
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .with_context(|| format!("línea {}: se esperaba «clave = valor»", n + 1))?;
            let value = scalar(value.trim()).with_context(|| format!("línea {}", n + 1))?;
            settings
                .last_mut()
                .unwrap_or(&mut header)
                .0
                .push((key.trim().into(), value));
        }
        Ok(Self {
            name: header.string("name")?,
            model: header.string("model").unwrap_or_default(),
            created: header.string("created").unwrap_or_default(),
            values: settings
                .iter()
                .map(Table::setting)
                .collect::<Result<Vec<_>>>()?,
        })
    }

    /// Guarda de forma atómica; el nombre del archivo se deriva del nombre del preajuste.
    pub fn save(&self, dir: &Path) -> Result<PathBuf> {
        let path = dir.join(format!("{}.toml", slug(&self.name)?));
        fs::create_dir_all(dir)?;
        let temp = path.with_extension("toml.tmp");
        let mut file = fs::File::create(&temp)?;
        file.write_all(self.to_toml().as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, &path)?;
        Ok(path)
    }

    pub fn load(path: &Path) -> Result<Self> {
        Self::from_toml(&fs::read_to_string(path)?)
            .with_context(|| format!("no se pudo leer {}", path.display()))
    }
}

pub fn directory() -> PathBuf {
    gtk::glib::user_config_dir().join("canondox/presets")
}

/// Preajustes legibles, por nombre. Los archivos dañados se registran y se omiten.
pub fn list(dir: &Path) -> Vec<(PathBuf, Preset)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .filter_map(|p| match Preset::load(&p) {
            Ok(preset) => Some((p, preset)),
            Err(e) => {
                tracing::warn!("preajuste ignorado: {e:#}");
                None
            }
        })
        .collect();
    found.sort_by_key(|(_, p)| labels::fold(&p.name));
    found
}

/// Nombre de archivo seguro. Dos nombres que solo difieren en signos comparten archivo.
pub fn slug(name: &str) -> Result<String> {
    let slug: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_lowercase().next().unwrap_or(c)
            } else {
                '-'
            }
        })
        .take(80)
        .collect();
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        bail!("el nombre debe tener al menos una letra o un número");
    }
    Ok(slug)
}

fn collect(node: &ConfigNode, out: &mut Vec<(String, ConfigValue)>) {
    if let ConfigKind::Section { children } = &node.kind {
        // `actions` dispara operaciones y `other` repite en crudo lo que ya está en las demás.
        if !matches!(node.name.as_str(), "actions" | "other" | "status") {
            for child in children {
                collect(child, out);
            }
        }
        return;
    }
    if node.read_only
        || EXCLUDED.contains(&node.name.as_str())
        || out.iter().any(|(n, _)| *n == node.name)
    {
        return;
    }
    match labels::current(node) {
        Some(ConfigValue::Date(_)) | None => {}
        Some(value) => out.push((node.name.clone(), value)),
    }
}

fn obstacle(node: &ConfigNode, to: &ConfigValue) -> Option<String> {
    if node.read_only {
        return Some("ahora es de solo lectura".into());
    }
    match (&node.kind, to) {
        (ConfigKind::Choice { choices, .. }, ConfigValue::Choice(c)) => (!choices.contains(c))
            .then(|| {
                format!(
                    "«{}» no está disponible en el modo actual",
                    labels::choice(c)
                )
            }),
        (ConfigKind::Range { min, max, .. }, ConfigValue::Range(v)) => {
            (v < min || v > max).then(|| "fuera de rango".into())
        }
        (ConfigKind::Text { .. }, ConfigValue::Text(_))
        | (ConfigKind::Toggle { .. }, ConfigValue::Toggle(_))
        | (ConfigKind::Date { .. }, ConfigValue::Date(_)) => None,
        _ => Some("el tipo de ajuste cambió".into()),
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Scalar {
    Text(String),
    Bool(bool),
    Int(i64),
    Float(f64),
}

#[derive(Default)]
struct Table(Vec<(String, Scalar)>);

impl Table {
    fn get(&self, key: &str) -> Result<&Scalar> {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
            .with_context(|| format!("falta «{key}»"))
    }
    fn string(&self, key: &str) -> Result<String> {
        match self.get(key)? {
            Scalar::Text(t) => Ok(t.clone()),
            _ => bail!("«{key}» debe ser texto"),
        }
    }
    fn setting(&self) -> Result<(String, ConfigValue)> {
        let key = self.string("key")?;
        let kind = self.string("type")?;
        let value = match (kind.as_str(), self.get("value")?.clone()) {
            ("text", Scalar::Text(t)) => ConfigValue::Text(t),
            ("choice", Scalar::Text(t)) => ConfigValue::Choice(t),
            ("toggle", Scalar::Bool(b)) => ConfigValue::Toggle(b),
            ("range", Scalar::Float(f)) => ConfigValue::Range(f as f32),
            ("range", Scalar::Int(i)) => ConfigValue::Range(i as f32),
            ("date", Scalar::Int(i)) => ConfigValue::Date(i),
            _ => bail!("el valor de «{key}» no corresponde al tipo «{kind}»"),
        };
        Ok((key, value))
    }
}

fn blank(rest: &str) -> bool {
    let rest = rest.trim();
    rest.is_empty() || rest.starts_with('#')
}

fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn scalar(text: &str) -> Result<Scalar> {
    if let Some(rest) = text.strip_prefix('"') {
        let (value, tail) = unquote(rest)?;
        if !blank(tail) {
            bail!("texto inesperado después del valor");
        }
        return Ok(Scalar::Text(value));
    }
    if let Some(rest) = text.strip_prefix('\'') {
        let (value, tail) = rest.split_once('\'').context("falta cerrar la comilla")?;
        if !blank(tail) {
            bail!("texto inesperado después del valor");
        }
        return Ok(Scalar::Text(value.into()));
    }
    let bare = text.split('#').next().unwrap_or_default().trim();
    if let Ok(b) = bare.parse() {
        return Ok(Scalar::Bool(b));
    }
    let digits = bare.replace('_', "");
    if let Ok(i) = digits.parse() {
        return Ok(Scalar::Int(i));
    }
    digits
        .parse()
        .ok()
        .filter(|f: &f64| f.is_finite())
        .map(Scalar::Float)
        .ok_or_else(|| anyhow!("valor no reconocido: {bare}"))
}

/// Contenido de una cadena ya sin la comilla inicial, y lo que sigue tras la final.
fn unquote(text: &str) -> Result<(String, &str)> {
    let mut out = String::new();
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Ok((out, &text[i + 1..])),
            '\\' => {
                let (_, e) = chars.next().context("escape incompleto")?;
                out.push(match e {
                    '"' | '\\' => e,
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'u' | 'U' => {
                        let len = if e == 'u' { 4 } else { 8 };
                        let hex: String = chars.by_ref().take(len).map(|(_, c)| c).collect();
                        u32::from_str_radix(&hex, 16)
                            .ok()
                            .filter(|_| hex.len() == len)
                            .and_then(char::from_u32)
                            .context("escape Unicode no válido")?
                    }
                    _ => bail!("escape no válido: \\{e}"),
                });
            }
            c => out.push(c),
        }
    }
    bail!("falta cerrar la comilla")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, read_only: bool, kind: ConfigKind) -> ConfigNode {
        ConfigNode {
            name: name.into(),
            label: name.into(),
            read_only,
            kind,
        }
    }
    fn choice(name: &str, value: &str, choices: &[&str]) -> ConfigNode {
        node(
            name,
            false,
            ConfigKind::Choice {
                value: value.into(),
                choices: choices.iter().map(|c| c.to_string()).collect(),
            },
        )
    }
    fn section(name: &str, children: Vec<ConfigNode>) -> ConfigNode {
        node(name, false, ConfigKind::Section { children })
    }
    fn tree(iso: &str) -> ConfigNode {
        section(
            "main",
            vec![
                section(
                    "actions",
                    vec![node(
                        "bulb",
                        false,
                        ConfigKind::Toggle { value: Some(false) },
                    )],
                ),
                section(
                    "capturesettings",
                    vec![
                        choice("iso", iso, &["100", "200", "400"]),
                        choice("autoexposuremode", "Manual", &["Manual", "AV"]),
                        node(
                            "lensname",
                            true,
                            ConfigKind::Text {
                                value: "RF-S".into(),
                            },
                        ),
                        node("datetime", false, ConfigKind::Date { value: 1 }),
                        choice("iso", "999", &["999"]),
                    ],
                ),
            ],
        )
    }

    #[test]
    fn captures_only_restorable_settings_mode_first() {
        let p = Preset::capture(" Retrato ", "R10", &tree("200"));
        let names: Vec<_> = p.values.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["autoexposuremode", "iso"]);
        assert_eq!(p.values[1].1, ConfigValue::Choice("200".into()));
        assert_eq!(p.name, "Retrato");
    }

    #[test]
    fn diff_separates_changes_equal_and_unavailable() {
        let mut p = Preset::capture("x", "R10", &tree("200"));
        p.values.push(("nope".into(), ConfigValue::Toggle(true)));
        let d = p.diff(&tree("400"));
        assert_eq!((d.changes.len(), d.equal, d.unavailable.len()), (1, 1, 1));
        assert_eq!(d.changes[0].from, Some(ConfigValue::Choice("400".into())));
        p.values = vec![("iso".into(), ConfigValue::Choice("51200".into()))];
        assert_eq!(p.diff(&tree("400")).unavailable.len(), 1);
        p.values = vec![("lensname".into(), ConfigValue::Text("otro".into()))];
        assert!(p.diff(&tree("400")).changes.is_empty());
    }

    #[test]
    fn toml_round_trip_with_hostile_text() {
        let p = Preset {
            name: "Ñandú \"nº 1\" = # \\ \n\t\u{1}".into(),
            model: "Canon EOS R10".into(),
            created: "2026-12-25T10:00:00".into(),
            values: vec![
                ("iso".into(), ConfigValue::Choice("100".into())),
                ("copyright".into(), ConfigValue::Text(String::new())),
                ("t".into(), ConfigValue::Toggle(true)),
                ("r".into(), ConfigValue::Range(-1.5)),
                ("r2".into(), ConfigValue::Range(1e20)),
                ("d".into(), ConfigValue::Date(1_700_000_000)),
            ],
        };
        assert_eq!(Preset::from_toml(&p.to_toml()).unwrap(), p);
    }

    #[test]
    fn accepts_hand_edits_and_rejects_garbage() {
        let ok = "name='A' # nota\n[[setting]]\nkey=\"r\"\ntype=\"range\"\nvalue = 1_0 # diez\n";
        assert_eq!(
            Preset::from_toml(ok).unwrap().values,
            [("r".to_string(), ConfigValue::Range(10.0))]
        );
        for bad in [
            "",
            "name",
            "name = \"a",
            "name = \"a\" b",
            "name = 3",
            "name = \"a\"\n[[setting]]\nkey = \"k\"",
            "name = \"a\"\n[[setting]]\nkey = \"k\"\ntype = \"toggle\"\nvalue = \"x\"",
        ] {
            assert!(Preset::from_toml(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn slugs_never_escape_the_directory() {
        assert_eq!(slug("../../Mi Retrato!").unwrap(), "mi-retrato");
        assert!(slug(" ./.. ").is_err());
    }

    #[test]
    fn saves_and_lists() {
        let dir = std::env::temp_dir().join(format!("canondox-presets-{}", std::process::id()));
        let p = Preset::capture("Zorro", "R10", &tree("200"));
        p.save(&dir).unwrap();
        Preset {
            name: "Ábaco".into(),
            ..p.clone()
        }
        .save(&dir)
        .unwrap();
        fs::write(dir.join("roto.toml"), "???").unwrap();
        let names: Vec<_> = list(&dir).into_iter().map(|(_, p)| p.name).collect();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(names, ["Ábaco", "Zorro"]);
    }
}
