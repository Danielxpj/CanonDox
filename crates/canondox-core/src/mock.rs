//! Cámara simulada (`--demo`), estilo EOS R10, para probar sin hardware.
//!
//! Todo es determinista: los mismos archivos, tamaños y contenidos en cada arranque. Las fotos
//! son JPEG reales con EXIF; los CR3 y MP4 solo tienen la cabecera y relleno.
use crate::{
    CameraBackend, CameraInfo, CameraSignal, Capabilities, ConfigNode, ConfigValue, Error,
    FileEntry, FileId, FileKind, Result, StorageInfo, backend::Progress,
};
use chrono::{NaiveDateTime, TimeDelta};
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    fs::OpenOptions,
    io::Write,
    path::Path,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

mod config;
mod media;

use config::{Exposure, choice, find_mut};
use media::Shot;

pub const MODEL: &str = "Canon EOS R10";
const PORT: &str = "demo:";
const DCIM: &str = "/store_00020001/DCIM";
const CAPACITY: u64 = 63_864_569_856;
const CHUNK: usize = 256 * 1024;
const FOCUS_RANGE: i32 = 120;

pub fn open() -> Result<Box<dyn CameraBackend>> {
    Ok(MockCamera::builder().build().0)
}

/// Prepara una cámara simulada, con fallos a medida si hace falta.
#[derive(Debug, Clone)]
pub struct MockBuilder {
    latency: f64,
    disconnect_after: Option<u64>,
    corrupt: HashSet<String>,
    truncate: HashSet<String>,
    failing: HashSet<String>,
    missing: Vec<String>,
    missing_choices: Vec<(String, String)>,
    settings: Vec<(String, String)>,
    flaky: Vec<(String, String, u32)>,
}

impl MockBuilder {
    /// Escala de las demoras simuladas: 1 = normal, 0 = ninguna.
    pub fn latency(mut self, scale: f64) -> Self {
        self.latency = scale.max(0.0);
        self
    }
    /// Desconecta la cámara, en plena transferencia, al superar estos bytes descargados.
    pub fn disconnect_after(mut self, bytes: u64) -> Self {
        self.disconnect_after = Some(bytes);
        self
    }
    /// Altera algunos bytes del archivo, distintos en cada descarga, sin cambiar su tamaño.
    pub fn corrupt(mut self, name: &str) -> Self {
        self.corrupt.insert(name.into());
        self
    }
    /// Entrega solo la mitad del archivo sin informar de ningún error.
    pub fn truncate(mut self, name: &str) -> Self {
        self.truncate.insert(name.into());
        self
    }
    /// Miniatura, descarga y borrado de este archivo siempre fallan.
    pub fn failing(mut self, name: &str) -> Self {
        self.failing.insert(name.into());
        self
    }
    /// Quita una clave de configuración, como si el modelo no la tuviera.
    pub fn without_key(mut self, key: &str) -> Self {
        self.missing.push(key.into());
        self
    }
    /// Quita una opción de un ajuste, como hace la cámara según la posición del dial.
    pub fn without_choice(mut self, key: &str, value: &str) -> Self {
        self.missing_choices.push((key.into(), value.into()));
        self
    }
    /// Valor inicial de un ajuste de tipo opción.
    pub fn setting(mut self, key: &str, value: &str) -> Self {
        self.settings.push((key.into(), value.into()));
        self
    }

    /// Rechaza con «ocupada» las primeras `times` veces que se escriba esa opción.
    pub fn flaky(mut self, key: &str, value: &str, times: u32) -> Self {
        self.flaky.push((key.into(), value.into(), times));
        self
    }

    pub fn build(self) -> (Box<dyn CameraBackend>, MockHandle) {
        let mut config = config::tree();
        for key in &self.missing {
            config::remove(&mut config, key);
        }
        for (key, value) in &self.missing_choices {
            if let Some(node) = find_mut(&mut config, key)
                && let crate::ConfigKind::Choice { choices, .. } = &mut node.kind
            {
                choices.retain(|choice| choice != value);
            }
        }
        for (key, value) in &self.settings {
            if let Some(node) = find_mut(&mut config, key) {
                config::store(node, &ConfigValue::Choice(value.clone()));
            }
        }
        let files = initial_files();
        let next_number = files
            .iter()
            .filter_map(|file| number_of(&file.entry.id.name))
            .max()
            .unwrap_or(0)
            + 1;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                files,
                config,
                clock: media::date(2026, 6, 20, 19, 30, 0),
                clock_set: Instant::now(),
                signals: VecDeque::new(),
                dirs: BTreeSet::from([format!("{DCIM}/100CANON"), format!("{DCIM}/101CANON")]),
                scanned: false,
                connected: true,
                live: false,
                focusing: false,
                focus: -45,
                shutter: None,
                releases: 0,
                captures: Vec::new(),
                focused_at: Vec::new(),
                next_number,
                ram_number: 0,
                transferred: 0,
                attempts: HashMap::new(),
                writes: Vec::new(),
                flaky: self.flaky.clone(),
                frame: 0,
            }),
            wake: Condvar::new(),
            faults: self,
        });
        let camera = MockCamera {
            shared: shared.clone(),
            scene: None,
        };
        (Box::new(camera), MockHandle { shared })
    }
}

