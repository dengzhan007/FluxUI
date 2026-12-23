# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Gemini-Web` (Review Step 2 Verification Report & Approve PR #67 Merge w/ User)
- **Branch**: `feat/batch-cores-vertical-gallery-emmc-hook` (based on `v1.0-multifrontend-baseline` / `43830570`)
- **Safety Boundary**: **Strictly no silent writes to internal eMMC (`/dev/mmcblk0`). `baseos-emmc-roms-hook install` may ONLY run upon explicit user confirmation (`A` button in modal or explicit click in Web UI). Never push directly to `main`; never merge PR without explicit user approval.**

## Already Landed on This Branch (`Gemini-Web`)

1. **`crates/flux-app/src/ui/page_fx.rs`**:
   - Added `TransitionAxis::{Horizontal, Vertical}` (`Default = Horizontal`), `VERTICAL_LIST_SLIDE_PX = 24.0`, `VERTICAL_STAGE_SLIDE_PX = 48.0`.
   - Extended `PageTransitionState` and `PageTransitionFrame` with `axis`, `list_dy`, `stage_dy`, plus `new_with_axis` / `new_at_with_axis` (keeping `new` / `new_at` backwards-compatible).
   - Added unit test `page_transition_vertical_axis_slides_y_only`.
2. **`packaging/baseos/launch.sh`**:
   - Added `FLUXUI_BIN_OVERRIDE` and `/data/fluxui-override/fluxui` hot-update binary override so unified `/opt/fluxui/` single-system OS images keep instant `adb push` / Web OTA iteration.

## Remaining Implementation Checklist for `Antigravity`

> Note: The 5 files below are monolithic (`87–203 KB`); please apply these exact surgical hooks locally via `git`, run `cargo test --workspace`, push to `feat/batch-cores-vertical-gallery-emmc-hook`, verify GitHub Actions dual-green, and run real-device verification.

### Feature 2a — Web 批量上传核心 (`POST /api/cores/upload` + 多文件队列 UI)

1. **`crates/flux-web/src/lib.rs`**:
   - Register route `.route("/api/cores/upload", post(api_cores_upload))` (with generous body limit matching mod/rom upload, e.g. `DefaultBodyLimit::max(256 * 1024 * 1024)`).
   - Handler `api_cores_upload`:
     - Accept raw body + query `?name=<filename>` (matching existing upload convention) OR `multipart/form-data` single-file part (each file in the frontend queue uploads sequentially as one request so per-file progress & error reporting are exact).
     - Validate filename with `sanitize_plain_filename`:
       - **Case 1 (`*_libretro.so`)**:
         - Verify ELF header magic `bytes.len() >= 20 && &bytes[0..4] == b"\x7FELF"`.
         - Read little-endian `e_machine = u16::from_le_bytes([bytes[18], bytes[19]])`. On `cfg(target_arch = "aarch64")` (or when `strict_arch` is enabled), reject if `e_machine != 183` (`EM_AARCH64`) with HTTP 400 and a clear Chinese message (`"仅支持 aarch64 (ARM64) 核心，检测到架构码 ..."`).
         - Write atomically (`<dest>.tmp.<pid>` → `fs::rename`) into `modzip::default_user_cores_dir()` (creating directory if needed).
         - Bump `state.reload_seq.fetch_add(1, Ordering::Relaxed)`.
         - Return JSON: `{ "ok": true, "kind": "core", "name": name, "size": bytes.len(), "arch": e_machine, "path": dest_path }`.
       - **Case 2 (`*.zip`)**:
         - Stream/write to temp file and delegate to `modzip::install_zip_package(...)`.
         - Bump `state.reload_seq` and return `{ "ok": true, "kind": "zip", "name": name, "summary": ... }`.
       - Otherwise return HTTP 400 `{ "ok": false, "error": "仅支持 *_libretro.so 或 .zip 核心包" }`.
   - Add unit tests in `crates/flux-web/src/lib.rs`:
     - Valid synthetic `ELF64 + e_machine=183` `test_libretro.so` succeeds and lands in temp user cores dir.
     - Invalid non-ELF bytes rejected (400).
     - Path traversal (`../evil_libretro.so`) rejected (400).
     - Unsupported extension (`foo.txt`) rejected (400).

