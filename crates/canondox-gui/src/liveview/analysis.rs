//! Análisis de imagen puro (sin GTK) sobre RGB de 8 bits entrelazado.

pub type Rgb = [u8; 3];

const ZEBRA_DARK: Rgb = [24, 24, 24];
const ZEBRA_LIGHT: Rgb = [255, 255, 255];
/// Ancho en píxeles de cada franja de la cebra.
const ZEBRA_BAND: usize = 4;
/// Por debajo de esto una zona se considera sin información en sombras.
const SHADOW_LIMIT: u8 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Histogram {
    pub luma: [u32; 256],
    pub red: [u32; 256],
    pub green: [u32; 256],
    pub blue: [u32; 256],
    pub pixels: u32,
}

impl Histogram {
    /// `luma` debe venir de `luma_plane` sobre la misma imagen.
    pub fn measure(rgb: &[u8], luma: &[u8]) -> Self {
        let mut h = Self {
            luma: [0; 256],
            red: [0; 256],
            green: [0; 256],
            blue: [0; 256],
            pixels: luma.len() as u32,
        };
        for px in rgb.as_chunks::<3>().0 {
            h.red[px[0] as usize] += 1;
            h.green[px[1] as usize] += 1;
            h.blue[px[2] as usize] += 1;
        }
        for &y in luma {
            h.luma[y as usize] += 1;
        }
        h
    }

    /// Fracción (0..=1) de píxeles con luma igual o mayor que `threshold`.
    pub fn highlights(&self, threshold: u8) -> f32 {
        self.fraction(threshold as usize, 256)
    }

    /// Fracción (0..=1) de píxeles prácticamente negros.
    pub fn shadows(&self) -> f32 {
        self.fraction(0, SHADOW_LIMIT as usize + 1)
    }

    fn fraction(&self, from: usize, to: usize) -> f32 {
        if self.pixels == 0 {
            return 0.0;
        }
        self.luma[from..to].iter().sum::<u32>() as f32 / self.pixels as f32
    }

    /// Escala vertical común. Ignora los extremos: un cielo quemado concentraría toda la
    /// altura en una sola barra y aplastaría el resto de la curva.
    pub fn peak(&self) -> u32 {
        [&self.luma, &self.red, &self.green, &self.blue]
            .iter()
            .flat_map(|c| c[2..254].iter())
            .copied()
            .max()
            .unwrap_or(0)
            .max(1)
    }
}

/// Luma BT.709 en enteros; reutiliza la memoria de `out`.
pub fn luma_plane(rgb: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.extend(
        rgb.as_chunks::<3>()
            .0
            .iter()
            .map(|p| ((54 * p[0] as u32 + 183 * p[1] as u32 + 19 * p[2] as u32) >> 8) as u8),
    );
}

/// Umbral de gradiente para una sensibilidad 0..=100 (más sensibilidad, umbral más bajo).
pub fn peaking_threshold(sensitivity: u8) -> i16 {
    let s = f32::from(sensitivity.min(100)) / 100.0;
    // Curva exponencial: el ojo percibe el cambio de cobertura de forma pareja a lo largo del control.
    (400.0 * (30.0f32 / 400.0).powf(s)).round() as i16
}

/// Pinta de `color` los bordes nítidos (Sobel sobre la luma). Los bordes de la imagen no se tocan.
pub fn paint_peaking(rgb: &mut [u8], luma: &[u8], width: usize, sensitivity: u8, color: Rgb) {
    let Some(height) = rows(rgb, luma, width) else {
        return;
    };
    if width < 3 || height < 3 {
        return;
    }
    let threshold = peaking_threshold(sensitivity);
    let mut mask = vec![0u8; width - 2];
    for y in 1..height - 1 {
        let up = &luma[(y - 1) * width..y * width];
        let mid = &luma[y * width..(y + 1) * width];
        let down = &luma[(y + 1) * width..(y + 2) * width];
        // Máscara aparte para que el compilador vectorice el gradiente.
        for (x, m) in mask.iter_mut().enumerate() {
            let (a, b, c) = (up[x] as i16, up[x + 1] as i16, up[x + 2] as i16);
            let (d, f) = (mid[x] as i16, mid[x + 2] as i16);
            let (g, h, i) = (down[x] as i16, down[x + 1] as i16, down[x + 2] as i16);
            let gx = (c + 2 * f + i) - (a + 2 * d + g);
            let gy = (g + 2 * h + i) - (a + 2 * b + c);
            *m = u8::from(gx.abs() + gy.abs() > threshold);
        }
        let row = &mut rgb[y * width * 3..(y + 1) * width * 3];
        for (px, &m) in row[3..].as_chunks_mut::<3>().0.iter_mut().zip(&mask) {
            if m != 0 {
                *px = color;
            }
        }
    }
}

