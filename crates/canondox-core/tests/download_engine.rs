mod download_support;
use canondox_core::{
    Error,
    download::{Conflict, DownloadOptions, Downloader, expand_home},
};
use download_support::*;
use std::{fs, io::ErrorKind, path::Path, time::Duration};

#[test]
fn guarda_con_fecha_y_sin_temporales() {
    let mut lab = Lab::new();
    lab.with_backup();
    let f = lab.add("100CANON", "IMG_0001.JPG", "contenido");
    let (path, deleted) = saved(lab.fetch(&mut lab.downloader(), &f));
    assert_eq!(path, lab.photo("IMG_0001.JPG"));
    assert_eq!(path, Downloader::preview(&lab.options, &f, "R10").unwrap());
    assert!(!deleted);
    for p in [&path, &lab.copy("IMG_0001.JPG")] {
        assert_eq!(read(p), "contenido");
        let time: chrono::DateTime<chrono::Local> =
            fs::metadata(p).unwrap().modified().unwrap().into();
        assert_eq!(Some(time.naive_local()), f.modified);
    }
    assert!(lab.camera.deleted.is_empty());
    lab.assert_no_parts();
}

#[test]
fn renombra_sin_pisar_y_reconoce_lo_identico() {
    let mut lab = Lab::new();
    lab.existing(&lab.photo("IMG_0001.JPG"), "otra foto");
    let f = lab.add("100CANON", "IMG_0001.JPG", "mi foto!!");
    let (path, _) = saved(lab.fetch(&mut lab.downloader(), &f));
    assert_eq!(path, lab.photo("IMG_0001-1.JPG"));
    assert_eq!(read(&lab.photo("IMG_0001.JPG")), "otra foto");
    // Otra vez, sin historial: encuentra la copia idéntica aunque esté renombrada.
    let (reason, _) = skipped(lab.fetch(&mut lab.downloader(), &f));
    assert!(reason.contains("IMG_0001-1.JPG"), "{reason}");
    assert!(!lab.photo("IMG_0001-2.JPG").exists());
    lab.assert_no_parts();
}

#[test]
fn renombrar_mantiene_la_misma_ruta_en_el_respaldo() {
    let mut lab = Lab::new();
    lab.with_backup();
    lab.existing(&lab.copy("IMG_0001.JPG"), "ajeno");
    let f = lab.add("100CANON", "IMG_0001.JPG", "foto");
    let (path, _) = saved(lab.fetch(&mut lab.downloader(), &f));
    assert_eq!(path, lab.photo("IMG_0001-1.JPG"));
    assert_eq!(read(&lab.copy("IMG_0001-1.JPG")), "foto");
    assert_eq!(read(&lab.copy("IMG_0001.JPG")), "ajeno");
}

#[test]
fn omitir_no_descarga_ni_borra() {
    let mut lab = Lab::new();
    lab.options.conflict = Conflict::Skip;
    let f = lab.add("100CANON", "IMG_0001.JPG", "nueva");
    lab.existing(&lab.photo("IMG_0001.JPG"), "vieja");
    skipped(lab.fetch(&mut lab.downloader(), &f));
    assert_eq!(lab.camera.downloads, 0);
    // Con borrado hay que comparar: mismo tamaño pero otro contenido no se borra.
    lab.options.delete_after = true;
    let (reason, deleted) = skipped(lab.fetch(&mut lab.downloader(), &f));
    assert!(reason.contains("distinto") && !deleted);
    assert_eq!(lab.camera.downloads, 1);
    assert!(lab.camera.deleted.is_empty());
    assert_eq!(read(&lab.photo("IMG_0001.JPG")), "vieja");
    // Contenido idéntico comparado: sí se borra.
    fs::write(lab.photo("IMG_0001.JPG"), "nueva").unwrap();
    assert!(skipped(lab.fetch(&mut lab.downloader(), &f)).1);
    assert_eq!(lab.camera.deleted, [f.id]);
    lab.assert_no_parts();
}

