//! Pruebas de extremo a extremo: ejecutan el binario con la cámara simulada.
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read},
    path::Path,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;

struct Sandbox(TempDir);

impl Sandbox {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn path(&self) -> &Path {
        self.0.path()
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_canondox"));
        command
            .args(args)
            .current_dir(self.path())
            .env("HOME", self.path())
            .env("XDG_CONFIG_HOME", self.path().join("config"))
            .env("XDG_DATA_HOME", self.path().join("data"))
            .env("XDG_CACHE_HOME", self.path().join("cache"))
            .env_remove("CANONDOX_LOG")
            .stdin(Stdio::null());
        command
    }
    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }
    #[track_caller]
    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{args:?}: {}",
            stderr(&output)
        );
        String::from_utf8(output.stdout).unwrap()
    }
    #[track_caller]
    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ok(&[&["--demo", "--json"], args].concat())).unwrap()
    }
    #[track_caller]
    fn fails(&self, code: i32, args: &[&str]) -> String {
        let output = self.run(args);
        assert_eq!(
            output.status.code(),
            Some(code),
            "{args:?}: {}",
            stderr(&output)
        );
        stderr(&output)
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn names(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"]["name"].as_str().unwrap().to_owned())
        .collect()
}

fn records(text: &str) -> Vec<Value> {
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn files_under(path: &Path) -> usize {
    std::fs::read_dir(path).map_or(0, |entries| {
        entries
            .map(|e| e.unwrap().path())
            .map(|p| if p.is_dir() { files_under(&p) } else { 1 })
            .sum()
    })
}

fn signal(id: u32) {
    let status = Command::new("kill")
        .args(["-INT", &id.to_string()])
        .status()
        .unwrap();
    assert!(status.success());
}

// --- Sin cámara ni núcleo ---

#[test]
fn help_and_usage_errors() {
    let sandbox = Sandbox::new();
    assert!(sandbox.ok(&["--ayuda"]).contains("Comandos:"));
    assert!(sandbox.ok(&["descargar", "--help"]).contains("--simular"));
    assert!(sandbox.fails(2, &["descargra"]).contains("descargar"));
    assert!(sandbox.fails(2, &[]).contains("Uso:"));
    sandbox.fails(2, &["--demo", "borrar"]);
    sandbox.fails(2, &["--demo", "borrar", "--nuevas"]);
    sandbox.fails(2, &["--demo", "--camara", "x", "info"]);
    sandbox.fails(2, &["--demo", "--json", "vista", "--continuo"]);
}

#[test]
fn completions_for_every_shell() {
    let sandbox = Sandbox::new();
    for shell in ["bash", "zsh", "fish"] {
        assert!(sandbox.ok(&["completar", shell]).contains("descargar"));
    }
}

#[test]
fn token_help_lists_the_tokens() {
    let sandbox = Sandbox::new();
    assert!(sandbox.ok(&["plantilla"]).contains("{counter}"));
    let tokens: Value = serde_json::from_str(&sandbox.ok(&["--json", "plantilla"])).unwrap();
    assert!(tokens.as_array().unwrap().len() > 5);
}

#[test]
fn closed_stdout_ends_quietly() {
    let sandbox = Sandbox::new();
    let mut child = sandbox
        .command(&["completar", "bash"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(141), "{}", stderr(&output));
    assert_eq!(stderr(&output), "");
}

// --- Con el núcleo y la cámara simulada ---

#[test]
fn templates_and_profiles() {
    let sandbox = Sandbox::new();
    let example = sandbox.ok(&["plantilla", "{year}/{name}.{ext}"]);
    assert!(example.contains("2026/IMG_0042."), "{example}");
    sandbox.fails(2, &["plantilla", "{nada}"]);

    sandbox.ok(&[
        "perfiles",
        "guardar",
        "Viajes",
        "--destino",
        "/tmp/viajes",
        "--sesion",
        "Lima",
    ]);
    sandbox.fails(2, &["perfiles", "guardar", "Mal", "--plantilla", "{nada}"]);
    sandbox.ok(&["perfiles", "usar", "viajes"]);
    let list: Value = serde_json::from_str(&sandbox.ok(&["--json", "perfiles", "listar"])).unwrap();
    assert_eq!(list["active"], "Viajes");
    assert_eq!(list["profiles"].as_array().unwrap().len(), 2);
    assert!(sandbox.ok(&["perfiles", "mostrar"]).contains("Lima"));
    sandbox.ok(&["perfiles", "eliminar", "Viajes"]);
    sandbox.fails(2, &["perfiles", "eliminar", "Predeterminado"]);
}

#[test]
fn camera_information() {
    let sandbox = Sandbox::new();
    assert_eq!(sandbox.json(&["detectar"]).as_array().unwrap().len(), 1);
    let info = sandbox.json(&["info"]);
    assert!(info["camera"]["model"].as_str().unwrap().contains("R10"));
    assert!(!info["storages"].as_array().unwrap().is_empty());
    assert!(sandbox.ok(&["--demo", "info"]).contains("Modelo"));
    sandbox.ok(&["--demo", "reloj", "sincronizar"]);
}

#[test]
fn listing_and_filters() {
    let sandbox = Sandbox::new();
    let all = names(&sandbox.json(&["listar"]));
    assert!(!all.is_empty());
    let raw = names(&sandbox.json(&["listar", "--tipo", "raw"]));
    assert!(!raw.is_empty() && raw.len() < all.len());
    assert_eq!(names(&sandbox.json(&["listar", "--ultimas", "2"])).len(), 2);
    assert!(names(&sandbox.json(&["listar", "--desde", "2999-01-01"])).is_empty());
    assert!(sandbox.ok(&["--demo", "listar"]).starts_with("ARCHIVO"));
    sandbox.fails(5, &["--demo", "listar", "NO_EXISTE.JPG"]);
}

#[test]
fn downloads_once_and_simulates() {
    let sandbox = Sandbox::new();
    let destination = sandbox.path().join("fotos");
    let backup = sandbox.path().join("copia");
    let common = ["--destino", "fotos", "--ultimas", "2"];

    let plan = sandbox.json(&[&["descargar", "--simular"][..], &common].concat());
    assert_eq!(plan["files"].as_array().unwrap().len(), 2);
    assert_eq!(files_under(&destination), 0);

    let args = [&["descargar", "--respaldo", "copia"][..], &common].concat();
    let report = sandbox.json(&args);
    assert_eq!(report["summary"]["saved"], 2);
    assert_eq!(files_under(&destination), 2);
    assert_eq!(files_under(&backup), 2);
    let planned = plan["files"][0]["path"].as_str().unwrap();
    assert!(Path::new(planned).is_file(), "{planned}");

    let again = sandbox.json(&args);
    assert_eq!(again["summary"]["skipped"], 2);
    let total = names(&sandbox.json(&["listar"])).len();
    assert_eq!(
        names(&sandbox.json(&["listar", "--nuevas"])).len(),
        total - 2
    );
    assert_eq!(names(&sandbox.json(&["listar", "--descargadas"])).len(), 2);
}

#[test]
fn deleting_after_download_needs_confirmation() {
    let sandbox = Sandbox::new();
    let args = [
        "--demo",
        "--json",
        "descargar",
        "--ultimas",
        "1",
        "--destino",
        "fotos",
        "--borrar-tras-verificar",
    ];
    assert!(sandbox.fails(2, &args).contains("--si"));
    let report: Value =
        serde_json::from_str(&sandbox.ok(&[&args[..], &["--si"]].concat())).unwrap();
    assert_eq!(report["summary"]["deleted"], 1);
}

#[test]
fn deletion_is_guarded() {
    let sandbox = Sandbox::new();
    sandbox.fails(2, &["--demo", "borrar", "--ultimas", "1"]);
    sandbox.fails(2, &["--demo", "borrar", "*", "--si"]);
    let plan = sandbox.json(&["borrar", "--ultimas", "1", "--simular"]);
    assert_eq!(plan["simulated"], true);
    let report = sandbox.json(&["borrar", "--ultimas", "1", "--si"]);
    assert_eq!(report["deleted"].as_array().unwrap().len(), 1);
    assert!(report["remaining"].as_array().unwrap().is_empty());
}

#[test]
fn capture_with_and_without_download() {
    let sandbox = Sandbox::new();
    let shots = records(&sandbox.ok(&["--demo", "--json", "capturar", "-n", "2"]));
    assert_eq!(shots.len(), 2);
    sandbox.ok(&["--demo", "capturar", "--descargar", "--destino", "fotos"]);
    assert!(files_under(&sandbox.path().join("fotos")) >= 1);
}

#[test]
fn settings() {
    let sandbox = Sandbox::new();
    assert!(
        !sandbox
            .json(&["ajustes", "listar"])
            .as_array()
            .unwrap()
            .is_empty()
    );
    let iso = sandbox.json(&["ajustes", "ver", "iso"]);
    let choice = iso["kind"]["choices"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    let changed = sandbox.json(&["ajustes", "poner", "iso", &choice]);
    assert_eq!(changed["value"]["value"], choice.as_str());
    sandbox.fails(2, &["--demo", "ajustes", "poner", "iso", "nada"]);
    sandbox.fails(2, &["--demo", "ajustes", "ver", "no_existe"]);
}

#[test]
fn sequences() {
    let sandbox = Sandbox::new();
    for args in [
        &["timelapse", "--intervalo", "100ms", "-n", "2"][..],
        &["bracketing", "-n", "3", "--salto", "1"],
        &["apilado", "-n", "2", "--espera", "0"],
        &["bulb", "--exposicion", "200ms"],
    ] {
        let text = sandbox.ok(&[&["--demo", "--json", "secuencia"], args].concat());
        let last = records(&text).pop().unwrap();
        assert_eq!(last["event"], "finished", "{args:?}");
        assert_eq!(last["cancelled"], false, "{args:?}");
    }
}

#[test]
fn live_view_and_movie() {
    let sandbox = Sandbox::new();
    sandbox.ok(&["--demo", "vista", "--salida", "v.jpg"]);
    let frame = std::fs::read(sandbox.path().join("v.jpg")).unwrap();
    assert!(frame.starts_with(&[0xff, 0xd8]));
    sandbox.fails(2, &["--demo", "vista", "--salida", "v.jpg"]);
    let stream = sandbox.run(&["--demo", "vista", "--continuo", "--cuadros", "3"]);
    assert!(stream.status.success() && stream.stdout.starts_with(&[0xff, 0xd8]));
    sandbox.ok(&["--demo", "video", "iniciar", "--duracion", "200ms"]);
    sandbox.ok(&["--demo", "video", "detener"]);
}

#[test]
fn uploads_and_folders() {
    let sandbox = Sandbox::new();
    std::fs::write(sandbox.path().join("LOGO.JPG"), b"\xff\xd8\xff\xd9").unwrap();
    let list = sandbox.json(&["listar"]);
    let folder = list[0]["id"]["folder"].as_str().unwrap().to_owned();
    let report = sandbox.json(&["subir", "LOGO.JPG", "--carpeta", &folder]);
    assert_eq!(report["processed"], 1);
    sandbox.fails(2, &["--demo", "subir", "NO.JPG", "--carpeta", &folder]);
    let parent = folder.rsplit_once('/').unwrap().0;
    sandbox.ok(&["--demo", "carpeta", "crear", &format!("{parent}/200VIAJE")]);
    sandbox.fails(1, &["--demo", "carpeta", "eliminar", &folder, "--si"]);
}

#[test]
fn ctrl_c_ends_tether_cleanly() {
    let sandbox = Sandbox::new();
    let mut child = sandbox
        .command(&["--demo", "--json", "tether", "--destino", "fotos"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // El aviso de espera confirma que la descarga automática ya está activa.
    let mut seen = Vec::new();
    let mut byte = [0];
    let source = child.stderr.as_mut().unwrap();
    while !String::from_utf8_lossy(&seen).contains("Ctrl+C") {
        assert_eq!(source.read(&mut byte).unwrap(), 1);
        seen.push(byte[0]);
    }
    let start = Instant::now();
    signal(child.id());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(start.elapsed() < Duration::from_secs(8));
    let last = records(std::str::from_utf8(&output.stdout).unwrap())
        .pop()
        .unwrap();
    assert_eq!(last["event"], "finished");
}

#[test]
fn interrupted_timelapse_keeps_its_photos() {
    let sandbox = Sandbox::new();
    let mut child = sandbox
        .command(&[
            "--demo",
            "--json",
            "secuencia",
            "timelapse",
            "--intervalo",
            "300ms",
            "--descargar",
            "--destino",
            "fotos",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut shots = 0;
    let mut saved = 0;
    while let Some(Ok(line)) = lines.next() {
        let event: Value = serde_json::from_str(&line).unwrap();
        if event["event"] == "captured" {
            shots += 1;
            if shots == 2 {
                signal(child.id());
            }
        } else if event["status"] == "saved" {
            saved += 1;
        }
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(saved >= shots, "{saved} de {shots}");
    assert_eq!(files_under(&sandbox.path().join("fotos")), saved);
}

#[test]
fn closed_reader_stops_the_stream() {
    let sandbox = Sandbox::new();
    let mut child = sandbox
        .command(&["--demo", "vista", "--continuo"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut start = [0; 2];
    let mut stdout = child.stdout.take().unwrap();
    stdout.read_exact(&mut start).unwrap();
    drop(stdout);
    let output = child.wait_with_output().unwrap();
    assert_eq!(start, [0xff, 0xd8]);
    assert_eq!(output.status.code(), Some(141), "{}", stderr(&output));
}

#[test]
fn a_bulb_photo_is_downloaded() {
    let sandbox = Sandbox::new();
    let args = "--demo secuencia bulb --exposicion 300ms --descargar --destino fotos";
    sandbox.ok(&args.split(' ').collect::<Vec<_>>());
    assert_eq!(files_under(&sandbox.path().join("fotos")), 2);
}

#[test]
fn interrupted_captures_are_accounted_for() {
    let sandbox = Sandbox::new();
    let args = "--demo capturar -n 200 --descargar --destino fotos";
    let mut child = sandbox
        .command(&args.split(' ').collect::<Vec<_>>())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    while let Some(Ok(line)) = lines.next() {
        if line.starts_with("Disparo 2/") {
            signal(child.id());
        }
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(130), "{}", stderr(&output));
}
