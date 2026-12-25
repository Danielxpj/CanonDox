//! Decodificación de imágenes. Todo aquí es puro y se llama desde hilos de trabajo.
use gtk::{gdk, glib, prelude::*};
use image::{DynamicImage, ImageDecoder, ImageReader, metadata::Orientation};
use std::io::Cursor;

/// Píxeles RGB listos para convertirse en textura en el hilo principal.
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    data: Vec<u8>,
}

impl Pixels {
    pub fn into_texture(self) -> gdk::Texture {
        let stride = self.width as usize * 3;
        gdk::MemoryTexture::new(
            self.width as i32,
            self.height as i32,
            gdk::MemoryFormat::R8g8b8,
            &glib::Bytes::from_owned(self.data),
            stride,
        )
        .upcast()
    }
}

fn read_image(data: &[u8]) -> Option<(DynamicImage, Orientation)> {
    let reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    Some((DynamicImage::from_decoder(decoder).ok()?, orientation))
}

/// `max` limita el lado mayor; `fallback` es la orientación EXIF si la imagen no trae la suya.
pub fn decode(data: &[u8], max: Option<u32>, fallback: Option<u8>) -> Option<Pixels> {
    let (mut image, mut orientation) = read_image(data)?;
    if orientation == Orientation::NoTransforms {
        orientation = fallback
            .and_then(Orientation::from_exif)
            .unwrap_or(orientation);
    }
    if let Some(max) = max.filter(|m| image.width().max(image.height()) > *m) {
        image = image.thumbnail(max, max);
    }
    image.apply_orientation(orientation);
    let rgb = image.into_rgb8();
    Some(Pixels {
        width: rgb.width(),
        height: rgb.height(),
        data: rgb.into_raw(),
    })
}

/// JPEG incrustado en un CR3: el de tamaño completo al comienzo de `mdat` o, si no, el de `PRVW`.
pub fn embedded_jpeg(data: &[u8]) -> Option<&[u8]> {
    mdat_jpeg(data).or_else(|| prvw_jpeg(data))
}

fn be32(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

fn mdat_jpeg(data: &[u8]) -> Option<&[u8]> {
    let mut at = 0usize;
    loop {
        let short = be32(data, at)? as u64;
        let kind = data.get(at + 4..at + 8)?;
        let (header, size) = match short {
            0 => (8, (data.len() - at) as u64),
            1 => (
                16,
                (u64::from(be32(data, at + 8)?) << 32) | u64::from(be32(data, at + 12)?),
            ),
            n => (8, n),
        };
        if size < header {
            return None;
        }
        if kind == b"mdat" {
            let body = data.get(at + header as usize..)?;
            return body.starts_with(&[0xff, 0xd8, 0xff]).then_some(body);
        }
        at = at.checked_add(usize::try_from(size).ok()?)?;
    }
}

fn prvw_jpeg(data: &[u8]) -> Option<&[u8]> {
    // La vista previa está en los primeros megabytes, antes de los datos RAW.
    let head = &data[..data.len().min(8 << 20)];
    let tag = head.windows(4).position(|w| w == b"PRVW")?;
    let start = head
        .get(tag..(tag + 64).min(head.len()))?
        .windows(3)
        .position(|w| w == [0xff, 0xd8, 0xff])?
        + tag;
    data.get(start..)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(w, h)
            .write_to(&mut out, image::ImageFormat::Jpeg)
            .unwrap();
        out.into_inner()
    }

    fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = (body.len() as u32 + 8).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn scales_and_rotates() {
        let data = jpeg(300, 200);
        let small = decode(&data, Some(150), None).unwrap();
        assert_eq!((small.width, small.height), (150, 100));
        let turned = decode(&data, None, Some(6)).unwrap();
        assert_eq!((turned.width, turned.height), (200, 300));
        assert!(decode(b"no es una imagen", None, None).is_none());
    }

    #[test]
    fn finds_jpeg_inside_cr3() {
        let picture = jpeg(64, 48);
        let mut raw = atom(b"ftyp", b"crx ");
        let mut body = picture.clone();
        body.extend_from_slice(&[0; 50]);
        raw.extend(atom(b"mdat", &body));
        let found = decode(embedded_jpeg(&raw).unwrap(), None, None).unwrap();
        assert_eq!((found.width, found.height), (64, 48));

        let mut preview = b"\0\0\0\0\0\x01\0\x40\0\x30\0\x01\0\0\0\0".to_vec();
        preview.extend(&picture);
        let mut raw = atom(b"uuid", &atom(b"PRVW", &preview));
        raw.extend(atom(b"mdat", &[0; 50]));
        assert!(decode(embedded_jpeg(&raw).unwrap(), None, None).is_some());
        assert!(embedded_jpeg(&atom(b"ftyp", b"crx ")).is_none());
        assert!(embedded_jpeg(&[0; 7]).is_none());
    }
}
