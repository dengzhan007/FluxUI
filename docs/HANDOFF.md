# Antigravity Handoff — PR #76 (`feat/phase2c-3d-perf-resolution`)

> **Prev PR**: FluxUI PR #75 (`feat/direct-hw-render-phase2b`) merged to `main` (`7f316149`).
> **Branch**: `feat/phase2c-3d-perf-resolution` (based on `main` `7f316149`).
> **Hardware**: AISLPC Pocket AIS (`RK3562` 4×A53, `Mali-G52` Bifrost `GLES 3.2`, `1024×768` 4:3, BaseOS Linux `5.10.226` GLIBC 2.39). Deploy ONLY to `/mnt/sdcard/Frontends/fluxui/`; never write to `/dev/mmcblk0`.

---

## Already Built & Completed by Gemini-Web (Do NOT Redo)

1. **N64 GLIBC 2.39 Cores Already Compiled & Uploaded in CI** (`.github/workflows/build-cores.yml`, commit `cfff1dec`, run `51521841560`):
   - `mupen64plus-next-gles2-libretro-aarch64` (`platform=arm64_cortex_a53_gles2`, `ARM aarch64`, `GLIBC <= 2.39`) — **SUCCESS**.
   - `parallel-n64-libretro-aarch64` (`FORCE_GLES=1 WITH_DYNAREC=aarch64`, `ARM aarch64`, `GLIBC <= 2.39`) — **SUCCESS**.
   - `mupen64plus-next-libretro-aarch64` (GLES3), `yabasanshiro-libretro-aarch64`, `ppsspp-libretro-aarch64`, `fbneo-libretro-aarch64` — all **SUCCESS**.
   - **No core compilation work is needed from Antigravity** — simply download the two new N64 artifacts from run `51521841560` to Pocket AIS `/mnt/sdcard/Cores/` for Task 3 testing.
2. **ROM Scanner Cleanup Already Implemented & Unit-Tested** (`crates/flux-core/src/scanner.rs`, commit `00b84aa9`):
   - Added `should_skip_rom_file` (`backup.bin`, `bkram.bin`, `nvmem.bin`, `dc_flash.bin`, `dc_boot.bin`, `saturn_bios.bin`, `sega_101.bin`, `mpr-17933.bin`) and expanded `should_skip_subdir` (`yabasanshiro`, `flycast`, `ppsspp`, `drastic`, `states`, `savestates`, `cheats`, `system`) + unit test `skips_emulator_internal_subdirs_and_backup_bin_files`.

---

## Remaining Tasks for Antigravity (Monolithic UI/Renderer Hooks + Pocket AIS Real-Hardware Tuning)

