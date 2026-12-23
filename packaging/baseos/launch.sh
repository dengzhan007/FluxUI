#!/bin/sh
# BaseOS frontend entry point for FluxUI on Pocket AIS (RK3562).
# Supports both standalone TF card packages (/mnt/sdcard/Frontends/fluxui)
# and unified single-system rootfs (/opt/fluxui) with /data/fluxui-override/fluxui hot-update.
set -eu

# Take over pwm-fan early to shrink the BaseOS smart=1 (45°C -> pwm1=100) boot window.
for _fan_smart in /sys/devices/platform/pwm-fan/hwmon/hwmon*/smart; do
  [ -w "$_fan_smart" ] && echo 0 >"$_fan_smart" 2>/dev/null || true
done

PKG_DIR="${BASEOS_PACKAGE_DIR:-$(cd "$(dirname "$0")" && pwd)}"
export BASEOS_PACKAGE_DIR="$PKG_DIR"

# Prefer explicit FLUXUI_BIN_OVERRIDE or persistent /data/fluxui-override/fluxui
# so unified /opt/fluxui builds still support instant adb push & Web OTA updates.
if [ -n "${FLUXUI_BIN_OVERRIDE:-}" ] && [ -x "$FLUXUI_BIN_OVERRIDE" ]; then
  BIN="$FLUXUI_BIN_OVERRIDE"
elif [ -x /data/fluxui-override/fluxui ]; then
  BIN="/data/fluxui-override/fluxui"
else
  BIN="$PKG_DIR/bin/fluxui"
fi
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
export FLUXUI_INSTANCE_DIR="${FLUXUI_INSTANCE_DIR:-/mnt/sdcard/.baseos/instances/fluxui--pocket-ais}"
export FLUXUI_LED_SOCKET="${FLUXUI_LED_SOCKET:-/run/baseos-led.sock}"

# Seed bundled dArkOS 4:3 handheld bezels into /mnt/sdcard/Bezels without overwriting user overrides.
if [ -d "$PKG_DIR/assets/bezels" ]; then
  if mkdir -p /mnt/sdcard/Bezels 2>/dev/null; then
    for bz in "$PKG_DIR/assets/bezels/"*.png; do
      [ -f "$bz" ] || continue
      base="$(basename "$bz")"
      [ -f "/mnt/sdcard/Bezels/$base" ] || cp "$bz" "/mnt/sdcard/Bezels/$base" 2>/dev/null || true
    done
  elif [ -z "${FLUXUI_BEZELS_DIR:-}" ]; then
    export FLUXUI_BEZELS_DIR="$PKG_DIR/assets/bezels"
  fi
fi

cleanup() {
  if [ ! -e /run/baseos-shutting-down ] && [ -x /usr/sbin/baseos-led ]; then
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
    kill -TERM "$pid" >/dev/null 2>&1 || true
  done
  sleep 0.2 2>/dev/null || sleep 1
  for pid in $(pidof fluxui 2>/dev/null || true); do
    kill -KILL "$pid" >/dev/null 2>&1 || true
  done
fi

"$BIN" --platforms "$PLATFORMS" --games "$FLUXUI_GAMES_DIR" >/tmp/fluxui.log 2>&1
