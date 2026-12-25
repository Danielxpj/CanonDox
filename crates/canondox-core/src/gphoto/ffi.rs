//! Envoltorios mínimos sobre `libgphoto2_sys`.
//!
//! No se usan los tipos de alto nivel de `gphoto2` 3.4 porque ocultan el código de error (el de
//! cancelación llega como «Other»), desreferencian textos nulos de los controles, filtran la
//! memoria de cada archivo subido y no exponen `gp_camera_file_read`.
use crate::{Error, Result, backend::Progress};
use gphoto2::libgphoto2_sys as sys;
use std::{
    any::Any,
    ffi::{CStr, CString, c_char, c_int, c_uint, c_void},
    fs::File,
    mem::MaybeUninit,
    os::fd::IntoRawFd,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    ptr,
    sync::{Mutex, MutexGuard, Once, PoisonError},
};

unsafe extern "C" {
    fn free(ptr: *mut c_void);
    fn dgettext(domain: *const c_char, msgid: *const c_char) -> *mut c_char;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// Error de libgphoto2 aún sin interpretar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Failure {
    pub code: c_int,
    pub detail: String,
}

/// Cargar y descargar controladores usa estado global (libltdl), y la interfaz puede detectar
/// cámaras mientras otro hilo abre o cierra una.
pub(super) fn driver_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    static ENGLISH: Once = Once::new();
    let guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    ENGLISH.call_once(keep_english);
    guard
}

/// GTK activa el idioma del sistema y entonces libgphoto2 traduce los valores de los ajustes, que
/// son los mismos textos que hay que devolverle. Sin catálogo quedan en inglés: así un preset
/// guardado en la interfaz sirve en la terminal, y las etiquetas las traduce CanonDox.
fn keep_english() {
    // SAFETY: con asa nula, `dlsym` busca en lo ya enlazado. Las versiones de libgphoto2 sin esta
    // función devuelven nulo y siguen traduciendo; `translated` cubre ese caso.
    unsafe {
        let symbol = dlsym(ptr::null_mut(), c"gp_init_localedir".as_ptr());
        if !symbol.is_null() {
            let init: extern "C" fn(*const c_char) -> c_int = std::mem::transmute(symbol);
            init(c"/nonexistent".as_ptr());
        }
    }
}

pub(super) fn c_string(text: &str) -> Result<CString> {
    CString::new(text).map_err(|_| Error::InvalidPath(text.replace('\0', "␀")))
}

fn text_from_ptr(text: *const c_char) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: libgphoto2 devuelve cadenas terminadas en cero, válidas durante la llamada.
    unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned()
}

/// Texto de un campo `char[N]`, sin confiar en que traiga terminador.
pub(super) fn text_from_array(text: &[c_char]) -> String {
    let bytes: Vec<u8> = text
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| c.to_ne_bytes()[0])
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Traducción que libgphoto2 daría a `text` con el idioma activo del proceso.
pub(super) fn translated(text: &str) -> Option<String> {
    let text = CString::new(text).ok()?;
    if text.is_empty() {
        return None;
    }
    // SAFETY: ambas cadenas terminan en cero; el resultado es `text` o memoria estática.
    let result = unsafe { dgettext(c"libgphoto2-6".as_ptr(), text.as_ptr()) };
    Some(text_from_ptr(result))
}

pub(super) struct Context {
    ptr: *mut sys::GPContext,
    /// Último mensaje de error; en el montón porque C guarda su dirección.
    detail: *mut String,
}

unsafe extern "C" fn on_error(_: *mut sys::GPContext, text: *const c_char, data: *mut c_void) {
    let text = text_from_ptr(text);
    // SAFETY: `data` es el `String` de `Context::new`, y solo se toca desde el hilo que llama.
    unsafe { *data.cast::<String>() = text };
}

impl Context {
    pub fn new() -> Result<Self> {
        // SAFETY: constructor sin precondiciones.
        let ptr = unsafe { sys::gp_context_new() };
        if ptr.is_null() {
            return Err(Error::Camera("no hay memoria suficiente".into()));
        }
        let detail = Box::into_raw(Box::new(String::new()));
        // SAFETY: `detail` vive hasta después de soltar el contexto (ver `Drop`).
        unsafe { sys::gp_context_set_error_func(ptr, Some(on_error), detail.cast()) };
        Ok(Self { ptr, detail })
    }

    pub fn as_ptr(&self) -> *mut sys::GPContext {
        self.ptr
    }