#[test]
fn omitir_completa_un_respaldo_que_falta() {
    let mut lab = Lab::new();
    lab.options.conflict = Conflict::Skip;
    let f = lab.add("100CANON", "IMG_0001.JPG", "foto");
    saved(lab.fetch(&mut lab.downloader(), &f));
    lab.with_backup();
    saved(lab.fetch(&mut lab.downloader(), &f));
    assert_eq!(read(&lab.copy("IMG_0001.JPG")), "foto");
}

#[test]
fn omitir_con_respaldo_ajeno_guarda_pero_no_borra() {
    let mut lab = Lab::new();
    lab.with_backup();
    lab.options.conflict = Conflict::Skip;
    lab.options.delete_after = true;
    lab.existing(&lab.copy("IMG_0001.JPG"), "ajeno");
    let f = lab.add("100CANON", "IMG_0001.JPG", "foto");
    let mut d = lab.downloader();
    assert!(!saved(lab.fetch(&mut d, &f)).1);
    assert_eq!(read(&lab.copy("IMG_0001.JPG")), "ajeno");
    assert!(lab.camera.deleted.is_empty());
    assert_eq!(d.take_warnings().len(), 2);
    assert!(d.take_warnings().is_empty());
}

#[test]
fn sobrescribir_reemplaza_solo_al_final() {
    let mut lab = Lab::new();
    lab.with_backup();
    lab.options.conflict = Conflict::Overwrite;
    lab.options.verify = false;
    let f = lab.add("100CANON", "IMG_0001.JPG", "nueva");
    let (main, copy) = (lab.photo("IMG_0001.JPG"), lab.copy("IMG_0001.JPG"));
    lab.existing(&main, "vieja");
    lab.existing(&copy, "vieja");
    lab.camera.midway = Some(Box::new(|_| Some(Error::Camera("fallo".into()))));
    failed(lab.fetch(&mut lab.downloader(), &f));
    assert_eq!(read(&main), "vieja");
    lab.camera.midway = None;
    saved(lab.fetch(&mut lab.downloader(), &f));
    assert_eq!(read(&main), "nueva");
    assert_eq!(read(&copy), "nueva");
    lab.assert_no_parts();
}

#[test]
fn sobrescribir_no_reemplaza_una_carpeta() {
    let mut lab = Lab::new();
    lab.options.conflict = Conflict::Overwrite;
    let f = lab.add("100CANON", "IMG_0001.JPG", "x");
    lab.existing(&lab.photo("IMG_0001.JPG/dentro"), "algo");
    failed(lab.fetch(&mut lab.downloader(), &f));
    assert_eq!(read(&lab.photo("IMG_0001.JPG/dentro")), "algo");
    lab.assert_no_parts();
}

#[test]
fn dos_fotos_con_el_mismo_nombre_no_se_pierden() {
    for conflict in [Conflict::Rename, Conflict::Skip, Conflict::Overwrite] {
        let mut lab = Lab::new();
        lab.options.conflict = conflict;
        lab.options.delete_after = true;
        let a = lab.add("100CANON", "IMG_0001.JPG", "aaaa");
        let b = lab.add("101CANON", "IMG_0001.JPG", "bbbb");
        let mut d = lab.downloader();
        assert!(saved(lab.fetch(&mut d, &a)).1);
        assert!(saved(lab.fetch(&mut d, &b)).1);
        assert_eq!(read(&lab.photo("IMG_0001.JPG")), "aaaa", "{conflict:?}");
        assert_eq!(read(&lab.photo("IMG_0001-1.JPG")), "bbbb", "{conflict:?}");
    }
}

