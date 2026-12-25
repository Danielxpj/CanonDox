# CanonDox

[English](README.md) · **Español**

Descarga las fotos de tu cámara Canon por USB y contrólala desde Linux. Está escrito en Rust sobre
[libgphoto2](http://www.gphoto.org/) y trae dos programas que comparten el mismo núcleo:

- **`canondox-gui`**: aplicación de escritorio (GTK 4 y libadwaita).
- **`canondox`**: línea de comandos, apta para scripts.

Es una alternativa libre a EOS Utility para Linux.

Está pensado para la **Canon EOS R10**. Otras EOS compatibles con libgphoto2 deberían funcionar.

> **Estado:** la descarga de fotos de la versión 0.1.0 se ha probado con una **EOS R10 física**. Las
> demás funciones solo se han confirmado con una cámara simulada y con cámaras virtuales de
> libgphoto2. Lee [Límites conocidos](#límites-conocidos) antes de confiarle fotos irrepetibles.

![Galería con filtros por día, carpeta y tipo](docs/galeria.png)

## Qué hace

**Descargar**

- Galería con miniaturas, filtros por día, carpeta y tipo, y parejas RAW+JPEG agrupadas.
- Rutas con plantillas y vista previa, y perfiles para guardar cada configuración.
- Relee cada copia y compara su contenido; puede hacer una segunda copia de respaldo.
- Recuerda lo ya descargado, y permite cancelar y reintentar.
- Al borrar de la cámara, conserva las fotos cuya descarga pendiente falle o se cancele.
- Opcional: borrar de la cámara solo lo verificado, y ejecutar un programa por cada foto.

**Controlar la cámara**

- Vista en vivo con cuadrícula, histograma, cebra, resaltado de enfoque y zoom.
- Disparo, autofoco, enfoque motorizado y grabación de video en la tarjeta.
- Descarga automática de cada foto mientras disparas (*tethering*).
- Secuencias: timelapse, bracketing, apilado de enfoque y bulb.
- Todos los ajustes que la cámara expone, con buscador y preajustes, además de autoría y reloj.
- Subir archivos, borrar y crear carpetas en la tarjeta.

| Descargas y plantillas | Vista en vivo |
|---|---|
| ![Descargas](docs/descargas.png) | ![Control](docs/control.png) |
| **Secuencias** | **Visor con datos EXIF** |
| ![Secuencias](docs/secuencias.png) | ![Visor](docs/visor.png) |

Las capturas son del modo de demostración. Puedes probarlo sin cámara:

```sh
canondox-gui --demo
canondox --demo listar
```

## Preparar la EOS R10

La cámara tiene que estar en el modo USB para ordenadores:

1. Desconecta el cable USB.
2. En la cámara, pulsa **MENU** y ve a la pestaña de **Configuración**.
3. Abre **Elegir app de conexión USB**.
4. Elige **Importar fotos/Control remoto**, no «App(s) de Canon para iPhone».
5. Conecta la cámara con un cable USB-C **de datos** y enciéndela.

Los nombres son los del
[manual de Canon](https://cam.start.canon/es/C006/manual/html/UG-09_Set-up_0260.html). Comprueba la
conexión con:

```sh
canondox detectar
canondox info
```

Si algo falla:

- **«Otro programa usa la cámara».** Suele ser el explorador de archivos, que la monta al
  enchufarla. En la interfaz, pulsa *Liberar la cámara y reintentar*. En la terminal, expúlsala desde
  el explorador o usa `gio mount -s gphoto2`.
- **No aparece.** Pulsa el disparador a medias por si se apagó sola, y prueba otro cable: muchos solo
  cargan.
- **Bulb o video no funcionan.** Pon el dial de la cámara en el modo correspondiente. Bulb necesita
  el dial en B, o en M si la cámara permite elegirlo desde el PC; en otro caso no se inicia.
- **CanonDox tarda en cerrarse.** Está esperando a que termine una exposición: si se corta la
  conexión a medias, la cámara puede quedar bloqueada. En la terminal, un segundo Ctrl+C no espera.

Al conectar, CanonDox elige la tarjeta como destino de las fotos. libgphoto2 las dejaría en la
memoria del PC, incluidas las que haces con el botón de la cámara.

## Instalar

Necesitas Rust 1.92 o posterior, libgphoto2, GTK 4.16, libadwaita 1.8 y libclang.

**Arch, CachyOS, Manjaro**

```sh
sudo pacman -S --needed base-devel rust clang libgphoto2 gtk4 libadwaita
```

**Fedora 43 o posterior**

```sh
sudo dnf install gcc clang-devel pkgconf-pkg-config libgphoto2-devel gtk4-devel libadwaita-devel
```

**Ubuntu 26.04 o posterior**

```sh
sudo apt install build-essential libclang-dev pkg-config libgphoto2-dev libgtk-4-dev libadwaita-1-dev
```

Si el Rust de tu distribución es más antiguo, usa [rustup](https://rustup.rs). Solo la lista de Arch
se ha comprobado en un equipo real.

Después:

```sh
git clone https://github.com/Danielxpj/CanonDox.git
cd CanonDox
./instalar.sh                  # compila e instala en ~/.local, sin sudo
./instalar.sh --desinstalar    # lo quita; conserva ajustes y fotos
PREFIX=/otra/ruta ./instalar.sh
```

El script instala los dos programas, la entrada del menú, el icono y el autocompletado de bash, zsh y
fish.

En sistemas más antiguos puedes compilar solo la línea de comandos, que no usa GTK:

```sh
cargo build --release -p canondox-cli
```

## Línea de comandos

```sh
# Ver qué hay
canondox listar --desde ayer --tipo raw
canondox --json listar --nuevas

# Descargar lo que falte, o ver antes qué haría
canondox descargar --simular
canondox descargar --destino ~/Imágenes/Viaje --respaldo /mnt/disco/Viaje
canondox descargar 'IMG_12*.CR3' --plantilla '{session}/{kind}/{name}.{ext}' --sesion Boda

# Descargar cada foto según la tomas
canondox tether --destino ~/Sesión

# Controlar la cámara
canondox capturar -n 3 --enfocar --descargar
canondox ajustes listar
canondox ajustes poner iso 800
canondox vista -o encuadre.jpg
canondox vista --continuo | ffplay -f mjpeg -
canondox video iniciar --duracion 30s

# Secuencias
canondox secuencia timelapse --intervalo 5s -n 200 --descargar
canondox secuencia bracketing -n 5 --salto 3
canondox secuencia apilado -n 20 --paso lejos1
canondox secuencia bulb --exposicion 90s

# Tarjeta y reloj
canondox subir foto.jpg --carpeta /store_00020001/DCIM/100CANON
canondox borrar --descargadas --simular
canondox reloj sincronizar

# Guardar las opciones en un perfil
canondox perfiles guardar boda --destino ~/Bodas --plantilla '{session}/{name}.{ext}'
canondox descargar --perfil boda --sesion 'Ana y Luis'
```

`canondox --ayuda` muestra todos los comandos y los códigos de salida.

## Plantillas de ruta

La plantilla decide las carpetas y el nombre de cada archivo dentro del destino. Las barras crean
carpetas.

| Campo | Significado | Ejemplo |
|---|---|---|
| `{year}` `{month}` `{day}` | Fecha de la foto por partes | `2026` `06` `20` |
| `{hour}` `{minute}` `{second}` | Hora por partes | `18` `46` `01` |
| `{date}` | Fecha completa | `2026-06-20` |
| `{time}` | Hora completa | `184601` |
| `{name}` `{ext}` | Nombre original y extensión | `IMG_0037` `CR3` |
| `{kind}` | Tipo de archivo | `raw` |
| `{model}` | Modelo de cámara | `Canon EOS R10` |
| `{folder}` | Carpeta en la cámara | `101CANON` |
| `{session}` | Nombre de sesión que indiques | `Boda` |
| `{counter}` | Contador; `{counter:4}` rellena con ceros | `0001` |

La plantilla predeterminada es `{year}_{month}_{day}/{name}.{ext}`: crea una carpeta por día (`2026_06_20`)
según la fecha de cada foto, como EOS Utility. Prueba la tuya sin cámara con
`canondox plantilla '{session}/{date}_{counter:4}.{ext}'`.

## Dónde guarda las cosas

- `~/.config/canondox/`: perfiles, preferencias y preajustes de cámara. La interfaz con `--demo`
  guarda sus perfiles y preferencias aparte, en `demo/`.
- `~/.local/share/canondox/history.db`: historial de descargas.
- `~/.cache/canondox/`: miniaturas; puedes borrarlas cuando quieras.

## Límites conocidos

- **Con una cámara física (EOS R10) solo está confirmada la descarga.** Enfoque motorizado, bulb, video, reloj, velocidad
  de la vista en vivo y nombres de algunos ajustes se basan en el código de libgphoto2. Haz una
  primera descarga sin borrar nada de la tarjeta.
- La verificación compara el archivo en disco con lo recibido por USB. No detecta un error de
  transmisión que conserve el tamaño.
- La cámara hace una cosa a la vez: durante la transferencia de un archivo grande, la vista en vivo
  y los ajustes esperan.
- En archivos de más de 4 GiB la cámara puede no informar el tamaño real. Se descargan, pero no se
  borran de la tarjeta.
- La interfaz no reproduce video ni abre HEIF: muestra solo la miniatura. De un RAW muestra el JPEG
  que lleva dentro.
- En una pareja RAW+JPEG, `{counter}` asigna un número distinto a cada archivo.
- Con intervalos muy cortos, las descargas de un timelapse esperan a que termine.
- El apilado de enfoque dispara sin autofoco para no deshacer cada paso. Si la cámara no lo permite
  por USB, avisa: cada foto puede volver a enfocar.
- El apilado de enfoque no devuelve el objetivo a su posición inicial.
- Funciona solo en Linux.

## Desarrollo

```
crates/canondox-core   cámara, sesión, descargas, historial y cámara simulada
crates/canondox-cli    línea de comandos
crates/canondox-gui    interfaz gráfica
data/                  icono, entrada del menú y metadatos
```

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p canondox-gui -- --demo
```

Las pruebas no necesitan cámara. Con `CANONDOX_VUSB_DIR` apuntando a una libgphoto2 compilada con
`--enable-vusb`, prueban además una cámara PTP virtual.

La prueba de la ventana completa necesita un servidor gráfico y no se ejecuta por defecto:

```sh
gtk4-broadwayd :9 &
GDK_BACKEND=broadway BROADWAY_DISPLAY=:9 cargo test -p canondox-gui -- --ignored la_ventana
```

## Licencia

[GPL-3.0 o posterior](LICENSE). CanonDox es un proyecto independiente, sin relación con Canon Inc.
Canon y EOS son marcas de Canon Inc.