/// Franjas diagonales sobre lo que alcanza `threshold` de luma.
pub fn paint_zebra(rgb: &mut [u8], luma: &[u8], width: usize, threshold: u8) {
    if rows(rgb, luma, width).is_none() {
        return;
    }
    for (y, (row, luma)) in rgb
        .chunks_exact_mut(width * 3)
        .zip(luma.chunks_exact(width))
        .enumerate()
    {
        for (x, (px, &l)) in row.as_chunks_mut::<3>().0.iter_mut().zip(luma).enumerate() {
            if l >= threshold {
                *px = if ((x + y) / ZEBRA_BAND).is_multiple_of(2) {
                    ZEBRA_DARK
                } else {
                    ZEBRA_LIGHT
                };
            }
        }
    }
}

/// Alto de la imagen si las tres medidas concuerdan.
fn rows(rgb: &[u8], luma: &[u8], width: usize) -> Option<usize> {
    (width > 0 && luma.len().is_multiple_of(width) && rgb.len() == luma.len() * 3)
        .then(|| luma.len() / width)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(w: usize, h: usize, c: Rgb) -> Vec<u8> {
        c.repeat(w * h)
    }
    fn luma(rgb: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        luma_plane(rgb, &mut out);
        out
    }

    #[test]
    fn luma_covers_full_range() {
        assert_eq!(luma(&[0, 0, 0, 255, 255, 255]), [0, 255]);
        let l = luma(&[255, 0, 0, 0, 255, 0, 0, 0, 255]);
        assert!(l[1] > l[0] && l[0] > l[2]);
    }

    #[test]
    fn histogram_counts_every_channel() {
        let rgb = [10, 20, 30, 10, 200, 30, 255, 255, 255, 0, 0, 0];
        let h = Histogram::measure(&rgb, &luma(&rgb));
        assert_eq!(
            (h.red[10], h.green[20], h.green[200], h.blue[30]),
            (2, 1, 1, 2)
        );
        assert_eq!(h.pixels, 4);
        for c in [&h.luma, &h.red, &h.green, &h.blue] {
            assert_eq!(c.iter().sum::<u32>(), 4);
        }
        assert_eq!(h.highlights(250), 0.25);
        assert_eq!(h.shadows(), 0.25);
    }

    #[test]
    fn histogram_peak_ignores_clipping_and_is_never_zero() {
        let rgb = flat(8, 8, [255; 3]);
        assert_eq!(Histogram::measure(&rgb, &luma(&rgb)).peak(), 1);
        assert_eq!(Histogram::measure(&[], &[]).highlights(200), 0.0);
    }

    #[test]
    fn zebra_only_marks_at_or_above_threshold() {
        let mut rgb = flat(16, 1, [200; 3]);
        rgb[..24].fill(100);
        let l = luma(&rgb);
        let before = rgb.clone();
        paint_zebra(&mut rgb, &l, 16, 201);
        assert_eq!(rgb, before);
        paint_zebra(&mut rgb, &l, 16, 200);
        assert_eq!(rgb[..24], before[..24]);
        assert_eq!(rgb[24..27], ZEBRA_DARK);
        assert_eq!(rgb[36..39], ZEBRA_LIGHT);
    }

    #[test]
    fn peaking_marks_edges_not_flat_areas() {
        let (w, h) = (20, 10);
        let mut rgb = flat(w, h, [40; 3]);
        for row in rgb.chunks_exact_mut(w * 3) {
            row[30..].fill(220);
        }
        let l = luma(&rgb);
        paint_peaking(&mut rgb, &l, w, 50, [255, 0, 0]);
        let px = |x: usize, y: usize| &rgb[(y * w + x) * 3..(y * w + x) * 3 + 3];
        assert_eq!(px(9, 5), [255, 0, 0]);
        assert_eq!(px(10, 5), [255, 0, 0]);
        assert_eq!(px(4, 5), [40; 3]);
        assert_eq!(px(16, 5), [220; 3]);
        assert_eq!(px(9, 0), [40; 3]);
    }

    #[test]
    fn peaking_sensitivity_is_monotonic() {
        assert!((0..100).all(|s| peaking_threshold(s) >= peaking_threshold(s + 1)));
        assert_eq!(peaking_threshold(100), 30);
        assert_eq!(peaking_threshold(255), 30);
    }

    #[test]
    fn mismatched_or_tiny_buffers_are_ignored() {
        let mut rgb = vec![250; 10];
        paint_zebra(&mut rgb, &[250; 9], 3, 1);
        paint_peaking(&mut rgb, &[250; 9], 0, 100, [1, 2, 3]);
        let mut tiny = flat(2, 2, [255; 3]);
        paint_peaking(&mut tiny, &[0, 255, 0, 255], 2, 100, [1, 2, 3]);
        assert_eq!(rgb, vec![250; 10]);
        assert_eq!(tiny, vec![255; 12]);
    }
}