    /// Ejecuta una llamada y convierte los códigos negativos en `Failure`.
    pub fn call(
        &self,
        call: impl FnOnce(*mut sys::GPContext) -> c_int,
    ) -> std::result::Result<c_int, Failure> {
        // SAFETY: `detail` es válido y ningún otro hilo usa este contexto.
        unsafe { (*self.detail).clear() };
        let code = call(self.ptr);
        if code >= 0 {
            return Ok(code);
        }
        let detail = unsafe { (*self.detail).clone() };
        tracing::debug!(code, detail, "error de libgphoto2");
        Err(Failure { code, detail })
    }

    /// Ejecuta una transferencia hacia `file` informando los bytes ya escritos.
    pub fn transfer(
        &self,
        file: &File,
        total: u64,
        progress: Progress<'_>,
        call: impl FnOnce(*mut sys::GPContext) -> c_int,
    ) -> std::result::Result<c_int, Failure> {
        let mut state = Transfer {
            file,
            total,
            progress,
            cancelled: false,
            panic: None,
        };
        let data: *mut Transfer<'_, '_> = &mut state;
        // SAFETY: las funciones se retiran antes de que `state` deje de existir; `call` no puede
        // cruzar un pánico porque `tick` los captura.
        let result = unsafe {
            sys::gp_context_set_cancel_func(self.ptr, Some(on_cancel), data.cast());
            sys::gp_context_set_progress_funcs(
                self.ptr,
                Some(on_progress_start),
                Some(on_progress_update),
                Some(on_progress_stop),
                data.cast(),
            );
            let result = self.call(call);
            sys::gp_context_set_cancel_func(self.ptr, None, ptr::null_mut());
            sys::gp_context_set_progress_funcs(self.ptr, None, None, None, ptr::null_mut());
            result
        };
        if let Some(panic) = state.panic.take() {
            resume_unwind(panic);
        }
        // Algunos controladores terminan con éxito, y el archivo a medias, tras cancelar.
        if state.cancelled {
            return Err(Failure {
                code: sys::GP_ERROR_CANCEL,
                detail: String::new(),
            });
        }
        result
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: se crearon en `new` y no quedan más referencias.
        unsafe {
            sys::gp_context_unref(self.ptr);
            drop(Box::from_raw(self.detail));
        }
    }
}

struct Transfer<'a, 'p> {
    file: &'a File,
    total: u64,
    progress: &'p mut dyn FnMut(u64, u64) -> bool,
    cancelled: bool,
    panic: Option<Box<dyn Any + Send>>,
}

impl Transfer<'_, '_> {
    /// Los objetivos de libgphoto2 son `f32` y cambian de unidad según el controlador; el tamaño
    /// del archivo de destino es exacto en todos los casos.
    fn tick(&mut self) {
        if self.cancelled {
            return;
        }
        let done = self.file.metadata().map(|m| m.len()).unwrap_or(0);
        match catch_unwind(AssertUnwindSafe(|| (self.progress)(done, self.total))) {
            Ok(keep_going) => self.cancelled = !keep_going,
            Err(panic) => {
                self.cancelled = true;
                self.panic = Some(panic);
            }
        }
    }
}

// SAFETY (las cuatro): `data` es el `Transfer` vivo que registró `Context::transfer`, y
// libgphoto2 las llama en ese mismo hilo.
unsafe extern "C" fn on_cancel(
    _: *mut sys::GPContext,
    data: *mut c_void,
) -> sys::GPContextFeedback {
    let state = unsafe { &mut *data.cast::<Transfer<'_, '_>>() };
    state.tick();
    if state.cancelled {
        sys::GPContextFeedback::GP_CONTEXT_FEEDBACK_CANCEL
    } else {
        sys::GPContextFeedback::GP_CONTEXT_FEEDBACK_OK
    }
}
unsafe extern "C" fn on_progress_start(
    _: *mut sys::GPContext,
    _: f32,
    _: *const c_char,
    _: *mut c_void,
) -> c_uint {
    0
}
unsafe extern "C" fn on_progress_update(
    _: *mut sys::GPContext,
    _: c_uint,
    _: f32,
    data: *mut c_void,
) {
    unsafe { &mut *data.cast::<Transfer<'_, '_>>() }.tick();
}
unsafe extern "C" fn on_progress_stop(_: *mut sys::GPContext, _: c_uint, _: *mut c_void) {}

pub(super) struct List(*mut sys::CameraList);

