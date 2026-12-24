# Antigravity Handoff — PR #75 (`feat/direct-hw-render-phase2b`)

> **Prev PR**: FluxUI PR #74 (`feat/perf-auto-and-per-game`) merged to `main` (`dc56ab8a`, CI #481 green).
> **Branch**: `feat/direct-hw-render-phase2b` (based on `main` `dc56ab8a`).
> **Hardware**: AISLPC Pocket AIS (`RK3562` 4×A53, `Mali-G52` Bifrost `GLES 3.2`, `1024×768` 4:3, BaseOS Linux `5.10.226` GLIBC 2.39). Deploy ONLY to `/mnt/sdcard/Frontends/fluxui/`; never write to `/dev/mmcblk0`.

---

## Goal

Two coordinated upgrades on `feat/direct-hw-render-phase2b`:

1. **External Emulator Direct-Launch Phase 2b (`n64`, `ss`, `psp`)**:
   - Cross-compile GLIBC 2.39-compatible aarch64 `HW_RENDER` cores (`mupen64plus_next_libretro.so`, `yabasanshiro_libretro.so`, `ppsspp_libretro.so`) via `.github/workflows/build-cores.yml`.
   - Wire FluxUI (`ingame.rs`, `config/platforms.toml`) so TF-card `/mnt/sdcard/Cores/` GLIBC 2.39 builds run direct in-process while stock `/run/emmc-sys` GLIBC 2.40 copies (or missing `.so`) continue to fall back cleanly without breaking existing users.
2. **DC / 3D `HW_RENDER` Performance Upgrade (`flycast` `Crazy Taxi` `~40 FPS` -> target `50–60 FPS`)**:
   - Eliminate single-FBO CPU/GPU serialization (`core=11.4–15.4ms + submit=11.1–13.9ms = ~24.8ms` at pinned `2016 / 900 / 798 MHz`, `50.6°C`) via **double-buffered offscreen FBO ring pipelining** + `flycast` core option tuning.

---

## Already Done by Gemini-Web

- Updated `.github/workflows/build-cores.yml` (commit `b01f910`) with:
  - `workflow_dispatch` `core` selector (`all`, `fbneo`, `mupen64plus_next`, `yabasanshiro`, `ppsspp`).
  - 3 new `ubuntu-24.04` aarch64 GLES3 cross-compile jobs (`build-mupen64plus-next-aarch64`, `build-yabasanshiro-aarch64`, `build-ppsspp-aarch64`) with strict `ARM aarch64` + `GLIBC <= 2.39` `readelf -V` checks and `.zip` + `.sha256` artifact uploads (including `system/PPSSPP/` assets for `ppsspp`).
  - Opening PR #75 automatically triggers `Build Compatible Libretro Cores` on GitHub Actions.

---

## Tasks for Antigravity

