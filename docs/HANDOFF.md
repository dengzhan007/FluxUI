# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Antigravity` (Real-Device Verification)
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
