#!/usr/bin/env bash
# Installiert Abhängigkeiten, baut die App und legt den Starter an (Arch Linux).
# Nach jedem `git pull` erneut ausführen. Aufruf: ./install.sh
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")"

APP=liveband-pdf-reader
APP_ID=io.github.chlain1.LivebandPdfReader
BIN_DIR="$HOME/.local/bin"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"

if [ "$(id -u)" -eq 0 ]; then
    echo "Bitte ohne sudo starten, das Skript fragt selbst nach." >&2
    exit 1
fi

packages=(base-devel gtk4 libadwaita poppler-glib sqlite)
# rustup bringt cargo selbst mit und verträgt sich nicht mit dem Paket rust.
command -v cargo >/dev/null || packages+=(rust)

missing=()
for package in "${packages[@]}"; do
    pacman -Q "$package" >/dev/null 2>&1 || missing+=("$package")
done
if [ "${#missing[@]}" -gt 0 ]; then
    echo "Installiere: ${missing[*]}"
    sudo pacman -S --needed "${missing[@]}"
fi

cargo build --release --locked

install -Dm755 "target/release/$APP" "$BIN_DIR/$APP"
install -Dm644 "data/$APP_ID.svg" "$DATA_DIR/icons/hicolor/scalable/apps/$APP_ID.svg"
# Sonst übersieht GNOME das neue Icon, falls es einen älteren Zwischenspeicher gibt.
touch "$DATA_DIR/icons/hicolor"
mkdir -p "$DATA_DIR/applications"
cat > "$DATA_DIR/applications/$APP_ID.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Noten
Comment=Noten anzeigen, blättern und beschriften
Exec="$BIN_DIR/$APP" %f
Icon=$APP_ID
Terminal=false
Categories=AudioVideo;Audio;Music;
StartupNotify=true
EOF
echo "Fertig. „Noten“ steht im Anwendungsmenü."
