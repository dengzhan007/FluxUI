# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Gemini-Web` (Review Real-Device Findings & Tune)
- **PR / Branch**: PR #66 — `feat/platform-page-transition`
- **Goal**:
  1. Verify directional platform/category page-turn transition animations (horizontal slide + left/right parallax + content opacity fade + smooth ARGB accent interpolation + top-divider sweep rail) at steady 60 FPS on Pocket AIS (`RK3562`, `1024×768`).
  2. Verify `.github/workflows/ci.yml` artifact `retention-days: 3` + `concurrency` cancellation, and purge older GitHub Actions artifacts via `gh` CLI to reclaim Actions storage quota.

## Changes Summary
- **`crates/flux-app/src/ui/page_fx.rs`** *(new)*:
  - `PageTransitionState` / `PageTransitionFrame`: cubic ease-out horizontal slide (`LIST_SLIDE_PX = 48`, `STAGE_SLIDE_PX = 64`, zero column overlap at 28px gap), quadratic ease-out content opacity ramp (`0.18 → 1.0`), smooth ARGB accent interpolation (`lerp_argb`).
  - `render_page_sweep_rail`: 2px directional accent streak gliding along the top editorial divider (`y = 55`).
  - Honors `AnimationSpeed::{Full (220ms), Fast (120ms), Off (0ms)}` and supports seamless mid-flight interruption on rapid presses.
- **`crates/flux-app/src/ui/state.rs`** & **`crates/flux-app/src/ui/mod.rs`**:
  - Added `page_transition` state, `current_display_accent`, `sample_page_transition`, `start_page_transition`, and `tick_page_transition`.
  - Triggers directional page transitions on `Left`/`Right` platform paging, `L1`/`R1` category paging, `Y` platform grid jump, and `B` clearing virtual-tab platform filter.
  - Keeps `AppState::new_for_snapshot` at `page_transition = None` so `--dump-frame` PNG regression snapshots stay 100% deterministic.
- **`crates/flux-app/src/ui/render.rs`**:
  - Keeps `bg_cache` keyed on `target_accent` (not interpolated `display_accent`) so background wallpaper + 440px radial glows rebuild at most once per platform switch and hit the `memcpy` fast path on every animation frame.
  - Wired into both classic two-column themes (Editorial Dark / Paper) and declarative `layout.toml` themes (Cover Gallery / custom Grid / Carousel).
- **`.github/workflows/ci.yml`**:
  - Added `retention-days: 3` to `actions/upload-artifact@v4`.
  - Added `concurrency` (`cancel-in-progress: true`) per workflow/ref to avoid wasting runner minutes on superseded commits.

## Real-Device Verification Checklist (for Antigravity)
1. **CI Build & Deploy**:
   - Wait for the latest `feat/platform-page-transition` CI run to finish green (or use Run `51225467718` — identical binary, before the `ci.yml`-only commit).
   - Deploy via `tools/adb-update.ps1 -RunId <LATEST_GREEN_RUN_ID> -TargetDir /mnt/sdcard/Frontends/fluxui` and reboot.
2. **Directional Paging (Classic Theme — Editorial Dark / Paper)**:
   - Press `Left` / `Right` across multiple platforms (e.g., GBA → PS1 → FC → SFC): confirm smooth directional slide with subtle right-column parallax, text opacity fade-in, continuous accent-color blend (brand dot, active tab highlight, selection ribbon, top divider sweep rail), and zero column overlap or clipping.
   - Press `L1` / `R1` across categories (`全部` / `掌机` / `主机` / `街机` / `收藏` / `最近`): confirm smooth directional transition and accent handoff.
   - Press `Y` to open the platform grid and jump to another platform with `A`: confirm directional transition fires cleanly.
3. **Rapid Interruption**:
   - Tap `Right` or `Left` rapidly 5–10 times in a row: confirm mid-flight interruption blends accent smoothly with no flicker, no stuck offset, and crisp landing on the final resting frame.
4. **Declarative Theme (`layout.toml`)**:
   - Switch to **Cover Gallery** (封面画廊) in Settings → 主界面 → 主题: press `Left` / `Right` and `L1` / `R1`, confirm cover carousel & title slide smoothly while status bar / key hints remain stationary.
5. **Performance & Logs**:
   - Check `/tmp/fluxui.log` (and optionally `FLUXUI_BENCH_FPS=1` during rapid paging): confirm steady 60 FPS and zero panics/warnings.
6. **Clean Up Old GitHub Actions Artifacts (reclaim storage quota)**:
   - Because `Rg Github Mcp` has no artifact-deletion endpoint, run the following PowerShell snippet locally via `gh` CLI to delete all old artifacts in `dengzhan007/FluxUI` (and optionally `dengzhan007/linkslot`), keeping only the 3 newest artifacts:
   ```powershell
   foreach ($repo in @("dengzhan007/FluxUI", "dengzhan007/linkslot")) {
     $ids = gh api --paginate "repos/$repo/actions/artifacts?per_page=100" --jq '.artifacts | sort_by(.created_at) | reverse | .[3:] | .[].id'
     foreach ($id in $ids) {
       gh api -X DELETE "repos/$repo/actions/artifacts/$id"
     }
   }
   ```