enum Content {
    Shot(Shot),
    Uploaded(Vec<u8>),
}

struct MockFile {
    entry: FileEntry,
    content: Content,
    /// Disparos con destino «Internal RAM»: se pueden bajar, pero no están en la tarjeta.
    in_ram: bool,
}

struct State {
    files: Vec<MockFile>,
    config: ConfigNode,
    clock: NaiveDateTime,
    clock_set: Instant,
    signals: VecDeque<CameraSignal>,
    dirs: BTreeSet<String>,
    scanned: bool,
    connected: bool,
    live: bool,
    focusing: bool,
    focus: i32,
    /// Obturador abierto en bulb desde este momento.
    shutter: Option<Instant>,
    releases: u32,
    captures: Vec<Instant>,
    focused_at: Vec<i32>,
    next_number: u32,
    ram_number: u32,
    transferred: u64,
    attempts: HashMap<String, u32>,
    writes: Vec<(String, ConfigValue)>,
    flaky: Vec<(String, String, u32)>,
    frame: u64,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    faults: MockBuilder,
}

/// Cámara simulada; se obtiene con `MockCamera::builder()` o `mock::open()`.
pub struct MockCamera {
    shared: Arc<Shared>,
    scene: Option<media::LiveScene>,
}

/// Mando de la cámara simulada: hace lo que haría una persona con el aparato en la mano.
#[derive(Clone)]
pub struct MockHandle {
    shared: Arc<Shared>,
}

impl MockHandle {
    /// Tira del cable.
    pub fn disconnect(&self) {
        self.shared.lock().connected = false;
        self.shared.wake.notify_all();
    }
    /// Pulsa el disparador del cuerpo. Devuelve los archivos creados (dos en RAW+JPEG).
    pub fn press_shutter(&self) -> Vec<FileId> {
        let mut state = self.shared.lock();
        let ids = state.take_photo(None);
        state
            .signals
            .extend(ids.iter().cloned().map(CameraSignal::FileAdded));
        state.signals.push_back(CameraSignal::CaptureComplete);
        drop(state);
        self.shared.wake.notify_all();
        ids
    }
    /// Cambia un ajuste con los diales de la cámara, que avisa igual que una EOS real.
    pub fn turn_dial(&self, key: &str, value: &str) {
        let mut state = self.shared.lock();
        if let Some(node) = find_mut(&mut state.config, key) {
            config::store(node, &ConfigValue::Choice(value.into()));
        }
        state.signals.push_back(CameraSignal::Other(format!(
            "PTP Property d105 changed, \"{key}\" to \"{value}\""
        )));
        drop(state);
        self.shared.wake.notify_all();
    }
    pub fn signal(&self, signal: CameraSignal) {
        self.shared.lock().signals.push_back(signal);
        self.shared.wake.notify_all();
    }
    pub fn shutter_open(&self) -> bool {
        self.shared.lock().shutter.is_some()
    }
    /// Veces que se ha cerrado el obturador tras un bulb.
    pub fn shutter_releases(&self) -> u32 {
        self.shared.lock().releases
    }
    pub fn live_view(&self) -> bool {
        self.shared.lock().live
    }
    /// Momentos de cada disparo hecho en esta conexión.
    pub fn captures(&self) -> Vec<Instant> {
        self.shared.lock().captures.clone()
    }
    /// Posición del enfoque en cada disparo.
    pub fn focused_at(&self) -> Vec<i32> {
        self.shared.lock().focused_at.clone()
    }
    /// Valor actual de un ajuste de tipo opción.
    pub fn setting(&self, key: &str) -> Option<String> {
        choice(&self.shared.lock().config, key).map(str::to_owned)
    }
    /// Ajustes escritos desde el PC, en orden.
    pub fn writes(&self) -> Vec<(String, ConfigValue)> {
        self.shared.lock().writes.clone()
    }
    pub fn files(&self) -> Vec<FileEntry> {
        let state = self.shared.lock();
        state.files.iter().map(|f| f.entry.clone()).collect()
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Simula lo que tarda la operación y comprueba que la cámara siga conectada.
    fn busy(&self, millis: u64) -> Result<MutexGuard<'_, State>> {
        let pause = Duration::from_millis(millis).mul_f64(self.faults.latency);
        if !pause.is_zero() {
            std::thread::sleep(pause);
        }
        let state = self.lock();
        if state.connected {
            Ok(state)
        } else {
            Err(Error::Disconnected)
        }
    }

