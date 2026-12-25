//! Traduce lo que escribe la persona a claves y valores de la cámara.
use crate::failure::{Failure, Outcome};
use canondox_core::{ConfigKind, ConfigNode, ConfigValue};
use chrono::{Local, TimeZone};

const ALIASES: &[(&str, &str)] = &[
    ("apertura", "aperture"),
    ("diafragma", "aperture"),
    ("obturador", "shutterspeed"),
    ("velocidad", "shutterspeed"),
    ("balance", "whitebalance"),
    ("formato", "imageformat"),
    ("compensacion", "exposurecompensation"),
    ("compensación", "exposurecompensation"),
    ("enfoque", "focusmode"),
    ("medicion", "meteringmode"),
    ("medición", "meteringmode"),
    ("estilo", "picturestyle"),
];

/// Busca por clave, por ruta (`/main/imgsettings/iso`) o por alias en español.
pub fn find<'a>(root: &'a ConfigNode, key: &str) -> Outcome<&'a ConfigNode> {
    let name = key.rsplit('/').next().unwrap_or(key).to_lowercase();
    let alias = ALIASES.iter().find(|(a, _)| *a == name).map(|(_, k)| *k);
    root.find(key)
        .or_else(|| root.find(&name))
        .or_else(|| alias.and_then(|k| root.find(k)))
        .filter(|node| !matches!(node.kind, ConfigKind::Section { .. }))
        .ok_or_else(|| {
            Failure::usage(format!(
                "la cámara no tiene el ajuste «{key}»; consulta «canondox ajustes listar»"
            ))
        })
}

fn simplify(text: &str) -> String {
    let text = text.trim().to_lowercase().replace(',', ".");
    let text = text
        .strip_prefix("f/")
        .or_else(|| text.strip_prefix("iso"))
        .unwrap_or(&text)
        .trim();
    match text.strip_suffix('s') {
        Some(number) if number.ends_with(|c: char| c.is_ascii_digit()) => number.into(),
        _ if matches!(text, "automático" | "automatico") => "auto".into(),
        _ => text.into(),
    }
}

/// Encuentra la opción exacta de la cámara que corresponde a lo escrito.
pub fn choice(choices: &[String], text: &str) -> Option<String> {
    let wanted = simplify(text);
    let number = wanted.trim_start_matches('+').parse::<f64>().ok();
    choices
        .iter()
        .find(|c| *c == text)
        .or_else(|| choices.iter().find(|c| simplify(c) == wanted))
        .or_else(|| {
            choices.iter().find(|c| {
                let value = simplify(c).trim_start_matches('+').parse::<f64>().ok();
                value.is_some() && value == number
            })
        })
        .cloned()
}

fn toggle(text: &str) -> Option<bool> {
    match text.trim().to_lowercase().as_str() {
        "sí" | "si" | "on" | "1" | "true" | "activado" => Some(true),
        "no" | "off" | "0" | "false" | "desactivado" => Some(false),
        _ => None,
    }
}

pub fn parse(node: &ConfigNode, text: &str) -> Outcome<ConfigValue> {
    let invalid = |expected: String| {
        Failure::usage(format!(
            "valor no válido «{text}» para {}; {expected}",
            node.name
        ))
    };
    if node.read_only {
        return Err(Failure::general(format!(
            "el ajuste {} es de solo lectura en el modo actual de la cámara",
            node.name
        )));
    }
    match &node.kind {
        ConfigKind::Choice { choices, .. } => choice(choices, text)
            .map(ConfigValue::Choice)
            .ok_or_else(|| invalid(format!("valores posibles: {}", choices.join(", ")))),
        ConfigKind::Text { .. } => Ok(ConfigValue::Text(text.into())),
        ConfigKind::Toggle { .. } => toggle(text)
            .map(ConfigValue::Toggle)
            .ok_or_else(|| invalid("usa sí o no".into())),
        ConfigKind::Range { min, max, .. } => text
            .trim()
            .replace(',', ".")
            .parse::<f32>()
            .ok()
            .filter(|v| (*min..=*max).contains(v))
            .map(ConfigValue::Range)
            .ok_or_else(|| invalid(format!("debe estar entre {min} y {max}"))),
        ConfigKind::Date { .. } => date(text)
            .map(ConfigValue::Date)
            .ok_or_else(|| invalid("usa «ahora», \"AAAA-MM-DD HH:MM\" o segundos Unix".into())),
        ConfigKind::Section { .. } | ConfigKind::Button => {
            Err(Failure::usage(format!("{} no admite un valor", node.name)))
        }
    }
}

fn date(text: &str) -> Option<i64> {
    if text.trim().eq_ignore_ascii_case("ahora") {
        return Some(Local::now().timestamp());
    }
    if let Ok(seconds) = text.trim().parse() {
        return Some(seconds);
    }
    let naive = crate::parse::moment(text).ok()?.start();
    Local
        .from_local_datetime(&naive)
        .earliest()
        .map(|d| d.timestamp())
}

