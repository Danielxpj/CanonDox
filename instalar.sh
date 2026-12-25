#!/usr/bin/env bash
# Compila CanonDox y lo instala solo para tu usuario, sin sudo.
set -euo pipefail

uso() {
    cat <<'FIN'
Uso: ./instalar.sh [--desinstalar] [--sin-compilar]

  --sin-compilar  Usa los binarios que ya están en target/release
  --desinstalar   Quita los archivos instalados; conserva tus ajustes y fotos

Variables:
  PREFIX  Carpeta de instalación [predeterminada: ~/.local]
FIN
}

compilar=1
desinstalar=0
for opcion in "$@"; do
    case "$opcion" in
        --sin-compilar) compilar=0 ;;
        --desinstalar) desinstalar=1 ;;
        -h | --help | --ayuda) uso; exit 0 ;;
        *) echo "Opción desconocida: $opcion" >&2; uso >&2; exit 2 ;;
    esac
done

if [[ $EUID -eq 0 && -z ${PREFIX:-} ]]; then
    echo "No hace falta sudo: ejecútalo con tu usuario." >&2
    exit 1
fi

raiz=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
prefijo=${PREFIX:-$HOME/.local}
if [[ $prefijo != /* ]]; then
    echo "PREFIX debe ser una ruta absoluta: $prefijo" >&2
    exit 2
fi
id=dev.canondox.CanonDox
datos=$prefijo/share

archivos=(
    "$prefijo/bin/canondox"
    "$prefijo/bin/canondox-gui"
    "$datos/applications/$id.desktop"
    "$datos/metainfo/$id.metainfo.xml"
    "$datos/icons/hicolor/scalable/apps/$id.svg"
    "$datos/icons/hicolor/symbolic/apps/$id-symbolic.svg"
    "$datos/bash-completion/completions/canondox"
    "$datos/zsh/site-functions/_canondox"
    "$datos/fish/vendor_completions.d/canondox.fish"
)

# Son cachés: si falta la herramienta, el escritorio las rehace solo.
refrescar() {
    if command -v update-desktop-database >/dev/null; then
        update-desktop-database -q "$datos/applications" 2>/dev/null || true
    fi
    # Crear una caché donde no la hay ocultaría iconos que otros programas instalen después.
    if [[ -f $datos/icons/hicolor/icon-theme.cache ]] &&
        command -v gtk4-update-icon-cache >/dev/null; then
        gtk4-update-icon-cache -q -t -f "$datos/icons/hicolor" 2>/dev/null || true
    fi
}

if ((desinstalar)); then
    rm -f -- "${archivos[@]}"
    refrescar
    echo "CanonDox desinstalado de $prefijo. Tus ajustes siguen en ~/.config/canondox."
    exit 0
fi

if ((compilar)); then
    faltan=()
    command -v cargo >/dev/null || faltan+=("cargo (Rust)")
    if command -v pkg-config >/dev/null; then
        pkg-config --exists libgphoto2 || faltan+=("libgphoto2")
        pkg-config --atleast-version=4.16 gtk4 || faltan+=("gtk4 4.16 o posterior")
        pkg-config --atleast-version=1.8 libadwaita-1 || faltan+=("libadwaita 1.8 o posterior")
    else
        faltan+=("pkg-config")
    fi
    if ((${#faltan[@]})); then
        echo "Faltan dependencias para compilar; el README dice cómo instalarlas:" >&2
        printf '  - %s\n' "${faltan[@]}" >&2
        exit 1
    fi
    (cd "$raiz" && cargo build --release --locked)
fi

binarios=${CARGO_TARGET_DIR:-$raiz/target}/release
for binario in canondox canondox-gui; do
    if [[ ! -x $binarios/$binario ]]; then
        echo "No está $binarios/$binario; ejecuta el script sin --sin-compilar." >&2
        exit 1
    fi
done

install -Dm755 "$binarios/canondox" "$prefijo/bin/canondox"
install -Dm755 "$binarios/canondox-gui" "$prefijo/bin/canondox-gui"
install -Dm644 "$raiz/data/$id.metainfo.xml" "$datos/metainfo/$id.metainfo.xml"
for icono in "scalable/apps/$id.svg" "symbolic/apps/$id-symbolic.svg"; do
    install -Dm644 "$raiz/data/icons/hicolor/$icono" "$datos/icons/hicolor/$icono"
done

# Con la ruta completa, el menú funciona aunque la sesión no tenga ~/.local/bin en el PATH.
mkdir -p "$datos/applications"
while IFS= read -r linea; do
    if [[ $linea == Exec=canondox-gui* ]]; then
        linea="Exec=\"$prefijo/bin/canondox-gui\"${linea#Exec=canondox-gui}"
    fi
    printf '%s\n' "$linea"
done <"$raiz/data/$id.desktop" >"$datos/applications/$id.desktop"

mkdir -p "$datos/bash-completion/completions" "$datos/zsh/site-functions" \
    "$datos/fish/vendor_completions.d"
"$prefijo/bin/canondox" completar bash >"$datos/bash-completion/completions/canondox"
"$prefijo/bin/canondox" completar zsh >"$datos/zsh/site-functions/_canondox"
"$prefijo/bin/canondox" completar fish >"$datos/fish/vendor_completions.d/canondox.fish"

refrescar
echo "CanonDox instalado en $prefijo."
echo "Ábrelo desde el menú de aplicaciones o con: canondox-gui"
if [[ :$PATH: != *":$prefijo/bin:"* ]]; then
    echo "Nota: $prefijo/bin no está en tu PATH; agrégalo para usar «canondox» en la terminal."
fi