    fn check_faults(&self, id: &FileId) -> Result<()> {
        if self.faults.failing.contains(&id.name) {
            return Err(Error::Camera(format!("error de lectura en {}", id.name)));
        }
        Ok(())
    }
}

impl State {
    fn now(&self) -> NaiveDateTime {
        let elapsed = TimeDelta::from_std(self.clock_set.elapsed()).unwrap_or_default();
        self.clock + elapsed
    }

    fn position(&self, id: &FileId) -> Result<usize> {
        self.files
            .iter()
            .position(|file| file.entry.id == *id)
            .ok_or_else(|| Error::Camera(format!("no existe {}/{}", id.folder, id.name)))
    }

    fn used(&self) -> u64 {
        let on_card = self.files.iter().filter(|f| !f.in_ram);
        on_card.map(|f| f.entry.size).sum()
    }

    /// Crea los archivos de una foto según el formato elegido. Con el PC conectado el destino
    /// «Internal RAM» vale también para las que se hacen con el botón de la cámara.
    fn take_photo(&mut self, bulb: Option<Duration>) -> Vec<FileId> {
        let format = choice(&self.config, "imageformat").unwrap_or("L");
        let raw = format.contains("RAW");
        let jpeg = !raw || format.contains('+');
        let in_ram = choice(&self.config, "capturetarget") == Some("Internal RAM");
        let mut exposure = Exposure::read(&self.config);
        if let Some(time) = bulb {
            exposure.seconds = time.as_secs_f64();
        }
        let shot = Shot {
            seed: u64::from(self.next_number),
            taken: self.now(),
            exposure,
        };
        let mut ids = Vec::new();
        for (wanted, ext) in [(jpeg, "JPG"), (raw, "CR3")] {
            if !wanted {
                continue;
            }
            let id = if in_ram {
                let name = format!("capt{:04}.{}", self.ram_number, ext.to_lowercase());
                self.ram_number += 1;
                FileId {
                    folder: "/".into(),
                    name,
                }
            } else {
                FileId {
                    folder: format!("{DCIM}/101CANON"),
                    name: format!("IMG_{:04}.{ext}", self.next_number),
                }
            };
            self.files.push(MockFile {
                entry: shot.entry(id.clone()),
                content: Content::Shot(shot.clone()),
                in_ram,
            });
            ids.push(id);
        }
        self.next_number = self.next_number % 9999 + 1;
        self.captures.push(Instant::now());
        self.focused_at.push(self.focus);
        if let Some(node) = find_mut(&mut self.config, "shuttercounter")
            && let crate::ConfigKind::Text { value } = &mut node.kind
        {
            let count: u32 = value.parse().unwrap_or(0);
            *value = (count + 1).to_string();
        }
        ids
    }

    fn release_shutter(&mut self) {
        if let Some(opened) = self.shutter.take() {
            self.releases += 1;
            let ids = self.take_photo(Some(opened.elapsed()));
            self.signals
                .extend(ids.into_iter().map(CameraSignal::FileAdded));
            self.signals.push_back(CameraSignal::CaptureComplete);
        }
    }

    /// Antes de disparar la cámara enfoca al sujeto, salvo en manual.
    fn autofocus(&mut self) {
        if choice(&self.config, "focusmode") != Some("Manual") {
            self.focus = 0;
        }
    }

    fn press_shutter(&mut self) -> Result<()> {
        if self.shutter.is_some() {
            return Err(Error::Camera("el obturador ya está abierto".into()));
        }
        if choice(&self.config, "shutterspeed") != Some("bulb") {
            return Err(Error::Camera(
                "pon la velocidad en «bulb» para una exposición larga".into(),
            ));
        }
        self.shutter = Some(Instant::now());
        Ok(())
    }

