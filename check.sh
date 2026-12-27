#!/usr/bin/env bash
# Sammelt Systemdaten vom Tablet. Ändert nichts und sendet nichts.
# Aufruf: ./check.sh
set -u

have() { command -v "$1" >/dev/null 2>&1; }

echo "== System =="
(. /etc/os-release && echo "Distribution: $PRETTY_NAME")
echo "Kernel: $(uname -r) ($(uname -m))"
echo "CPU: $(sed -n 's/^model name[^:]*: //p' /proc/cpuinfo | head -n 1)"
LC_ALL=C free -h | awk '/^Mem/ {print "RAM: " $2 ", verfügbar " $7}'
echo "Frei im Projektordner: $(df -h --output=avail . | tail -n 1 | tr -d ' ')"

echo
echo "== Sitzung =="
echo "Typ: ${XDG_SESSION_TYPE:-unbekannt}"
echo "Desktop: ${XDG_CURRENT_DESKTOP:-unbekannt}"
[ "${XDG_CURRENT_DESKTOP:-}" = "GNOME" ] && have gnome-shell && gnome-shell --version

echo
echo "== Bildschirm =="
for status in /sys/class/drm/card*-*/status; do
    [ -r "$status" ] && [ "$(cat "$status")" = "connected" ] || continue
    dir=${status%/status}
    echo "$(basename "$dir"): $(head -n 1 "$dir/modes")"
done
if have python3 && python3 -c 'import gi' 2>/dev/null; then
    python3 - <<'PY'
from gi.repository import Gio
try:
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    state = bus.call_sync(
        "org.gnome.Mutter.DisplayConfig", "/org/gnome/Mutter/DisplayConfig",
        "org.gnome.Mutter.DisplayConfig", "GetCurrentState",
        None, None, Gio.DBusCallFlags.NONE, 3000, None).unpack()
    for x, y, scale, transform, primary, monitors, _ in state[2]:
        print(f"{monitors[0][0]}: Skalierung {scale:.0%}, Drehung {transform}")
except Exception:
    print("Skalierung: nicht abfragbar (kein GNOME?)")
PY
elif have gdbus; then
    echo "Skalierung (Rohdaten, bitte mitschicken):"
    gdbus call --session --dest org.gnome.Mutter.DisplayConfig \
        --object-path /org/gnome/Mutter/DisplayConfig \
        --method org.gnome.Mutter.DisplayConfig.GetCurrentState 2>&1 |
        grep -oE "\[\(-?[0-9]+, -?[0-9]+, [0-9.]+, (uint32 )?[0-9]+, (true|false).*" |
        sed -E "s/'[^']*'/'…'/g" || echo "nicht abfragbar (kein GNOME?)"
fi

echo
echo "== Stift und Touch =="
devices=$(sed -n 's/^N: Name=//p' /proc/bus/input/devices |
    grep -iE 'stylus|pen|touch|wacom|finger|digitizer|elan|goodix' | sort -u)
echo "${devices:-nichts erkannt}"

echo
echo "== Pakete =="
for package in rust rustup base-devel gtk4 libadwaita poppler-glib sqlite mesa git; do
    pacman -Q "$package" 2>/dev/null || echo "$package: fehlt"
done
have cargo && cargo --version
exit 0
