//! Decodificación y análisis en un hilo propio, siempre sobre el fotograma más reciente.
use super::analysis::{self, Histogram, Rgb};
use gtk::{gdk, glib};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalysisOptions {
    pub histogram: bool,
    /// Umbral de luma de la cebra.
    pub zebra: Option<u8>,
    /// Sensibilidad 0..=100 y color del resaltado de foco.
    pub peaking: Option<(u8, Rgb)>,
}

pub struct DecodedFrame {
    pub texture: gdk::Texture,
    pub histogram: Option<Box<Histogram>>,
    /// Falso si es el mismo fotograma reprocesado con otras opciones.
    pub fresh: bool,
}

struct Job {
    jpeg: Arc<Vec<u8>>,
    options: AnalysisOptions,
    fresh: bool,
}

#[derive(Default)]
struct Slot {
    job: Option<Job>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    slot: Mutex<Slot>,
    ready: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Ranura de un solo trabajo: si llega otro antes de procesarlo, lo reemplaza.
pub struct Decoder {
    shared: Arc<Shared>,
}

impl Decoder {
    /// El receptor también guarda solo el último resultado.
    pub fn new() -> (Self, async_channel::Receiver<DecodedFrame>) {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = async_channel::bounded(1);
        let worker = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("canondox-liveview".into())
            .spawn(move || run(&worker, &tx));
        if let Err(e) = spawned {
            tracing::error!("no se pudo iniciar el hilo de la vista en vivo: {e}");
        }
        (Self { shared }, rx)
    }

    pub fn submit(&self, jpeg: Arc<Vec<u8>>, options: AnalysisOptions, fresh: bool) {
        let mut slot = self.shared.lock();
        // Un reproceso no debe hacer perder la marca de un fotograma nuevo aún en espera.
        let fresh = fresh || slot.job.as_ref().is_some_and(|j| j.fresh);
        slot.job = Some(Job {
            jpeg,
            options,
            fresh,
        });
        drop(slot);
        self.shared.ready.notify_one();
    }

    pub fn discard_pending(&self) {
        self.shared.lock().job = None;
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.ready.notify_one();
    }
}

fn run(shared: &Shared, tx: &async_channel::Sender<DecodedFrame>) {
    let mut luma = Vec::new();
    loop {
        let job = {
            let mut slot = shared.lock();
            loop {
                if slot.closed {
                    return;
                }
                if let Some(job) = slot.job.take() {
                    break job;
                }
                slot = shared
                    .ready
                    .wait(slot)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        match process(&job, &mut luma) {
            Ok(frame) => {
                if tx.force_send(frame).is_err() {
                    return;
                }
            }
            Err(e) => tracing::debug!("fotograma descartado: {e}"),
        }
    }
}

/// Imagen RGB con los avisos ya pintados, y su histograma (medido antes de pintar).
pub fn analyze(
    jpeg: &[u8],
    options: AnalysisOptions,
    luma: &mut Vec<u8>,
) -> image::ImageResult<(image::RgbImage, Option<Box<Histogram>>)> {
    let mut img = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg)?.into_rgb8();
    let width = img.width() as usize;
    let needs_luma = options.histogram || options.zebra.is_some() || options.peaking.is_some();
    if needs_luma {
        analysis::luma_plane(&img, luma);
    }
    let histogram = options
        .histogram
        .then(|| Box::new(Histogram::measure(&img, luma)));
    if let Some((sensitivity, color)) = options.peaking {
        analysis::paint_peaking(&mut img, luma, width, sensitivity, color);
    }
    if let Some(threshold) = options.zebra {
        analysis::paint_zebra(&mut img, luma, width, threshold);
    }
    Ok((img, histogram))
}

fn process(job: &Job, luma: &mut Vec<u8>) -> image::ImageResult<DecodedFrame> {
    use gtk::prelude::Cast;
    let (img, histogram) = analyze(&job.jpeg, job.options, luma)?;
    let (w, h) = img.dimensions();
    let stride = w as usize * 3;
    let texture = gdk::MemoryTexture::new(
        w as i32,
        h as i32,
        gdk::MemoryFormat::R8g8b8,
        &glib::Bytes::from_owned(img.into_raw()),
        stride,
    );
    Ok(DecodedFrame {
        texture: texture.upcast(),
        histogram,
        fresh: job.fresh,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const ALL: AnalysisOptions = AnalysisOptions {
        histogram: true,
        zebra: Some(235),
        peaking: Some((60, [255, 0, 0])),
    };

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            let v = ((x * 7 + y * 3) % 256) as u8;
            image::Rgb([v, ((x ^ y) % 256) as u8, (y % 256) as u8])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    #[test]
    fn analysis_keeps_size_and_measures_before_painting() {
        let data = jpeg(64, 48);
        let mut luma = Vec::new();
        let (img, h) = analyze(&data, ALL, &mut luma).unwrap();
        assert_eq!(img.dimensions(), (64, 48));
        let plain = AnalysisOptions {
            zebra: None,
            peaking: None,
            ..ALL
        };
        let (_, reference) = analyze(&data, plain, &mut luma).unwrap();
        assert_eq!(h, reference);
        assert_eq!(h.unwrap().pixels, 64 * 48);
    }

    #[test]
    fn broken_frames_do_not_stop_the_worker() {
        let (decoder, rx) = Decoder::new();
        decoder.submit(Arc::new(vec![0xff, 0xd8, 1, 2]), ALL, true);
        std::thread::sleep(Duration::from_millis(20));
        decoder.submit(Arc::new(jpeg(32, 16)), ALL, true);
        assert!(rx.recv_blocking().unwrap().fresh);
    }

    #[test]
    fn late_frames_are_dropped_and_thread_ends() {
        let (decoder, rx) = Decoder::new();
        let data = Arc::new(jpeg(256, 170));
        for _ in 0..200 {
            decoder.submit(data.clone(), ALL, true);
        }
        std::thread::sleep(Duration::from_millis(100));
        assert!(rx.len() <= 1);
        drop(decoder);
        let mut received = 0;
        while rx.recv_blocking().is_ok() {
            received += 1;
        }
        assert!(received <= 2);
    }

    /// `cargo test --release -p canondox-gui -- --ignored --nocapture rendimiento`
    #[test]
    #[ignore = "medición manual en release"]
    fn rendimiento_1024x680() {
        let data = jpeg(1024, 680);
        let mut luma = Vec::new();
        let n = 100;
        let start = Instant::now();
        for _ in 0..n {
            std::hint::black_box(analyze(&data, ALL, &mut luma).unwrap());
        }
        let per_frame = start.elapsed() / n;
        println!("decodificar + analizar: {per_frame:?} por fotograma");
        assert!(per_frame < Duration::from_millis(33));
    }
}
