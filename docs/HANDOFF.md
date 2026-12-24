# Antigravity Handoff — PR #76 (`feat/phase2c-3d-perf-resolution`)

> **Prev PR**: FluxUI PR #75 (`feat/direct-hw-render-phase2b`) merged to `main` (`7f316149`).
> **Branch**: `feat/phase2c-3d-perf-resolution` (based on `main` `7f316149`).
> **Hardware**: AISLPC Pocket AIS (`RK3562` 4×A53, `Mali-G52` Bifrost `GLES 3.2`, `1024×768` 4:3, BaseOS Linux `5.10.226` GLIBC 2.39). Deploy ONLY to `/mnt/sdcard/Frontends/fluxui/`; never write to `/dev/mmcblk0`.

---

## Goal

Four coordinated deliverables on `feat/phase2c-3d-perf-resolution`:

1. **Multi-Resolution Rendering Setting (`1x` / `2x` / `3x`)** across all scalable 3D platforms (`psp`, `dc`/`naomi`, `ps1`, `ss`, `n64`, `nds`) with 3-level hierarchy (`per-game > per-platform > 1x default`), In-Game Pause Menu + `START` Quick Modal + `config.toml` persistence.
2. **Full-Stack Performance Optimization for ALL Sub-60 FPS Platforms (`DC`, `PSP`, `SS`, `N64`)**:
   - Attack the shared `HW_RENDER` presentation bottleneck (`SDL_GL_SwapWindow` / `eglSwapBuffers` blocking core thread `6.0–11.5 ms` on RK3562 `libmali` KMSDRM) plus per-core speed tuning (`flycast`, `ppsspp`, `yabasanshiro`, N64).
3. **N64 Phase 2c & NDS Phase 3 Direct-Launch Evaluation**:
   - Verify newly added GLIBC 2.39 `mupen64plus_next` (GLES2) and `parallel_n64_libretro.so` CI builds on Pocket AIS (`Super Mario 64` + `007 - GoldenEye`).
   - Benchmark stock `GLIBC_2.38` `/run/emmc-sys/usr/lib/libretro/melonds_libretro.so` vs standalone `DraStic` on `nds`.
4. **ROM Scanner Cleanup (`flux-core`)**:
   - Exclude emulator internal save/backup subdirectories and files (e.g., `SATURN/YabaSanshiro/yabasanshiro/backup.bin`).

---

## Already Done by Gemini-Web

- Updated `.github/workflows/build-cores.yml` (commit `cfff1dec`) adding two new `ubuntu-24.04` aarch64 GLIBC `<= 2.39` cross-compile jobs:
  - `build-mupen64plus-next-gles2-aarch64` (`platform=arm64_cortex_a53_gles2`, artifact `mupen64plus-next-gles2-libretro-aarch64`)
  - `build-parallel-n64-aarch64` (`FORCE_GLES=1 WITH_DYNAREC=aarch64`, artifact `parallel-n64-libretro-aarch64`)
  - Opening PR #76 automatically triggers `Build Compatible Libretro Cores` on GitHub Actions.

---

## Tasks for Antigravity

