//! Ayuda y errores de uso en español: clap solo trae textos en inglés.
use crate::args::Cli;
use clap::{
    Arg, ArgAction, Command, CommandFactory, Error,
    error::{ContextKind, ContextValue, ErrorKind},
};

const TEMPLATE: &str = "{about-with-newline}\n{usage-heading} {usage}\n\n{all-args}{after-help}";

pub fn command() -> Command {
    localize(Cli::command())
}

fn localize(command: Command) -> Command {
    let root = command.get_name() == "canondox";
    let mut command = command
        .help_template(TEMPLATE)
        .subcommand_help_heading("Comandos")
        .subcommand_value_name("COMANDO")
        .disable_help_flag(true)
        .disable_version_flag(true)
        .disable_help_subcommand(true)
        .mut_args(localize_arg)
        .arg(
            Arg::new("ayuda")
                .short('h')
                .long("ayuda")
                .visible_alias("help")
                .action(ArgAction::HelpLong)
                .help("Muestra esta ayuda (también --help)")
                .help_heading("Opciones generales"),
        );
    if root {
        command = command.arg(
            Arg::new("version")
                .short('V')
                .long("version")
                .action(ArgAction::Version)
                .help("Muestra la versión")
                .help_heading("Opciones generales"),
        );
    }
    command.mut_subcommands(localize)
}

fn localize_arg(arg: Arg) -> Arg {
    let mut notes = Vec::new();
    let values: Vec<_> = arg
        .get_possible_values()
        .iter()
        .filter(|v| !v.is_hide_set())
        .map(|v| v.get_name().to_owned())
        .collect();
    if arg.get_action().takes_values() {
        if !values.is_empty() {
            notes.push(format!("[valores: {}]", values.join(", ")));
        }
        let defaults: Vec<_> = arg
            .get_default_values()
            .iter()
            .map(|v| v.to_string_lossy())
            .collect();
        if !defaults.is_empty() {
            notes.push(format!("[predeterminado: {}]", defaults.join(", ")));
        }
    }
    let help = arg
        .get_help()
        .map(ToString::to_string)
        .into_iter()
        .chain(notes)
        .collect::<Vec<_>>()
        .join(" ");
    let heading = match arg.get_help_heading() {
        Some(_) => None,
        None if arg.is_positional() => Some("Argumentos"),
        None => Some("Opciones"),
    };
    let arg = if arg.get_action().takes_values() {
        arg.hide_possible_values(true).hide_default_value(true)
    } else {
        arg
    }
    .help(help);
    match heading {
        Some(heading) => arg.help_heading(heading),
        None => arg,
    }
}

