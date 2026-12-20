#!/bin/sh
# BaseOS frontend entry point for FluxUI on Pocket AIS (RK3562).
set -eu

PKG_DIR="${BASEOS_PACKAGE_DIR:-$(cd "$(dirname "$0")" && pwd)}"
export BASEOS_PACKAGE_DIR="$PKG_DIR"
BIN="$PKG_DIR/bin/fluxui"
PLATFORMS="$PKG_DIR/config/platforms.toml"

export SDL_VIDEODRIVER="${SDL_VIDEODRIVER:-kmsdrm}"
export SDL_AUDIODRIVER="${SDL_AUDIODRIVER:-alsa}"
# Match baseos-emmc-bridge bind_runtime_dirs() precedence:
# whenever /mnt/sdcard/Roms exists, eMMC bridge binds /mnt/sdcard/Roms -> /storage/roms
# regardless of BASEOS_GAMES_DIR, so FluxUI must prefer /mnt/sdcard/Roms first.
if [ -d /mnt/sdcard/Roms ]; then
  DEFAULT_GAMES_DIR="/mnt/sdcard/Roms"
elif [ -n "${BASEOS_GAMES_DIR:-}" ]; then
  DEFAULT_GAMES_DIR="$BASEOS_GAMES_DIR"
else
  DEFAULT_GAMES_DIR="/mnt/sdcard/Games"
fi
export FLUXUI_GAMES_DIR="${FLUXUI_GAMES_DIR:-$DEFAULT_GAMES_DIR}"
export FLUXUI_SAVES_DIR="${BASEOS_SAVES_DIR:-/mnt/sdcard/Saves}"
export FLUXUI_BIOS_DIR="${BASEOS_BIOS_DIR:-/mnt/sdcard/Bios}"
export FLUXUI_INSTANCE_DIR="${BASEOS_INSTANCE_DIR:-/mnt/sdcard/.baseos/instances/fluxui--pocket-ais}"
export FLUXUI_LED_SOCKET="${FLUXUI_LED_SOCKET:-/run/baseos-led.sock}"

cleanup() {
  if [ -x /usr/sbin/baseos-led ]; then
    /usr/sbin/baseos-led restore >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT INT TERM

if [ ! -x "$BIN" ]; then
  echo "FluxUI binary missing: $BIN" >&2
  exit 1
fi

# Ensure only a single FluxUI instance holds KMSDRM / evdev at any time.
if command -v killall >/dev/null 2>&1; then
  killall -TERM fluxui >/dev/null 2>&1 || true
  sleep 0.2 2>/dev/null || sleep 1
  killall -KILL fluxui >/dev/null 2>&1 || true
elif command -v pidof >/dev/null 2>&1; then
  for pid in $(pidof fluxui 2>/dev/null || true); do
    kill -TERM "$pid" 2>/dev/null || true
  done
  sleep 0.2 2>/dev/null || sleep 1
  for pid in $(pidof fluxui 2>/dev/null || true); do
    kill -KILL "$pid" 2>/dev/null || true
  done
fi

"$BIN" --platforms "$PLATFORMS" --games "$FLUXUI_GAMES_DIR" >/tmp/fluxui.log 2>&1
