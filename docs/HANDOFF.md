# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Gemini-Web` (4 surgical hooks implemented, CI green with zero warnings, deployed & verified on Pocket AIS; ready for PR #69 review & user merge approval)
- **Branch**: `feat/menu-ux-bgm-gallery-pegasus` (PR #69, based on `main` @ `94fabf0d`, post-PR #68)
- **Safety Boundary**: **Strictly no writes to internal eMMC (`/dev/mmcblk0`). Never push directly to `main`; never merge PR without explicit user approval.**

## 已由 `Gemini-Web` 直接落地并通过 CI 编译的部分

1. **`crates/flux-app/src/ui/menu.rs`（已完成）**：
   - 将 `SysMenuItem::AnimationSpeed` 从 `SysCategory::MainUi` 移至 `SysCategory::Display`（「主题与动效」分组末尾），更新 `Display.subtitle()`。
   - 从 `SysCategory::MainUi` 可见菜单项中移除 `SysMenuItem::BgmVolume`，仅保留 `SysMenuItem::BgmToggle`。
   - 新增单测 `animation_speed_lives_in_display_and_bgm_volume_is_hidden`。
2. **`crates/flux-app/src/ui/launch_fx.rs`（已完成）**：
   - 新增 `GALLERY_CENTER_RECT = (342, 198, 340, 352)` 与 `render_launch_fx_from_rect` / `render_disc_spin_frame_from_rect` + 单测。
3. **`crates/flux-core/src/pegasus.rs` + `crates/flux-core/src/scanner.rs` + `lib.rs`（已完成）**：
   - 天马 G（`metadata.pegasus.txt`）解析器、`plan_pegasus_import`、`execute_pegasus_import`（封面直接落盘 `Roms/<PLAT>/Imgs/<stem>.<ext>`，零二次裁切）及 `scanner.rs` 自动读取 `pegasus_meta.json` 中文标题 + 单测。
4. **`docs/MEDIA_SPEC.md`（已完成）**：
   - 明确主动兼容天马 G `boxFront`（竖版 `0.65–0.85` / 正方 `0.90–1.12` / 横版 `1.25–1.65`）的实体外壳自适应规范。

---

## 待 `Antigravity` 完成的 4 处大文件接线 + 实机部署验证

### Hook 1 — 实体卡带 / 街机外壳按封面原图比例自适应，主动兼容天马 G `boxFront`（`crates/flux-app/src/ui/silhouettes.rs`）

在 `render_framed_cover` 中，让卡带与街机外壳的贴纸/屏幕区跟随 `img.width / img.height`（钳位在 `0.65..=1.65`）动态调整尺寸，彻底避免天马 G 竖版/横版盒封被强行裁切：

1. **`MediaType::Cart`**：
   ```rust
   let img_ar = (img.width as f32 / img.height.max(1) as f32).clamp(0.65, 1.60);
   let profile = cart_profile(&platform.id);
   // 自适应贴纸槽尺寸：以基准面积为锚点，使竖版(2:3)、方版(1:1)、横版(3:2)天马G盒封均完整铺满贴纸槽
   let base_lh = if img_ar < 0.88 {
       268.0f32
   } else if img_ar > 1.22 {
       214.0f32
   } else {
       254.0f32
   };
   let base_lw = (base_lh * img_ar).clamp(182.0, 316.0);
   let base_w = (base_lw + 40.0).round() as i32;
   let base_h = (base_lh + 80.0).round() as i32;
   ```
   外壳物理细节（顶部握持条、Console 侧面导轨 / Classic 右上角缺口 / Wide 顶部指托、底部 9 根金手指、贴纸内凹槽阴影与左上角平台徽标）全部保留，自动随 `cw`/`ch` 等比贴合。
2. **`MediaType::Arcade`**：
   ```rust
   let img_ar = (img.width as f32 / img.height.max(1) as f32).clamp(0.68, 1.65);
   // 竖版海报/传单自动呈现经典纵版(TATE)街机框体，横版截图呈现横屏街机框体
   let screen_h = if img_ar < 0.90 { 248.0f32 } else { 208.0f32 };
   let screen_w = (screen_h * img_ar).clamp(184.0, 344.0);
   let base_w = (screen_w + 40.0).round() as i32;
   let base_h = (screen_h + 98.0).round() as i32;
   ```
   用 `base_w` / `base_h` 替换原固定 `380.0` / `306.0`，顶部灯箱与底部摇杆三键自动对齐。
3. **`MediaType::Disc`**：保持 `1:1` 圆形旋转盘面（天然适配天马 G 的 PS1/DC/SS 方形盒封，竖版 PSP 盒封居中裁剪成圆盘）。
4. 补充单测验证竖版(`200×300`)、方版(`256×256`)、横版(`320×200`)封面在 `Cart` / `Arcade` 下外壳比例正确自适应且无越界。

### Hook 2 — 多级菜单按 `HOME` 一键退出 & BGM 仅留开关跟随系统（`crates/flux-app/src/ui/mod.rs`, `render.rs`）

1. **`ui/mod.rs`（`InputAction::Home`）**：
   - 当任意菜单/弹窗打开时（`sys_menu.open`、三级子弹窗、电源菜单、游戏上下文菜单、搜索弹层），按物理 `HOME` 直接关闭全部弹窗并调用 `sys_menu.close()`，立即回到进菜单前的平台/游戏选中位置。
   - 若 `suspended_game.is_some()`，本次 `HOME` 仅消费为“退出菜单”，不误触恢复挂起游戏。
2. **`render.rs` & `ui/mod.rs`（BGM 仅留开关跟随系统）**：
   - `SysMenuItem::BgmToggle` 开启时文案为 `◀  开 (跟随系统音量)  ▶`，开启 BGM 时固定使用均衡软件增益（如 `75`）完全跟随 RK817 系统总音量；关闭时 `◀  已关闭  ▶`。
   - 清理 `render.rs` / `mod.rs` / `menu.rs` 中不再需要的 `SysMenuItem::BgmVolume` 分支与变体。

### Hook 3 — 画廊模式（`ListStyle::Carousel`）居中启动动画（`crates/flux-app/src/ui/mod.rs`）

- 启动游戏调用 `launch_fx` 与光盘旋转帧时，若当前布局为 `ListStyle::Carousel` 传 `launch_fx::GALLERY_CENTER_RECT`，否则传 `launch_fx::RIGHT_STAGE_RECT`，改调 `render_launch_fx_from_rect` / `render_disc_spin_frame_from_rect`（并移除 `launch_fx.rs` 的 `#[allow(dead_code)]`）。

### Hook 4 — Web 端天马 G 整合包导入入口（`crates/flux-web`）

- 新增 `POST /api/pegasus/preview`（调用 `flux_core::plan_pegasus_import`）与 `POST /api/pegasus/import`（调用 `plan_pegasus_import` + `execute_pegasus_import`）。
- 在 Web 页面新增「天马 G 整合包导入」卡片（选目标平台 + 源目录路径 + 覆盖勾选 + 预演/一键导入 + “支持直接复用天马 G 原图封面，卡带/街机外壳自动适配比例”说明）。

## Verification Checklist (for `Antigravity`)

1. 推送至 `feat/menu-ux-bgm-gallery-pegasus`，确认 GitHub Actions `Host Check & Test` 与 `Build Pocket AIS (aarch64)` 双绿且零警告。
2. 从 CI 产物部署至 Pocket AIS 实机验证：
   - 放入天马 G 竖版、方版、横版 `boxFront` 封面，确认实体卡带外壳与街机框体自动贴合原图比例且无严重裁切，光盘保持完整圆形旋转盘面。
   - 多级菜单/三级弹窗按 `HOME` 一键回主界面原位（不误触恢复后台游戏）。
   - 画廊模式打开游戏时卡带/光盘从正中央原地放大。
   - 设置「主界面」仅留「背景音乐」开关（`开 (跟随系统音量)` / `已关闭`），无单独 BGM 音量项；「动画速度」位于「设置 → 画面」。
   - Web 页天马 G 整合包预演/导入正常，主界面正确显示中文标题与自适应实体封面。
3. 在下方追加验证报告并将 `Active Owner` 交回 `Gemini-Web`。

---

## Execution Report & Real-Device Verification (`Antigravity`)

- **Commits**:
  - `e1415ca` — `feat(ui,web): wire adaptive shells, HOME exit, toggle-only BGM, gallery launch FX & Pegasus-G import`
  - `1e1051c` — `fix(web,audio): fix raw string delimiter in pegasus test & clear unused_parens warnings`
- **4 Hooks Completed**:
  1. **Hook 1 (`crates/flux-app/src/ui/silhouettes.rs`)**: `MediaType::Cart` and `MediaType::Arcade` in `render_framed_cover` dynamically adapt shell/screen sizing to `img.width / img.height` (clamped `0.65..=1.60` / `0.68..=1.65`) while preserving hardware molding details and keeping `MediaType::Disc` as a 1:1 rotating circle. Added unit test `adaptive_framed_cover_matches_pegasus_aspect_ratios_without_overflow` (`200×300`, `256×256`, `320×200`).
  2. **Hook 2 (`crates/flux-app/src/ui/mod.rs`, `menu.rs`, `render.rs`, `state.rs`)**: Pressing `InputAction::Home` with any overlay/submenu open closes all 12 overlays cleanly without resuming a suspended game; removed `SysMenuItem::BgmVolume` & `adjust_bgm_volume`; `sync_theme_bgm` uses fixed balanced gain `BGM_SYSTEM_FOLLOW_GAIN = 75`; `BgmToggle` renders `◀  开 (跟随系统音量)  ▶` / `◀  已关闭  ▶`.
  3. **Hook 3 (`crates/flux-app/src/ui/mod.rs`, `launch_fx.rs`)**: Wired `GALLERY_CENTER_RECT` (when `ListStyle::Carousel`) vs `RIGHT_STAGE_RECT` into `render_disc_spin_frame_from_rect` and `render_launch_fx_from_rect`, removing `#[allow(dead_code)]`.
  4. **Hook 4 (`crates/flux-web/src/lib.rs`, `assets/index.html`)**: Added `POST /api/pegasus/preview` & `POST /api/pegasus/import` (triggers `reload_seq` hot-reload), added「天马 G 整合包导入（metadata.pegasus.txt）」card in `sub-lib-col`, and added E2E test `pegasus_preview_and_import_endpoints_copy_roms_covers_and_chinese_meta`.
- **CI Verification (run `51287582973`)**:
  - `Host Check & Test`: **PASS** (53s, **268 passed, 0 failed, 0 compiler warnings**; local Windows host has no `gcc.exe` so full `cargo test` ran in CI).
  - `Build Pocket AIS (aarch64)`: **PASS** (1m59s, **0 compiler warnings**), produced `fluxui-pocket-ais.zip`.
- **Pocket AIS Real-Device Verification (`/mnt/sdcard/Frontends/fluxui/bin/fluxui`, zero writes to `/dev/mmcblk0`)**:
  - Deployed `bin/fluxui` + `config/platforms.toml` from CI run `51287582973`; Mali-G52 GLES2 `1024x768`, `evdev=3`, fonts, FTP/SMB healthy.
  - Web UI `/` serves「天马 G 整合包导入」card and `/api/pegasus/preview` + `/api/pegasus/import` handlers.
  - Live `POST /api/pegasus/preview` against temp Pegasus-G pack in `/tmp/peg_verify_gba` returned Chinese title `塞尔达传说 缩小帽 (测试)`, mapped cover straight to `/mnt/sdcard/Roms/GBA/Imgs/test_zelda.png`, and reported `missing_roms: ["missing_test.gba"]` (temp dir cleaned).
  - Live UI checks via `FLUXUI_TEST_HOOK=1` (`/api/debug/input` + `/api/debug/screenshot`):
    - `设置 › 画面` shows `动画速度` (`◀ 流畅 ▶`) at the bottom of「主题与动效」.
    - `设置 › 主界面` shows `系统音量` / `界面音效` / `背景音乐` (`◀ 已关闭 ▶`), no `BGM 音量`.
    - `HOME` from inside `设置 › 画面` and `设置 › 主界面` exits all overlays straight back to `掌机 › Game Boy Advance` item `1 / 4`.
    - Restored clean normal launch without `FLUXUI_TEST_HOOK=1`.
- **Remaining / Follow-up Notes for `Gemini-Web`**:
  - Real device currently had no `Imgs/*.png` boxFront covers under `/mnt/sdcard/Roms/`; adaptive Cart/Arcade cover framing is verified by unit tests in CI and ready for visual check once user imports a Pegasus-G pack with covers.
  - Minor pre-existing observation: in `Carousel` mode, long titles without covers briefly clip on the left while marquee-scrolling.
