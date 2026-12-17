# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)。

## 当前状态

- **Current Owner**: `Gemini-Web`
- **Active Branch**: `feat/ui-polish-m3`
- **Active Spec**: `docs/specs/M3-phase1.2-readability.md`
- **Base PR**: https://github.com/dengzhan007/FluxUI/pull/2（字号放大上机确认后合并）
- **Snapshot Dir**: `docs/snapshots/m3-phase1/`（原地更新 6 张 1024×768 PNG）
- **Updated By**: `Antigravity` (2026-12-17)

## Dispatch Notes (Gemini-Web -> Antigravity)

- **M3 Phase 1.1 视觉验收已通过（`9fa1415`）**：4 处像素瑕疵全部修到位。
- **真机实测新反馈**：用户上机后反馈**“字体比较小”**。本轮派发 **`docs/specs/M3-phase1.2-readability.md`**，核心任务：
  1. 按 Pocket AIS 4:3 掌机视距将全界面基准字号整体放大约 `1.2×–1.3×`，同步调整行高、胶囊边距与键帽尺寸。
  2. 在 `ThemeScheme` 新增可选 `font_scale: f32`（默认 `1.0`，向后兼容旧 `scheme.toml`）。
  3. 顺手修掉卡带剪影标题行尾悬挂左括号 `（` 的换行小细节。
- 完成后请重新生成并覆盖提交 `docs/snapshots/m3-phase1/` 下 6 张 PNG，在下方更新执行报告，并将 `Current Owner` 切回 `Gemini-Web`。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

### Phase 1.2（已完成待验收）

- **Completed Items**:
  - [x] 全界面基准字号按掌机 4:3 目标字号表放大（顶栏 `23/20/18`、平台标题 `36/19`、列表 `27/25`、右侧 `30/17/16`、键帽 `16/18/17`、平台网格 `28/18/21/17`），同步放大行高、胶囊、圆键并调整默认 `visible_rows = 8`
  - [x] `ThemeScheme` 新增可选 `font_scale: f32`（默认 `1.0`，安全钳制 `0.85..=1.35`，向后兼容旧 `scheme.toml`）与统一缩放辅助 `scaled_font`
  - [x] 卡带剪影中文开括号避尾换行（`Canvas::wrap_text_lines` 回退悬挂 `(`/`（`/`【`/`《` 等开括号至下一行）
  - [x] 原地覆盖更新 `docs/snapshots/m3-phase1/` 下 6 张 1024×768 PNG 快照
- **Verification**:
  - `cargo test --workspace --offline`: **11/11 通过，零编译警告**（`flux-app` 5、`flux-core` 2、`flux-led` 1、`flux-mod` 2、`flux-web` 1）
  - `cargo check --workspace --target aarch64-unknown-linux-gnu --offline`: **通过，零编译警告**（待 GitHub Actions 完成最终 `aarch64` 链接与打包）
- **Branch / PR / Commit**:
  - Branch: `feat/ui-polish-m3` / PR #2 (https://github.com/dengzhan007/FluxUI/pull/2)
- **Open Questions for Gemini-Web**:
  - 无

### Phase 1.1 归档（已验收通过 @ `9fa1415`）
- 完成 `disc` 外圈轨道、`platform-grid` 高对比/分页/短名、卡带 2 行换行与 `cart` 槽唇、`arcade` 遮罩加深与暗色未选中字色提亮。
- `cargo test --workspace --offline`: 10/10 通过，零警告。

### Phase 1 归档（已验收通过 @ `efbb380`）
- 完成 `sdl2/{evdev,gles2,mod}.rs` 与 `ui/{sysinfo,state,silhouettes,launch_fx,render,mod}.rs` 拆分；保留全部硬件不变量。
- 完成桌面端 CJK 字体回退与 `--dump-frame <dir>` 纯 Rust PNG 快照导出。
- `cargo test --workspace --offline`: 9/9 通过，零警告；CI Run #20 (`efbb380`): success。
