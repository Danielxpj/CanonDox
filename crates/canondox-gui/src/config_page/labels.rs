//! Nombres en español para las claves y valores que libgphoto2 entrega en inglés.
//! Solo afecta a lo que se muestra: hacia la cámara siempre viaja el valor original.
use canondox_core::{ConfigKind, ConfigNode, ConfigValue};

/// Sección principal → (título, icono).
pub fn section(node: &ConfigNode) -> (String, &'static str) {
    let (title, icon) = match node.name.as_str() {
        "actions" => ("Acciones", "system-run-symbolic"),
        "settings" => ("Ajustes de la cámara", "emblem-system-symbolic"),
        "status" => ("Estado", "dialog-information-symbolic"),
        "imgsettings" => ("Imagen", "image-x-generic-symbolic"),
        "capturesettings" => ("Captura", "camera-photo-symbolic"),
        "other" => ("Propiedades PTP", "applications-engineering-symbolic"),
        _ => return (label(node), "view-list-symbolic"),
    };
    (title.into(), icon)
}

pub fn label(node: &ConfigNode) -> String {
    match key(&node.name) {
        Some(text) => text.into(),
        None if node.label.trim().is_empty() => node.name.clone(),
        None => node.label.clone(),
    }
}

fn key(name: &str) -> Option<&'static str> {
    Some(match name {
        "shutterspeed" | "shutterspeed2" | "eos-shutterspeed" => "Velocidad de obturación",
        "aperture" | "f-number" => "Diafragma",
        "iso" => "Sensibilidad ISO",
        "autoiso" => "ISO automático",
        "exposurecompensation" => "Compensación de exposición",
        "whitebalance" => "Balance de blancos",
        "colortemperature" => "Temperatura de color",
        "whitebalanceadjusta" => "Ajuste de blancos (ámbar-azul)",
        "whitebalanceadjustb" => "Ajuste de blancos (verde-magenta)",
        "whitebalancexa" => "Ajuste de blancos X (ámbar-azul)",
        "whitebalancexb" => "Ajuste de blancos X (verde-magenta)",
        "meteringmode" | "exposuremetermode" => "Medición",
        "focusmode" | "focusmode2" => "Modo de enfoque",
        "drivemode" | "capturemode" => "Modo de disparo",
        "imageformat" | "imagequality" => "Formato de imagen",
        "imageformatsd" => "Formato de imagen (SD)",
        "imageformatcf" => "Formato de imagen (CF)",
        "imageformatexthd" => "Formato de imagen (disco externo)",
        "imagesize" => "Tamaño de imagen",
        "picturestyle" => "Estilo de imagen",
        "colorspace" => "Espacio de color",
        "autoexposuremode" => "Modo de exposición",
        "autoexposuremodedial" => "Dial de modos",
        "aeb" => "Horquillado automático (AEB)",
        "bracketmode" => "Modo de horquillado",
        "alomode" => "Luminosidad automática (ALO)",
        "aspectratio" => "Proporción de imagen",
        "strobofiring" => "Disparo del flash",
        "flashmode" => "Modo de flash",
        "highisonr" => "Reducción de ruido a ISO alto",
        "continuousaf" => "AF continuo",
        "movieservoaf" => "AF servo en video",
        "liveviewsize" => "Tamaño de la vista en vivo",
        "evfmode" => "Visor electrónico",
        "depthoffield" => "Vista previa de profundidad de campo",
        "zoom" => "Zoom",
        "zoomspeed" => "Velocidad del zoom",
        "eoszoom" => "Ampliación de la vista en vivo",
        "eoszoomposition" => "Posición de la ampliación",
        "autofocusdrive" => "Accionar autoenfoque",
        "cancelautofocus" => "Cancelar autoenfoque",
        "manualfocusdrive" => "Mover el enfoque",
        "eosremoterelease" => "Disparador remoto",
        "bulb" => "Exposición Bulb",
        "uilock" => "Bloquear los controles de la cámara",
        "popupflash" => "Levantar el flash",
        "viewfinder" => "Vista en vivo",
        "movierecordtarget" => "Destino de la grabación",
        "eosmoviemode" => "Modo de video",
        "opcode" => "Operación PTP directa",
        "output" => "Salida de imagen",
        "remotemode" => "Modo remoto",
        "capturetarget" => "Destino de las capturas",
        "capture" => "Captura",
        "datetime" => "Fecha y hora de la cámara",
        "datetimeutc" => "Fecha y hora de la cámara (UTC)",
        "syncdatetime" => "Sincronizar fecha y hora",
        "syncdatetimeutc" => "Sincronizar fecha y hora (UTC)",
        "reviewtime" => "Tiempo de revisión",
        "autopoweroff" => "Apagado automático",
        "ownername" => "Propietario",
        "artist" => "Autor",
        "copyright" => "Derechos de autor",
        "nickname" => "Apodo de la cámara",
        "customfuncex" => "Funciones personalizadas",
        "focusinfo" => "Información de enfoque",
        "focusarea" => "Zona de enfoque",
        "serialnumber" | "eosserialnumber" => "Número de serie",
        "manufacturer" => "Fabricante",
        "cameramodel" => "Modelo",
        "model" => "Código de modelo",
        "deviceversion" => "Versión de firmware",
        "vendorextension" => "Extensión del fabricante",
        "ptpversion" => "Versión de PTP",
        "batterylevel" => "Nivel de batería",
        "lensname" => "Objetivo",
        "lensserial" => "Número de serie del objetivo",
        "shuttercounter" => "Contador de disparos",
        "availableshots" => "Disparos disponibles",
        "burstnumber" => "Disparos por ráfaga",
        _ => return None,
    })
}

