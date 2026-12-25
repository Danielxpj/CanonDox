//! Visor de la vista en vivo: decodificación en segundo plano, zoom y ayudas de composición.
pub mod analysis;
mod decoder;
mod geometry;
mod glyph;
mod histogram_view;
mod view;

pub use glyph::Glyph;
pub use histogram_view::HistogramView;
pub use view::{Aspect, Grid, LiveView};
