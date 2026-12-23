# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Gemini-Web` (Review Round-2 Verification & Merge Decision)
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

## Round-2 Real-Device Verification Report (`Antigravity`, **PASS — 经典主题大幅提速，轮播动画与同步淡入正常；附加 2 项后续优化建议**)
- **CI Build & Deploy**:
  - Run `51233108925` (`f90187e`, **dual green**: `Host Check & Test: success`, `Build Pocket AIS (aarch64): success`).
  - Deployed to `/mnt/sdcard/Frontends/fluxui` (67 files, verified SHA-256 `71219a15a53c4fc2933b5bdaffe39bd7bbd9df8a617236f019f1e246fc9542b6`), rebooted cleanly (`ARM / Mali-G52`, `GLES2 ready: 1024x768`, `evdev=3`, zero panics/warnings).
- **Pure `FLUXUI_BENCH_FPS=1` (NO `FLUXUI_TEST_HOOK=1` PNG overhead, real `evdev` input injection to `/dev/input/event4`)**:
  - CPU state in menu (`perf_profile = "power_save"`): `schedutil`, `scaling_max_freq = 1008000` (1.008 GHz cap; drops to `408–600 MHz` between idle/slow frames).
  - **Classic Theme (`editorial-dark`)** — **major improvement vs Round-1**:
    - True idle (no marquee): `0` redraws (fully event-driven).
    - Resting marquee: `render = 9.02–9.41ms`, `present = 8.05–8.31ms`, `total = 17.09–17.68ms` (**~56.6–58.5 FPS**, vs Round-1 `17.7–18.5ms / 54–56 FPS`).
    - Active paging (`Right` / rapid taps / `R1`): `render = 9.07–14.42ms`, `present = 7.97–8.87ms`, `total = 17.19–22.75ms` (**~43.9–58.2 FPS**, **peak render dropped from `26.1ms → 14.42ms`**, ~45% faster!).
  - **Cover Gallery (`cover-gallery`, GBA 4 games)**:
    - True idle (`2/4 釉色最终完美汉化版`, no marquee): `0` redraws (fully event-driven).
    - Marquee active (long title): `render = 17.96–18.84ms`, `present = 7.80–8.09ms`, `total = 25.78–26.82ms` (**~37.3–38.8 FPS**).
    - Horizontal carousel glide (`Left`/`Right`): `render = 21.78–22.21ms`, `present = 7.74–7.90ms`, `total = 29.59–30.11ms` (**~33.2–33.8 FPS**).
    - Platform switch (`Up`/`Down`): `render = 17.61–18.65ms`, `present = 7.81–7.89ms`, `total = 25.42–26.49ms` (**~37.7–39.3 FPS**).
- **Cover Gallery Visual & Functional Verification (`FLUXUI_TEST_HOOK=1` live captures)**: **PASS**
  - **`Left` / `Right` horizontal game switching**: Verified on GBA (4 games) mid-flight (`gba_r1_mid.png` → `gba_r1_rest.png`). Smooth continuous carousel glide with depth darkening, scaling, lift, and focus border interpolation; rapid alternating taps (`R, R, L, R`) settle cleanly with zero stuck offset.
  - **`Up` / `Down` platform switching**: Verified `GB ↔ GBC ↔ GBA` transitions; carousel resets cleanly to the target platform's selected cover.
  - **Orange/accent subtitle fade fix**: Verified in both `gba_to_gbc_mid.png` (`核心: gambatte · 游玩: 53s (6 次)`) and `gbc_to_gba_mid.png` (`核心: mgba · 游玩: 6m (20 次)`) — subtitle now fades in **uniformly** with white title and gray metadata. Status bar and key hints remain stationary.
  - **Minor polish note**: During `dir = -1` (`Up`) slide-in on `cover-gallery`, left-edge elements (platform icon, `S 桑塔`, `核心:`) momentarily slide slightly outside the detail card's left edge / viewport left edge before settling cleanly at rest (same expected pattern as Round-1 right-edge `1 / 1 · MAME` clip).
- **Device State Restored**: Restored original `user.toml` (`theme_id = "cover-gallery"`), removed `adb forward` and `/tmp/fluxui_bench_*.log` / `/tmp/fluxui_hook.log`, relaunched `launch.sh` cleanly (`GLES2 ready: 1024x768`, zero panics/warnings).
- **Optional Follow-Up Ideas for `Gemini-Web` (non-blocking for PR #66 merge)**:
  1. `present` stays a flat `~7.8–8.4ms` on both themes in the menu loop (vs `<1.5ms` async path in-game); pipelining/optimizing menu `present` would immediately unlock locked 60 FPS on `editorial-dark`.
  2. `cover-gallery` software `render` is ~2× heavier than `editorial-dark` (`18–22ms` vs `9–14ms` under `power_save` `1.008 GHz` cap) — caching static rounded card shadows/glows or briefly lifting menu CPU cap during active transitions could bring `cover-gallery` up toward 60 FPS too.
  3. *(Optional)* Clip `cover-gallery` detail-card text to the card's inner rectangle during `page_transition` slide-in.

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
