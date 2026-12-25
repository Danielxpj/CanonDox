//! Backend real contra controladores de libgphoto2 que no necesitan hardware.
//!
//! - `disco` y `destino_lleno`: controlador «Directory Browse» de la libgphoto2 del sistema.
//! - `camara_virtual`: cámara PTP emulada (Nikon D750) de una libgphoto2 compilada con
//!   `--enable-vusb`; `CANONDOX_VUSB_DIR` indica su prefijo y sin ella la prueba se omite.
//!
//! Cada prueba se relanza en un proceso propio: libgphoto2 lee `HOME`, `XDG_CONFIG_HOME` y la
//! ubicación de sus controladores del entorno, y no debe tocar los ajustes reales.
use canondox_core::{
    CameraBackend, CameraDescriptor, CameraSignal, ConfigKind, ConfigValue, Error, FileEntry,
    FileId, FileKind, gphoto,
};
use std::{
    env,
    ffi::{CStr, c_char},
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime},
};

const CHILD: &str = "CANONDOX_GPHOTO_CHILD";
const VUSB: &str = "CANONDOX_VUSB_DIR";

/// En el proceso hijo devuelve su directorio temporal; en el padre lo lanza y comprueba.
fn isolated(
    test: &str,
    mut command: Command,
    prepare: impl FnOnce(&Path, &mut Command),
) -> Option<PathBuf> {
    if let Some(dir) = env::var_os(CHILD) {
        return Some(dir.into());
    }
    let tmp = tempfile::tempdir().unwrap();
    command
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, tmp.path())
        .env("HOME", tmp.path())
        .env("LC_ALL", "C")
        // Zona sin horario de verano y distinta de UTC, para delatar errores de conversión.
        .env("TZ", "America/Bogota");
    for (variable, dir) in [
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
    ] {
        fs::create_dir(tmp.path().join(dir)).unwrap();
        command.env(variable, tmp.path().join(dir));
    }
    prepare(tmp.path(), &mut command);
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    print!("{}", String::from_utf8_lossy(&output.stdout));
    None
}

fn this_test() -> Command {
    Command::new(env::current_exe().unwrap())
}

fn jpeg(path: &Path, side: u32) {
    let mut state = 1u32;
    let noise = image::RgbImage::from_fn(side, side, |_, _| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        image::Rgb([(state >> 8) as u8, (state >> 16) as u8, (state >> 24) as u8])
    });
    noise.save(path).unwrap();
    // 2026-07-04 15:30:00 en la zona de la prueba (UTC-5).
    let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_783_197_000);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

fn open_disk(card: &Path) -> Box<dyn CameraBackend> {
    gphoto::open(Some(&CameraDescriptor {
        model: "Directory Browse".into(),
        port: format!("disk:{}", card.display()),
    }))
    .unwrap()
}

fn list(camera: &mut dyn CameraBackend) -> Vec<FileEntry> {
    let mut files = Vec::new();
    camera
        .list_files(&mut |batch| {
            assert!(!batch.is_empty() && batch.len() <= 64);
            files.extend(batch);
            true
        })
        .unwrap();
    files.sort_by(|a, b| a.id.cmp(&b.id));
    files
}

fn check_download(camera: &mut dyn CameraBackend, id: &FileId, original: &Path, dest: &Path) {
    let expected = fs::read(original).unwrap();
    let mut last = 0;
    camera
        .download(id, dest, &mut |done, total| {
            assert!(done >= last && done <= total);
            assert_eq!(total, expected.len() as u64);
            last = done;
            true
        })
        .unwrap();
    assert!(fs::read(dest).unwrap() == expected);
    assert_eq!(last, expected.len() as u64);

    // Un archivo que ya estaba en destino no se toca.
    assert!(matches!(
        camera.download(id, dest, &mut |_, _| true),
        Err(Error::Io(_))
    ));
    assert!(fs::read(dest).unwrap() == expected);
    fs::remove_file(dest).unwrap();

    check_cancel(camera, id, dest, 0);
}

