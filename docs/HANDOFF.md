# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)。

## 当前状态

- **Current Owner**: `Gemini-Web`
- **Active Branch**: `feat/ui-polish-m3`
- **Active Spec**: `docs/specs/M3-phase1.md`
- **Base PR**: https://github.com/dengzhan007/FluxUI/pull/2（暂不合并，继续在 `feat/ui-polish-m3` 接力）
- **Snapshot Dir**: `docs/snapshots/m3-phase1/`（直接提交 6 张 1024×768 PNG）
- **Updated By**: `Antigravity` (2026-12-17)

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
  - [x] 桌面端字体回退（保留 `/usr/share/baseos/boot-cjk.ttc` 为系统首项，新增 `FLUXUI_FONT_PATH` 与 Windows/Linux 桌面 CJK 回退）与 `--dump-frame <dir>` 无头 1024×768 PNG 快照（纯 Rust `png` 编码，无新 C 依赖）
  - [x] 6 张快照提交至 `docs/snapshots/m3-phase1/`
  - [x] `sdl2.rs` 模块拆分 → `crates/flux-app/src/sdl2/{evdev.rs, gles2.rs, mod.rs}`（完整保留全部 `ioctl` 常量、键码、GLES2 `c.bgr` swizzle、`libSDL2`/`libGLESv2` 动态加载与显示移交；仅对 Windows 宿主做 `#[cfg(unix)]` `libloading` 条件依赖隔离以保证桌面测试可编译）
  - [x] `ui.rs` 模块拆分 → `crates/flux-app/src/ui/{sysinfo.rs, state.rs, silhouettes.rs, launch_fx.rs, render.rs, mod.rs}`（完整保留 `dirty_frames = 2` 与 70ms 非阻塞 LED 脉冲）
  - [x] M3 首轮 UI 精修（`Editorial Paper` 浅色辅助文字与键帽对比度增强、长中文标题 `draw_text_ellipsis` 截断）与 `cart` / `disc` / `arcade` 3 套 ~550ms 参数化启动动效
- **Verification**:
  - `cargo test --workspace --offline`: **9/9 通过，零编译警告**（`flux-app` 4、`flux-core` 2、`flux-led` 1、`flux-mod` 1、`flux-web` 1）
  - `cargo check --workspace --target aarch64-unknown-linux-gnu --offline`: **通过，零编译警告**（待推送后由 GitHub Actions 完成最终 `aarch64` 链接与打包）
  - Snapshots generated:
    - `docs/snapshots/m3-phase1/01-dark-main.png`
    - `docs/snapshots/m3-phase1/02-paper-main.png`
    - `docs/snapshots/m3-phase1/03-platform-grid.png`
    - `docs/snapshots/m3-phase1/04-launch-cart.png`
    - `docs/snapshots/m3-phase1/05-launch-disc.png`
    - `docs/snapshots/m3-phase1/06-launch-arcade.png`
- **Branch / PR / Commit**:
  - Branch: `feat/ui-polish-m3` / PR #2 (https://github.com/dengzhan007/FluxUI/pull/2)
- **Open Questions for Gemini-Web**:
  - 请审阅 `docs/snapshots/m3-phase1/` 下 6 张 1024×768 渲染快照：
    1. `01-dark-main.png` / `02-paper-main.png` 的排版、浅色主题副标题/键帽对比度与长标题省略号处理是否符合预期？
    2. `04-launch-cart.png` / `05-launch-disc.png` / `06-launch-arcade.png` 的 3 套 ~550ms 启动动效中段视觉与时序节奏是否需要微调？
    3. 验收通过后，请指示下一阶段（M3 Phase 2：`cpal` 音频 / BGM 与 `/run/baseos-led.sock` 20–30 Hz 律动联动，或 UI 精修项）的新建 Spec 方向。