    /// Efectos de los ajustes que en realidad son órdenes. `true` si no hay valor que guardar.
    fn run_action(&mut self, key: &str, value: &ConfigValue) -> Result<bool> {
        match (key, value) {
            ("viewfinder", ConfigValue::Toggle(on)) => self.live = *on,
            ("autofocusdrive", ConfigValue::Toggle(on)) => {
                self.focusing = *on;
                if *on {
                    self.focus = 0;
                }
                return Ok(true);
            }
            ("cancelautofocus", _) => {
                self.focusing = false;
                return Ok(true);
            }
            ("manualfocusdrive", ConfigValue::Choice(step)) => {
                if step == "None" {
                    return Ok(true);
                }
                if !self.live {
                    return Err(Error::Camera(
                        "el enfoque manual necesita la vista en vivo".into(),
                    ));
                }
                if self.focusing {
                    return Err(occupied());
                }
                let (direction, size) = step.split_once(' ').unwrap_or(("", "1"));
                let amount = match size {
                    "1" => 2,
                    "2" => 9,
                    _ => 30,
                };
                let sign = if direction == "Near" { -1 } else { 1 };
                self.focus = (self.focus + sign * amount).clamp(-FOCUS_RANGE, FOCUS_RANGE);
                return Ok(true);
            }
            ("eosremoterelease", ConfigValue::Choice(action)) => {
                if action.starts_with("Press Full") {
                    if !action.ends_with("MF") {
                        self.autofocus();
                    }
                    if choice(&self.config, "shutterspeed") == Some("bulb") {
                        self.press_shutter()?;
                    } else {
                        // Igual que el controlador real, no comprueba el modo: hace una foto normal.
                        let ids = self.take_photo(None);
                        self.signals
                            .extend(ids.into_iter().map(CameraSignal::FileAdded));
                        self.signals.push_back(CameraSignal::CaptureComplete);
                    }
                } else if matches!(action.as_str(), "Release Full" | "Release") {
                    self.release_shutter();
                }
                return Ok(true);
            }
            ("bulb", ConfigValue::Toggle(on)) => {
                if *on {
                    self.press_shutter()?;
                } else {
                    self.release_shutter();
                }
                return Ok(true);
            }
            ("syncdatetime" | "syncdatetimeutc", _) => {
                self.set_clock(chrono::Local::now().naive_local());
                return Ok(true);
            }
            ("datetime", ConfigValue::Date(seconds)) => {
                let local = chrono::DateTime::from_timestamp(*seconds, 0)
                    .ok_or_else(|| Error::Camera("fecha fuera de rango".into()))?
                    .with_timezone(&chrono::Local)
                    .naive_local();
                self.set_clock(local);
            }
            ("movierecordtarget", ConfigValue::Choice(target)) => {
                let recording = choice(&self.config, key) == Some("Card");
                if target == "Card" && !self.live {
                    return Err(Error::Camera("la vista en vivo está apagada".into()));
                }
                if recording && target == "None" {
                    self.add_movie();
                }
            }
            _ => {}
        }
        Ok(false)
    }

    fn set_clock(&mut self, time: NaiveDateTime) {
        self.clock = time;
        self.clock_set = Instant::now();
    }

    fn add_movie(&mut self) {
        let id = FileId {
            folder: format!("{DCIM}/101CANON"),
            name: format!("MVI_{:04}.MP4", self.next_number),
        };
        let shot = Shot {
            seed: u64::from(self.next_number),
            taken: self.now(),
            exposure: Exposure::read(&self.config),
        };
        self.next_number = self.next_number % 9999 + 1;
        self.files.push(MockFile {
            entry: shot.entry(id.clone()),
            content: Content::Shot(shot),
            in_ram: false,
        });
        self.signals.push_back(CameraSignal::FileAdded(id));
    }
}

impl MockCamera {
    pub fn builder() -> MockBuilder {
        MockBuilder {
            latency: 1.0,
            disconnect_after: None,
            corrupt: HashSet::new(),
            truncate: HashSet::new(),
            failing: HashSet::new(),
            missing: Vec::new(),
            missing_choices: Vec::new(),
            settings: Vec::new(),
            flaky: Vec::new(),
        }
    }

    fn shot_of(&self, id: &FileId, latency: u64) -> Result<(FileEntry, Option<Shot>)> {
        let state = self.shared.busy(latency)?;
        self.shared.check_faults(id)?;
        let file = &state.files[state.position(id)?];
        let shot = match &file.content {
            Content::Shot(shot) => Some(shot.clone()),
            Content::Uploaded(_) => None,
        };
        Ok((file.entry.clone(), shot))
    }
}

impl CameraBackend for MockCamera {
    fn info(&mut self) -> Result<CameraInfo> {
        let state = self.shared.busy(5)?;
        let text = |key: &str| config::text(&state.config, key);
        Ok(CameraInfo {
            model: MODEL.into(),
            port: PORT.into(),
            serial: text("serialnumber"),
            firmware: text("deviceversion"),
            lens: text("lensname"),
            battery: text("batterylevel"),
            summary: "Cámara simulada para probar CanonDox sin hardware".into(),
            capabilities: Capabilities {
                capture_image: true,
                trigger_capture: true,
                live_view: true,
                config: true,
                delete: true,
                upload: true,
                make_dir: true,
                remove_dir: true,
            },
        })
    }

    fn storages(&mut self) -> Result<Vec<StorageInfo>> {
        let state = self.shared.busy(5)?;
        let free = CAPACITY.saturating_sub(state.used());
        Ok(vec![StorageInfo {
            path: "/store_00020001".into(),
            label: "SD".into(),
            capacity_bytes: Some(CAPACITY),
            free_bytes: Some(free),
            free_images: Some(free / 9_000_000),
            read_only: false,
        }])
    }

