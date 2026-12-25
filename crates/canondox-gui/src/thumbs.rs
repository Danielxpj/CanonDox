//! Miniaturas bajo demanda: memoria, disco y, en último caso, la cámara.
use crate::imaging;
use canondox_core::{
    FileEntry, FileId,
    session::{Command, Session},
};
use gtk::{gdk, gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant, SystemTime},
};

const MAX_SIDE: u32 = 400;
const MEMORY_LIMIT: usize = 96 << 20;
const DISK_LIMIT: u64 = 300 << 20;
/// Pocas a la vez: lo que ya no se ve se descarta aquí y no llega a ocupar a la cámara.
const IN_FLIGHT: usize = 4;
const STALE: Duration = Duration::from_secs(12);

/// Caché en memoria que descarta lo menos usado.
pub struct Lru<V> {
    map: HashMap<FileId, (V, usize, u64)>,
    tick: u64,
    used: usize,
    limit: usize,
}

impl<V: Clone> Lru<V> {
    pub fn new(limit: usize) -> Self {
        Self {
            map: HashMap::new(),
            tick: 0,
            used: 0,
            limit,
        }
    }
    pub fn get(&mut self, id: &FileId) -> Option<V> {
        self.tick += 1;
        let slot = self.map.get_mut(id)?;
        slot.2 = self.tick;
        Some(slot.0.clone())
    }
    pub fn insert(&mut self, id: FileId, value: V, cost: usize) {
        self.tick += 1;
        if let Some(old) = self.map.insert(id, (value, cost, self.tick)) {
            self.used -= old.1;
        }
        self.used += cost;
        if self.used <= self.limit {
            return;
        }
        // Se libera de a un quinto para no ordenar en cada inserción.
        let mut order: Vec<_> = self.map.iter().map(|(k, v)| (v.2, k.clone())).collect();
        order.sort_unstable();
        for (tick, id) in order {
            if self.used <= self.limit / 5 * 4 || tick == self.tick {
                break;
            }
            if let Some(old) = self.map.remove(&id) {
                self.used -= old.1;
            }
        }
    }
    pub fn clear(&mut self) {
        self.map.clear();
        self.used = 0;
    }
}

type Ready = Box<dyn Fn(&FileId, Option<&gdk::Texture>)>;

struct Inner {
    memory: RefCell<Lru<gdk::Texture>>,
    session: RefCell<Option<Session>>,
    camera: RefCell<String>,
    dir: PathBuf,
    wanted: RefCell<HashMap<FileId, FileEntry>>,
    queue: RefCell<VecDeque<FileId>>,
    in_flight: RefCell<HashMap<FileId, (Instant, FileEntry)>>,
    failed: RefCell<HashSet<FileId>>,
    ready: RefCell<Vec<Rc<Ready>>>,
    ticking: Cell<bool>,
}

#[derive(Clone)]
pub struct Thumbs(Rc<Inner>);

pub fn cache_dir() -> PathBuf {
    glib::user_cache_dir().join("canondox/miniaturas")
}

impl Thumbs {
    pub fn new() -> Self {
        let dir = cache_dir();
        let prune_dir = dir.clone();
        gio::spawn_blocking(move || prune(&prune_dir, DISK_LIMIT));
        Self(Rc::new(Inner {
            memory: RefCell::new(Lru::new(MEMORY_LIMIT)),
            session: RefCell::default(),
            camera: RefCell::default(),
            dir,
            wanted: RefCell::default(),
            queue: RefCell::default(),
            in_flight: RefCell::default(),
            failed: RefCell::default(),
            ready: RefCell::default(),
            ticking: Cell::new(false),
        }))
    }

    pub fn on_ready(&self, f: impl Fn(&FileId, Option<&gdk::Texture>) + 'static) {
        self.0.ready.borrow_mut().push(Rc::new(Box::new(f)));
    }

    pub fn set_session(&self, session: Option<Session>) {
        self.0.session.replace(session);
        self.0.in_flight.borrow_mut().clear();
        self.0.queue.borrow_mut().clear();
        self.0.wanted.borrow_mut().clear();
        self.0.failed.borrow_mut().clear();
        self.0.memory.borrow_mut().clear();
    }

    /// Identidad de la cámara para no mezclar los IMG_0001 de dos cuerpos.
    pub fn set_camera(&self, camera: &str) {
        self.0.camera.replace(camera.into());
    }

    pub fn cached(&self, id: &FileId) -> Option<gdk::Texture> {
        self.0.memory.borrow_mut().get(id)
    }

    /// Devuelve la miniatura si está en memoria; si no, la pide y avisará por `on_ready`.
    pub fn request(&self, entry: &FileEntry) -> Option<gdk::Texture> {
        if let Some(texture) = self.cached(&entry.id) {
            return Some(texture);
        }
        if self.0.failed.borrow().contains(&entry.id)
            || self
                .0
                .wanted
                .borrow_mut()
                .insert(entry.id.clone(), entry.clone())
                .is_some()
        {
            return None;
        }
        if self.0.in_flight.borrow().contains_key(&entry.id) {
            return None;
        }
        let this = self.clone();
        let id = entry.id.clone();
        let path = self.disk_path(entry);
        glib::spawn_future_local(async move {
            let found = gio::spawn_blocking(move || {
                let data = std::fs::read(path).ok()?;
                imaging::decode(&data, Some(MAX_SIDE), None)
            })
            .await
            .ok()
            .flatten();
            if let Some(pixels) = found {
                this.finish(&id, Some(pixels.into_texture()));
            } else if this.0.wanted.borrow().contains_key(&id) {
                this.0.queue.borrow_mut().push_back(id);
                this.pump();
            }
        });
        None
    }

