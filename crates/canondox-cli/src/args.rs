//! Definición de la línea de comandos.
use crate::{failure, parse};
use canondox_core::{FileKind, download::Conflict, session::FocusStep};
use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};
use std::{path::PathBuf, time::Duration};

#[derive(Debug, Parser)]
#[command(
    name = "canondox",
    version,
    about = "Descarga fotos y controla cámaras Canon por USB",
    after_help = failure::HELP,
)]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Clone, Default, Args)]
#[command(next_help_heading = "Opciones generales")]
pub struct Global {
    /// Usa una cámara simulada, sin hardware
    #[arg(long, global = true)]
    pub demo: bool,
    /// Cámara que se usará: puerto (usb:001,005) o parte del modelo
    #[arg(long, global = true, value_name = "PUERTO|MODELO")]
    pub camara: Option<String>,
    /// Salida para programas: JSON en stdout; progreso y avisos en stderr
    #[arg(long, global = true)]
    pub json: bool,
    /// Muestra más detalles; repetir para más (-vv, -vvv)
    #[arg(short, long = "detalle", global = true, action = ArgAction::Count)]
    pub verbose: u8,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Busca cámaras conectadas
    Detectar,
    /// Muestra modelo, batería, objetivo, funciones y tarjetas
    Info,
    /// Lista los archivos de la cámara
    Listar(ListArgs),
    /// Descarga archivos; sin nombres ni filtros, todos los que falten
    #[command(after_help = "Ejemplos:
  canondox descargar --nuevas --destino ~/Fotos
  canondox descargar --desde ayer --tipo raw --respaldo /mnt/copia
  canondox descargar 'IMG_12*.CR3' --simular
  canondox descargar --hook 'notify-send \"Foto guardada\"'")]
    Descargar(DownloadArgs),
    /// Descarga cada foto nueva mientras disparas; Ctrl+C para terminar
    Tether(OutputArgs),
    /// Dispara la cámara
    Capturar(CaptureArgs),
    /// Graba video en la tarjeta de la cámara
    #[command(subcommand)]
    Video(VideoCommand),
    /// Guarda un fotograma de la vista en vivo o la transmite como MJPEG
    #[command(after_help = "Ejemplos:
  canondox vista --salida encuadre.jpg
  canondox vista --continuo | ffplay -f mjpeg -
  canondox vista --continuo | ffmpeg -f mjpeg -i - -pix_fmt yuv420p -f v4l2 /dev/video10")]
    Vista(LiveArgs),
    /// Consulta y cambia los ajustes de la cámara
    #[command(subcommand)]
    Ajustes(ConfigCommand),
    /// Secuencias automáticas de disparo
    #[command(subcommand)]
    Secuencia(SequenceCommand),
    /// Copia archivos del equipo a la cámara
    Subir(UploadArgs),
    /// Borra archivos de la cámara
    Borrar(DeleteArgs),
    /// Crea o elimina carpetas en la cámara
    #[command(subcommand)]
    Carpeta(FolderCommand),
    /// Reloj de la cámara
    #[command(subcommand)]
    Reloj(ClockCommand),
    /// Perfiles de descarga guardados
    #[command(subcommand)]
    Perfiles(ProfileCommand),
    /// Explica las plantillas de ruta y comprueba una
    Plantilla {
        /// Plantilla que se quiere comprobar
        #[arg(value_name = "PLANTILLA")]
        template: Option<String>,
    },
    /// Genera el autocompletado para tu shell
    #[command(after_help = "Ejemplo:
  canondox completar fish > ~/.config/fish/completions/canondox.fish")]
    Completar {
        #[arg(value_name = "SHELL", value_enum)]
        shell: clap_complete::Shell,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum KindArg {
    #[value(alias = "jpg")]
    Jpeg,
    #[value(alias = "hif", alias = "heic")]
    Heif,
    #[value(alias = "cr3")]
    Raw,
    Video,
    Audio,
    Otro,
}

impl From<KindArg> for FileKind {
    fn from(kind: KindArg) -> Self {
        match kind {
            KindArg::Jpeg => Self::Jpeg,
            KindArg::Heif => Self::Heif,
            KindArg::Raw => Self::Raw,
            KindArg::Video => Self::Video,
            KindArg::Audio => Self::Audio,
            KindArg::Otro => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Default, Args)]
#[command(next_help_heading = "Filtros")]
pub struct FilterArgs {
    /// Desde esta fecha: AAAA-MM-DD, "AAAA-MM-DD HH:MM", hoy, ayer o 7d
    #[arg(long, value_name = "FECHA", value_parser = parse::moment)]
    pub desde: Option<parse::Moment>,
    /// Hasta esta fecha, incluida
    #[arg(long, value_name = "FECHA", value_parser = parse::moment)]
    pub hasta: Option<parse::Moment>,
    /// Tipos de archivo, separados por comas
    #[arg(long, value_name = "TIPO", value_enum, value_delimiter = ',')]
    pub tipo: Vec<KindArg>,
    /// Carpeta de la cámara: 100CANON o una ruta completa
    #[arg(long, value_name = "CARPETA")]
    pub carpeta: Vec<String>,
    /// Solo lo que aún no se ha descargado
    #[arg(long, conflicts_with = "descargadas")]
    pub nuevas: bool,
    /// Solo lo ya descargado cuya copia sigue en el equipo
    #[arg(long)]
    pub descargadas: bool,
    /// Solo los N archivos más recientes
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub ultimas: Option<u32>,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Nombres, rutas o patrones ('IMG_12*.CR3')
    #[arg(value_name = "ARCHIVO")]
    pub names: Vec<String>,
    #[command(flatten)]
    pub filter: FilterArgs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ConflictArg {
    /// Agrega -1, -2...
    Renombrar,
    Omitir,
    Sobrescribir,
}

impl From<ConflictArg> for Conflict {
    fn from(conflict: ConflictArg) -> Self {
        match conflict {
            ConflictArg::Renombrar => Self::Rename,
            ConflictArg::Omitir => Self::Skip,
            ConflictArg::Sobrescribir => Self::Overwrite,
        }
    }
}

/// Ajustes de ruta que se guardan en un perfil.
#[derive(Debug, Clone, Default, Args)]
#[command(next_help_heading = "Destino")]
pub struct OptionArgs {
    /// Carpeta de destino en el equipo
    #[arg(long, value_name = "RUTA", value_parser = parse::local_path)]
    pub destino: Option<PathBuf>,
    /// Plantilla de la ruta; ver «canondox plantilla»
    #[arg(long, value_name = "PLANTILLA")]
    pub plantilla: Option<String>,
    /// Nombre de la sesión, para {session} en la plantilla
    #[arg(long, value_name = "NOMBRE")]
    pub sesion: Option<String>,
    /// Qué hacer si el archivo ya existe en el destino
    #[arg(long, value_name = "MODO", value_enum)]
    pub conflicto: Option<ConflictArg>,
    /// Segunda copia en esta carpeta
    #[arg(long, value_name = "RUTA", value_parser = parse::local_path)]
    pub respaldo: Option<PathBuf>,
    /// No hace la segunda copia definida en el perfil
    #[arg(long, conflicts_with = "respaldo")]
    pub sin_respaldo: bool,
    /// Relee cada copia y compara su contenido
    #[arg(long, conflicts_with = "sin_verificar")]
    pub verificar: bool,
    /// No relee las copias
    #[arg(long)]
    pub sin_verificar: bool,
    /// Omite lo que ya figura como descargado
    #[arg(long, conflicts_with = "todas")]
    pub omitir_descargadas: bool,
    /// Descarga también lo que ya figura como descargado
    #[arg(long)]
    pub todas: bool,
    /// Borra de la cámara cada archivo tras verificar todas sus copias
    #[arg(long, conflicts_with_all = ["sin_verificar", "conservar"])]
    pub borrar_tras_verificar: bool,
    /// No borra de la cámara, aunque lo pida el perfil
    #[arg(long)]
    pub conservar: bool,
    /// Programa que recibe la ruta de cada archivo guardado (sin shell)
    #[arg(long, value_name = "COMANDO")]
    pub hook: Option<String>,
    /// No ejecuta el programa definido en el perfil
    #[arg(long, conflicts_with = "hook")]
    pub sin_hook: bool,
}

#[derive(Debug, Clone, Default, Args)]
pub struct OutputArgs {
    #[command(flatten)]
    pub options: OptionArgs,
    /// Perfil de descarga; sin indicarlo se usa el activo
    #[arg(long, value_name = "NOMBRE", help_heading = "Destino")]
    pub perfil: Option<String>,
    /// No pide confirmación
    #[arg(long, help_heading = "Destino")]
    pub si: bool,
}

#[derive(Debug, Args)]
pub struct DownloadArgs {
    /// Nombres, rutas o patrones ('IMG_12*.CR3')
    #[arg(value_name = "ARCHIVO")]
    pub names: Vec<String>,
    #[command(flatten)]
    pub filter: FilterArgs,
    #[command(flatten)]
    pub output: OutputArgs,
    /// Muestra las rutas previstas sin descargar nada
    #[arg(long, help_heading = "Opciones")]
    pub simular: bool,
}

#[derive(Debug, Args)]
pub struct CaptureArgs {
    /// Número de disparos
    #[arg(long, short = 'n', value_name = "N", default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    pub cantidad: u32,
    /// Enfoca antes de cada disparo
    #[arg(long)]
    pub enfocar: bool,
    /// Descarga las fotos tomadas
    #[arg(long)]
    pub descargar: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Debug, Subcommand)]
pub enum VideoCommand {
    /// Graba hasta Ctrl+C o hasta cumplir la duración
    Iniciar {
        /// Detiene la grabación tras este tiempo, p. ej. 30s o 5m
        #[arg(long, value_name = "TIEMPO", value_parser = parse::positive_duration)]
        duracion: Option<Duration>,
    },
    /// Detiene una grabación en curso
    Detener,
}

#[derive(Debug, Args)]
pub struct LiveArgs {
    /// Archivo JPEG donde se guarda el fotograma
    #[arg(long, short = 'o', value_name = "ARCHIVO", value_parser = parse::local_path, required_unless_present = "continuo", conflicts_with = "continuo")]
    pub salida: Option<PathBuf>,
    /// Reemplaza el archivo si ya existe
    #[arg(long, requires = "salida")]
    pub reemplazar: bool,
    /// Escribe MJPEG continuo en stdout hasta Ctrl+C
    #[arg(long)]
    pub continuo: bool,
    /// Termina tras este número de fotogramas
    #[arg(long, value_name = "N", requires = "continuo", value_parser = clap::value_parser!(u64).range(1..))]
    pub cuadros: Option<u64>,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Lista los ajustes con su valor
    Listar {
        /// Solo los que contengan este texto en la clave o el nombre
        #[arg(value_name = "TEXTO")]
        text: Option<String>,
        /// Solo los que se pueden cambiar
        #[arg(long)]
        modificables: bool,
    },
    /// Muestra un ajuste y sus valores posibles
    Ver {
        /// Clave: iso, apertura, obturador...
        #[arg(value_name = "CLAVE")]
        key: String,
    },
    /// Cambia un ajuste
    #[command(after_help = "Ejemplos:
  canondox ajustes poner iso 400
  canondox ajustes poner apertura 2.8
  canondox ajustes poner obturador 1/250")]
    Poner {
        /// Clave: iso, apertura, obturador...
        #[arg(value_name = "CLAVE")]
        key: String,
        #[arg(value_name = "VALOR", allow_hyphen_values = true)]
        value: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FocusArg {
    Cerca1,
    Cerca2,
    Cerca3,
    Lejos1,
    Lejos2,
    Lejos3,
}

impl From<FocusArg> for FocusStep {
    fn from(step: FocusArg) -> Self {
        match step {
            FocusArg::Cerca1 => Self::Near1,
            FocusArg::Cerca2 => Self::Near2,
            FocusArg::Cerca3 => Self::Near3,
            FocusArg::Lejos1 => Self::Far1,
            FocusArg::Lejos2 => Self::Far2,
            FocusArg::Lejos3 => Self::Far3,
        }
    }
}

#[derive(Debug, Args)]
pub struct SequenceOutput {
    /// Descarga las fotos a medida que se toman
    #[arg(long)]
    pub descargar: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Debug, Subcommand)]
pub enum SequenceCommand {
    /// Dispara a intervalos regulares
    Timelapse {
        /// Tiempo entre disparos, p. ej. 5s
        #[arg(long, value_name = "TIEMPO", value_parser = parse::positive_duration)]
        intervalo: Duration,
        /// Número de disparos; sin indicarlo, hasta Ctrl+C
        #[arg(long, short = 'n', value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
        cantidad: Option<u32>,
        /// Espera antes del primer disparo
        #[arg(long, value_name = "TIEMPO", default_value = "0s", value_parser = parse::duration)]
        retardo: Duration,
        #[command(flatten)]
        output: SequenceOutput,
    },
    /// Repite la foto recorriendo valores de un ajuste
    #[command(after_help = "Ejemplos:
  canondox secuencia bracketing --valores 1/500,1/125,1/30
  canondox secuencia bracketing --disparos 5 --salto 3")]
    Bracketing {
        /// Ajuste que se recorre
        #[arg(long, value_name = "CLAVE", default_value = "shutterspeed")]
        ajuste: String,
        /// Valores, separados por comas
        #[arg(
            long,
            value_name = "VALORES",
            value_delimiter = ',',
            allow_hyphen_values = true,
            required_unless_present = "disparos",
            conflicts_with = "disparos"
        )]
        valores: Vec<String>,
        /// Número impar de disparos centrados en el valor actual
        #[arg(long, short = 'n', value_name = "N", value_parser = clap::value_parser!(u32).range(2..))]
        disparos: Option<u32>,
        /// Posiciones de la lista de valores entre un disparo y el siguiente
        #[arg(long, value_name = "N", default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..))]
        salto: u32,
        #[command(flatten)]
        output: SequenceOutput,
    },
    /// Desplaza el enfoque entre disparos para apilar las fotos
    Apilado {
        /// Número de disparos
        #[arg(long, short = 'n', value_name = "N", value_parser = clap::value_parser!(u32).range(2..))]
        disparos: u32,
        /// Dirección y tamaño del movimiento de enfoque
        #[arg(long, value_name = "PASO", value_enum, default_value = "lejos1")]
        paso: FocusArg,
        /// Movimientos de enfoque entre disparos
        #[arg(long, value_name = "N", default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
        pasos_entre: u32,
        /// Pausa para que el objetivo se estabilice
        #[arg(long, value_name = "TIEMPO", default_value = "500ms", value_parser = parse::duration)]
        espera: Duration,
        #[command(flatten)]
        output: SequenceOutput,
    },
    /// Exposición larga controlada desde el equipo (la cámara debe estar en modo B)
    Bulb {
        /// Tiempo de exposición, p. ej. 90s
        #[arg(long, value_name = "TIEMPO", value_parser = parse::positive_duration)]
        exposicion: Duration,
        #[command(flatten)]
        output: SequenceOutput,
    },
}

#[derive(Debug, Args)]
pub struct UploadArgs {
    /// Archivos del equipo
    #[arg(value_name = "ARCHIVO", required = true)]
    pub files: Vec<PathBuf>,
    /// Carpeta de la cámara, p. ej. /store_00010001/DCIM/100CANON
    #[arg(long, value_name = "RUTA")]
    pub carpeta: String,
}

#[derive(Debug, Args)]
pub struct DeleteArgs {
    /// Nombres, rutas o patrones ('IMG_12*.CR3')
    #[arg(value_name = "ARCHIVO")]
    pub names: Vec<String>,
    #[command(flatten)]
    pub filter: FilterArgs,
    /// Permite que la selección abarque todos los archivos de la cámara
    #[arg(long, help_heading = "Opciones")]
    pub todo: bool,
    /// Muestra lo que se borraría sin borrar nada
    #[arg(long, help_heading = "Opciones")]
    pub simular: bool,
    /// No pide confirmación
    #[arg(long, help_heading = "Opciones")]
    pub si: bool,
}

#[derive(Debug, Subcommand)]
pub enum FolderCommand {
    /// Crea una carpeta en la cámara
    Crear {
        /// Ruta completa, p. ej. /store_00010001/DCIM/200VIAJE
        #[arg(value_name = "RUTA")]
        path: String,
    },
    /// Elimina una carpeta vacía de la cámara
    Eliminar {
        /// Ruta completa, p. ej. /store_00010001/DCIM/200VIAJE
        #[arg(value_name = "RUTA")]
        path: String,
        /// No pide confirmación
        #[arg(long)]
        si: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ClockCommand {
    /// Pone la hora del equipo en la cámara
    Sincronizar,
}

#[derive(Debug, Subcommand)]
pub enum ProfileCommand {
    /// Lista los perfiles
    Listar,
    /// Muestra un perfil; sin nombre, el activo
    Mostrar {
        #[arg(value_name = "NOMBRE")]
        name: Option<String>,
    },
    /// Crea un perfil o cambia solo las opciones indicadas de uno existente
    Guardar {
        #[arg(value_name = "NOMBRE")]
        name: String,
        /// Al crear, copia las opciones de este perfil
        #[arg(long, value_name = "NOMBRE")]
        base: Option<String>,
        #[command(flatten)]
        options: Box<OptionArgs>,
    },
    /// Elimina un perfil
    Eliminar {
        #[arg(value_name = "NOMBRE")]
        name: String,
    },
    /// Convierte un perfil en el activo
    Usar {
        #[arg(value_name = "NOMBRE")]
        name: String,
    },
}
