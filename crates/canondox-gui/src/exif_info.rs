//! Datos de la toma legibles a partir del bloque EXIF.
use crate::fmt;
use exif::{Exif, In, Reader, Tag, Value};

pub type Rows = Vec<(&'static str, String)>;

pub struct ShotInfo {
    pub rows: Rows,
    pub orientation: Option<u8>,
}

pub fn parse(mut data: Vec<u8>) -> Option<ShotInfo> {
    // Según el origen llega el bloque TIFF pelado, con su cabecera APP1 o el JPEG completo.
    if data.starts_with(b"Exif\0\0") {
        data.drain(..6);
    }
    let exif = if data.starts_with(&[0xff, 0xd8]) {
        Reader::new()
            .read_from_container(&mut std::io::Cursor::new(data))
            .ok()?
    } else {
        Reader::new().read_raw(data).ok()?
    };
    Some(ShotInfo {
        rows: rows(&exif),
        orientation: exif
            .get_field(Tag::Orientation, In::PRIMARY)
            .and_then(|f| f.value.get_uint(0))
            .and_then(|v| u8::try_from(v).ok())
            .filter(|v| (1..=8).contains(v)),
    })
}

fn number(exif: &Exif, tag: Tag) -> Option<f64> {
    let value = match &exif.get_field(tag, In::PRIMARY)?.value {
        Value::Rational(v) => v.first()?.to_f64(),
        Value::SRational(v) => v.first()?.to_f64(),
        other => f64::from(other.get_uint(0)?),
    };
    value.is_finite().then_some(value)
}

fn text(exif: &Exif, tag: Tag) -> Option<String> {
    let Value::Ascii(parts) = &exif.get_field(tag, In::PRIMARY)?.value else {
        return None;
    };
    let text = String::from_utf8_lossy(parts.first()?)
        .trim_matches(['\0', ' '])
        .to_owned();
    (!text.is_empty()).then_some(text)
}

fn code(exif: &Exif, tag: Tag) -> Option<u32> {
    exif.get_field(tag, In::PRIMARY)?.value.get_uint(0)
}

pub fn exposure(seconds: f64) -> String {
    if seconds <= 0.0 {
        "—".into()
    } else if seconds < 0.4 {
        format!("1/{} s", (1.0 / seconds).round())
    } else {
        format!("{} s", short(seconds))
    }
}

fn short(value: f64) -> String {
    let digits = usize::from((value - value.round()).abs() > 0.04);
    fmt::decimal(value, digits)
}

fn rows(exif: &Exif) -> Rows {
    let mut rows = Rows::new();
    let mut add = |label, value: Option<String>| {
        if let Some(value) = value {
            rows.push((label, value));
        }
    };
    add("Exposición", number(exif, Tag::ExposureTime).map(exposure));
    add(
        "Apertura",
        number(exif, Tag::FNumber).map(|v| format!("f/{}", short(v))),
    );
    add(
        "ISO",
        code(exif, Tag::PhotographicSensitivity).map(|v| v.to_string()),
    );
    add(
        "Distancia focal",
        number(exif, Tag::FocalLength).map(|v| format!("{} mm", short(v))),
    );
    add("Objetivo", text(exif, Tag::LensModel));
    add(
        "Compensación",
        number(exif, Tag::ExposureBiasValue)
            .filter(|v| v.abs() > 0.01)
            .map(|v| {
                let sign = if v > 0.0 { "+" } else { "−" };
                format!("{sign}{} EV", short(v.abs()))
            }),
    );
    add(
        "Programa",
        code(exif, Tag::ExposureProgram).and_then(|v| {
            Some(
                match v {
                    1 => "Manual",
                    2 => "Automático (P)",
                    3 => "Prioridad de apertura (Av)",
                    4 => "Prioridad de obturación (Tv)",
                    5 => "Creativo",
                    6 => "Acción",
                    7 => "Retrato",
                    8 => "Paisaje",
                    _ => return None,
                }
                .to_owned(),
            )
        }),
    );
    add(
        "Medición",
        code(exif, Tag::MeteringMode).and_then(|v| {
            Some(
                match v {
                    1 => "Promedio",
                    2 => "Ponderada al centro",
                    3 => "Puntual",
                    5 => "Evaluativa",
                    6 => "Parcial",
                    _ => return None,
                }
                .to_owned(),
            )
        }),
    );
    add(
        "Flash",
        code(exif, Tag::Flash).map(|v| if v & 1 == 1 { "Disparado" } else { "No" }.to_owned()),
    );
    add(
        "Balance de blancos",
        code(exif, Tag::WhiteBalance)
            .map(|v| if v == 0 { "Automático" } else { "Manual" }.to_owned()),
    );
    add("Cámara", text(exif, Tag::Model));
    add("Autor", text(exif, Tag::Artist));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use exif::{Field, Rational, experimental::Writer};

    #[test]
    fn exposures() {
        assert_eq!(exposure(0.004), "1/250 s");
        assert_eq!(exposure(2.5), "2,5 s");
        assert_eq!(exposure(30.0), "30 s");
    }

    #[test]
    fn reads_raw_and_prefixed_blocks() {
        let field = |tag, value| Field {
            tag,
            ifd_num: In::PRIMARY,
            value,
        };
        let fields = [
            field(
                Tag::ExposureTime,
                Value::Rational(vec![Rational { num: 1, denom: 500 }]),
            ),
            field(
                Tag::FNumber,
                Value::Rational(vec![Rational { num: 28, denom: 10 }]),
            ),
            field(Tag::PhotographicSensitivity, Value::Short(vec![400])),
            field(Tag::Orientation, Value::Short(vec![6])),
        ];
        let mut writer = Writer::new();
        for f in &fields {
            writer.push_field(f);
        }
        let mut out = std::io::Cursor::new(Vec::new());
        writer.write(&mut out, false).unwrap();
        let block = out.into_inner();
        let mut prefixed = b"Exif\0\0".to_vec();
        prefixed.extend(&block);
        for data in [block, prefixed] {
            let info = parse(data).unwrap();
            assert_eq!(info.orientation, Some(6));
            assert_eq!(info.rows[0], ("Exposición", "1/500 s".into()));
            assert_eq!(info.rows[1], ("Apertura", "f/2,8".into()));
            assert_eq!(info.rows[2], ("ISO", "400".into()));
        }
        assert!(parse(b"basura".to_vec()).is_none());
    }
}
