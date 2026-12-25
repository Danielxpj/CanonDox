mod download_support;
use canondox_core::history::History;
use download_support::entry;
use std::{fs, os::unix::ffi::OsStrExt, path::Path, process::Command};

fn temp() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("sub/history.db");
    (dir, db)
}

#[test]
fn la_identidad_usa_todos_los_datos() {
    let (dir, db) = temp();
    let h = History::open(&db).unwrap();
    let dest = dir
        .path()
        .join(std::ffi::OsStr::from_bytes(b"no-utf8-\xff.JPG"));
    fs::write(&dest, "12345").unwrap();
    let f = entry("100CANON", "IMG_0001.JPG", 5);
    h.record("r10", &f, &dest, "h").unwrap();
    h.record("r10", &f, &dest, "h").unwrap();
    assert_eq!(h.find("r10", &f).unwrap().as_deref(), Some(dest.as_path()));
    assert_eq!(h.find("otra", &f).unwrap(), None);
    let other = [
        entry("101CANON", "IMG_0001.JPG", 5),
        entry("100CANON", "IMG_0002.JPG", 5),
        entry("100CANON", "IMG_0001.JPG", 6),
        canondox_core::FileEntry {
            modified: None,
            ..f.clone()
        },
    ];
    for o in &other {
        assert_eq!(h.find("r10", o).unwrap(), None);
    }
    // Cambió de tamaño o desapareció.
    fs::write(&dest, "123").unwrap();
    assert_eq!(h.find("r10", &f).unwrap(), None);
    fs::remove_file(&dest).unwrap();
    assert_eq!(h.find("r10", &f).unwrap(), None);
}

#[test]
fn tamano_desconocido_usa_el_escrito() {
    let (dir, db) = temp();
    let h = History::open(&db).unwrap();
    let dest = dir.path().join("a");
    fs::write(&dest, "12345").unwrap();
    let mut f = entry("100CANON", "MVI_0001.MP4", 0);
    h.record("r10", &f, &dest, "h").unwrap();
    assert!(h.find("r10", &f).unwrap().is_some());
    f.modified = None;
    h.record("r10", &f, &dest, "h").unwrap();
    assert_eq!(h.find("r10", &f).unwrap(), None, "sin identidad fiable");
}

#[test]
fn una_ruta_reemplazada_deja_de_valer_para_la_foto_anterior() {
    let (dir, db) = temp();
    let h = History::open(&db).unwrap();
    let dest = dir.path().join("a");
    fs::write(&dest, "12345").unwrap();
    let a = entry("100CANON", "IMG_0001.JPG", 5);
    let b = entry("101CANON", "IMG_0001.JPG", 5);
    h.record("r10", &a, &dest, "a").unwrap();
    h.record("r10", &b, &dest, "b").unwrap();
    assert_eq!(h.find("r10", &a).unwrap(), None);
    assert!(h.find("r10", &b).unwrap().is_some());
}

#[test]
fn base_danada_o_mas_nueva_no_se_toca() {
    let (_dir, db) = temp();
    drop(History::open(&db).unwrap());
    let raw = rusqlite::Connection::open(&db).unwrap();
    let mode: String = raw
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    raw.pragma_update(None, "user_version", 99).unwrap();
    drop(raw);
    let e = History::open(&db).err().unwrap().to_string();
    assert!(e.contains("más nueva"), "{e}");
    let garbage = "esto no es sqlite ".repeat(100);
    fs::write(&db, &garbage).unwrap();
    assert!(History::open(&db).is_err());
    assert_eq!(fs::read_to_string(&db).unwrap(), garbage);
}

/// No prueba nada por sí sola: es el segundo proceso de `varios_procesos_a_la_vez`.
#[test]
fn proceso_hijo() {
    let Ok(db) = std::env::var("CANONDOX_TEST_DB") else {
        return;
    };
    let who = std::process::id();
    let h = History::open(Path::new(&db)).unwrap();
    for n in 0..50 {
        let f = entry("100CANON", &format!("{who}-{n}.JPG"), 5);
        let dest = format!("/no-existe/{who}/{n}");
        h.record("r10", &f, Path::new(&dest), "h").unwrap();
        h.find("r10", &f).unwrap();
    }
}

#[test]
fn varios_procesos_a_la_vez() {
    let (_dir, db) = temp();
    let children: Vec<_> = (0..4)
        .map(|_| {
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "proceso_hijo"])
                .env("CANONDOX_TEST_DB", &db)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    let raw = rusqlite::Connection::open(&db).unwrap();
    let count: i64 = raw
        .query_row("SELECT count(*) FROM downloads", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 200);
}
