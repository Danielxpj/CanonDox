//! Imágenes y archivos generados para la cámara simulada.
use super::config::Exposure;
use crate::{Error, FileEntry, FileId, FileKind, Result};
use chrono::{NaiveDate, NaiveDateTime};
use exif::{Field, In, Rational, Tag, Value, experimental::Writer};
use image::{Rgb, RgbImage, codecs::jpeg::JpegEncoder};
use std::io::Cursor;

const PHOTO: (u32, u32) = (1200, 800);
const THUMB: (u32, u32) = (160, 106);
const LIVE: (u32, u32) = (648, 432);

pub(super) fn date(y: i32, m: u32, d: u32, h: u32, min: u32, s: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(y, m, d)
        .and_then(|day| day.and_hms_opt(h, min, s))
        .unwrap_or_default()
}

/// Generador SplitMix64: basta para variar y rellenar, y siempre da lo mismo.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// Una toma; de ella salen el JPEG, el RAW o el vídeo.
#[derive(Debug, Clone)]
pub(super) struct Shot {
    pub seed: u64,
    pub taken: NaiveDateTime,
    pub exposure: Exposure,
}

impl Shot {
    pub fn entry(&self, id: FileId) -> FileEntry {
        let kind = FileKind::from_name(&id.name);
        let mut random = Random(self.seed ^ 0x5123);
        let (base, spread) = match kind {
            FileKind::Raw => (7_000_000, 4_000_000),
            FileKind::Video => (24_000_000, 16_000_000),
            _ => (700_000, 1_500_000),
        };
        let (width, height) = match kind {
            FileKind::Video => (3840, 2160),
            FileKind::Raw => (6000, 4000),
            _ => PHOTO,
        };
        FileEntry {
            id,
            kind,
            size: base + random.next() % spread,
            modified: Some(self.taken),
            width: Some(width),
            height: Some(height),
        }
    }

    pub fn thumbnail(&self) -> Result<Vec<u8>> {
        encode(&scene(self.seed, THUMB), 80)
    }

    /// Bloque TIFF, sin la cabecera «Exif\0\0».
    pub fn exif(&self) -> Result<Vec<u8>> {
        let ascii = |text: &str| Value::Ascii(vec![text.as_bytes().to_vec()]);
        let ratio = |value: f64, denom: u32| {
            Value::Rational(vec![Rational {
                num: (value * f64::from(denom)).round() as u32,
                denom,
            }])
        };
        let time = ascii(&self.taken.format("%Y:%m:%d %H:%M:%S").to_string());
        let exposure = &self.exposure;
        let shutter = if exposure.seconds < 0.3 {
            Value::Rational(vec![Rational {
                num: 1,
                denom: (1.0 / exposure.seconds).round() as u32,
            }])
        } else {
            ratio(exposure.seconds, 10)
        };
        let focal = [18.0, 24.0, 35.0, 50.0, 85.0, 150.0][self.seed as usize % 6];
        let mut fields = vec![
            (Tag::Make, ascii("Canon")),
            (Tag::Model, ascii(super::MODEL)),
            (Tag::Orientation, Value::Short(vec![1])),
            (Tag::DateTime, time.clone()),
            (Tag::DateTimeOriginal, time.clone()),
            (Tag::DateTimeDigitized, time),
            (Tag::ExposureTime, shutter),
            (Tag::FNumber, ratio(exposure.aperture, 10)),
            (
                Tag::PhotographicSensitivity,
                Value::Short(vec![exposure.iso.min(65535) as u16]),
            ),
            (Tag::FocalLength, ratio(focal, 1)),
            (Tag::LensModel, ascii("RF-S18-150mm F3.5-6.3 IS STM")),
            (Tag::PixelXDimension, Value::Long(vec![PHOTO.0])),
            (Tag::PixelYDimension, Value::Long(vec![PHOTO.1])),
        ];
        // EXIF guarda estos campos como ASCII; mejor omitirlos que escribirlos mal.
        for (tag, text) in [
            (Tag::Artist, &exposure.artist),
            (Tag::Copyright, &exposure.copyright),
        ] {
            if !text.is_empty() && text.is_ascii() {
                fields.push((tag, ascii(text)));
            }
        }
        let fields: Vec<_> = fields
            .into_iter()
            .map(|(tag, value)| Field {
                tag,
                ifd_num: In::PRIMARY,
                value,
            })
            .collect();
        let mut writer = Writer::new();
        for field in &fields {
            writer.push_field(field);
        }
        let mut out = Cursor::new(Vec::new());
        writer
            .write(&mut out, true)
            .map_err(|error| Error::Camera(format!("EXIF simulado: {error}")))?;
        Ok(out.into_inner())
    }