/// `shots` valores centrados en el actual, separados `jump` posiciones en la lista de la cámara.
pub fn centered(choices: &[String], current: &str, shots: u32, jump: u32) -> Outcome<Vec<String>> {
    if shots.is_multiple_of(2) {
        return Err(Failure::usage("--disparos debe ser impar"));
    }
    // «bulb» o «auto» no son exposiciones que se puedan recorrer.
    let numeric: Vec<&String> = choices
        .iter()
        .filter(|c| c.starts_with(|ch: char| ch.is_ascii_digit() || matches!(ch, '+' | '-')))
        .collect();
    let center = numeric.iter().position(|c| *c == current).ok_or_else(|| {
        Failure::usage(format!(
            "el valor actual «{current}» no permite calcular el bracketing; usa --valores"
        ))
    })?;
    let reach = (shots as usize / 2).saturating_mul(jump as usize);
    let last = center.saturating_add(reach);
    if reach > center || last >= numeric.len() {
        return Err(Failure::usage(format!(
            "no hay suficientes valores alrededor de «{current}»; reduce --disparos o --salto"
        )));
    }
    Ok((center - reach..=last)
        .step_by(jump as usize)
        .map(|i| numeric[i].clone())
        .collect())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    pub fn node(name: &str, kind: ConfigKind) -> ConfigNode {
        ConfigNode {
            name: name.into(),
            label: name.into(),
            read_only: false,
            kind,
        }
    }

    pub fn tree() -> ConfigNode {
        let choice = |name: &str, value: &str, choices: &[&str]| {
            node(
                name,
                ConfigKind::Choice {
                    value: value.into(),
                    choices: strings(choices),
                },
            )
        };
        let children = vec![
            choice("iso", "400", &["Auto", "100", "200", "400", "800"]),
            choice("aperture", "4", &["2.8", "4", "5.6"]),
            choice(
                "shutterspeed",
                "1/60",
                &["bulb", "1/15", "1/30", "1/60", "1/125", "1/250"],
            ),
        ];
        let section = node("imgsettings", ConfigKind::Section { children });
        node(
            "main",
            ConfigKind::Section {
                children: vec![section],
            },
        )
    }

    #[test]
    fn keys() {
        let tree = tree();
        for key in ["aperture", "Apertura", "/main/imgsettings/aperture"] {
            assert_eq!(find(&tree, key).unwrap().name, "aperture");
        }
        assert!(find(&tree, "imgsettings").is_err());
        assert!(find(&tree, "nada").is_err());
    }

    #[test]
    fn choices_are_forgiving_but_exact() {
        let tree = tree();
        let set = |key, text| match parse(find(&tree, key).unwrap(), text) {
            Ok(ConfigValue::Choice(value)) => Some(value),
            _ => None,
        };
        assert_eq!(set("iso", "auto").as_deref(), Some("Auto"));
        assert_eq!(set("iso", "ISO 400").as_deref(), Some("400"));
        assert_eq!(set("aperture", "f/2,8").as_deref(), Some("2.8"));
        assert_eq!(set("aperture", "4.0").as_deref(), Some("4"));
        assert_eq!(set("shutterspeed", "1/125s").as_deref(), Some("1/125"));
        assert_eq!(set("iso", "300"), None);
    }

    #[test]
    fn other_kinds() {
        let range = node(
            "r",
            ConfigKind::Range {
                value: 0.0,
                min: -1.0,
                max: 1.0,
                step: 0.5,
            },
        );
        assert_eq!(parse(&range, "0,5"), Ok(ConfigValue::Range(0.5)));
        assert!(parse(&range, "2").is_err() && parse(&range, "NaN").is_err());
        let flag = node("t", ConfigKind::Toggle { value: None });
        assert_eq!(parse(&flag, "Sí"), Ok(ConfigValue::Toggle(true)));
        assert!(parse(&flag, "quizá").is_err());
        let clock = node("d", ConfigKind::Date { value: 0 });
        assert_eq!(
            parse(&clock, "1700000000"),
            Ok(ConfigValue::Date(1_700_000_000))
        );
        assert!(parse(&node("b", ConfigKind::Button), "1").is_err());
        let locked = ConfigNode {
            read_only: true,
            ..clock
        };
        assert!(parse(&locked, "ahora").is_err());
    }

    #[test]
    fn centered_brackets() {
        let speeds = strings(&["bulb", "1/15", "1/30", "1/60", "1/125", "1/250"]);
        assert_eq!(
            centered(&speeds, "1/60", 3, 2).unwrap(),
            ["1/15", "1/60", "1/250"]
        );
        assert_eq!(centered(&speeds, "1/60", 5, 1).unwrap().len(), 5);
        assert!(centered(&speeds, "1/60", 4, 1).is_err());
        assert!(centered(&speeds, "1/60", 3, 3).is_err());
        assert!(centered(&speeds, "bulb", 3, 1).is_err());
        assert!(centered(&speeds, "1/60", u32::MAX, u32::MAX).is_err());
    }
}