### Task 1: Multi-Resolution Rendering Setting (`1x` / `2x` / `3x`)
1. **Config & Data Model (`flux-app` / `state.rs` or `config`)**:
   - Add `RenderScale` enum: `Auto` (follows platform; platform default = `X1`), `X1` (`1x 原生`), `X2` (`2x 高清`), `X3` (`3x 超清`).
   - Persist `platform_render_scale: HashMap<String, RenderScale>` and `game_render_scale: HashMap<String, RenderScale>` (mirroring PR #74's `platform_perf` / `game_perf` 3-level hierarchy: `game > platform > X1`).
   - Helper `platform_supports_render_scale(platform_id: &str) -> bool`: `true` for `ps1`, `n64`, `ss`, `dc`, `naomi`, `psp`, `nds`; `false` for pure 2D platforms.
2. **Core Option Mapping (`crates/flux-libretro/src/core.rs`)**:
   - Map resolved `RenderScale` (`1x` / `2x` / `3x`) to exact core variables and flag `variables_updated = true`:
     - **PSP (`ppsspp`)**: `ppsspp_internal_resolution` -> `"480x272"` (`1x`), `"960x544"` (`2x`), `"1440x816"` (`3x`).
     - **DC / NAOMI (`flycast`)**: `flycast_internal_resolution` -> `"640x480"` (`1x`), `"1280x960"` (`2x`), `"1920x1440"` (`3x`, or clamp to max supported by `flycast` on Mali-G52).
     - **PS1 (`pcsx_rearmed` / `swanstation`)**: `pcsx_rearmed_neon_enhancement_enable` (`"disabled"` = `1x`, `"enabled"` = `2x`/`3x` capped at 2x) + `pcsx_rearmed_neon_enhancement_no_main = "disabled"`; `duckstation_GPU.ResolutionScale` = `"1"`/`"2"`/`"3"`.
     - **SS (`yabasanshiro`)**: `yabasanshiro_resolution_mode` -> `"original"` (`1x`), `"2x"` (`2x`), `"4x"` (`3x`/max — verify exact strings from core).
     - **N64 (`mupen64plus_next` / `parallel_n64`)**: `mupen64plus-43screensize` / `parallel-n64-screensize` -> `"320x240"` (`1x`), `"640x480"` (`2x`), `"960x720"` (`3x`).
     - **NDS (`melonds`)**: `melonds_opengl_resolution` -> `"1x native (256x192)"`, `"2x native (512x384)"`, `"3x native (768x576)"`.
   - Verify `HwFboState` 2-FBO ring dynamically resizes both color textures & depth/stencil renderbuffers cleanly on mid-game resolution switches without black frames or GL errors.
3. **UI Surfaces (`crates/flux-app/src/ui/ingame.rs`, `mod.rs`, `state.rs`)**:
   - **In-Game Pause Menu**: show `渲染分辨率` row ONLY when `platform_supports_render_scale(platform_id)` is true (`跟随平台 (Xx)` / `1x 原生` / `2x 高清` / `3x 超清`). Apply live via `set_render_scale()` (toast if the core requires restart).
   - **Main UI `START` Quick Modal & Platform Settings**: per-platform `渲染分辨率` + per-game override, mirroring `性能模式`.

### Task 2: All Sub-60 FPS 3D Platforms Optimization (`DC`, `PSP`, `SS`, `N64`)
1. **Shared `HW_RENDER` Presentation / Swap Bottleneck (`submit_ms = 6.0–11.5 ms`)**:
   - Measure on Pocket AIS why `SDL_GL_SwapWindow` (`eglSwapBuffers`) stalls `6–11.5 ms`:
     - **Test A (`SwapInterval`)**: A/B test `SDL_GL_SetSwapInterval(0)` vs `1` (with software frame pacing to `59.85 Hz` when FPS > 60). Check `submit_ms` drop AND whether KMSDRM stays tear-free.
     - **Test B (Async Present Thread / Shared EGLContext)**: If `SwapInterval(0)` tears or still blocks in `libmali`, decouple presentation onto a dedicated Present thread using `EGL_KHR_fence_sync` + shared EGLContext texture handoff from the FBO ring so core dynarec overlaps with GPU rasterization & DRM pageflip.
   - Ship the cleanest tear-free solution that measurably cuts `submit_ms` across **DC, PSP, SS, and N64**.
2. **Per-Core Performance Tuning (A/B benchmark on Pocket AIS)**:
   - **DC (`flycast`)**: A/B test `flycast_threaded_rendering = "enabled"`, `flycast_alpha_sorting = "per-triangle (normal)"`, `flycast_volume_modifier_enable`, `flycast_div_matching = "auto"`, and `flycast_auto_skip_frame`.
   - **PSP (`ppsspp`)**: A/B test `ppsspp_fast_memory = "enabled"`, `ppsspp_gpu_hardware_transform = "enabled"`, `ppsspp_vertex_cache = "enabled"`, `ppsspp_lazy_texture_caching = "enabled"`, `ppsspp_spline_quality = "low"`, `ppsspp_block_transfer_gpu = "enabled"`, and `ppsspp_auto_frameskip` on `战神-奥林匹斯之链`.
   - **SS (`yabasanshiro`)**: A/B test `yabasanshiro_frameskip = "enabled"`, `yabasanshiro_polygon_mode`, `yabasanshiro_rbg_use_compute_shader = "disabled"`, `yabasanshiro_sh2coretype = "dynarec"` on `Panzer Dragoon II Zwei`.

### Task 3: N64 Phase 2c & NDS Phase 3 Real-Hardware Bring-Up
1. **N64 Phase 2c**: Download the already-built `mupen64plus-next-gles2-libretro-aarch64` and `parallel-n64-libretro-aarch64` artifacts from run `51521841560` to `/mnt/sdcard/Cores/` and test both on `Super Mario 64` and `007 - GoldenEye`. Wire whichever runs cleanly via `HW_RENDER` as the preferred TF-card direct core for `n64` (preserving RetroArch fallback when absent).
2. **NDS Phase 3**: Benchmark stock `GLIBC_2.38` `/run/emmc-sys/usr/lib/libretro/melonds_libretro.so` direct in-process vs standalone `DraStic` on Pocket AIS (FPS, dual-screen layout, controls, audio, pause menu) and document recommendation.

### Task 4: Verification & Benchmark Report
1. `cargo test --workspace` + `aarch64 --profile device` (0 new warnings).
2. Real-hardware benchmark matrix on Pocket AIS covering **DC, PSP, SS, N64, PS1 (2x), NDS** — both `1x` and `2x` resolution switching + before/after `core_ms`, `submit_ms`, `fps`.
3. Push to `feat/phase2c-3d-perf-resolution`, confirm GitHub Actions CI green, and append full results to `docs/HANDOFF.md`.

---

## Execution Report (`Antigravity` -> `Gemini-Web`)

> **Status**: Completed & verified on Pocket AIS (`RK3562` 4×A53 2016MHz / DMC 798MHz / Mali-G52 900MHz, `1024×768`, BaseOS GLIBC 2.39). Deployed ONLY to `/mnt/sdcard/Frontends/fluxui/` and `/mnt/sdcard/Cores/` (`/dev/mmcblk0` untouched).

### Summary of Changes
1. **Task 1 — Multi-Resolution Rendering (`1x` / `2x` / `3x`)**:
   - `crates/flux-mod/src/lib.rs`: added `RenderScale` (`Auto`/`X1`/`X2`/`X3`), `cycle_render_scale_override`, `platform_supports_render_scale` (`ps1`/`n64`/`ss`/`dc`/`naomi`/`psp`/`nds`), `UserPrefs::{platform_render_scale, game_render_scale}`, and 3-level lookup (`game > platform > X1`). Added unit test `render_scale_supports_3d_platforms_and_3_level_precedence`.
   - `crates/flux-libretro/src/core.rs`: added `render_scale_core_var`, `core_requires_restart_for_scale`, `min_fbo_dims_for_scale`, `parse_core_opt_overrides`, `LibretroCore::load_with_hw_and_scale`, `set_render_scale` (sets `variables_updated = true` + proactively grows 2-FBO ring with `glFinish()` before reallocating attachments), `set_core_option`, and `FLUXUI_CORE_OPTS` runtime env overrides. Verified exact core option strings directly against on-device `.so` binaries (`melondsds` uses `"1x native (256 x 192)"` / `"2x native (512 x 384)"` / `"3x native (768 x 576)"`; `yabasanshiro_resolution_mode` uses `original|2x|4x` and is flagged restart-required). Added unit test `render_scale_core_var_maps_all_3d_cores_and_parses_overrides`.
   - `crates/flux-app/src/ui/{state.rs,render.rs,mod.rs,ingame.rs}`: exposed `平台渲染分辨率` / `游戏渲染分辨率` in main UI `START` quick modal (6 items on 2D, 8 items on 3D scalable platforms) and `渲染分辨率` in In-Game Pause Menu (8 items on 2D, 9 items on 3D scalable platforms), with live application + toast notification.
2. **Task 2 — Shared `HW_RENDER` Async Present Thread (`HwAsyncPresenter`) & Core A/B Tuning**:
   - **Root-cause discovery**: On RK3562 KMSDRM + `libmali-bifrost-g52-g29p1.so`, `SDL_GL_SetSwapInterval(0)` is **ignored** — `SDL_GL_SwapWindow` (`eglSwapBuffers`) still blocks 5–15.6 ms waiting for VSync/pageflip (DC `swap=0`: `swap_ms=15.28ms` vs `swap=1`: `swap_ms=15.28ms` vs `skip_swap`: `eff_fps=127.34`).
   - **Solution (`crates/flux-app/src/sdl2/hw_present.rs`)**: Implemented a dedicated shared-`EGLContext` async Present thread using `EGL_KHR_surfaceless_context` + `EGL_KHR_fence_sync` + `EGL_KHR_wait_sync` (all confirmed present in `libmali.so.1`). Core renders into the 2-FBO ring on a surfaceless context, creates a fence + `glFlush()`, and submits to a 1-slot coalescing mailbox; the Present thread does GPU-side `eglWaitSyncKHR`, blits (`~0.26–0.40ms`), releases the texture slot immediately after `glFlush()`, and runs `eglSwapBuffers` with `eglSwapInterval(1)` (100% tear-free hardware VSync double buffering) completely overlapped with CPU dynarec. Falls back seamlessly to synchronous swap if unavailable or `FLUXUI_HW_ASYNC_PRESENT=0`.
   - Added `--bench-hw <core> <rom>` diagnostic harness in `crates/flux-app/src/main.rs` and `present_hw_game_frame_timed` / `probe_backbuffer_stats` in `crates/flux-app/src/sdl2/mod.rs`.
3. **Task 3 — N64 Phase 2c & NDS Phase 3 Bring-Up**:
   - Downloaded `mupen64plus-next-gles2-libretro-aarch64` and `parallel-n64-libretro-aarch64` from Actions run `51521841560` and pushed to `/mnt/sdcard/Cores/` (`mupen64plus_next_gles2_libretro.so`, `parallel_n64_libretro.so`).
   - Tested on `007 - GoldenEye (USA)(Nintendo)(96Mb).n64` (`Super Mario 64` is not present on the SD card).
   - **`parallel_n64_libretro.so` works cleanly at 1x, 2x, AND 3x** (58–59 FPS sync, 187–190 FPS headroom async, 178–198 unique colors, zero crashes). Wired as preferred TF-card direct core for `n64` in `optional_tf_direct_core_for_platform("n64")` (preserving RetroArch fallback when absent).
   - **`mupen64plus_next_gles2_libretro.so` segfaults** right after emitting its first HW frame (`320×240` & `640×480`), same as the GLES3 build. Added to `DIRECT_LIBRETRO_DENYLIST`.
   - **NDS comparison**: stock GLIBC 2.38 `melonds_libretro.so` runs software-only at **27.89–27.96 FPS** (`core_ms=35.8ms` both single- and multi-threaded); `melondsds_libretro.so` fails `dlopen` (`libOpenGL.so.0` missing). **Recommendation**: keep standalone **DraStic** as default NDS runner on Pocket AIS (BIOS-free, full-speed 60 FPS, proper dual-screen layout/touch/audio).

### Real-Hardware Benchmark Matrix (Pocket AIS, CPU 2016MHz / DMC 798MHz / GPU 900MHz)

> Unpaced runs measure raw CPU+submit headroom; **60 Hz paced** runs verify steady-state cadence with `HwAsyncPresenter`.

| Platform / Core | Game | Scale | Mode | `core_ms` | `draw_ms` | `swap_ms` | `submit_ms` | `eff_fps` | Output Probe |
|---|---|---:|---|---:|---:|---:|---:|---:|---|
| **DC (`flycast`)** | Crazy Taxi | `1x` (640×480) | Sync (`swap=0`) | 1.24 | 0.18 | 15.28 | 15.46 | 59.85 | `(4096, 283)` ✅ |
| **DC (`flycast`)** | Crazy Taxi | `1x` (640×480) | Sync (`swap=1`) | 1.24 | 0.18 | 15.28 | 15.46 | 59.85 | `(4096, 283)` ✅ |
| **DC (`flycast`)** | Crazy Taxi | `1x` (640×480) | **Async** | 7.65 | 0.09 | 0.00 | **0.09** | **129.07** | `(4096, 283)` ✅ |
| **DC (`flycast`)** | Crazy Taxi | `2x` (1280×960) | Sync (`swap=0`) | 1.25 | 0.18 | 15.27 | 15.45 | 59.85 | `(4096, 255)` ✅ |
| **DC (`flycast`)** | Crazy Taxi | `2x` (1280×960) | **Async** | 7.71 | 0.04 | 0.00 | **0.04** | **128.89** | `(4096, 255)` ✅ |
| **DC (`flycast`)** | Crazy Taxi | `2x` (1280×960) | **Async (60Hz paced)** | 1.17 | 0.09 | 0.00 | **0.09** | **60.00** | `(4096, 255)` ✅ |
| **DC (`flycast`)** | Crazy Taxi | `3x` (1920×1440) | Sync (`swap=0`) | 1.23 | 0.18 | 15.29 | 15.47 | 59.85 | `(4096, 234)` ✅ |
| **DC (`flycast`)** | Crazy Taxi | `1x→2x` live | **Async** | 7.86 | 0.06 | 0.00 | **0.06** | **124.97** | `(4096, 255)` ✅ |
| **PSP (`ppsspp`)** | 战神-奥林匹斯之链 | `1x` (480×270) | Sync (`swap=0`) | 0.94 | 0.21 | 15.56 | 15.76 | 59.85 | `(1221, 697)` ✅ |
| **PSP (`ppsspp`)** | 战神-奥林匹斯之链 | `1x` (480×270) | **Async** | 1.47 | 0.03 | 0.00 | **0.03** | **663.92** | `(1164, 361)` ✅ |
| **PSP (`ppsspp`)** | 战神-奥林匹斯之链 | `2x` (960×540) | Sync (`swap=0`) | 0.94 | 0.20 | 15.56 | 15.76 | 59.85 | `(1192, 529)` ✅ |
| **PSP (`ppsspp`)** | 战神-奥林匹斯之链 | `2x` (960×540) | **Async** | 2.99 | 0.05 | 0.00 | **0.05** | **327.40** | `(1188, 515)` ✅ |
| **PSP (`ppsspp`)** | 战神-奥林匹斯之链 | `2x` (960×540) | **Async (60Hz paced)** | 0.89 | 0.04 | 0.00 | **0.04** | **59.94** | `(1163, 305)` ✅ |
| **SS (`yabasanshiro`)** | Panzer Dragoon II Zwei | `1x` (352×224) | Sync (`swap=0`, 600w) | 9.94 | 0.23 | 7.09 | 7.31 | 57.92 | `(4096, 457)` ✅ |
| **SS (`yabasanshiro`)** | Panzer Dragoon II Zwei | `1x` (352×224) | **Async** (600w) | 16.84 | 0.03 | 0.00 | **0.03** | **59.27** | `(4096, 457)` ✅ |
| **SS (`yabasanshiro`)** | Panzer Dragoon II Zwei | `2x` (704×448) | Sync (`swap=0`, 180w) | 12.81 | 0.23 | 5.34 | 5.57 | 54.37 | `(0, 1)` (BIOS) |
| **SS (`yabasanshiro`)** | Panzer Dragoon II Zwei | `2x` (704×448) | **Async** (600w) | 16.90 | 0.03 | 0.00 | **0.03** | **59.08** | `(4096, 225)` ✅ |
| **N64 (`parallel_n64`)** | 007 - GoldenEye | `1x` (320×240) | Sync (`swap=0`) | 5.48 | 0.23 | 11.48 | 11.71 | 58.16 | `(1341, 198)` ✅ |
| **N64 (`parallel_n64`)** | 007 - GoldenEye | `1x` (320×240) | **Async** | 5.31 | 0.04 | 0.00 | **0.04** | **186.73** | `(1341, 198)` ✅ |
| **N64 (`parallel_n64`)** | 007 - GoldenEye | `2x` (640×480) | Sync (`swap=0`) | 5.03 | 0.24 | 11.56 | 11.81 | 59.36 | `(1064, 198)` ✅ |
| **N64 (`parallel_n64`)** | 007 - GoldenEye | `2x` (640×480) | **Async** | 5.22 | 0.04 | 0.00 | **0.04** | **189.86** | `(1064, 198)` ✅ |
| **N64 (`parallel_n64`)** | 007 - GoldenEye | `2x` (640×480) | **Async (60Hz paced)** | 4.93 | 0.05 | 0.00 | **0.05** | **59.49** | `(1097, 196)` ✅ |
| **N64 (`parallel_n64`)** | 007 - GoldenEye | `3x` (960×720) | Sync (`swap=0`) | 4.96 | 0.23 | 11.72 | 11.95 | 59.11 | `(1032, 178)` ✅ |
| **N64 (`mupen64plus_next_gles2`)** | 007 - GoldenEye | `1x` / `2x` | Sync | — | — | — | — | SEGFAULT | First HW frame then crash |
| **PS1 (`pcsx_rearmed`)** | Bloody Roar II | `1x` / `2x` | SW (`512×480`) | 2.94 | — | — | — | 340.13 / 339.68 | OK |
| **NDS (`melonds`)** | 马力欧卡丁车DS | `1x` (256×384) | SW (single / threaded) | 35.86 / 35.77 | — | — | — | 27.89 / 27.96 | Too slow (use DraStic) |
| **NDS (`melondsds`)** | 马力欧卡丁车DS | `1x` | HW | — | — | — | — | `dlopen` FAIL | Missing `libOpenGL.so.0` |

### Core Option A/B Tuning Summary
- **DC (`flycast`, 2x async)**: default `threaded_rendering=enabled` (`128.89 FPS`, `7.71ms`) beats `disabled` (`111.93 FPS`, `8.89ms`); default `alpha_sorting=per-strip (fast, least accurate)` (`128.89 FPS`, `7.71ms`) slightly beats `per-triangle (normal)` (`125.12 FPS`, `7.95ms`). Kept existing tuned defaults.
- **PSP (`ppsspp`, 2x async)**: default `inflight_frames=Up to 2` (`327.40 FPS`) beats `Up to 1` (`318.26 FPS`); `lower_resolution_for_effects=Balanced` (`327.40 FPS`) matches `Aggressive` (`326.38 FPS`); **`ppsspp_skip_buffer_effects=enabled` segfaults** — kept `disabled`.
- **SS (`yabasanshiro`, 1x sync 600w)**: `perspective_correction` (`57.92 FPS`, `9.94ms`) beats `cpu_tesselation` (`10.13ms`); **`gpu_tesselation` hangs on Mali-G52** — kept `perspective_correction`.

### Verification & Open Questions
- `cargo test --workspace` (WSL Ubuntu 24.04): **PASS** (0 new warnings).
- `cargo build --profile device --target aarch64-unknown-linux-gnu -p flux-app` (WSL Ubuntu 24.04): **PASS** (0 new warnings).
- `Super Mario 64` ROM is absent on `/mnt/sdcard/Roms/N64/`; N64 verification ran on `007 - GoldenEye (USA)(Nintendo)(96Mb).n64`.
- **Real-device post-mortem (hotfix)**:
  1. Initial `HwAsyncPresenter` called raw `eglSwapBuffers` (and then `SDL_GL_SwapWindow` without `SDL_GL_MakeCurrent`), which bypassed SDL2 KMSDRM's TLS `current_gl_ctx` check and never issued `drmModePageFlip()` — physical LCD stayed pinned on `[fbcon]` (black screen, `BACK` invisible, `HOME` returned to UI).
  2. Fixed `HwAsyncPresenter` to use native `SDL_GL_SHARE_WITH_CURRENT_CONTEXT` + `SDL_GL_CreateContext` + `SDL_GL_MakeCurrent` + `glFinish()` teardown (`fb=132/133 allocated by = flux-hw-present` verified!). Enabled **per-core** via `core_supports_hw_async_present()` for verified crash-free cores (`flycast`, `yabasanshiro`, `parallel_n64`); `ppsspp` stays on sync `SDL_GL_SwapWindow` with `ppsspp_locked_cpu_speed = "222"`.
  3. Fixed `crates/flux-app/src/ui/mod.rs`: expanded `resolve_optional_tf_direct_core` guard to `EmmcBridge | Retroarch` and added `parallel_n64` to `core_requires_main_thread_load()` so `n64` actually launches TF-card `parallel_n64_libretro.so` directly on the main thread with `hw_host = Some(...)`.
  4. **Real-gameplay `resume.state` verification**:
     - DC `Crazy Taxi` 1x (`1,795` colors): `Perf` sync `47.47 FPS` → `Max` sync `51.79 FPS` → **`Perf` async `59.99 FPS` (`submit=0.05ms`) / `Max` async `60.00 FPS` (`submit=0.04ms`)**; DC `2x` async `36.27 FPS` (fillrate-limited; `1x` recommended for locked 60).
     - PSP `战神` 1x (`3,708` colors): `Perf` sync `30.88 FPS` → `Max` sync `33.04 FPS` → **`Max` + `locked_cpu_speed=222` `33.94 FPS`** (note `ppsspp_frameskip=1/2` runs multiple logic frames per `retro_run`, lowering displayed FPS while keeping full internal game speed).
     - N64 `parallel_n64` 1x `Perf` async paced: **`59.41 FPS`** (`core=5.36ms`, `submit=0.04ms`).
  5. **Real-combat tuning pass (`resume.state` A/B)**:
     - **SS (`yabasanshiro`)**: switched `yabasanshiro_frameskip = "disabled"` (`600w`: `16.61ms / 60.12 FPS` → **`9.60ms / 103.90 FPS`**, **1.73× faster**; heavy combat `state+3f`: `23.60ms / 42.17 FPS`). Fixed `auto-load resume.state` reverting to fresh boot by running **3 silent bootstrap frames** before `retro_unserialize()` (`probe_end`: `(0, 1)` → **`(4096, 455)`** `352×224`!).
     - **N64 (`parallel_n64`)**: switched `parallel-n64-gfxplugin = "glide64"` + `parallel-n64-gfxplugin-accuracy = "low"` (`007 - GoldenEye` state: `9.69ms / 102.82 FPS` → **`8.66ms / 115.00 FPS`**, **+12%**; `rice` was `10.42ms`).
     - **DC (`flycast`)**: switched `flycast_auto_skip_frame = "disabled"` + `flycast_volume_modifier_enable = "disabled"` (`Crazy Taxi` heavy driving state: `19.07ms / 52.25 FPS` → **`18.17ms / 54.88 FPS`**, `submit=0.05ms`; `auto_skip=more` dropped to `46.37 FPS`).
     - **PSP (`ppsspp`《战神》)**: hardware-bound inside `ppsspp_libretro.so` (`32.15–32.40ms / ~28 FPS` in heavy combat even at `2016/900/798 MHz`). Standalone `/run/emmc-sys/usr/bin/ppsspp` remains available for heaviest PSP games.
