# FluxUI Core Pack (`.fxp`) & Modern Libretro Cores (`aarch64` / `GLIBC <= 2.39`)

This directory defines the declarative catalog and packager used by
[`.github/workflows/build-cores.yml`](../../.github/workflows/build-cores.yml)
to cross-compile modern, high-efficiency `aarch64` (RK3562 Cortex-A53) libretro cores
on `ubuntu-24.04` (keeping linked `GLIBC <= 2.39` for Pocket AIS BaseOS compatibility)
and package them into FluxUI-importable `.fxp` Core Mod bundles.

## Core Catalog (`cores-manifest.json`)

### Modern Replacement Core Mod Pack (`fluxui-modern-cores-v<ver>.fxp`)
Installed under `Mods/fluxui-modern-cores/` with `mod.toml` (`priority = 0`) so users can
opt in per platform or per game without silently overriding verified eMMC defaults:

| Core `.so` | Platforms | Upstream | Notes |
| --- | --- | --- | --- |
| `arq_gba_libretro.so` | `gba`, `gb`, `gbc` | `Arqulation/arqGBA` | Full AArch64 recompiler (JIT) + NEON renderer + built-in open-source BIOS (GPL-2.0-or-later) |
| `gpsp_libretro.so` | `gba` | `libretro/gpsp` | AArch64 dynarec core (replaces stock 32-bit `ELFCLASS32` eMMC `gpsp`) |
| `mgba_libretro.so` | `gba`, `gb`, `gbc` | `libretro/mgba` | Modern upstream mGBA built for Cortex-A53 |
| `snes9x_libretro.so` | `sfc` | `libretro/snes9x` | Modern upstream Snes9x (opt-in alongside `snes9x2010` default) |
| `genesis_plus_gx_libretro.so` | `md`, `segacd`, `gg`, `sms`, `sg1000` | `libretro/Genesis-Plus-GX` | Modern Sega 8/16-bit & Sega CD core |
| `pcsx_rearmed_libretro.so` | `ps1` | `libretro/pcsx_rearmed` | `DYNAREC=ari64` + `BUILTIN_GPU=neon` |
| `gambatte_libretro.so` | `gb`, `gbc` | `libretro/gambatte-libretro` | Accurate RGB565 GB/GBC core |
| `mame2003_plus_libretro.so` | `mame` | `libretro/mame2003-plus-libretro` | Opt-in MAME 2003-Plus (preserves `fbalpha2012` default for Cave/`ddonpach`) |

### GLIBC 2.39 TF-Card Override Pack (`fluxui-override-cores-v<ver>.fxp`)
Installed under `Cores/` (`/mnt/sdcard/Cores/`) matching `crates/flux-app/src/ui/ingame.rs`
override detection:

- `fbneo_libretro.so`
- `mupen64plus_next_libretro.so` (GLES3)
- `mupen64plus_next_gles2_libretro.so` (GLES2, renamed to avoid clobbering GLES3)
- `parallel_n64_libretro.so` (GLES2)
- `yabasanshiro_libretro.so` (GLES3)
- `ppsspp_libretro.so` (GLES2/3 — copy `system/PPSSPP/` from `ppsspp-libretro-aarch64.zip` separately)

## Packaging & Verification Schema

`package_fxp.py` produces archives compliant with:
- `crates/flux-web/src/fxp.rs`: root `pack.json` (`schema_version: 1`, `kind: "core"`, strict SHA-256 + byte size verification, destination whitelist limited to `Cores/*` and `Mods/<pack_id>/*`, `<= 2000` entries, `<= 256 MiB` uncompressed and archive size)
- `crates/flux-mod/src/lib.rs`: `Mods/<pack_id>/mod.toml` (`ModManifest` + `[[cores]]`)

## Installation

1. Download `fluxui-modern-cores-fxp` (or `fluxui-override-cores-fxp`) from the GitHub Actions run artifacts and extract the `.fxp` file.
2. Open the FluxUI LAN Web UI (`http://<device-ip>:8080`), navigate to the `.fxp` pack installer, and upload the `.fxp` file.
3. For `fluxui-modern-cores`, select any core per-platform or per-game in the FluxUI Core Selector (or Web UI).

## Local Usage

```bash
# Run unit tests
python3 -m unittest discover -s tools/build-cores -v

# Build a pack from a directory of built *_libretro.so files
python3 tools/build-cores/package_fxp.py build \
  --group modern \
  --cores-dir ./dist/cores \
  --output ./dist/fluxui-modern-cores-v1.0.0.fxp \
  --check-elf

# Verify an existing .fxp bundle
python3 tools/build-cores/package_fxp.py verify ./dist/fluxui-modern-cores-v1.0.0.fxp
```