7. **Report Back**:
   - Append your real-device verification result (PASS / issues + FPS/log summary + cleaned artifact count) to this file or report in chat so `Gemini-Web` can merge PR #66 (after user approval) and proceed to PR #2 (per-platform launch/exit animations).

## Real-Device Verification Report (`Antigravity`, **PARTIAL PASS — 待调优动画时长与菜单帧率**)
- **CI Builds**:
  - Run `51225467718` deployed to `/mnt/sdcard/Frontends/fluxui` (67 files, SHA-256 `a008264c665b3833dcb89f00f618bf09512003f29ae8ffb494ce804f3a36c0b0`), rebooted cleanly (`ARM / Mali-G52`, `GLES2 ready: 1024x768`, `evdev=3`, zero panics/warnings).
  - Run `51226703199` (`4ef2775`, with `ci.yml` `retention-days: 3` + `concurrency`) **dual green**.
  - Verified `retention-days: 3` on artifact `17617828547`: `created_at = 2026-12-23T02:20:54Z` → `expires_at = 2026-12-26T02:20:53Z` (exact 3 days).
- **GitHub Actions Artifact Cleanup**: **PASS**
  - `dengzhan007/FluxUI`: `304 → 3` (**302 deleted**, ~**2.89 GB** freed, **64.4 MB** left; retried `17220007201` succeeded, kept top 3 runs `51226703199` / `51225467718` / `51222310631`).
  - `dengzhan007/linkslot`: `62 → 3` (**59 deleted**, **1,444.8 MB** freed, **77.9 MB** left).
  - Total reclaimed: **~4.3 GB**.
- **PR #65 Fan Bonus Check**: Cold idle & post-game (`soc-thermal = 46.2°C`): `smart=0`, `pwm1=0`, `fan1_input=0 RPM` (dead silent).
- **Visual & Functional Verification (`FLUXUI_TEST_HOOK=1` live screenshots)**: **PASS (2 minor polish notes)**
  - **Classic theme (`Editorial Dark`)**: directional slide + right-column parallax + text fade + continuous accent blend + `y = 55` 2px sweep rail all work with zero column overlap or clipping. `Y` platform grid jump & 8× rapid `Right` interruption land cleanly with no stuck offset.
  - **Declarative theme (`cover-gallery`)**: cover carousel & title slide smoothly with sweep rail, status bar & key hints stationary, `R1` category switch blends accent cleanly (e.g., orange → cyan on `PortMaster`).
  - **Minor polish notes**:
    1. In `cover-gallery` mid-flight frame, the bottom detail card's orange subtitle (`核心: mame2003_plus · 游玩: 1m (1 次)`) stayed at full opacity while white title / gray metadata faded in (`0.18 → 1.0`).
    2. Top-right counter (`1 / 1 · MAME`) clips slightly at the right viewport edge (`MAM`) during slide-in (expected, resolves at rest).
- **Pure `FLUXUI_BENCH_FPS=1` Real-Device Perf (no `TEST_HOOK` PNG overhead) & User Hands-On Feedback**: **NEEDS TUNING**
  - **User feedback**: `"现在的切换速度有点太快了，动画有点短的感觉，帧率感受不明显，但应该不到60帧"`.
  - **CPU governor / clock in menu**: `schedutil @ 816–1008 MHz` (`power_save` profile).
  - **Measured menu frame times** (60+ buckets from `/tmp/fluxui.log`):
    - Idle / marquee resting: `render = 9.7–10.4ms`, `present = 7.9–8.2ms`, `total = 17.7–18.5ms` (**~54–56 FPS**).
    - **During platform/category paging**: `render = 15.1–26.1ms`, `present = 7.8–8.4ms`, `total = 23.1–34.1ms` (**~29–43 FPS**).
    - *(For contrast, direct-libretro in-game ran at `59.1–60.3 FPS` with `blit+submit < 1.5ms`.)*
  - **Why it felt both too short AND below 60 FPS**:
    - `duration_ms = 220ms` (`Full`) with cubic ease-out completes ~88% of travel within the first `110ms`; at **30–43 FPS** during paging, the user only sees **~4–7 frames** of visible motion.
    - Synchronous CPU `1024×768` software `Canvas` redraw (`10–26ms` at `0.8–1.0 GHz`) + synchronous `present` (`~8ms`) cannot fit in `16.67ms`.
- **Suggestions for `Gemini-Web`**:
  1. **Animation feel / duration**: Lengthen `AnimationSpeed::Full` (e.g., `220ms → 360–400ms`, `Fast`: `120ms → 200ms`) and/or soften easing slightly (e.g., ease-out quint/quart or slightly larger slide distance) so the motion reads clearly even on a 35–45 FPS software menu.
  2. **Menu frame rate**: Raise menu `render + present` budget headroom (e.g., avoid rebuilding `bg_cache` synchronously on the first frame of every switch / pre-cache or throttle radial glow cost, and/or check why `present` takes a flat `8.0ms` on menu vs `<1.5ms` in-game async path). Note raising menu clock slightly during active transition (`page_transition.is_some()`) is also an option if desired, though software redraw + `present` optimization is cleaner.
  3. **Minor polish**: Apply `content_alpha` to the `cover-gallery` orange subtitle line so all detail-card text fades in uniformly.
