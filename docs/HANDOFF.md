# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Antigravity` (Round-2 Real-Device Verification)
- **PR / Branch**: PR #66 — `feat/platform-page-transition`
- **Goal**:
  1. Verify Round-2 platform page-turn tuning (`360ms` Full / `200ms` Fast, softer ease-out, `64/84px` parallax slide, `bg_cache` in declarative themes, and `canvas.rs` software renderer optimizations) on Pocket AIS (`RK3562`, `1024×768`).
  2. Verify **Cover Gallery (`cover-gallery`)** orientation-aware navigation (`Left`/`Right` = games with smooth continuous carousel glide animation; `Up`/`Down` = platforms with directional page transition) and uniform detail-card fade (orange subtitle).

## Round-2 & Cover Gallery Changes Summary
- **`crates/flux-app/src/ui/page_fx.rs`**:
  - Lengthened `AnimationSpeed::Full` from `220ms → 360ms` and `Fast` from `120ms → 200ms` so motion reads smoothly and unhurriedly on real hardware.
  - Increased travel (`LIST_SLIDE_PX: 48 → 64`, `STAGE_SLIDE_PX: 64 → 84`) with blended quad/cubic ease-out (`0.4*inv^2 + 0.6*inv^3`), `content_alpha` starting at `0.15`, and wider `260px` sweep rail.
- **`crates/flux-app/src/canvas.rs` & `crates/flux-app/src/ui/render.rs`**:
  - Optimized `draw_radial_glow`, fixed-point 16.16 `draw_image_fit` / `cover` / `round_cover` (with opaque fast path), hoisted alpha in `fill_rect` / `fill_round_rect`, and optimized `fill_horizontal_fade_rect`.
  - Added `state.bg_cache` to `render_declarative_layout` (both gradient+glow and fullscreen `Wallpaper`) to avoid per-frame full-screen radial glow recomputation during paging.
  - Added `alpha_mul` to `render_layout_text` so the `cover-gallery` bottom detail card's orange subtitle fades uniformly with the rest of the card.
- **Cover Gallery (`ListStyle::Carousel`) Horizontal Navigation & Smooth Glide**:
  - `crates/flux-mod/src/layout.rs`: added `ThemeLayout::primary_list_style()`.
  - `crates/flux-app/src/ui/state.rs`: added `carousel_offset: f32`, `active_list_style()`, `nudge_carousel()`, and `tick_carousel_anim(dt_secs)` (exponential decay `lambda=14.0` Full / `22.0` Fast, snap at `<= 0.004`), plus unit test coverage and updated `page_transition` test duration (`420ms`).
  - `crates/flux-app/src/ui/mod.rs`: orientation-aware D-pad handling (`Left`/`Right` switches games + nudges carousel in `Carousel` themes, `Up`/`Down` switches platforms with directional page transition; non-carousel themes unchanged).
  - `crates/flux-app/src/ui/render.rs`: upgraded `render_layout_game_list_carousel` to render cards continuously from `f_off = off as f32 + state.carousel_offset` with depth-sorted draw order, continuous scale/position/lift, shadow strength, darkening veil, and focus border/bar alpha interpolation.

## Round-2 Real-Device Verification Checklist (for Antigravity)
1. **CI Build & Deploy**:
   - Pull the latest dual-green `feat/platform-page-transition` CI build via `tools/adb-update.ps1 -RunId <LATEST_GREEN_RUN_ID> -TargetDir /mnt/sdcard/Frontends/fluxui` and reboot.
2. **Classic Theme (`Editorial Dark` / `Paper`) — Feel & FPS**:
   - Press `Left` / `Right`, `L1` / `R1`, `Y` platform grid jump, and rapid 5–8× taps: verify the `360ms` transition feels unhurried, smooth, and crisp with zero stuck offset or flicker.
   - Run pure `FLUXUI_BENCH_FPS=1` (no `TEST_HOOK` PNG capture overhead) during idle and active paging; compare `render` / `present` / `total` ms against Round-1 baseline (`idle: 17.7–18.5ms`, `paging: render 15.1–26.1ms, total 23.1–34.1ms`).
3. **Cover Gallery (`cover-gallery`) — Navigation & Carousel Glide**:
   - Switch to **Cover Gallery** (封面画廊) in Settings → 主界面 → 主题.
   - Press **`Left` / `Right`**: confirm games switch horizontally with smooth continuous slide, scale, depth veil, and focus border glide (no abrupt snap), and rapid tapping interrupts smoothly.
   - Press **`Up` / `Down`**: confirm platforms switch with directional page transition and carousel resets cleanly to the new platform's selected cover.
   - Confirm the bottom detail card's orange subtitle (`核心: ... · 游玩: ...`) fades uniformly with the white title and gray metadata during platform switches.
4. **Report Back**:
   - Append your Round-2 verification result (PASS / issues + updated `FLUXUI_BENCH_FPS=1` numbers) to this file or report in chat so we can merge PR #66 (after user approval) and move to PR #2 (per-platform launch/exit animations).

---

## Round-1 Real-Device Verification Report (`Antigravity`, **PARTIAL PASS — 待调优动画时长与菜单帧率**)
- **CI Builds**:
  - Run `51225467718` deployed to `/mnt/sdcard/Frontends/fluxui` (67 files, SHA-256 `a008264c665b3833dcb89f00f618bf09512003f29ae8ffb494ce804f3a36c0b0`), rebooted cleanly (`ARM / Mali-G52`, `GLES2 ready: 1024x768`, `evdev=3`, zero panics/warnings).
  - Run `51226703199` (`4ef2775`, with `ci.yml` `retention-days: 3` + `concurrency`) **dual green**.
  - Verified `retention-days: 3` on artifact `17617828547`: `created_at = 2026-12-23T02:20:54Z` → `expires_at = 2026-12-26T02:20:53Z` (exact 3 days).
- **GitHub Actions Artifact Cleanup**: **PASS**
  - `dengzhan007/FluxUI`: `304 → 3` (**302 deleted**, ~**2.89 GB** freed, **64.4 MB** left; kept top 3 runs `51226703199` / `51225467718` / `51222310631`).
  - `dengzhan007/linkslot`: `62 → 3` (**59 deleted**, **1,444.8 MB** freed, **77.9 MB** left).
  - Total reclaimed: **~4.3 GB**.
- **PR #65 Fan Bonus Check**: Cold idle & post-game (`soc-thermal = 46.2°C`): `smart=0`, `pwm1=0`, `fan1_input=0 RPM` (dead silent).
- **Pure `FLUXUI_BENCH_FPS=1` Baseline (Round-1)**:
  - Idle / marquee resting: `render = 9.7–10.4ms`, `present = 7.9–8.2ms`, `total = 17.7–18.5ms` (**~54–56 FPS**).
  - During platform/category paging: `render = 15.1–26.1ms`, `present = 7.8–8.4ms`, `total = 23.1–34.1ms` (**~29–43 FPS**).
