//! Conversión entre los controles de libgphoto2 y `ConfigNode`/`ConfigValue`.
use super::ffi::{self, WidgetRef};
use crate::{ConfigKind, ConfigNode, ConfigValue, Error, Result};
use gphoto2::libgphoto2_sys::CameraWidgetType as Type;

pub(super) fn node(widget: WidgetRef<'_>) -> ConfigNode {
    let kind = match widget.kind() {
        Type::GP_WIDGET_WINDOW | Type::GP_WIDGET_SECTION => ConfigKind::Section {
            children: widget.children().into_iter().map(node).collect(),
        },
        Type::GP_WIDGET_TEXT => ConfigKind::Text {
            value: widget.text(),
        },
        Type::GP_WIDGET_RANGE => {
            let (min, max, step) = widget.range();
            ConfigKind::Range {
                value: widget.float(),
                min,
                max,
                step,
            }
        }
        Type::GP_WIDGET_TOGGLE => ConfigKind::Toggle {
            // El controlador usa otros números (p. ej. 2) para «estado desconocido».
            value: match widget.int() {
                0 => Some(false),
                1 => Some(true),
                _ => None,
            },
        },
        Type::GP_WIDGET_RADIO | Type::GP_WIDGET_MENU => ConfigKind::Choice {
            value: widget.text(),
            choices: widget.choices(),
        },
        Type::GP_WIDGET_BUTTON => ConfigKind::Button,
        Type::GP_WIDGET_DATE => ConfigKind::Date {
            value: i64::from(widget.int()),
        },
    };
    ConfigNode {
        name: widget.name(),
        label: widget.label(),
        read_only: widget.read_only(),
        kind,
    }
}

/// Valor de un control como texto para mostrar; `None` si está vacío o la cámara no lo conoce.
pub(super) fn display_value(widget: WidgetRef<'_>) -> Option<String> {
    let text = match widget.kind() {
        Type::GP_WIDGET_TEXT | Type::GP_WIDGET_RADIO | Type::GP_WIDGET_MENU => widget.text(),
        Type::GP_WIDGET_RANGE => widget.float().to_string(),
        _ => return None,
    };
    let text = text.trim();
    let unknown = ["", "none", "unknown", "(null)"]
        .iter()
        .any(|u| text.eq_ignore_ascii_case(u))
        || ffi::translated("None").as_deref() == Some(text);
    (!unknown).then(|| text.to_owned())
}

/// Comprueba `value` contra el control y lo deja puesto en él, sin enviarlo aún.
pub(super) fn assign(widget: WidgetRef<'_>, name: &str, value: &ConfigValue) -> Result<()> {
    if widget.read_only() {
        return Err(Error::Unsupported(format!(
            "cambiar «{name}», que ahora es de solo lectura"
        )));
    }
    let code = match (widget.kind(), value) {
        (Type::GP_WIDGET_TEXT, ConfigValue::Text(text)) => widget.set_text(&to_c(name, text)?),
        // Se aceptan textos porque igual se validan contra la lista.
        (
            Type::GP_WIDGET_RADIO | Type::GP_WIDGET_MENU,
            ConfigValue::Choice(text) | ConfigValue::Text(text),
        ) => {
            let choice = pick_choice(name, text, &widget.choices())?;
            widget.set_text(&to_c(name, &choice)?)
        }
        (Type::GP_WIDGET_RANGE, ConfigValue::Range(number)) => {
            let (min, max, _) = widget.range();
            check_range(name, *number, min, max)?;
            widget.set_float(*number)
        }
        (Type::GP_WIDGET_TOGGLE, ConfigValue::Toggle(on)) => widget.set_int((*on).into()),
        (Type::GP_WIDGET_DATE, ConfigValue::Date(seconds)) => {
            let seconds = i32::try_from(*seconds)
                .map_err(|_| invalid(name, "la fecha está fuera del intervalo admitido"))?;
            widget.set_int(seconds)
        }
        (Type::GP_WIDGET_WINDOW | Type::GP_WIDGET_SECTION | Type::GP_WIDGET_BUTTON, _) => {
            return Err(Error::Unsupported(format!("asignar un valor a «{name}»")));
        }
        (kind, _) => {
            return Err(invalid(name, &format!("se esperaba {}", kind_name(kind))));
        }
    };
    if code < 0 {
        return Err(invalid(name, "libgphoto2 rechazó el valor"));
    }
    Ok(())
}

