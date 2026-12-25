//! Objeto de la lista de archivos de la cámara.
use canondox_core::{FileEntry, FileId, FileKind};
use chrono::NaiveDate;
use gtk::{glib, prelude::*, subclass::prelude::*};
use std::{
    cell::{Cell, OnceCell, RefCell},
    path::PathBuf,
};

mod imp {
    use super::*;

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::PhotoItem)]
    pub struct PhotoItem {
        pub entry: OnceCell<FileEntry>,
        pub local: RefCell<Option<PathBuf>>,
        pub sibling: glib::WeakRef<super::PhotoItem>,
        /// Ya existe una copia en el equipo.
        #[property(get, set)]
        pub downloaded: Cell<bool>,
        /// Primer elemento de su día en el orden actual.
        #[property(get, set)]
        pub starts_day: Cell<bool>,
        /// Representa a la pareja RAW+JPEG completa.
        #[property(get, set)]
        pub grouped: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PhotoItem {
        const NAME: &'static str = "CanondoxPhotoItem";
        type Type = super::PhotoItem;
    }

    #[glib::derived_properties]
    impl ObjectImpl for PhotoItem {}
}

glib::wrapper! {
    pub struct PhotoItem(ObjectSubclass<imp::PhotoItem>);
}

impl PhotoItem {
    pub fn new(entry: FileEntry) -> Self {
        let this: Self = glib::Object::new();
        let _ = this.imp().entry.set(entry);
        this
    }
    pub fn entry(&self) -> &FileEntry {
        self.imp()
            .entry
            .get()
            .expect("PhotoItem siempre se crea con su archivo")
    }
    pub fn id(&self) -> &FileId {
        &self.entry().id
    }
    pub fn kind(&self) -> FileKind {
        self.entry().kind
    }
    pub fn day(&self) -> Option<NaiveDate> {
        self.entry().modified.map(|m| m.date())
    }
    pub fn local(&self) -> Option<PathBuf> {
        self.imp().local.borrow().clone()
    }
    pub fn set_local(&self, path: Option<PathBuf>) {
        let has = path.is_some();
        self.imp().local.replace(path);
        if self.downloaded() != has {
            self.set_downloaded(has);
            // La celda de una pareja depende del estado de ambos archivos.
            if let Some(sibling) = self.sibling() {
                sibling.notify_downloaded();
            }
        }
    }
    /// El otro archivo de la misma toma (RAW si este es JPEG/HEIF y viceversa).
    pub fn sibling(&self) -> Option<PhotoItem> {
        self.imp().sibling.upgrade()
    }
    pub fn set_sibling(&self, other: Option<&PhotoItem>) {
        self.imp().sibling.set(other);
    }
}

/// Clave que comparten el RAW y el JPEG de una misma toma.
pub fn pair_key(id: &FileId) -> (String, String) {
    let stem = id
        .name
        .rsplit_once('.')
        .map_or(id.name.as_str(), |(s, _)| s);
    (id.folder.clone(), stem.to_ascii_uppercase())
}
