//! Árbol de ajustes simulado, con las mismas claves y opciones que da libgphoto2 en una EOS R10.
use crate::{ConfigKind, ConfigNode, ConfigValue, Error, Result};

const SHUTTER: &[&str] = &[
    "bulb", "30", "25", "20", "15", "13", "10", "8", "6", "5", "4", "3.2", "2.5", "2", "1.6",
    "1.3", "1", "0.8", "0.6", "0.5", "0.4", "0.3", "1/4", "1/5", "1/6", "1/8", "1/10", "1/13",
    "1/15", "1/20", "1/25", "1/30", "1/40", "1/50", "1/60", "1/80", "1/100", "1/125", "1/160",
    "1/200", "1/250", "1/320", "1/400", "1/500", "1/640", "1/800", "1/1000", "1/1250", "1/1600",
    "1/2000", "1/2500", "1/3200", "1/4000",
];
const ISO: &[&str] = &[
    "Auto", "100", "125", "160", "200", "250", "320", "400", "500", "640", "800", "1000", "1250",
    "1600", "2000", "2500", "3200", "4000", "5000", "6400", "8000", "10000", "12800", "16000",
    "20000", "25600", "32000",
];
const APERTURE: &[&str] = &[
    "3.5", "4", "4.5", "5", "5.6", "6.3", "7.1", "8", "9", "10", "11", "13", "14", "16", "18",
    "20", "22",
];
const COMPENSATION: &[&str] = &[
    "-3", "-2.6", "-2.3", "-2", "-1.6", "-1.3", "-1", "-0.6", "-0.3", "0", "0.3", "0.6", "1",
    "1.3", "1.6", "2", "2.3", "2.6", "3",
];

fn node(name: &str, label: &str, kind: ConfigKind) -> ConfigNode {
    ConfigNode {
        name: name.into(),
        label: label.into(),
        read_only: false,
        kind,
    }
}

fn section(name: &str, label: &str, children: Vec<ConfigNode>) -> ConfigNode {
    node(name, label, ConfigKind::Section { children })
}

fn options(name: &str, label: &str, value: &str, choices: &[&str]) -> ConfigNode {
    let kind = ConfigKind::Choice {
        value: value.into(),
        choices: choices.iter().map(|c| (*c).to_owned()).collect(),
    };
    node(name, label, kind)
}

fn toggle(name: &str, label: &str, value: Option<bool>) -> ConfigNode {
    node(name, label, ConfigKind::Toggle { value })
}

fn field(name: &str, label: &str, value: &str) -> ConfigNode {
    let kind = ConfigKind::Text {
        value: value.into(),
    };
    node(name, label, kind)
}

fn fixed(mut node: ConfigNode) -> ConfigNode {
    node.read_only = true;
    node
}

