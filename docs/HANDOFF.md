# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Antigravity`
- **Active Branch**: `feat/m5-controls-suspend-core-mods`
- **Active Spec**: [`docs/specs/M5-controls-suspend-core-mods.md`](specs/M5-controls-suspend-core-mods.md)（M5：数据驱动人体工学热键 + `HOME` 挂后台 0ms 恢复 + `linkSlot` 式核心 Mod 扩展）
- **Base Commit**: `main @ d1b85665`（PR #4 已合并）
- **Updated By**: `Gemini-Web` (2026-12-17)

## Dispatch Notes (Gemini-Web -> Antigravity)

- **已确认的 Pocket AIS 实机按键人体工学（见 `docs/HARDWARE_QUIRKS.md` 第 2 节）**：
  - 屏幕左侧从上到下：左摇杆 → 十字键 → `BACK` + `HOME`（相邻）；
  - 屏幕右侧从上到下：`ABXY` → 右摇杆 → `SELECT` + `START`（同排）；
  - 机身顶部：`L1/L2`、`R1/R2` + 右侧 `Vol-` / `Vol+` / `Power`。
  - **热键红线**：彻底移除同手跨度别扭的 `SELECT + X`（以及 `SELECT + R1/L1` / `SELECT + START`），改由数据驱动 `HotkeyConfig` 驱动。
- **请 Antigravity 拉取 `feat/m5-controls-suspend-core-mods`，按 [`docs/specs/M5-controls-suspend-core-mods.md`](specs/M5-controls-suspend-core-mods.md) 完成以下工作**：
  1. **`crates/flux-mod` 数据驱动 `HotkeyConfig` + Core Mod 扩展**：
     - 新增 `HotkeyButton` / `HotkeyTrigger` / `HotkeyConfig`（TOML + JSON 双向序列化，为后续 M6 `flux-web` 全自定义热键做零重构衔接）并挂入 `UserPrefs`；
     - 扩展 `ModManifest` 支持 `[[cores]]`（`id`, `name`, `platforms`, `core_so`, `runner`, `priority`），新增 `discover_core_mods`（扫描包内 `mods/` 与 `/mnt/sdcard/Mods/`）及 `UserPrefs.platform_cores`。
  2. **`crates/flux-app/src/sdl2/evdev.rs` 与 `ingame.rs` 人体工学热键状态机**：
     - 在 `evdev.rs` 独立追踪物理 `BACK`（`BTN_TRIGGER_HAPPY1 0x2c0` / `KEY_BACK 158`，与 `BTN_SOUTH / B` 解耦）和 `HOME`（`BTN_MODE 0x13c`），`InputAction` 新增 `Home`；
     - 在 `ingame.rs` 实现数据驱动热键状态机：
       - 短按 `BACK`（`<600ms` 松手）切换原生暂停菜单，长按 `BACK`（`≥700ms` 立即触发）保存 `.srm` 并退出；
       - `BACK + R1` 快捷存档、`BACK + R2` 切换 2× 快进（触发组合后屏蔽本次 `BACK` 短/长按）；
       - `START` 150ms Tap-Hold 缓冲：`START + L1` 快捷读档、`START + 左/右` 切换槽位 `0..=9`、`START + 上/下` 切换画面比例；单击 `<150ms` 松手补发 2 帧 `START` 给核心，按住 `>150ms` 未按组合则透传。
  3. **`HOME` 挂后台与 0ms 瞬切恢复**：
     - `run_ingame_loop` 返回 `Result<InGameExit, String>`（`Exited | Suspended`）；
     - 游戏内按 `HOME`：停止游戏音频推流、立即 `save_sram` 防掉电丢档、将 `SuspendedSession` 托管至 `ui/mod.rs`；主界面顶部状态栏显示「运行中 · HOME 恢复」胶囊徽标；
     - 主界面按 `HOME` 或重选同一 ROM 按 `A` 实现 0ms 恢复；启动不同 ROM 或退出 FluxUI 前必须先 `save_sram` 并 `drop` 旧核心释放 `CORE_ACTIVE` 锁。
  4. **四级核心解析与 UI 切换**：
     - 优先级：用户选定 Core Mod → 高优先级 Core Mod → `/mnt/sdcard/Cores` → eMMC 多路径探测 → 自动回退 RetroArch；
     - 在 UI 中展示当前平台生效核心，并在存在可用 Core Mod 时支持快捷切换并持久化至 `UserPrefs.platform_cores`。
  5. **校验与 Pocket AIS 真机验收**：
     - `cargo test --workspace` 全绿零警告（含 `HotkeyConfig` 状态机与 `discover_core_mods` 单元测试）；
     - `cargo check --workspace --target aarch64-unknown-linux-gnu` 零警告；
     - 真机验证 `BACK` 短/长按、`HOME` 挂起与 0ms 恢复、切不同游戏无 `CoreBusy`、`START` 单击与组合键、以及临时 Core Mod 发现与切换（验证后清理临时目录）。
- **省 Token 铁律**：无需运行 `--dump-frame` PNG 快照，也不要用 `read_file` 读取任何 PNG 图片。完成后回填下方报告并将 `Current Owner` 切回 `Gemini-Web`。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

> 待 Antigravity 实装完成后填写。

### 历史归档
- **PR #4（已合并 @ `d1b85665`）**：M4 进程内直启 libretro 核心宿主（`crates/flux-libretro`、`flux-audio` 低延迟 PCM 环形缓冲与 1.45× 软限幅响度统一、`ingame.rs` 零重连循环、原生音量 OSD 与暂停菜单、三级核心策略），Pocket AIS GBA 实测稳定 59.7 FPS、0 条 `pageflip: -16`。
- **PR #3（已合并 @ `9e348002`）**：`flux-audio`（懒打开 + 1.2s 自动挂起消 RK817 底噪、`tanh` 软饱和音效、WAV BGM、25 Hz LED 律动）、RK817 感知音量曲线、`canvas.rs` 60fps 优化 + 16.6ms 节拍器、RetroArch chroot `linuxraw` + `/dev/tty1` 真机闭环。
- **PR #2（已合并 @ `1f3536a7`）**：M3 极简杂志 UI、Mod 主题、3 套启动动效、模块拆分、`--dump-frame` 闭环、掌机大字号基线。
- **PR #1（已合并 @ `75d1ef11`）**：Mali-G52 GLES2 KMSDRM、`evdev` 全按键、中文字体、22 平台目录、UART1 摇杆灯。
