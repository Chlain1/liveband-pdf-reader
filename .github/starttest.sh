#!/usr/bin/env bash
# Startet den Release-Build ohne Bildschirm und öffnet ein PDF. Schlägt fehl, wenn
# die App abstürzt, GTK einen Fehler meldet oder keine Seite erscheint.
# Braucht weston und rsvg-convert. Benutzt ein eigenes HOME, nicht das echte Profil.
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")/.."

APP="$PWD/target/release/liveband-pdf-reader"
SECONDS_ALIVE=10

work=$(mktemp -d)
weston_pid=
cleanup() {
    [ -z "$weston_pid" ] || kill "$weston_pid" 2>/dev/null || true
    rm -rf "$work"
}
trap cleanup EXIT

mkdir -m 700 "$work/home" "$work/run"
export HOME="$work/home" XDG_RUNTIME_DIR="$work/run" WAYLAND_DISPLAY=starttest
export GDK_BACKEND=wayland
# Ohne Session-Bus starten keine fremden Dienste, die eigene Fehler melden.
export DBUS_SESSION_BUS_ADDRESS=disabled: GTK_A11Y=none
unset DISPLAY XDG_DATA_HOME XDG_CONFIG_HOME XDG_CACHE_HOME XDG_STATE_HOME

rsvg-convert -f pdf -o "$work/seite.pdf" data/*.svg

weston --backend=headless --width=1920 --height=1280 --socket="$WAYLAND_DISPLAY" \
    --idle-time=0 >"$work/weston.log" 2>&1 &
weston_pid=$!
for _ in $(seq 50); do
    [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ] && break
    sleep 0.2
done
if [ ! -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; then
    cat "$work/weston.log"
    echo "Weston ist nicht gestartet." >&2
    exit 1
fi

# `--dev` schreibt eine Zeile für jede gezeichnete Seite.
status=0
G_DEBUG=fatal-criticals timeout "$SECONDS_ALIVE" \
    "$APP" --dev "$work/seite.pdf" >"$work/app.log" 2>&1 || status=$?
cat "$work/app.log"

# 124 heißt: Die App lief noch, als die Zeit um war.
if [ "$status" -ne 124 ]; then
    echo "Die App hat sich vorzeitig beendet (Status $status)." >&2
    exit 1
fi
if ! grep -q "gerendert" "$work/app.log"; then
    echo "Die App hat keine Seite gezeichnet." >&2
    exit 1
fi
echo "Die App läuft und zeichnet."