/// Con descarga automática cada foto suele ser su propio lote, con un `Downloader` nuevo.
#[test]
fn dos_lotes_con_la_misma_ruta_no_se_pisan() {
    for history in [true, false] {
        let mut lab = Lab::new();
        lab.options.template = "{date}_{time}.{ext}".into();
        lab.options.conflict = Conflict::Overwrite;
        lab.options.delete_after = true;
        let a = lab.add("100CANON", "IMG_0001.JPG", "aaaa");
        let b = lab.add("100CANON", "IMG_0002.JPG", "bbbb");
        let make = |lab: &Lab| {
            if history {
                lab.with_history()
            } else {
                lab.downloader()
            }
        };
        let mut first = make(&lab);
        assert!(saved(lab.fetch(&mut first, &a)).1);
        let mut second = make(&lab);
        if !history {
            second.claims = first.claims;
        }
        assert!(saved(lab.fetch(&mut second, &b)).1);
        let root = lab.dir.path().join("fotos");
        assert_eq!(read(&root.join("2026-03-14_150926.JPG")), "aaaa");
        assert_eq!(read(&root.join("2026-03-14_150926-1.JPG")), "bbbb");
    }
}

#[test]
fn sobrescribir_actualiza_la_misma_foto_aunque_este_en_el_historial() {
    let mut lab = Lab::new();
    lab.options.conflict = Conflict::Overwrite;
    lab.options.skip_downloaded = false;
    let f = lab.add("100CANON", "IMG_0001.JPG", "foto");
    saved(lab.fetch(&mut lab.with_history(), &f));
    lab.existing(&lab.photo("IMG_0001.JPG"), "retocada");
    saved(lab.fetch(&mut lab.with_history(), &f));
    assert_eq!(read(&lab.photo("IMG_0001.JPG")), "foto");
    assert!(!lab.photo("IMG_0001-1.JPG").exists());
}

#[test]
fn solo_cuenta_como_copia_lo_comprobado() {
    let mut lab = Lab::new();
    lab.options.conflict = Conflict::Skip;
    let a = lab.add("100CANON", "IMG_0001.JPG", "aaaa");
    let b = lab.add("101CANON", "IMG_0001.JPG", "bbbb");
    let mut d = lab.with_history();
    saved(lab.fetch(&mut d, &a));
    assert!(d.copy_confirmed());
    // Otra sesión: el nombre está ocupado por otra foto del mismo tamaño.
    let mut d = lab.with_history();
    skipped(lab.fetch(&mut d, &b));
    assert!(!d.copy_confirmed());
    skipped(lab.fetch(&mut d, &a));
    assert!(d.copy_confirmed());
}

#[test]
fn lo_que_no_se_anota_no_cuenta_como_descargado() {
    let mut lab = Lab::new();
    let f = lab.add("100CANON", "IMG_0001.JPG", "foto");
    lab.options.record = false;
    saved(lab.fetch(&mut lab.with_history(), &f));
    lab.options.record = true;
    lab.options.destination = lab.dir.path().join("definitivo");
    let (path, _) = saved(lab.fetch(&mut lab.with_history(), &f));
    assert!(path.starts_with(lab.dir.path().join("definitivo")));
}

#[test]
fn la_camara_reutiliza_un_nombre_en_el_mismo_lote() {
    let mut lab = Lab::new();
    lab.options.conflict = Conflict::Overwrite;
    let a = lab.add("100CANON", "capt0000.jpg", "aaaa");
    let mut d = lab.downloader();
    saved(lab.fetch(&mut d, &a));
    let mut b = lab.add("100CANON", "capt0000.jpg", "bbbb");
    b.modified = "2026-03-14T15:09:40".parse().ok();
    saved(lab.fetch(&mut d, &b));
    assert_eq!(read(&lab.photo("capt0000.jpg")), "aaaa");
    assert_eq!(read(&lab.photo("capt0000-1.jpg")), "bbbb");
}

#[test]
fn omitida_por_historial_no_la_pisa_otra_del_lote() {
    let mut lab = Lab::new();
    lab.options.conflict = Conflict::Overwrite;
    let a = lab.add("100CANON", "IMG_0001.JPG", "aaaa");
    let b = lab.add("101CANON", "IMG_0001.JPG", "bbbb");
    saved(lab.fetch(&mut lab.with_history(), &a));
    let mut d = lab.with_history();
    skipped(lab.fetch(&mut d, &a));
    saved(lab.fetch(&mut d, &b));
    assert_eq!(read(&lab.photo("IMG_0001.JPG")), "aaaa");
}

