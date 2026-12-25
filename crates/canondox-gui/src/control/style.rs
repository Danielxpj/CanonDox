use gtk::gdk;
use std::cell::Cell;

const CSS: &str = "
.cx-stage { background: #0b0b0d; color: white; border-radius: 12px; }
.cx-cockpit-full { background: #0b0b0d; color: white; }
.cx-cockpit-full .cx-stage { border-radius: 0; }
.cx-cockpit-full .cx-bar { margin: 0 12px; }
.cx-panel { background: rgba(18, 18, 22, 0.72); color: white; border-radius: 10px; padding: 8px 10px; }
.cx-badge { background: rgba(18, 18, 22, 0.72); color: white; border-radius: 99px; padding: 3px 10px; font-size: 0.82em; font-weight: 600; }
.cx-badge.live { background: #c01c28; }
.cx-tools { background: rgba(18, 18, 22, 0.78); color: white; border-radius: 12px; padding: 4px; }
.cx-tools button { min-width: 32px; min-height: 32px; padding: 0; background: transparent; box-shadow: none; color: white; }
.cx-tools button:hover { background: rgba(255, 255, 255, 0.12); }
.cx-tools button:checked { background: var(--accent-bg-color); color: var(--accent-fg-color); }
.cx-tools button.cx-more { min-width: 16px; margin-left: -2px; opacity: 0.75; }
.cx-tools menubutton > button.toggle:checked { background: rgba(255, 255, 255, 0.2); }
.cx-tools menubutton.cx-on > button { background: var(--accent-bg-color); color: var(--accent-fg-color); }
.cx-tools separator { margin: 8px 3px; background: rgba(255, 255, 255, 0.18); }
.cx-shutter { min-width: 52px; min-height: 52px; padding: 0; border-radius: 99px; background: white; box-shadow: inset 0 0 0 3px white, inset 0 0 0 5px #26262b, 0 1px 4px rgba(0, 0, 0, 0.35); color: #26262b; }
.cx-shutter:hover { background: #e4e4e8; }
.cx-shutter:active { background: #c8c8ce; }
.cx-shutter:disabled { opacity: 0.45; }
.cx-record { color: #e01b24; }
.cx-record.recording { background: #c01c28; color: white; }
.cx-dial { padding: 8px 4px 6px 4px; }
.cx-dial .cx-value > button { font-size: 1.3em; font-weight: 700; font-feature-settings: 'tnum'; padding: 2px 4px; min-height: 30px; }
.cx-dial button.cx-step { min-width: 26px; min-height: 30px; padding: 0; }
.cx-dial .cx-caption { font-size: 0.8em; }
.cx-chip { padding: 2px 10px; min-height: 24px; border-radius: 99px; font-weight: 500; font-feature-settings: 'tnum'; }
.cx-chip:checked { background: var(--accent-bg-color); color: var(--accent-fg-color); }
.cx-shot { padding: 0; border-radius: 8px; background: #17171a; }
.cx-shot picture { border-radius: 8px; }
.cx-shot-tag { background: rgba(0, 0, 0, 0.62); color: white; border-radius: 5px; padding: 1px 5px; font-size: 0.68em; font-weight: 700; margin: 4px; }
.cx-swatch { min-width: 22px; min-height: 22px; padding: 0; border-radius: 99px; }
.cx-swatch:checked { box-shadow: 0 0 0 2px var(--popover-bg-color), 0 0 0 4px var(--accent-bg-color); }
.cx-swatch.red, .cx-swatch.red:hover, .cx-swatch.red:checked { background: #ff3040; }
.cx-swatch.yellow, .cx-swatch.yellow:hover, .cx-swatch.yellow:checked { background: #ffd60a; }
.cx-swatch.green, .cx-swatch.green:hover, .cx-swatch.green:checked { background: #30e060; }
.cx-swatch.cyan, .cx-swatch.cyan:hover, .cx-swatch.cyan:checked { background: #20c8ff; }
.cx-swatch.white, .cx-swatch.white:hover, .cx-swatch.white:checked { background: #ffffff; }
.cx-focus button { padding: 0; min-width: 40px; min-height: 34px; }
";

/// Carga la hoja de estilos una sola vez por proceso.
pub fn ensure() {
    thread_local!(static LOADED: Cell<bool> = const { Cell::new(false) });
    let Some(display) = gdk::Display::default() else {
        return;
    };
    if LOADED.replace(true) {
        return;
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}
