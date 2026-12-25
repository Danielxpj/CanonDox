//! Detección, información y reloj.
use super::App;
use crate::{
    client::Client,
    failure::{NO_CAMERA, OK, Outcome},
    format::{self, Align},
    output::{Output, note},
};
use canondox_core::{
    CameraDescriptor, CameraInfo, Error, StorageInfo, gphoto, mock, session::Command,
};
use serde::Serialize;

pub fn detect(app: &mut App) -> Outcome {
    let cameras = if app.global.demo {
        let info = mock::open()?.info()?;
        vec![CameraDescriptor {
            model: info.model,
            port: info.port,
        }]
    } else {
        match gphoto::detect() {
            Err(Error::NoCamera) => Vec::new(),
            result => result?,
        }
    };
    show_cameras(&mut app.out, &cameras)
}

fn show_cameras(out: &mut Output, cameras: &[CameraDescriptor]) -> Outcome {
    if out.json {
        out.document(&cameras)?;
    } else if !cameras.is_empty() {
        let rows: Vec<_> = cameras
            .iter()
            .map(|c| vec![c.model.clone(), c.port.clone()])
            .collect();
        out.text(&format::table(
            &[("MODELO", Align::Left), ("PUERTO", Align::Left)],
            &rows,
        ))?;
    }
    if cameras.is_empty() {
        note(&format!("{}.", Error::NoCamera));
        return Ok(NO_CAMERA);
    }
    Ok(OK)
}

pub fn info(client: &mut Client, out: &mut Output) -> Outcome {
    #[derive(Serialize)]
    struct Report<'a> {
        camera: &'a Option<CameraInfo>,
        storages: &'a [StorageInfo],
    }
    if out.json {
        out.document(&Report {
            camera: &client.info,
            storages: &client.storages,
        })?;
    } else if let Some(info) = &client.info {
        out.text(&describe(info, &client.storages))?;
    }
    Ok(OK)
}

fn describe(info: &CameraInfo, storages: &[StorageInfo]) -> String {
    let unknown = || "—".to_owned();
    let mut lines = vec![
        ("Modelo", info.model.clone()),
        ("Puerto", info.port.clone()),
        ("Serie", info.serial.clone().unwrap_or_else(unknown)),
        ("Firmware", info.firmware.clone().unwrap_or_else(unknown)),
        ("Objetivo", info.lens.clone().unwrap_or_else(unknown)),
        ("Batería", info.battery.clone().unwrap_or_else(unknown)),
    ];
    let c = &info.capabilities;
    let supported: Vec<_> = [
        (c.capture_image, "capturar"),
        (c.trigger_capture, "disparar"),
        (c.live_view, "vista en vivo"),
        (c.config, "ajustes"),
        (c.delete, "borrar"),
        (c.upload, "subir"),
        (c.make_dir, "crear carpetas"),
        (c.remove_dir, "eliminar carpetas"),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .map(|(_, name)| *name)
    .collect();
    lines.push(("Funciones", supported.join(", ")));
    for storage in storages {
        let mut text = match (storage.free_bytes, storage.capacity_bytes) {
            (Some(free), Some(total)) => {
                format!("{} libres de {}", format::size(free), format::size(total))
            }
            (Some(free), None) => format!("{} libres", format::size(free)),
            _ => "espacio desconocido".into(),
        };
        if let Some(images) = storage.free_images {
            text += &format!(", unas {images} fotos");
        }
        if storage.read_only {
            text += ", solo lectura";
        }
        lines.push((
            "Tarjeta",
            format!("{} {}: {text}", storage.label, storage.path),
        ));
    }
    lines
        .iter()
        .map(|(name, value)| format!("{name:<10} {}\n", value.trim()))
        .collect()
}

pub fn sync_clock(client: &mut Client, out: &mut Output) -> Outcome {
    let notice = client.settle_ok(Command::SyncClock)?;
    done(
        out,
        &serde_json::json!({ "clock": "synchronized" }),
        &notice.unwrap_or_else(|| "Reloj sincronizado con el equipo".into()),
    )
}

/// Confirma una acción simple en el formato pedido.
pub fn done(out: &mut Output, value: &serde_json::Value, text: &str) -> Outcome {
    if out.json {
        out.document(value)?;
    } else {
        out.text(text)?;
    }
    Ok(OK)
}
