//! Cámara mínima con fallos programables.
#![allow(dead_code)]
use canondox_core::{
    CameraBackend, CameraInfo, CameraSignal, ConfigNode, ConfigValue, Error, FileEntry, FileId,
    FileKind, Result, StorageInfo,
    backend::Progress,
    download::{Conflict, DownloadOptions, Downloader, FileOutcome},
    history::History,
};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

pub type Hook = Box<dyn FnMut(&Path) -> Option<Error> + Send>;

#[derive(Default)]
pub struct Fake {
    pub content: HashMap<FileId, Vec<u8>>,
    /// Tamaño que informa `file_entry`; por defecto, el real.
    pub reported: HashMap<FileId, u64>,
    pub downloads: usize,
    pub deleted: Vec<FileId>,
    pub delete_error: Option<Error>,
    /// Se ejecuta tras escribir la mitad; puede devolver un error.
    pub midway: Option<Hook>,
    pub truncate: Option<usize>,
}

fn no<T>() -> Result<T> {
    Err(Error::Unsupported("prueba".into()))
}

impl CameraBackend for Fake {
    fn info(&mut self) -> Result<CameraInfo> {
        no()
    }
    fn storages(&mut self) -> Result<Vec<StorageInfo>> {
        no()
    }
    fn list_files(&mut self, _: &mut dyn FnMut(Vec<FileEntry>) -> bool) -> Result<()> {
        no()
    }
    fn file_entry(&mut self, id: &FileId) -> Result<FileEntry> {
        let real = self.content.get(id).map(|c| c.len() as u64);
        match self.reported.get(id).copied().or(real) {
            Some(size) => Ok(entry(&id.folder, &id.name, size)),
            None => no(),
        }
    }
    fn thumbnail(&mut self, _: &FileId) -> Result<Vec<u8>> {
        no()
    }
    fn exif(&mut self, _: &FileId) -> Result<Vec<u8>> {
        no()
    }
    fn download(&mut self, id: &FileId, dest: &Path, progress: Progress<'_>) -> Result<()> {
        self.downloads += 1;
        assert!(!dest.exists(), "el temporal no debe existir");
        let content = self
            .content
            .get(id)
            .ok_or(Error::Camera("no está".into()))?;
        let total = content.len() as u64;
        let end = self.truncate.unwrap_or(content.len());
        let mut out = fs::File::create_new(dest)?;
        let half = end / 2;
        out.write_all(&content[..half])?;
        if !progress(half as u64, total) {
            return Err(Error::Camera("interrumpida".into()));
        }
        if let Some(e) = self.midway.as_mut().and_then(|hook| hook(dest)) {
            return Err(e);
        }
        out.write_all(&content[half..end])?;
        progress(end as u64, total);
        Ok(())
    }
    fn upload(&mut self, _: &str, _: &str, _: &Path) -> Result<()> {
        no()
    }
    fn delete(&mut self, id: &FileId) -> Result<()> {
        match self.delete_error.take() {
            Some(e) => Err(e),
            None => {
                self.deleted.push(id.clone());
                Ok(())
            }
        }
    }
    fn make_dir(&mut self, _: &str, _: &str) -> Result<()> {
        no()
    }
    fn remove_dir(&mut self, _: &str, _: &str) -> Result<()> {
        no()
    }
    fn config(&mut self) -> Result<ConfigNode> {
        no()
    }
    fn set_config(&mut self, _: &str, _: &ConfigValue) -> Result<()> {
        no()
    }
    fn capture_image(&mut self) -> Result<FileId> {
        no()
    }
    fn trigger_capture(&mut self) -> Result<()> {
        no()
    }
    fn preview_frame(&mut self) -> Result<Vec<u8>> {
        no()
    }
    fn wait_event(&mut self, _: Duration) -> Result<CameraSignal> {
        no()
    }
}

pub fn entry(folder: &str, name: &str, size: u64) -> FileEntry {
    FileEntry {
        id: FileId {
            folder: format!("/store_00020001/DCIM/{folder}"),
            name: name.into(),
        },
        kind: FileKind::from_name(name),
        size,
        modified: "2026-03-14T15:09:26".parse().ok(),
        width: None,
        height: None,
    }
}

/// Entorno de prueba con destino, respaldo y opciones en una carpeta temporal.
pub struct Lab {
    pub dir: tempfile::TempDir,
    pub camera: Fake,
    pub options: DownloadOptions,
}
impl Lab {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let options = DownloadOptions {
            destination: dir.path().join("fotos"),
            template: "{year}/{name}.{ext}".into(),
            session: String::new(),
            conflict: Conflict::Rename,
            skip_downloaded: true,
            verify: true,
            backup: None,
            delete_after: false,
            hook: None,
            record: true,
        };
        Self {
            dir,
            camera: Fake::default(),
            options,
        }
    }
    pub fn add(&mut self, folder: &str, name: &str, content: &str) -> FileEntry {
        let file = entry(folder, name, content.len() as u64);
        self.camera
            .content
            .insert(file.id.clone(), content.as_bytes().to_vec());
        file
    }
    pub fn with_backup(&mut self) {
        self.options.backup = Some(self.dir.path().join("respaldo"));
    }
    pub fn downloader(&self) -> Downloader {
        Downloader::new(self.options.clone(), "serie1".into(), "R10".into(), None).unwrap()
    }
    pub fn with_history(&self) -> Downloader {
        let history = History::open(&self.dir.path().join("datos/history.db")).unwrap();
        Downloader::new(
            self.options.clone(),
            "serie1".into(),
            "R10".into(),
            Some(history),
        )
        .unwrap()
    }
    pub fn fetch(&mut self, d: &mut Downloader, file: &FileEntry) -> Result<(FileOutcome, bool)> {
        d.fetch(&mut self.camera, file, &mut |_, _| true)
    }
    pub fn photo(&self, relative: &str) -> PathBuf {
        self.dir.path().join("fotos/2026").join(relative)
    }
    pub fn copy(&self, relative: &str) -> PathBuf {
        self.dir.path().join("respaldo/2026").join(relative)
    }
    /// Escribe un archivo previo en el destino.
    pub fn existing(&self, path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    pub fn assert_no_parts(&self) {
        let mut pending = vec![self.dir.path().to_path_buf()];
        while let Some(dir) = pending.pop() {
            for e in fs::read_dir(dir).unwrap().flatten() {
                let name = e.file_name().into_string().unwrap();
                assert!(!name.ends_with(".part"), "quedó {name}");
                if e.path().is_dir() {
                    pending.push(e.path());
                }
            }
        }
    }
}

pub fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}
pub fn saved(result: Result<(FileOutcome, bool)>) -> (PathBuf, bool) {
    match result.unwrap() {
        (FileOutcome::Saved { path }, deleted) => (path, deleted),
        other => panic!("se esperaba Saved: {other:?}"),
    }
}
pub fn skipped(result: Result<(FileOutcome, bool)>) -> (String, bool) {
    match result.unwrap() {
        (FileOutcome::Skipped { reason }, deleted) => (reason, deleted),
        other => panic!("se esperaba Skipped: {other:?}"),
    }
}
pub fn failed(result: Result<(FileOutcome, bool)>) -> String {
    match result.unwrap() {
        (FileOutcome::Failed { message }, false) => message,
        other => panic!("se esperaba Failed: {other:?}"),
    }
}
