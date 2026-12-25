//! Perfiles y plantillas: no necesitan cámara.
use super::camera::done;
use crate::{
    args::ProfileCommand,
    failure::{Failure, OK, Outcome},
    format::{self, Align, yes_no},
    options,
    output::Output,
};
use canondox_core::{
    FileEntry, FileId, FileKind,
    download::{Conflict, DownloadOptions},
    settings::{Profile, Settings},
    template::{self, TemplateContext},
};
use std::path::Path;

pub fn run(out: &mut Output, path: &Path, command: ProfileCommand) -> Outcome {
    let mut settings = Settings::load(path)?;
    match command {
        ProfileCommand::Listar => list(out, &settings),
        ProfileCommand::Mostrar { name } => {
            show(out, options::find_profile(&settings, name.as_deref())?)
        }
        ProfileCommand::Guardar {
            name,
            base,
            options: args,
        } => {
            let created = upsert(&mut settings, &name, base.as_deref(), &args)?;
            let saved = options::find_profile(&settings, Some(&name))?;
            template::validate(&saved.options.template)
                .map_err(|e| Failure::usage(e.to_string()))?;
            settings.save(path)?;
            let verb = if created { "creado" } else { "actualizado" };
            done(
                out,
                &serde_json::json!({ "profile": name, "created": created }),
                &format!("Perfil «{name}» {verb}."),
            )
        }
        ProfileCommand::Eliminar { name } => {
            let name = remove(&mut settings, &name)?;
            settings.save(path)?;
            done(
                out,
                &serde_json::json!({ "deleted": name, "active": settings.active_profile }),
                &format!(
                    "Perfil «{name}» eliminado. Perfil activo: «{}».",
                    settings.active_profile
                ),
            )
        }
        ProfileCommand::Usar { name } => {
            let name = options::find_profile(&settings, Some(&name))?.name.clone();
            settings.active_profile = name.clone();
            settings.save(path)?;
            done(
                out,
                &serde_json::json!({ "active": name }),
                &format!("Perfil activo: «{name}»."),
            )
        }
    }
}

fn upsert(
    settings: &mut Settings,
    name: &str,
    base: Option<&str>,
    args: &crate::args::OptionArgs,
) -> Outcome<bool> {
    if name.trim().is_empty() || name.contains(char::is_control) {
        return Err(Failure::usage("el nombre del perfil no es válido"));
    }
    let existing = settings.profiles.iter().position(|p| p.name == name);
    let start = match (existing, base) {
        (Some(_), Some(_)) => {
            return Err(Failure::usage(format!(
                "el perfil «{name}» ya existe; --base solo sirve al crear"
            )));
        }
        (Some(index), None) => settings.profiles[index].options.clone(),
        (None, Some(base)) => options::find_profile(settings, Some(base))?.options.clone(),
        (None, None) => DownloadOptions::default(),
    };
    let options = options::apply(start, args)?;
    match existing {
        Some(index) => settings.profiles[index].options = options,
        None => settings.profiles.push(Profile {
            name: name.into(),
            options,
        }),
    }
    Ok(existing.is_none())
}

fn remove(settings: &mut Settings, name: &str) -> Outcome<String> {
    let name = options::find_profile(settings, Some(name))?.name.clone();
    if settings.profiles.len() == 1 {
        return Err(Failure::usage("no se puede eliminar el único perfil"));
    }
    settings.profiles.retain(|p| p.name != name);
    if settings.active_profile == name {
        settings.active_profile = settings.active().name.clone();
    }
    Ok(name)
}

fn list(out: &mut Output, settings: &Settings) -> Outcome {
    let active = &settings.active().name;
    if out.json {
        out.document(&serde_json::json!({ "active": active, "profiles": settings.profiles }))?;
        return Ok(OK);
    }
    let rows: Vec<_> = settings
        .profiles
        .iter()
        .map(|p| {
            vec![
                if &p.name == active { "*" } else { "" }.into(),
                p.name.clone(),
                p.options.destination.display().to_string(),
                p.options.template.clone(),
            ]
        })
        .collect();
    out.text(&format::table(
        &[
            ("ACTIVO", Align::Left),
            ("NOMBRE", Align::Left),
            ("DESTINO", Align::Left),
            ("PLANTILLA", Align::Left),
        ],
        &rows,
    ))?;
    Ok(OK)
}