    fn list_files(&mut self, on_batch: &mut dyn FnMut(Vec<FileEntry>) -> bool) -> Result<()> {
        // Igual que libgphoto2: solo la primera pasada es lenta.
        let latency = if self.shared.lock().scanned { 0 } else { 40 };
        let files: Vec<_> = {
            let state = self.shared.busy(latency)?;
            let on_card = state.files.iter().filter(|f| !f.in_ram);
            on_card.map(|f| f.entry.clone()).collect()
        };
        for batch in files.chunks(12) {
            drop(self.shared.busy(latency)?);
            if !on_batch(batch.to_vec()) {
                return Err(Error::Cancelled);
            }
        }
        self.shared.lock().scanned = true;
        Ok(())
    }

    fn file_entry(&mut self, id: &FileId) -> Result<FileEntry> {
        let state = self.shared.busy(1)?;
        Ok(state.files[state.position(id)?].entry.clone())
    }

    fn thumbnail(&mut self, id: &FileId) -> Result<Vec<u8>> {
        let (_, shot) = self.shot_of(id, 12)?;
        shot.ok_or_else(|| Error::Unsupported("miniatura de este archivo".into()))?
            .thumbnail()
    }

    fn exif(&mut self, id: &FileId) -> Result<Vec<u8>> {
        let (entry, shot) = self.shot_of(id, 8)?;
        match shot {
            Some(shot) if matches!(entry.kind, FileKind::Jpeg | FileKind::Raw) => shot.exif(),
            _ => Err(Error::Unsupported("datos EXIF de este archivo".into())),
        }
    }

    fn download(&mut self, id: &FileId, dest: &Path, progress: Progress<'_>) -> Result<()> {
        let (entry, shot) = self.shot_of(id, 10)?;
        let attempt = {
            let mut state = self.shared.lock();
            let count = state.attempts.entry(id.name.clone()).or_insert(0);
            *count += 1;
            *count
        };
        let total = entry.size;
        let mut source = match shot {
            Some(shot) => shot.reader(&entry)?,
            None => {
                let state = self.shared.lock();
                match &state.files[state.position(id)?].content {
                    Content::Uploaded(data) => media::Body::from_bytes(data.clone()),
                    Content::Shot(shot) => shot.reader(&entry)?,
                }
            }
        };
        let faults = &self.shared.faults;
        let corrupt = faults.corrupt.contains(&id.name);
        let limit = if faults.truncate.contains(&id.name) {
            total / 2
        } else {
            total
        };
        let mut file = OpenOptions::new().write(true).create_new(true).open(dest)?;
        if !progress(0, total) {
            return Err(Error::Cancelled);
        }
        let mut buffer = vec![0; CHUNK];
        let mut done = 0;
        while done < limit {
            let size = CHUNK.min((limit - done) as usize);
            let chunk = &mut buffer[..size];
            source.fill(chunk);
            if corrupt && done == 0 {
                let middle = size / 2;
                chunk[middle] ^= attempt.to_le_bytes()[0].max(1);
            }
            {
                // Unos 125 MB/s.
                let mut state = self.shared.busy(2)?;
                state.transferred += size as u64;
                if faults
                    .disconnect_after
                    .is_some_and(|bytes| state.transferred > bytes)
                {
                    state.connected = false;
                    return Err(Error::Disconnected);
                }
            }
            file.write_all(chunk)?;
            done += size as u64;
            if !progress(done, total) {
                return Err(Error::Cancelled);
            }
        }
        file.flush()?;
        Ok(())
    }

    fn upload(&mut self, folder: &str, name: &str, source: &Path) -> Result<()> {
        let data = std::fs::read(source)?;
        let mut state = self.shared.busy(20)?;
        let id = FileId {
            folder: folder.trim_end_matches('/').to_owned(),
            name: name.to_owned(),
        };
        if !state.dirs.contains(&id.folder) {
            return Err(Error::Camera(format!("no existe la carpeta {folder}")));
        }
        if state.position(&id).is_ok() {
            return Err(Error::Camera(format!("ya existe {name} en la cámara")));
        }
        let size = image::ImageReader::new(std::io::Cursor::new(&data))
            .with_guessed_format()
            .ok()
            .and_then(|reader| reader.into_dimensions().ok());
        let entry = FileEntry {
            kind: FileKind::from_name(name),
            size: data.len() as u64,
            modified: Some(state.now()),
            width: size.map(|(w, _)| w),
            height: size.map(|(_, h)| h),
            id: id.clone(),
        };
        state.files.push(MockFile {
            entry,
            content: Content::Uploaded(data),
            in_ram: false,
        });
        state.signals.push_back(CameraSignal::FileAdded(id));
        Ok(())
    }

