# FluxUI Dual-AI Handoff — Global `Auto` Perf Mode, Per-Platform/Per-Game Live Perf & Unified Menu/OSD Popup Animations

- **Active Owner**: `Gemini-Web`
- **Branch**: `feat/perf-auto-and-per-game` (branched from `main` @ `9635443` after PR #73 merge)
- **PR**: FluxUI PR #74 (Ready for implementation & Pocket AIS real-hardware verification)
- **Previous Milestone**: PR #73 (`feat(libretro): Phase 2a HW_RENDER (EGL/GLES3/2) & flycast direct-launch`) merged to `main` (`9635443`).

---

## 1. Objective & Design Decisions

Users previously had no UI entry for per-platform (`platform_perf`) or per-game (`game_perf`) performance profiles, no in-game live toggle, global `Balanced` was overloaded to mean both "auto per-platform tiering" and the `1.4 GHz / 600 MHz` OPP tier, and menus/modals/OSD bars popped in abruptly without transition animations.

This PR delivers two cohesive UX & performance upgrades:

1. **Global `Auto` Mode (`PerfProfile::Auto`, new default) + Cool 60 FPS UI**:
   - Replaces the old implicit auto-tiering behavior of `Balanced`.
   - `Balanced` becomes a **pure fixed tier** (`600–1416 MHz` CPU / `300–600 MHz` GPU), matching `PowerSave`, `Performance`, and `Max`.
   - **UI Menu & Pause Menu always stay cool & 60 FPS at `PowerSave`** (`408–1008 MHz` CPU / `300–400 MHz` GPU) regardless of whether global is `Auto` / `Balanced` / `Performance` / `Max` (`MenuAnim` brief boost & `GameLoad`/`FastForward` `Max` boost remain intact).
2. **Strict 3-Level In-Game Resolution Hierarchy**:
   1. **Per-Game Override** (`user_prefs.game_perf[rom_path]`) — highest priority
   2. **Per-Platform Override** (`user_prefs.platform_perf[platform_id]`)
   3. **Global Mode**:
      - If `global == PerfProfile::Auto`: Mod/custom `PlatformDef.perf_profile` → built-in `flux_mod::default_platform_perf(platform_id)` (`dc/psp/ss/n64/... -> Performance`, `gb/gbc/gba/fc/md/... -> PowerSave`, others -> `Balanced`)
      - Else (`PowerSave` / `Balanced` / `Performance` / `Max`): locked to that fixed tier
3. **Three High-Frequency Perf UI Entries**:
   - **In-Game `BACK` Pause Menu**: live per-game perf row (`跟随平台 (<生效档位>) / 省电 / 均衡 / 性能 / 满血`), immediately writes `game_perf` and applies CPU/GPU OPP + fan perf context upon resuming (zero restart).
   - **Main UI `START` Quick Modal**: adds `平台性能模式` (`platform_perf`) and `当前游戏性能` (`game_perf`) right below existing core / cloud-sync rows.
   - **Web Management UI (`:8080`)**:
     - Global perf selectors (`概览` quick buttons + `硬件与显示 → 性能与游戏体验`) add `自动 (按平台)` as first option.
     - `硬件与显示 → 性能与游戏体验` adds **按平台自定义性能模式** rule table (mirroring `按平台自定义风扇模式`).
     - `游戏库` game cards add a per-game performance `<select>` right next to the per-game core `<select>`.
4. **Unified Popup Animations for All Menus, Modals & Volume/Brightness OSD Bars**:
   - Every main UI overlay/modal (12 overlays), every in-game pause menu & sub-modal, and both main-UI & in-game **Volume / Brightness OSD bars** get smooth, lightweight 60 FPS entrance transitions (plus smooth auto-hide exit & bar-fill interpolation for Volume/Brightness OSD), respecting `AnimationSpeed` (`Full` / `Fast` / `Off`) with zero idle CPU wakeups.

---

## 2. Hard Constraints (Pocket AIS Safety)

- **NEVER** write to internal eMMC `/dev/mmcblk0`. Deploy only to `/mnt/sdcard/Frontends/fluxui/`.
- **NEVER** push directly to `main`. Commit and push to `feat/perf-auto-and-per-game`.
- Backward compatibility: existing `user.toml` files without `game_perf` or with `perf_profile = "balanced"` must deserialize cleanly without error.
- Frame budget on RK3562 software canvas (`1024×768`): popup/OSD animations must NOT perform full-screen offscreen scaling/copies per frame; use lightweight scrim alpha + Y-offset slide + card alpha so every frame stays `< 4 ms` at 60 FPS.

---

## 3. Implementation Plan for Antigravity

### Task 1: `flux-mod` Data Model & Fan Integration
Files: `crates/flux-mod/src/lib.rs`, `crates/flux-mod/src/fan.rs`
1. Update `PerfProfile` enum:
   - Add `#[default] Auto` as the first variant (`"auto"` / `"自动"`), ahead of `PowerSave`, `Balanced`, `Performance`, `Max`.
   - `PerfProfile::from_str_opt`: accept `"auto"`.
   - `PerfProfile::label`: `Auto => "自动"` (global menu can display `"自动 (按平台)"` or `label()`).
   - `PerfProfile::cycle(self, dir: i8)`: cycles all 5 variants (`Auto <-> PowerSave <-> Balanced <-> Performance <-> Max`).
   - Add `PerfProfile::FIXED_TIERS: [PerfProfile; 4] = [PowerSave, Balanced, Performance, Max]` and helper:
     ```rust
     pub fn cycle_perf_override(current: Option<PerfProfile>, dir: i8) -> Option<PerfProfile>
     ```
     cycling `None <-> Some(PowerSave) <-> Some(Balanced) <-> Some(Performance) <-> Some(Max)` (treating `Some(PerfProfile::Auto)` as `None`).
2. Add `#[serde(default)] pub game_perf: BTreeMap<String, PerfProfile>` to `UserPrefs` (default empty), plus `rename_game_perf_key(&mut self, old_path: &str, new_path: &str) -> bool`. Wire `rename_game_perf_key` anywhere `rename_game_core_key` / `rename_game_controls_key` is called during ROM rename.
3. Add `UserPrefs::effective_perf_profile_for_game(&self, platform_id: &str, rom_path: Option<&str>, platform_default: Option<PerfProfile>) -> PerfProfile`:
   - Checks `rom_path` in `game_perf` (ignoring `Auto`) → `platform_perf` (case-insensitive, ignoring `Auto`) → if `self.perf_profile == PerfProfile::Auto`, `platform_default.filter(|p| *p != Auto).unwrap_or_else(|| default_platform_perf(platform_id))` → else `self.perf_profile`.
   - Keep `effective_perf_profile_with_hint` delegating to `effective_perf_profile_for_game(platform_id, None, platform_default)`.
4. Update `UserPrefs::evaluate_fan_for_with_hint` (and add optional `rom_path` or keep menu branch returning `PerfProfile::PowerSave` unconditionally when `active_platform.is_none()`).
5. In `crates/flux-mod/src/fan.rs`: add `PerfProfile::Auto => &self.balanced` arm in `FanPerfMap::target_for` so exhaustive matching compiles cleanly.
6. Update & add unit tests in `flux-mod` covering `Auto` default, fixed `Balanced`, `game_perf > platform_perf > Auto/Global` precedence, and `rename_game_perf_key`.

### Task 2: `hwctrl` UI PowerSave Policy & 3-Level Resolution
File: `crates/flux-app/src/ui/hwctrl.rs`
1. Update `resolve_effective_perf_profile_for_game` (and keep `resolve_effective_perf_profile_with_hint` delegating with `game_override: None`):
   - `PerfContext::Sleep` → `PerfProfile::PowerSave`
   - `PerfContext::Menu | PerfContext::Paused` → **`PerfProfile::PowerSave`** (UI & pause menu always stay cool & 60 FPS at 408–1008 MHz / 300–400 MHz!)
   - `PerfContext::MenuAnim` → keep brief `Performance` (or `Max` if `global == Max`)
   - `PerfContext::GameLoad | PerfContext::FastForward` → `PerfProfile::Max`
   - `PerfContext::InGame`:
     - `game_override` (non-`Auto`) → `platform_override` (non-`Auto`) → if `global == Auto` use `platform_default` / `default_platform_perf` → else `global`.
2. Add `apply_perf_profile_for_game_with_hint(...)` and ensure `choose_governor`, `choose_gpu_governor`, `apply_perf_profile_in`, `apply_gpu_perf_profile_in` handle `PerfProfile::Auto` defensively (fallback to `Balanced`).
3. Update all in-game `apply_perf_profile_for_platform_with_hint` call sites in `crates/flux-app/src/ui/ingame.rs` (and any launcher in `ui/`) to pass the active game's `game_perf` override (`state.user_prefs.game_perf.get(&rom_str).copied()`).
4. Update & add unit tests in `hwctrl.rs`.

### Task 3: Handheld UI Entries (In-Game Pause Menu + `START` Quick Modal + Global Settings)
Files: `crates/flux-app/src/ui/ingame.rs`, `crates/flux-app/src/ui/state.rs`, `crates/flux-app/src/ui/menu.rs`, and modal input/render handler
1. **In-Game `BACK` Pause Menu (`ingame.rs`)**:
   - Add a `性能模式` row to the pause menu items (e.g. right after `即时存档相册`, before `金手指`).
   - Display current value clearly:
     - When `game_perf` has no override for this ROM: `跟随平台 (<生效档位>)` (e.g., `跟随平台 (性能)`)
     - When overridden: `<档位>` (e.g., `满血`)
   - Pressing `Left` / `Right` (or `A`) cycles `None <-> PowerSave <-> Balanced <-> Performance <-> Max` via `cycle_perf_override`, updates `state.user_prefs.game_perf` (inserts or removes key), persists `user.toml`, and shows a brief toast / updates the displayed label.
   - When closing the pause menu back into gameplay, `apply_perf_profile_for_game_with_hint(..., PerfContext::InGame)` immediately applies the updated frequency & GPU OPP (and updates fan context).
2. **Main UI `START` Quick Modal (`state.rs` + renderer/input)**:
   - Add two items to `StartQuickModalState`:
     - `平台性能模式`: cycles `user_prefs.platform_perf[platform_id]` (`跟随全局 (<生效档位>) / 省电 / 均衡 / 性能 / 满血`), persists `user.toml`.
     - `当前游戏性能`: cycles `user_prefs.game_perf[rom_path]` (`跟随平台 (<生效档位>) / 省电 / 均衡 / 性能 / 满血`), persists `user.toml`.
   - Hint footer clearly indicates `←→ / A 切换`.
3. **Global Settings (`menu.rs`)**:
   - `系统 → 性能模式` (`SysMenuItem::PowerProfile`) cycles all 5 modes (`自动 / 省电 / 均衡 / 性能 / 满血`), displaying `自动 (按平台)` when `PerfProfile::Auto`.

### Task 4: Web Management UI (`:8080`)
Files: `crates/flux-web/src/lib.rs`, `crates/flux-web/src/assets/index.html`
1. **Backend (`crates/flux-web/src/lib.rs`)**:
   - `GET /api/system/hardware`: include `platform_perf` (`BTreeMap<String, PerfProfile>`) in the response snapshot.
   - `POST /api/system/hardware`: accept optional `platform_perf` map (or update via `perf_profile` supporting `"auto"`). Keep `POST /api/system/hardware` updating `user.toml` and triggering live reload.
   - `GET /api/library`: include `perf_override: Option<String>` on each game entry (and `effective_perf: String` if helpful).
   - Add `POST /api/library/game-perf` accepting `{ rom_path: String, perf_profile: Option<String> }` (`"follow"` / `""` / `null` / `"auto"` removes the override; `"power_save"` / `"balanced"` / `"performance"` / `"max"` sets `user_prefs.game_perf[rom_path]`), saves `user.toml`, and returns `{ ok: true, perf_override }`.
   - Ensure `/api/roms/rename` calls `rename_game_perf_key`.
2. **Frontend (`crates/flux-web/src/assets/index.html`)**:
   - `概览` quick perf buttons (`#ov-perf-btns`) and `硬件与显示 → 性能与游戏体验` (`#hw-perf`): add `auto` (`自动 (按平台 · 默认)`) as the first option; update `PERF_LABELS` with `auto: '自动'`.
   - Add a **「按平台自定义性能模式」** subpanel inside `硬件与显示 → 性能与游戏体验` (same clean UX as `按平台自定义风扇模式`: platform select + tier select + Add/Update button + table with Remove button).
   - In `游戏库` cards (`loadLibrary`), add a compact per-game performance `<select>` right below/beside the core selector (`性能: 跟随平台 / 省电 / 均衡 / 性能 / 满血`) calling `POST /api/library/game-perf`.

### Task 5: Unified Popup Animations for All Menus, Modals & Volume/Brightness OSD Bars
Files: `crates/flux-app/src/ui/state.rs`, `crates/flux-app/src/ui/mod.rs`, `crates/flux-app/src/ui/render.rs`, `crates/flux-app/src/ui/menu.rs`, `crates/flux-app/src/ui/ingame.rs` (and any overlay/OSD draw helpers)

1. **Unified Lightweight Animation Primitive (`PopupAnim` / `OsdAnim`)**:
   - Use `ease_out_cubic(t) = 1.0 - (1.0 - t).powi(3)` for crisp, zero-overshoot motion.
   - Respect `state.effective_anim_speed()`:
     - `AnimationSpeed::Full`: Main UI modals `160 ms`, In-Game pause/sub-modals `140 ms`, Volume/Brightness OSD enter `130 ms` / exit `160 ms`.
     - `AnimationSpeed::Fast`: Main UI modals `95 ms`, In-Game `85 ms`, Volume/Brightness OSD enter `80 ms` / exit `90 ms`.
     - `AnimationSpeed::Off`: `0 ms` (instant `t = 1.0`, zero delay).
   - Visual treatment (software-canvas 60 FPS safe, zero per-frame full-screen offscreen scaling):
     - **Backdrop Scrim**: alpha smoothly ramps `0 -> target_alpha` over `eased_t`.
     - **Modal / Menu Card**: smooth vertical slide-up (`offset_y = ((1.0 - eased_t) * 24.0).round() as i32`, i.e., `+24 px -> 0 px`) combined with card alpha fade (`alpha = (base_alpha * eased_t)`).
     - **Closing / Dismiss**: Closing a menu/modal must never block subsequent button presses (instant input responsiveness; if a quick dismiss fade is added, new button input immediately cancels it).
2. **Full Main UI Overlay Coverage (all 12 overlays)**:
   Trigger `popup_anim.trigger(Instant::now())` whenever any of these opens (or switches sub-page inside `sys_menu` / `network_page`):
   1. `state.sys_menu` (`BACK` 6-category System Settings Menu + category sub-page transitions)
   2. `state.start_modal` (`START` Quick Modal)
   3. `state.power_menu` (Long-press Power Menu)
   4. `state.show_grid` (`Y` Platform Grid overlay)
   5. `state.search_modal` (`X` Cross-Platform Search OSK)
   6. `state.game_detail` (Game Detail modal)
   7. `state.disc_select` (Multi-disc selector modal)
   8. `state.guide_reader` (TXT/EPUB Guide Reader modal)
   9. `state.info_modal` (Info/Help/About/Network Services modal)
   10. `state.emmc_hook_modal` (eMMC stock ROMs hook modal)
   11. `state.cloud_sync_overlay` (Manual Cloud Sync progress overlay)
   12. `state.network_page` (`Wifi` / `WifiSaved` / `WifiOsk` / `Bluetooth`)
3. **Full In-Game Menu & Sub-Modal Coverage (`ingame.rs`)**:
   - `BACK` Pause Menu (`pause_menu`): scrim fade + panel Y-slide (`+24 px -> 0 px`) over `140 ms` / `85 ms` / `0 ms` while core is paused (zero impact on gameplay FPS).
   - All in-game sub-modals opened from pause menu or hotkeys: Save State Gallery (`即时存档相册`), Cheats (`金手指`), Guide Reader (`查看攻略`), Netplay (`联机`), Hotkey / Button Remap (`快捷键一览`), and Live Display/Shader Panel (`shader_panel`, `Modifier + A`).
4. **Volume & Brightness OSD Bars (Both Main UI & In-Game!)**:
   - **Enter**: Slide down smoothly from top anchor (`offset_y = -((1.0 - eased_t) * 18.0).round() as i32`, i.e., `-18 px -> 0 px`) + fade in (`alpha: 0 -> 1`) over `130 ms` (`Full`) / `80 ms` (`Fast`) / `0 ms` (`Off`).
   - **Hold & Rapid Repeat**: Repeated volume/brightness presses while OSD is visible do **not** replay the entrance animation — simply reset the hold timer (`~1.5s–2.0s`); if currently fading out, smoothly reverse back to `alpha = 1.0`.
   - **Smooth Bar Fill**: Interpolate the displayed fill ratio toward the target volume/brightness (`display_val += (target_val - display_val) * lerp_factor`, settling within `~70 ms`) so step adjustments glide smoothly instead of jumping rigidly.
   - **Auto-Hide Exit**: After hold timeout expires, smoothly fade out + slide up (`0 px -> -14 px`, `alpha: 1 -> 0`) over `160 ms` (`Full`) / `90 ms` (`Fast`) / `0 ms` (`Off`), then clear active OSD state so zero redraws occur when idle.
5. **Frame Pacing & Idle Power Hygiene**:
   - Wire active modal/OSD animation state into `animating` / `interactive_animating` in `mod.rs` (and the pause render loop in `ingame.rs`) so animations run at steady `60 FPS` (`16.6 ms`) and **immediately stop requesting redraws once settled** (`0%` idle wakeups).
   - Brief modal entrance in main UI may trigger existing `PerfContext::MenuAnim`, automatically dropping back to `PowerSave` as soon as the `~160 ms` transition finishes.

---

## 4. Verification & Acceptance Criteria

1. `cargo test --workspace` in WSL passes 100% (including new unit tests for `PerfProfile::Auto`, `game_perf > platform_perf > Auto/Global`, `Menu/Paused -> PowerSave`, `rename_game_perf_key`, Web API endpoints, and `PopupAnim` / `OsdAnim` easing & `AnimationSpeed::Off` instant completion).
2. `cargo build --release --profile device --target aarch64-unknown-linux-gnu` passes with 0 new warnings.
3. Real Pocket AIS hardware verification (deployed to `/mnt/sdcard/Frontends/fluxui/`):
   - UI menu stays smooth 60 FPS at `PowerSave` (`<= 1008 MHz` CPU / `<= 400 MHz` GPU) even when global mode is `Auto` or `Max`.
   - Global `Auto` runs `dc` at `Performance` (`1800 MHz`) and `gba` at `PowerSave` (`1008 MHz`); global `Balanced` locks non-overridden platforms to `1416 MHz`.
   - `START` quick modal successfully sets & persists both `platform_perf` and `game_perf`.
   - In-game `BACK` pause menu live-switches `Crazy Taxi` from `跟随平台 (性能)` to `满血`, and resuming immediately boosts CPU to `2016 MHz` / GPU to `900 MHz` (verified via `/sys/devices/system/cpu/cpufreq/policy0/scaling_cur_freq` or `FLUXUI_BENCH_FPS=1`).
   - Web UI `:8080` shows `自动` global button, per-platform perf rule table, and per-game perf dropdown in Game Library, syncing cleanly with `user.toml`.
   - All main UI menus/modals (`BACK` 设置、`START` 快捷菜单、长按电源菜单、`Y` 九宫格、`X` 搜索、游戏详情等), in-game `BACK` pause menu & sub-modals, and **Volume / Brightness OSD bars** (both main UI & in-game) animate smoothly at 60 FPS in `流畅`/`快速` modes, snap instantaneously in `关闭` mode, and cause 0% idle CPU wakeups once settled.

---

## 5. Execution Report (Completed by Antigravity)

- **Branch**: `feat/perf-auto-and-per-game` (PR #74 — ready for upstream review, **not merged**)
- **Summary of Changes**:
  1. **`flux-mod` (`crates/flux-mod/src/lib.rs`, `fan.rs`)**:
     - Added `#[default] PerfProfile::Auto` (`"auto"` / `"自动"`), `PerfProfile::as_str()`, `PerfProfile::FIXED_TIERS`, and `cycle_perf_override()` (`None <-> PowerSave <-> Balanced <-> Performance <-> Max`).
     - Added `UserPrefs::game_perf: BTreeMap<String, PerfProfile>`, `platform_perf_override()`, `game_perf_override()`, `effective_perf_profile_for_game()`, and `rename_game_perf_key()`.
     - Updated `evaluate_fan_for_with_hint` so menu (`active_platform = None`) always resolves to `PerfProfile::PowerSave` regardless of global mode.
     - Added `PerfProfile::Auto => &self.balanced` in `FanPerfMap::target_for`.
     - Updated/expanded unit tests covering `Auto` default, fixed `Balanced`, 3-level precedence, `rename_game_perf_key`, and legacy `user.toml` backward compatibility.
  2. **`hwctrl` (`crates/flux-app/src/ui/hwctrl.rs`)**:
     - Added `resolve_effective_perf_profile_for_game` and `apply_perf_profile_for_game_with_hint` with strict 3-level precedence (`game_override > platform_override > Auto(hint / heuristic) | Global`).
     - Locked `PerfContext::Menu | PerfContext::Paused | PerfContext::Sleep` to `PerfProfile::PowerSave` regardless of global mode (`MenuAnim` brief boost & `GameLoad`/`FastForward` `Max` boost preserved).
     - Handled `PerfProfile::Auto` defensively in `choose_governor`, `choose_gpu_governor`, `apply_perf_profile_in`, and `apply_gpu_perf_profile_in`.
  3. **Handheld UI Entries (`crates/flux-app/src/ui/state.rs`, `render.rs`, `mod.rs`, `ingame.rs`)**:
     - **Global `BACK → 系统 → 性能模式`**: cycles all 5 tiers, showing `自动 (按平台)` when `Auto`.
     - **`START` Quick Modal**: expanded from 4 → 6 items adding `平台性能模式` (`platform_perf`) and `当前游戏性能` (`game_perf`), persisted live to `user.toml`.
     - **In-Game `BACK` Pause Menu**: expanded from 7 → 8 items adding `性能模式` (`跟随平台 (<生效档位>)` / `<档位>`) with live `Left`/`Right`/`A` cycling; resuming immediately calls `apply_perf_profile_for_game_with_hint(..., PerfContext::InGame)`.
     - Wired `game_perf` override into all in-game `apply_perf_profile_for_game_with_hint` call sites (`init`, `sleep/wake`, `pause/resume`, `fast-forward`, `mod.rs` launch).
  4. **Web Management UI (`crates/flux-web/src/lib.rs`, `fan.rs`, `assets/index.html`)**:
     - `GET /api/system/hardware` now returns `platform_perf`; `POST /api/system/hardware` accepts and sanitizes `platform_perf` (stripping `"auto"` entries) and re-evaluates fan.
     - `GET /api/library` returns `perf_override` and `effective_perf` per game.
     - Added `POST /api/library/game-perf` and wired `rename_game_perf_key` into `/api/roms/rename`.
     - Updated `#ov-perf-btns`, `#hw-perf`, and `PERF_LABELS` with `auto` (`自动`); added **「按平台自定义性能模式」** rule table in `#sub-hw-perf`; added per-game performance `<select>` in `游戏库` cards.
     - Added API integration assertions covering `/api/library/game-perf`, `/api/system/hardware` `platform_perf` filtering, and rename persistence.
  5. **Unified Popup & OSD Animations (`crates/flux-app/src/canvas.rs`, `ui/state.rs`, `ui/render.rs`, `ui/mod.rs`, `ui/ingame.rs`)**:
     - Added zero-allocation, zero-overhead-when-idle scoped `Canvas::set_draw_transform(dy, alpha)` / `reset_draw_transform()` (full-screen scrims fade alpha without shifting Y).
     - Added `ease_out_cubic`, `PopupAnim` (`Full`: `160ms` main / `140ms` in-game, `Fast`: `95ms` / `85ms`, `Off`: `0ms`, `+24px -> 0px` slide + alpha), and `OsdAnim` (`Full`: `130ms` enter / `1600ms` hold / `160ms` exit, `Fast`: `80ms` / `90ms`, `Off`: `0ms`, `-18px -> 0px -> -14px`, repeat-press hold reset without replay, exit-fade reversal, and smooth ~70ms bar-fill lerp).
     - Auto-triggered `PopupAnim` across all 12 main UI overlays (plus `sys_menu` category & `network_page` sub-page transitions), in-game `BACK` pause menu + all sub-modals (`SaveGallery`, `Cheats`, `Guide`, `Netplay`, `HotkeyOverview`, `Remap`), in-game `power_menu`, and `shader_panel`.
     - Preserved `HW_RENDER` translucent scrim cutout via animated `modal_scrim` alpha passed to `replace_exact_scrim_with_alpha`.
     - Added `brightness_osd` / `brightness_osd_anim` alongside `volume_osd` / `volume_osd_anim` in both Main UI and In-Game.
     - All animations settle cleanly into `dirty_frames == 0` / `animating == false` (`0%` idle CPU wakeups).
- **WSL `cargo test --workspace`**:
  - `flux-app`: `124 passed; 0 failed` (incl. `popup_and_osd_animations_respect_speed_and_settle_cleanly`, `pause_menu_has_eight_linkslot_items_and_renders_cleanly`, updated `hwctrl` 3-level & `Menu/Paused -> PowerSave` tests)
  - `flux-mod`: `27 passed; 0 failed` (incl. `Auto`, `cycle_perf_override`, `game_perf > platform_perf > Auto/Global`, `rename_game_perf_key`, legacy `user.toml`)
  - `flux-web`: `35 passed; 0 failed` (incl. `/api/library/game-perf`, `platform_perf`, updated `Menu -> PowerSave` fan test)
- **Device Build (`aarch64 --profile device`)**:
  - `cargo build --profile device --target aarch64-unknown-linux-gnu -p flux-app` succeeded in `57.54s` with exact baseline **19 warnings (0 new warnings)**.
- **Pocket AIS Hardware Verification** (deployed only to `/mnt/sdcard/Frontends/fluxui/bin/fluxui`, backup at `/tmp/fluxui_backup/fluxui.pre_pr74`, `/dev/mmcblk0p3` remains `ro`):
  - Boot log: `OpenGL ES 3.2 ... (requested ES 3.0)`, `FluxUI GLES3 ready: 1024x768`, FTP/SMB up, zero runtime errors.
  - Menu CPU/GPU stayed cool at `PowerSave`: CPU `schedutil` `408–1008 MHz` (`cur=600 MHz`), GPU `simple_ondemand` `300–400 MHz` (`cur=300 MHz`).
  - Live Web API `:8080` verified via `adb forward tcp:18080 tcp:8080`:
    - Served HTML contains `data-perf="auto"`, `perf-plat-section`, `setGamePerf`.
    - Setting global `perf_profile="max"` + `platform_perf={"dc":"performance","gba":"auto"}`: stripped `"gba":"auto"`, kept Menu CPU max `1008000 kHz` / GPU max `400000000 Hz`, and `fan.effective_perf_profile="power_save"`.
    - `POST /api/library/game-perf` on `Crazy Taxi (USA)` toggled `"max"` → cleared cleanly (`follow`).
    - Under `Auto`: `dc` effective=`performance`, `gba` effective=`power_save`.
    - Under `Balanced`: `dc` effective=`balanced`, `gba` effective=`balanced` (pure fixed tier).
    - Restored device `user.toml` to `perf_profile = "auto"` with empty `[platform_perf]` and `[game_perf]`.
  - **Follow-up Fix (`66f3134`, user hands-on feedback)**:
    - **RK3562 `dmc` (DDR) devfreq scaling (`hwctrl.rs`)**: `trans_stat` showed `dmc_ondemand` spent `3766s` at `324 MHz` with `1867` jumps; added `discover_dmc_devfreq_in`, `apply_dmc_perf_profile_in`, `apply_dmc_sleep_profile_in` (`Max`: locked `798 MHz` `performance`; `Performance`: `528–798 MHz`; `Balanced`: `324–798 MHz`; `PowerSave`: `324–528 MHz`; `Sleep`: locked `324 MHz` `powersave`). Note: `Crazy Taxi (USA)` at `640×480` on RK3562 previously hit `38.8–52.7 FPS` (`core=10.3–14.4ms`, `submit=9.8–11.9ms`) under `2016/900 MHz` + unpinned DMC — re-test after DMC pinning; if locked 60 FPS is still desired, `flycast_volume_modifier_enable = "disabled"` or `320×240` / frame-skip options can be evaluated as a follow-up.
    - **Power Menu top-to-bottom slide**: added `PopupAnim::with_slide` / `set_slide_px`; both Main UI (`top_overlay_key == 12`) and In-Game `power_popup_anim` now slide `-28px -> 0px`.
    - **Slower `AnimationSpeed::Full` timings**: Main UI popup `160ms -> 280ms` (slide `24px -> 28px`), In-Game popup/power menu `140ms -> 250ms`, OSD enter/exit `130/160ms -> 220/240ms` (`Fast`: `120 / 110 / 105 / 115ms`).
    - Re-verified `cargo test -p flux-app --bin fluxui` (`124 passed; 0 failed`), `aarch64 --profile device` (`27.60s`, 19 baseline warnings / 0 new), and redeployed to Pocket AIS (`CPU=schedutil:408000-1008000`, `GPU=simple_ondemand:300000000-400000000`, `DMC=dmc_ondemand:324000000-528000000`; Sleep locked `408 / 300 / 324 MHz` `powersave`).
    - **Verified `66f3134` live `Crazy Taxi (USA)` run (~80s, SoC `50.6°C`, zero throttling)**:
      - `trans_stat` delta confirmed **all 3 clocks pinned at Max**: CPU `2016 MHz` (`+80.2s`, `26249 -> 34265`), GPU `900 MHz` (`+80.1s`, `306626ms -> 386750ms`), DMC `798 MHz` (`+93.8s`, `1095973ms -> 1189793ms`), dropping cleanly back to `PowerSave` on exit.
      - Title/cutscenes: `core=1.01–2.41ms`, `blit=0.25ms`, `submit=13.9–15.3ms` → **`59.9–60.0 FPS`**.
      - Active driving (`640×480`): light sections `core=5.89–9.77ms`, `submit=10.71–12.44ms` → **`47.4–57.8 FPS`**; heavy downtown traffic `core=11.38–15.44ms`, `submit=11.08–13.90ms` → **`35.6–43.1 FPS`** (mostly `37–41 FPS`).
      - **Root cause for follow-up**: bottleneck is NOT clock speed — `HW_RENDER` currently runs **single-FBO serially** on the main thread (`core 13.3ms + blit 0.4ms + submit 11.1ms = 24.8ms ≈ 40 FPS`), so CPU SH4 dynarec and Mali-G52 rasterization never overlap. Follow-up proposal for `Gemini-Web`: double-buffered offscreen FBO pipelining (`max(13, 11) ≈ 13ms`) and/or exposing `flycast` tuning (`volume_modifier`, `320×240`, `auto_skip_frame`).
  - **Manual visual check recommended**: physical button sweep on Pocket AIS for `Crazy Taxi` in-game `BACK` pause menu live toggle (`跟随平台 (性能)` → `满血` → `2016 / 900 / 798 MHz`), `START` quick modal, top-down power menu slide, and popup/OSD animation smoothness in `流畅` / `快速` / `关闭`.
- **Next Active Owner**: `Gemini-Web` (ready for review; **not merged**).