#[test]
fn el_contador_nunca_pisa_lotes_anteriores() {
    let mut lab = Lab::new();
    lab.options.template = "{counter:4}.{ext}".into();
    lab.options.conflict = Conflict::Overwrite;
    let root = lab.dir.path().join("fotos");
    let a = lab.add("100CANON", "IMG_0001.JPG", "aaaa");
    let b = lab.add("100CANON", "IMG_0002.JPG", "bbbb");
    let c = lab.add("100CANON", "IMG_0003.JPG", "cccc");
    let mut d = lab.downloader();
    saved(lab.fetch(&mut d, &a));
    saved(lab.fetch(&mut d, &b));
    assert_eq!(d.counter, 3);
    let mut d = lab.downloader();
    skipped(lab.fetch(&mut d, &a));
    saved(lab.fetch(&mut d, &c));
    assert_eq!(d.counter, 4);
    for (name, content) in [("0001", "aaaa"), ("0002", "bbbb"), ("0003", "cccc")] {
        assert_eq!(read(&root.join(format!("{name}.JPG"))), content);
    }
}

#[test]
fn historial_solo_si_el_destino_sigue_completo() {
    let mut lab = Lab::new();
    lab.options.delete_after = true;
    let f = lab.add("100CANON", "IMG_0001.JPG", "foto");
    lab.camera.delete_error = Some(Error::Camera("protegida".into()));
    let mut d = lab.with_history();
    assert!(!saved(lab.fetch(&mut d, &f)).1);
    assert!(d.take_warnings()[0].contains("protegida"));
    // Omitida por historial: ni se descarga ni se borra.
    assert!(!skipped(lab.fetch(&mut lab.with_history(), &f)).1);
    assert_eq!(lab.camera.downloads, 1);
    // Copia truncada: vuelve a bajarla sin pisar la dañada.
    lab.options.delete_after = false;
    fs::write(lab.photo("IMG_0001.JPG"), "fo").unwrap();
    let (path, _) = saved(lab.fetch(&mut lab.with_history(), &f));
    assert_eq!(path, lab.photo("IMG_0001-1.JPG"));
    // Un respaldo pedido después se completa aunque la foto conste en el historial.
    lab.with_backup();
    saved(lab.fetch(&mut lab.with_history(), &f));
    assert_eq!(read(&lab.copy("IMG_0001-1.JPG")), "foto");
    skipped(lab.fetch(&mut lab.with_history(), &f));
    lab.options.skip_downloaded = false;
    let before = lab.camera.downloads;
    skipped(lab.fetch(&mut lab.with_history(), &f));
    assert_eq!(lab.camera.downloads, before + 1);
}

#[test]
fn borra_solo_con_todas_las_copias() {
    let mut lab = Lab::new();
    lab.with_backup();
    lab.options.delete_after = true;
    lab.options.verify = false;
    let f = lab.add("100CANON", "IMG_0001.JPG", "foto");
    assert!(saved(lab.fetch(&mut lab.downloader(), &f)).1);
    assert_eq!(lab.camera.deleted, std::slice::from_ref(&f.id));
    // Respaldo imposible: la principal queda, se informa el fallo y no se borra.
    lab.camera.deleted.clear();
    let g = lab.add("100CANON", "IMG_0002.JPG", "otra");
    fs::remove_dir_all(lab.dir.path().join("respaldo/2026")).unwrap();
    fs::write(lab.dir.path().join("respaldo/2026"), "").unwrap();
    let mut d = lab.with_history();
    let message = failed(lab.fetch(&mut d, &g));
    assert!(message.starts_with("se guardó en"), "{message}");
    assert_eq!(read(&lab.photo("IMG_0002.JPG")), "otra");
    assert!(lab.camera.deleted.is_empty());
    // Al arreglarlo, el reintento completa el respaldo y entonces sí borra.
    fs::remove_file(lab.dir.path().join("respaldo/2026")).unwrap();
    assert!(saved(lab.fetch(&mut d, &g)).1);
    assert_eq!(read(&lab.copy("IMG_0002.JPG")), "otra");
    lab.assert_no_parts();
}