    fn delete(&mut self, id: &FileId) -> Result<()> {
        let mut state = self.shared.busy(10)?;
        self.shared.check_faults(id)?;
        let position = state.position(id)?;
        state.files.remove(position);
        Ok(())
    }

    fn make_dir(&mut self, parent: &str, name: &str) -> Result<()> {
        let mut state = self.shared.busy(10)?;
        let path = format!("{}/{name}", parent.trim_end_matches('/'));
        if name.is_empty() || name.contains('/') {
            return Err(Error::InvalidPath(name.into()));
        }
        if !state.dirs.insert(path) {
            return Err(Error::Camera(format!("ya existe la carpeta {name}")));
        }
        Ok(())
    }

    fn remove_dir(&mut self, parent: &str, name: &str) -> Result<()> {
        let mut state = self.shared.busy(10)?;
        let path = format!("{}/{name}", parent.trim_end_matches('/'));
        if state.files.iter().any(|f| f.entry.id.folder == path) {
            return Err(Error::Camera(format!("la carpeta {name} no está vacía")));
        }
        if !state.dirs.remove(&path) {
            return Err(Error::Camera(format!("no existe la carpeta {name}")));
        }
        Ok(())
    }

    fn config(&mut self) -> Result<ConfigNode> {
        let mut state = self.shared.busy(60)?;
        let seconds = state
            .now()
            .and_local_timezone(chrono::Local)
            .earliest()
            .map_or(0, |time| time.timestamp());
        let free = CAPACITY.saturating_sub(state.used()) / 9_000_000;
        if let Some(node) = find_mut(&mut state.config, "datetime") {
            config::store(node, &ConfigValue::Date(seconds));
        }
        if let Some(node) = find_mut(&mut state.config, "availableshots") {
            config::store(node, &ConfigValue::Text(free.to_string()));
        }
        Ok(state.config.clone())
    }

    fn set_config(&mut self, name: &str, value: &ConfigValue) -> Result<()> {
        let mut state = self.shared.busy(8)?;
        let node = state
            .config
            .find(name)
            .ok_or_else(|| Error::Unsupported(format!("ajuste «{name}»")))?;
        config::check(node, value)?;
        let rejected = state.flaky.iter_mut().find(|(key, choice, left)| {
            *left > 0 && key == name && *value == ConfigValue::Choice(choice.clone())
        });
        if let Some((_, _, left)) = rejected {
            *left -= 1;
            return Err(occupied());
        }
        state.writes.push((name.to_owned(), value.clone()));
        if !state.run_action(name, value)?
            && let Some(node) = find_mut(&mut state.config, name)
        {
            config::store(node, value);
        }
        drop(state);
        self.shared.wake.notify_all();
        Ok(())
    }

    fn capture_image(&mut self) -> Result<FileId> {
        let seconds = {
            let mut state = self.shared.busy(0)?;
            if state.shutter.is_some() {
                return Err(occupied());
            }
            if choice(&state.config, "shutterspeed") == Some("bulb") {
                return Err(Error::Camera(
                    "en «bulb» usa una secuencia de exposición larga".into(),
                ));
            }
            // Igual que libgphoto2: al empezar una captura se pierden los avisos sin leer.
            state.signals.clear();
            state.autofocus();
            Exposure::read(&state.config).seconds.min(2.0)
        };
        let mut state = self.shared.busy(120 + (seconds * 1000.0) as u64)?;
        let mut ids = state.take_photo(None).into_iter();
        let first = ids
            .next()
            .ok_or_else(|| Error::Camera("la cámara no guardó ninguna foto".into()))?;
        state.signals.extend(ids.map(CameraSignal::FileAdded));
        state.signals.push_back(CameraSignal::CaptureComplete);
        Ok(first)
    }

    fn trigger_capture(&mut self) -> Result<()> {
        let mut state = self.shared.busy(60)?;
        state.signals.clear();
        state.autofocus();
        let ids = state.take_photo(None);
        state
            .signals
            .extend(ids.into_iter().map(CameraSignal::FileAdded));
        state.signals.push_back(CameraSignal::CaptureComplete);
        Ok(())
    }

    fn preview_frame(&mut self) -> Result<Vec<u8>> {
        let (exposure, focus, frame) = {
            let mut state = self.shared.busy(4)?;
            if state.shutter.is_some() {
                return Err(occupied());
            }
            // Pedir un fotograma enciende la vista en vivo, igual que en libgphoto2.
            if !state.live {
                state.live = true;
                if let Some(node) = find_mut(&mut state.config, "viewfinder") {
                    config::store(node, &ConfigValue::Toggle(true));
                }
            }
            state.frame += 1;
            (Exposure::read(&state.config), state.focus, state.frame)
        };
        self.scene
            .get_or_insert_with(media::LiveScene::new)
            .render(&exposure, focus, frame)
    }