pub(super) fn tree() -> ConfigNode {
    let actions = vec![
        toggle(
            "syncdatetimeutc",
            "Sincronizar fecha y hora con el PC (UTC)",
            None,
        ),
        toggle("syncdatetime", "Sincronizar fecha y hora con el PC", None),
        toggle("bulb", "Modo bulb", None),
        toggle("autofocusdrive", "Accionar autofoco", None),
        options(
            "manualfocusdrive",
            "Mover el enfoque manual",
            "None",
            &[
                "Near 1", "Near 2", "Near 3", "None", "Far 1", "Far 2", "Far 3",
            ],
        ),
        toggle("cancelautofocus", "Anular autofoco", None),
        toggle("viewfinder", "Vista en vivo", Some(false)),
        options(
            "eosremoterelease",
            "Disparador remoto",
            "None",
            &[
                "None",
                "Press Half AF",
                "Press Full AF",
                "Press Half MF",
                "Press Full MF",
                "Release Half",
                "Release Full",
                "Release",
            ],
        ),
    ];
    let settings = vec![
        node(
            "datetime",
            "Fecha y hora de la cámara",
            ConfigKind::Date { value: 0 },
        ),
        options(
            "reviewtime",
            "Revisión de imagen",
            "2 seconds",
            &["None", "2 seconds", "4 seconds", "8 seconds", "Hold"],
        ),
        options(
            "movierecordtarget",
            "Destino de la grabación",
            "None",
            &["None", "SDRAM", "Card"],
        ),
        options("evfmode", "Modo del visor electrónico", "1", &["0", "1"]),
        field("ownername", "Nombre del propietario", "Demostración"),
        field("artist", "Autor", "CanonDox"),
        field("copyright", "Copyright", ""),
        field("nickname", "Apodo de la cámara", "EOSR10"),
        options(
            "capturetarget",
            "Destino de los disparos remotos",
            "Internal RAM",
            &["Internal RAM", "Memory card"],
        ),
        options(
            "autopoweroff",
            "Apagado automático",
            "60",
            &["0", "30", "60", "180", "300"],
        ),
    ];
    let status = vec![
        fixed(field("manufacturer", "Fabricante", "Canon.Inc")),
        fixed(field("cameramodel", "Modelo", super::MODEL)),
        fixed(field("deviceversion", "Versión de firmware", "3-1.6.0")),
        fixed(field("serialnumber", "Número de serie", "0000demo0000r10")),
        fixed(field("batterylevel", "Nivel de batería", "75%")),
        fixed(field(
            "lensname",
            "Objetivo",
            "RF-S18-150mm F3.5-6.3 IS STM",
        )),
        fixed(field("shuttercounter", "Disparos realizados", "4218")),
        fixed(field("availableshots", "Disparos disponibles", "0")),
    ];
    let image = vec![
        options(
            "imageformat",
            "Formato de imagen",
            "RAW + L",
            &[
                "L", "cL", "M", "cM", "S1", "cS1", "S2", "RAW + L", "RAW", "cRAW + L", "cRAW",
            ],
        ),
        options("iso", "Sensibilidad ISO", "400", ISO),
        options(
            "whitebalance",
            "Balance de blancos",
            "Auto",
            &[
                "Auto",
                "AWB White",
                "Daylight",
                "Shadow",
                "Cloudy",
                "Tungsten",
                "Fluorescent",
                "Flash",
                "Manual",
                "Color Temperature",
            ],
        ),
        node(
            "colortemperature",
            "Temperatura de color",
            ConfigKind::Range {
                value: 5200.0,
                min: 2500.0,
                max: 10000.0,
                step: 100.0,
            },
        ),
        options(
            "colorspace",
            "Espacio de color",
            "sRGB",
            &["sRGB", "AdobeRGB"],
        ),
    ];
    let capture = vec![
        options(
            "exposurecompensation",
            "Compensación de exposición",
            "0",
            COMPENSATION,
        ),
        options(
            "focusmode",
            "Modo de enfoque",
            "One Shot",
            &["One Shot", "AI Focus", "AI Servo", "Manual"],
        ),
        options("continuousaf", "Enfoque continuo", "Off", &["Off", "On"]),
        options(
            "afmethod",
            "Método de enfoque",
            "WholeAreaAF",
            &[
                "LiveSpotAF",
                "Live",
                "LiveSingleExpandCross",
                "LiveSingleExpandSurround",
                "FlexibleZoneAF1",
                "FlexibleZoneAF2",
                "FlexibleZoneAF3",
                "WholeAreaAF",
            ],
        ),
        fixed(options(
            "autoexposuremode",
            "Modo de exposición",
            "Manual",
            &["P", "TV", "AV", "Manual", "Bulb", "Fv", "Auto", "Custom"],
        )),
        options(
            "drivemode",
            "Modo de avance",
            "Single",
            &[
                "Single",
                "Super high speed continuous shooting",
                "Continuous high speed",
                "Continuous low speed",
                "Timer 10 sec",
                "Timer 2 sec",
                "Continuous timer",
            ],
        ),
        options(
            "picturestyle",
            "Estilo de imagen",
            "Auto",
            &[
                "Auto",
                "Standard",
                "Portrait",
                "Landscape",
                "Fine detail",
                "Neutral",
                "Faithful",
                "Monochrome",
                "User defined 1",
                "User defined 2",
                "User defined 3",
            ],
        ),
        options("aperture", "Apertura", "5.6", APERTURE),
        options("shutterspeed", "Velocidad de obturación", "1/125", SHUTTER),
        options(
            "meteringmode",
            "Modo de medición",
            "Evaluative",
            &["Evaluative", "Partial", "Spot", "Center-weighted average"],
        ),
        options(
            "aeb",
            "Horquillado automático",
            "off",
            &["off", "+/- 1/3", "+/- 2/3", "+/- 1", "+/- 2", "+/- 3"],
        ),
    ];
    section(
        "main",
        "Ajustes de la cámara",
        vec![
            section("actions", "Acciones", actions),
            section("settings", "Ajustes generales", settings),
            section("status", "Estado", status),
            section("imgsettings", "Imagen", image),
            section("capturesettings", "Captura", capture),
        ],
    )
}

pub(super) fn find_mut<'a>(node: &'a mut ConfigNode, name: &str) -> Option<&'a mut ConfigNode> {
    if node.name == name {
        return Some(node);
    }
    match &mut node.kind {
        ConfigKind::Section { children } => children.iter_mut().find_map(|c| find_mut(c, name)),
        _ => None,
    }
}

pub(super) fn remove(node: &mut ConfigNode, name: &str) {
    if let ConfigKind::Section { children } = &mut node.kind {
        children.retain(|child| child.name != name);
        for child in children {
            remove(child, name);
        }
    }
}

pub(super) fn choice<'a>(config: &'a ConfigNode, key: &str) -> Option<&'a str> {
    match &config.find(key)?.kind {
        ConfigKind::Choice { value, .. } => Some(value),
        _ => None,
    }
}