#[test]
fn copias_que_son_el_mismo_archivo_no_cuentan_como_dos() {
    let mut lab = Lab::new();
    lab.with_backup();
    lab.options.delete_after = true;
    let f = lab.add("100CANON", "IMG_0001.JPG", "foto");
    lab.existing(&lab.photo("IMG_0001.JPG"), "foto");
    fs::create_dir_all(lab.copy("")).unwrap();
    fs::hard_link(lab.photo("IMG_0001.JPG"), lab.copy("IMG_0001.JPG")).unwrap();
    assert!(!skipped(lab.fetch(&mut lab.downloader(), &f)).1);
    assert!(lab.camera.deleted.is_empty());
}

#[test]
fn un_enlace_simbolico_no_cuenta_como_copia() {
    let mut lab = Lab::new();
    lab.options.delete_after = true;
    let f = lab.add("100CANON", "IMG_0001.JPG", "foto");
    let real = lab.dir.path().join("real.jpg");
    fs::write(&real, "foto").unwrap();
    fs::create_dir_all(lab.photo("")).unwrap();
    std::os::unix::fs::symlink(&real, lab.photo("IMG_0001.JPG")).unwrap();
    let (path, _) = saved(lab.fetch(&mut lab.downloader(), &f));
    assert_eq!(path, lab.photo("IMG_0001-1.JPG"));
}

#[test]
fn tamanos_desconocidos_o_incorrectos() {
    let mut lab = Lab::new();
    lab.options.delete_after = true;
    // El listado dice 0 pero la cámara luego informa el real.
    let mut a = lab.add("100CANON", "A.MP4", "video");
    a.size = 0;
    assert!(saved(lab.fetch(&mut lab.downloader(), &a)).1);
    // Nunca se conoce: se guarda y no se borra.
    let mut b = lab.add("100CANON", "B.MP4", "video b");
    b.size = 0;
    lab.camera.reported.insert(b.id.clone(), 0);
    let mut d = lab.downloader();
    assert!(!saved(lab.fetch(&mut d, &b)).1);
    assert!(d.take_warnings()[0].contains("tamaño"));
    // Transferencia incompleta que el driver da por buena.
    let c = lab.add("100CANON", "C.JPG", "incompleta");
    lab.camera.truncate = Some(4);
    let message = failed(lab.fetch(&mut lab.downloader(), &c));
    assert!(message.contains("4 bytes"), "{message}");
    lab.camera.truncate = Some(0);
    failed(lab.fetch(&mut lab.downloader(), &c));
    assert!(!lab.photo("C.JPG").exists());
    assert_eq!(lab.camera.deleted, [a.id]);
    lab.assert_no_parts();
}

#[test]
fn cancelar_en_cualquier_momento_no_deja_restos() {
    let mut lab = Lab::new();
    lab.options.delete_after = true;
    let f = lab.add("100CANON", "IMG_0001.JPG", "foto");
    let mut calls = 0;
    // Cancela en la llamada n-ésima hasta que una descarga llegue al final.
    for n in 0..100 {
        calls = 0;
        let mut d = lab.downloader();
        let result = d.fetch(&mut lab.camera, &f, &mut |_, _| {
            calls += 1;
            calls <= n
        });
        lab.assert_no_parts();
        match result {
            Err(Error::Cancelled) => {
                assert!(!lab.dir.path().join("fotos/2026").exists());
                assert!(lab.camera.deleted.is_empty());
            }
            other => {
                saved(other);
                break;
            }
        }
    }
    assert!((4..100).contains(&calls), "{calls}");
}

#[test]
fn errores_que_detienen_el_lote() {
    let mut lab = Lab::new();
    let f = lab.add("100CANON", "IMG_0001.JPG", "foto");
    lab.camera.midway = Some(Box::new(|_| Some(Error::Disconnected)));
    assert!(matches!(
        lab.fetch(&mut lab.downloader(), &f),
        Err(Error::Disconnected)
    ));
    lab.camera.midway = Some(Box::new(|_| Some(Error::Io(ErrorKind::StorageFull.into()))));
    let Err(Error::Io(e)) = lab.fetch(&mut lab.downloader(), &f) else {
        panic!("debía detener el lote");
    };
    assert_eq!(e.kind(), ErrorKind::StorageFull);
    assert!(e.to_string().contains("no queda espacio"));
    lab.camera.midway = Some(Box::new(|_| Some(Error::Camera("raro".into()))));
    failed(lab.fetch(&mut lab.downloader(), &f));
    lab.assert_no_parts();
    assert!(!lab.photo("").exists());
}