fn invalid(name: &str, reason: &str) -> Error {
    Error::Camera(format!("valor no válido para «{name}»: {reason}"))
}

fn to_c(name: &str, text: &str) -> Result<std::ffi::CString> {
    ffi::c_string(text).map_err(|_| invalid(name, "contiene un carácter nulo"))
}

fn kind_name(kind: Type) -> &'static str {
    match kind {
        Type::GP_WIDGET_TEXT => "un texto",
        Type::GP_WIDGET_RANGE => "un número",
        Type::GP_WIDGET_TOGGLE => "sí o no",
        Type::GP_WIDGET_RADIO | Type::GP_WIDGET_MENU => "una de las opciones de la lista",
        Type::GP_WIDGET_DATE => "una fecha",
        Type::GP_WIDGET_WINDOW | Type::GP_WIDGET_SECTION | Type::GP_WIDGET_BUTTON => "ningún valor",
    }
}

fn check_range(name: &str, value: f32, min: f32, max: f32) -> Result<()> {
    if !value.is_finite() {
        return Err(invalid(name, "no es un número"));
    }
    // Algunos controladores dejan el intervalo en 0..0 cuando no lo conocen.
    if max > min && !(min..=max).contains(&value) {
        return Err(invalid(name, &format!("debe estar entre {min} y {max}")));
    }
    Ok(())
}

