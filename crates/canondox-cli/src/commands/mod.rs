//! Ejecución de cada subcomando.
pub mod camera;
pub mod config;
pub mod files;
pub mod profiles;
pub mod shooting;
pub mod transfer;

use crate::{
    args::{Cli, Command, Global, OutputArgs},
    client::Client,
    failure::{Failure, OK, Outcome},
    help,
    interrupt::{Interrupt, confirm},
    options,
    output::{Output, note},
};
use canondox_core::{
    CameraDescriptor, CameraInfo, Error, FileEntry, download::DownloadOptions, gphoto,
    history::History, mock, session::Session, settings::Settings, template,
};
use std::path::PathBuf;

pub struct App {
    pub global: Global,
    pub out: Output,
    pub interrupt: Interrupt,
}

pub fn run(cli: Cli, out: Output, interrupt: Interrupt) -> Outcome {
    let mut app = App {
        global: cli.global,
        out,
        interrupt,
    };
    if app.global.demo && app.global.camara.is_some() {
        return Err(Failure::usage("--demo no se puede combinar con --camara"));
    }
    match cli.command {
        Command::Detectar => camera::detect(&mut app),
        Command::Info => app.with_camera(camera::info),
        Command::Listar(args) => app.with_camera(|c, out| files::list(c, out, &args)),
        Command::Descargar(args) => {
            let options = output_options(&args.output)?;
            app.with_camera(|c, out| transfer::download(c, out, &args, options))
        }
        Command::Tether(args) => {
            let options = confirmed_options(&args, &app.interrupt)?;
            app.with_camera(|c, out| transfer::tether(c, out, options))
        }
        Command::Capturar(args) => {
            let options = if args.descargar {
                Some(confirmed_options(&args.output, &app.interrupt)?)
            } else {
                None
            };
            app.with_camera(|c, out| shooting::capture(c, out, &args, options))
        }
        Command::Video(command) => app.with_camera(|c, out| shooting::movie(c, out, &command)),
        Command::Vista(args) => {
            shooting::check_live_args(&args, &app.out)?;
            app.with_camera(|c, out| shooting::live_view(c, out, &args))
        }
        Command::Ajustes(command) => app.with_camera(|c, out| config::run(c, out, &command)),
        Command::Secuencia(command) => {
            let output = shooting::sequence_output(&command);
            let options = if output.descargar {
                Some(confirmed_options(&output.output, &app.interrupt)?)
            } else {
                None
            };
            app.with_camera(|c, out| shooting::sequence(c, out, &command, options))
        }
        Command::Subir(args) => {
            let sources = files::upload_sources(&args.files)?;
            app.with_camera(|c, out| files::upload(c, out, &args.carpeta, sources))
        }
        Command::Borrar(args) => {
            files::check_delete_args(&args)?;
            app.with_camera(|c, out| files::delete(c, out, &args))
        }
        Command::Carpeta(command) => {
            let job = files::folder_job(&command)?;
            app.with_camera(|c, out| files::folder(c, out, &job))
        }
        Command::Reloj(crate::args::ClockCommand::Sincronizar) => {
            app.with_camera(camera::sync_clock)
        }
        Command::Perfiles(command) => {
            profiles::run(&mut app.out, &Settings::default_path()?, command)
        }
        Command::Plantilla { template } => profiles::template_help(&mut app.out, template),
        Command::Completar { shell } => {
            let mut script = Vec::new();
            clap_complete::generate(shell, &mut help::command(), "canondox", &mut script);
            app.out.bytes(&script)?;
            Ok(OK)
        }
    }
}

impl App {
    fn session(&self) -> Outcome<Session> {
        if self.global.demo {
            return Ok(Session::spawn(mock::open));
        }
        let cameras = gphoto::detect()?;
        let camera = choose(&cameras, self.global.camara.as_deref())?.clone();
        if cameras.len() > 1 && self.global.camara.is_none() {
            note(&format!(
                "Hay {} cámaras; se usa {} ({}). Elige otra con --camara.",
                cameras.len(),
                camera.model,
                camera.port
            ));
        }
        Ok(Session::spawn(move || gphoto::open(Some(&camera))))
    }

    fn with_camera(&mut self, action: impl FnOnce(&mut Client, &mut Output) -> Outcome) -> Outcome {
        let client = Client::new(self.session()?, self.interrupt.clone());
        with_client(client, &mut self.out, action)
    }
}

