# FluxUI Dual-AI Handoff — Global `Auto` Perf Mode, Per-Platform/Per-Game Live Perf & Unified Menu/OSD Popup Animations

- **Active Owner**: `Gemini-Web`
- **Branch**: `feat/perf-auto-and-per-game` (branched from `main` @ `9635443` after PR #73 merge)
- **PR**: FluxUI PR #74 (Tasks 1–6 implemented & verified on Pocket AIS; ready for review, **not merged**)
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

*(Tasks 1–5 completed in commits `57d42ff`..`45c07ac`; see Section 5 for execution report. **New Task 6 below** addresses real-hardware feedback.)*

### Task 6 (NEW): Eliminate Post-Exit `BACK` Settings Menu Popup Delay (Most Severe on DC)
Files: `crates/flux-app/src/ui/mod.rs`, `crates/flux-app/src/ui/state.rs` (and check `sysinfo.rs` / `ingame.rs` if timing probe reveals secondary stalls)

#### Problem Statement (Real-Hardware Report)
After exiting a game and returning to the Main UI, pressing `BACK` (`InputAction::Menu`) suffers a very noticeable delay before the settings menu pops up. Several platforms exhibit varying degrees of delay, with **Dreamcast (`dc`) being the most severe**.

#### Root Cause Analysis (Code-Verified)
1. **Synchronous Blocking Calls on `InputAction::Menu` in `crates/flux-app/src/ui/mod.rs`**:
   Both the Main UI `InputAction::Menu` handler (line ~1139) and the `show_grid` `InputAction::Menu` handler (line ~993) execute two synchronous blocking calls on the UI main thread before the next frame can render:
   ```rust
   state.reload_cloud_config();                        // synchronous /mnt/sdcard file read
   state.sys_menu.open_menu();
   state.emmc_hook_status = probe_emmc_hook_status();  // synchronous fork+exec of /usr/sbin/baseos-emmc-roms-hook status!
   ```
   Similarly, `InputAction::Exit` (`START` quick modal, line ~1146) synchronously calls `state.reload_cloud_config()`.
2. **Why Delay Scales with Platform & Is Worst on DC**:
   On game exit, `auto_save_resume_state_on_exit` writes `.resume.state` (plus `.srm` + `play_stats.toml`) to `/mnt/sdcard` (`mmcblk1`). The dirty page-cache flush size scales directly with core state size:
   - `gb` / `fc` / `gba`: `< 1 MB` (negligible writeback)
   - `ps1` / `fbneo` / `neogeo`: `2–8 MB` (moderate writeback)
   - **`dc` (`flycast`)**: **`~36 MB`** (saturates TF card `mmcblk1` writeback queue for ~2–4 seconds!)
   When the user presses `BACK` right after exiting, `reload_cloud_config()` (reading `/mnt/sdcard`) and `probe_emmc_hook_status()` (forking a shell script that touches `/mnt/sdcard` & mounts, while CPU is already dropped to `PowerSave` `408–1008 MHz`) stall in kernel MMC I/O wait behind the 36 MB writeback — freezing the UI thread until I/O drains!
3. **Secondary Contributing Factor in `finish_ingame_return` (`mod.rs`)**:
   `hwctrl::apply_perf_profile_for_context(..., PerfContext::Menu)` is currently called *before* `state.record_play_session(...)` and `drop(sess)` (which unloads `flycast` and tears down GL resources), throttling teardown to `PowerSave` (`408–1008 MHz` / `324 MHz` DMC).

#### Required Fixes
1. **Zero Blocking `fork+exec` or SD Card I/O on `BACK` (`InputAction::Menu`) and `START` (`InputAction::Exit`)**:
   - Remove synchronous `probe_emmc_hook_status()` from both `InputAction::Menu` handlers in `mod.rs`.
   - Instead, probe `emmc_hook_status` **asynchronously** in a background thread (e.g., once at startup and/or on demand via non-blocking channel when entering `SysCategory::System`, plus after `install`/`uninstall`), updating `state.emmc_hook_status` and bumping `dirty_frames = 2` when the result arrives.
   - Remove synchronous `state.reload_cloud_config()` from `InputAction::Menu` and `InputAction::Exit` in `mod.rs` — `cloud_config` is already loaded at startup, refreshed automatically whenever Web UI bumps `reload_seq` (`apply_hot_reload`), and refreshed inside `start_manual_cloud_sync`.
2. **Keep Full Clock During Core Teardown in `finish_ingame_return` (`mod.rs`)**:
   - Move `hwctrl::apply_perf_profile_for_context(state.user_prefs.perf_profile, None, hwctrl::PerfContext::Menu)` to **after** `drop(sess)` (and `state.record_play_session(...)`) so core unload runs at full speed before dropping to `PowerSave`.
3. **Empirically Audit Any Remaining Post-Exit Stall on Pocket AIS**:
   - On real Pocket AIS hardware, exit `Crazy Taxi (USA)` (DC, ~36 MB `.resume.state`), `PS1`, and `GBA`, and immediately press `BACK` within 0.5s of returning to Main UI.
   - Measure and log the latency from `InputAction::Menu` receipt to `sdl.present()` of the first `sys_menu` popup frame (target: **`< 25 ms`** / 1 frame).
   - Check if any other post-exit call in the Main UI loop (such as `sys.refresh_if_needed()`, `sync_theme_bgm`, `record_play_session`, or `selected_has_resume_state` touching `/mnt/sdcard`) also stalls during DC's 36 MB dirty writeback — if `record_play_session` / `sync_theme_bgm` / `selected_has_resume_state` stalls on `/mnt/sdcard`, offload or cache it too so Main UI stays 100% responsive immediately after exiting DC!

---

## 4. Verification & Acceptance Criteria

1. `cargo test --workspace` in WSL passes 100%.
2. `cargo build --profile device --target aarch64-unknown-linux-gnu -p flux-app` passes with 0 new warnings.
3. Real Pocket AIS hardware verification (deployed to `/mnt/sdcard/Frontends/fluxui/`):
   - Tasks 1–5 criteria (already verified in Section 5).
   - **Task 6**: Exiting `Crazy Taxi (DC)` (with `auto_save_state` enabled, writing ~36 MB `.resume.state`) and immediately pressing `BACK` pops up the System Settings menu smoothly within **`< 25 ms`** (zero multi-second freeze), matching GBA/FC responsiveness. Report exact measured latency (before/after or post-fix across DC / PS1 / GBA) in Section 5.

---

## 5. Execution Report (Completed by Antigravity for Tasks 1–5; Task 6 Pending)

- **Branch**: `feat/perf-auto-and-per-game` (PR #74 — **not merged**)
- **Tasks 1–5 Summary** (commits `57d42ff`..`45c07ac`, CI #475–#478 passed):
  - `flux-mod` (`27 passed`), `flux-app` (`124 passed`), `flux-web` (`35 passed`); `aarch64 --profile device` build succeeded with 19 baseline warnings (0 new).
  - Real Pocket AIS verification completed for `PowerSave` Menu/Paused (`408–1008 / 300–400 / 324–528 MHz`), `dmc` devfreq pinning (`66f3134`), `Auto` vs `Balanced` vs per-platform/per-game overrides, Web `:8080`, and unified popup/OSD animations (`Full` `280/250/220-240ms`, top-down Power Menu `-28px -> 0px`).
  - Noted follow-up opportunity for a future PR: `Crazy Taxi` `HW_RENDER` single-FBO serial bottleneck (`core ~13ms + submit ~11ms = ~40 FPS` in heavy traffic) → double-buffered FBO pipelining / `flycast` tuning.
- **Task 6 Execution Report (Completed by Antigravity)**:
  - **Root Cause Confirmed on Hardware**: `dmesg` confirmed the previous synchronous `probe_emmc_hook_status()` on every `BACK` press was mounting `EXT4-fs (mmcblk0p4)` on the UI main thread behind a **3.50 s** TF card (`mmcblk1`) dirty writeback after exiting DC (`35.9 MB` `.resume.state`).
  - **Changes (`crates/flux-app/src/ui/mod.rs`)**:
    - Removed synchronous `probe_emmc_hook_status()` and `state.reload_cloud_config()` from both `InputAction::Menu` (`BACK`) handlers (`show_grid` & Main UI), and removed synchronous `state.reload_cloud_config()` from `InputAction::Exit` (`START` quick modal).
    - Replaced synchronous eMMC hook status probing with non-blocking background thread helpers (`spawn_emmc_hook_probe` / `poll_emmc_hook_probe`), triggered at startup, upon entering `SysCategory::System`, and when opening `SysMenuItem::EmmcRomsHook` (which opens immediately with cached status).
    - Moved `hwctrl::apply_perf_profile_for_context(..., PerfContext::Menu)` in `finish_ingame_return` to **after** `state.record_play_session(...)` and `drop(sess)` so core unload runs at full game clock.
    - Added lightweight `FLUXUI_BENCH_FPS=1` timing breakdown logs for `finish_ingame_return`, `post-exit sync_theme_bgm`, and `BACK -> sys_menu` first-frame present (`wait`/`boost`/`render`/`swap`).
    - Verified via live A/B test that keeping `MenuAnim` boost **before** frame 1 is ~22 ms faster than deferring it (`49.3–59.7 ms` vs `71.3–76.5 ms`, because `PowerSave` doubles `render` from `32–34 ms` to `56–61 ms` and `swap` from `6.5–7.9 ms` to `12.4–20.9 ms`), so pre-frame `MenuAnim` boost was preserved.
  - **WSL `cargo test --workspace`**: 284 passed / 0 failed (`flux-app`: `124 passed`, `flux-mod`: `27 passed`, `flux-web`: `35 passed`, plus remaining workspace crates), zero new warnings.
  - **Device Build (`aarch64 --profile device`)**: succeeded in `29.62s` with exact baseline **19 warnings (0 new warnings)**.
  - **Pocket AIS Post-Exit `BACK` Latency (deployed to `/mnt/sdcard/Frontends/fluxui/bin/fluxui`, backup `/tmp/fluxui_backup/fluxui.pre_task6`, `/dev/mmcblk0p3` `ro`, `FLUXUI_BENCH_FPS=1`)**:
    - **DC (`Crazy Taxi (USA)`, `35.9 MB` `.resume.state`)**: `finish_ingame_return = 473.88 ms` (`stats=1.51 ms`, `drop=113.00 ms`, `perf_menu=5.00 ms`, `exit_anim=354.29 ms`), `sync_theme_bgm = 0.02 ms`, **`BACK -> sys_menu = 63.22 ms`** (`wait=0.03 ms`, `boost=14.83 ms`, `render=42.53 ms`, `swap=5.82 ms`).
    - **PS1 (`Bloody Roar II`, `4.5 MB` `.resume.state`)**: `finish_ingame_return = 384.78 ms` (`stats=2.40 ms`, `drop=13.17 ms`, `perf_menu=14.24 ms`, `exit_anim=354.89 ms`), `sync_theme_bgm = 0.02 ms`, **`BACK -> sys_menu = 51.15 ms`** (`wait=0.10 ms`, `boost=9.06 ms`, `render=36.13 ms`, `swap=5.86 ms`).
    - **GBA (`宝可梦水银FC`, `0.53 MB` `.resume.state`)**: `finish_ingame_return = 373.31 ms` (`stats=2.57 ms`, `drop=25.56 ms`, `perf_menu=0.00 ms`, `exit_anim=345.09 ms`), `sync_theme_bgm = 0.02 ms`, **`BACK -> sys_menu = 46.22 ms`** (`wait=0.15 ms`, `boost=5.70 ms`, `render=34.32 ms`, `swap=6.05 ms`).
    - **User hands-on confirmation**: `"很丝滑"` (multi-second post-exit freeze completely eliminated; `stats`, `sync_theme_bgm`, `wait`, and `swap` show zero SD stall even after DC's 35.9 MB write).
    - **Follow-up note for `Gemini-Web`**: Remaining `46–63 ms` on `BACK -> sys_menu` is purely CPU `MenuAnim` clock transition (`5.7–14.8 ms`) + software `render_system_menu` blending full background UI + scrim + `952×676` alpha card (`34.3–42.5 ms`); a future PR can cache the base UI frame snapshot behind modals if sub-25 ms first-frame is desired.
  - **Next Active Owner**: `Gemini-Web` (ready for review; **not merged**).
