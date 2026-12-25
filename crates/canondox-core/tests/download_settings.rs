use canondox_core::{
    download::{Conflict, DownloadOptions},
    settings::{Profile, Settings},
};
use std::{fs, path::Path};

fn backups(dir: &Path) -> Vec<String> {
    let mut found: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".bak-"))
        .map(|e| fs::read_to_string(e.path()).unwrap())
        .collect();
    found.sort();
    found
}

#[test]
fn ida_y_vuelta() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a/b/config.toml");
    assert_eq!(Settings::load(&path).unwrap(), Settings::default());
    assert!(!path.exists());
    let settings = Settings {
        active_profile: "Viajes".into(),
        profiles: vec![
            Settings::default().profiles.remove(0),
            Profile {
                name: "Viajes".into(),
                options: DownloadOptions {
                    destination: "~/Viajes \"2026\"".into(),
                    conflict: Conflict::Overwrite,
                    backup: Some("/run/media/x".into()),
                    hook: Some(vec!["notify-send".into(), "ñ".into()]),
                    ..Default::default()
                },
            },
        ],
        connect_on_start: false,
        thumbnail_size: 256,
    };
    settings.save(&path).unwrap();
    settings.save(&path).unwrap();
    assert_eq!(Settings::load(&path).unwrap(), settings);
    assert_eq!(settings.active().name, "Viajes");
    let left = fs::read_dir(path.parent().unwrap()).unwrap().count();
    assert_eq!(left, 1, "sin temporales ni respaldos");
}

#[test]
fn campos_que_faltan() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        "del_futuro = 1\nactive_profile = 'nada'\nthumbnail_size = 0\n\
         [[profiles]]\nname = 'A'\n[profiles.options]\nverify = false\n\
         [[profiles]]\nname = 'A'\n[[profiles]]\n",
    )
    .unwrap();
    let s = Settings::load(&path).unwrap();
    assert!(!s.profiles[0].options.verify);
    assert_eq!(
        s.profiles[0].options.template,
        DownloadOptions::default().template
    );
    let names: Vec<_> = s.profiles.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["A", "A (2)", "Sin nombre"]);
    assert_eq!(s.active_profile, "A");
    assert!(s.thumbnail_size > 0 && s.connect_on_start);
    fs::write(&path, "profiles = []").unwrap();
    assert_eq!(Settings::load(&path).unwrap().profiles.len(), 1);
}

#[test]
fn sin_perfiles_no_falla() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let empty = Settings {
        profiles: vec![],
        ..Default::default()
    };
    assert_eq!(empty.active().name, "Predeterminado");
    empty.save(&path).unwrap();
    assert_eq!(Settings::load(&path).unwrap().profiles.len(), 1);
}

#[test]
fn el_archivo_danado_se_conserva() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    for text in ["roto = [1", "thumbnail_size = 'grande'"] {
        fs::write(&path, text).unwrap();
        let (settings, notice) = Settings::load_or_default(&path);
        assert_eq!(settings, Settings::default());
        let notice = notice.unwrap();
        assert!(
            notice.contains(".bak-") && notice.contains("línea 1"),
            "{notice}"
        );
        assert!(!path.exists());
    }
    // Dañado después de cargar: guardar también lo aparta.
    fs::write(&path, "zzz").unwrap();
    Settings::default().save(&path).unwrap();
    assert_eq!(
        backups(dir.path()),
        ["roto = [1", "thumbnail_size = 'grande'", "zzz"]
    );
    assert!(Settings::load(&path).is_ok());
}

#[test]
fn respeta_enlaces_simbolicos() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("dotfiles.toml");
    let link = dir.path().join("config.toml");
    fs::write(&real, "").unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    Settings::default().save(&link).unwrap();
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert!(fs::read_to_string(&real).unwrap().contains("profiles"));
}

#[test]
fn el_destino_predeterminado_es_absoluto() {
    let destination = canondox_core::download::DownloadOptions::default().destination;
    assert!(destination.is_absolute(), "{}", destination.display());
}

#[test]
fn combina_lo_que_escribio_otro_programa() {
    let profile = |name: &str, session: &str| Profile {
        name: name.into(),
        options: DownloadOptions {
            session: session.into(),
            ..Default::default()
        },
    };
    let base = Settings {
        active_profile: "A".into(),
        profiles: vec![profile("A", ""), profile("B", ""), profile("C", "")],
        ..Default::default()
    };
    // Aquí: A cambia, C se borra, D es nuevo. En el disco: B cambia, E es nuevo, otra opción cambia.
    let mine = Settings {
        profiles: vec![profile("A", "mía"), profile("B", ""), profile("D", "")],
        thumbnail_size: 300,
        ..base.clone()
    };
    let disk = Settings {
        profiles: vec![
            profile("A", ""),
            profile("B", "suya"),
            profile("C", ""),
            profile("E", ""),
        ],
        connect_on_start: false,
        ..base.clone()
    };
    let merged = Settings::merged(&base, &mine, disk.clone());
    assert_eq!(
        merged.profiles,
        [
            profile("A", "mía"),
            profile("B", "suya"),
            profile("E", ""),
            profile("D", "")
        ]
    );
    assert_eq!(
        (merged.thumbnail_size, merged.connect_on_start),
        (300, false)
    );
    assert_eq!(Settings::merged(&base, &base, disk.clone()), disk);
    assert_eq!(Settings::merged(&base, &mine, base.clone()), mine);
}
