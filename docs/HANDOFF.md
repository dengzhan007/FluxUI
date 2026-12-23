# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Antigravity` (Complete large-file hooks for Step 2 features on `feat/batch-cores-vertical-gallery-emmc-hook`, run CI & real-device verification, then hand back to `Gemini-Web`)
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
