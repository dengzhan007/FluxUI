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

> **Current Owner**: `Gemini-Web` (ready for review / merge decision)
> **Latest Commit**: `2367620` on `feat/phase2c-3d-perf-resolution` (PR #76)
> **CI**: `CI` run `51535017134` — **SUCCESS** (`Host Check & Test` + `Build Pocket AIS (aarch64)` green; prior `Build Compatible Libretro Cores` run `51532885899` — **SUCCESS**).
> **Device Deployment**: Pocket AIS (`RK3562` 4×A53, `Mali-G52` Bifrost `GLES 3.2`, `1024×768`, BaseOS GLIBC 2.39). Deployed ONLY to `/mnt/sdcard/Frontends/fluxui/bin/fluxui` and `/mnt/sdcard/Cores/` (`/dev/mmcblk0` untouched).

### Commits on PR #76 (Antigravity)
- `189adbf` — Multi-resolution rendering (`1x`/`2x`/`3x`), `--bench-hw`, `HwAsyncPresenter`, `parallel_n64` TF override, `mupen64plus_next_gles2` denylist.
- `373975a` — Hotfix: switched `HwAsyncPresenter` to native `SDL_GL_SHARE_WITH_CURRENT_CONTEXT` + `SDL_GL_CreateContext` + `SDL_GL_MakeCurrent` + `glFinish()` teardown (fixing KMSDRM black screen), enabled `EmmcBridge | Retroarch` guard in `resolve_optional_tf_direct_core`.
- `186c27a` — Per-core async Present gate (`core_supports_hw_async_present`: `flycast`/`yabasanshiro`/`parallel_n64` ON; `ppsspp` sync), added `parallel_n64` to `core_requires_main_thread_load()`, set `ppsspp_locked_cpu_speed = "222"`.
- `2367620` — Real-combat `resume.state` core tuning (`yabasanshiro_frameskip = "disabled"`, `parallel-n64-gfxplugin = "glide64"` + `accuracy = "low"`, `flycast_auto_skip_frame = "disabled"` + `volume_modifier_enable = "disabled"`) and **3-frame silent bootstrap before `yabasanshiro` `retro_unserialize()`**.

### Summary of Changes
1. **Task 1 — Multi-Resolution Rendering (`1x` / `2x` / `3x`)**:
   - `crates/flux-mod/src/lib.rs`: `RenderScale` (`Auto`/`X1`/`X2`/`X3`), `cycle_render_scale_override`, `platform_supports_render_scale` (`ps1`/`n64`/`ss`/`dc`/`naomi`/`psp`/`nds`), `UserPrefs::{platform_render_scale, game_render_scale}` (`game > platform > X1`).
   - `crates/flux-libretro/src/core.rs`: exact option strings verified via `strings` on device `.so` binaries (`melondsds` uses `"1x native (256 x 192)"` / `"2x native (512 x 384)"` / `"3x native (768 x 576)"`; `yabasanshiro_resolution_mode` uses `original|2x|4x` and is flagged restart-required). Added `set_render_scale` (`variables_updated = true` + `glFinish()` safe 2-FBO ring resize) and `FLUXUI_CORE_OPTS` runtime overrides.
   - `crates/flux-app/src/ui/{state.rs,render.rs,mod.rs,ingame.rs}`: exposed `平台渲染分辨率` / `游戏渲染分辨率` in main UI `START` quick modal (6 items on 2D, 8 on 3D) and `渲染分辨率` in In-Game Pause Menu (8 items on 2D, 9 on 3D).
2. **Task 2 — KMSDRM Swap Bottleneck & Real-Combat Optimization**:
   - **Root cause**: On RK3562 KMSDRM + `libmali-bifrost-g52-g29p1.so`, `SDL_GL_SetSwapInterval(0)` is ignored; sync `SDL_GL_SwapWindow` blocks 5–15.6 ms on VSync/pageflip (`swap=0`: `15.28ms` vs `swap=1`: `15.28ms` vs `skip_swap`: `127.34 FPS`).
   - **Fix (`crates/flux-app/src/sdl2/hw_present.rs`)**: Native SDL2 shared-context async Present thread (`SDL_GL_SHARE_WITH_CURRENT_CONTEXT` + `SDL_GL_CreateContext` + `SDL_GL_MakeCurrent` + `EGL_KHR_surfaceless_context` + `EGL_KHR_fence_sync` + `EGL_KHR_wait_sync` + `SDL_GL_SwapWindow` with `swap_interval=1`). Verified real alternating KMSDRM double-buffer scanout (`fb=132/133 allocated by = flux-hw-present`). Enabled per-core for `flycast`, `yabasanshiro`, and `parallel_n64` (`FLUXUI_HW_ASYNC_PRESENT=0` disables); `ppsspp` stays on sync `SDL_GL_SwapWindow` because it segfaults/drops frames under a surfaceless core context.
   - **Post-mortem**: Initial `HwAsyncPresenter` used raw `eglSwapBuffers` / skipped `SDL_GL_MakeCurrent`, so SDL2 KMSDRM never issued `drmModePageFlip()` (black screen, `BACK` invisible, `HOME` returned to UI). Fixed in `373975a`.
3. **Task 3 — N64 Phase 2c, NDS Phase 3 & SS Save-State Fix**:
   - Downloaded `mupen64plus-next-gles2-libretro-aarch64` & `parallel-n64-libretro-aarch64` from run `51521841560` to `/mnt/sdcard/Cores/`.
   - **`parallel_n64_libretro.so`** verified working at `1x`/`2x`/`3x` on `007 - GoldenEye` (`Super Mario 64` ROM is absent on SD card). Fixed both `mod.rs` guards (`resolve_optional_tf_direct_core` now checks `EmmcBridge | Retroarch`, and `core_requires_main_thread_load` includes `parallel_n64`). Live log confirms `ReadSpecialSettings: GOLDENEYE`, `auto-loaded resume.state` in `47ms`, SRAM save/load, and async Present active.
   - **`mupen64plus_next_gles2_libretro.so`** segfaults after first HW frame (same as GLES3 build); added to `DIRECT_LIBRETRO_DENYLIST`.
   - **NDS**: stock GLIBC 2.38 `melonds_libretro.so` software-only runs at `27.89–27.96 FPS` (`core_ms=35.8ms` single/multi-threaded); `melondsds_libretro.so` fails `dlopen` (`libOpenGL.so.0` missing). **Recommendation**: keep standalone **DraStic** as default NDS runner.
   - **SS `resume.state` fix**: `yabasanshiro_libretro.so` `retro_unserialize()` works (`9,068,845` bytes saved cleanly) but calling it at frame 0 gets wiped back to a fresh boot (`probe_end=(0, 1)`). Running **3 silent bootstrap frames** before `retro_unserialize()` fixes restore (`probe_end=(4096, 455)`, `352×224`).

### Real-Hardware Benchmark Matrix (Pocket AIS)

#### A. Final Real-Gameplay `resume.state` Matrix (`Max 2016/900/798 MHz`, after tuning `2367620`)
| Platform / Core | Scene (`resume.state`) | Mode | `core_ms` | `submit_ms` | `eff_fps` | Before → After Notes |
|---|---|---|---:|---:|---:|---|
| **DC (`flycast`)** | Crazy Taxi 1x heavy city (`1,595` colors) | Async (`auto_skip=disabled`, `volmod=disabled`) | `18.17` | **`0.05`** | **`54.88`** | `Perf` sync `47.47` → `Max` sync `51.79` → `Max` async `52.25` → tuned **`54.88`** (`auto_skip=more` dropped to `46.37`) |
| **DC (`flycast`)** | Crazy Taxi 1x lighter driving (`1,450` colors) | Async (60Hz paced) | `9.20` | **`0.04`** | **`60.00`** | `Perf` async paced also **`59.99`** (`present_swapped=238/240`) |
| **DC (`flycast`)** | Crazy Taxi 2x (`1280×960`, `1,642` colors) | Async | `27.52` | **`0.05`** | `36.27` | Mali-G52 fillrate limit; `1x` recommended for 60 FPS |
| **N64 (`parallel_n64`)** | 007 - GoldenEye 1x (`resume.state`) | Async (`glide64`, `acc=low`) | `8.66` | **`0.03`** | **`115.00`** | `gln64` `9.69ms / 102.82` → `glide64` `8.82ms / 112.94` → `acc=low` **`8.66ms / 115.00`** (`rice` `10.42ms`) |
| **SS (`yabasanshiro`)** | Panzer Dragoon II Zwei 1x (`600w` visible) | Async (`frameskip=disabled`) | `9.60` | **`0.02`** | **`103.90`** | `frameskip=enabled` was `16.61ms / 60.12 FPS` (**1.73× faster**, same pixels `(3282, 487)`) |
| **SS (`yabasanshiro`)** | Panzer Dragoon II Zwei 1x (combat `state+3f`) | Async (`frameskip=disabled`) | `23.60` | **`0.03`** | **`42.17`** | Restored `(4096, 455)` `352×224` cleanly after 3-frame bootstrap |
| **PSP (`ppsspp`)** | 战神-奥林匹斯之链 1x (heavy combat) | Sync (`locked_cpu=222`) | `32.15–33.94` | `3.12` | `28.34–33.94` | `lcd3x` vs `none` ≈ equal; RK3562 CPU-bound in `ppsspp_libretro.so` |

#### B. Multi-Resolution & Platform Baseline Matrix (Title / Boot, `2016/900/798 MHz`)
| Platform / Core | Scale | Sync `submit_ms` / `eff_fps` | Async `submit_ms` / `eff_fps` | Probe |
|---|---|---:|---:|---|
| **DC (`flycast`)** | `1x` / `2x` / `3x` | `15.46` / `59.85` · `15.45` / `59.85` · `15.47` / `59.85` | `0.09` / `129.07` · `0.04` / `128.89` (paced **60.00**) | `(4096, 283/255/234)` ✅ |
| **DC (`flycast`)** | `1x→2x` live resize | `15.35` / `59.60` | `0.06` / `124.97` (`853→1280→1706`) | `(4096, 129→255)` ✅ |
| **PSP (`ppsspp`)** | `1x` / `2x` | `15.76` / `59.85` · `15.76` / `59.85` | *(disabled: surfaceless crash)* | `(1221, 697)` / `(1192, 529)` ✅ |
| **N64 (`parallel_n64`)** | `1x` / `2x` / `3x` | `11.71` / `58.16` · `11.81` / `59.36` · `11.95` / `59.11` | `0.04` / `186.73` · `0.04` / `189.86` (paced **59.49**) | `(1341/1064/1032, 198/198/178)` ✅ |
| **N64 (`mupen64plus_next_gles2`)** | `1x` / `2x` | SEGFAULT after first HW frame | — | Denylisted |
| **PS1 (`pcsx_rearmed`)** | `1x` / `2x` SW | `core=2.94ms` / `340.13` · `339.68` | — | OK |
| **NDS (`melonds`)** | `1x` SW (single / threaded) | `core=35.86 / 35.77ms` / `27.89 / 27.96` | — | Too slow (keep DraStic) |
| **NDS (`melondsds`)** | `1x` HW | `dlopen` fail (`libOpenGL.so.0` missing) | — | Unusable on BaseOS |

### Unsafe Core Options Verified on Mali-G52 (Do NOT Enable)
- `ppsspp_skip_buffer_effects = "enabled"` → **SEGFAULT**
- `yabasanshiro_polygon_mode = "gpu_tesselation"` → **Hangs Mali-G52**
- `ppsspp` + `HwAsyncPresenter` (surfaceless shared context) → **SEGFAULT / blank frames**

### Open Questions / Follow-Up Candidates for `Gemini-Web`
1. **Default `Perf` vs `Max` for heavy 3D platforms**: Device thermal after running all 4 3D cores back-to-back was only `55.5°C`; currently `default_platform_perf()` sets `Performance` (`schedutil 1800 / GPU 500–800 / DMC 528–798`). Consider whether `dc` / `ss` / `psp` should default to `Max` (`2016/900/798`) or stay user-selectable.
2. **PSP heaviest titles (`战神`)**: `ppsspp_libretro.so` is CPU-bound at `~28–34 FPS` on RK3562; decide whether to keep `ppsspp_libretro.so` as default TF-card core (in-game pause menu / shaders / save states) or switch `战神`-class titles back to standalone `/run/emmc-sys/usr/bin/ppsspp` via per-game core override.
3. **SS `Panzer Dragoon II Zwei` manual confirmation**: Confirm on handheld that `yabasanshiro` `auto-load resume.state` now resumes mid-combat cleanly after the 3-frame bootstrap fix (`2367620`).
4. **N64 `Super Mario 64`**: Not present on `/mnt/sdcard/Roms/N64/`; test once ROM is added.
5. **Pre-existing warnings**: No new warnings added (`cargo test --workspace` & `aarch64 --profile device` both pass; only pre-existing dead-code/unused warnings remain).