    /// El elemento salió de la pantalla; si aún no se pidió a la cámara, no se pedirá.
    pub fn release(&self, id: &FileId) {
        self.0.wanted.borrow_mut().remove(id);
    }

    pub fn received(&self, id: &FileId, data: &[u8]) {
        let pending = self.0.in_flight.borrow_mut().remove(id);
        let path = pending.map(|(_, entry)| self.disk_path(&entry));
        let this = self.clone();
        let (id, data) = (id.clone(), data.to_vec());
        glib::spawn_future_local(async move {
            let pixels = gio::spawn_blocking(move || {
                let pixels = imaging::decode(&data, Some(MAX_SIDE), None)?;
                if let Some(path) = path
                    && let Err(e) = write_cache(&path, &data)
                {
                    tracing::debug!("miniatura sin guardar en caché: {e}");
                }
                Some(pixels)
            })
            .await
            .ok()
            .flatten();
            if pixels.is_none() {
                this.0.failed.borrow_mut().insert(id.clone());
            }
            this.finish(&id, pixels.map(imaging::Pixels::into_texture));
        });
        self.pump();
    }

    pub fn failed(&self, id: &FileId) {
        // Si la pidió otra página no dice nada de esta: la galería quizá pueda leerla después.
        if self.0.in_flight.borrow_mut().remove(id).is_none() {
            return;
        }
        self.0.failed.borrow_mut().insert(id.clone());
        self.finish(id, None);
        self.pump();
    }

    fn finish(&self, id: &FileId, texture: Option<gdk::Texture>) {
        self.0.wanted.borrow_mut().remove(id);
        if let Some(texture) = &texture {
            let cost = texture.width() as usize * texture.height() as usize * 3;
            self.0
                .memory
                .borrow_mut()
                .insert(id.clone(), texture.clone(), cost);
        }
        let listeners = self.0.ready.borrow().clone();
        for listener in listeners {
            listener(id, texture.as_ref());
        }
    }

    fn pump(&self) {
        let Some(session) = self.0.session.borrow().clone() else {
            return;
        };
        let mut in_flight = self.0.in_flight.borrow_mut();
        in_flight.retain(|_, (since, _)| since.elapsed() < STALE);
        let mut queue = self.0.queue.borrow_mut();
        while in_flight.len() < IN_FLIGHT {
            let Some(id) = queue.pop_front() else { break };
            if in_flight.contains_key(&id) {
                continue;
            }
            if let Some(entry) = self.0.wanted.borrow().get(&id) {
                in_flight.insert(id.clone(), (Instant::now(), entry.clone()));
                session.send(Command::Thumbnail(id));
            }
        }
        // Si la sesión descarta pedidos (CancelThumbnails) nadie volvería a llamar a pump.
        if !queue.is_empty() && !self.0.ticking.replace(true) {
            let this = self.clone();
            glib::timeout_add_local_once(Duration::from_secs(3), move || {
                this.0.ticking.set(false);
                this.pump();
            });
        }
    }

    fn disk_path(&self, entry: &FileEntry) -> PathBuf {
        let key = format!(
            "{}\n{}\n{}\n{}\n{:?}",
            self.0.camera.borrow(),
            entry.id.folder,
            entry.id.name,
            entry.size,
            entry.modified
        );
        let name = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, key.as_bytes())
            .map(String::from)
            .unwrap_or_default();
        self.0.dir.join(format!("{name}.img"))
    }
}

fn write_cache(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Renombrar evita que otra lectura vea una miniatura a medias.
    let partial = path.with_extension("part");
    std::fs::write(&partial, data)?;
    std::fs::rename(partial, path)
}

/// Borra lo más antiguo hasta que la caché quepa en `limit` bytes.
fn prune(dir: &Path, limit: u64) {
    let Ok(list) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = list
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((meta.modified().ok()?, meta.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort();
    for (_, size, path) in files {
        if total <= limit {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= size;
        }
    }
}

/// Bytes que ocupa la caché en disco.
pub fn disk_usage() -> u64 {
    std::fs::read_dir(cache_dir())
        .map(|d| {
            d.flatten()
                .filter_map(|e| e.metadata().ok())
                .map(|m| m.len())
                .sum()
        })
        .unwrap_or(0)
}

pub fn clear_disk() {
    prune(&cache_dir(), 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u32) -> FileId {
        FileId {
            folder: "/a".into(),
            name: format!("{n}"),
        }
    }

    #[test]
    fn lru_drops_least_used() {
        let mut lru = Lru::new(50);
        for n in 0..5 {
            lru.insert(id(n), n, 10);
        }
        assert_eq!(lru.get(&id(0)), Some(0));
        lru.insert(id(5), 5, 10);
        assert_eq!(lru.get(&id(0)), Some(0));
        assert_eq!(lru.get(&id(5)), Some(5));
        assert_eq!(lru.get(&id(1)), None);
        assert!(lru.used <= 50);
    }

    #[test]
    fn prune_keeps_recent() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..4u64 {
            let path = dir.path().join(format!("{n}.img"));
            std::fs::write(&path, [0; 100]).unwrap();
            let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1000 + n);
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(when)
                .unwrap();
        }
        prune(dir.path(), 200);
        assert!(!dir.path().join("0.img").exists());
        assert!(!dir.path().join("1.img").exists());
        assert!(dir.path().join("3.img").exists());
    }
}
