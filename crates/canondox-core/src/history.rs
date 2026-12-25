//! Registro SQLite de lo ya descargado, en `$XDG_DATA_HOME/canondox/history.db`.
use crate::{Error, FileEntry, Result};
use rusqlite::{Connection, ErrorCode, TransactionBehavior, params};
use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const SCHEMA_VERSION: i64 = 1;
/// La interfaz y la línea de comandos pueden escribir a la vez.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::History(e.to_string())
    }
}

pub struct History {
    db: Connection,
}
impl History {
    pub fn default_path() -> Result<PathBuf> {
        directories::BaseDirs::new()
            .map(|d| d.data_dir().join("canondox/history.db"))
            .ok_or_else(|| Error::History("no se pudo determinar la carpeta personal".into()))
    }

    /// Nunca borra ni recrea una base dañada: devuelve el error y la deja como está.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut db = Connection::open(path)?;
        db.busy_timeout(BUSY_TIMEOUT)?;
        enable_wal(&db)?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        migrate(&mut db)?;
        Ok(Self { db })
    }

    /// Destino más reciente que todavía existe con el tamaño que se escribió.
    ///
    /// La identidad incluye cámara, carpeta, nombre, tamaño y fecha (los nombres IMG_xxxx se
    /// repiten). Si la cámara no informa ni tamaño ni fecha no hay identidad fiable y es `None`.
    pub fn find(&self, camera: &str, file: &FileEntry) -> Result<Option<PathBuf>> {
        if file.size == 0 && file.modified.is_none() {
            return Ok(None);
        }
        let mut query = self.db.prepare_cached(
            "SELECT dest, bytes FROM downloads
             WHERE camera = ?1 AND folder = ?2 AND name = ?3 AND size = ?4 AND modified = ?5
             ORDER BY saved_at DESC, id DESC",
        )?;
        let rows = query.query_map(
            params![
                camera,
                file.id.folder,
                file.id.name,
                to_sql(file.size),
                modified(file)
            ],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, i64>(1)?)),
        )?;
        for row in rows {
            let (dest, bytes) = row?;
            let dest = PathBuf::from(OsStr::from_bytes(&dest));
            // Las versiones anteriores anotaban también los originales traídos solo para verlos.
            if is_temporary(&dest) {
                continue;
            }
            if std::fs::metadata(&dest).is_ok_and(|m| m.is_file() && to_sql(m.len()) == bytes) {
                return Ok(Some(dest));
            }
        }
        Ok(None)
    }

    /// Lo último que se guardó en `dest` fue otra foto.
    pub fn holds_other(&self, dest: &Path, camera: &str, file: &FileEntry) -> Result<bool> {
        let mut query = self.db.prepare_cached(
            "SELECT NOT (camera = ?2 AND folder = ?3 AND name = ?4 AND size = ?5 AND modified = ?6)
             FROM downloads WHERE dest = ?1",
        )?;
        let mut rows = query.query(params![
            dest.as_os_str().as_bytes(),
            camera,
            file.id.folder,
            file.id.name,
            to_sql(file.size),
            modified(file)
        ])?;
        Ok(match rows.next()? {
            Some(row) => row.get(0)?,
            None => false,
        })
    }

    pub fn record(&self, camera: &str, file: &FileEntry, dest: &Path, hash: &str) -> Result<()> {
        let bytes = std::fs::metadata(dest).map_or(file.size, |m| m.len());
        // `dest` es único: si otro archivo ocupó esa ruta, su registro anterior ya no es cierto.
        self.db
            .prepare_cached(
                "INSERT INTO downloads
                    (camera, folder, name, size, modified, dest, bytes, hash, saved_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT (dest) DO UPDATE SET
                    camera = excluded.camera, folder = excluded.folder, name = excluded.name,
                    size = excluded.size, modified = excluded.modified, bytes = excluded.bytes,
                    hash = excluded.hash, saved_at = excluded.saved_at",
            )?
            .execute(params![
                camera,
                file.id.folder,
                file.id.name,
                to_sql(file.size),
                modified(file),
                dest.as_os_str().as_bytes(),
                to_sql(bytes),
                hash,
                chrono::Utc::now().timestamp_millis(),
            ])?;
        Ok(())
    }
}

/// Está en la caché de CanonDox, que se borra sin avisar: no es una copia de la foto.
fn is_temporary(path: &Path) -> bool {
    directories::BaseDirs::new().is_some_and(|d| path.starts_with(d.cache_dir().join("canondox")))
}

fn to_sql(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn modified(file: &FileEntry) -> String {
    file.modified
        .map(|d| d.format("%Y-%m-%dT%H:%M:%S").to_string())
        .unwrap_or_default()
}

/// SQLite no siempre aplica `busy_timeout` al cambiar a WAL, así que se reintenta a mano.
fn enable_wal(db: &Connection) -> Result<()> {
    let deadline = Instant::now() + BUSY_TIMEOUT;
    loop {
        match db.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0)) {
            Ok(_) => return Ok(()),
            Err(e)
                if matches!(
                    e.sqlite_error_code(),
                    Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
                ) && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn migrate(db: &mut Connection) -> Result<()> {
    // Inmediata: dos procesos que abren a la vez no deben crear el esquema por duplicado.
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(Error::History(format!(
            "la base fue creada por una versión más nueva de CanonDox (esquema {version}); actualiza la aplicación"
        )));
    }
    if version < 1 {
        tx.execute_batch(
            "CREATE TABLE downloads (
                id INTEGER PRIMARY KEY,
                camera TEXT NOT NULL,
                folder TEXT NOT NULL,
                name TEXT NOT NULL,
                size INTEGER NOT NULL,
                modified TEXT NOT NULL,
                dest BLOB NOT NULL UNIQUE,
                bytes INTEGER NOT NULL,
                hash TEXT NOT NULL,
                saved_at INTEGER NOT NULL
             );
             CREATE INDEX downloads_identity
                ON downloads (camera, folder, name, size, modified);",
        )?;
    }
    if version != SCHEMA_VERSION {
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    tx.commit()?;
    Ok(())
}