    fn wait_event(&mut self, timeout: Duration) -> Result<CameraSignal> {
        let state = self.shared.lock();
        let (mut state, _) = self
            .shared
            .wake
            .wait_timeout_while(state, timeout, |s| s.connected && s.signals.is_empty())
            .unwrap_or_else(PoisonError::into_inner);
        if !state.connected {
            return Err(Error::Disconnected);
        }
        Ok(state.signals.pop_front().unwrap_or(CameraSignal::Timeout))
    }
}

fn occupied() -> Error {
    Error::CameraBusy("la cámara está ocupada; inténtalo de nuevo".into())
}

fn number_of(name: &str) -> Option<u32> {
    name.get(4..8)?.parse().ok()
}

/// 60 archivos en cuatro días y dos carpetas, mezclando JPEG, RAW+JPEG, solo RAW y vídeo.
fn initial_files() -> Vec<MockFile> {
    // Día, hora de inicio, carpeta y formato de cada toma.
    let both: &[&str] = &["JPG", "CR3"];
    let days = [
        (5, 2, 9, "100CANON", mix(&[(8, both), (1, &["MP4"])])),
        (5, 17, 17, "100CANON", mix(&[(10, &["JPG"])])),
        (6, 6, 7, "101CANON", mix(&[(9, both), (2, &["MP4"])])),
        (
            6,
            20,
            18,
            "101CANON",
            mix(&[(4, &["CR3"]), (4, both), (1, &["MP4"])]),
        ),
    ];
    let mut files = Vec::new();
    let mut number = 1;
    for (month, day, hour, folder, shots) in days {
        for (index, formats) in shots.into_iter().enumerate() {
            let minutes = index as i64 * 7;
            let shot = Shot {
                seed: u64::from(number),
                taken: media::date(2026, month, day, hour, 4, number * 13 % 60)
                    + TimeDelta::minutes(minutes),
                exposure: Exposure::sample(number),
            };
            for ext in formats {
                let prefix = if *ext == "MP4" { "MVI" } else { "IMG" };
                let id = FileId {
                    folder: format!("{DCIM}/{folder}"),
                    name: format!("{prefix}_{number:04}.{ext}"),
                };
                files.push(MockFile {
                    entry: shot.entry(id),
                    content: Content::Shot(shot.clone()),
                    in_ram: false,
                });
            }
            number += 1;
        }
    }
    files
}

