# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Antigravity` (Complete the 5-item UX + Pegasus-G bundle on `feat/menu-ux-bgm-gallery-pegasus` / PR #69, run CI & Pocket AIS real-device verification, then hand back to `Gemini-Web`)
- **Branch**: `feat/menu-ux-bgm-gallery-pegasus` (PR #69, based on `main` @ `94fabf0d`, post-PR #68)
- **Safety Boundary**: **Strictly no writes to internal eMMC (`/dev/mmcblk0`). Never push directly to `main`; never merge PR without explicit user approval.**

## 已由 `Gemini-Web` 完成的部分

1. **`crates/flux-app/src/ui/launch_fx.rs`**：
   - 新增 `GALLERY_CENTER_RECT = (342, 198, 340, 352)`（水平完全居中）与起点可选 API `render_launch_fx_from_rect` / `render_disc_spin_frame_from_rect`，保留 `render_launch_fx_fast` / `render_disc_spin_frame` 兼容层并新增单测。
2. **`crates/flux-core/src/pegasus.rs` + `crates/flux-core/src/lib.rs`**：
   - 新增天马 G（Pegasus-G）`metadata.pegasus.txt` 解析器、导入预演（`plan_pegasus_import`）与安全导入执行器（`execute_pegasus_import`，输出 `Roms/<PLAT>/`、`Imgs/<PLAT>/` 与 `pegasus_meta.json`），附完整单元测试。
3. **`docs/MEDIA_SPEC.md`**：
   - 按 `silhouettes.rs` 真实卡带（`WideHandheld 1.44:1` / `ClassicHandheld 0.92:1` / `ConsoleCart 0.98:1`）、光盘（`1:1` 圆形 + 中心 30% 圆孔安全区）、街机屏幕（`1.63:1`）精确标定封面规范，并同步 BGM、SFX 与天马 G 导入规范。

---

## 待 `Antigravity` 完成的 5 项接线与实现

### Task 1 — 多级菜单按 `HOME` 一键退出，回到进菜单之前的 UI 位置（`crates/flux-app/src/ui/mod.rs`）

- 在主界面输入分发逻辑中，当任意菜单或弹窗处于打开状态时（`sys_menu.open`、三级子弹窗如 Wi-Fi / 蓝牙 / 网络服务 / Mod 管理 / 按键映射 / 快捷键一览 / 日期时间 / eMMC 兼容 / 关于、或 `power_menu.open` / 游戏上下文菜单 / 搜索弹层），按下物理 `HOME`（`InputAction::Home`）：
  1. 立即关闭当前所有打开的弹窗与多级菜单（调用 `sys_menu.close()` 并复位所有子弹窗标志），直接回到进入菜单前的平台索引、游戏选中项与滚动位置。
  2. **后台挂起游戏保护**：若此时存在后台挂起游戏（`suspended_game.is_some()`），本次 `HOME` 仅消费为“退出菜单”，**不要**在同一次按键里直接恢复后台游戏（回到主界面后再次按 `HOME` 才恢复）。
  3. 播放返回音效（`SfxKind::Back`）并标记重绘。
- 补充单测覆盖多级菜单下 `HOME` 一键关闭且保持平台/游戏光标不变。

### Task 2 — 画廊模式（`ListStyle::Carousel`）打开游戏动画居中放大（`crates/flux-app/src/ui/mod.rs`）

- 在启动游戏触发 `launch_fx` 与光盘旋转加载（`render_disc_spin_frame`）的调用点，根据当前布局模式决定起点矩形：
  ```rust
  let origin_rect = if is_carousel_gallery {
      launch_fx::GALLERY_CENTER_RECT
  } else {
      launch_fx::RIGHT_STAGE_RECT
  };
  ```
- 改调 `launch_fx::render_launch_fx_from_rect(..., origin_rect, p)` 与 `launch_fx::render_disc_spin_frame_from_rect(..., origin_rect, intro_p, angle)`，接线后移除 `launch_fx.rs` 中对应的 `#[allow(dead_code)]`。
- 实机确认画廊模式下实体卡带/光盘封面从屏幕中央原地放大并顺滑衔接插卡/转盘/街机脉冲与 CRT/LCD 过渡，无右侧飞入。

### Task 3 — 精简 BGM 设置：移除 `BGM 音量`，仅保留「背景音乐」开关（开即跟随系统音量）（`menu.rs`, `render.rs`, `mod.rs`）

1. **移除 `SysMenuItem::BgmVolume`**：从 `crates/flux-app/src/ui/menu.rs` 的 `SysMenuItem` 与 `SysCategory::MainUi` 列表中删除 `BgmVolume`（以及 `render.rs` / `mod.rs` 对应展示与调节分支）。
2. **仅保留 `SysMenuItem::BgmToggle`（「背景音乐」）**：
   - `开`：文案显示 `◀  开 (跟随系统音量)  ▶`，以固定均衡软件增益（如 `AudioEngine::set_bgm_volume(75)` 或默认 `BGM_MAX_GAIN` 均衡值，避免压过 UI 按键音）播放分平台/默认 BGM，音量完全跟随 RK817 系统主音量（物理音量键同步生效）。
   - `关`：文案显示 `◀  已关闭  ▶`，调用 `audio.stop_bgm()`。
3. `UserPrefs` 中旧的 `bgm_volume` 字段保留 `#[serde(default)]` 向后兼容读取但不暴露给设置菜单，确保旧版 `user.toml` 升级零报错。

### Task 4 — 将「动画速度」移至「设置 → 画面」（`crates/flux-app/src/ui/menu.rs`）

- 将 `SysMenuItem::AnimationSpeed` 从 `SysCategory::MainUi` 移动到 `SysCategory::Display` 末尾（紧跟 `WallpaperDim`，归属「主题与壁纸」分组）。
- 更新 `SysCategory::Display.subtitle()` 为 `"亮度 · 滤镜 · 校色 · 边框 · 主题与动效"`。
- 确保 `menu.rs` 单元测试更新并通过。

### Task 5 — Web 端天马 G（Pegasus-G）整合包导入接入（`crates/flux-web` + `crates/flux-core/src/scanner.rs`）

1. **`crates/flux-web`**：
   - 新增两个 API 路由：
     - `POST /api/pegasus/preview`（入参 `source_dir`, `platform_id`）：调用 `flux_core::plan_pegasus_import`，返回待导入游戏数、封面命中数、缺失 ROM 列表及前若干条预览。
     - `POST /api/pegasus/import`（入参 `source_dir`, `platform_id`, `overwrite`）：调用 `flux_core::plan_pegasus_import` + `execute_pegasus_import`，返回导入报告并触发前端刷新游戏库。
   - 在 Web 页面增加简洁的 **「天马 G 整合包导入」** 卡片（选择目标平台 + 填写 TF 卡源目录如 `/mnt/sdcard/Import/GBA` + 覆盖选项 + 预演/一键导入按钮 + 按卡带/光盘/街机实体比例的封面规范提示）。
2. **`crates/flux-core/src/scanner.rs`**（轻量增强）：
   - 扫描平台目录时若存在 `pegasus_meta.json`，优先用其中 `title` / `description` 填充 `GameEntry` 的中文展示名与简介，使导入后的天马 G 游戏在 FluxUI 主界面立刻显示中文名与简介。

## Verification Checklist (for `Antigravity`)

1. 推送至 `feat/menu-ux-bgm-gallery-pegasus`，确认 GitHub Actions `Host Check & Test` 与 `Build Pocket AIS (aarch64)` 双绿且零警告。
2. 部署至 Pocket AIS 实机验证：
   - 多级菜单/三级弹窗下按 `HOME` 一键回到进菜单前的 UI 位置（后台有游戏时仅退菜单不误跳游戏）。
   - 画廊模式（`cover-gallery`）启动卡带/光盘/街机游戏，封面居中原地放大无右侧飞入。
   - 「主界面」声音分组不再有 `BGM 音量`，仅留「背景音乐」开关（`开 (跟随系统音量)` / `已关闭`），调节物理音量键 BGM 同步跟随。
   - 「动画速度」位于「设置 → 画面」底部并正常工作。
   - Web 页面「天马 G 整合包导入」预演 + 导入正常，ROM/封面/`pegasus_meta.json` 落盘 `/mnt/sdcard` 且不碰 `/dev/mmcblk0`。
3. 在下方追加验证报告并将 `Active Owner` 交回 `Gemini-Web`。