/// Cancela en cuanto se hayan recibido `after` bytes.
fn check_cancel(camera: &mut dyn CameraBackend, id: &FileId, dest: &Path, after: u64) {
    let result = camera.download(id, dest, &mut |done, _| done < after);
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(!dest.exists());
}

#[test]
fn disco() {
    let Some(tmp) = isolated("disco", this_test(), |_, _| {}) else {
        return;
    };
    let card = tmp.join("card");
    let dcim = card.join("DCIM/100CANON");
    fs::create_dir_all(&dcim).unwrap();
    fs::create_dir_all(card.join("DCIM/101CANON")).unwrap();
    let original = dcim.join("IMG_0001.JPG");
    jpeg(&original, 700);
    for i in 0..150 {
        let name = format!("DCIM/101CANON/IMG_{i:04}.JPG");
        fs::write(card.join(name), [0xff, 0xd8]).unwrap();
    }
    let mut camera = open_disk(&card);
    let camera = camera.as_mut();

    let info = camera.info().unwrap();
    assert_eq!(info.model, "Directory Browse");
    assert!(info.capabilities.delete && info.capabilities.upload && info.capabilities.make_dir);
    assert!(!info.capabilities.capture_image && !info.capabilities.config);

    let storages = camera.storages().unwrap();
    assert_eq!(storages.len(), 1);
    assert_eq!(storages[0].path, "/");
    assert!(storages[0].capacity_bytes.unwrap() > 0 && !storages[0].read_only);

    let files = list(camera);
    assert_eq!(files.len(), 151);
    let first = files[0].clone();
    assert_eq!(first.id.folder, "/DCIM/100CANON");
    assert_eq!(first.id.name, "IMG_0001.JPG");
    assert_eq!(first.kind, FileKind::Jpeg);
    assert_eq!(first.size, original.metadata().unwrap().len());
    assert_eq!(first.modified.unwrap().to_string(), "2026-07-04 15:30:00");
    assert_eq!(camera.file_entry(&first.id).unwrap(), first);

    let mut calls = 0;
    let stopped = camera.list_files(&mut |_| {
        calls += 1;
        false
    });
    assert!(matches!(stopped, Err(Error::Cancelled)) && calls == 1);

    let dest = tmp.join("foto.part");
    check_download(camera, &first.id, &original, &dest);
    check_cancel(camera, &first.id, &dest, 1);

    let missing = FileId {
        folder: "/DCIM/100CANON".into(),
        name: "NO_EXISTE.JPG".into(),
    };
    assert!(camera.file_entry(&missing).is_err());
    assert!(camera.download(&missing, &dest, &mut |_, _| true).is_err());
    assert!(!dest.exists());
    // La imagen no trae miniatura incrustada; importa que falle sin arrastrar la sesión.
    assert!(camera.thumbnail(&first.id).is_err());

    let source = tmp.join("subida.jpg");
    jpeg(&source, 64);
    camera
        .upload("/DCIM/100CANON", "NUEVA.JPG", &source)
        .unwrap();
    assert!(fs::read(dcim.join("NUEVA.JPG")).unwrap() == fs::read(&source).unwrap());
    assert!(matches!(
        camera.upload("/", "../fuera.jpg", &source),
        Err(Error::InvalidPath(_))
    ));

    camera.make_dir("/DCIM", "102CANON").unwrap();
    assert!(card.join("DCIM/102CANON").is_dir());
    camera.remove_dir("/DCIM", "102CANON").unwrap();
    assert!(!card.join("DCIM/102CANON").exists());

    camera.delete(&first.id).unwrap();
    assert!(!original.exists());
    assert_eq!(list(camera).len(), 151);

    let timeout = Duration::from_millis(1);
    let iso = ConfigValue::Choice("100".into());
    for error in [
        camera.config().map(drop).unwrap_err(),
        camera.capture_image().map(drop).unwrap_err(),
        camera.trigger_capture().unwrap_err(),
        camera.preview_frame().map(drop).unwrap_err(),
        camera.wait_event(timeout).map(drop).unwrap_err(),
        camera.set_config("iso", &iso).unwrap_err(),
    ] {
        assert!(matches!(error, Error::Unsupported(_)), "{error:?}");
    }
}

