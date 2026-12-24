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