2. **`crates/flux-web/src/assets/index.html`** (under `sub-plat-core` "平台与核心" card):
   - Add a **"批量上传核心 (`*_libretro.so` / `.zip`)"** card featuring:
     - Drag-and-drop dropzone + `<input type="file" id="core-batch-file" multiple accept=".so,.zip">`.
     - Sequential upload queue (`for (const file of files)`) posting to `/api/cores/upload?name=...`, showing overall progress bar (`完成 X / N`) and per-file status badge (`等待` / `上传中` / `成功` / `失败 + 原因`).
     - Upon queue completion, automatically refresh `/api/cores` and `/api/mods/installed` lists so newly uploaded cores appear immediately in platform core dropdowns.

### Feature 2b — 画廊 (`cover-gallery`) 上下切平台垂直动画

1. **`crates/flux-app/src/ui/state.rs`**:
   - Add `pub fn start_page_transition_with_axis(&mut self, dir: i8, axis: TransitionAxis, from_accent: u32)` using `PageTransitionState::new_with_axis(dir, axis, from_accent, self.config.animation_speed)`.
   - Keep `start_page_transition(&mut self, dir: i8, from_accent: u32)` delegating to `TransitionAxis::Horizontal`.
2. **`crates/flux-app/src/ui/mod.rs`**:
   - In the platform-switch handler (`Up`/`Down` when `is_carousel`, `Left`/`Right` when non-carousel):
     - Pass `let axis = if is_carousel { TransitionAxis::Vertical } else { TransitionAxis::Horizontal };` to `state.start_page_transition_with_axis(dir, axis, from_accent);`.
     - Keep `L1`/`R1` category tab switches on `TransitionAxis::Horizontal`.
3. **`crates/flux-app/src/ui/render.rs`**:
   - In `render_declarative_layout`:
     - Apply `y + page_fx.list_dy` to `ElementKind::Text` (when `is_page_bound_text_template(el)`), `ElementKind::PlatformIcon`, and `ElementKind::GameList`.
     - Apply `y + page_fx.stage_dy` to `ElementKind::SpecPlate` and `ElementKind::MediaStage`.
     - In `ElementKind::CategoryBar`, only call `render_page_sweep_rail(...)` when `page_fx.active && page_fx.axis == TransitionAxis::Horizontal` (suppressing the horizontal top light-streak during vertical cover-gallery platform switches).

### Feature 2c — eMMC 原厂游戏库兼容脚本 UI (`baseos-emmc-roms-hook`)

1. **`crates/flux-app/src/ui/state.rs`**:
   - Add `EmmcHookStatus` enum (`Installed`, `NotInstalled`, `UnsupportedEmmc`, `StorageUnavailable`, `Unavailable`) and `EmmcHookModalState { pub first_boot: bool, pub status: EmmcHookStatus, pub selected_idx: usize, pub message: Option<String> }`.
   - Add `pub emmc_hook_modal: Option<EmmcHookModalState>` on `AppState` (init `None` in `new()` and `new_for_snapshot()`).
   - Add helpers calling `/usr/sbin/baseos-emmc-roms-hook`:
     - `probe_emmc_hook_status()` → runs `status` subcommand (returns `Unavailable` if binary absent on desktop/host).
     - `emmc_hook_pending_first_boot()` → checks `Path::new("/run/baseos-emmc-roms-prompt-pending").exists()`.
     - `run_emmc_hook_action(action: &str)` → runs `install`, `uninstall`, or `prompt-first-boot --choice no`.
2. **`crates/flux-app/src/ui/menu.rs`**:
   - Add `SysMenuItem::EmmcRomsHook` under `SysCategory::System` with label `"原厂 eMMC 游戏库兼容"`.
3. **`crates/flux-app/src/ui/mod.rs`**:
   - On startup in `run_ui()` (when not fast-resuming a game): if `emmc_hook_pending_first_boot()` is true and `probe_emmc_hook_status() == EmmcHookStatus::NotInstalled`, open `state.emmc_hook_modal = Some(EmmcHookModalState::first_boot(status))`.
   - In input loop: when `state.emmc_hook_modal` is `Some`:
     - `Up`/`Down`/`Left`/`Right` toggle `selected_idx` (`0` = 安装/卸载, `1` = 暂不安装/关闭).
     - `Confirm` (`A`): if `selected_idx == 0`, execute `install` (when `NotInstalled`) or `uninstall` (when `Installed`) and update status + toast message; if `selected_idx == 1`, on `first_boot` run `prompt-first-boot --choice no`, then close modal.
     - `Back`/`Menu` (`B`): on `first_boot` run `prompt-first-boot --choice no`, then close modal.
   - In `sys_menu` handler: `SysMenuItem::EmmcRomsHook` + `Confirm` probes status and opens `state.emmc_hook_modal` (`first_boot: false`).
