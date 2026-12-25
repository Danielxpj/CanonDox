//! Combina el perfil guardado con las opciones de la línea de comandos.
use crate::{
    args::OptionArgs,
    failure::{Failure, Outcome},
    parse,
};
use canondox_core::{
    download::DownloadOptions,
    settings::{Profile, Settings},
};

pub fn find_profile<'a>(settings: &'a Settings, name: Option<&str>) -> Outcome<&'a Profile> {
    let Some(name) = name else {
        return Ok(settings.active());
    };
    settings
        .profiles
        .iter()
        .find(|p| p.name == name)
        .or_else(|| {
            let wanted = name.to_lowercase();
            settings
                .profiles
                .iter()
                .find(|p| p.name.to_lowercase() == wanted)
        })
        .ok_or_else(|| {
            let names: Vec<_> = settings.profiles.iter().map(|p| p.name.as_str()).collect();
            Failure::usage(format!(
                "no existe el perfil «{name}»; perfiles: {}",
                names.join(", ")
            ))
        })
}

pub fn apply(mut options: DownloadOptions, args: &OptionArgs) -> Outcome<DownloadOptions> {
    if let Some(path) = &args.destino {
        options.destination = path.clone();
    }
    if let Some(template) = &args.plantilla {
        options.template = template.clone();
    }
    if let Some(session) = &args.sesion {
        options.session = session.clone();
    }
    if let Some(conflict) = args.conflicto {
        options.conflict = conflict.into();
    }
    if args.sin_respaldo {
        options.backup = None;
    } else if let Some(path) = &args.respaldo {
        options.backup = Some(path.clone());
    }
    if args.omitir_descargadas || args.todas {
        options.skip_downloaded = args.omitir_descargadas;
    }
    if args.borrar_tras_verificar || args.conservar {
        options.delete_after = args.borrar_tras_verificar;
    }
    if args.verificar || args.borrar_tras_verificar {
        options.verify = true;
    } else if args.sin_verificar {
        options.verify = false;
    }
    if options.delete_after && !options.verify {
        return Err(Failure::usage(
            "el perfil borra de la cámara tras descargar y eso exige verificar; agrega --conservar o quita --sin-verificar",
        ));
    }
    if args.sin_hook {
        options.hook = None;
    } else if let Some(hook) = &args.hook {
        options.hook = Some(parse::command_line(hook).map_err(Failure::usage)?);
    }
    if options.backup.as_ref() == Some(&options.destination) {
        return Err(Failure::usage(
            "la carpeta de respaldo debe ser distinta del destino",
        ));
    }
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use canondox_core::download::Conflict;

    #[test]
    fn only_given_options_change() {
        let base = DownloadOptions {
            session: "boda".into(),
            hook: Some(vec!["x".into()]),
            ..Default::default()
        };
        assert_eq!(apply(base.clone(), &OptionArgs::default()).unwrap(), base);
        let args = OptionArgs {
            destino: Some("/fotos".into()),
            conflicto: Some(crate::args::ConflictArg::Omitir),
            todas: true,
            sin_verificar: true,
            hook: Some("p 'a b'".into()),
            ..Default::default()
        };
        let options = apply(base, &args).unwrap();
        assert_eq!(options.destination.to_str(), Some("/fotos"));
        assert_eq!(options.conflict, Conflict::Skip);
        assert_eq!(options.session, "boda");
        assert!(!options.skip_downloaded && !options.verify);
        assert_eq!(options.hook, Some(vec!["p".into(), "a b".into()]));
    }

    #[test]
    fn deleting_always_verifies() {
        let unverified = DownloadOptions {
            verify: false,
            ..Default::default()
        };
        let delete = OptionArgs {
            borrar_tras_verificar: true,
            ..Default::default()
        };
        let options = apply(unverified, &delete).unwrap();
        assert!(options.verify && options.delete_after);

        let skip_check = OptionArgs {
            sin_verificar: true,
            ..Default::default()
        };
        assert!(apply(options.clone(), &skip_check).is_err());
        let keep = OptionArgs {
            sin_verificar: true,
            conservar: true,
            ..Default::default()
        };
        assert!(!apply(options, &keep).unwrap().delete_after);
    }

    #[test]
    fn profiles_by_name() {
        let settings = Settings::default();
        assert!(find_profile(&settings, None).is_ok());
        assert!(find_profile(&settings, Some("predeterminado")).is_ok());
        assert!(find_profile(&settings, Some("otro")).is_err());
    }
}