#[test]
fn destino_que_desaparece_no_se_recrea() {
    let mut lab = Lab::new();
    let f = lab.add("100CANON", "IMG_0001.JPG", "foto");
    let mut d = lab.downloader();
    fs::remove_dir_all(lab.dir.path().join("fotos")).unwrap();
    assert!(failed(lab.fetch(&mut d, &f)).contains("disponible"));
    assert!(!lab.dir.path().join("fotos").exists());
}

#[test]
fn otro_programa_crea_el_archivo_durante_la_descarga() {
    let mut lab = Lab::new();
    let f = lab.add("100CANON", "IMG_0001.JPG", "foto");
    let target = lab.photo("IMG_0001.JPG");
    let intruder = target.clone();
    lab.camera.midway = Some(Box::new(move |_| {
        fs::write(&intruder, "intruso").unwrap();
        None
    }));
    let (path, _) = saved(lab.fetch(&mut lab.downloader(), &f));
    assert_eq!(path, lab.photo("IMG_0001-1.JPG"));
    assert_eq!(read(&target), "intruso");
}

#[test]
fn programa_externo() {
    let mut lab = Lab::new();
    lab.options.delete_after = true;
    let log = lab.dir.path().join("log con espacios");
    let script = |body: &str| {
        Some(
            ["/bin/sh", "-c", body, "sh"]
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>(),
        )
    };
    lab.options.hook = script(&format!("printf %s \"$1\" > '{}'", log.display()));
    let f = lab.add("100CANON", "$(touch x);.JPG", "foto");
    let (path, deleted) = saved(lab.fetch(&mut lab.downloader(), &f));
    assert!(deleted);
    assert_eq!(read(&log), path.to_str().unwrap());

    // Un fallo se avisa, la foto sigue guardada y no se borra de la cámara.
    for (hook, text) in [
        (script("exit 3"), "código 3"),
        (Some(vec!["/no/existe".to_string()]), "no existe"),
        (script("sleep 30 & sleep 30"), "superó el límite"),
    ] {
        lab.options.hook = hook;
        let name = format!("{text}.JPG");
        let f = lab.add("100CANON", &name, &name);
        let mut d = lab.downloader();
        d.set_hook_timeout(Duration::from_millis(200));
        assert!(!saved(lab.fetch(&mut d, &f)).1);
        let warnings = d.take_warnings();
        assert!(warnings[0].contains(text), "{warnings:?}");
    }
    // Vacío equivale a no tener programa.
    lab.options.hook = Some(vec![]);
    let f = lab.add("100CANON", "Z.JPG", "z");
    let mut d = lab.downloader();
    assert!(saved(lab.fetch(&mut d, &f)).1);
    assert!(d.take_warnings().is_empty());
}

#[test]
fn si_el_programa_mueve_la_foto_no_se_borra() {
    let mut lab = Lab::new();
    lab.options.delete_after = true;
    lab.options.hook = Some(vec!["rm".into()]);
    let f = lab.add("100CANON", "IMG_0001.JPG", "foto");
    assert!(!saved(lab.fetch(&mut lab.downloader(), &f)).1);
    assert!(lab.camera.deleted.is_empty());
}

#[test]
fn opciones_no_validas() {
    let lab = Lab::new();
    let try_new = |change: &dyn Fn(&mut DownloadOptions)| {
        let mut o = lab.options.clone();
        change(&mut o);
        Downloader::new(o, String::new(), String::new(), None)
            .err()
            .map(|e| e.to_string())
    };
    assert!(try_new(&|_| {}).is_none());
    assert!(try_new(&|o| o.template = "{nada}".into()).is_some());
    assert!(try_new(&|o| o.destination = "".into()).is_some());
    assert!(try_new(&|o| o.destination = "~otro/fotos".into()).is_some());
    let same = try_new(&|o| o.backup = Some(o.destination.join("../fotos"))).unwrap();
    assert!(same.contains("respaldo"), "{same}");
}