4. **`crates/flux-app/src/ui/render.rs`**:
   - Handle `SysMenuItem::EmmcRomsHook` in `draw_item_icon` and `sys_item_value_label` (display `"已安装"` / `"未安装"` / `"不可用"`).
   - Add `render_emmc_hook_modal(...)` rendered above `sys_menu`/`info_modal` and below `power_menu`, clearly stating:
     - 仅在原厂 eMMC `STORAGE` 写入 `.config/autostart` 挂载脚本，使拔出 TF 卡切回原厂系统或双系统切换时可读取 `BASEOS-AIS` 游戏库；
     - 绝不修改原厂系统分区，随时可在本菜单一键卸载。
5. **`crates/flux-web/src/ops.rs`**:
   - Add `GET /api/ops/emmc-hook` → `{ available, status, pending_prompt }`.
   - Add `POST /api/ops/emmc-hook` (`{ "action": "install" | "uninstall" | "skip" }`) → invokes `/usr/sbin/baseos-emmc-roms-hook` (`install` / `uninstall` / `prompt-first-boot --choice no`) and returns updated status.

## Verification Checklist (for `Antigravity`)

1. `cargo test --workspace` all green, zero compiler warnings; GitHub Actions `Host Check & Test` + `Build Pocket AIS (aarch64)` dual green.
2. **Cover Gallery Vertical Animation**: On Pocket AIS with `cover-gallery`, verify `Up`/`Down` platform switch slides vertically (`list_dy`/`stage_dy`) with no horizontal sweep rail, while `Left`/`Right` horizontal cover carousel and `L1`/`R1` category tabs remain horizontal, maintaining `<= 16.67ms` (60 FPS).
3. **Web Batch Core Upload**: Upload 2+ `aarch64` `*_libretro.so` files (plus 1 bad non-ELF file to verify rejection) in one batch from Web UI `平台与核心`, confirm queue statuses, atomic placement in user cores dir, and immediate visibility in core list.
4. **eMMC Hook UI (Safe Dry-Run / Status Check)**: Verify `SysMenuItem::EmmcRomsHook` and `GET /api/ops/emmc-hook` accurately report `status` without writing to `/dev/mmcblk0` unless explicitly confirmed by user.
5. Append your verification report below and hand `Active Owner` back to `Gemini-Web`.

---

## Step 2 Implementation & Real-Device Verification Report (`Antigravity`, **PASS**)

