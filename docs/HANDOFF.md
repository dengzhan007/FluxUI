# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Antigravity` (Apply the 3 remaining surgical hooks in `ui/mod.rs`, `render.rs`, and `flux-web` on `feat/menu-ux-bgm-gallery-pegasus` / PR #69, verify CI green, deploy `fluxui-pocket-ais.zip` to Pocket AIS for real-device verification, then hand back to `Gemini-Web`)
- **Branch**: `feat/menu-ux-bgm-gallery-pegasus` (PR #69, based on `main` @ `94fabf0d`, post-PR #68)
- **Safety Boundary**: **Strictly no writes to internal eMMC (`/dev/mmcblk0`). Never push directly to `main`; never merge PR without explicit user approval.**

## 已由 `Gemini-Web` 直接落地并通过 CI 编译的部分

1. **`crates/flux-app/src/ui/menu.rs`（已完成）**：
   - 将 `SysMenuItem::AnimationSpeed` 从 `SysCategory::MainUi` 移至 `SysCategory::Display`（「主题与动效」分组末尾），更新 `Display.subtitle()`。
   - 从 `SysCategory::MainUi` 可见菜单项中移除 `SysMenuItem::BgmVolume`，仅保留 `SysMenuItem::BgmToggle`（`BgmVolume` 枚举变体暂留 `#[allow(dead_code)]` 以保持当前分支零编译错误）。
   - 新增单测 `animation_speed_lives_in_display_and_bgm_volume_is_hidden`。
2. **`crates/flux-app/src/ui/launch_fx.rs`（已完成）**：
   - 新增 `GALLERY_CENTER_RECT = (342, 198, 340, 352)` 与 `render_launch_fx_from_rect` / `render_disc_spin_frame_from_rect` + 单测。
3. **`crates/flux-core/src/pegasus.rs` + `crates/flux-core/src/scanner.rs` + `lib.rs`（已完成）**：
   - 天马 G（`metadata.pegasus.txt`）解析器、`plan_pegasus_import`、`execute_pegasus_import`（封面直接落盘 `Roms/<PLAT>/Imgs/<stem>.<ext>`，与 `scanner::find_imgs_cover` 完全对齐）及 `scanner.rs` 自动读取 `pegasus_meta.json` 中文标题 + 单测。
4. **`docs/MEDIA_SPEC.md`（已完成）**：
   - 按 `silhouettes.rs` 真实卡带（`1.44:1` / `0.92:1` / `0.98:1`）、光盘（`1:1` 圆形 + 中心 30% 圆孔安全区）、街机（`1.63:1`）精确标定封面规范。

---

## 待 `Antigravity` 完成的 3 处大文件接线 + 实机部署验证

### Hook 1 — 多级菜单按 `HOME` 一键退出 & BGM 跟随系统文案（`crates/flux-app/src/ui/mod.rs`, `render.rs`）

1. **`ui/mod.rs`（`InputAction::Home`）**：
   - 当任意菜单/弹窗处于打开状态时（`sys_menu.open`、三级子弹窗、电源菜单、游戏上下文菜单、搜索弹层），按物理 `HOME` 直接关闭全部弹窗并调用 `sys_menu.close()`，立即回到进菜单前的平台/游戏选中位置。
   - 若 `suspended_game.is_some()`，本次 `HOME` 仅消费为“退出菜单”，不要同次按键切回挂起游戏。
2. **`render.rs` & `ui/mod.rs`（BGM 仅留开关跟随系统）**：
   - `SysMenuItem::BgmToggle` 开启时文案改为 `◀  开 (跟随系统音量)  ▶`，开启 BGM 时固定使用均衡软件增益（如 `75`）完全跟随 RK817 系统总音量；关闭时 `◀  已关闭  ▶`。
   - 清理 `render.rs` / `mod.rs` / `menu.rs` 中不再需要的 `SysMenuItem::BgmVolume` 分支与变体。

### Hook 2 — 画廊模式（`ListStyle::Carousel`）居中启动动画（`crates/flux-app/src/ui/mod.rs`）

- 启动游戏调用 `launch_fx` 与光盘旋转帧时，若当前布局为 `ListStyle::Carousel` 传 `launch_fx::GALLERY_CENTER_RECT`，否则传 `launch_fx::RIGHT_STAGE_RECT`，改调 `render_launch_fx_from_rect` / `render_disc_spin_frame_from_rect`（并移除 `launch_fx.rs` 的 `#[allow(dead_code)]`）。

### Hook 3 — Web 端天马 G 整合包导入入口（`crates/flux-web`）

- 新增 `POST /api/pegasus/preview`（调用 `flux_core::plan_pegasus_import`）与 `POST /api/pegasus/import`（调用 `plan_pegasus_import` + `execute_pegasus_import`）。
- 在 Web 页面新增「天马 G 整合包导入」卡片（选目标平台 + 源目录路径 + 覆盖勾选 + 预演/一键导入 + 卡带/光盘封面比例提示）。

## Verification Checklist (for `Antigravity`)

1. 推送至 `feat/menu-ux-bgm-gallery-pegasus`，确认 GitHub Actions `Host Check & Test` 与 `Build Pocket AIS (aarch64)` 双绿且零警告。
2. 从 CI 产物部署至 Pocket AIS 实机验证：
   - 多级菜单/三级弹窗按 `HOME` 一键回主界面原位（不误触恢复后台游戏）。
   - 画廊模式打开游戏时卡带/光盘从正中央原地放大。
   - 设置「主界面」仅留「背景音乐」开关（`开 (跟随系统音量)` / `已关闭`），无单独 BGM 音量项；「动画速度」位于「设置 → 画面」。
   - Web 页天马 G 整合包预演/导入正常，主界面正确显示中文标题与实体卡带/光盘封面。
3. 在下方追加验证报告并将 `Active Owner` 交回 `Gemini-Web`。
