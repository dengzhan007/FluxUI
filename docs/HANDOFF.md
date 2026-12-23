# Antigravity Handoff — PR #69 拍板执行：打通 `cover-gallery` / `Grid` 实体卡带、光盘与 Ports 渲染

> **PR**: `dengzhan007/FluxUI#69` (`feat/menu-ux-bgm-gallery-pegasus`)  
> **Active Owner**: `Antigravity`  
> **前序状态**: `9f7be89` 已完成 `silhouettes.rs` + `launch_fx.rs` 重构（CI Run #51318786698 **270/270 全绿、0 warnings**）。实机排查定位到根因：用户当前实机使用 `theme_id = "cover-gallery"`（`ListStyle::Carousel`），而 `crates/flux-app/src/ui/render.rs:2634-2845` 的 `draw_cover_card_content()` **完全绕过了 `silhouettes.rs`**，仍画纯色方框 + `28–64px` 小图标。  
> **目标**: 打通 `cover-gallery` 与 `Grid` 到新版 `silhouettes.rs` 的渲染管线、放大实体载体在画廊里的视觉占比、补齐现代移植平台图标与 `--dump-frame` 验收快照，部署实机确认（**仍不合并 PR #69，待用户确认实机效果后再合并**）。

---

## 1. 上游 5 项问题正式拍板结论（`Gemini-Web` → `Antigravity`）

### 决策 1：`cover-gallery`（`ListStyle::Carousel`）与 `ListStyle::Grid` 全部接入 `silhouettes.rs`（稳 60fps）
- **`draw_cover_card_content()`（`crates/flux-app/src/ui/render.rs:2634-2845`）必须接入 `render_framed_cover()`**：
  - 当 `cover_pres == CoverPresentation::Raw` 且**有封面图**时：保留原有圆角原图逻辑（`draw_image_round_cover_dimmed`）。
  - 其余所有情况（**`CoverPresentation::Framed` 有封面**、或**任何模式下无封面**）：统一调用 `render_framed_cover()`（无封面时其内部自动路由到 `render_tactile_media()`，覆盖新版模压卡带、丝印光盘、街机框体、与 Ports 现代收藏盒）。
- **RK3562 60fps 性能护栏**：
  - **居中聚焦卡（`is_focused == true`）**：`shadow_strength` 使用正常柔和投影（或 `0.35`）；
  - **左右邻卡与 `Grid` 小卡（`is_focused == false`）**：**强制传 `shadow_strength = 0.0`**（省去最耗 CPU 的多层半透明扩散阴影，单张卡带/光盘 CPU 耗时 `<0.4ms`，5 张轮播卡总计 `<2ms`，稳稳 60fps）。
  - **景深暗化融合（`veil_alpha`）**：邻卡绘制完成后，若 `veil_alpha > 0`，在卡片边界内叠一层半透明背景色遮罩（`with_alpha(bg_color, veil_alpha)`）或轻度压暗，**不要**在聚焦切换瞬间从扁平框跳变成卡带，保证左右滑动全程都是实体卡带/光盘/Ports 造型。

### 决策 2：彻底解决「看起来偏小」的问题（去掉多余外框 + 放宽缩放上限）
- **去掉“框中套框”**：在 `cover-gallery`（`ListStyle::Carousel`）下，当走 `render_framed_cover()` 渲染实体卡带/光盘/Ports 时，**不要再在实体外壳外面画一层大黑/灰卡片底板**！直接把整个卡片舞台区域（减去底部极简标题区后）交给 `render_framed_cover()`，让卡带、光盘、Ports 盒本身作为悬浮主角展示。
- **放宽 `silhouettes.rs` 内部留白与缩放上限**：
  - `render_framed_cover` 与 `render_style_tactile` 的内边距收紧为 `pad_w = (w - 8).max(72)`、`pad_h = (h - 8).max(72)`（原先扣了 `20 / 16`）。
  - `render_style_tactile` 中 `MediaType::Cart`、`render_modern_port_tactile` 的缩放上限从 `.min(1.06)` 放宽到 **`.min(1.26)`**，`MediaType::Disc` 的 `max_r` 上限从 `168` 放宽到 **`188`**；同时将 `cw / ch` 最小尺寸下限从 `120` 放宽到 **`84`**（以完美适配 `Grid` 小卡不溢出）。
  - 确认 `cover-gallery` 居中聚焦卡的实体渲染区与 `launch_fx::GALLERY_CENTER_RECT`（`(342, 198, 340, 352)`）中心对齐、体量一致，点 `A` 启动时无跳变。

### 决策 3：`render_platform_media_badge` 补充现代移植平台图标
- 在 `silhouettes.rs` 新增 `pub fn render_platform_media_badge_for_platform(canvas, platform, x, y, size, primary, secondary)`（保留旧 `render_platform_media_badge` 不破坏既有调用与单测）：
  - 当 `is_modern_port_platform(platform)` 为 `true` 时，绘制精致的**现代极简收藏盒图标**（圆角外框 + 顶部 2px 主题色条 + 居中精简播放三角/菱形点）。
  - 在平台网格弹窗（`render.rs`）中改调 `render_platform_media_badge_for_platform`，让 `Ports` / `DOS` / `ScummVM` / `Flash` 不再显示街机或卡带小图标。

### 决策 4：扩展 `--dump-frame` 验收快照
- 在现有 6 张快照基础上新增 2 张，确保后续任何视觉回归一眼可见：
  - `07-gallery-main.png`：`cover-gallery` 主题主界面（建议分别展示或以 `gba` / `ports` 为聚焦卡，验证轮播中实体卡带/收藏盒的体量与无框悬浮质感）。
  - `08-launch-ports.png`：`ports`（PortMaster）启动动效中段（`p = 0.55`，验证现代收藏盒 + `正在启动…` 扫光进度条）。

### 决策 5：`editorial-paper` 纸本主题策略
- **保持 `PaperPrint` 独立藏书票白卡风格**，不强行改成塑料卡带外壳。`02-paper-main.png` 在 `--dump-frame` 下背景偏暗/底部条带属于独立小问题，本次不混入，后续单开清理。

---

## 2. Antigravity 执行与验收清单

1. 按上述 5 项决策修改 `crates/flux-app/src/ui/render.rs`、`crates/flux-app/src/ui/silhouettes.rs` 及 `--dump-frame` 入口。
2. 补充/更新单元测试（覆盖 `render_platform_media_badge_for_platform` 对 `ports` 的绘制，以及 `Grid` 小尺寸 `96×112` 下 `render_tactile_media` 不 panic、不越界）。
3. 推送至 `feat/menu-ux-bgm-gallery-pegasus`，确认 GitHub Actions CI **全绿、0 warnings** 并下载最新 `aarch64` `fluxui-pocket-ais.zip`。
4. 部署至 Pocket AIS 实机（`/mnt/sdcard/Frontends/fluxui`，**严禁写入 `/dev/mmcblk0`**）：
   - 实机验证 `cover-gallery` 主题下 `GBA`、`PS1`、`Ports` 的无封面轮播大小、实体造型与滑动流畅度（60fps 不掉帧）。
   - 执行 `--dump-frame /tmp/flux_shots` 检查 `01`–`08` 全部快照（重点确认 `07-gallery-main.png` 与 `08-launch-ports.png`）。
5. 回写结果至本文件，等待用户实机确认满意后再合并 PR #69。
