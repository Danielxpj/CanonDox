//! Búsqueda en sysfs de cámaras Canon que se presentan como accesorio de iPhone.
use std::{fs, path::Path};

pub(super) const USB_DEVICES: &str = "/sys/bus/usb/devices";
const CANON_VENDOR: &str = "04a9";
const IMAGE_CLASS: &str = "06";
const VENDOR_CLASS: &str = "ff";

/// Posición de un dispositivo en el bus, igual que en los puertos `usb:BBB,DDD` de libgphoto2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct UsbAddress {
    pub bus: u32,
    pub device: u32,
}

impl UsbAddress {
    pub fn from_port(port: &str) -> Option<Self> {
        let (bus, device) = port.strip_prefix("usb:")?.split_once(',')?;
        Some(Self {
            bus: bus.parse().ok()?,
            device: device.parse().ok()?,
        })
    }
}

fn attribute(dir: &Path, name: &str) -> Option<String> {
    fs::read_to_string(dir.join(name))
        .ok()
        .map(|s| s.trim().to_owned())
}

fn is_iphone_interface(name: &str) -> bool {
    name.eq_ignore_ascii_case("iAP Interface") || name.eq_ignore_ascii_case("com.canon.ic.ptpusb")
}

/// Canon conectadas cuyo menú USB está en «App para iPhone»: exponen interfaces de fabricante
/// con esos nombres y ninguna de clase imagen, así que libgphoto2 no puede hablar con ellas.
pub(super) fn iphone_mode_cameras(root: &Path) -> Vec<UsbAddress> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let dirs: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    let mut found = Vec::new();
    for device in &dirs {
        if attribute(device, "idVendor").as_deref() != Some(CANON_VENDOR) {
            continue;
        }
        let Some(name) = device.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let prefix = format!("{name}:");
        let mut image = false;
        let mut iphone = false;
        for interface in dirs.iter().filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&prefix))
        }) {
            match attribute(interface, "bInterfaceClass").as_deref() {
                Some(IMAGE_CLASS) => image = true,
                Some(VENDOR_CLASS) => {
                    iphone |=
                        attribute(interface, "interface").is_some_and(|n| is_iphone_interface(&n));
                }
                _ => {}
            }
        }
        if iphone && !image {
            let number = |attr| attribute(device, attr).and_then(|v| v.parse().ok());
            found.push(UsbAddress {
                bus: number("busnum").unwrap_or(0),
                device: number("devnum").unwrap_or(0),
            });
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, dir: &str, attributes: &[(&str, &str)]) {
        let dir = root.join(dir);
        fs::create_dir_all(&dir).unwrap();
        for (name, value) in attributes {
            fs::write(dir.join(name), format!("{value}\n")).unwrap();
        }
    }

    fn canon(root: &Path) {
        write(
            root,
            "1-2",
            &[
                ("idVendor", "04a9"),
                ("idProduct", "32a6"),
                ("busnum", "1"),
                ("devnum", "12"),
            ],
        );
    }

    #[test]
    fn detecta_modo_iphone() {
        let tmp = tempfile::tempdir().unwrap();
        canon(tmp.path());
        write(
            tmp.path(),
            "1-2:1.0",
            &[("bInterfaceClass", "ff"), ("interface", "iAP Interface")],
        );
        write(
            tmp.path(),
            "1-2:1.1",
            &[
                ("bInterfaceClass", "ff"),
                ("interface", "com.canon.ic.ptpusb"),
            ],
        );
        assert_eq!(
            iphone_mode_cameras(tmp.path()),
            [UsbAddress { bus: 1, device: 12 }]
        );
    }

    #[test]
    fn ignora_ptp_y_otros_dispositivos() {
        let tmp = tempfile::tempdir().unwrap();
        canon(tmp.path());
        write(
            tmp.path(),
            "1-2:1.0",
            &[("bInterfaceClass", "06"), ("interface", "PTP")],
        );
        write(tmp.path(), "1-3", &[("idVendor", "05ac")]);
        write(
            tmp.path(),
            "1-3:1.0",
            &[("bInterfaceClass", "ff"), ("interface", "iAP Interface")],
        );
        // «1-2.4» cuelga del mismo puerto, pero no es interfaz de «1-2».
        write(
            tmp.path(),
            "1-2.4:1.0",
            &[("bInterfaceClass", "ff"), ("interface", "iAP Interface")],
        );
        assert!(iphone_mode_cameras(tmp.path()).is_empty());
        assert!(iphone_mode_cameras(&tmp.path().join("no-existe")).is_empty());
    }

    #[test]
    fn interpreta_puertos() {
        assert_eq!(
            UsbAddress::from_port("usb:001,012"),
            Some(UsbAddress { bus: 1, device: 12 })
        );
        assert_eq!(UsbAddress::from_port("usb:"), None);
        assert_eq!(UsbAddress::from_port("disk:/mnt"), None);
    }
}