/// Con el límite de tamaño de archivo del proceso, escribir falla igual que en un disco lleno.
/// Aunque el proceso esté en español, como el de GTK, los valores no se traducen.
#[test]
fn valores_sin_traducir() {
    unsafe extern "C" {
        fn setlocale(category: i32, locale: *const c_char) -> *mut c_char;
        fn dgettext(domain: *const c_char, text: *const c_char) -> *mut c_char;
    }
    const LC_ALL: i32 = 6;
    let Some(_) = isolated("valores_sin_traducir", this_test(), |_, command| {
        command.env("LC_ALL", "en_US.UTF-8").env("LANGUAGE", "es");
    }) else {
        return;
    };
    // SAFETY: proceso propio y cadenas terminadas en cero.
    if unsafe { setlocale(LC_ALL, c"".as_ptr()) }.is_null() {
        println!("omitida: falta el idioma en_US.UTF-8");
        return;
    }
    let _ = gphoto::detect();
    // SAFETY: ídem; `dgettext` devuelve memoria estática.
    let text =
        unsafe { CStr::from_ptr(dgettext(c"libgphoto2-6".as_ptr(), c"Memory card".as_ptr())) };
    assert_eq!(text, c"Memory card");
}

#[test]
fn destino_lleno() {
    let mut shell = Command::new("sh");
    shell
        .args(["-c", r#"trap '' XFSZ; ulimit -f 200; exec "$@""#, "sh"])
        .arg(env::current_exe().unwrap());
    let Some(tmp) = isolated("destino_lleno", shell, |tmp, _| {
        fs::create_dir(tmp.join("card")).unwrap();
        jpeg(&tmp.join("card/IMG_0001.JPG"), 700);
    }) else {
        return;
    };
    let mut camera = open_disk(&tmp.join("card"));
    let id = list(camera.as_mut())[0].id.clone();
    let dest = tmp.join("foto.part");
    let result = camera.download(&id, &dest, &mut |_, _| true);
    assert!(matches!(result, Err(Error::Io(_))), "{result:?}");
    assert!(!dest.exists());
}

fn subdirectory(root: &Path) -> Option<PathBuf> {
    fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
}

fn vusb_driver(prefix: &Path) -> Option<PathBuf> {
    subdirectory(&prefix.join("lib/libgphoto2_port"))
        .map(|d| d.join("vusb.so"))
        .filter(|p| p.exists())
}

#[test]
fn camara_virtual() {
    let prefix = PathBuf::from(env::var_os(VUSB).unwrap_or_default());
    let Some(driver) = vusb_driver(&prefix) else {
        eprintln!("omitida: {VUSB} no apunta a una libgphoto2 con vusb");
        return;
    };
    let Some(tmp) = isolated("camara_virtual", this_test(), |tmp, command| {
        // Solo vusb: con usb1 presente se vería el hardware real.
        let ports = tmp.join("ports");
        fs::create_dir(&ports).unwrap();
        symlink(driver, ports.join("vusb.so")).unwrap();
        let card = tmp.join("card/DCIM/100NIKON");
        fs::create_dir_all(&card).unwrap();
        jpeg(&card.join("DSC_0001.JPG"), 1400);
        let lib = prefix.join("lib");
        command
            .env("LD_LIBRARY_PATH", &lib)
            .env("IOLIBS", ports)
            .env("CAMLIBS", subdirectory(&lib.join("libgphoto2")).unwrap())
            .env("VCAMERADIR", tmp.join("card"));
    }) else {
        return;
    };
    let maps = fs::read_to_string("/proc/self/maps").unwrap();
    assert!(
        maps.contains(prefix.to_str().unwrap()),
        "se cargó otra copia de la biblioteca"
    );

    let cameras = gphoto::detect().unwrap();
    assert_eq!(cameras.len(), 1, "{cameras:?}");
    // Un número de dispositivo antiguo debe seguir encontrando la cámara.
    let stale = CameraDescriptor {
        port: "usb:001,099".into(),
        ..cameras[0].clone()
    };
    let mut camera = gphoto::open(Some(&stale)).unwrap();
    let camera = camera.as_mut();

    let info = camera.info().unwrap();
    assert_eq!(camera.storages().unwrap()[0].path, "/store_00010001");
    assert_eq!(info.port, cameras[0].port);
    assert!(info.capabilities.config && info.capabilities.capture_image);
    assert!(info.serial.is_some() && info.firmware.is_some() && info.battery.is_some());
    assert!(!info.summary.is_empty());

    let files = list(camera);
    let photo = files
        .iter()
        .find(|f| f.id.name == "DSC_0001.JPG")
        .unwrap()
        .clone();
    let original = tmp.join("card/DCIM/100NIKON/DSC_0001.JPG");
    // La cámara virtual tiene su reloj en UTC; se debe ver esa hora, no la del equipo.
    assert_eq!(photo.modified.unwrap().to_string(), "2026-07-04 20:30:00");
    assert!(photo.size > 1024 * 1024);
    let dest = tmp.join("foto.part");
    check_download(camera, &photo.id, &original, &dest);

    let tree = camera.config().unwrap();
    let mut choices = Vec::new();
    collect_choices(&tree.kind, &mut choices);
    let (name, value) = choices[0].clone();
    let choice = ConfigValue::Choice(value.clone());
    camera.set_config(&name, &choice).unwrap();
    let after = camera.config().unwrap();
    assert!(matches!(
        &after.find(&name).unwrap().kind,
        ConfigKind::Choice { value: v, .. } if *v == value
    ));
    let impossible = ConfigValue::Choice("imposible".into());
    assert!(matches!(
        camera.set_config(&name, &impossible),
        Err(Error::Camera(_))
    ));
    assert!(matches!(
        camera.set_config("no_existe", &impossible),
        Err(Error::Unsupported(_))
    ));

    let captured = camera.capture_image().unwrap();
    assert!(camera.file_entry(&captured).unwrap().size > 0);
    camera.download(&captured, &dest, &mut |_, _| true).unwrap();
    assert!(fs::read(&dest).unwrap() == fs::read(&original).unwrap());
    fs::remove_file(&dest).unwrap();

    assert!(matches!(camera.preview_frame(), Err(Error::Unsupported(_))));
    // Esta cámara no genera miniaturas; importa que la sesión siga viva.
    assert!(camera.thumbnail(&photo.id).is_err());
    assert!(camera.exif(&photo.id).is_err());

    camera.trigger_capture().unwrap();
    let mut added = None;
    let mut complete = false;
    for _ in 0..20 {
        match camera.wait_event(Duration::from_millis(100)).unwrap() {
            CameraSignal::FileAdded(id) => added = Some(id),
            CameraSignal::CaptureComplete => complete = true,
            _ => {}
        }
        if added.is_some() && complete {
            break;
        }
    }
    assert!(complete);
    let added = camera.file_entry(&added.unwrap()).unwrap();
    assert_ne!(added.id, captured);
    assert_eq!(added.size, photo.size);
    assert_eq!(added.modified, photo.modified);

    camera.delete(&captured).unwrap();
    assert!(!list(camera).iter().any(|f| f.id == captured));

    // Va al final: vusb ignora la petición PTP de cancelar y queda desincronizada.
    check_cancel(camera, &photo.id, &dest, 1);
}

/// Ajustes de opciones modificables, con un valor distinto del actual.
fn collect_choices(kind: &ConfigKind, out: &mut Vec<(String, String)>) {
    if let ConfigKind::Section { children } = kind {
        for child in children {
            if let ConfigKind::Choice { value, choices } = &child.kind
                && !child.read_only
                && let Some(other) = choices.iter().find(|c| *c != value)
            {
                out.push((child.name.clone(), other.clone()));
            }
            collect_choices(&child.kind, out);
        }
    }
}
