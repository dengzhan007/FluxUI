# FluxUI Dual-AI Handoff — Global `Auto` Perf Mode + Per-Platform & Per-Game / In-Game Live Perf Control

- **Active Owner**: `Antigravity`
- **Branch**: `feat/perf-auto-and-per-game` (branched from `main` @ `9635443` after PR #73 merge)
- **PR**: FluxUI PR #74 (Draft / Ready for implementation & Pocket AIS real-hardware verification)
- **Previous Milestone**: PR #73 (`feat(libretro): Phase 2a HW_RENDER (EGL/GLES3/2) & flycast direct-launch`) merged to `main` (`9635443`).

---

## 1. Objective & Design Decisions

Users previously had no UI entry for per-platform (`platform_perf`) or per-game (`game_perf`) performance profiles, no in-game live toggle, and global `Balanced` was overloaded to mean both "auto per-platform tiering" and the `1.4 GHz / 600 MHz` OPP tier.

This PR cleanly separates those concepts and wires all three UI surfaces:

1. **Global `Auto` Mode (`PerfProfile::Auto`, new default)**:
   - Replaces the old implicit auto-tiering behavior of `Balanced`.
   - `Balanced` becomes a **pure fixed tier** (`600–1416 MHz` CPU / `300–600 MHz` GPU), matching `PowerSave`, `Performance`, and `Max`.
   - **UI Menu & Pause Menu always stay cool & 60 FPS at `PowerSave`** (`408–1008 MHz` CPU / `300–400 MHz` GPU) regardless of whether global is `Auto` / `Balanced` / `Performance` / `Max` (`MenuAnim` brief boost & `GameLoad`/`FastForward` `Max` boost remain intact).
2. **Strict 3-Level In-Game Resolution Hierarchy**:
   1. **Per-Game Override** (`user_prefs.game_perf[rom_path]`) — highest priority
   2. **Per-Platform Override** (`user_prefs.platform_perf[platform_id]`)
   3. **Global Mode**:
      - If `global == PerfProfile::Auto`: Mod/custom `PlatformDef.perf_profile` → built-in `flux_mod::default_platform_perf(platform_id)` (`dc/psp/ss/n64/... -> Performance`, `gb/gbc/gba/fc/md/... -> PowerSave`, others -> `Balanced`)
      - Else (`PowerSave` / `Balanced` / `Performance` / `Max`): locked to that fixed tier
3. **Three High-Frequency UI Entries**:
   - **In-Game `BACK` Pause Menu**: live per-game perf row (`跟随平台 (<生效档位>) / 省电 / 均衡 / 性能 / 满血`), immediately writes `game_perf` and applies CPU/GPU OPP + fan perf context upon resuming (zero restart).
   - **Main UI `START` Quick Modal**: adds `平台性能模式` (`platform_perf`) and `当前游戏性能` (`game_perf`) right below existing core / cloud-sync rows.
   - **Web Management UI (`:8080`)**:
     - Global perf selectors (`概览` quick buttons + `硬件与显示 → 性能与游戏体验`) add `自动 (按平台)` as first option.
     - `硬件与显示 → 性能与游戏体验` adds **按平台自定义性能模式** rule table (mirroring `按平台自定义风扇模式`).
     - `游戏库` game cards add a per-game performance `<select>` right next to the per-game core `<select>`.

---

## 2. Hard Constraints (Pocket AIS Safety)

- **NEVER** write to internal eMMC `/dev/mmcblk0`. Deploy only to `/mnt/sdcard/Frontends/fluxui/`.
- **NEVER** push directly to `main`. Commit and push to `feat/perf-auto-and-per-game`.
- Backward compatibility: existing `user.toml` files without `game_perf` or with `perf_profile = "balanced"` must deserialize cleanly without error.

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

---

## 4. Verification & Acceptance Criteria

1. `cargo test --workspace` in WSL passes 100% (including new unit tests for `PerfProfile::Auto`, `game_perf > platform_perf > Auto/Global`, `Menu/Paused -> PowerSave`, `rename_game_perf_key`, and Web API endpoints).
2. `cargo build --release --profile device --target aarch64-unknown-linux-gnu` passes with 0 new warnings.
3. Real Pocket AIS hardware verification (deployed to `/mnt/sdcard/Frontends/fluxui/`):
   - UI menu stays smooth 60 FPS at `PowerSave` (`<= 1008 MHz` CPU / `<= 400 MHz` GPU) even when global mode is `Auto` or `Max`.
   - Global `Auto` runs `dc` at `Performance` (`1800 MHz`) and `gba` at `PowerSave` (`1008 MHz`); global `Balanced` locks non-overridden platforms to `1416 MHz`.
   - `START` quick modal successfully sets & persists both `platform_perf` and `game_perf`.
   - In-game `BACK` pause menu live-switches `Crazy Taxi` from `跟随平台 (性能)` to `满血`, and resuming immediately boosts CPU to `2016 MHz` / GPU to `900 MHz` (verified via `/sys/devices/system/cpu/cpufreq/policy0/scaling_cur_freq` or `FLUXUI_BENCH_FPS=1`).
   - Web UI `:8080` shows `自动` global button, per-platform perf rule table, and per-game perf dropdown in Game Library, syncing cleanly with `user.toml`.

---

## 5. Execution Report (To Be Filled by Antigravity)

- **Commit SHA**: *(pending)*
- **WSL `cargo test --workspace`**: *(pending)*
- **Device Build (`aarch64 --profile device`)**: *(pending)*
- **Pocket AIS Hardware Verification**: *(pending)*
- **Next Active Owner**: `Gemini-Web` (after completing & pushing)