    /// JPEG completo que ocupa exactamente `size` bytes.
    fn jpeg(&self, size: usize) -> Result<Vec<u8>> {
        let exif = self.exif()?;
        let image = scene(self.seed, PHOTO);
        // Inicio de imagen y segmento APP1.
        let mut head = vec![0xff, 0xd8, 0xff, 0xe1];
        head.extend(((exif.len() + 8) as u16).to_be_bytes());
        head.extend(b"Exif\0\0");
        head.extend(exif);
        for quality in [88, 70, 50, 25] {
            let body = encode(&image, quality)?;
            let used = head.len() + body.len() - 2;
            if used + 4 > size {
                continue;
            }
            let mut out = Vec::with_capacity(size);
            out.extend(&head);
            // Segmentos APP15, que los visores ignoran, llevan el archivo a un tamaño realista.
            let mut padding = size - used;
            while padding > 0 {
                let mut segment = padding.min(65_537);
                // Cada segmento ocupa al menos 4 bytes: no se puede dejar un resto menor.
                if (1..4).contains(&(padding - segment)) {
                    segment -= 4;
                }
                out.extend([0xff, 0xef]);
                out.extend(((segment - 2) as u16).to_be_bytes());
                out.resize(out.len() + segment - 4, 0);
                padding -= segment;
            }
            out.extend(&body[2..]);
            return Ok(out);
        }
        Err(Error::Camera("la imagen simulada no cabe".into()))
    }

    pub fn reader(&self, entry: &FileEntry) -> Result<Body> {
        if entry.kind == FileKind::Jpeg {
            return Ok(Body::from_bytes(self.jpeg(entry.size as usize)?));
        }
        let brand: &[u8; 16] = if entry.kind == FileKind::Raw {
            b"crx \0\0\0\x01crx isom"
        } else {
            b"mp42\0\0\0\x01mp42isom"
        };
        let mut head = Vec::with_capacity(32);
        head.extend(24u32.to_be_bytes());
        head.extend(b"ftyp");
        head.extend(brand);
        head.extend((entry.size as u32 - 24).to_be_bytes());
        head.extend(b"mdat");
        Ok(Body {
            head,
            position: 0,
            filler: Random(self.seed ^ entry.size),
        })
    }
}

/// Contenido de un archivo: bytes conocidos y, después, relleno seudoaleatorio.
pub(super) struct Body {
    head: Vec<u8>,
    position: usize,
    filler: Random,
}

impl Body {
    pub fn from_bytes(head: Vec<u8>) -> Self {
        Self {
            head,
            position: 0,
            filler: Random(0),
        }
    }

    pub fn fill(&mut self, out: &mut [u8]) {
        let known = &self.head[self.position..];
        let count = known.len().min(out.len());
        out[..count].copy_from_slice(&known[..count]);
        self.position += count;
        for chunk in out[count..].chunks_mut(8) {
            let bytes = self.filler.next().to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
    }
}

fn encode(image: &RgbImage, quality: u8) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality)
        .encode_image(image)
        .map_err(|error| Error::Camera(format!("imagen simulada: {error}")))?;
    Ok(out)
}

