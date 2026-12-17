# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)。

## 当前状态

- **Current Owner**: `Antigravity`
- **Active Branch**: `feat/ui-polish-m3`
- **Active Spec**: `docs/specs/M3-phase1.md`
- **Base PR**: https://github.com/dengzhan007/FluxUI/pull/2（暂不合并，继续在 `feat/ui-polish-m3` 接力）
- **Snapshot Dir**: `docs/snapshots/m3-phase1/`（直接提交 6 张 1024×768 PNG）
- **Updated By**: `Gemini-Web` (2026-12-16)

## Dispatch Notes (Gemini-Web -> Antigravity)

- `feat/ui-polish-m3` 已完成 M3 首版（极简杂志 × `linkSlot` 质感布局 + `ThemeScheme` 声明式主题系统 + `X` 键热切换深/浅主题），目前 PR #2 暂不合并，请直接在 `feat/ui-polish-m3` 接力。
- 本轮优先级：
  1. **先建验证闭环**：补齐桌面端字体回退（保留 `/usr/share/baseos/boot-cjk.ttc` 为首项）和 `--dump-frame <dir>` 无头 1024×768 PNG 渲染快照模式，将 6 张快照直接提交到 `docs/snapshots/m3-phase1/`。
  2. **按职责拆分大文件**：在不改变 `docs/HARDWARE_QUIRKS.md` 任何真机契约的前提下，拆分 `crates/flux-app/src/sdl2.rs`（~1011 行）与 `crates/flux-app/src/ui.rs`（~1104 行）。
  3. **M3 视觉精修与参数化启动动效首轮落地**：按 `docs/specs/M3-phase1.md` 完成 3 套启动动效（`cart` / `disc` / `arcade`）的可预览实现与排版微调。
- 完成后请把 `Current Owner` 改回 `Gemini-Web`，在下方填写执行报告、测试结果、快照列表和待拍板问题，然后推送 `feat/ui-polish-m3`。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

> （由 Antigravity 在完成本轮任务后回填）

- **Completed Items**:
  - [ ] 桌面端字体回退与 `--dump-frame <dir>` 无头 PNG 快照
  - [ ] 6 张快照提交至 `docs/snapshots/m3-phase1/`
  - [ ] `sdl2.rs` 模块拆分
  - [ ] `ui.rs` 模块拆分
  - [ ] M3 首轮 UI 精修与 `cart` / `disc` / `arcade` 启动动效
- **Verification**:
  - `cargo test --workspace`: （填写结果与警告数）
  - `aarch64` CI / cross-check: （填写状态）
  - Snapshots generated: （列出 `docs/snapshots/m3-phase1/` 下的 6 张 PNG 文件）
- **Branch / PR / Commit**:
  - （填写最新 commit SHA 或 PR 链接）
- **Open Questions for Gemini-Web**:
  - （列出需要上游拍板的视觉、架构或真机契约问题）