pub(super) fn text(config: &ConfigNode, key: &str) -> Option<String> {
    match &config.find(key)?.kind {
        ConfigKind::Text { value } => Some(value.clone()),
        _ => None,
    }
}

pub(super) fn check(node: &ConfigNode, value: &ConfigValue) -> Result<()> {
    if node.read_only {
        return Err(Error::Camera(format!(
            "«{}» es de solo lectura",
            node.label
        )));
    }
    let valid = match (&node.kind, value) {
        (ConfigKind::Choice { choices, .. }, ConfigValue::Choice(value)) => choices.contains(value),
        (ConfigKind::Range { min, max, .. }, ConfigValue::Range(value)) => {
            (*min..=*max).contains(value)
        }
        (ConfigKind::Text { .. }, ConfigValue::Text(_))
        | (ConfigKind::Toggle { .. }, ConfigValue::Toggle(_))
        | (ConfigKind::Date { .. }, ConfigValue::Date(_)) => true,
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(Error::Camera(format!(
            "valor no válido para «{}»",
            node.label
        )))
    }
}

pub(super) fn store(node: &mut ConfigNode, new: &ConfigValue) {
    match (&mut node.kind, new) {
        (ConfigKind::Text { value }, ConfigValue::Text(new)) => value.clone_from(new),
        (ConfigKind::Range { value, .. }, ConfigValue::Range(new)) => *value = *new,
        (ConfigKind::Toggle { value }, ConfigValue::Toggle(new)) => *value = Some(*new),
        (ConfigKind::Choice { value, .. }, ConfigValue::Choice(new)) => value.clone_from(new),
        (ConfigKind::Date { value }, ConfigValue::Date(new)) => *value = *new,
        _ => {}
    }
}

/// Parámetros que se reflejan en las imágenes generadas.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Exposure {
    pub iso: u32,
    pub aperture: f64,
    pub seconds: f64,
    pub compensation: f64,
    pub kelvin: f64,
    pub monochrome: bool,
    pub artist: String,
    pub copyright: String,
}

impl Exposure {
    pub fn read(config: &ConfigNode) -> Self {
        let number = |key: &str, default: f64| {
            choice(config, key)
                .and_then(|value| value.parse().ok())
                .unwrap_or(default)
        };
        // Apariencia de una escena de día al elegir cada balance.
        let kelvin = match choice(config, "whitebalance") {
            Some("Tungsten") => 3200.0,
            Some("Fluorescent") => 4000.0,
            Some("Cloudy" | "Flash") => 6000.0,
            Some("Shadow") => 7000.0,
            Some("Color Temperature") => match config.find("colortemperature").map(|n| &n.kind) {
                Some(ConfigKind::Range { value, .. }) => f64::from(*value),
                _ => 5200.0,
            },
            _ => 5200.0,
        };
        Self {
            iso: number("iso", 400.0) as u32,
            aperture: number("aperture", 5.6),
            seconds: choice(config, "shutterspeed").map_or(1.0 / 125.0, seconds),
            compensation: number("exposurecompensation", 0.0),
            kelvin,
            monochrome: choice(config, "picturestyle") == Some("Monochrome"),
            artist: text(config, "artist").unwrap_or_default(),
            copyright: text(config, "copyright").unwrap_or_default(),
        }
    }

    /// Ajustes variados pero correctos para las fotos que ya están en la tarjeta.
    pub fn sample(number: u32) -> Self {
        let combos = [
            (100, 5.6, 1.0 / 500.0),
            (200, 8.0, 1.0 / 500.0),
            (400, 5.6, 1.0 / 2000.0),
            (800, 11.0, 1.0 / 1000.0),
            (100, 4.0, 1.0 / 1000.0),
        ];
        let (iso, aperture, seconds) = combos[number as usize % combos.len()];
        Self {
            iso,
            aperture,
            seconds,
            compensation: 0.0,
            kelvin: 5200.0,
            monochrome: false,
            artist: "CanonDox".into(),
            copyright: String::new(),
        }
    }

    /// Pasos de luz respecto a ISO 400, f/5.6 y 1/125, que es como arranca la simulación.
    pub fn stops(&self) -> f64 {
        let light = |iso: f64, aperture: f64, seconds: f64| iso * seconds / (aperture * aperture);
        let current = light(
            f64::from(self.iso.max(1)),
            self.aperture,
            self.seconds.max(1e-5),
        );
        (current / light(400.0, 5.6, 1.0 / 125.0)).log2() + self.compensation
    }
}

fn seconds(text: &str) -> f64 {
    let value = match text.split_once('/') {
        Some((a, b)) => a
            .parse::<f64>()
            .ok()
            .zip(b.parse::<f64>().ok())
            .map(|(a, b)| a / b),
        None => text.parse().ok(),
    };
    value.unwrap_or(1.0)
}