impl List {
    pub fn new(context: &Context) -> std::result::Result<Self, Failure> {
        let mut list = ptr::null_mut();
        // SAFETY: `list` recibe el puntero; con código de éxito nunca es nulo.
        context.call(|_| unsafe { sys::gp_list_new(&mut list) })?;
        Ok(Self(list))
    }
    pub fn as_ptr(&self) -> *mut sys::CameraList {
        self.0
    }
    /// Pares (nombre, valor); el valor queda vacío si no lo hay.
    pub fn entries(&self) -> Vec<(String, String)> {
        // SAFETY: índices dentro del rango que informa la propia lista.
        unsafe {
            (0..sys::gp_list_count(self.0))
                .map(|i| {
                    let (mut name, mut value) = (ptr::null(), ptr::null());
                    sys::gp_list_get_name(self.0, i, &mut name);
                    sys::gp_list_get_value(self.0, i, &mut value);
                    (text_from_ptr(name), text_from_ptr(value))
                })
                .collect()
        }
    }
    pub fn names(&self) -> Vec<String> {
        self.entries().into_iter().map(|(name, _)| name).collect()
    }
}
impl Drop for List {
    fn drop(&mut self) {
        // SAFETY: referencia propia creada en `new`.
        unsafe { sys::gp_list_unref(self.0) };
    }
}

pub(super) struct CameraFile(*mut sys::CameraFile);

impl CameraFile {
    pub fn in_memory(context: &Context) -> std::result::Result<Self, Failure> {
        let mut file = ptr::null_mut();
        // SAFETY: `file` recibe el puntero.
        context.call(|_| unsafe { sys::gp_file_new(&mut file) })?;
        Ok(Self(file))
    }
    /// Lee o escribe directamente en `handle`, sin pasar por la RAM.
    pub fn on_disk(context: &Context, handle: File) -> std::result::Result<Self, Failure> {
        let mut file = ptr::null_mut();
        // SAFETY: libgphoto2 pasa a ser dueño del descriptor y lo cierra al liberar.
        context.call(|_| unsafe { sys::gp_file_new_from_fd(&mut file, handle.into_raw_fd()) })?;
        Ok(Self(file))
    }
    pub fn as_ptr(&self) -> *mut sys::CameraFile {
        self.0
    }
    /// Solo para archivos en memoria: con descriptor, la función de C entrega memoria ajena.
    pub fn bytes(&self, context: &Context) -> std::result::Result<Vec<u8>, Failure> {
        let (mut data, mut size) = (ptr::null(), 0);
        // SAFETY: `data` apunta a memoria del archivo, vivo mientras se copia.
        unsafe {
            context.call(|_| sys::gp_file_get_data_and_size(self.0, &mut data, &mut size))?;
            if data.is_null() || size == 0 {
                return Ok(Vec::new());
            }
            Ok(std::slice::from_raw_parts(data.cast::<u8>(), size as usize).to_vec())
        }
    }
}
impl Drop for CameraFile {
    fn drop(&mut self) {
        // SAFETY: referencia propia.
        unsafe { sys::gp_file_unref(self.0) };
    }
}

/// Raíz de un árbol de controles, o control suelto. Los hijos se obtienen como `WidgetRef`, que
/// no sobreviven a la raíz: libgphoto2 los libera con ella sin mirar referencias.
pub(super) struct Widget(*mut sys::CameraWidget);

impl Widget {
    /// # Safety
    /// `ptr` debe ser un control válido cuya referencia se cede.
    pub unsafe fn from_owned(ptr: *mut sys::CameraWidget) -> Self {
        Self(ptr)
    }
    pub fn as_ref(&self) -> WidgetRef<'_> {
        WidgetRef {
            ptr: self.0,
            _owner: std::marker::PhantomData,
        }
    }
}
impl Drop for Widget {
    fn drop(&mut self) {
        // SAFETY: referencia propia.
        unsafe { sys::gp_widget_unref(self.0) };
    }
}

#[derive(Clone, Copy)]
pub(super) struct WidgetRef<'a> {
    ptr: *mut sys::CameraWidget,
    _owner: std::marker::PhantomData<&'a Widget>,
}

