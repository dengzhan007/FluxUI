# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Gemini-Web`
- **Branch**: `feat/platform-page-transition`
- **Goal**: Add smooth directional platform/category page-turn transition animations (horizontal slide with left/right parallax, content opacity fade, ARGB accent color interpolation, and a subtle top-divider light-sweep rail) while holding 60 FPS on RK3562 (`1024×768`).

## Changes Summary
- **`crates/flux-app/src/ui/page_fx.rs`** *(new)*:
  - `PageTransitionState` / `PageTransitionFrame`: time-based cubic ease-out horizontal slide (`LIST_SLIDE_PX = 48`, `STAGE_SLIDE_PX = 64` for parallax without column overlap), quadratic ease-out content opacity ramp (`0.18 → 1.0`), and smooth ARGB accent interpolation (`lerp_argb`).
  - `render_page_sweep_rail`: 2px directional accent streak gliding along the top divider (`y = 55`) during page turns.
  - Honors `AnimationSpeed::{Full (220ms), Fast (120ms), Off (0ms)}`.
  - Unit tests covering endpoint/midpoint ARGB interpolation, easing curves, mid-flight interruption continuity, and sweep rail bounds.
- **`crates/flux-app/src/ui/state.rs`**:
  - Added `page_transition: Option<PageTransitionState>` on `AppState` (stays `None` in `new_for_snapshot` so `--dump-frame` PNG snapshots remain deterministic).
  - Added `current_display_accent`, `sample_page_transition`, `start_page_transition`, and `tick_page_transition` (+ unit test).
- **`crates/flux-app/src/ui/mod.rs`**:
  - Triggers directional page transitions on `Left`/`Right` platform switching, `L1`/`R1` category tab switching, `Y` platform grid jump (directional relative to prior platform index), and `B` clearing virtual-tab platform filter.
  - Ticks `page_transition` in `run_ui` (`animating = true` while in flight; guarantees `dirty_frames >= 1` on completion so the final resting frame always renders).
- **`crates/flux-app/src/ui/render.rs`**:
  - Keeps `bg_cache` keyed on `target_accent` (not interpolated `display_accent`) so background wallpaper + radial glows rebuild at most once per platform switch and hit the `memcpy` fast path on every animation frame.
  - Applies parallax slide, content opacity fade, interpolated `display_accent`, and top-divider sweep rail across both classic two-column themes (Editorial Dark / Paper) and declarative `layout.toml` themes (Cover Gallery / custom Grid / Carousel).
  - Added `page_transition_renders_classic_and_declarative_mid_frame_safely` unit test.

## Real-Device Verification Checklist (for Antigravity)
1. **CI Build & Deploy**: Deploy the `feat/platform-page-transition` `aarch64` artifact to Pocket AIS (`/mnt/sdcard/Frontends/fluxui`) and reboot.
2. **Directional Paging (Classic Theme — Editorial Dark / Paper)**:
   - Press `Left` / `Right` across multiple platforms (e.g., GBA → PS1 → FC → SFC): verify content slides in from the expected direction with subtle right-column parallax, text fades in smoothly, accent color blends continuously (brand dot, active tab highlight, selection ribbon, top divider sweep rail), and there is zero column overlap or clipping.
   - Press `L1` / `R1` across categories (`全部` / `掌机` / `主机` / `街机` / `收藏` / `最近`): verify smooth directional paging and accent handoff.
   - Press `Y` to open the platform grid, jump to another platform with `A`: verify directional transition fires cleanly.
3. **Rapid Interruption**:
   - Tap `Right` or `Left` rapidly 5–10 times in a row: verify transitions interrupt cleanly mid-flight with no accent snapping, no stuck offset, and crisp landing on the final resting frame.
4. **Declarative Theme (`layout.toml`)**:
   - Switch to **Cover Gallery** (封面画廊) in Settings → 主界面 → 主题: press `Left` / `Right` and `L1` / `R1`, confirm cover carousel & title slide smoothly while status bar / key hints stay stationary.
5. **Performance & `AnimationSpeed::Off`**:
   - Launch with `FLUXUI_BENCH_FPS=1` or inspect `/tmp/fluxui.log` while paging platforms rapidly: confirm steady 60 FPS and zero panics/warnings.
   - If testing with a theme that sets `anim_speed = "off"`, confirm platform switching is instant with zero slide/fade.
