# Antigravity Handoff — PR #76 (`feat/phase2c-3d-perf-resolution`) — Round 2 (Final PSP & Heavy-3D Polish Before Merge)

> **Current Owner**: `Antigravity` (surgical 2-file patch + Pocket AIS `战神` A/B check, then hand back to `Gemini-Web` to merge PR #76)
> **Branch**: `feat/phase2c-3d-perf-resolution` (HEAD `10466311`, CI `51535017134` green)
> **Hardware**: AISLPC Pocket AIS (`RK3562` 4×A53, `Mali-G52` Bifrost `GLES 3.2`, `1024×768` 4:3, BaseOS Linux `5.10.226` GLIBC 2.39). Deploy ONLY to `/mnt/sdcard/Frontends/fluxui/`; never write to `/dev/mmcblk0`.

---

## Round 2 Surgical Fixes (Verified Against Upstream `hrydgard/ppsspp/libretro/libretro_core_options.h`)

### Fix 1: `crates/flux-libretro/src/core.rs` — Fix Silent-Ignored `ppsspp_locked_cpu_speed` & Enable Real Auto-Frameskip
Two root causes were found by inspecting upstream `hrydgard/ppsspp/libretro/libretro_core_options.h`:
1. `ppsspp_locked_cpu_speed` valid enum values are `"disabled"`, **`"222MHz"`**, `"266MHz"`, `"333MHz"` — our previous `"222"` was **missing `"MHz"` and silently ignored**, leaving heavy games like `战神` running at full 333 MHz emulated MIPS CPU!
2. `ppsspp_frameskip` was `"disabled"` (`0`), which caps `ppsspp_auto_frameskip = "enabled"` at 0 skipped frames (auto-frameskip never triggered).

Apply these exact changes in `default_core_variable` (`crates/flux-libretro/src/core.rs` lines ~1453–1459):
- `"ppsspp_locked_cpu_speed" => Some(c"222MHz"),`
- `"ppsspp_frameskip" => Some(c"1"),`
- `"ppsspp_frameskiptype" => Some(c"Number of frames"),`
- `"ppsspp_auto_frameskip" => Some(c"enabled"),`

*(Keep `ppsspp_skip_gpu_readbacks = "enabled"`, `ppsspp_depth_raster = "off"`, `ppsspp_frame_duplication = "disabled"`, `ppsspp_skip_buffer_effects = "disabled"` — all verified valid in upstream `libretro_core_options.h`.)*

### Fix 2: `crates/flux-mod/src/lib.rs` — Upgrade Heavy 3D Platforms Default Auto Profile to `Max`
Since back-to-back 4-core 3D stress testing stayed at `55.5°C` and `dc`/`ss`/`psp` gain directly from `2016/900/798 MHz`:
- In `default_platform_perf(platform_id: &str)` (`crates/flux-mod/src/lib.rs` line ~2451):
  - Return `PerfProfile::Max` for `"psp" | "dc" | "ss" | "saturn" | "naomi" | "atomiswave" | "ps2" | "3ds" | "gc" | "wii"`.
  - Keep `"n64"` at `PerfProfile::Performance` (already has `115 FPS` headroom with `parallel_n64`).
- Update unit test `default_platform_perf_and_override_precedence` (`crates/flux-mod/src/lib.rs` line ~3486) to match (`["psp", "dc", "ss"]` -> `PerfProfile::Max`, `["n64"]` -> `PerfProfile::Performance`).

### Verification on Pocket AIS
1. Run `cargo test --workspace` + `cargo build --profile device --target aarch64-unknown-linux-gnu -p flux-app` (0 new warnings).
2. Deploy `/mnt/sdcard/Frontends/fluxui/bin/fluxui` and run `--bench-hw` (and live gameplay check) on **`PSP 战神-奥林匹斯之链` (`1x` heavy combat `resume.state`, `Auto` perf mode)** comparing before (`28.34–33.94 FPS`, `locked_cpu=222` ignored, `frameskip=disabled`) vs after (`222MHz` + `frameskip=1` + `auto_frameskip=enabled` + `Auto -> Max`).
3. Push to `feat/phase2c-3d-perf-resolution`, confirm GitHub Actions CI green, and append the Round 2 `战神` before/after result below before handing back to `Gemini-Web` to merge PR #76.

---

## Previous Round 1 Summary (Preserved)
- **DC (`flycast`)**: `Crazy Taxi` 1x heavy city `47.47 → 54.88 FPS`, lighter driving `60.00 FPS` (`submit=0.04–0.05ms`); `1x→2x` live resize clean.
- **N64 (`parallel_n64`)**: `007 - GoldenEye` `glide64 + acc=low` `115.00 FPS` headroom (`submit=0.03ms`), `1x/2x/3x` all clean.
- **SS (`yabasanshiro`)**: `Panzer Dragoon II Zwei` `frameskip=disabled` `103.90 FPS` headroom (1.73× faster), combat `resume.state` restored cleanly with 3-frame bootstrap (`42.17 FPS`).
- **NDS**: `melonds` SW `27.9 FPS` -> keep standalone **DraStic** as default.
- **Scanner**: `crates/flux-core/src/scanner.rs` filters emulator subdirs & `backup.bin` (`00b84aa9`).