// SAFETY (todo el bloque): el puntero es válido mientras viva `'a`, y cada lectura usa el tipo
// de C que corresponde al del control.
impl WidgetRef<'_> {
    pub fn as_ptr(self) -> *mut sys::CameraWidget {
        self.ptr
    }
    pub fn kind(self) -> sys::CameraWidgetType {
        let mut kind = sys::CameraWidgetType::GP_WIDGET_BUTTON;
        unsafe { sys::gp_widget_get_type(self.ptr, &mut kind) };
        kind
    }
    pub fn name(self) -> String {
        let mut text = ptr::null();
        unsafe { sys::gp_widget_get_name(self.ptr, &mut text) };
        text_from_ptr(text)
    }
    pub fn label(self) -> String {
        let mut text = ptr::null();
        unsafe { sys::gp_widget_get_label(self.ptr, &mut text) };
        text_from_ptr(text)
    }
    pub fn read_only(self) -> bool {
        let mut value = 0;
        unsafe { sys::gp_widget_get_readonly(self.ptr, &mut value) };
        value != 0
    }
    pub fn children(self) -> Vec<Self> {
        let count = unsafe { sys::gp_widget_count_children(self.ptr) };
        (0..count)
            .filter_map(|i| {
                let mut child = ptr::null_mut();
                let code = unsafe { sys::gp_widget_get_child(self.ptr, i, &mut child) };
                (code >= 0 && !child.is_null()).then_some(Self {
                    ptr: child,
                    _owner: self._owner,
                })
            })
            .collect()
    }
    pub fn choices(self) -> Vec<String> {
        let count = unsafe { sys::gp_widget_count_choices(self.ptr) };
        (0..count)
            .map(|i| {
                let mut text = ptr::null();
                unsafe { sys::gp_widget_get_choice(self.ptr, i, &mut text) };
                text_from_ptr(text)
            })
            .collect()
    }
    /// (mínimo, máximo, paso)
    pub fn range(self) -> (f32, f32, f32) {
        let (mut min, mut max, mut step) = (0.0, 0.0, 0.0);
        unsafe { sys::gp_widget_get_range(self.ptr, &mut min, &mut max, &mut step) };
        (min, max, step)
    }
    /// Para controles de texto, menú u opciones.
    pub fn text(self) -> String {
        let mut text: *const c_char = ptr::null();
        unsafe { sys::gp_widget_get_value(self.ptr, (&raw mut text).cast()) };
        text_from_ptr(text)
    }
    /// Para controles de rango.
    pub fn float(self) -> f32 {
        let mut value = 0.0f32;
        unsafe { sys::gp_widget_get_value(self.ptr, (&raw mut value).cast()) };
        value
    }
    /// Para interruptores y fechas.
    pub fn int(self) -> c_int {
        let mut value: c_int = 0;
        unsafe { sys::gp_widget_get_value(self.ptr, (&raw mut value).cast()) };
        value
    }
    pub fn set_text(self, value: &CStr) -> c_int {
        unsafe { sys::gp_widget_set_value(self.ptr, value.as_ptr().cast()) }
    }
    pub fn set_float(self, value: f32) -> c_int {
        unsafe { sys::gp_widget_set_value(self.ptr, (&raw const value).cast()) }
    }
    pub fn set_int(self, value: c_int) -> c_int {
        unsafe { sys::gp_widget_set_value(self.ptr, (&raw const value).cast()) }
    }
}

pub(super) enum RawEvent {
    Timeout,
    Unknown(String),
    FileAdded { folder: String, name: String },
    FolderAdded { folder: String, name: String },
    FileChanged { folder: String, name: String },
    CaptureComplete,
}

pub(super) struct Camera {
    ptr: *mut sys::Camera,
    pub context: Context,
}

// SAFETY: libgphoto2 no ata la cámara a un hilo; solo exige que no se use desde dos a la vez, y
// este tipo no es `Sync` ni clonable.
unsafe impl Send for Camera {}

impl Drop for Camera {
    fn drop(&mut self) {
        let _guard = driver_lock();
        // SAFETY: única referencia; se cierra la sesión antes de soltarla.
        unsafe {
            sys::gp_camera_exit(self.ptr, self.context.as_ptr());
            sys::gp_camera_unref(self.ptr);
        }
    }
}

struct AbilitiesList(*mut sys::CameraAbilitiesList);
impl Drop for AbilitiesList {
    fn drop(&mut self) {
        // SAFETY: propia.
        unsafe { sys::gp_abilities_list_free(self.0) };
    }
}
struct PortList(*mut sys::GPPortInfoList);
impl Drop for PortList {
    fn drop(&mut self) {
        // SAFETY: propia.
        unsafe { sys::gp_port_info_list_free(self.0) };
    }
}