fn blend(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// Paisaje de montañas distinto para cada semilla.
fn scene(seed: u64, (width, height): (u32, u32)) -> RgbImage {
    // Cielo alto, horizonte y suelo.
    const PALETTES: [[[f32; 3]; 3]; 6] = [
        [[52., 110., 180.], [190., 215., 235.], [46., 82., 58.]],
        [[42., 40., 92.], [246., 150., 92.], [44., 34., 52.]],
        [[116., 160., 190.], [236., 226., 200.], [120., 96., 60.]],
        [[20., 30., 58.], [92., 120., 160.], [18., 28., 40.]],
        [[88., 150., 160.], [240., 200., 190.], [58., 92., 84.]],
        [[120., 70., 110.], [252., 206., 130.], [74., 44., 48.]],
    ];
    let mut random = Random(seed.wrapping_mul(7919));
    let [sky, horizon, ground] = PALETTES[seed as usize % PALETTES.len()];
    let sun = (0.15 + random.unit() * 0.7, 0.15 + random.unit() * 0.3);
    let sun_size = 0.03 + random.unit() * 0.04;
    // Cuatro cordilleras, de la más lejana a la más cercana.
    let ridges: [[f32; 5]; 4] = std::array::from_fn(|i| {
        [
            0.45 + i as f32 * 0.12,
            2.0 + random.unit() * 4.0,
            random.unit() * 6.3,
            7.0 + random.unit() * 9.0,
            random.unit() * 6.3,
        ]
    });
    let (w, h) = (width as f32, height as f32);
    let mut image = RgbImage::new(width, height);
    for x in 0..width {
        let u = x as f32 / w;
        let tops = ridges.map(|[base, f1, p1, f2, p2]| {
            base + 0.07 * (u * f1 + p1).sin() + 0.025 * (u * f2 + p2).sin()
        });
        for y in 0..height {
            let v = y as f32 / h;
            let mut color = blend(sky, horizon, (v / 0.6).min(1.0));
            let distance = ((u - sun.0) * w / h).hypot(v - sun.1);
            if distance < sun_size {
                color = [255., 246., 214.];
            } else {
                let glow = (1.0 - (distance - sun_size) / 0.35).max(0.0);
                color = blend(color, [255., 236., 190.], glow * glow * 0.6);
            }
            for (i, top) in tops.iter().enumerate() {
                if v > *top {
                    let near = (i + 1) as f32 / 4.0;
                    let shade = 1.0 - (v - top) * 0.5;
                    color = blend(horizon, ground, near).map(|c| c * shade);
                }
            }
            image.put_pixel(x, y, Rgb(color.map(|c| c as u8)));
        }
    }
    image
}

/// Vista en vivo: una escena fija con un elemento en movimiento, revelada según los ajustes.
pub(super) struct LiveScene {
    base: RgbImage,
}

impl LiveScene {
    pub fn new() -> Self {
        Self {
            base: scene(4, LIVE),
        }
    }

    pub fn render(&self, exposure: &Exposure, focus: i32, frame: u64) -> Result<Vec<u8>> {
        // Se simula una respuesta de sensor de 1/2,2 y no se pasa de lo que ya sería blanco.
        let gain = 2f64.powf(exposure.stops().clamp(-7.0, 7.0) / 2.2);
        let warmth = ((exposure.kelvin - 5200.0) / 5200.0).clamp(-0.5, 0.9);
        let tint = [1.0 + warmth * 0.45, 1.0, 1.0 - warmth * 0.45];
        let curves: [[u8; 256]; 3] = tint.map(|channel| {
            std::array::from_fn(|i| (i as f64 * gain * channel).round().clamp(0.0, 255.0) as u8)
        });
        let develop = |pixel: [u8; 3]| {
            let color: [u8; 3] = std::array::from_fn(|i| curves[i][usize::from(pixel[i])]);
            if exposure.monochrome {
                let [r, g, b] = color.map(u32::from);
                [((r * 77 + g * 150 + b * 29) >> 8) as u8; 3]
            } else {
                color
            }
        };
        let mut image = self.base.clone();
        for pixel in image.pixels_mut() {
            pixel.0 = develop(pixel.0);
        }

        // Un globo cruza la escena; su borde se difumina cuanto más lejos esté el enfoque.
        let (w, h) = (LIVE.0 as f32, LIVE.1 as f32);
        let phase = frame as f32 * 0.02;
        let center = (
            w * (0.5 + 0.38 * phase.sin()),
            h * (0.42 + 0.12 * (phase * 1.7).cos()),
        );
        let radius = h * 0.11;
        let blur = 1.0 + focus.unsigned_abs() as f32 * 0.35;
        let reach = radius + blur;
        let range = |c: f32, max: u32| {
            let from = (c - reach).max(0.0) as u32;
            from..((c + reach) as u32 + 1).min(max)
        };
        for y in range(center.1, LIVE.1) {
            for x in range(center.0, LIVE.0) {
                let (dx, dy) = (x as f32 - center.0, y as f32 - center.1);
                let cover = ((radius + blur - dx.hypot(dy)) / (2.0 * blur)).clamp(0.0, 1.0);
                if cover > 0.0 {
                    let stripe = ((dx / radius * 3.0).floor() as i32).rem_euclid(2) == 0;
                    let color = if stripe {
                        [214, 64, 52]
                    } else {
                        [240, 226, 206]
                    };
                    let pixel = image.get_pixel_mut(x, y);
                    pixel.0 = blend(pixel.0.map(f32::from), develop(color).map(f32::from), cover)
                        .map(|c| c as u8);
                }
            }
        }
        encode(&image, 78)
    }
}