fn pick_choice(name: &str, value: &str, choices: &[String]) -> Result<String> {
    if choices.iter().any(|c| c == value) {
        return Ok(value.to_owned());
    }
    // libgphoto2 traduce las opciones al idioma del proceso (GTK lo activa al iniciar), así que
    // «Memory card» debe encontrar «Tarjeta de memoria».
    if let Some(translated) = ffi::translated(value)
        && choices.contains(&translated)
    {
        return Ok(translated);
    }
    const SHOWN: usize = 12;
    let mut list = choices
        .iter()
        .take(SHOWN)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if choices.len() > SHOWN {
        list.push_str("...");
    }
    Err(invalid(
        name,
        &if choices.is_empty() {
            "la cámara no ofrece opciones en este modo".to_owned()
        } else {
            format!("«{value}» no está entre las opciones ({list})")
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gphoto::ffi::Widget;
    use gphoto2::libgphoto2_sys as sys;
    use std::ptr;

    fn widget(kind: Type, name: &std::ffi::CStr) -> Widget {
        let mut raw = ptr::null_mut();
        // SAFETY: control recién creado, propiedad de `Widget`.
        unsafe {
            assert_eq!(sys::gp_widget_new(kind, c"Etiqueta".as_ptr(), &mut raw), 0);
            sys::gp_widget_set_name(raw, name.as_ptr());
            Widget::from_owned(raw)
        }
    }

    #[test]
    fn convierte_todos_los_tipos() {
        let root = widget(Type::GP_WIDGET_WINDOW, c"main");
        let kinds = [
            (Type::GP_WIDGET_TEXT, c"texto"),
            (Type::GP_WIDGET_RANGE, c"rango"),
            (Type::GP_WIDGET_TOGGLE, c"interruptor"),
            (Type::GP_WIDGET_RADIO, c"opciones"),
            (Type::GP_WIDGET_MENU, c"menu"),
            (Type::GP_WIDGET_BUTTON, c"boton"),
            (Type::GP_WIDGET_DATE, c"fecha"),
        ];
        for (kind, name) in kinds {
            let child = std::mem::ManuallyDrop::new(widget(kind, name));
            let ptr = child.as_ref().as_ptr();
            // SAFETY: el padre se queda con el hijo, que no se libera aparte.
            unsafe {
                match kind {
                    Type::GP_WIDGET_RANGE => {
                        sys::gp_widget_set_range(ptr, -5.0, 5.0, 0.5);
                        child.as_ref().set_float(1.5);
                    }
                    Type::GP_WIDGET_TOGGLE => {
                        child.as_ref().set_int(2);
                    }
                    Type::GP_WIDGET_RADIO => {
                        sys::gp_widget_add_choice(ptr, c"Auto".as_ptr());
                        sys::gp_widget_add_choice(ptr, c"100".as_ptr());
                        child.as_ref().set_text(c"100");
                        sys::gp_widget_set_readonly(ptr, 1);
                    }
                    Type::GP_WIDGET_DATE => {
                        child.as_ref().set_int(1_700_000_000);
                    }
                    _ => {}
                }
                assert_eq!(sys::gp_widget_append(root.as_ref().as_ptr(), ptr), 0);
            }
        }
        let tree = node(root.as_ref());
        assert_eq!(tree.name, "main");
        let kind = |name: &str| tree.find(name).unwrap().kind.clone();
        // Nunca se le asignó valor: el puntero de C es nulo.
        assert_eq!(kind("texto"), ConfigKind::Text { value: "".into() });
        assert_eq!(
            kind("rango"),
            ConfigKind::Range {
                value: 1.5,
                min: -5.0,
                max: 5.0,
                step: 0.5
            }
        );
        assert_eq!(kind("interruptor"), ConfigKind::Toggle { value: None });
        assert_eq!(
            kind("opciones"),
            ConfigKind::Choice {
                value: "100".into(),
                choices: vec!["Auto".into(), "100".into()]
            }
        );
        assert!(tree.find("opciones").unwrap().read_only);
        assert_eq!(
            kind("menu"),
            ConfigKind::Choice {
                value: "".into(),
                choices: vec![]
            }
        );
        assert_eq!(kind("boton"), ConfigKind::Button);
        assert_eq!(
            kind("fecha"),
            ConfigKind::Date {
                value: 1_700_000_000
            }
        );
    }

    #[test]
    fn valida_antes_de_asignar() {
        let radio = widget(Type::GP_WIDGET_RADIO, c"iso");
        // SAFETY: control vivo.
        unsafe { sys::gp_widget_add_choice(radio.as_ref().as_ptr(), c"100".as_ptr()) };
        let set = |w: &Widget, v: ConfigValue| assign(w.as_ref(), "x", &v);
        assert!(set(&radio, ConfigValue::Choice("100".into())).is_ok());
        assert_eq!(radio.as_ref().text(), "100");
        assert!(set(&radio, ConfigValue::Choice("200".into())).is_err());
        assert!(set(&radio, ConfigValue::Toggle(true)).is_err());

        let range = widget(Type::GP_WIDGET_RANGE, c"r");
        // SAFETY: control vivo.
        unsafe { sys::gp_widget_set_range(range.as_ref().as_ptr(), 0.0, 10.0, 1.0) };
        assert!(set(&range, ConfigValue::Range(10.0)).is_ok());
        assert!(set(&range, ConfigValue::Range(10.5)).is_err());
        assert!(set(&range, ConfigValue::Range(f32::NAN)).is_err());

        let date = widget(Type::GP_WIDGET_DATE, c"d");
        assert!(set(&date, ConfigValue::Date(1_700_000_000)).is_ok());
        assert!(set(&date, ConfigValue::Date(i64::MAX)).is_err());

        let text = widget(Type::GP_WIDGET_TEXT, c"t");
        assert!(set(&text, ConfigValue::Text("Ana".into())).is_ok());
        assert!(set(&text, ConfigValue::Text("a\0b".into())).is_err());
        // SAFETY: control vivo.
        unsafe { sys::gp_widget_set_readonly(text.as_ref().as_ptr(), 1) };
        assert!(matches!(
            set(&text, ConfigValue::Text("Ana".into())),
            Err(Error::Unsupported(_))
        ));
        let button = widget(Type::GP_WIDGET_BUTTON, c"b");
        assert!(matches!(
            set(&button, ConfigValue::Toggle(true)),
            Err(Error::Unsupported(_))
        ));
    }
}