pub(super) fn autodetect() -> Result<std::result::Result<Vec<(String, String)>, Failure>> {
    let _guard = driver_lock();
    let context = Context::new()?;
    Ok((|| {
        let list = List::new(&context)?;
        // SAFETY: lista y contexto válidos.
        context.call(|c| unsafe { sys::gp_camera_autodetect(list.as_ptr(), c) })?;
        Ok(list.entries())
    })())
}

impl Camera {
    pub fn open(model: &str, port: &str) -> Result<std::result::Result<Self, Failure>> {
        let model = c_string(model)?;
        let port = c_string(port)?;
        let context = Context::new()?;
        let guard = driver_lock();
        let mut ptr = ptr::null_mut();
        // SAFETY: `ptr` recibe la cámara, de la que `Camera` pasa a ser dueño.
        if let Err(failure) = context.call(|_| unsafe { sys::gp_camera_new(&mut ptr) }) {
            return Ok(Err(failure));
        }
        let camera = Self { ptr, context };
        let result = camera.connect(&model, &port);
        // `Drop` vuelve a tomar el cerrojo si la conexión falló.
        drop(guard);
        Ok(result.map(|()| camera))
    }

    fn connect(&self, model: &CStr, port: &CStr) -> std::result::Result<(), Failure> {
        let ctx = &self.context;
        // SAFETY: las listas se liberan al salir; `set_abilities` y `set_port_info` copian.
        unsafe {
            let mut list = ptr::null_mut();
            ctx.call(|_| sys::gp_abilities_list_new(&mut list))?;
            let list = AbilitiesList(list);
            ctx.call(|c| sys::gp_abilities_list_load(list.0, c))?;
            let index =
                ctx.call(|_| sys::gp_abilities_list_lookup_model(list.0, model.as_ptr()))?;
            let mut abilities = Box::<sys::CameraAbilities>::new_uninit();
            ctx.call(|_| {
                sys::gp_abilities_list_get_abilities(list.0, index, abilities.as_mut_ptr())
            })?;
            ctx.call(|_| sys::gp_camera_set_abilities(self.ptr, *abilities.as_ptr()))?;

            let mut ports = ptr::null_mut();
            ctx.call(|_| sys::gp_port_info_list_new(&mut ports))?;
            let ports = PortList(ports);
            ctx.call(|_| sys::gp_port_info_list_load(ports.0))?;
            let index = ctx.call(|_| sys::gp_port_info_list_lookup_path(ports.0, port.as_ptr()))?;
            let mut info = ptr::null_mut();
            ctx.call(|_| sys::gp_port_info_list_get_info(ports.0, index, &mut info))?;
            ctx.call(|_| sys::gp_camera_set_port_info(self.ptr, info))?;
            ctx.call(|c| sys::gp_camera_init(self.ptr, c))?;
        }
        Ok(())
    }

    pub fn as_ptr(&self) -> *mut sys::Camera {
        self.ptr
    }

    pub fn abilities(&self) -> std::result::Result<Box<sys::CameraAbilities>, Failure> {
        let mut abilities = Box::<sys::CameraAbilities>::new_uninit();
        // SAFETY: con código de éxito la estructura queda completa.
        unsafe {
            self.context
                .call(|_| sys::gp_camera_get_abilities(self.ptr, abilities.as_mut_ptr()))?;
            Ok(abilities.assume_init())
        }
    }

    pub fn summary(&self) -> std::result::Result<String, Failure> {
        let mut text = Box::<sys::CameraText>::new_zeroed();
        // SAFETY: `CameraText` es un arreglo de `char`; ceros es un valor válido.
        unsafe {
            self.context
                .call(|c| sys::gp_camera_get_summary(self.ptr, text.as_mut_ptr(), c))?;
            Ok(text_from_array(&text.assume_init().text))
        }
    }

    pub fn storages(&self) -> std::result::Result<Vec<sys::CameraStorageInformation>, Failure> {
        let (mut items, mut count) = (ptr::null_mut(), 0);
        // SAFETY: C entrega `count` elementos reservados con `malloc`.
        unsafe {
            self.context
                .call(|c| sys::gp_camera_get_storageinfo(self.ptr, &mut items, &mut count, c))?;
            if items.is_null() {
                return Ok(Vec::new());
            }
            let result =
                std::slice::from_raw_parts(items, usize::try_from(count).unwrap_or(0)).to_vec();
            free(items.cast());
            Ok(result)
        }
    }

