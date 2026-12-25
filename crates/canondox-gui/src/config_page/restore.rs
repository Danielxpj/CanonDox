//! Vista previa de lo que cambiaría al restaurar un preajuste.
use super::{
    labels,
    presets::{Diff, Preset},
};
use adw::prelude::*;
use canondox_core::ConfigValue;
use gtk::glib;
use std::{cell::Cell, rc::Rc};

pub fn dialog(
    preset: &Preset,
    diff: &Diff,
    other_model: bool,
    on_apply: impl Fn(Vec<(String, ConfigValue)>) + 'static,
) -> adw::Dialog {
    let page = adw::PreferencesPage::new();
    let dialog = adw::Dialog::builder()
        .title(format!("Restaurar «{}»", preset.name))
        .content_width(560)
        .content_height(560)
        .build();
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    let cancel = gtk::Button::with_label("Cancelar");
    let apply = gtk::Button::with_label("Aplicar");
    apply.add_css_class("suggested-action");
    header.pack_start(&cancel);
    header.pack_end(&apply);

    let mut checks = Vec::new();
    if diff.changes.is_empty() {
        apply.set_visible(false);
        cancel.set_label("Cerrar");
    } else {
        let group = adw::PreferencesGroup::builder()
            .title("Cambios")
            .description(summary(diff))
            .build();
        for change in &diff.changes {
            let from = change
                .from
                .as_ref()
                .map_or_else(|| "sin valor".into(), labels::value);
            let row = adw::ActionRow::builder()
                .title(&change.label)
                .use_markup(false)
                .build();
            let check = gtk::CheckButton::builder()
                .active(true)
                .valign(gtk::Align::Center)
                .build();
            row.add_prefix(&check);
            row.set_activatable_widget(Some(&check));
            row.add_suffix(&value_label(&from, "dim-label"));
            let arrow = gtk::Image::from_icon_name("go-next-symbolic");
            arrow.add_css_class("dim-label");
            row.add_suffix(&arrow);
            row.add_suffix(&value_label(&labels::value(&change.to), "heading"));
            group.add(&row);
            checks.push((check, change.name.clone(), change.to.clone()));
        }
        page.add(&group);
    }
    if !diff.unavailable.is_empty() {
        let group = adw::PreferencesGroup::builder()
            .title("No se pueden aplicar ahora")
            .build();
        for (label, reason) in &diff.unavailable {
            group.add(
                &adw::ActionRow::builder()
                    .title(label)
                    .subtitle(reason)
                    .use_markup(false)
                    .css_classes(["dim-label"])
                    .build(),
            );
        }
        page.add(&group);
    }

    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    if other_model {
        view.add_top_bar(
            &adw::Banner::builder()
                .title(format!(
                    "Este preajuste se creó con otra cámara ({})",
                    preset.model
                ))
                .use_markup(false)
                .revealed(true)
                .build(),
        );
    }
    if diff.changes.is_empty() && diff.unavailable.is_empty() {
        view.set_content(Some(
            &adw::StatusPage::builder()
                .icon_name("object-select-symbolic")
                .title("Nada que cambiar")
                .description("La cámara ya coincide con este preajuste.")
                .build(),
        ));
    } else {
        view.set_content(Some(&page));
    }
    dialog.set_child(Some(&view));

    let selected = Rc::new(Cell::new(checks.len()));
    let label = |n: usize| match n {
        1 => "Aplicar 1 cambio".to_string(),
        n => format!("Aplicar {n} cambios"),
    };
    apply.set_label(&label(selected.get()));
    for (check, ..) in &checks {
        let (selected, apply) = (selected.clone(), apply.downgrade());
        check.connect_toggled(move |check| {
            let n = if check.is_active() {
                selected.get() + 1
            } else {
                selected.get().saturating_sub(1)
            };
            selected.set(n);
            if let Some(apply) = apply.upgrade() {
                apply.set_sensitive(n > 0);
                apply.set_label(&label(n));
            }
        });
    }
    let weak = dialog.downgrade();
    cancel.connect_clicked(move |_| close(&weak));
    let weak = dialog.downgrade();
    apply.connect_clicked(move |_| {
        close(&weak);
        on_apply(
            checks
                .iter()
                .filter(|(check, ..)| check.is_active())
                .map(|(_, name, value)| (name.clone(), value.clone()))
                .collect(),
        );
    });
    dialog
}

fn close(dialog: &glib::WeakRef<adw::Dialog>) {
    if let Some(dialog) = dialog.upgrade() {
        dialog.close();
    }
}

fn summary(diff: &Diff) -> String {
    match diff.equal {
        0 => "Desmarca lo que no quieras cambiar.".into(),
        1 => "Desmarca lo que no quieras cambiar. Otro ajuste ya coincide.".into(),
        n => format!("Desmarca lo que no quieras cambiar. Otros {n} ajustes ya coinciden."),
    }
}

fn value_label(text: &str, class: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes([class])
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(18)
        .tooltip_text(text)
        .build()
}