fn mix<'a>(groups: &[(usize, &'a [&'a str])]) -> Vec<&'a [&'a str]> {
    groups
        .iter()
        .flat_map(|(count, formats)| std::iter::repeat_n(*formats, *count))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fast() -> (Box<dyn CameraBackend>, MockHandle) {
        MockCamera::builder().latency(0.0).build()
    }

    fn list(camera: &mut dyn CameraBackend) -> Vec<FileEntry> {
        let mut files = Vec::new();
        camera
            .list_files(&mut |batch| {
                files.extend(batch);
                true
            })
            .unwrap();
        files
    }

    #[test]
    fn card_is_rich_and_deterministic() {
        let (mut a, _) = fast();
        let (mut b, _) = fast();
        let files = list(&mut *a);
        assert_eq!(files, list(&mut *b));
        assert_eq!(files.len(), 60);
        let days: BTreeSet<_> = files
            .iter()
            .filter_map(|f| f.modified.map(|m| m.date()))
            .collect();
        assert_eq!(days.len(), 4);
        for kind in [FileKind::Jpeg, FileKind::Raw, FileKind::Video] {
            assert!(files.iter().any(|f| f.kind == kind));
        }
        let unique: HashSet<_> = files.iter().map(|f| &f.id).collect();
        assert_eq!(unique.len(), files.len());
    }

    #[test]
    fn photos_are_real_jpegs_with_exif() {
        let dir = tempfile::tempdir().unwrap();
        let (mut camera, _) = fast();
        let files = list(&mut *camera);
        let mut contents = Vec::new();
        for (i, file) in files
            .iter()
            .filter(|f| f.kind == FileKind::Jpeg)
            .take(2)
            .enumerate()
        {
            let path = dir.path().join(format!("{i}.jpg"));
            camera.download(&file.id, &path, &mut |_, _| true).unwrap();
            let data = std::fs::read(&path).unwrap();
            assert_eq!(data.len() as u64, file.size);
            let picture = image::load_from_memory(&data).unwrap();
            assert_eq!(
                (Some(picture.width()), Some(picture.height())),
                (file.width, file.height)
            );
            let exif = exif::Reader::new()
                .read_from_container(&mut std::io::Cursor::new(&data))
                .unwrap();
            let raw = exif::Reader::new()
                .read_raw(camera.exif(&file.id).unwrap())
                .unwrap();
            for tag in [exif::Tag::Model, exif::Tag::DateTimeOriginal] {
                let field = exif.get_field(tag, exif::In::PRIMARY).unwrap();
                let same = raw.get_field(tag, exif::In::PRIMARY).unwrap();
                assert_eq!(
                    field.display_value().to_string(),
                    same.display_value().to_string()
                );
            }
            let date = exif
                .get_field(exif::Tag::DateTimeOriginal, exif::In::PRIMARY)
                .unwrap()
                .display_value()
                .to_string();
            assert_eq!(date, file.modified.unwrap().to_string());
            contents.push(data);
        }
        assert_ne!(contents[0], contents[1]);
    }

    #[test]
    fn every_kind_downloads_with_its_declared_size() {
        let dir = tempfile::tempdir().unwrap();
        let (mut camera, _) = fast();
        let files = list(&mut *camera);
        for kind in [FileKind::Raw, FileKind::Video] {
            let file = files.iter().find(|f| f.kind == kind).unwrap();
            let mut last = 0;
            let path = dir.path().join(&file.id.name);
            camera
                .download(&file.id, &path, &mut |done, total| {
                    assert_eq!(total, file.size);
                    last = done;
                    true
                })
                .unwrap();
            assert_eq!(last, file.size);
            let data = std::fs::read(&path).unwrap();
            assert_eq!(data.len() as u64, file.size);
            assert_eq!(&data[4..8], b"ftyp");
        }
    }

    #[test]
    fn live_view_reacts_to_exposure() {
        let (mut camera, _) = fast();
        let brightness = |camera: &mut dyn CameraBackend| {
            let frame = camera.preview_frame().unwrap();
            let image = image::load_from_memory(&frame).unwrap().to_luma8();
            image.pixels().map(|p| u64::from(p[0])).sum::<u64>() / u64::from(image.width())
        };
        let normal = brightness(&mut *camera);
        camera
            .set_config("iso", &ConfigValue::Choice("6400".into()))
            .unwrap();
        assert!(brightness(&mut *camera) > normal);
        camera
            .set_config("iso", &ConfigValue::Choice("400".into()))
            .unwrap();
        camera
            .set_config("shutterspeed", &ConfigValue::Choice("1/4000".into()))
            .unwrap();
        assert!(brightness(&mut *camera) < normal);
    }

    #[test]
    fn faults_are_injected() {
        let dir = tempfile::tempdir().unwrap();
        let (mut camera, _) = MockCamera::builder()
            .latency(0.0)
            .corrupt("IMG_0001.JPG")
            .truncate("IMG_0002.JPG")
            .failing("IMG_0003.JPG")
            .without_key("iso")
            .build();
        let files = list(&mut *camera);
        let mut fetch = |name: &str, to: &str| {
            let file = files.iter().find(|f| f.id.name == name).unwrap();
            let path = dir.path().join(to);
            camera
                .download(&file.id, &path, &mut |_, _| true)
                .map(|()| (std::fs::read(path).unwrap(), file.size))
        };
        let (one, size) = fetch("IMG_0001.JPG", "a").unwrap();
        let (two, _) = fetch("IMG_0001.JPG", "b").unwrap();
        assert_eq!(one.len() as u64, size);
        assert_ne!(one, two);
        let (short, size) = fetch("IMG_0002.JPG", "c").unwrap();
        assert!((short.len() as u64) < size);
        assert!(fetch("IMG_0003.JPG", "d").is_err());
        assert!(matches!(
            camera.set_config("iso", &ConfigValue::Choice("100".into())),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn invalid_settings_are_rejected() {
        let (mut camera, _) = fast();
        assert!(
            camera
                .set_config("iso", &ConfigValue::Choice("123".into()))
                .is_err()
        );
        assert!(
            camera
                .set_config("iso", &ConfigValue::Toggle(true))
                .is_err()
        );
        assert!(
            camera
                .set_config("lensname", &ConfigValue::Text("x".into()))
                .is_err()
        );
    }

    #[test]
    fn upload_and_delete_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("nota.txt");
        std::fs::write(&source, b"hola").unwrap();
        let (mut camera, _) = fast();
        camera.make_dir(DCIM, "102CANON").unwrap();
        let folder = format!("{DCIM}/102CANON");
        camera.upload(&folder, "nota.txt", &source).unwrap();
        let id = FileId {
            folder,
            name: "nota.txt".into(),
        };
        let copy = dir.path().join("copia");
        camera.download(&id, &copy, &mut |_, _| true).unwrap();
        assert_eq!(std::fs::read(copy).unwrap(), b"hola");
        assert!(camera.remove_dir(DCIM, "102CANON").is_err());
        camera.delete(&id).unwrap();
        camera.remove_dir(DCIM, "102CANON").unwrap();
    }
}