    pub fn file_info(
        &self,
        folder: &CStr,
        name: &CStr,
    ) -> std::result::Result<Box<sys::CameraFileInfo>, Failure> {
        let mut info = Box::<sys::CameraFileInfo>::new_zeroed();
        // SAFETY: todo ceros es válido (enteros y campos de bits), por si C no llena algo.
        unsafe {
            self.context.call(|c| {
                sys::gp_camera_file_get_info(
                    self.ptr,
                    folder.as_ptr(),
                    name.as_ptr(),
                    info.as_mut_ptr(),
                    c,
                )
            })?;
            Ok(info.assume_init())
        }
    }

    /// Lee hasta `buffer.len()` bytes desde `offset`; cero es fin de archivo.
    pub fn read_chunk(
        &self,
        folder: &CStr,
        name: &CStr,
        offset: u64,
        buffer: &mut [u8],
    ) -> std::result::Result<usize, Failure> {
        let mut size = buffer.len() as u64;
        // SAFETY: C escribe como máximo los `size` bytes pedidos.
        self.context.call(|c| unsafe {
            sys::gp_camera_file_read(
                self.ptr,
                folder.as_ptr(),
                name.as_ptr(),
                sys::CameraFileType::GP_FILE_TYPE_NORMAL,
                offset,
                buffer.as_mut_ptr().cast(),
                &mut size,
                c,
            )
        })?;
        Ok(usize::try_from(size).map_or(buffer.len(), |n| n.min(buffer.len())))
    }

    pub fn capture(&self) -> std::result::Result<(String, String), Failure> {
        let mut path = Box::<sys::CameraFilePath>::new_zeroed();
        // SAFETY: arreglos de `char`.
        unsafe {
            self.context.call(|c| {
                sys::gp_camera_capture(
                    self.ptr,
                    sys::CameraCaptureType::GP_CAPTURE_IMAGE,
                    path.as_mut_ptr(),
                    c,
                )
            })?;
            let path = path.assume_init();
            Ok((text_from_array(&path.folder), text_from_array(&path.name)))
        }
    }

    pub fn wait_event(&self, timeout_ms: c_int) -> std::result::Result<RawEvent, Failure> {
        use sys::CameraEventType as Type;
        let mut kind = MaybeUninit::new(Type::GP_EVENT_TIMEOUT);
        let mut data: *mut c_void = ptr::null_mut();
        // SAFETY: según `kind`, `data` es nulo, un texto o un `CameraFilePath`, siempre de `malloc`.
        unsafe {
            self.context.call(|c| {
                sys::gp_camera_wait_for_event(self.ptr, timeout_ms, kind.as_mut_ptr(), &mut data, c)
            })?;
            let path = || {
                let path = &*data.cast::<sys::CameraFilePath>();
                (text_from_array(&path.folder), text_from_array(&path.name))
            };
            let event = match kind.assume_init() {
                Type::GP_EVENT_TIMEOUT => RawEvent::Timeout,
                Type::GP_EVENT_CAPTURE_COMPLETE => RawEvent::CaptureComplete,
                Type::GP_EVENT_UNKNOWN => RawEvent::Unknown(text_from_ptr(data.cast())),
                _ if data.is_null() => RawEvent::Unknown(String::new()),
                Type::GP_EVENT_FILE_ADDED => {
                    let (folder, name) = path();
                    RawEvent::FileAdded { folder, name }
                }
                Type::GP_EVENT_FOLDER_ADDED => {
                    let (folder, name) = path();
                    RawEvent::FolderAdded { folder, name }
                }
                Type::GP_EVENT_FILE_CHANGED => {
                    let (folder, name) = path();
                    RawEvent::FileChanged { folder, name }
                }
            };
            free(data);
            Ok(event)
        }
    }

    pub fn config(&self) -> std::result::Result<Widget, Failure> {
        let mut widget = ptr::null_mut();
        // SAFETY: con código de éxito se cede un árbol válido.
        unsafe {
            self.context
                .call(|c| sys::gp_camera_get_config(self.ptr, &mut widget, c))?;
            Ok(Widget::from_owned(widget))
        }
    }

    pub fn single_config(&self, name: &CStr) -> std::result::Result<Widget, Failure> {
        let mut widget: *mut sys::CameraWidget = ptr::null_mut();
        // SAFETY: igual que `config`; hay controladores que devuelven éxito sin control.
        unsafe {
            self.context.call(|c| {
                sys::gp_camera_get_single_config(self.ptr, name.as_ptr(), &mut widget, c)
            })?;
            if widget.is_null() {
                return Err(Failure {
                    code: sys::GP_ERROR_BAD_PARAMETERS,
                    detail: String::new(),
                });
            }
            Ok(Widget::from_owned(widget))
        }
    }
}
