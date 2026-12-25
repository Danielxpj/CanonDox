use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

/// Identificador de un archivo dentro de la cámara.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FileId {
    pub folder: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Jpeg,
    Heif,
    Raw,
    Video,
    Audio,
    Other,
}

impl FileKind {
    pub fn from_name(name: &str) -> Self {
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "jpg" | "jpeg" => Self::Jpeg,
            "hif" | "heif" | "heic" => Self::Heif,
            "cr3" | "cr2" | "crw" | "dng" => Self::Raw,
            "mp4" | "mov" | "avi" | "crm" => Self::Video,
            "wav" => Self::Audio,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileEntry {
    pub id: FileId,
    pub kind: FileKind,
    pub size: u64,
    /// Hora de la cámara, sin zona horaria.
    pub modified: Option<NaiveDateTime>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraDescriptor {
    pub model: String,
    pub port: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Capabilities {
    pub capture_image: bool,
    pub trigger_capture: bool,
    pub live_view: bool,
    pub config: bool,
    pub delete: bool,
    pub upload: bool,
    pub make_dir: bool,
    pub remove_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraInfo {
    pub model: String,
    pub port: String,
    pub serial: Option<String>,
    pub firmware: Option<String>,
    pub lens: Option<String>,
    /// Texto que informa la cámara, p. ej. "75%".
    pub battery: Option<String>,
    pub summary: String,
    pub capabilities: Capabilities,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageInfo {
    pub path: String,
    pub label: String,
    pub capacity_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    pub free_images: Option<u64>,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "lowercase")]
pub enum ConfigValue {
    Text(String),
    Range(f32),
    Toggle(bool),
    Choice(String),
    /** segundos Unix */
    Date(i64),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ConfigKind {
    Section {
        children: Vec<ConfigNode>,
    },
    Text {
        value: String,
    },
    Range {
        value: f32,
        min: f32,
        max: f32,
        step: f32,
    },
    Toggle {
        value: Option<bool>,
    },
    Choice {
        value: String,
        choices: Vec<String>,
    },
    Date {
        value: i64,
    },
    Button,
}

/// Nodo del árbol de configuración. `name` es la clave de libgphoto2 (iso, aperture...).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigNode {
    pub name: String,
    pub label: String,
    pub read_only: bool,
    pub kind: ConfigKind,
}

impl ConfigNode {
    pub fn find(&self, name: &str) -> Option<&ConfigNode> {
        if self.name == name {
            return Some(self);
        }
        match &self.kind {
            ConfigKind::Section { children } => children.iter().find_map(|c| c.find(name)),
            _ => None,
        }
    }
}

/// Suceso que la cámara comunica por sí misma.
#[derive(Debug, Clone, PartialEq)]
pub enum CameraSignal {
    Timeout,
    FileAdded(FileId),
    CaptureComplete,
    Other(String),
}