fn show(out: &mut Output, profile: &Profile) -> Outcome {
    if out.json {
        out.document(profile)?;
        return Ok(OK);
    }
    let o = &profile.options;
    let or_none = |text: String| if text.is_empty() { "—".into() } else { text };
    let conflict = match o.conflict {
        Conflict::Rename => "renombrar",
        Conflict::Skip => "omitir",
        Conflict::Overwrite => "sobrescribir",
    };
    let backup = o.backup.as_ref().map(|p| p.display().to_string());
    let lines = [
        ("Perfil", profile.name.clone()),
        ("Destino", o.destination.display().to_string()),
        ("Plantilla", o.template.clone()),
        ("Sesión", or_none(o.session.clone())),
        ("Conflicto", conflict.into()),
        ("Omitir descargadas", yes_no(o.skip_downloaded).into()),
        ("Verificar", yes_no(o.verify).into()),
        ("Respaldo", or_none(backup.unwrap_or_default())),
        ("Borrar de la cámara", yes_no(o.delete_after).into()),
        (
            "Hook",
            or_none(o.hook.clone().unwrap_or_default().join(" ")),
        ),
    ];
    let text: String = lines
        .iter()
        .map(|(name, value)| format!("{name:<20} {value}\n"))
        .collect();
    out.text(&text)?;
    Ok(OK)
}

pub fn template_help(out: &mut Output, template: Option<String>) -> Outcome {
    if let Some(template) = template {
        template::validate(&template).map_err(|e| Failure::usage(e.to_string()))?;
        let example = template::render(&template, &example_file(), &example_context())?;
        return done(
            out,
            &serde_json::json!({ "template": template, "example": example }),
            &example.display().to_string(),
        );
    }
    if out.json {
        let tokens: Vec<_> = template::TOKENS
            .iter()
            .map(|(token, text)| serde_json::json!({ "token": token, "description": text }))
            .collect();
        out.document(&tokens)?;
        return Ok(OK);
    }
    let rows: Vec<_> = template::TOKENS
        .iter()
        .map(|(token, text)| vec![format!("{{{token}}}"), (*text).to_owned()])
        .collect();
    let table = format::table(
        &[("ELEMENTO", Align::Left), ("SIGNIFICADO", Align::Left)],
        &rows,
    );
    out.text(&format!(
        "{table}
Las barras crean carpetas dentro del destino. Ejemplos:
  {{year}}_{{month}}_{{day}}/{{name}}.{{ext}}
  {{year}}/{{date}}/{{name}}.{{ext}}
  {{session}}/{{kind}}/{{date}}_{{time}}_{{counter:4}}.{{ext}}

Comprueba una con: canondox plantilla '{{year}}/{{month}}/{{name}}.{{ext}}'
"
    ))?;
    Ok(OK)
}

fn example_file() -> FileEntry {
    FileEntry {
        id: FileId {
            folder: "/store_00010001/DCIM/100CANON".into(),
            name: "IMG_0042.CR3".into(),
        },
        kind: FileKind::Raw,
        size: 24_000_000,
        modified: chrono::NaiveDate::from_ymd_opt(2026, 5, 31)
            .and_then(|d| d.and_hms_opt(18, 30, 5)),
        width: Some(6000),
        height: Some(4000),
    }
}

fn example_context() -> TemplateContext {
    TemplateContext {
        model: "Canon EOS R10".into(),
        session: "Viaje".into(),
        counter: 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::OptionArgs;

    #[test]
    fn save_and_remove() {
        let mut settings = Settings::default();
        let args = OptionArgs {
            destino: Some("/viajes".into()),
            ..Default::default()
        };
        assert!(upsert(&mut settings, "Viajes", None, &args).unwrap());
        let update = OptionArgs {
            sesion: Some("Lima".into()),
            ..Default::default()
        };
        assert!(!upsert(&mut settings, "Viajes", None, &update).unwrap());
        let saved = &settings.profiles[1].options;
        assert_eq!(saved.destination.to_str(), Some("/viajes"));
        assert_eq!(saved.session, "Lima");
        assert!(upsert(&mut settings, "Viajes", Some("Viajes"), &update).is_err());
        assert!(upsert(&mut settings, " ", None, &update).is_err());
        assert!(
            upsert(
                &mut settings,
                "Copia",
                Some("viajes"),
                &OptionArgs::default()
            )
            .unwrap()
        );
        assert_eq!(settings.profiles[2].options.session, "Lima");

        settings.active_profile = "Viajes".into();
        remove(&mut settings, "Viajes").unwrap();
        assert_eq!(settings.active_profile, "Predeterminado");
        remove(&mut settings, "Copia").unwrap();
        assert!(remove(&mut settings, "Predeterminado").is_err());
    }
}
