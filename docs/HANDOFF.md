# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Antigravity` (Complete the 5-item UX + Pegasus-G bundle on `feat/menu-ux-bgm-gallery-pegasus`, run CI & Pocket AIS real-device verification, then hand back to `Gemini-Web`)
- **Branch**: `feat/menu-ux-bgm-gallery-pegasus` (based on `main` @ `94fabf0d`, post-PR #68)
- **Safety Boundary**: **Strictly no writes to internal eMMC (`/dev/mmcblk0`). Never push directly to `main`; never merge PR without explicit user approval.**

## 已由 `Gemini-Web` 完成的部分

1. **`crates/flux-app/src/ui/launch_fx.rs`**：
   - 新增 `GALLERY_CENTER_RECT = (342, 198, 340, 352)`（水平完全居中）与起点可选 API `render_launch_fx_from_rect` / `render_disc_spin_frame_from_rect`，保留 `render_launch_fx_fast` / `render_disc_spin_frame` 兼容层并新增单测。
2. **`crates/flux-core/src/pegasus.rs` + `crates/flux-core/src/lib.rs`**：
   - 新增天马 G（Pegasus-G）`metadata.pegasus.txt` 解析器、导入预演（`plan_pegasus_import`）与安全导入执行器（`execute_pegasus_import`，输出 `Roms/<PLAT>/`、`Imgs/<PLAT>/` 与 `pegasus_meta.json`），附完整单元测试。
3. **`docs/MEDIA_SPEC.md`**：
   - 明确 Pocket AIS `1024×768` 封面、简介、BGM、SFX 及天马 G 导入目录与格式规范。

---

## 待 `Antigravity` 完成的 5 项接线与实现

### Task 1 — 多级菜单按 `HOME` 一键退出，回到进菜单之前的 UI 位置（`crates/flux-app/src/ui/mod.rs`）

- 在主界面输入分发逻辑中，当任意菜单或弹窗处于打开状态时（`sys_menu.open`、三级子弹窗如 Wi-Fi / 蓝牙 / 网络服务 / Mod 管理 / 按键映射 / 快捷键一览 / 日期时间 / eMMC 兼容 / 关于、或 `power_menu.open` / 游戏上下文菜单 / 搜索弹层），按下物理 `HOME`（`InputAction::Home`）：
  1. 立即关闭当前所有打开的弹窗与多级菜单（调用 `sys_menu.close()` 并复位所有子弹窗标志），直接回到进入菜单前的平台索引、游戏选中项与滚动位置。
  2. **后台挂起游戏保护**：若此时存在后台挂起游戏（`suspended_game.is_some()`），本次 `HOME` 仅消费为“退出菜单”，**不要**在同一次按键里直接恢复后台游戏（回到主界面后再次按 `HOME` 才恢复）。
  3. 播放轻快返回音效（`SfxKind::Back`）并标记重绘。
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
- 改调 `launch_fx::render_launch_fx_from_rect(..., origin_rect, p)` 与 `launch_fx::render_disc_spin_frame_from_rect(..., origin_rect, intro_p, angle)`，接线后可移除 `launch_fx.rs` 中对应的 `#[allow(dead_code)]`。
- 实机确认画廊模式下封面从屏幕中央原地放大并顺滑衔接插卡/转盘/街机脉冲与 CRT/LCD 过渡，无右侧飞入。

### Task 3 — 精简 BGM 设置：合并开关与音量，支持「关闭 (0%) / 跟随系统 / 10%–100%」（`flux-mod`, `menu.rs`, `render.rs`, `mod.rs`）

1. **移除冗余开关**：从 `crates/flux-app/src/ui/menu.rs` 的 `SysMenuItem` 与 `SysCategory::MainUi` 列表中移除 `SysMenuItem::BgmToggle`（以及 `render.rs` / `mod.rs` 对应分支）。
2. **统一 `UserPrefs` BGM 音量语义**（`crates/flux-mod/src/lib.rs`）：
   - 推荐新增 `pub bgm_follow_system: bool`（或 `Option<u8>`，保持旧 `user.toml` 向后兼容：`bgm_enabled = false` 映射为 `0%`；`bgm_volume = 0` 即关闭 BGM）。
   - `SysMenuItem::BgmVolume` 左右调节循环顺序：`关闭 (0%)` ↔ `跟随系统` ↔ `10%` ↔ `20%` ↔ … ↔ `100%`。
   - 菜单文案：
     - `0%`：`◀  关闭 (0%)  ▶`（立即 `audio.stop_bgm()`）
     - `跟随系统`：`◀  跟随系统 (当前 {}%)  ▶`（以 100% 软增益跟随 RK817 系统总音量，系统音量变化时自然同步；确保切换平台 BGM 时自动开启播放）
     - `10%..=100%`：`◀  {}% (随系统总音量比例)  ▶`（按该百分比设置 `audio.set_bgm_volume(pct)` 并启动 BGM；**实机核实说明**：由于 RK817 硬件主音量位于 ALSA 末端，物理音量键/系统总音量仍作为主上限生效，0% 静音时不会漏音）。
3. 补充 `UserPrefs` 序列化兼容单测（旧 `bgm_enabled = false` 迁移为关闭，`0%` 关闭，`跟随系统` 正常往返）。

### Task 4 — 将「动画速度」移至「设置 → 画面」（`crates/flux-app/src/ui/menu.rs`）

- 将 `SysMenuItem::AnimationSpeed` 从 `SysCategory::MainUi` 移动到 `SysCategory::Display` 末尾（紧跟 `WallpaperDim`，归属「主题与壁纸」分组）。
- 更新 `SysCategory::Display.subtitle()` 为 `"亮度 · 滤镜 · 校色 · 边框 · 主题与动效"`。
- 确保 `menu.rs` 单元测试更新并通过。

### Task 5 — Web 端天马 G（Pegasus-G）整合包导入接入（`crates/flux-web` + `crates/flux-core/src/scanner.rs`）

1. **`crates/flux-web`**：
   - 新增两个 API 路由：
     - `POST /api/pegasus/preview`（入参 `source_dir`, `platform_id`）：调用 `flux_core::plan_pegasus_import`，返回待导入游戏数、封面命中数、缺失 ROM 列表及前若干条预览。
     - `POST /api/pegasus/import`（入参 `source_dir`, `platform_id`, `overwrite`）：调用 `flux_core::plan_pegasus_import` + `execute_pegasus_import`，返回导入报告并触发前端刷新游戏库。
   - 在 Web 页面增加简洁的 **「天马 G 整合包导入」** 卡片（选择目标平台 + 填写 TF 卡源目录如 `/mnt/sdcard/Import/GBA` + 覆盖选项 + 预演/一键导入按钮 + 媒体规范简要提示）。
2. **`crates/flux-core/src/scanner.rs`**（可选轻量增强）：
   - 扫描平台目录时若存在 `pegasus_meta.json`，优先用其中 `title` / `description` 填充 `GameEntry` 的中文展示名与简介，使导入后的天马 G 游戏在 FluxUI 主界面立刻显示中文名与简介。

## Verification Checklist (for `Antigravity`)

1. 推送至 `feat/menu-ux-bgm-gallery-pegasus`，确认 GitHub Actions `Host Check & Test` 与 `Build Pocket AIS (aarch64)` 双绿且零警告。
2. 部署至 Pocket AIS 实机验证：
   - 多级菜单/三级弹窗下按 `HOME` 一键回到进菜单前的 UI 位置（后台有游戏时仅退菜单不误跳游戏）。
   - 画廊模式（`cover-gallery`）启动卡带/光盘/街机游戏，封面居中原地放大无右侧飞入。
   - 「主界面」不再有单独的「背景音乐」开关，`BGM 音量` 调到 `0%` 自动关闭 BGM、切到 `跟随系统` 正常播歌且随系统音量联动。
   - 「动画速度」位于「设置 → 画面」底部并正常工作。
   - Web 页面「天马 G 整合包导入」预演 + 导入正常，ROM/封面/`pegasus_meta.json` 落盘 `/mnt/sdcard` 且不碰 `/dev/mmcblk0`。
3. 在下方追加验证报告并将 `Active Owner` 交回 `Gemini-Web`。