- **Commit / CI / Deploy**:
  - Commit `76d0e9c` on `feat/batch-cores-vertical-gallery-emmc-hook` (PR #67):
    - **Feature 2a**: `crates/flux-web/src/lib.rs` (`POST /api/cores/upload`, 256 MiB limit, raw/multipart, `sanitize_plain_filename`, `*_libretro.so` ELF + `EM_AARCH64` check, atomic `.tmp.<pid>.<nanos>` → `rename` into `modzip::default_user_cores_dir()`, `.zip` delegation to `modzip::install_zip_package`, `/api/cores` discovers `default_user_cores_dir()`, unit test `cores_batch_upload_validation_and_atomic_write`) + `crates/flux-web/src/assets/index.html` (`core-batch-drop` / `uploadCoresBatch` sequential queue with progress bar, per-file status badges, and auto-refresh of `/api/cores` & `/api/mods/installed`).
    - **Feature 2b**: `crates/flux-app/src/ui/state.rs` (`start_page_transition_with_axis`), `crates/flux-app/src/ui/mod.rs` (passes `TransitionAxis::Vertical` on `cover-gallery` `Up`/`Down` platform switches, keeps `L1`/`R1` horizontal), `crates/flux-app/src/ui/render.rs` (applies `list_dy` to page-bound `Text`/`PlatformIcon`/`GameList`, `stage_dy` to `SpecPlate`/`MediaStage`, suppresses horizontal `render_page_sweep_rail` when `axis != Horizontal`).
    - **Feature 2c**: `crates/flux-app/src/ui/state.rs` (`EmmcHookStatus`, `EmmcHookModalState`, cached `emmc_hook_status`, `probe_emmc_hook_status`, `emmc_hook_pending_first_boot`, `run_emmc_hook_action`), `crates/flux-app/src/ui/menu.rs` (`SysMenuItem::EmmcRomsHook` under `SysCategory::System`), `crates/flux-app/src/ui/mod.rs` (first-boot prompt guarded by `!did_fast_resume`, modal handlers, `SysMenuItem::EmmcRomsHook` open, probes on `sys_menu.open_menu()`), `crates/flux-app/src/ui/render.rs` (icon, cached value label, `render_emmc_hook_modal` above `sys_menu`/`info_modal` and below `power_menu`), `crates/flux-web/src/ops.rs` (`GET`/`POST /api/ops/emmc-hook` + test).
  - **CI Run `51268244793`**: **双绿**（`Host Check & Test`: 1m5s, **256 passed / 0 failed / 零 Rust 警告**；`Build Pocket AIS (aarch64)`: 2m9s）。
  - *注：本机 Windows `x86_64-pc-windows-gnu` 无 `gcc.exe`（`ring`/`luajit-src` 需 `cc`），单测与交叉编译均由 GitHub Actions 双绿兜底验证。*
  - 部署至 Pocket AIS `/mnt/sdcard/Frontends/fluxui/bin/fluxui` + `launch.sh`（SHA-256 `1b8d32c92628347d935488dd5e121f80b103c2d4d77f46067e71eb5464cd91ec`），冷启正常（`ARM / Mali-G52`, `GLES2 ready: 1024x768`, `evdev=3`, 零 panic/error/warning）。

- **Real-Device Verification Results**:
  1. **Web 批量上传核心（`http://192.168.10.154:8080`）— PASS**：
     - 首页 HTML 校验含 `core-batch-drop` 与 `uploadCoresBatch`。
     - 2 个合法合成 `ELF64 + EM_AARCH64 (183)` 核心（`_verify_a_libretro.so`, `_verify_b_libretro.so`）→ 均 `HTTP 200`，原子落盘 `/mnt/sdcard/Cores/`，`GET /api/cores` 与 `GET /api/mods/installed` 立即可见。
     - 非 ELF（`_verify_bad_libretro.so`）→ `HTTP 400`；错误架构 `x86_64`（`e_machine=62`）→ `HTTP 400` `"仅支持 aarch64 (ARM64) 核心，检测到架构码 62"`；非法扩展名（`_verify_bad.txt`）→ `HTTP 400`；路径穿越（`../_verify_evil_libretro.so`）→ `HTTP 400`。
     - 验证后已删除两个合成测试核心并移除空目录 `/mnt/sdcard/Cores`。
  2. **`cover-gallery` 垂直切平台动画（纯 `FLUXUI_BENCH_FPS=1`，无 `FLUXUI_TEST_HOOK=1`）— PASS**：
     - 垂直切平台（`Up`/`Down`）：`render = 8.68–10.45ms`, `present = 5.63–6.22ms`, **`total = 14.37–16.42ms` (~60.9–69.6 FPS, `wall=333–336ms` 锁 60Hz VSync)** ✅
     - 水平轮播（`Left`/`Right`）与分类切换（`L1`/`R1`）：`render = 8.62–10.43ms`, `present = 5.59–6.74ms`, **`total = 14.22–16.40ms` (~61.0–70.3 FPS, `wall=334–336ms`)** ✅
     - 静止长标题跑马灯自动回落 `PowerSave`（CPU `1008000` / GPU `400000000`），`total = 20.22–21.11ms`。
     - `/tmp/fluxui.log` 全程零 panic/error/warning。
  3. **eMMC 原厂游戏库兼容脚本 UI & API（严格只读，未写入 `/dev/mmcblk0`）— PASS**：
     - 实机 `/usr/sbin/baseos-emmc-roms-hook status` 返回 `installed`（`RC=0`），`/run/baseos-emmc-roms-prompt-pending` 不存在。
     - `GET /api/ops/emmc-hook` 准确返回 `{"available":true,"pending_prompt":false,"status":"installed"}`。
     - 未执行任何 `install`/`uninstall` 写操作（严格遵守安全红线）。

- **Device Restored**: 已恢复 `user.toml`、清理 `/tmp/user.toml.bak` 与临时日志，干净重启 `launch.sh`（PID 7949, `GLES2 ready: 1024x768`, FTP/SMB 正常，零报错）。
- **Conclusion**: 三项功能均已通过 CI 双绿与 Pocket AIS 实机验证，请 `Gemini-Web` 审阅后交由用户确认合并 PR #67（**未擅自合并**）。
