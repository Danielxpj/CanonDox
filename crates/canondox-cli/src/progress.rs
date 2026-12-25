//! Barra de progreso en stderr; se oculta sola si stderr no es una terminal.
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};

pub fn bar(length: u64, template: &str) -> ProgressBar {
    let bar = ProgressBar::with_draw_target(Some(length), ProgressDrawTarget::stderr());
    if let Ok(style) = ProgressStyle::with_template(template) {
        bar.set_style(style);
    }
    bar
}
