//! Detección de la cámara en un hilo aparte.
//!
//! Se vigila sysfs, que no cuesta casi nada, y solo se consulta a libgphoto2 cuando cambia el
//! conjunto de dispositivos USB: preguntar sin parar despertaría a la cámara y competiría con gvfs.
use canondox_core::{CameraDescriptor, Error, gphoto};
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(1000);
/// Tras enchufarla, la cámara tarda en presentarse; se insiste un par de veces.
const SETTLE_TRIES: u32 = 3;
/// Sin sysfs (p. ej. en un contenedor) no hay aviso barato de cambios.
const BLIND_POLL: Duration = Duration::from_secs(6);

#[derive(Debug, Clone)]
pub enum Detection {
    Found(Vec<CameraDescriptor>),
    None,
    Iphone,
    Error(String),
}

#[derive(Debug, Clone, Copy)]
enum Order {
    Scan,
    Pause,
}

#[derive(Clone)]
pub struct Detector {
    orders: mpsc::Sender<Order>,
    pub results: async_channel::Receiver<Detection>,
}

impl Detector {
    pub fn spawn() -> std::io::Result<Self> {
        let (orders, rx) = mpsc::channel();
        let (tx, results) = async_channel::unbounded();
        std::thread::Builder::new()
            .name("deteccion".into())
            .spawn(move || run(&rx, &tx))?;
        Ok(Self { orders, results })
    }
    /// Busca ahora mismo y sigue vigilando.
    pub fn scan(&self) {
        let _ = self.orders.send(Order::Scan);
    }
    /// Deja de consultar mientras hay una sesión abierta.
    pub fn pause(&self) {
        let _ = self.orders.send(Order::Pause);
    }
}

fn run(orders: &mpsc::Receiver<Order>, results: &async_channel::Sender<Detection>) {
    let mut active = false;
    let mut seen: Option<Vec<String>> = None;
    let mut tries = 0;
    let mut last_blind = Instant::now();
    loop {
        match orders.recv_timeout(POLL) {
            Ok(Order::Scan) => {
                active = true;
                tries = 1;
            }
            Ok(Order::Pause) => active = false,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        if !active {
            continue;
        }
        let now = usb_devices(Path::new("/sys/bus/usb/devices"));
        if now.is_none() && last_blind.elapsed() > BLIND_POLL {
            tries = 1;
        }
        if now != seen {
            tries = SETTLE_TRIES;
            seen = now;
        }
        if tries == 0 {
            continue;
        }
        tries -= 1;
        last_blind = Instant::now();
        let found = match gphoto::detect() {
            Ok(list) if list.is_empty() => Detection::None,
            Err(Error::NoCamera) => Detection::None,
            Ok(list) => Detection::Found(list),
            Err(Error::IphoneMode) => Detection::Iphone,
            Err(e) => Detection::Error(e.to_string()),
        };
        if matches!(found, Detection::Found(_)) {
            tries = 0;
        }
        if results.send_blocking(found).is_err() {
            return;
        }
    }
}

/// Firma de los dispositivos conectados; `devnum` cambia cada vez que uno se vuelve a enchufar.
fn usb_devices(root: &Path) -> Option<Vec<String>> {
    let mut list: Vec<String> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let read = |f: &str| std::fs::read_to_string(e.path().join(f)).ok();
            let vendor = read("idVendor")?;
            Some(format!(
                "{}:{}:{}:{}",
                e.file_name().to_string_lossy(),
                vendor.trim(),
                read("idProduct")?.trim(),
                read("devnum")?.trim()
            ))
        })
        .collect();
    list.sort();
    Some(list)
}

/// Nodo del dispositivo para un puerto de libgphoto2 como "usb:001,007".
pub fn device_node(port: &str) -> Option<PathBuf> {
    let (bus, dev) = port.strip_prefix("usb:")?.split_once(',')?;
    let (bus, dev): (u32, u32) = (bus.parse().ok()?, dev.parse().ok()?);
    Some(PathBuf::from(format!("/dev/bus/usb/{bus:03}/{dev:03}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_to_node() {
        assert_eq!(
            device_node("usb:001,007"),
            Some(PathBuf::from("/dev/bus/usb/001/007"))
        );
        assert_eq!(device_node("demo"), None);
        assert_eq!(device_node("usb:"), None);
    }

    #[test]
    fn signature_changes_on_replug() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(usb_devices(&dir.path().join("nada")), None);
        let dev = dir.path().join("1-2");
        std::fs::create_dir(&dev).unwrap();
        std::fs::write(dev.join("idVendor"), "04a9\n").unwrap();
        std::fs::write(dev.join("idProduct"), "330a\n").unwrap();
        std::fs::write(dev.join("devnum"), "7\n").unwrap();
        let first = usb_devices(dir.path());
        assert_eq!(first, Some(vec!["1-2:04a9:330a:7".into()]));
        std::fs::write(dev.join("devnum"), "8\n").unwrap();
        assert_ne!(first, usb_devices(dir.path()));
    }
}