/// Texto de ayuda ya compuesto por clap, con los rótulos fijos traducidos.
pub fn translate(text: &str) -> String {
    text.replace("Usage:", "Uso:")
        .replace("[OPTIONS]", "[OPCIONES]")
        .replace("[aliases: --help]", "")
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Mensaje en español para un error de uso.
pub fn explain(error: &Error) -> String {
    let get = |kind| {
        error.get(kind).map(|value| match value {
            ContextValue::Strings(values) => values
                .iter()
                .map(|v| format!("«{v}»"))
                .collect::<Vec<_>>()
                .join(", "),
            other => format!("«{other}»"),
        })
    };
    let arg = get(ContextKind::InvalidArg).unwrap_or_default();
    let value = get(ContextKind::InvalidValue).unwrap_or_default();
    let mut message = match error.kind() {
        ErrorKind::InvalidValue if matches!(value.as_str(), "" | "«»") => {
            format!("falta el valor de {arg}")
        }
        ErrorKind::InvalidValue => format!("valor no válido {value} para {arg}"),
        ErrorKind::ValueValidation => {
            let detail = std::error::Error::source(error).map(|source| {
                let source = source.to_string();
                // Los intervalos numéricos los comprueba clap, en inglés.
                if source.contains("is not in") || source.contains("digit") {
                    "se esperaba un número entero dentro del intervalo permitido".into()
                } else {
                    source
                }
            });
            match detail {
                Some(detail) => format!("valor no válido {value} para {arg}: {detail}"),
                None => format!("valor no válido {value} para {arg}"),
            }
        }
        ErrorKind::UnknownArgument => format!("opción o argumento desconocido {arg}"),
        ErrorKind::InvalidSubcommand => format!(
            "comando desconocido {}",
            get(ContextKind::InvalidSubcommand).unwrap_or_default()
        ),
        ErrorKind::MissingRequiredArgument => format!("falta {arg}"),
        ErrorKind::MissingSubcommand => "falta indicar un comando".into(),
        ErrorKind::ArgumentConflict => match get(ContextKind::PriorArg) {
            Some(prior) if prior == arg => format!("{arg} solo se puede indicar una vez"),
            Some(prior) => format!("{arg} no se puede combinar con {prior}"),
            None => format!("{arg} no se puede combinar con las demás opciones"),
        },
        ErrorKind::TooManyValues | ErrorKind::TooFewValues | ErrorKind::WrongNumberOfValues => {
            format!("cantidad de valores incorrecta para {arg}")
        }
        ErrorKind::InvalidUtf8 => "un argumento contiene texto que no es UTF-8".into(),
        _ => "argumentos no válidos".into(),
    };
    if let Some(valid) = get(ContextKind::ValidValue).filter(|v| !v.is_empty()) {
        message += &format!("\n  valores posibles: {}", valid.replace(['«', '»'], ""));
    }
    if let Some(similar) = [
        ContextKind::SuggestedSubcommand,
        ContextKind::SuggestedArg,
        ContextKind::SuggestedValue,
    ]
    .into_iter()
    .find_map(get)
    {
        message += &format!("\n  ¿quisiste decir {similar}?");
    }
    message + "\nUsa --ayuda para ver las opciones."
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(args: &[&str]) -> Error {
        command()
            .try_get_matches_from([&["canondox"], args].concat())
            .unwrap_err()
    }

    #[test]
    fn definition_is_consistent() {
        command().debug_assert();
    }

    #[test]
    fn usage_errors_are_in_spanish() {
        for (args, expected) in [
            (&["listra"][..], "comando desconocido «listra»"),
            (&["listar", "--tipo", "gif"], "valores posibles: jpeg"),
            (&["listar", "--desde", "x"], "fecha no válida"),
            (&["listar", "--desde"], "falta el valor de"),
            (&["listar", "--nada"], "desconocido «--nada»"),
            (&["capturar", "-n", "0"], "número entero"),
            (&["capturar", "-n", "x"], "número entero"),
            (&["subir", "a"], "falta «--carpeta"),
            (
                &["descargar", "--verificar", "--sin-verificar"],
                "no se puede combinar",
            ),
            (&["ajustes"], "falta"),
        ] {
            let error = error(args);
            if error.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand {
                continue;
            }
            let text = explain(&error);
            assert!(text.contains(expected), "{args:?}: {text}");
        }
    }

    #[test]
    fn help_has_no_english_labels() {
        fn walk(path: &[String], command: &Command) {
            let args = [&["canondox".to_owned()], path, &["--help".to_owned()]].concat();
            let help = super::command().try_get_matches_from(args).unwrap_err();
            assert_eq!(help.kind(), ErrorKind::DisplayHelp);
            let text = translate(&help.render().to_string());
            for word in [
                "Usage",
                "OPTIONS",
                "Options",
                "Commands",
                "Arguments",
                "default",
                "possible",
                "aliases",
                "Print",
            ] {
                assert!(!text.contains(word), "{path:?} «{word}»: {text}");
            }
            for sub in command.get_subcommands() {
                walk(&[path, &[sub.get_name().to_owned()]].concat(), sub);
            }
        }
        walk(&[], &command());
    }
}
