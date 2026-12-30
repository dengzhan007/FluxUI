#!/bin/sh
# Unified single-OS entry point for FluxUI on Pocket AIS (RK3562).
# PaperPlaneOS-inspired fast boot: zero unconditional sleep, zero per-file
# bezel fork loops on steady-state boots, and direct exec into fluxui.
# Supports /data/fluxui-override/fluxui hot-update override.
set -eu

# Take over pwm-fan early to shrink the BaseOS smart=1 (45°C -> pwm1=100) boot window.
for _fan_smart in /sys/devices/platform/pwm-fan/hwmon/hwmon*/smart; do
  [ -w "$_fan_smart" ] && echo 0 >"$_fan_smart" 2>/dev/null || true
done

if [ -n "${BASEOS_PACKAGE_DIR:-}" ]; then
  PKG_DIR="$BASEOS_PACKAGE_DIR"
else
  PKG_DIR="$(cd "$(dirname "$0")" && pwd)"
  export BASEOS_PACKAGE_DIR="$PKG_DIR"
fi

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

# Seed bundled ROCKNIX (AveyondFly/bezels) symmetric dual 1024x768 bezel sets
# (integer/*.png + fit/*.png) once into /mnt/sdcard/Bezels/{integer,fit}/.
# Fast-skip on steady-state boots via versioned marker file to avoid per-file FAT32 stat/fork before first frame.
if [ -d "$PKG_DIR/assets/bezels" ] && [ ! -f /mnt/sdcard/Bezels/.seeded-rocknix-v3 ]; then
  if mkdir -p /mnt/sdcard/Bezels/integer /mnt/sdcard/Bezels/fit 2>/dev/null; then
    if [ -d "$PKG_DIR/assets/bezels/integer" ]; then
      for bz in "$PKG_DIR/assets/bezels/integer/"*.png; do
        [ -f "$bz" ] || continue
        base="${bz##*/}"
        cp -f "$bz" "/mnt/sdcard/Bezels/integer/$base" 2>/dev/null || true
      done
    fi
    if [ -d "$PKG_DIR/assets/bezels/fit" ]; then
      for bz in "$PKG_DIR/assets/bezels/fit/"*.png; do
        [ -f "$bz" ] || continue
        base="${bz##*/}"
        cp -f "$bz" "/mnt/sdcard/Bezels/fit/$base" 2>/dev/null || true
      done
    fi
    : > /mnt/sdcard/Bezels/.seeded-rocknix-v3 2>/dev/null || true
  elif [ -z "${FLUXUI_BEZELS_DIR:-}" ]; then
    export FLUXUI_BEZELS_DIR="$PKG_DIR/assets/bezels"
  fi
fi

if [ ! -x "$BIN" ]; then
  echo "FluxUI binary missing: $BIN" >&2
  exit 1
fi

# Ensure only a single FluxUI instance holds KMSDRM / evdev at any time.
# On cold boot no prior fluxui process exists, so skip sleep/killall entirely.
if command -v pidof >/dev/null 2>&1; then
  _existing_pids="$(pidof fluxui 2>/dev/null || true)"
  if [ -n "$_existing_pids" ]; then
    for _pid in $_existing_pids; do
      kill -TERM "$_pid" >/dev/null 2>&1 || true
    done
    sleep 0.2 2>/dev/null || sleep 1
    for _pid in $_existing_pids; do
      kill -KILL "$_pid" >/dev/null 2>&1 || true
    done
  fi
fi

# Convert SDL2 KMSDRM's first same-mode DRM_IOCTL_MODE_SETCRTC into a VBlank-
# synchronized page flip (or skip1/off via FLUX_DRM_HANDOFF_MODE) to avoid
# Rockchip VOP2 single-frame flicker on bootlogo -> FluxUI handoff.
export FLUX_DRM_HANDOFF_MODE="${FLUX_DRM_HANDOFF_MODE:-skip1}"
if [ "$FLUX_DRM_HANDOFF_MODE" != "off" ] && [ -r "$PKG_DIR/lib/libflux_drm_handoff.so" ]; then
  if [ -n "${LD_PRELOAD:-}" ]; then
    export LD_PRELOAD="$PKG_DIR/lib/libflux_drm_handoff.so:$LD_PRELOAD"
  else
    export LD_PRELOAD="$PKG_DIR/lib/libflux_drm_handoff.so"
  fi
fi

exec "$BIN" --platforms "$PLATFORMS" --games "$FLUXUI_GAMES_DIR" >/tmp/fluxui.log 2>&1