### Task 1: Multi-Resolution Rendering Setting (`flux-core`, `flux-libretro`, `flux-app`)
1. **Config & Data Model (`flux-core` / `config.rs`)**:
   - Add `RenderScale` enum: `Auto` (follows platform; platform default = `X1`), `X1` (`1x 原生`), `X2` (`2x 高清`), `X3` (`3x 超清`).
   - Persist `platform_render_scale: HashMap<String, RenderScale>` and `game_render_scale: HashMap<String, RenderScale>` (mirroring PR #74's `platform_perf` / `game_perf` 3-level hierarchy: `game > platform > X1`).
   - Helper `platform_supports_render_scale(platform_id: &str) -> bool`: return `true` for `ps1`, `n64`, `ss`, `dc`, `naomi`, `psp`, `nds`; `false` for pure 2D platforms (`nes`, `snes`, `gb`, `gbc`, `gba`, `md`, `pce`, `neogeo`, `arcade`, `fbneo`, etc.).
2. **Core Option Mapping (`crates/flux-libretro/src/core.rs`)**:
   - Map resolved `RenderScale` (`1x` / `2x` / `3x`) into exact core variables and set `variables_updated = true` on live changes:
     - **PSP (`ppsspp`)**: `ppsspp_internal_resolution` -> `"480x272"` (`1x`), `"960x544"` (`2x`), `"1440x816"` (`3x`).
     - **DC / NAOMI (`flycast`)**: `flycast_internal_resolution` -> `"640x480"` (`1x`), `"1280x960"` (`2x`), `"1920x1440"` (`3x`, or clamp to `"1280x960"` if `flycast` caps on Mali-G52 — verify exact supported strings).
     - **PS1 (`pcsx_rearmed` / `swanstation`)**:
       - `pcsx_rearmed`: `pcsx_rearmed_neon_enhancement_enable` = `"disabled"` (`1x`) / `"enabled"` (`2x`/`3x`, capped at 2x), `pcsx_rearmed_neon_enhancement_no_main` = `"disabled"`.
       - `swanstation` / `duckstation` (if present): `duckstation_GPU.ResolutionScale` = `"1"` / `"2"` / `"3"`.
     - **SS (`yabasanshiro`)**: `yabasanshiro_resolution_mode` -> `"original"` (`1x`), `"2x"` (`2x`), `"4x"` (`3x`/max — verify exact option string in `yabasanshiro` `retro_variables`).
     - **N64 (`mupen64plus_next` / `parallel_n64`)**:
       - `mupen64plus-43screensize` -> `"320x240"` (`1x`) or `"640x480"` (`2x`), `"960x720"` (`3x`); `parallel-n64-screensize` -> `"320x240"` / `"640x480"` / `"960x720"`.
     - **NDS (`melonds`)**: `melonds_opengl_resolution` -> `"1x native (256x192)"`, `"2x native (512x384)"`, `"3x native (768x576)"`.
   - Verify `HwFboState` 2-FBO ring dynamically resizes both color textures & depth/stencil renderbuffers cleanly when resolution changes mid-game without black frames or GL errors.
3. **UI Surfaces (`crates/flux-app/src/ui/ingame.rs`, `mod.rs`, `state.rs`)**:
   - **In-Game Pause Menu**: show `渲染分辨率` row ONLY when `platform_supports_render_scale(platform_id)` is true (`跟随平台 (Xx)` / `1x 原生` / `2x 高清` / `3x 超清`). Apply immediately via `set_render_scale()` (plus toast if the core requires restart to re-init framebuffer).
   - **Main UI `START` Quick Modal & Platform Settings**: allow setting per-platform `渲染分辨率` and per-game override, mirroring the `性能模式` layout.

### Task 2: Sub-60 FPS Platform Performance Optimization (`DC`, `PSP`, `SS`, `N64`)
1. **Shared `HW_RENDER` Presentation / Swap Bottleneck (`submit_ms = 6.0–11.5 ms`)**:
   - Measure on Pocket AIS what causes the `10.1–11.5 ms` `SDL_GL_SwapWindow` stall:
     - **Test A (`SwapInterval`)**: A/B test `SDL_GL_SetSwapInterval(0)` vs `1` (plus software frame pacing to `59.85 Hz` when FPS > 60 so 2D/menus don't run uncapped). Check if `submit_ms` drops dramatically AND whether KMSDRM exhibits tearing or stays tear-free.
     - **Test B (Async Present Thread / Shared EGLContext)**: If `SwapInterval(0)` tears or still blocks in `libmali`, decouple presentation onto a dedicated Present thread using `EGL_KHR_fence_sync` + shared EGLContext texture handoff from the 2-FBO (or 3-FBO) ring so `core` dynarec overlaps with GPU rasterization & DRM pageflip.
   - Ship the cleanest, tear-free solution that measurably cuts `submit_ms` across **DC, PSP, SS, and N64**.
2. **Per-Core Performance Tuning (A/B benchmark on Pocket AIS)**:
   - **DC (`flycast`)**: A/B test `flycast_threaded_rendering = "enabled"`, `flycast_alpha_sorting = "per-triangle (normal)"`, `flycast_volume_modifier_enable` (`disabled` vs `enabled`), `flycast_div_matching = "auto"`, and `flycast_auto_skip_frame` (`disabled` vs `some`).
   - **PSP (`ppsspp`)**: A/B test `ppsspp_fast_memory = "enabled"`, `ppsspp_gpu_hardware_transform = "enabled"`, `ppsspp_vertex_cache = "enabled"`, `ppsspp_lazy_texture_caching = "enabled"`, `ppsspp_spline_quality = "low"`, `ppsspp_block_transfer_gpu = "enabled"`, and `ppsspp_auto_frameskip` on `战神-奥林匹斯之链`.
   - **SS (`yabasanshiro`)**: A/B test `yabasanshiro_frameskip = "enabled"`, `yabasanshiro_polygon_mode`, `yabasanshiro_rbg_use_compute_shader = "disabled"`, `yabasanshiro_sh2coretype = "dynarec"` on `Panzer Dragoon II Zwei`.
   - Record before/after `core_ms`, `blit_ms`, `submit_ms`, `fps` for EVERY sub-60 FPS platform at both `1x` and `2x`!

### Task 3: N64 Phase 2c + NDS Phase 3 + ROM Scanner Cleanup
1. **N64 Phase 2c**:
   - Verify `build-mupen64plus-next-gles2-aarch64` and `build-parallel-n64-aarch64` CI jobs pass (`ARM aarch64`, `GLIBC <= 2.39`), patching `.github/workflows/build-cores.yml` if needed.
   - Deploy both to Pocket AIS `/mnt/sdcard/Cores/` and test with `Super Mario 64` (and `007 - GoldenEye`): whichever runs cleanly in-process via `HW_RENDER` without black-screen/segfault, wire it as the preferred TF-card direct core for `n64` (preserving RetroArch fallback when absent).
2. **NDS Phase 3**:
   - Benchmark stock `/run/emmc-sys/usr/lib/libretro/melonds_libretro.so` (`GLIBC_2.38`, already on eMMC!) direct in-process vs standalone `DraStic` on Pocket AIS (FPS, dual-screen layout, controls, audio, pause menu). If `melonds` is too slow on RK3562 Cortex-A53 compared to DraStic, document exact FPS numbers and keep DraStic as default (with optional libretro choice).
3. **ROM Scanner Cleanup (`crates/flux-core`)**:
   - Ignore emulator internal save/backup folders and files (e.g., `YabaSanshiro/`, `backup.bin`, `bkram.bin`, `nvmem.bin`) during ROM scanning so `SATURN/YabaSanshiro/yabasanshiro/backup.bin` is never listed as a playable game. Add unit tests.

### Task 4: Verification & Handoff
1. `cargo test --workspace` + `aarch64 --profile device` (0 new warnings).
2. Real-hardware benchmark matrix on Pocket AIS covering **DC, PSP, SS, N64, PS1 (2x), NDS** — both `1x` and `2x` resolution switching + before/after FPS & `submit_ms`.
3. Push to `feat/phase2c-3d-perf-resolution`, confirm GitHub Actions CI green, and append full results to `docs/HANDOFF.md`.
