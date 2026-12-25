//! Acciones que las páginas piden a la ventana, sin conocerse entre sí.
use crate::item::PhotoItem;
use canondox_core::{FileEntry, FileId, download::DownloadOptions, session::Command};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

pub enum Act {
    Send(Command),
    Toast(String),
    /// Muestra la foto en grande.
    Open(PhotoItem),
    /// Descarga con el perfil activo, o con `options` si se indican.
    Download {
        files: Vec<FileEntry>,
        options: Option<Box<DownloadOptions>>,
    },
    /// Pregunta la carpeta y descarga allí.
    DownloadTo(Vec<FileEntry>),
    /// Pide confirmación y elimina de la cámara.
    Delete(Vec<PhotoItem>),
    /// Elimina de la cámara lo ya confirmado, después de las descargas pedidas antes.
    DeleteConfirmed(Vec<FileId>),
    /// Trae el original a la caché para verlo en grande.
    FetchOriginal(FileEntry),
    SelectionChanged,
    ShowPage(&'static str),
    OpenPath(PathBuf),
    RevealPath(PathBuf),
}

type Handler = Rc<dyn Fn(Act)>;

#[derive(Clone, Default)]
pub struct Bus(Rc<RefCell<Option<Handler>>>);

impl Bus {
    pub fn connect(&self, handler: impl Fn(Act) + 'static) {
        self.0.replace(Some(Rc::new(handler)));
    }
    pub fn send(&self, act: Act) {
        let handler = self.0.borrow().clone();
        if let Some(handler) = handler {
            handler(act);
        }
    }
    pub fn toast(&self, text: impl Into<String>) {
        self.send(Act::Toast(text.into()));
    }
}
