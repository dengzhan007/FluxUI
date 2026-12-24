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
