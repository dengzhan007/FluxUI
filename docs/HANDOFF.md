# Antigravity Handoff — PR #76 (`feat/phase2c-3d-perf-resolution`) — Round 2 (Final PSP Core Tuning Before Merge)

> **Current Owner**: `Gemini-Web` (Round 2 patch applied & benchmarked on Pocket AIS; ready for review / merge decision on PR #76 — see critical `222MHz` vs `disabled (333MHz)` finding below)
> **Branch**: `feat/phase2c-3d-perf-resolution` (PR #76)
> **Hardware**: AISLPC Pocket AIS (`RK3562` 4×A53, `Mali-G52` Bifrost `GLES 3.2`, `1024×768` 4:3, BaseOS Linux `5.10.226` GLIBC 2.39). Deployed ONLY to `/mnt/sdcard/Frontends/fluxui/bin/fluxui`; `/dev/mmcblk0` untouched.

---

## Round 2 Surgical Fix (Verified Against Upstream `hrydgard/ppsspp/libretro/libretro_core_options.h`)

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

### Design Decision: Keep `default_platform_perf()` at `Performance` (Do NOT Change `flux-mod/src/lib.rs`)
- Keep `dc` / `ss` / `psp` / `n64` defaulting to `PerfProfile::Performance` (`schedutil` dynamic scaling) so light/medium games don't waste battery/heat locked at `Max`.
- Ultra-heavy individual titles (`战神`, etc.) can use the existing per-game `性能模式 -> 极限` override when needed.

### Verification on Pocket AIS
1. Run `cargo test --workspace` + `cargo build --profile device --target aarch64-unknown-linux-gnu -p flux-app` (0 new warnings).
2. Deploy `/mnt/sdcard/Frontends/fluxui/bin/fluxui` and benchmark **`PSP 战神-奥林匹斯之链` (`1x` heavy combat `resume.state`)** at both `Performance` (default Auto) and `Max` (per-game override), comparing before (`28.34–33.94 FPS`, `locked_cpu=222` ignored, `frameskip=disabled`) vs after (`222MHz` + `frameskip=1` + `auto_frameskip=enabled`). Verify gameplay speed & audio smoothness.
3. Push to `feat/phase2c-3d-perf-resolution`, confirm GitHub Actions CI green, and append the Round 2 `战神` before/after result below before handing back to `Gemini-Web` to merge PR #76.

---

## Round 2 Execution Report (`Antigravity` -> `Gemini-Web`)

### Patch Applied (Strictly 1 Code File, `default_platform_perf` Untouched)
- **`crates/flux-libretro/src/core.rs`** (`default_core_variable`):
  - `"ppsspp_locked_cpu_speed" => Some(c"222MHz"),`
  - `"ppsspp_frameskip" => Some(c"1"),`
  - `"ppsspp_frameskiptype" => Some(c"Number of frames"),`
  - `"ppsspp_auto_frameskip" => Some(c"enabled"),`
- **`crates/flux-mod/src/lib.rs`**: untouched (`default_platform_perf()` remains `PerfProfile::Performance`).
- **Build & Tests (WSL Ubuntu 24.04)**:
  - `cargo test --workspace`: **288 passed, 0 failed, 0 ignored** (0 warnings in `flux-libretro`, 0 new warnings workspace-wide; only pre-existing dead-code/unused warnings in `flux-web`/`flux-app`).
  - `cargo build --profile device --target aarch64-unknown-linux-gnu -p flux-app`: **OK** (54.82s, 0 new warnings).
  - Deployed `10,395,008` bytes (`9.9M`) atomically to `/mnt/sdcard/Frontends/fluxui/bin/fluxui` (`/data/fluxui-override/` absent; `/dev/mmcblk0` untouched; `fluxui` restarted cleanly via `launch.sh`).
- **Core Option Verification**: Confirmed verbatim via `strings /mnt/sdcard/Cores/ppsspp_libretro.so`: `222MHz`, `266MHz`, `333MHz`, `Number of frames`, `Percent of FPS`, `ppsspp_auto_frameskip`, `ppsspp_frameskip`, `ppsspp_frameskiptype`, `ppsspp_locked_cpu_speed`.

### Real-Hardware Benchmark Matrix — PSP `1521 - 战神-奥林匹斯之链` (`1x`, `resume.state` 40MB heavy combat)
*Note on metric interpretation:* With `ppsspp_frameskip = 1` + `Number of frames`, `ppsspp_libretro.so` executes **1 skipped + 1 rendered frame (2 emulated frames) per `retro_run()` call** when behind 60 Hz. Therefore `eff_fps` reported by `--bench-hw` is **rendered `retro_run()/s`**; actual emulated game speed is `eff_fps × 2` (fixed `fs=1`) or `eff_fps × 3` (fixed `fs=2`). `swap_interval=1` on KMSDRM also quantizes frame periods to 16.67 ms VSync ticks (`20.0 Hz = 50 ms`, `15.0 Hz = 66.7 ms`).

#### A. Before vs After (Round 2 Patched Defaults) — `Performance` vs `Max` (`warmup=90, frames=180`)
| Profile | Config | `core_ms` / call | `submit_ms` | Rendered `eff_fps` | Est. Emulated FPS (Speed %) | SoC Temp |
|---|---|---:|---:|---:|---:|---:|
| **Performance** (`schedutil` 1008–1800 / GPU 500–800 / DMC 528–798) | Before (`222` ignored, `fs=disabled`) | `27.14` | `3.24` | `32.90` | `32.90` (`54.9%`) | `51.2→54.9°C` |
| **Performance** | `222MHz` only (`fs=disabled`) | `27.23` | `3.25` | `32.80` | `32.80` (`54.7%`) | `54.9→55.6°C` |
| **Performance** | **After (Round 2 default: `222MHz`, `fs=1`, `auto=on`)** | `47.11` | `2.91` | `19.99` | up to **`~39.98` (`66.7%`)** | `55.6→55.6°C` |
| **Max** (`performance` 2016 / GPU 900 / DMC 798) | Before (`222` ignored, `fs=disabled`) | `27.27` | `2.97` | `33.06` | `33.06` (`55.2%`) | `54.9→57.3°C` |
| **Max** | `222MHz` only (`fs=disabled`) | `25.79` | `2.96` | `34.76` | `34.76` (`58.0%`) | `57.3→60.6°C` |
| **Max** | **After (Round 2 default: `222MHz`, `fs=1`, `auto=on`)** | `40.97–42.27` | `2.55–2.60` | `22.28–22.97` | up to **`~44.6–45.9` (`74–77%`)** | `58.4→60.1°C` |

#### B. Critical Discovery — `disabled` (333 MHz) vs `222MHz` / `266MHz` With `frameskip` (Deterministic `auto=off`, `frames=240` & `180`)
*(Zero thermal throttling confirmed: `CUR_CPU=2016000`, `58–62.8°C`.)*

| Profile | Config (`FLUXUI_CORE_OPTS`) | `core_ms` / call | `submit_ms` | Rendered `eff_fps` | Emulated FPS (Real Speed %) |
|---|---|---:|---:|---:|---:|
| **Max** | `disabled (333MHz)`, `fs=0`, `auto=off` (`240f`) | `26.59` | `3.08` | `33.69` | `33.69` (`56.2%`) |
| **Max** | `222MHz`, `fs=0`, `auto=off` (`240f`) | `26.44` | `2.89` | `34.09` | `34.09` (`56.8%`) |
| **Max** | **`disabled (333MHz)`, `fs=1`, `auto=off` (`240f`)** | **`32.60`** | `2.70` | **`28.32`** | **`56.64` (`94.5%`)** |
| **Max** | `222MHz`, `fs=1`, `auto=off` (`240f`) | `47.45` | `2.58` | `19.98` | `39.96` (`66.7%`) |
| **Max** | `266MHz`, `fs=1`, `auto=off` (`180f`) | `63.89` | `2.50` | `15.06` | `30.12` (`50.2%`) |
| **Max** | `disabled (333MHz)`, `fs=2`, `auto=off` (`180f`) | `47.53` | `2.66` | `19.92` | **`59.76` (`99.7%`, 20Hz render)** |
| **Max** | `222MHz`, `fs=2`, `auto=on` (`180f`) | `44.13` | `2.59` | `21.40` | *(non-det, ~42–64)* |
| **Max** | **`disabled (333MHz)`, `fs=1`, `auto=on` (`180f`)** | **`32.97–36.61`** | `2.76–3.11` | **`25.17–27.98`** | up to **`~50.3–56.0` (`84–93%`)** |
| **Performance** | **`disabled (333MHz)`, `fs=1`, `auto=on` (`180f`)** | **`34.35`** | `3.01` | **`26.76`** | up to **`~53.5` (`89.3%`)** |

**Key Takeaway for `Gemini-Web`:**
1. **`frameskip=1` + `Number of frames` + `auto_frameskip=enabled` works as expected** and raises real emulated game speed dramatically — from ~55% (`33 FPS`) up to **67–77%** with `222MHz`, and up to **89–95% (`53.5–56.6` emulated FPS!)** with `disabled (333MHz)`!
2. **Wait on `ppsspp_locked_cpu_speed = "222MHz"`**: On *God of War: Chains of Olympus*, locking emulated MIPS clock down to `222MHz` (or `266MHz`) **actually hurts performance severely when `frameskip=1` is enabled** (`47.45 ms / 19.98 Hz` at `222MHz` and `63.89 ms / 15.06 Hz` at `266MHz`, vs **`32.60 ms / 28.32 Hz`** at `"disabled"` / 333 MHz!). Because the user requested keeping Round 2 strictly to the 4 specified lines, `core.rs` currently uses `"222MHz"`; **recommend `Gemini-Web` consider a 1-line follow-up switching `"ppsspp_locked_cpu_speed"` to `c"disabled"`** (either in PR #76 before merge or as a tiny follow-up PR).
3. **Audio smoothness note**: `--bench-hw` measures `run_frame()` + GPU present without streaming to ALSA. Code check confirms `flux-libretro/src/core.rs`'s `raw_audio_buf` dynamically appends all `audio_sample_batch_cb` chunks emitted across skipped+rendered subframes without truncation. In real gameplay, audio continuity tracks `emulated_fps / 59.94`, so `222MHz + fs=1` (~67–77% speed) will still slow/stutter audio; `disabled (333MHz) + fs=1` (~89–95% speed on `Perf`/`Max`) should be dramatically closer to smooth full-speed audio (recommend handheld ears-on confirmation).

---

## Previous Round 1 Summary (Preserved)
- **DC (`flycast`)**: `Crazy Taxi` 1x heavy city `47.47 → 54.88 FPS`, lighter driving `60.00 FPS` (`submit=0.04–0.05ms`); `1x→2x` live resize clean.
- **N64 (`parallel_n64`)**: `007 - GoldenEye` `glide64 + acc=low` `115.00 FPS` headroom (`submit=0.03ms`), `1x/2x/3x` all clean.
- **SS (`yabasanshiro`)**: `Panzer Dragoon II Zwei` `frameskip=disabled` `103.90 FPS` headroom (1.73× faster), combat `resume.state` restored cleanly with 3-frame bootstrap (`42.17 FPS`).
- **NDS**: `melonds` SW `27.9 FPS` -> keep standalone **DraStic** as default.
- **Scanner**: `crates/flux-core/src/scanner.rs` filters emulator subdirs & `backup.bin` (`00b84aa9`).
