//! Motor de descarga: rutas, conflictos, verificación, copia de respaldo e historial.
use crate::{
    CameraBackend, Error, FileEntry, FileId, Result,
    history::History,
    template::{self, TemplateContext},
};
use chrono::{Local, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{ffi::OsStrExt, fs::MetadataExt, process::CommandExt},
    },
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Conflict {
    /** agrega -1, -2... */
    Rename,
    Skip,
    Overwrite,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadOptions {
    pub destination: PathBuf,
    pub template: String,
    pub session: String,
    pub conflict: Conflict,
    /// Omite lo registrado en el historial cuyo destino aún existe.
    pub skip_downloaded: bool,
    /// Relee el archivo escrito y compara su hash además del tamaño.
    pub verify: bool,
    /// Segunda copia, con la misma ruta relativa.
    pub backup: Option<PathBuf>,
    /// Borra de la cámara SOLO tras verificar todas las copias. Desactivado por defecto.
    pub delete_after: bool,
    /// Programa que se ejecuta por archivo: recibe la ruta como último argumento (sin shell).
    pub hook: Option<Vec<String>>,
    /// Anota la copia en el historial. Se desactiva para copias de usar y tirar, que no deben
    /// contar como descargadas. No es una preferencia: no se guarda en los perfiles.
    #[serde(skip)]
    pub record: bool,
}
impl Default for DownloadOptions {
    fn default() -> Self {
        // Sin carpeta de imágenes configurada, una ruta relativa dependería de dónde se abrió.
        let pictures = directories::UserDirs::new().map_or_else(std::env::temp_dir, |dirs| {
            dirs.picture_dir()
                .map_or_else(|| dirs.home_dir().join("Pictures"), PathBuf::from)
        });
        Self {
            destination: pictures.join("CanonDox"),
            template: "{year}_{month}_{day}/{name}.{ext}".into(),
            session: String::new(),
            conflict: Conflict::Rename,
            skip_downloaded: true,
            verify: true,
            backup: None,
            delete_after: false,
            hook: None,
            record: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum FileOutcome {
    Saved { path: PathBuf },
    Skipped { reason: String },
    Failed { message: String },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DownloadSummary {
    pub saved: usize,
    pub skipped: usize,
    pub failed: usize,
    pub deleted: usize,
    pub bytes: u64,
    pub cancelled: bool,
    /// Lote de la descarga automática, que nadie pidió con `Command::Download`.
    #[serde(skip)]
    pub automatic: bool,
}

const HOOK_TIMEOUT: Duration = Duration::from_secs(60);
const BUFFER: usize = 1 << 20;
const MAX_CANDIDATES: u64 = 1_000_000;
/// PTP informa los tamaños en 32 bits: los videos de 4 GiB o más llegan como este valor.
const PTP_SIZE_OVERFLOW: u64 = u32::MAX as u64;
/// Un `.part` de un proceso muerto se borra solo si además lleva este tiempo sin tocarse.
const STALE_PART: Duration = Duration::from_secs(24 * 3600);
const PART_PREFIX: &str = ".canondox-";
const PART_SUFFIX: &str = ".part";

type Digest = blake3::Hash;
/// El nombre solo no basta: al borrar tras descargar, la cámara puede reutilizar IMG_0001, y las
/// capturas a memoria se llaman siempre capt0000.
type Identity = (FileId, u64, Option<NaiveDateTime>);

/// Ruta principal (en minúsculas, por FAT) y foto que la ocupa.
#[derive(Debug, Clone, Default)]
pub struct Claims(HashMap<String, Identity>);

impl Claims {
    fn taken_by_other(&self, path: &Path, file: &FileEntry) -> bool {
        self.0
            .get(&claim_key(path))
            .is_some_and(|id| *id != identity(file))
    }
    /// La foto está en esa ruta.
    fn set(&mut self, path: &Path, file: &FileEntry) {
        self.0.insert(claim_key(path), identity(file));
    }
    /// La foto se omitió por lo que ya había en esa ruta, que puede ser de otra.
    fn set_if_free(&mut self, path: &Path, file: &FileEntry) {
        self.0
            .entry(claim_key(path))
            .or_insert_with(|| identity(file));
    }
}

/// Descarga un archivo completo. El trabajo por lotes y los eventos los maneja la sesión,
/// que llama aquí archivo por archivo para poder atender otros comandos entre medio.
///
/// Dos fotos distintas con el mismo nombre previsto no se pisan entre sí, sea cual sea la política
/// de conflictos: `claims` recuerda qué foto ocupa cada ruta y conviene pasarlo de un lote al
/// siguiente; de sesiones anteriores responde el historial.
pub struct Downloader {
    /// `new` deja `destination` y `backup` absolutas y con `~` expandida.
    pub options: DownloadOptions,
    pub camera: String,
    pub model: String,
    pub history: Option<History>,
    /// Próximo valor de `{counter}`; empieza en 1 y avanza con cada archivo guardado.
    pub counter: u64,
    hook_timeout: Duration,
    warnings: Vec<String>,
    pub claims: Claims,
    copy_confirmed: bool,
    swept: HashSet<PathBuf>,
}

impl Downloader {
    /// Valida opciones y prepara el destino.
    pub fn new(
        mut options: DownloadOptions,
        camera: String,
        model: String,
        history: Option<History>,
    ) -> Result<Self> {
        template::validate(&options.template)?;
        options.destination = resolve_root(&options.destination, "la carpeta de destino")?;
        prepare_root(&options.destination)?;
        if let Some(backup) = &options.backup {
            let backup = resolve_root(backup, "la carpeta de respaldo")?;
            prepare_root(&backup)?;
            if fs::canonicalize(&backup)? == fs::canonicalize(&options.destination)? {
                return Err(Error::InvalidPath(
                    "la carpeta de respaldo es la misma que la de destino".into(),
                ));
            }
            options.backup = Some(backup);
        }
        Ok(Self {
            options,
            camera,
            model,
            history,
            counter: 1,
            hook_timeout: HOOK_TIMEOUT,
            warnings: Vec::new(),
            claims: Claims::default(),
            copy_confirmed: false,
            swept: HashSet::new(),
        })
    }

    /// Avisos que no impiden dar la foto por guardada (falló el programa externo, el historial o
    /// el borrado en la cámara). Se vacían al leerlos; conviene hacerlo tras cada `fetch`.
    pub fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }

    /// Tras el último `fetch` consta que la foto tiene una copia en este equipo: se guardó ahora, ya
    /// estaba idéntica o la confirma el historial. Una omitida por el nombre no cuenta.
    pub fn copy_confirmed(&self) -> bool {
        self.copy_confirmed
    }

    /// Tiempo máximo del programa externo por archivo (60 s por defecto).
    pub fn set_hook_timeout(&mut self, timeout: Duration) {
        self.hook_timeout = timeout;
    }

    /// El segundo valor indica si se borró de la cámara. Err solo si hay que detener el lote
    /// (Cancelled, Disconnected, NoCamera, disco lleno); lo demás va en `FileOutcome::Failed`.
    ///
    /// Con `delete_after` solo se borra si todas las copias pedidas se releyeron del disco y
    /// coinciden, la cámara confirmó el tamaño exacto y el programa externo no falló. Lo omitido
    /// por el historial o por nombre no se borra, porque su contenido no se comparó.
    pub fn fetch(
        &mut self,
        backend: &mut dyn CameraBackend,
        file: &FileEntry,
        progress: &mut dyn FnMut(u64, u64) -> bool,
    ) -> Result<(FileOutcome, bool)> {
        self.copy_confirmed = false;
        match self.fetch_inner(backend, file, progress) {
            Ok(done) => Ok(done),
            Err(e) if stops_batch(&e) => Err(e),
            Err(e) => Ok((
                FileOutcome::Failed {
                    message: e.to_string(),
                },
                false,
            )),
        }
    }

    /// Ruta final prevista, para la vista previa en las interfaces. No toca el disco: no tiene en
    /// cuenta conflictos y usa 1 como contador.
    pub fn preview(options: &DownloadOptions, file: &FileEntry, model: &str) -> Result<PathBuf> {
        let ctx = TemplateContext {
            model: model.into(),
            session: options.session.clone(),
            counter: 1,
        };
        let relative = template::render(&options.template, file, &ctx)?;
        Ok(resolve_root(&options.destination, "la carpeta de destino")?.join(relative))
    }

    fn fetch_inner(
        &mut self,
        backend: &mut dyn CameraBackend,
        file: &FileEntry,
        progress: &mut dyn FnMut(u64, u64) -> bool,
    ) -> Result<(FileOutcome, bool)> {
        // Si se desmontó el disco, recrear la carpeta escribiría en otro volumen.
        for root in std::iter::once(&self.options.destination).chain(&self.options.backup) {
            if !root.is_dir() {
                return Err(Error::InvalidPath(format!(
                    "«{}» ya no está disponible; ¿se desconectó el disco?",
                    root.display()
                )));
            }
        }
        if !progress(0, file.size) {
            return Err(Error::Cancelled);
        }
        let first = self.candidate(file, 0)?;
        if let Some(path) = self.already_downloaded(file, &first) {
            self.claims.set(&path, file);
            self.copy_confirmed = true;
            return Ok(skipped(format!("ya se descargó en {}", path.display())));
        }

        let target = self.options.destination.join(&first);
        let taken = self.claims.taken_by_other(&target, file)
            || self.options.conflict == Conflict::Overwrite && self.holds_other(&target, file);
        // Pisar u omitir solo tiene sentido si el nombre identifica a la foto. No es así con un
        // contador ni cuando otra foto ya descargada ocupa la ruta: podría ser su única copia.
        let policy = if taken || template::uses_counter(&self.options.template) {
            Conflict::Rename
        } else {
            self.options.conflict
        };
        if policy == Conflict::Skip
            && let Some(reason) = self.skip_without_download(file, &first)?
        {
            self.claims.set_if_free(&target, file);
            return Ok(skipped(reason));
        }

        let parent = first.parent().unwrap_or(Path::new("")).to_path_buf();
        let destination = self.options.destination.clone();
        let mut part = Part::create(&destination, &parent)?;
        self.sweep(&destination.join(&parent));
        download_to(backend, file, &part.path, progress)?;
        let written = fs::symlink_metadata(&part.path)
            .map_err(|_| Error::Camera("la cámara no entregó el archivo".into()))?
            .len();
        let size_confirmed = check_size(backend, file, written)?;
        let mut tick = || progress(written, written);

        let hash = hash_file(&part.path, &mut tick)?;
        seal(&part.path, file)?;
        let verify = self.options.verify
            || self.options.delete_after
            || policy == Conflict::Overwrite && target.symlink_metadata().is_ok();
        if verify {
            verify_copy(&part.path, &hash, written, &mut tick)?;
        }
        let content = Content {
            hash,
            len: written,
            strict: self.options.delete_after,
        };

        // --- Copia principal
        let mut index = 0;
        let (relative, main_new) = loop {
            let (found, slot) = self.resolve(file, policy, index, &content, &mut tick)?;
            let relative = self.candidate(file, found)?;
            let target = destination.join(&relative);
            let outcome = match slot {
                Slot::Same => Ok(false),
                Slot::Free => {
                    let dir = relative.parent().unwrap_or(Path::new(""));
                    part.keep_dirs(ensure_dir(&destination, dir)?);
                    publish(&part.path, &target).map(|()| true)
                }
                Slot::Other if policy == Conflict::Overwrite => {
                    replace(&part.path, &target).map(|()| true)
                }
                Slot::Other => {
                    self.claims.set_if_free(&target, file);
                    return Ok(skipped(format!(
                        "ya existe un archivo distinto en {}",
                        target.display()
                    )));
                }
            };
            match outcome {
                Ok(new) => {
                    index = found;
                    break (relative, new);
                }
                // Alguien creó el archivo entre la comprobación y la publicación.
                Err(e) if e.kind() == ErrorKind::AlreadyExists => index = found,
                Err(e) => return Err(io_error(e, "no se pudo guardar", &target)),
            }
        };
        let target = destination.join(&relative);
        self.claims.set(&target, file);
        self.copy_confirmed = true;
        if main_new {
            self.counter += index + 1;
        }
        let mut durable = sync_dir(&target);
        let mut copies = vec![target.clone()];

        // --- Respaldo
        let mut backup_new = false;
        if let Some(root) = self.options.backup.clone() {
            let result = self.write_backup(
                &root, file, policy, &relative, &target, &content, verify, &mut tick,
            );
            match result {
                Ok(Some((path, new))) => {
                    backup_new = new;
                    durable &= sync_dir(&path);
                    copies.push(path);
                }
                Ok(None) => {
                    durable = false;
                    self.warn(format!(
                        "{}: el respaldo ya tiene un archivo distinto con ese nombre y no se tocó",
                        file.id.name
                    ));
                }
                Err(Error::Cancelled) => {
                    self.warn(format!(
                        "se guardó en {}, pero se canceló antes de terminar el respaldo",
                        target.display()
                    ));
                    return Err(Error::Cancelled);
                }
                Err(e) => {
                    // La copia principal ya está a salvo; no se registra en el historial para
                    // que un reintento complete el respaldo.
                    let kind = match &e {
                        Error::Io(io) => io.kind(),
                        _ => ErrorKind::Other,
                    };
                    let message = format!(
                        "se guardó en {}, pero falló el respaldo: {e}",
                        target.display()
                    );
                    return Err(Error::Io(io::Error::new(kind, message)));
                }
            }
        }

        if self.options.record
            && let Some(history) = &self.history
            && let Err(e) = history.record(&self.camera, file, &target, hash.to_hex().as_str())
        {
            self.warn(format!(
                "{}: no se anotó en el historial: {e}",
                file.id.name
            ));
        }
        let hook_ok = !main_new || self.run_hook(&target, &mut tick);

        let deleted = self.options.delete_after
            && self.delete_from_camera(
                backend,
                file,
                &copies,
                written,
                durable,
                size_confirmed,
                hook_ok,
            );
        let outcome = if main_new || backup_new {
            FileOutcome::Saved { path: target }
        } else {
            FileOutcome::Skipped {
                reason: format!("ya existe idéntico en {}", target.display()),
            }
        };
        Ok((outcome, deleted))
    }

    /// Devuelve la copia de respaldo y si se escribió ahora; `None` si no se debía tocar.
    #[allow(clippy::too_many_arguments)]
    fn write_backup(
        &self,
        root: &Path,
        file: &FileEntry,
        policy: Conflict,
        relative: &Path,
        source: &Path,
        content: &Content,
        verify: bool,
        tick: &mut dyn FnMut() -> bool,
    ) -> Result<Option<(PathBuf, bool)>> {
        let parent = relative.parent().unwrap_or(Path::new(""));
        let mut part: Option<Part> = None;
        let mut n = 0;
        loop {
            let target = root.join(with_suffix(relative, n));
            let slot = classify(&target, content, tick)?;
            match (slot, policy) {
                (Slot::Same, _) => return Ok(Some((target, false))),
                (Slot::Other, Conflict::Skip) => return Ok(None),
                (Slot::Other, Conflict::Rename) => {
                    n += 1;
                    if n > MAX_CANDIDATES {
                        return Err(too_many(&target));
                    }
                    continue;
                }
                (Slot::Free, _) | (Slot::Other, Conflict::Overwrite) => {}
            }
            let part = match &part {
                Some(part) => part,
                None => {
                    let new = Part::create(root, parent)?;
                    copy_file(source, &new.path, content, tick)?;
                    seal(&new.path, file)?;
                    if verify || matches!(slot, Slot::Other) {
                        verify_copy(&new.path, &content.hash, content.len, tick)?;
                    }
                    part.insert(new)
                }
            };
            let done = if matches!(slot, Slot::Free) {
                publish(&part.path, &target)
            } else {
                replace(&part.path, &target)
            };
            match done {
                Ok(()) => return Ok(Some((target, true))),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(io_error(e, "no se pudo guardar", &target)),
            }
        }
    }

    /// Ruta relativa número `n`: con `{counter}` avanza el contador y si no agrega `-n`.
    fn candidate(&self, file: &FileEntry, n: u64) -> Result<PathBuf> {
        let counted = template::uses_counter(&self.options.template);
        let ctx = TemplateContext {
            model: self.model.clone(),
            session: self.options.session.clone(),
            counter: self.counter + if counted { n } else { 0 },
        };
        let path = template::render(&self.options.template, file, &ctx)?;
        Ok(if counted { path } else { with_suffix(&path, n) })
    }

    /// Primera candidata libre o con el mismo contenido. Con `Rename` nunca devuelve `Other`.
    fn resolve(
        &self,
        file: &FileEntry,
        policy: Conflict,
        start: u64,
        content: &Content,
        tick: &mut dyn FnMut() -> bool,
    ) -> Result<(u64, Slot)> {
        if policy != Conflict::Rename {
            let target = self.options.destination.join(self.candidate(file, 0)?);
            return Ok((0, classify(&target, content, tick)?));
        }
        for n in start..start + MAX_CANDIDATES {
            let relative = self.candidate(file, n)?;
            match classify(&self.options.destination.join(&relative), content, tick)? {
                Slot::Other => continue,
                // Mantiene la misma ruta relativa en ambos lados: si en el respaldo ese nombre es
                // de otra foto, se busca uno que sirva para los dos.
                Slot::Free => {
                    if let Some(root) = &self.options.backup {
                        match classify(&root.join(&relative), content, tick) {
                            Ok(Slot::Other) => continue,
                            Err(Error::Cancelled) => return Err(Error::Cancelled),
                            // Un respaldo averiado no debe impedir la copia principal; el
                            // problema se informa al escribirlo.
                            Ok(_) | Err(_) => {}
                        }
                    }
                    return Ok((n, Slot::Free));
                }
                Slot::Same => return Ok((n, Slot::Same)),
            }
        }
        Err(too_many(&self.options.destination))
    }

    fn already_downloaded(&mut self, file: &FileEntry, first: &Path) -> Option<PathBuf> {
        if !self.options.skip_downloaded {
            return None;
        }
        let found = match self.history.as_ref()?.find(&self.camera, file) {
            Ok(found) => found?,
            Err(e) => {
                self.warn(format!(
                    "{}: no se pudo consultar el historial: {e}",
                    file.id.name
                ));
                return None;
            }
        };
        if let Some(backup) = &self.options.backup {
            // El historial solo conoce la copia principal; sin respaldo hay que completarlo.
            let relative = found
                .strip_prefix(&self.options.destination)
                .unwrap_or(first);
            let len = fs::metadata(&found).ok()?.len();
            let copied =
                fs::metadata(backup.join(relative)).is_ok_and(|m| m.is_file() && m.len() == len);
            if !copied {
                return None;
            }
        }
        Some(found)
    }

    /// Con la política «omitir», evita bajar lo que ya se sabe que no se va a escribir.
    fn skip_without_download(&self, file: &FileEntry, relative: &Path) -> Result<Option<String>> {
        let target = self.options.destination.join(relative);
        let existing = match fs::symlink_metadata(&target) {
            Ok(existing) => existing,
            Err(e) if missing(&e) => return Ok(None),
            Err(e) => return Err(io_error(e, "no se pudo consultar", &target)),
        };
        if size_known(file.size) && existing.is_file() && existing.len() != file.size {
            return Ok(Some(format!(
                "ya existe un archivo distinto en {} (otro tamaño); la foto sigue solo en la cámara",
                target.display()
            )));
        }
        let backup_done = self
            .options
            .backup
            .as_ref()
            .is_none_or(|b| b.join(relative).symlink_metadata().is_ok());
        if self.options.delete_after || !backup_done {
            // Hace falta el contenido para compararlo.
            return Ok(None);
        }
        Ok(Some(format!("ya existe {}", target.display())))
    }

    #[allow(clippy::too_many_arguments)]
    fn delete_from_camera(
        &mut self,
        backend: &mut dyn CameraBackend,
        file: &FileEntry,
        copies: &[PathBuf],
        len: u64,
        durable: bool,
        size_confirmed: bool,
        hook_ok: bool,
    ) -> bool {
        let requested = 1 + usize::from(self.options.backup.is_some());
        let doubt = if !size_confirmed {
            Some("la cámara no informó un tamaño fiable")
        } else if !hook_ok {
            Some("falló el programa externo")
        } else if !durable || copies.len() != requested {
            Some("no se pudieron confirmar todas las copias")
        } else if !distinct_files(copies, len) {
            Some("alguna copia cambió o ya no está")
        } else {
            None
        };
        if let Some(doubt) = doubt {
            self.warn(format!(
                "{}: no se borró de la cámara: {doubt}",
                file.id.name
            ));
            return false;
        }
        match backend.delete(&file.id) {
            Ok(()) => true,
            Err(e) => {
                self.warn(format!("{}: no se borró de la cámara: {e}", file.id.name));
                false
            }
        }
    }

    fn run_hook(&mut self, path: &Path, tick: &mut dyn FnMut() -> bool) -> bool {
        let Some([program, args @ ..]) = self.options.hook.as_deref() else {
            return true;
        };
        if program.trim().is_empty() {
            return true;
        }
        let result = run_program(program, args, path, self.hook_timeout, tick);
        if let Err(reason) = &result {
            self.warn(format!(
                "{}: el programa «{program}» {reason}",
                path.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
        result.is_ok()
    }

    /// Según el historial, en esa ruta está la copia de otra foto.
    fn holds_other(&mut self, target: &Path, file: &FileEntry) -> bool {
        let Some(history) = &self.history else {
            return false;
        };
        if target.symlink_metadata().is_err() {
            return false;
        }
        history
            .holds_other(target, &self.camera, file)
            .unwrap_or_else(|e| {
                self.warn(format!(
                    "{}: no se pudo consultar el historial: {e}",
                    file.id.name
                ));
                // Ante la duda no se pisa nada.
                true
            })
    }

    fn warn(&mut self, message: String) {
        tracing::warn!("{message}");
        self.warnings.push(message);
    }

    /// Quita temporales de una ejecución anterior que terminó de golpe.
    fn sweep(&mut self, dir: &Path) {
        if !self.swept.insert(dir.to_path_buf()) {
            return;
        }
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            if is_abandoned(&entry) {
                tracing::info!("se borra el temporal abandonado {}", entry.path().display());
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// Expande `~` y `~/…`. Otras formas (`~usuario`) se rechazan para no crear carpetas literales.
pub fn expand_home(path: &Path) -> Result<PathBuf> {
    let mut parts = path.components();
    match parts.next() {
        Some(Component::Normal(first)) if first.as_bytes().starts_with(b"~") => {
            if first != "~" {
                return Err(Error::InvalidPath(format!(
                    "«{}»: usa ~/ para tu carpeta personal, o ./~… si el nombre empieza así",
                    path.display()
                )));
            }
            let home = directories::BaseDirs::new().ok_or_else(|| {
                Error::InvalidPath("no se pudo determinar la carpeta personal".into())
            })?;
            Ok(home.home_dir().join(parts.as_path()))
        }
        _ => Ok(path.to_path_buf()),
    }
}

fn resolve_root(path: &Path, what: &str) -> Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(Error::InvalidPath(format!("falta indicar {what}")));
    }
    Ok(std::path::absolute(expand_home(path)?)?)
}

fn prepare_root(root: &Path) -> Result<()> {
    fs::create_dir_all(root).map_err(|e| io_error(e, "no se pudo crear", root))?;
    let probe = root.join(part_name());
    File::create_new(&probe).map_err(|e| io_error(e, "no se puede escribir en", root))?;
    fs::remove_file(&probe).map_err(|e| io_error(e, "no se puede escribir en", root))
}

fn skipped(reason: String) -> (FileOutcome, bool) {
    (FileOutcome::Skipped { reason }, false)
}

fn too_many(path: &Path) -> Error {
    Error::InvalidPath(format!(
        "hay demasiados archivos con el mismo nombre en «{}»",
        path.display()
    ))
}

fn identity(file: &FileEntry) -> Identity {
    (file.id.clone(), file.size, file.modified)
}

fn claim_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

fn with_suffix(path: &Path, n: u64) -> PathBuf {
    if n == 0 {
        return path.to_path_buf();
    }
    let mut name = path.file_stem().unwrap_or_default().to_os_string();
    name.push(format!("-{n}"));
    if let Some(ext) = path.extension() {
        name.push(".");
        name.push(ext);
    }
    path.with_file_name(name)
}

fn missing(e: &io::Error) -> bool {
    e.kind() == ErrorKind::NotFound
}

fn disk_full(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::StorageFull | ErrorKind::QuotaExceeded)
}

fn stops_batch(e: &Error) -> bool {
    match e {
        Error::Cancelled | Error::Disconnected | Error::NoCamera => true,
        Error::Io(io) => disk_full(io),
        _ => false,
    }
}

/// Agrega la ruta y una causa en español, conservando el `kind`.
fn io_error(e: io::Error, what: &str, path: &Path) -> Error {
    let reason = match e.kind() {
        ErrorKind::StorageFull => "no queda espacio en el disco".to_string(),
        ErrorKind::QuotaExceeded => "se superó la cuota de disco".to_string(),
        ErrorKind::PermissionDenied => "permiso denegado".to_string(),
        ErrorKind::ReadOnlyFilesystem => "el disco es de solo lectura".to_string(),
        ErrorKind::NotFound => "no existe".to_string(),
        ErrorKind::AlreadyExists => "ya hay un archivo con ese nombre".to_string(),
        ErrorKind::NotADirectory => "una de las carpetas de la ruta es un archivo".to_string(),
        ErrorKind::IsADirectory => "ya hay una carpeta con ese nombre".to_string(),
        ErrorKind::FileTooLarge => {
            "el archivo supera el máximo del sistema de archivos (4 GiB en FAT32)".to_string()
        }
        _ => e.to_string(),
    };
    Error::Io(io::Error::new(
        e.kind(),
        format!("{what} «{}»: {reason}", path.display()),
    ))
}

// ---------------------------------------------------------------- transferencia

fn size_known(size: u64) -> bool {
    size != 0 && size != PTP_SIZE_OVERFLOW
}

fn download_to(
    backend: &mut dyn CameraBackend,
    file: &FileEntry,
    part: &Path,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<()> {
    let mut cancelled = false;
    let result = backend.download(&file.id, part, &mut |done, total| {
        cancelled = cancelled || !progress(done, total);
        !cancelled
    });
    if cancelled {
        return Err(Error::Cancelled);
    }
    result.map_err(|e| match e {
        Error::Io(io) => io_error(io, "no se pudo escribir", part),
        // libgphoto2 informa el disco lleno como un error genérico.
        Error::Camera(_) if is_full(part) => io_error(
            io::Error::from(ErrorKind::StorageFull),
            "no se pudo escribir",
            part,
        ),
        e => e,
    })
}

/// Prueba si queda sitio agrandando el temporal, que de todos modos se va a borrar.
fn is_full(part: &Path) -> bool {
    File::options()
        .append(true)
        .create(true)
        .open(part)
        .and_then(|mut f| {
            f.write_all(&vec![0x5a; BUFFER])?;
            f.sync_all()
        })
        .is_err_and(|e| disk_full(&e))
}

/// `Ok(true)` si el tamaño coincide exactamente con el que informa la cámara; `Ok(false)` si la
/// cámara no lo sabe. Un tamaño distinto es una descarga incompleta.
fn check_size(backend: &mut dyn CameraBackend, file: &FileEntry, written: u64) -> Result<bool> {
    if written == 0 {
        return Err(Error::Verification(
            "la cámara entregó un archivo vacío".into(),
        ));
    }
    if size_known(file.size) && file.size == written {
        return Ok(true);
    }
    // El listado puede estar desactualizado, por ejemplo con una foto recién tomada.
    let fresh = match backend.file_entry(&file.id) {
        Ok(entry) => entry.size,
        Err(Error::Disconnected) => return Err(Error::Disconnected),
        Err(_) => file.size,
    };
    if size_known(fresh) && fresh == written {
        return Ok(true);
    }
    if plausible_size(fresh, written) {
        return Ok(false);
    }
    Err(Error::Verification(format!(
        "se recibieron {written} bytes y la cámara informa {fresh}"
    )))
}

/// El tamaño informado no confirma lo recibido, pero tampoco lo contradice.
fn plausible_size(reported: u64, written: u64) -> bool {
    match reported {
        0 => true,
        PTP_SIZE_OVERFLOW => written >= PTP_SIZE_OVERFLOW,
        // Tamaño real recortado a 32 bits.
        low => written > PTP_SIZE_OVERFLOW && written & PTP_SIZE_OVERFLOW == low,
    }
}

// ---------------------------------------------------------------- contenido

struct Content {
    hash: Digest,
    len: u64,
    /// Compara contra el disco y no contra la caché: de esto depende un borrado.
    strict: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Slot {
    Free,
    Same,
    Other,
}

fn classify(path: &Path, content: &Content, tick: &mut dyn FnMut() -> bool) -> Result<Slot> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if missing(&e) => return Ok(Slot::Free),
        Err(e) => return Err(io_error(e, "no se pudo consultar", path)),
    };
    // Un enlace simbólico no cuenta como copia: su contenido vive en otro sitio.
    if !meta.is_file() || meta.len() != content.len {
        return Ok(Slot::Other);
    }
    if content.strict {
        drop_cache(path).map_err(|e| io_error(e, "no se pudo leer", path))?;
    }
    Ok(match hash_file(path, tick) {
        Ok(hash) if hash == content.hash => Slot::Same,
        Ok(_) => Slot::Other,
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        // Si no se puede leer no se puede afirmar que sea la misma foto.
        Err(_) => Slot::Other,
    })
}

/// Lee `source` por bloques; `tick` devuelve `false` para cancelar.
fn read_blocks(
    source: &Path,
    tick: &mut dyn FnMut() -> bool,
    sink: &mut dyn FnMut(&[u8]) -> Result<()>,
) -> Result<Digest> {
    let failed = |e| io_error(e, "no se pudo leer", source);
    let mut file = File::open(source).map_err(failed)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0; BUFFER];
    loop {
        if !tick() {
            return Err(Error::Cancelled);
        }
        match file.read(&mut buffer) {
            Ok(0) => return Ok(hasher.finalize()),
            Ok(n) => {
                hasher.update(&buffer[..n]);
                sink(&buffer[..n])?;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(failed(e)),
        }
    }
}

fn hash_file(path: &Path, tick: &mut dyn FnMut() -> bool) -> Result<Digest> {
    read_blocks(path, tick, &mut |_| Ok(()))
}

fn copy_file(
    source: &Path,
    dest: &Path,
    content: &Content,
    tick: &mut dyn FnMut() -> bool,
) -> Result<()> {
    let failed = |e| io_error(e, "no se pudo escribir", dest);
    let mut out = File::create_new(dest).map_err(failed)?;
    let hash = read_blocks(source, tick, &mut |block| {
        out.write_all(block).map_err(failed)
    })?;
    if hash != content.hash {
        return Err(Error::Verification(format!(
            "«{}» cambió mientras se copiaba",
            source.display()
        )));
    }
    Ok(())
}

/// Fija la fecha de la cámara y lleva el contenido al disco.
fn seal(path: &Path, file: &FileEntry) -> Result<()> {
    let failed = |e| io_error(e, "no se pudo escribir", path);
    let out = File::options().write(true).open(path).map_err(failed)?;
    if let Some(naive) = file.modified {
        // En el salto del horario de verano una hora local puede no existir.
        let time = Local
            .from_local_datetime(&naive)
            .earliest()
            .map_or_else(|| naive.and_utc().into(), SystemTime::from);
        if let Err(e) = out.set_modified(time) {
            tracing::warn!("no se pudo fijar la fecha de {}: {e}", path.display());
        }
    }
    out.sync_all().map_err(failed)
}

fn verify_copy(path: &Path, hash: &Digest, len: u64, tick: &mut dyn FnMut() -> bool) -> Result<()> {
    drop_cache(path).map_err(|e| io_error(e, "no se pudo releer", path))?;
    let actual = fs::metadata(path)
        .map_err(|e| io_error(e, "no se pudo releer", path))?
        .len();
    if actual != len || hash_file(path, tick)? != *hash {
        return Err(Error::Verification(format!(
            "lo escrito en «{}» no coincide con lo recibido; revisa el disco",
            path.parent().unwrap_or(path).display()
        )));
    }
    Ok(())
}

mod sys {
    pub const POSIX_FADV_DONTNEED: i32 = 4;
    pub const SIGKILL: i32 = 9;
    unsafe extern "C" {
        #[cfg_attr(target_env = "gnu", link_name = "posix_fadvise64")]
        pub fn posix_fadvise(fd: i32, offset: i64, len: i64, advice: i32) -> i32;
        pub fn kill(pid: i32, signal: i32) -> i32;
    }
}

/// Descarta la caché de páginas para que la relectura venga del disco y no de la memoria.
fn drop_cache(path: &Path) -> io::Result<()> {
    let file = File::open(path)?;
    file.sync_all()?;
    // SAFETY: el descriptor es válido durante la llamada, que solo es una sugerencia al kernel.
    let _ = unsafe { sys::posix_fadvise(file.as_raw_fd(), 0, 0, sys::POSIX_FADV_DONTNEED) };
    Ok(())
}

// ---------------------------------------------------------------- publicación

/// Temporal oculto; al soltarse se borra junto con las carpetas nuevas que quedaron vacías.
struct Part {
    path: PathBuf,
    dirs: Vec<PathBuf>,
}
impl Part {
    /// Prepara la carpeta y elige un nombre único; no crea el archivo.
    fn create(root: &Path, relative_dir: &Path) -> Result<Self> {
        Ok(Self {
            dirs: ensure_dir(root, relative_dir)?,
            path: root.join(relative_dir).join(part_name()),
        })
    }
    fn keep_dirs(&mut self, dirs: Vec<PathBuf>) {
        self.dirs.extend(dirs);
    }
}
impl Drop for Part {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_file(&self.path)
            && !missing(&e)
        {
            tracing::warn!("no se pudo borrar {}: {e}", self.path.display());
        }
        for dir in self.dirs.iter().rev() {
            // Falla sin efecto si la carpeta tiene contenido.
            let _ = fs::remove_dir(dir);
        }
    }
}

fn part_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "{PART_PREFIX}{}-{}-{nanos}{PART_SUFFIX}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn is_abandoned(entry: &fs::DirEntry) -> bool {
    let name = entry.file_name();
    let Some(fields) = name
        .to_str()
        .and_then(|n| n.strip_prefix(PART_PREFIX))
        .and_then(|n| n.strip_suffix(PART_SUFFIX))
    else {
        return false;
    };
    let fields: Vec<&str> = fields.split('-').collect();
    let numeric = |s: &&str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if fields.len() != 3 || !fields.iter().all(numeric) {
        return false;
    }
    let Ok(meta) = entry.metadata() else {
        return false;
    };
    // ctime y no mtime: a mtime se le pone la fecha de la foto.
    let changed = UNIX_EPOCH + Duration::from_secs(meta.ctime().max(0) as u64);
    let old = changed.elapsed().is_ok_and(|age| age > STALE_PART);
    meta.is_file() && old && !Path::new("/proc").join(fields[0]).exists()
}

/// Crea las carpetas que falten bajo `root` y devuelve las nuevas.
fn ensure_dir(root: &Path, relative: &Path) -> Result<Vec<PathBuf>> {
    let mut path = root.to_path_buf();
    let mut created = Vec::new();
    for component in relative.components() {
        path.push(component);
        match fs::create_dir(&path) {
            Ok(()) => {
                sync_dir(&path);
                created.push(path.clone());
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists && path.is_dir() => {}
            Err(e) => {
                for dir in created.iter().rev() {
                    let _ = fs::remove_dir(dir);
                }
                return Err(io_error(e, "no se pudo crear la carpeta", &path));
            }
        }
    }
    Ok(created)
}

/// Hace duradera la entrada de `path` en su carpeta.
fn sync_dir(path: &Path) -> bool {
    let Some(dir) = path.parent() else {
        return true;
    };
    match File::open(dir).and_then(|d| d.sync_all()) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("no se pudo sincronizar {}: {e}", dir.display());
            false
        }
    }
}

/// Publica sin pisar nunca: `AlreadyExists` si `target` existe.
fn publish(part: &Path, target: &Path) -> io::Result<()> {
    publish_with(part, target, |from, to| fs::hard_link(from, to))
}

fn publish_with(
    part: &Path,
    target: &Path,
    link: impl Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    match link(part, target) {
        Ok(()) => {
            // El temporal sobrante es otro nombre del mismo archivo; `Part` reintenta borrarlo.
            let _ = fs::remove_file(part);
            return Ok(());
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return Err(e),
        Err(e) => tracing::debug!("sin enlaces duros en {}: {e}", target.display()),
    }
    // FAT y exFAT no tienen enlaces duros: O_EXCL reserva el nombre y `rename` pisa solo nuestra
    // reserva vacía.
    File::create_new(target)?;
    let still_empty = || fs::symlink_metadata(target).is_ok_and(|m| m.is_file() && m.len() == 0);
    if !still_empty() {
        return Err(ErrorKind::AlreadyExists.into());
    }
    fs::rename(part, target).inspect_err(|_| {
        if still_empty() {
            let _ = fs::remove_file(target);
        }
    })
}

fn replace(part: &Path, target: &Path) -> io::Result<()> {
    if fs::symlink_metadata(target).is_ok_and(|m| m.is_dir()) {
        return Err(ErrorKind::IsADirectory.into());
    }
    fs::rename(part, target)
}

/// Todas las copias siguen ahí, completas, y son archivos físicos diferentes.
fn distinct_files(copies: &[PathBuf], len: u64) -> bool {
    let mut seen = HashSet::new();
    copies.iter().all(|path| {
        fs::symlink_metadata(path)
            .is_ok_and(|m| m.is_file() && m.len() == len && seen.insert((m.dev(), m.ino())))
    })
}

// ---------------------------------------------------------------- programa externo

fn run_program(
    program: &str,
    args: &[String],
    path: &Path,
    timeout: Duration,
    tick: &mut dyn FnMut() -> bool,
) -> std::result::Result<(), String> {
    let program = expand_home(Path::new(program)).map_err(|e| format!("no se ejecutó: {e}"))?;
    let mut child = std::process::Command::new(program)
        .args(args)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Grupo propio para poder terminar también a sus hijos.
        .process_group(0)
        .spawn()
        .map_err(|e| match e.kind() {
            ErrorKind::NotFound => "no existe".to_string(),
            ErrorKind::PermissionDenied => "no se puede ejecutar: permiso denegado".to_string(),
            _ => format!("no se pudo iniciar: {e}"),
        })?;
    let deadline = Instant::now() + timeout;
    let reason = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(match status.code() {
                    Some(code) => format!("terminó con el código {code}"),
                    None => "fue interrumpido por una señal".into(),
                });
            }
            Ok(None) => {}
            Err(e) => break format!("no se pudo supervisar: {e}"),
        }
        if Instant::now() >= deadline {
            break format!("superó el límite de {} s y se detuvo", timeout.as_secs());
        }
        if !tick() {
            break "se detuvo al cancelar".into();
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if let Ok(group) = i32::try_from(child.id()) {
        // SAFETY: señal a un grupo creado aquí; el hijo aún no se recogió, así que su id sigue
        // siendo suyo.
        unsafe { sys::kill(-group, sys::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_links(_: &Path, _: &Path) -> io::Result<()> {
        Err(ErrorKind::PermissionDenied.into())
    }

    #[test]
    fn publica_sin_enlaces_duros() {
        let dir = tempfile::tempdir().unwrap();
        let (part, target) = (dir.path().join("p"), dir.path().join("t"));
        fs::write(&part, "nuevo").unwrap();
        publish_with(&part, &target, no_links).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"nuevo");
        assert!(!part.exists());
    }

    #[test]
    fn sin_enlaces_duros_tampoco_pisa() {
        let dir = tempfile::tempdir().unwrap();
        let (part, target) = (dir.path().join("p"), dir.path().join("t"));
        fs::write(&part, "nuevo").unwrap();
        for existing in ["", "previo"] {
            fs::write(&target, existing).unwrap();
            let e = publish_with(&part, &target, no_links).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::AlreadyExists);
            assert_eq!(fs::read(&target).unwrap(), existing.as_bytes());
            assert!(part.exists());
        }
    }

    #[test]
    fn si_falla_el_rename_no_queda_la_reserva() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("t");
        assert!(publish_with(&dir.path().join("no-existe"), &target, no_links).is_err());
        assert!(!target.exists());
    }

    #[test]
    fn solo_borra_temporales_propios_y_abandonados() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            ".canondox-999999999-0-1.part",
            ".canondox-a-0-1.part",
            "x.part",
        ] {
            fs::write(dir.path().join(name), "x").unwrap();
        }
        // Recién creados: ninguno cumple la antigüedad mínima.
        for entry in fs::read_dir(dir.path()).unwrap().flatten() {
            assert!(!is_abandoned(&entry));
        }
    }

    #[test]
    fn la_verificacion_detecta_un_byte_cambiado() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p");
        fs::write(&path, "contenido").unwrap();
        let hash = hash_file(&path, &mut || true).unwrap();
        verify_copy(&path, &hash, 9, &mut || true).unwrap();
        fs::write(&path, "contenidO").unwrap();
        assert!(matches!(
            verify_copy(&path, &hash, 9, &mut || true),
            Err(Error::Verification(_))
        ));
    }

    #[test]
    fn tamanos_de_32_bits() {
        const GIB: u64 = 1 << 30;
        assert!(plausible_size(0, 10));
        assert!(plausible_size(u32::MAX.into(), 5 * GIB));
        assert!(!plausible_size(u32::MAX.into(), 3 * GIB));
        assert!(plausible_size(GIB + 7, 5 * GIB + 7));
        assert!(!plausible_size(GIB + 7, 5 * GIB));
        assert!(!plausible_size(100, 99));
    }

    #[test]
    fn sufijos() {
        assert_eq!(
            with_suffix(Path::new("a/b.c.JPG"), 2),
            Path::new("a/b.c-2.JPG")
        );
        assert_eq!(with_suffix(Path::new("b"), 1), Path::new("b-1"));
    }
}