/// Ejecuta la acción y cierra siempre la sesión, también si falla.
pub fn with_client(
    mut client: Client,
    out: &mut Output,
    action: impl FnOnce(&mut Client, &mut Output) -> Outcome,
) -> Outcome {
    let result = client.ready().and_then(|()| action(&mut client, out));
    let abort = result.is_err() || client.interrupted();
    client.close(abort);
    result
}

fn choose<'a>(
    cameras: &'a [CameraDescriptor],
    wanted: Option<&str>,
) -> Outcome<&'a CameraDescriptor> {
    let Some(wanted) = wanted else {
        return cameras.first().ok_or_else(|| Error::NoCamera.into());
    };
    if let Some(camera) = cameras.iter().find(|c| c.port == wanted) {
        return Ok(camera);
    }
    let text = wanted.to_lowercase();
    let matches: Vec<_> = cameras
        .iter()
        .filter(|c| c.model.to_lowercase().contains(&text))
        .collect();
    match matches[..] {
        [camera] => Ok(camera),
        [] if cameras.is_empty() => Err(Error::NoCamera.into()),
        [] => Err(Failure::new(
            crate::failure::NO_CAMERA,
            format!("ninguna cámara conectada coincide con «{wanted}»"),
        )),
        _ => Err(Failure::usage(format!(
            "varias cámaras coinciden con «{wanted}»; indica el puerto: {}",
            matches
                .iter()
                .map(|c| c.port.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// Opciones de descarga según el perfil y los argumentos, ya validadas.
fn output_options(args: &OutputArgs) -> Outcome<DownloadOptions> {
    let settings = Settings::load(&Settings::default_path()?)?;
    let profile = options::find_profile(&settings, args.perfil.as_deref())?;
    let options = options::apply(profile.options.clone(), &args.options)?;
    template::validate(&options.template).map_err(|e| Failure::usage(e.to_string()))?;
    Ok(options)
}

/// Para los comandos que descargan fotos que aún no existen: se confirma antes de conectar.
fn confirmed_options(args: &OutputArgs, interrupt: &Interrupt) -> Outcome<DownloadOptions> {
    let options = output_options(args)?;
    if options.delete_after {
        confirm(
            "Cada foto se borrará de la cámara tras verificar sus copias. ¿Continuar?",
            args.si,
            interrupt,
        )?;
    }
    Ok(options)
}

/// Consulta del historial de descargas para la cámara conectada.
pub struct Downloaded {
    history: Option<History>,
    identities: Vec<String>,
}

impl Downloaded {
    pub fn open(info: Option<&CameraInfo>) -> Outcome<Self> {
        let path = History::default_path()?;
        // Consultar no debe crear el historial de quien nunca ha descargado nada.
        let history = if path.exists() {
            Some(History::open(&path)?)
        } else {
            None
        };
        let identities = info
            .map(|i| i.serial.iter().chain([&i.model]).cloned().collect())
            .unwrap_or_default();
        Ok(Self {
            history,
            identities,
        })
    }

    /// Ruta de la copia que sigue en el equipo.
    pub fn copy_of(&self, file: &FileEntry) -> Outcome<Option<PathBuf>> {
        let Some(history) = &self.history else {
            return Ok(None);
        };
        for camera in &self.identities {
            if let Some(path) = history.find(camera, file)?
                && path.exists()
            {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }

    /// Además de existir, la copia conserva el tamaño del original: condición para borrarlo.
    pub fn has_intact_copy(&self, file: &FileEntry) -> Outcome<bool> {
        Ok(self
            .copy_of(file)?
            .and_then(|path| path.metadata().ok())
            .is_some_and(|m| m.is_file() && m.len() == file.size))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_choice() {
        let camera = |model: &str, port: &str| CameraDescriptor {
            model: model.into(),
            port: port.into(),
        };
        let cameras = [
            camera("Canon EOS R10", "usb:001,005"),
            camera("Canon EOS R5", "usb:001,006"),
        ];
        let port = |w| choose(&cameras, w).map(|c| c.port.as_str());
        assert_eq!(port(None).unwrap(), "usb:001,005");
        assert_eq!(port(Some("r10")).unwrap(), "usb:001,005");
        assert_eq!(port(Some("usb:001,006")).unwrap(), "usb:001,006");
        assert_eq!(port(Some("canon")).unwrap_err().code, crate::failure::USAGE);
        assert_eq!(
            port(Some("nikon")).unwrap_err().code,
            crate::failure::NO_CAMERA
        );
        assert_eq!(
            choose(&[], Some("x")).unwrap_err().code,
            crate::failure::NO_CAMERA
        );
    }
}