#[test]
fn expande_la_carpeta_personal() {
    let home = directories::BaseDirs::new().unwrap().home_dir().to_owned();
    assert_eq!(expand_home(Path::new("~")).unwrap(), home);
    assert_eq!(
        expand_home(Path::new("~/a b/c")).unwrap(),
        home.join("a b/c")
    );
    assert_eq!(expand_home(Path::new("/x/~")).unwrap(), Path::new("/x/~"));
    let options = DownloadOptions {
        destination: "~/Fotos".into(),
        ..Lab::new().options
    };
    let path = Downloader::preview(&options, &entry("100CANON", "A.JPG", 1), "R10").unwrap();
    assert_eq!(path, home.join("Fotos/2026/A.JPG"));
}

/// Requiere un sistema de archivos pequeño en CANONDOX_SMALL_FS (p. ej. tmpfs de 3 MiB).
#[test]
#[ignore = "necesita CANONDOX_SMALL_FS"]
fn disco_lleno_real() {
    let small = std::env::var_os("CANONDOX_SMALL_FS").expect("CANONDOX_SMALL_FS");
    let small = Path::new(&small);
    let big = "x".repeat(8 << 20);
    let mut lab = Lab::new();
    lab.options.delete_after = true;
    let f = lab.add("100CANON", "IMG_0001.JPG", &big);
    lab.options.destination = small.join("fotos");
    let result = lab.fetch(&mut lab.downloader(), &f);
    assert!(matches!(&result, Err(Error::Io(e)) if e.kind() == ErrorKind::StorageFull));
    // libgphoto2 lo informaría como un error genérico.
    let filler = small.join("relleno");
    let path = filler.clone();
    lab.camera.midway = Some(Box::new(move |_| {
        let _ = fs::write(&path, vec![1; 8 << 20]);
        Some(Error::Camera("I/O problem".into()))
    }));
    let g = lab.add("100CANON", "IMG_0002.JPG", "corta");
    let result = lab.fetch(&mut lab.downloader(), &g);
    assert!(matches!(&result, Err(Error::Io(e)) if e.kind() == ErrorKind::StorageFull));
    lab.camera.midway = None;
    fs::remove_file(filler).unwrap();
    assert_eq!(fs::read_dir(small.join("fotos")).unwrap().count(), 0);
    // Respaldo lleno: la principal queda, no se borra y el lote se detiene.
    lab.options.destination = lab.dir.path().join("fotos");
    lab.options.backup = Some(small.join("respaldo"));
    let Err(Error::Io(e)) = lab.fetch(&mut lab.downloader(), &f) else {
        panic!("debía detener el lote");
    };
    assert_eq!(e.kind(), ErrorKind::StorageFull);
    assert!(e.to_string().starts_with("se guardó en"), "{e}");
    assert_eq!(
        fs::metadata(lab.photo("IMG_0001.JPG")).unwrap().len(),
        8 << 20
    );
    assert!(lab.camera.deleted.is_empty());
}

/// Lento: relee más de 4 GiB (el archivo es disperso, apenas ocupa disco).
#[test]
#[ignore = "lento"]
fn video_de_mas_de_4_gib() {
    let mut lab = Lab::new();
    lab.options.delete_after = true;
    let mut f = lab.add("100CANON", "MVI_0001.MP4", "xx");
    let len = (4u64 << 30) + 12345;
    f.size = u32::MAX.into();
    lab.camera.reported.insert(f.id.clone(), len);
    lab.camera.midway = Some(Box::new(move |dest| {
        let file = fs::File::options().write(true).open(dest).unwrap();
        file.set_len(len).unwrap();
        None
    }));
    let (path, deleted) = saved(lab.fetch(&mut lab.downloader(), &f));
    assert_eq!(fs::metadata(path).unwrap().len(), len);
    assert!(deleted);
}
