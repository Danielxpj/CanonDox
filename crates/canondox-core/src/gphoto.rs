//! Backend real sobre libgphoto2.
use crate::{
    CameraBackend, CameraDescriptor, CameraInfo, CameraSignal, Capabilities, ConfigNode,
    ConfigValue, Error, FileEntry, FileId, FileKind, Result, StorageInfo, backend::Progress,
};
use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use gphoto2::libgphoto2_sys as sys;
use std::{
    collections::HashSet,
    ffi::CStr,
    fs::{self, File, OpenOptions},
    io::{Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::Duration,
};

mod config;
mod ffi;
mod sysfs;

use ffi::{Failure, RawEvent};
use sysfs::UsbAddress;

const CANON_VENDOR: i32 = 0x04a9;
/// Archivos por lote al recorrer la tarjeta.
const BATCH: usize = 64;
/// El mismo bloque que usa el software de Canon; las EOS R fallan con bloques mayores.
const CHUNK: usize = 1024 * 1024;

/// Cámaras PTP detectadas. Si no hay ninguna pero sí una Canon en modo iPhone, `Error::IphoneMode`.
pub fn detect() -> Result<Vec<CameraDescriptor>> {
    let found = ffi::autodetect()?.map_err(|f| interpret(&f, "detectar cámaras", true))?;
    let iphone = sysfs::iphone_mode_cameras(Path::new(sysfs::USB_DEVICES));
    let cameras = usable(found, &iphone);
    if cameras.is_empty() && !iphone.is_empty() {
        return Err(Error::IphoneMode);
    }
    Ok(cameras)
}

/// Descarta discos montados y puertos SCSI, que libgphoto2 también lista, y lo que esté en modo
/// iPhone: comparte identificador USB con el modelo real, pero no responde a PTP.
fn usable(found: Vec<(String, String)>, iphone: &[UsbAddress]) -> Vec<CameraDescriptor> {
    found
        .into_iter()
        .filter(|(_, port)| port.starts_with("usb:"))
        .filter(|(_, port)| UsbAddress::from_port(port).is_none_or(|a| !iphone.contains(&a)))
        .map(|(model, port)| CameraDescriptor { model, port })
        .collect()
}

/// Abre la indicada, o la primera detectada.
pub fn open(camera: Option<&CameraDescriptor>) -> Result<Box<dyn CameraBackend>> {
    let target = match camera {
        Some(wanted) if !wanted.port.starts_with("usb:") => wanted.clone(),
        wanted => choose(detect()?, wanted).ok_or(Error::NoCamera)?,
    };
    let camera = ffi::Camera::open(&target.model, &target.port)?.map_err(|failure| {
        if failure.code == sys::GP_ERROR_IO_USB_FIND || failure.code == sys::GP_ERROR_UNKNOWN_PORT {
            Error::NoCamera
        } else {
            interpret(&failure, "abrir la cámara", true)
        }
    })?;
    Ok(Box::new(GphotoCamera::new(camera, target)?))
}

/// El número de dispositivo cambia al reconectar el cable, así que un descriptor antiguo vale
/// para la misma cámara en otro puerto.
fn choose(
    found: Vec<CameraDescriptor>,
    wanted: Option<&CameraDescriptor>,
) -> Option<CameraDescriptor> {
    let Some(wanted) = wanted else {
        return found.into_iter().next();
    };
    found
        .iter()
        .find(|c| *c == wanted)
        .or_else(|| found.iter().find(|c| c.model == wanted.model))
        .cloned()
}

/// Convierte un código de libgphoto2. `action` completa «la cámara no admite: ...».
fn interpret(failure: &Failure, action: &str, usb: bool) -> Error {
    let text = match failure.code {
        sys::GP_ERROR_IO_USB_CLAIM | sys::GP_ERROR_IO_LOCK => return Error::Busy,
        sys::GP_ERROR_MODEL_NOT_FOUND => return Error::NoCamera,
        sys::GP_ERROR_NOT_SUPPORTED => return Error::Unsupported(action.to_owned()),
        sys::GP_ERROR_CANCEL => return Error::Cancelled,
        sys::GP_ERROR_IO
        | sys::GP_ERROR_TIMEOUT
        | sys::GP_ERROR_IO_INIT
        | sys::GP_ERROR_IO_READ
        | sys::GP_ERROR_IO_WRITE
        | sys::GP_ERROR_IO_UPDATE
        | sys::GP_ERROR_IO_USB_CLEAR_HALT
        | sys::GP_ERROR_IO_USB_FIND
            if usb =>
        {
            return Error::Disconnected;
        }
        sys::GP_ERROR_CAMERA_BUSY => "la cámara está ocupada; inténtalo de nuevo".to_owned(),
        sys::GP_ERROR_FILE_NOT_FOUND => "el archivo no existe en la cámara".to_owned(),
        sys::GP_ERROR_DIRECTORY_NOT_FOUND => "la carpeta no existe en la cámara".to_owned(),
        sys::GP_ERROR_FILE_EXISTS => "ya existe un archivo con ese nombre en la cámara".to_owned(),
        sys::GP_ERROR_DIRECTORY_EXISTS => {
            "ya existe una carpeta con ese nombre en la cámara".to_owned()
        }
        sys::GP_ERROR_NO_SPACE => "no queda espacio en la tarjeta".to_owned(),
        sys::GP_ERROR_NO_MEMORY => "no hay memoria suficiente".to_owned(),
        sys::GP_ERROR_CORRUPTED_DATA => "la cámara envió datos dañados".to_owned(),
        sys::GP_ERROR_BAD_PARAMETERS => "la cámara rechazó los parámetros".to_owned(),
        code => format!("falló la operación (código {code})"),
    };
    let detail = failure.detail.trim();
    let message = if detail.is_empty() {
        format!("{action}: {text}")
    } else {
        format!("{action}: {text} ({detail})")
    };
    // Es el «Device Busy» de PTP (enfocando, escribiendo en la tarjeta), no otro programa.
    if failure.code == sys::GP_ERROR_CAMERA_BUSY {
        Error::CameraBusy(message)
    } else {
        Error::Camera(message)
    }
}

fn node_path(port: &str) -> Option<PathBuf> {
    let address = UsbAddress::from_port(port)?;
    Some(PathBuf::from(format!(
        "/dev/bus/usb/{:03}/{:03}",
        address.bus, address.device
    )))
}

struct GphotoCamera {
    camera: ffi::Camera,
    descriptor: CameraDescriptor,
    canon: bool,
    usb: bool,
    /// Nodo del dispositivo; desaparece al desconectar el cable.
    device_node: Option<PathBuf>,
    /// Archivos conocidos por un evento o captura (ver `camera_time`).
    announced: HashSet<FileId>,
}

impl GphotoCamera {
    fn new(camera: ffi::Camera, descriptor: CameraDescriptor) -> Result<Self> {
        let usb = descriptor.port.starts_with("usb:");
        let abilities = camera
            .abilities()
            .map_err(|f| interpret(&f, "leer las capacidades", usb))?;
        Ok(Self {
            canon: abilities.usb_vendor == CANON_VENDOR,
            usb,
            device_node: node_path(&descriptor.port).filter(|p| p.exists()),
            announced: HashSet::new(),
            camera,
            descriptor,
        })
    }

    fn error(&self, failure: &Failure, action: &str) -> Error {
        // ptp2 suele devolver un error genérico cuando el cable ya no está.
        if failure.code != sys::GP_ERROR_CANCEL
            && self.device_node.as_ref().is_some_and(|p| !p.exists())
        {
            return Error::Disconnected;
        }
        interpret(failure, action, self.usb)
    }

    fn check<T>(&self, result: std::result::Result<T, Failure>, action: &str) -> Result<T> {
        result.map_err(|f| self.error(&f, action))
    }

    fn call(
        &self,
        action: &str,
        call: impl FnOnce(*mut sys::Camera, *mut sys::GPContext) -> i32,
    ) -> Result<()> {
        let camera = self.camera.as_ptr();
        self.check(self.camera.context.call(|c| call(camera, c)), action)
            .map(|_| ())
    }

    fn capabilities(&self) -> Result<Capabilities> {
        use sys::{
            CameraFileOperation as FileOp, CameraFolderOperation as FolderOp, CameraOperation as Op,
        };
        let a = self.check(self.camera.abilities(), "leer las capacidades")?;
        let op = |flag: Op| a.operations.0 & flag.0 != 0;
        let folder = |flag: FolderOp| a.folder_operations.0 & flag.0 != 0;
        Ok(Capabilities {
            capture_image: op(Op::GP_OPERATION_CAPTURE_IMAGE),
            trigger_capture: op(Op::GP_OPERATION_TRIGGER_CAPTURE),
            live_view: op(Op::GP_OPERATION_CAPTURE_PREVIEW),
            config: op(Op::GP_OPERATION_CONFIG),
            delete: a.file_operations.0 & FileOp::GP_FILE_OPERATION_DELETE.0 != 0,
            upload: folder(FolderOp::GP_FOLDER_OPERATION_PUT_FILE),
            make_dir: folder(FolderOp::GP_FOLDER_OPERATION_MAKE_DIR),
            remove_dir: folder(FolderOp::GP_FOLDER_OPERATION_REMOVE_DIR),
        })
    }

    /// Primer ajuste de `names` con valor. Que falte es normal: depende del modelo y del dial.
    fn first_setting(&self, names: &[&CStr]) -> Result<Option<String>> {
        for name in names {
            match self.camera.single_config(name) {
                Ok(widget) => {
                    if let Some(value) = config::display_value(widget.as_ref()) {
                        return Ok(Some(value));
                    }
                }
                Err(failure) => {
                    if let Error::Disconnected = self.error(&failure, "leer los ajustes") {
                        return Err(Error::Disconnected);
                    }
                }
            }
        }
        Ok(None)
    }

    fn names(&self, folder: &str, folders: bool) -> Result<Vec<String>> {
        let path = ffi::c_string(folder)?;
        let list = self.check(ffi::List::new(&self.camera.context), "listar archivos")?;
        // SAFETY: punteros válidos durante la llamada.
        self.call("listar archivos", |camera, c| unsafe {
            if folders {
                sys::gp_camera_folder_list_folders(camera, path.as_ptr(), list.as_ptr(), c)
            } else {
                sys::gp_camera_folder_list_files(camera, path.as_ptr(), list.as_ptr(), c)
            }
        })?;
        Ok(list.names())
    }

    fn entry(&self, id: &FileId, info: &sys::CameraFileInfo) -> FileEntry {
        use sys::CameraFileInfoFields as Field;
        let file = &info.file;
        let has = |field: Field| file.fields.0 & field.0 != 0;
        let dimension = |field, value: u32| (has(field) && value > 0).then_some(value);
        let raw_clock = self.canon
            && id.folder != "/"
            && !has(Field::GP_FILE_INFO_WIDTH)
            && !self.announced.contains(id);
        FileEntry {
            kind: FileKind::from_name(&id.name),
            size: if has(Field::GP_FILE_INFO_SIZE) {
                file.size
            } else {
                0
            },
            modified: has(Field::GP_FILE_INFO_MTIME)
                .then(|| camera_time(file.mtime, raw_clock))
                .flatten(),
            width: dimension(Field::GP_FILE_INFO_WIDTH, file.width),
            height: dimension(Field::GP_FILE_INFO_HEIGHT, file.height),
            id: id.clone(),
        }
    }

    fn info_of(&self, id: &FileId) -> Result<FileEntry> {
        let (folder, name) = (ffi::c_string(&id.folder)?, ffi::c_string(&id.name)?);
        let info = self.check(
            self.camera.file_info(&folder, &name),
            "leer los datos del archivo",
        )?;
        Ok(self.entry(id, &info))
    }

    /// Descarga en memoria una parte pequeña (miniatura o EXIF).
    fn small_file(&self, id: &FileId, kind: sys::CameraFileType, action: &str) -> Result<Vec<u8>> {
        let (folder, name) = (ffi::c_string(&id.folder)?, ffi::c_string(&id.name)?);
        let context = &self.camera.context;
        let file = self.check(ffi::CameraFile::in_memory(context), action)?;
        // SAFETY: punteros válidos durante la llamada.
        self.call(action, |camera, c| unsafe {
            sys::gp_camera_file_get(
                camera,
                folder.as_ptr(),
                name.as_ptr(),
                kind,
                file.as_ptr(),
                c,
            )
        })?;
        let data = self.check(file.bytes(context), action)?;
        if data.is_empty() {
            return Err(Error::Unsupported(action.to_owned()));
        }
        Ok(data)
    }

    fn download_into(&self, id: &FileId, file: &mut File, progress: Progress<'_>) -> Result<()> {
        let (folder, name) = (ffi::c_string(&id.folder)?, ffi::c_string(&id.name)?);
        let size = match self.info_of(id) {
            Ok(entry) => entry.size,
            Err(Error::Disconnected) => return Err(Error::Disconnected),
            Err(_) => 0,
        };
        // PTP clásico informa tamaños de 32 bits: el máximo significa «4 GiB o más».
        let known = size > 0 && size != u64::from(u32::MAX);
        if !progress(0, size) {
            return Err(Error::Cancelled);
        }

        // Leer por bloques permite cancelar entre transacciones, sin abortar un envío a medias
        // que deje a la cámara sin responder. Lo que está en "/" son capturas en RAM, que
        // libgphoto2 solo entrega completas.
        if known && size < u64::from(u32::MAX) && id.folder != "/" {
            let done = copy_chunks(
                size,
                |offset, buffer| self.camera.read_chunk(&folder, &name, offset, buffer),
                file,
                progress,
            );
            match done {
                Ok(()) => return Ok(()),
                Err(CopyError::Unavailable) => {}
                Err(CopyError::Failed(error)) => return Err(error),
                Err(CopyError::Camera(failure)) => {
                    return Err(self.error(&failure, "descargar el archivo"));
                }
            }
        }

        let context = &self.camera.context;
        let target = self.check(
            ffi::CameraFile::on_disk(context, file.try_clone()?),
            "descargar el archivo",
        )?;
        let camera = self.camera.as_ptr();
        // SAFETY: punteros válidos durante la llamada.
        let result = context.transfer(file, size, &mut *progress, |c| unsafe {
            sys::gp_camera_file_get(
                camera,
                folder.as_ptr(),
                name.as_ptr(),
                sys::CameraFileType::GP_FILE_TYPE_NORMAL,
                target.as_ptr(),
                c,
            )
        });
        let written = file.metadata()?.len();
        let complete = !known || written == size;
        let cancelled = matches!(&result, Err(f) if f.code == sys::GP_ERROR_CANCEL);
        if !cancelled && (result.is_err() || !complete) {
            // Un disco lleno llega como error USB o, peor, como éxito con el archivo corto:
            // una escritura propia revela la causa real.
            file.seek(SeekFrom::End(0))?;
            file.write_all(&[0; 64 * 1024])?;
        }
        self.check(result, "descargar el archivo")?;
        if !complete {
            return Err(incomplete(written, size));
        }
        if written != size && !progress(written, written) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    fn announced(&mut self, folder: String, name: String) -> FileId {
        let id = FileId { folder, name };
        self.announced.insert(id.clone());
        id
    }
}

fn incomplete(done: u64, size: u64) -> Error {
    Error::Camera(format!(
        "la descarga quedó incompleta: {done} de {size} bytes"
    ))
}

enum CopyError {
    /// El controlador no lee por partes; hay que pedir el archivo completo.
    Unavailable,
    Camera(Failure),
    Failed(Error),
}

fn copy_chunks(
    size: u64,
    mut read: impl FnMut(u64, &mut [u8]) -> std::result::Result<usize, Failure>,
    out: &mut impl Write,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> std::result::Result<(), CopyError> {
    let mut buffer = vec![0; CHUNK];
    let mut done = 0;
    while done < size {
        let want = usize::try_from(size - done).map_or(CHUNK, |left| left.min(CHUNK));
        let count = match read(done, &mut buffer[..want]) {
            Ok(count) => count,
            Err(failure)
                if done == 0
                    && matches!(
                        failure.code,
                        sys::GP_ERROR_NOT_SUPPORTED | sys::GP_ERROR_BAD_PARAMETERS
                    ) =>
            {
                return Err(CopyError::Unavailable);
            }
            Err(failure) => return Err(CopyError::Camera(failure)),
        };
        if count == 0 {
            return Err(CopyError::Failed(incomplete(done, size)));
        }
        out.write_all(&buffer[..count])
            .map_err(|e| CopyError::Failed(e.into()))?;
        done += count as u64;
        // Con todo escrito ya no hay nada que cancelar.
        if !progress(done, size) && done < size {
            return Err(CopyError::Failed(Error::Cancelled));
        }
    }
    Ok(())
}

/// Hora que mostraba el reloj de la cámara.
///
/// Las Canon EOS envían en sus listados los segundos de su hora local como si fuera UTC
/// (`raw_clock`), y basta leerlos como UTC. En cambio, cuando la fecha llega como texto PTP
/// (archivos recién creados, otras marcas), libgphoto2 la pasa por `mktime` con la zona del
/// equipo, y hay que deshacer esa misma conversión.
fn camera_time(seconds: i64, raw_clock: bool) -> Option<NaiveDateTime> {
    if seconds <= 0 {
        return None;
    }
    if raw_clock {
        DateTime::from_timestamp(seconds, 0).map(|t| t.naive_utc())
    } else {
        Local
            .timestamp_opt(seconds, 0)
            .earliest()
            .map(|t| t.naive_local())
    }
}

/// Deja el bloque EXIF desde su cabecera TIFF: según el controlador llega precedido por el
/// marcador APP1 de JPEG, por «Exif\0\0» o por nada.
fn strip_exif_header(data: Vec<u8>) -> Vec<u8> {
    let window = &data[..data.len().min(16)];
    let start = window
        .windows(6)
        .position(|w| w == b"Exif\0\0")
        .map_or(0, |i| i + 6);
    data[start..].to_vec()
}

fn join(folder: &str, name: &str) -> String {
    format!("{}/{name}", folder.trim_end_matches('/'))
}

/// `name` debe ser un solo componente: libgphoto2 no lo comprueba.
fn check_name(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(Error::InvalidPath(name.to_owned()));
    }
    Ok(())
}

impl CameraBackend for GphotoCamera {
    fn info(&mut self) -> Result<CameraInfo> {
        let summary = match self.camera.summary() {
            Ok(text) => text,
            Err(failure) => match self.error(&failure, "leer el resumen") {
                Error::Disconnected => return Err(Error::Disconnected),
                _ => String::new(),
            },
        };
        let mut info = CameraInfo {
            model: self.descriptor.model.clone(),
            port: self.descriptor.port.clone(),
            serial: None,
            firmware: None,
            lens: None,
            battery: None,
            summary,
            capabilities: self.capabilities()?,
        };
        if info.capabilities.config {
            // «eosserialnumber» es el número impreso en el cuerpo; el otro, el identificador PTP.
            info.serial = self.first_setting(&[c"eosserialnumber", c"serialnumber"])?;
            info.firmware = self.first_setting(&[c"deviceversion", c"firmwareversion"])?;
            info.lens = self.first_setting(&[c"lensname"])?;
            info.battery = self.first_setting(&[c"batterylevel"])?.map(|level| {
                if level.parse::<f32>().is_ok() {
                    format!("{level}%")
                } else {
                    level
                }
            });
        }
        Ok(info)
    }

    fn storages(&mut self) -> Result<Vec<StorageInfo>> {
        use sys::CameraStorageInfoFields as Field;
        let storages = self.check(self.camera.storages(), "consultar la tarjeta")?;
        Ok(storages
            .iter()
            .map(|s| {
                let has = |field: Field| s.fields.0 & field.0 != 0;
                let text = |field, value: &[std::ffi::c_char]| {
                    has(field)
                        .then(|| ffi::text_from_array(value).trim().to_owned())
                        .filter(|t| !t.is_empty())
                };
                let path =
                    text(Field::GP_STORAGEINFO_BASE, &s.basedir).unwrap_or_else(|| "/".into());
                StorageInfo {
                    label: text(Field::GP_STORAGEINFO_LABEL, &s.label)
                        .or_else(|| text(Field::GP_STORAGEINFO_DESCRIPTION, &s.description))
                        .unwrap_or_else(|| "Tarjeta".into()),
                    path,
                    capacity_bytes: has(Field::GP_STORAGEINFO_MAXCAPACITY)
                        .then(|| s.capacitykbytes.saturating_mul(1024)),
                    free_bytes: has(Field::GP_STORAGEINFO_FREESPACEKBYTES)
                        .then(|| s.freekbytes.saturating_mul(1024)),
                    free_images: has(Field::GP_STORAGEINFO_FREESPACEIMAGES)
                        .then_some(s.freeimages)
                        // PTP usa el máximo de 32 bits para «no lo sé».
                        .filter(|n| *n < u64::from(u32::MAX)),
                    read_only: has(Field::GP_STORAGEINFO_ACCESS)
                        && s.access != sys::CameraStorageAccessType::GP_STORAGEINFO_AC_READWRITE,
                }
            })
            .collect())
    }

    fn list_files(&mut self, on_batch: &mut dyn FnMut(Vec<FileEntry>) -> bool) -> Result<()> {
        let mut pending = vec!["/".to_owned()];
        let mut batch = Vec::with_capacity(BATCH);
        while let Some(folder) = pending.pop() {
            // Una carpeta ilegible no debe ocultar el resto de la tarjeta; la raíz sí es fatal.
            let tolerate = |result: Result<Vec<String>>| match result {
                Err(error) if folder != "/" && !matches!(error, Error::Disconnected) => {
                    tracing::warn!(folder, %error, "no se pudo leer la carpeta");
                    Ok(Vec::new())
                }
                other => other,
            };
            let files = tolerate(self.names(&folder, false))?;
            let folders = tolerate(self.names(&folder, true))?;
            for name in files {
                let id = FileId {
                    folder: folder.clone(),
                    name,
                };
                let entry = match self.info_of(&id) {
                    Ok(entry) => entry,
                    Err(Error::Disconnected) => return Err(Error::Disconnected),
                    Err(error) => {
                        tracing::warn!(?id, %error, "archivo sin datos");
                        FileEntry {
                            kind: FileKind::from_name(&id.name),
                            id,
                            size: 0,
                            modified: None,
                            width: None,
                            height: None,
                        }
                    }
                };
                batch.push(entry);
                if batch.len() >= BATCH && !on_batch(std::mem::take(&mut batch)) {
                    return Err(Error::Cancelled);
                }
            }
            // «/special» es una carpeta inventada por ptp2 con datos internos de la cámara.
            pending.extend(
                folders
                    .iter()
                    .rev()
                    .map(|name| join(&folder, name))
                    .filter(|path| path != "/special"),
            );
        }
        if !batch.is_empty() && !on_batch(batch) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    fn file_entry(&mut self, id: &FileId) -> Result<FileEntry> {
        self.info_of(id)
    }

    fn thumbnail(&mut self, id: &FileId) -> Result<Vec<u8>> {
        self.small_file(
            id,
            sys::CameraFileType::GP_FILE_TYPE_PREVIEW,
            "la miniatura de este archivo",
        )
    }

    fn exif(&mut self, id: &FileId) -> Result<Vec<u8>> {
        self.small_file(
            id,
            sys::CameraFileType::GP_FILE_TYPE_EXIF,
            "leer el EXIF de este archivo sin descargarlo",
        )
        .map(strip_exif_header)
    }

    fn download(&mut self, id: &FileId, dest: &Path, progress: Progress<'_>) -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .read(true)
            .create_new(true)
            .open(dest)?;
        let result = self.download_into(id, &mut file, progress);
        drop(file);
        if result.is_err()
            && let Err(error) = fs::remove_file(dest)
        {
            tracing::warn!(?dest, %error, "no se pudo borrar la descarga incompleta");
        }
        result
    }

    fn upload(&mut self, folder: &str, name: &str, source: &Path) -> Result<()> {
        const ACTION: &str = "subir archivos";
        check_name(name)?;
        let handle = File::open(source)?;
        let metadata = handle.metadata()?;
        if !metadata.is_file() {
            return Err(Error::InvalidPath(source.display().to_string()));
        }
        let (folder, name) = (ffi::c_string(folder)?, ffi::c_string(name)?);
        let context = &self.camera.context;
        let file = self.check(ffi::CameraFile::on_disk(context, handle), ACTION)?;
        if let Some(seconds) = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_secs()).ok())
        {
            // SAFETY: archivo vivo.
            unsafe { sys::gp_file_set_mtime(file.as_ptr(), seconds) };
        }
        // SAFETY: punteros válidos durante la llamada.
        self.call(ACTION, |camera, c| unsafe {
            sys::gp_camera_folder_put_file(
                camera,
                folder.as_ptr(),
                name.as_ptr(),
                sys::CameraFileType::GP_FILE_TYPE_NORMAL,
                file.as_ptr(),
                c,
            )
        })
    }

    fn delete(&mut self, id: &FileId) -> Result<()> {
        let (folder, name) = (ffi::c_string(&id.folder)?, ffi::c_string(&id.name)?);
        // SAFETY: punteros válidos durante la llamada.
        self.call("borrar archivos", |camera, c| unsafe {
            sys::gp_camera_file_delete(camera, folder.as_ptr(), name.as_ptr(), c)
        })?;
        self.announced.remove(id);
        Ok(())
    }

    fn make_dir(&mut self, parent: &str, name: &str) -> Result<()> {
        check_name(name)?;
        let (parent, name) = (ffi::c_string(parent)?, ffi::c_string(name)?);
        // SAFETY: punteros válidos durante la llamada.
        self.call("crear carpetas", |camera, c| unsafe {
            sys::gp_camera_folder_make_dir(camera, parent.as_ptr(), name.as_ptr(), c)
        })
    }

    fn remove_dir(&mut self, parent: &str, name: &str) -> Result<()> {
        check_name(name)?;
        let (parent, name) = (ffi::c_string(parent)?, ffi::c_string(name)?);
        // SAFETY: punteros válidos durante la llamada.
        self.call("borrar carpetas", |camera, c| unsafe {
            sys::gp_camera_folder_remove_dir(camera, parent.as_ptr(), name.as_ptr(), c)
        })
    }

    fn config(&mut self) -> Result<ConfigNode> {
        let root = self.check(self.camera.config(), "leer los ajustes")?;
        Ok(config::node(root.as_ref()))
    }

    fn set_config(&mut self, name: &str, value: &ConfigValue) -> Result<()> {
        let key = ffi::c_string(name)?;
        let widget = match self.camera.single_config(&key) {
            Ok(widget) => widget,
            // Así responde libgphoto2 a una clave ausente, habitual al girar el dial de modo.
            Err(f) if f.code == sys::GP_ERROR_BAD_PARAMETERS => {
                return Err(Error::Unsupported(format!(
                    "el ajuste «{name}» en el modo actual"
                )));
            }
            Err(f) => return Err(self.error(&f, &format!("el ajuste «{name}»"))),
        };
        config::assign(widget.as_ref(), name, value)?;
        // SAFETY: punteros válidos durante la llamada.
        self.call(&format!("cambiar «{name}»"), |camera, c| unsafe {
            sys::gp_camera_set_single_config(camera, key.as_ptr(), widget.as_ref().as_ptr(), c)
        })
    }

    fn capture_image(&mut self) -> Result<FileId> {
        let (folder, name) = self.check(self.camera.capture(), "capturar fotos")?;
        Ok(self.announced(folder, name))
    }

    fn trigger_capture(&mut self) -> Result<()> {
        // SAFETY: punteros válidos durante la llamada.
        self.call("disparar sin esperar la foto", |camera, c| unsafe {
            sys::gp_camera_trigger_capture(camera, c)
        })
    }

    fn preview_frame(&mut self) -> Result<Vec<u8>> {
        const ACTION: &str = "la vista en vivo";
        let context = &self.camera.context;
        let file = self.check(ffi::CameraFile::in_memory(context), ACTION)?;
        // SAFETY: punteros válidos durante la llamada.
        self.call(ACTION, |camera, c| unsafe {
            sys::gp_camera_capture_preview(camera, file.as_ptr(), c)
        })?;
        let data = self.check(file.bytes(context), ACTION)?;
        if data.is_empty() {
            return Err(Error::Camera(
                "la vista en vivo aún no entrega imagen".into(),
            ));
        }
        Ok(data)
    }

    fn wait_event(&mut self, timeout: Duration) -> Result<CameraSignal> {
        let timeout = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
        let event = self.check(self.camera.wait_event(timeout), "esperar eventos")?;
        Ok(match event {
            RawEvent::Timeout => CameraSignal::Timeout,
            RawEvent::CaptureComplete => CameraSignal::CaptureComplete,
            RawEvent::FileAdded { folder, name } => {
                CameraSignal::FileAdded(self.announced(folder, name))
            }
            RawEvent::FolderAdded { folder, name } => {
                CameraSignal::Other(format!("Carpeta nueva: {}", join(&folder, &name)))
            }
            RawEvent::FileChanged { folder, name } => {
                CameraSignal::Other(format!("Archivo modificado: {}", join(&folder, &name)))
            }
            RawEvent::Unknown(text) => CameraSignal::Other(text),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(code: i32) -> Failure {
        Failure {
            code,
            detail: String::new(),
        }
    }

    #[test]
    fn interpreta_codigos() {
        let map = |code| interpret(&failure(code), "x", true);
        assert!(matches!(map(-53), Error::Busy));
        assert!(matches!(map(-105), Error::NoCamera));
        for code in [-52, -7, -10, -34, -35] {
            assert!(matches!(map(code), Error::Disconnected), "{code}");
        }
        assert!(matches!(map(-6), Error::Unsupported(what) if what == "x"));
        assert!(matches!(map(-112), Error::Cancelled));
        assert!(matches!(map(-110), Error::CameraBusy(_)));
        assert!(matches!(map(-1), Error::Camera(_)));
        // Sin USB de por medio, un error de lectura no significa que se soltó el cable.
        assert!(matches!(
            interpret(&failure(-34), "x", false),
            Error::Camera(_)
        ));
    }

    #[test]
    fn filtra_y_elige_camaras() {
        let pair = |m: &str, p: &str| (m.to_owned(), p.to_owned());
        let found = vec![
            pair("Mass Storage Camera", "disk:/run/media/x"),
            pair("Canon EOS R10", "usb:001,007"),
            pair("Canon EOS R10", "usb:001,009"),
        ];
        let cameras = usable(found.clone(), &[UsbAddress { bus: 1, device: 7 }]);
        assert_eq!(cameras.len(), 1);
        assert_eq!(cameras[0].port, "usb:001,009");

        let all = usable(found, &[]);
        assert_eq!(choose(all.clone(), None).unwrap().port, "usb:001,007");
        let mut wanted = all[1].clone();
        assert_eq!(choose(all.clone(), Some(&wanted)), Some(all[1].clone()));
        wanted.port = "usb:001,020".into();
        assert_eq!(choose(all.clone(), Some(&wanted)), Some(all[0].clone()));
        wanted.model = "Otra".into();
        assert_eq!(choose(all, Some(&wanted)), None);
    }

    #[test]
    fn hora_de_camara() {
        let shown = chrono::NaiveDate::from_ymd_opt(2026, 7, 4)
            .unwrap()
            .and_hms_opt(15, 30, 0)
            .unwrap();
        assert_eq!(camera_time(shown.and_utc().timestamp(), true), Some(shown));
        let local = Local
            .from_local_datetime(&shown)
            .earliest()
            .unwrap()
            .timestamp();
        assert_eq!(camera_time(local, false), Some(shown));
        assert_eq!(camera_time(0, true), None);
    }

    #[test]
    fn copia_por_bloques() {
        let source: Vec<u8> = (0..CHUNK * 2 + 77).map(|i| (i % 251) as u8).collect();
        let size = source.len() as u64;
        let read = |offset: u64, buffer: &mut [u8]| {
            let start = offset as usize;
            // Lecturas más cortas de lo pedido son legítimas.
            let count = buffer.len().min(700_000).min(source.len() - start);
            buffer[..count].copy_from_slice(&source[start..start + count]);
            Ok(count)
        };
        let mut out = Vec::new();
        let mut last = 0;
        assert!(
            copy_chunks(size, read, &mut out, &mut |done, total| {
                assert!(done > last && total == size);
                last = done;
                true
            })
            .is_ok()
        );
        assert!(out == source && last == size);

        let cancelled = copy_chunks(size, read, &mut Vec::new(), &mut |_, _| false);
        assert!(matches!(
            cancelled,
            Err(CopyError::Failed(Error::Cancelled))
        ));
        let short = copy_chunks(size, |_, _| Ok(0), &mut Vec::new(), &mut |_, _| true);
        assert!(matches!(short, Err(CopyError::Failed(Error::Camera(_)))));
        let unsupported = copy_chunks(
            size,
            |_, _| Err(failure(-6)),
            &mut Vec::new(),
            &mut |_, _| true,
        );
        assert!(matches!(unsupported, Err(CopyError::Unavailable)));
        let lost = copy_chunks(
            size,
            |offset, buffer| {
                if offset == 0 {
                    Ok(buffer.len())
                } else {
                    Err(failure(-6))
                }
            },
            &mut Vec::new(),
            &mut |_, _| true,
        );
        assert!(matches!(lost, Err(CopyError::Camera(_))));
    }

    #[test]
    fn recorta_cabecera_exif() {
        for prefix in [&b"\xff\xe1\x12\x34Exif\0\0"[..], b"Exif\0\0", b""] {
            let data = [prefix, b"II*\0resto"].concat();
            assert_eq!(strip_exif_header(data), b"II*\0resto");
        }
    }
}