### Task 1: Verify & Tune `build-cores.yml` CI Artifacts
1. Inspect the PR #75 `Build Compatible Libretro Cores` GitHub Actions run.
2. If any of the 3 new cross-compile jobs (`mupen64plus_next`, `yabasanshiro`, `ppsspp`) hits a Makefile/CMake flag or arm64 sysroot header mismatch, patch `.github/workflows/build-cores.yml` until all 3 jobs pass `ARM aarch64` + `GLIBC <= 2.39` verification and upload artifacts.
3. Download the 3 built `.so` artifacts (plus `system/PPSSPP/` assets) to Pocket AIS `/mnt/sdcard/Cores/` (and `/mnt/sdcard/BIOS/PPSSPP/` or FluxUI's `system_dir/PPSSPP/`) for Task 4 testing.

### Task 2: Phase 2b Direct-Launch Routing (`ingame.rs` & `config/platforms.toml`)
1. In `crates/flux-app/src/ui/ingame.rs`:
   - Move `mupen64plus_next_libretro.so` and `yabasanshiro_libretro.so` out of `DIRECT_LIBRETRO_DENYLIST` and into `EMMC_INCOMPATIBLE_DIRECT_CORES` (alongside `fbneo_libretro.so`), so stock `/run/emmc-sys/usr/lib/libretro/...` GLIBC 2.40 copies stay safely blocked with fallback, while `/mnt/sdcard/Cores/...` GLIBC 2.39 builds launch directly in-process.
   - Support optional in-process direct-launch for `ss` (`yabasanshiro_libretro.so`) and `psp` (`ppsspp_libretro.so`):
     - When `/mnt/sdcard/Cores/yabasanshiro_libretro.so` or `/mnt/sdcard/Cores/ppsspp_libretro.so` exists on TF card (and user didn't explicitly pick standalone), prefer direct in-process `HW_RENDER` launch; otherwise keep the existing `emmc_bridge` standalone fallback (`/usr/bin/yabasanshiro` / `ppsspp`) intact so users without TF-card cores experience zero regression.
     - Verify `sdl2/mod.rs` `core_requires_main_thread_load` covers `flycast`, `mupen64plus_next`, `yabasanshiro`, and `ppsspp` (already listed — confirm exact stem matching).
     - For `psp` direct-launch, ensure `system_dir` resolves `PPSSPP/` assets (`ppge_atlas.zim`, fonts, lang) cleanly without missing-asset crashes.
2. Add unit tests covering:
   - `/run/emmc-sys/.../mupen64plus_next_libretro.so` & `yabasanshiro_libretro.so` -> blocked (fallback).
   - `/mnt/sdcard/Cores/mupen64plus_next_libretro.so` & `yabasanshiro_libretro.so` & `ppsspp_libretro.so` -> allowed direct in-process.

### Task 3: `HW_RENDER` Double-Buffered FBO Ring Pipelining (`flux-libretro` & `sdl2/gles2.rs`)
1. Diagnose current single-FBO serialization in `crates/flux-app/src/sdl2/gles2.rs` / `crates/flux-libretro`:
   - Currently the core renders into one offscreen FBO and the frontend immediately samples/blits that same FBO color texture before `eglSwapBuffers`, forcing Mali-G52 to serialize CPU emulation (`core ~13ms`) and GPU rasterization/presentation (`submit ~12ms`).
2. Implement a **2-FBO ring** (`hw_fbo_ring: [HwFbo; 2]` with independent color textures + depth/stencil renderbuffers):
   - `get_current_framebuffer()` returns `hw_fbo_ring[write_idx].fbo`.
   - On `RETRO_HW_FRAME_BUFFER_VALID` video callback: record `present_idx = write_idx`, advance `write_idx = (write_idx + 1) % 2`, issue `glFlush()` (never `glFinish()`), and blit `hw_fbo_ring[present_idx].tex` to the default framebuffer (`0`) before `eglSwapBuffers`.
   - Ensure clean FBO resize/recreation on resolution changes (`base_width`/`base_height`), pause menu overlay capture (snapshot from `present_idx`), `retro_reset`, and exit without GL state leakage (`GL_FRAMEBUFFER_BINDING`, viewport, scissor, active texture).
3. Audit `flycast` core options applied in `flux-libretro` / `ingame.rs`:
   - Inspect effective `flycast_internal_resolution`, `flycast_alpha_sorting`, `flycast_volume_modifier_enable`, `flycast_threaded_rendering`, and `flycast_auto_skip_frame` values on Pocket AIS.
   - Keep `640x480` native resolution crisp; evaluate whether `flycast_threaded_rendering = enabled` or `flycast_alpha_sorting = per-triangle (normal)` / `flycast_volume_modifier_enable` improves `Crazy Taxi` downtown FPS without visual regressions.

### Task 4: Real-Hardware Verification & Benchmark (Pocket AIS via `adb`)
1. Run `cargo test --workspace` and `aarch64-unknown-linux-gnu --profile device` build with 0 new warnings.
2. Deploy to `/mnt/sdcard/Frontends/fluxui/` and benchmark on Pocket AIS:
   - **`dc` (`Crazy Taxi` downtown driving, `Performance` / `Auto`)**: record before/after `core_ms`, `submit_ms`, `fps`, and verify zero tearing/glitches + clean Pause Menu / `.resume.state` / `BACK` exit.
   - **`n64` (`mupen64plus_next_libretro.so` from `/mnt/sdcard/Cores/`)**: verify GLES3 `HW_RENDER` boot, FPS, analog stick + C-buttons, audio, Pause Menu, save/resume.
   - **`ss` (`yabasanshiro_libretro.so` from `/mnt/sdcard/Cores/`)**: verify GLES3 `HW_RENDER` boot (note: Saturn BIOS `saturn_bios.bin` / `sega_101.bin` / `mpr-17933.bin` in `system_dir`), FPS, Pause Menu, and fallback to standalone when `.so` is absent.
   - **`psp` (`ppsspp_libretro.so` from `/mnt/sdcard/Cores/`)**: verify GLES `HW_RENDER` boot with `system/PPSSPP` assets, FPS, Pause Menu, and fallback to standalone when `.so` is absent.
3. Push all commits to `feat/direct-hw-render-phase2b`, confirm GitHub Actions CI is green, and append real-hardware results to `docs/HANDOFF.md` for final review before merge.

---

## Execution Report & Real-Hardware Results (Antigravity)

### 1. `build-cores.yml` CI Artifacts (4/4 Green, `ARM aarch64` + `GLIBC <= 2.39`)
- Latest green workflow run: **`51515910729`** (`fbneo_libretro.so`, `mupen64plus_next_libretro.so`, `yabasanshiro_libretro.so`, `ppsspp_libretro.so`).
- Fixes applied in `.github/workflows/build-cores.yml`:
  - Replaced missing `pkg-config-aarch64-linux-gnu` package with `pkgconf` + `PKG_CONFIG_LIBDIR=/usr/lib/aarch64-linux-gnu/pkgconfig:/usr/share/pkgconfig`.
  - Switched `mupen64plus_next` and `yabasanshiro` to their built-in `platform=arm64_cortex_a53_gles3` targets and removed `LDFLAGS="-latomic"` override (which previously clobbered `-shared` and `-lGLESv2`).
  - Located `ppsspp_libretro.so` dynamically under `build/` (`build/lib/ppsspp_libretro.so`), explicitly linked `GLESv2` + `EGL` with `-Wl,--no-as-needed` (fixing `undefined symbol: glGetProgramInfoLog`), and added a `readelf -d` assertion verifying `DT_NEEDED: libGLESv2.so`.
- Deployed to Pocket AIS TF card (zero writes to `/dev/mmcblk0`):
  - `/mnt/sdcard/Cores/mupen64plus_next_libretro.so` (3.8 MB)
  - `/mnt/sdcard/Cores/yabasanshiro_libretro.so` (1.8 MB)
  - `/mnt/sdcard/Cores/ppsspp_libretro.so` (19.9 MB) + 182 asset files under `/mnt/sdcard/BIOS/PPSSPP/` (`ppge_atlas.zim` verified)

### 2. Code Changes
- **Double-buffered 2-FBO ring (`crates/flux-libretro/src/core.rs`)**:
  - Added `HwFboRingIndex` (pure unit-tested state machine alternating `write_idx` / `present_idx`) and upgraded `HwFboState` to 2 independent color+depth/stencil FBO slots with non-blocking `glFlush()`.
  - Added `FLUXUI_HW_SINGLE_FBO=1` A/B test toggle and first-5-frame `glGetError()` diagnostics when `FLUXUI_LIBRETRO_LOG=1`.
  - Added tuned `default_core_variable` entries for `ppsspp_*` (fixing `g_Config.iInternalResolution = 0` -> `0x0 / NaN` `av_info` black screen!), `yabasanshiro_*` (`frameskip=enabled`, `sh2coretype=dynarec`, `rbg_use_compute_shader=disabled`, `resolution_mode=original`), and `mupen64plus-*` (`ThreadedRenderer=False`, `CopyColorToRDRAM=Off`, `EnableShadersStorage=False`).
  - Deduplicated repeated `unhandled env cmd` logs (`0x1005f` previously spammed 2000+ lines per PSP session).
- **Phase 2b Direct-Launch Routing (`crates/flux-app/src/ui/ingame.rs`, `crates/flux-app/src/ui/mod.rs`)**:
  - Moved `yabasanshiro_libretro.so` into `EMMC_INCOMPATIBLE_DIRECT_CORES` (stock `/run/emmc-sys` stays blocked; `/mnt/sdcard/Cores/` runs direct in-process).
  - Added `resolve_optional_tf_direct_core` and `ppsspp_assets_ready` so `ss` and `psp` automatically prefer TF-card in-process `HW_RENDER` launch when present while preserving the original `emmc_bridge` standalone `plan` as an exact fallback if absent or `dlopen` fails.
  - Kept `mupen64plus_next_libretro.so` safely in `DIRECT_LIBRETRO_DENYLIST` (routing to RetroArch) after real-hardware verification showed black frames/segfaults with `GLideN64` GLES3 on Mali-G52 Bifrost in both single-FBO and double-FBO modes (see Open Questions below).

### 3. Real-Hardware Verification & Benchmark Matrix (Pocket AIS, `2016 MHz` `Auto/Performance`)
| Platform / Game | Direct Launch | Load Time | `core_ms` | `blit_ms` | `submit_ms` | Measured FPS | Status |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **PSP** (`战神-奥林匹斯之链`) | **Yes** (`ppsspp_libretro.so`, `480×272`) | **21 ms** | `1.52–1.90 ms` (menu/FMV) / `9.53–24.12 ms` (3D) | `0.25–0.92 ms` | `6.41–8.82 ms` (3D) / `11.0–14.6 ms` (vsync) | **59.9–60.2 FPS** (menu/FMV), **31.3–56.5 FPS** (heavy 3D) | **PASS** — video, audio, controls, pause menu, 40MB `.resume.state` all clean; standalone fallback also verified before `libGLESv2` fix. |
| **SS** (`Panzer Dragoon II Zwei`) | **Yes** (`yabasanshiro_libretro.so`, `original`) | `2.51 s` | `5.11–13.71 ms` (typical) / `16.4–24.8 ms` (heavy) | `0.23–0.49 ms` | `6.00–9.00 ms` | **45.0–59.9 FPS** (typical), **29.5–40.1 FPS** (heavy) | **PASS** — video, audio, pause menu, 9MB `.resume.state` all clean. |
| **DC** (`Crazy Taxi`, `dc = "none"`) | **Yes** (`flycast_libretro.so`, `640×480`) | `163 ms` | `8.08–15.83 ms` | `0.28–0.93 ms` | **`10.08–11.67 ms`** | **36.7–52.3 FPS** (downtown ~40–45 FPS) | **PASS (below 60 target)** — improved over baseline; switching `lcd3x` -> `none` only saved ~1.1ms (`11.4ms` -> `10.2ms`). |
| **N64** (`007 - GoldenEye`) | **Deferred** (denylisted -> RetroArch) | `191–211 ms` | — | — | — | — | **BLOCKED (Phase 2c)** — emits `first HW frame 640x480` on fresh boot, then black screen + crashes/segfaults on both double-FBO and `FLUXUI_HW_SINGLE_FBO=1`. |

### 4. Key Findings & Open Questions for Phase 2c / Upstream
1. **Why DC `Crazy Taxi` still stalls at ~40–45 FPS (`submit = 10.1–11.5 ms`)**:
   - Even with `dc = "none"` (no shader cost) and the 2-FBO ring + `glFlush()`, `SDL_GL_SwapWindow` (`eglSwapBuffers`) still runs synchronously on the core thread and blocks RK3562 `libmali` KMSDRM for `10.1–11.5 ms` on top of `core_ms = 11.8–14.9 ms` (`sum ~22–26 ms`).
   - Next step to hit **55–60 FPS** on DC: either decouple presentation/swap via a shared-context / triple-buffered DRM flip thread (or lower `flycast` internal render/volume-modifier cost) rather than single-thread `eglSwapBuffers`.
2. **N64 `mupen64plus_next_libretro.so` (Phase 2c)**:
   - Safely kept in `DIRECT_LIBRETRO_DENYLIST` (RetroArch fallback) for PR #75 merge safety.
   - Follow-up options to test: build `mupen64plus_next` with `GLES2` (instead of `GLES3`) or `parallel_n64_libretro.so`, and test with a non-GoldenEye ROM (e.g. `Super Mario 64`) since GoldenEye is famously picky with GLideN64 FB emulation.
3. **Side-note (ROM scanner)**:
   - `/mnt/sdcard/Roms/SATURN/YabaSanshiro/yabasanshiro/backup.bin` is currently picked up as a launchable `.bin` game entry; consider skipping emulator backup/subdirectory folders in `flux-core` scanner.
4. **PSP follow-up**:
   - Currently defaults to crisp/fast `ppsspp_internal_resolution = "480x272"` (1x). We can expose a user-facing 1x/2x (`960x544`) core option for lighter 2D/3D PSP titles.