/// Valor legible de una opción.
pub fn choice(value: &str) -> String {
    if value.trim().is_empty() {
        return "(vacío)".into();
    }
    if let Some(text) = phrase(value) {
        return text.into();
    }
    if value.contains("JPEG") || value.contains("RAW") || value.contains("HEIF") {
        return value
            .split(" + ")
            .map(|part| {
                part.split(' ')
                    .map(|w| match w {
                        "Large" => "Grande",
                        "Medium" => "Mediano",
                        "Small" | "Smaller" | "Tiny" => "Pequeño",
                        "Fine" => "fino",
                        "Normal" => "normal",
                        "Superfine" => "superfino",
                        other => other,
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join(" + ");
    }
    if let Some(n) = value.strip_prefix("User defined ") {
        return format!("Personalizado {n}");
    }
    if let Some(rest) = value.strip_prefix("Unknown value ") {
        return format!("Valor desconocido {rest}");
    }
    value.into()
}

fn phrase(value: &str) -> Option<&'static str> {
    Some(match value.to_ascii_lowercase().as_str() {
        "auto" | "automatic" => "Automático",
        "implicit auto" => "Automático (implícito)",
        "on" => "Activado",
        "off" => "Desactivado",
        "none" => "Ninguno",
        "yes" => "Sí",
        "no" => "No",
        "enable" | "enabled" => "Habilitado",
        "disable" | "disabled" => "Deshabilitado",
        "unknown" => "Desconocido",
        "undefined" => "Sin definir",
        "bulb" => "Bulb (B)",
        "time" => "Tiempo (T)",
        "awb white" => "Automático (prioridad blanco)",
        "awb ambience" => "Automático (prioridad ambiente)",
        "daylight" => "Luz de día",
        "shade" | "shadow" => "Sombra",
        "cloudy" => "Nublado",
        "tungsten" => "Tungsteno",
        "fluorescent" => "Fluorescente",
        "flash" => "Flash",
        "color temperature" => "Temperatura de color",
        "custom" => "Personalizado",
        "custom 1" => "Personalizado 1",
        "custom 2" => "Personalizado 2",
        "custom 3" => "Personalizado 3",
        "evaluative" => "Evaluativa",
        "partial" => "Parcial",
        "spot" => "Puntual",
        "multi-spot" => "Multipunto",
        "average" => "Promediada",
        "center-weighted average" | "center weighted average" => "Promediada al centro",
        "one shot" => "One-Shot (foto fija)",
        "ai focus" => "AI Focus (mixto)",
        "ai servo" => "Servo (movimiento)",
        "manual" => "Manual",
        "single" => "Disparo único",
        "continuous" => "Continuo",
        "continuous high speed" => "Continuo rápido",
        "continuous low speed" => "Continuo lento",
        "super high speed continuous shooting" => "Continuo ultrarrápido",
        "single: silent shooting" | "single silent" => "Único silencioso",
        "continuous silent" | "continuous: silent shooting" => "Continuo silencioso",
        "silent hs continuous" => "Continuo rápido silencioso",
        "silent ls continuous" => "Continuo lento silencioso",
        "timer 10 sec" => "Temporizador 10 s",
        "timer 2 sec" => "Temporizador 2 s",
        "continuous timer" => "Temporizador continuo",
        "video" => "Video",
        "standard" => "Estándar",
        "portrait" => "Retrato",
        "landscape" => "Paisaje",
        "fine detail" => "Detalle fino",
        "neutral" => "Neutro",
        "faithful" => "Fiel",
        "monochrome" => "Monocromo",
        "internal ram" => "Memoria interna (solo al equipo)",
        "memory card" => "Tarjeta de memoria",
        "sdram" => "Memoria interna",
        "card" => "Tarjeta",
        "low" => "Baja",
        "high" => "Alta",
        "normal" => "Normal",
        "strong" => "Fuerte",
        "press half" => "Presionar a medias",
        "press full" => "Presionar a fondo",
        "press half mf" => "Presionar a medias (sin AF)",
        "press full mf" => "Presionar a fondo (sin AF)",
        "press 1" => "Presionar 1",
        "press 2" => "Presionar 2",
        "press 3" => "Presionar 3",
        "release half" => "Soltar a medias",
        "release full" => "Soltar a fondo",
        "release 1" => "Soltar 1",
        "release 2" => "Soltar 2",
        "release 3" => "Soltar 3",
        "immediate" => "Inmediato",
        "near 1" => "Cerca 1",
        "near 2" => "Cerca 2",
        "near 3" => "Cerca 3",
        "far 1" => "Lejos 1",
        "far 2" => "Lejos 2",
        "far 3" => "Lejos 3",
        "small" => "Pequeño",
        "medium" => "Mediano",
        "large" => "Grande",
        "adobe rgb" => "Adobe RGB",
        "p" => "Programa (P)",
        "tv" => "Prioridad de obturación (Tv)",
        "av" => "Prioridad de apertura (Av)",
        "fv" => "Prioridad flexible (Fv)",
        "a_dep" | "a-dep" => "Profundidad automática",
        "m_dep" | "m-dep" => "Profundidad manual",
        "lock" => "Bloqueado",
        "green" => "Automático",
        "night portrait" => "Retrato nocturno",
        "sports" => "Deportes",
        "closeup" => "Primer plano",
        "flash off" => "Sin flash",
        _ => return None,
    })
}

/// Texto de cualquier valor de configuración.
pub fn value(value: &ConfigValue) -> String {
    match value {
        ConfigValue::Text(t) if t.trim().is_empty() => "(vacío)".into(),
        ConfigValue::Text(t) => t.clone(),
        ConfigValue::Range(v) => number(*v),
        ConfigValue::Toggle(true) => "Activado".into(),
        ConfigValue::Toggle(false) => "Desactivado".into(),
        ConfigValue::Choice(c) => choice(c),
        ConfigValue::Date(d) => date(*d),
    }
}

pub fn number(v: f32) -> String {
    let text = format!("{v:.2}");
    text.trim_end_matches('0')
        .trim_end_matches('.')
        .replace('.', ",")
}

pub fn date(seconds: i64) -> String {
    chrono::DateTime::from_timestamp(seconds, 0).map_or_else(
        || "Fecha no válida".into(),
        |d| {
            d.with_timezone(&chrono::Local)
                .format("%d/%m/%Y %H:%M:%S")
                .to_string()
        },
    )
}

/// Valor actual de un nodo; None en secciones, botones e interruptores sin estado conocido.
pub fn current(node: &ConfigNode) -> Option<ConfigValue> {
    Some(match &node.kind {
        ConfigKind::Section { .. } | ConfigKind::Button => return None,
        ConfigKind::Text { value } => ConfigValue::Text(value.clone()),
        ConfigKind::Range { value, .. } => ConfigValue::Range(*value),
        ConfigKind::Toggle { value } => ConfigValue::Toggle((*value)?),
        ConfigKind::Choice { value, .. } => ConfigValue::Choice(value.clone()),
        ConfigKind::Date { value } => ConfigValue::Date(*value),
    })
}

/// Escribirlo ejecuta algo en vez de guardar un valor, así que no hay nada que confirmar.
pub fn is_action(node: &ConfigNode) -> bool {
    matches!(node.kind, ConfigKind::Button)
        || matches!(
            node.name.as_str(),
            "autofocusdrive"
                | "cancelautofocus"
                | "manualfocusdrive"
                | "eosremoterelease"
                | "opcode"
                | "popupflash"
                | "syncdatetime"
                | "syncdatetimeutc"
        )
}

/// Texto en minúsculas y sin tildes, para buscar.
pub fn fold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' => 'a',
            'é' => 'e',
            'í' => 'i',
            'ó' => 'o',
            'ú' | 'ü' => 'u',
            c => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_formats_by_parts() {
        assert_eq!(choice("Large Fine JPEG"), "Grande fino JPEG");
        assert_eq!(
            choice("cRAW + Small Normal JPEG"),
            "cRAW + Pequeño normal JPEG"
        );
    }

    #[test]
    fn keeps_technical_values() {
        for v in ["1/125", "5.6", "0.3", "6400", "sRGB"] {
            assert_eq!(choice(v), v);
        }
        assert_eq!(choice("Shadow"), "Sombra");
    }

    #[test]
    fn unknown_keys_use_camera_label() {
        let node = |name: &str, label: &str| ConfigNode {
            name: name.into(),
            label: label.into(),
            read_only: false,
            kind: ConfigKind::Button,
        };
        assert_eq!(label(&node("d1ff", "Raw thing")), "Raw thing");
        assert_eq!(label(&node("d1ff", " ")), "d1ff");
        assert_eq!(label(&node("iso", "ISO Speed")), "Sensibilidad ISO");
    }

    #[test]
    fn folds_and_formats() {
        assert_eq!(fold("Exposición"), "exposicion");
        assert_eq!(number(5.5), "5,5");
        assert_eq!(number(100.0), "100");
    }
}
