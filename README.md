# CanonDox

**English** · [Español](README.es.md)

Download photos from your Canon camera over USB and control it from Linux: gallery, tethered shooting,
live view, camera settings and timelapse. A free, open-source alternative to EOS Utility for Linux,
written in Rust on top of [libgphoto2](http://www.gphoto.org/).

It ships two programs that share the same core:

- **`canondox-gui`**: a desktop app (GTK 4 and libadwaita).
- **`canondox`**: a command line tool that works well in scripts.

It is built for the **Canon EOS R10**. Other EOS cameras supported by libgphoto2 should work.

> **Status:** photo downloads in version 0.1.0 have been tested with a **physical EOS R10**. The other
> features have only been confirmed with a simulated camera and libgphoto2's virtual cameras. Read
> [Known limits](#known-limits) before trusting it with photos you cannot retake.
>
> **Language:** the app, its commands and its messages are currently **in Spanish only**.

![Gallery with filters by day, folder and type](docs/galeria.png)

## Features

**Download**

- Gallery with thumbnails, filters by day, folder and type, and RAW+JPEG pairs grouped together.
- Path templates with live preview, and profiles to save each setup.
- Reads every copy back and compares its contents; can write a second backup copy.
- Remembers what you already downloaded, and lets you cancel and retry.
- When you delete from the camera, keeps any photo whose pending download fails or is cancelled.
- Optional: delete only verified photos from the camera, and run a program for each photo.

**Control the camera**

- Live view with grid, histogram, zebra, focus peaking and zoom.
- Shutter, autofocus, motorized focus, and video recording to the card.
- Tethering: downloads each photo as you shoot.
- Sequences: timelapse, bracketing, focus stacking and bulb.
- Every setting the camera exposes, with search and presets, plus copyright fields and clock.
- Upload files, delete them and create folders on the card.

| Downloads and templates | Live view |
|---|---|
| ![Downloads](docs/descargas.png) | ![Control](docs/control.png) |
| **Sequences** | **Viewer with EXIF data** |
| ![Sequences](docs/secuencias.png) | ![Viewer](docs/visor.png) |

The screenshots come from demo mode, which you can try without a camera:

```sh
canondox-gui --demo
canondox --demo listar      # list files
```

## Set up the camera (EOS R10)

The camera must be in its USB mode for computers:

1. Unplug the USB cable.
2. On the camera, press **MENU** and go to the **Set-up** tab.
3. Open **Choose USB connection app**.
4. Pick **Photo Import/Remote Control**, not "Canon app(s) for iPhone".
5. Connect the camera with a USB-C **data** cable and turn it on.

Menu names may vary slightly with firmware. Check the connection:

```sh
canondox detectar           # detect
canondox info
```

If something fails:

- **Another program is using the camera.** Usually the file manager, which mounts it when you plug it
  in. In the app, press *Liberar la cámara y reintentar*. In a terminal, run `gio mount -s gphoto2`.
- **"Unknown model" in gphoto2, or the camera shows up in iPhone mode.** The camera is set to "Canon
  app(s) for iPhone". Follow the steps above.
- **It does not appear.** Half-press the shutter in case it went to sleep, and try another cable: many
  only charge.
- **Bulb or video do not work.** Turn the mode dial to the matching mode. Bulb needs B, or M if the
  camera lets the PC select it; otherwise it will not start.
- **CanonDox takes a while to close.** It is waiting for an exposure to finish, because dropping the
  connection midway can lock up the camera. In a terminal, a second Ctrl+C does not wait.

When it connects, CanonDox selects the memory card as the destination for new photos. Otherwise
libgphoto2 would leave them in the PC's memory, including those taken with the camera's own shutter
button.

## Install

You need Rust 1.92 or later, libgphoto2, GTK 4.16, libadwaita 1.8 and libclang.

**Arch, CachyOS, Manjaro**

```sh
sudo pacman -S --needed base-devel git rust clang libgphoto2 gtk4 libadwaita
```

**Fedora 43 or later**

```sh
sudo dnf install git gcc clang-devel pkgconf-pkg-config libgphoto2-devel gtk4-devel libadwaita-devel
```

**Ubuntu 26.04 or later**

```sh
sudo apt install git build-essential libclang-dev pkg-config libgphoto2-dev libgtk-4-dev libadwaita-1-dev
```

If your distribution's Rust is older, use [rustup](https://rustup.rs). Only the Arch list has been
checked on a real machine.

Then:

```sh
git clone https://github.com/Danielxpj/CanonDox.git
cd CanonDox
./instalar.sh                  # build and install into ~/.local, no sudo
./instalar.sh --desinstalar    # uninstall; keeps your settings and photos
```

Set `PREFIX=/other/path` to install elsewhere. The script installs both programs, the menu entry, the
icon and shell completions for bash, zsh and fish.

On older systems you can build just the command line tool, which does not use GTK:

```sh
cargo build --release -p canondox-cli
```

## Command line

Commands and options are in Spanish; the comments explain each one.

```sh
# List RAW files since yesterday; list new files as JSON
canondox listar --desde ayer --tipo raw
canondox --json listar --nuevas

# Dry run, then download with a second backup copy
canondox descargar --simular
canondox descargar --destino ~/Pictures/Trip --respaldo /mnt/disk/Trip

# Download some files using a path template and a session name
canondox descargar 'IMG_12*.CR3' --plantilla '{session}/{kind}/{name}.{ext}' --sesion Wedding

# Tethering: download each photo as you take it
canondox tether --destino ~/Session

# Take 3 photos with autofocus and download them
canondox capturar -n 3 --enfocar --descargar

# List settings, change ISO
canondox ajustes listar
canondox ajustes poner iso 800

# Live view: save one frame, or stream it
canondox vista -o frame.jpg
canondox vista --continuo | ffplay -f mjpeg -

# Record video to the card for 30 seconds
canondox video iniciar --duracion 30s

# Timelapse, bracketing, focus stacking, bulb
canondox secuencia timelapse --intervalo 5s -n 200 --descargar
canondox secuencia bracketing -n 5 --salto 3
canondox secuencia apilado -n 20 --paso lejos1
canondox secuencia bulb --exposicion 90s

# Preview which downloaded files would be deleted; sync the camera clock
canondox borrar --descargadas --simular
canondox reloj sincronizar
```

`canondox --help` shows every command and the exit codes.

## Path templates

The template sets the folders and file name inside the destination. Slashes create folders.

| Field | Meaning | Example |
|---|---|---|
| `{year}` `{month}` `{day}` | Date parts | `2026` `06` `20` |
| `{hour}` `{minute}` `{second}` | Time parts | `18` `46` `01` |
| `{date}` | Full date | `2026-06-20` |
| `{time}` | Full time | `184601` |
| `{name}` `{ext}` | Original name and extension | `IMG_0037` `CR3` |
| `{kind}` | File type | `raw` |
| `{model}` | Camera model | `Canon EOS R10` |
| `{folder}` | Folder on the camera | `101CANON` |
| `{session}` | Session name you provide | `Wedding` |
| `{counter}` | Counter; `{counter:4}` pads with zeros | `0001` |

The default is `{year}_{month}_{day}/{name}.{ext}`, which creates one folder per day (`2026_06_20`) from each
photo's date, like EOS Utility. Try yours without a camera:
`canondox plantilla '{session}/{date}_{counter:4}.{ext}'`.

## Where it stores things

- `~/.config/canondox/`: profiles, preferences and camera presets.
- `~/.local/share/canondox/history.db`: download history.
- `~/.cache/canondox/`: thumbnails; safe to delete at any time.

## Known limits

- **Only downloads are confirmed on a physical camera (EOS R10).** Motorized focus, bulb, video, clock, live view speed and
  some setting names are based on libgphoto2's source code. Do a first download without deleting
  anything from the card.
- Verification compares the file on disk with what arrived over USB. It cannot detect a transfer error
  that keeps the same size.
- The camera does one thing at a time: while a large file is transferring, live view and settings wait.
- For files over 4 GiB the camera may not report the real size. They are downloaded, but never deleted
  from the card.
- The app does not play video or open HEIF files: it only shows their thumbnail. For a RAW file it
  shows the embedded JPEG.
- In a RAW+JPEG pair, `{counter}` gives each file a different number.
- With very short intervals, timelapse downloads wait until the sequence ends.
- Focus stacking shoots without autofocus so it does not undo each step. If the camera does not allow
  that over USB, CanonDox warns you that each photo may refocus.
- Focus stacking does not return the lens to its starting position.
- Linux only.

## Contributing

[Issues](https://github.com/Danielxpj/CanonDox/issues) and pull requests are welcome, in English or
Spanish. Reports from real cameras help most: include the model and the output of `canondox info`,
**after removing the serial number**.

```
crates/canondox-core   camera, session, downloads, history and simulated camera
crates/canondox-cli    command line tool
crates/canondox-gui    desktop app
data/                  icon, menu entry and metadata
```

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p canondox-gui -- --demo
```

The tests do not need a camera. If `CANONDOX_VUSB_DIR` points to a libgphoto2 built with
`--enable-vusb`, they also exercise a virtual PTP camera.

## License

[GPL-3.0 or later](LICENSE). CanonDox is an independent project, not affiliated with Canon Inc.
Canon and EOS are trademarks of Canon Inc.
