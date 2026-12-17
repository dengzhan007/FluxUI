# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Gemini-Web`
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

- **完成日期**: 2026-12-17（分支 `feat/m5-controls-suspend-core-mods` @ `5b4a265` + 本次报告提交）
- **改动摘要**:
  1. **`crates/flux-mod` 数据驱动热键与 Core Mod 扩展**（[`crates/flux-mod/src/lib.rs`](../crates/flux-mod/src/lib.rs)）：
     - 新增 `HotkeyButton`、`HotkeyTrigger`（`ShortPress` / `LongPress` / `Combo` / `Disabled`）与 `HotkeyConfig`（默认 `back_short_max_ms = 600`、`start_tap_hold_ms = 150` 及 Pocket AIS 人体工学映射，支持 TOML + JSON 双向序列化），并挂入 `UserPrefs.hotkeys`。
     - 扩展 `ModManifest` 支持 `[[cores]]`（`CoreModEntry`、`CoreRunnerPreference`、`DiscoveredCoreMod`），新增 `default_mods_roots`（`$FLUXUI_MODS_DIR` / 包内 `mods/` 与 `/mnt/sdcard/Mods/`）与 `discover_core_mods`（按 `priority` 降序 + `id` 升序排列），并在 `UserPrefs` 新增 `platform_cores: BTreeMap<String, String>`。
  2. **`evdev.rs` 与 `SdlVideo` 实体按键解耦**（[`crates/flux-app/src/sdl2/evdev.rs`](../crates/flux-app/src/sdl2/evdev.rs)、[`crates/flux-app/src/sdl2/mod.rs`](../crates/flux-app/src/sdl2/mod.rs)）：
     - 保留 64 位 `ioctl` 与 `EVIOCGABS` 摇杆归一化不变量，独立追踪物理 `BACK`（`BTN_TRIGGER_HAPPY1 0x2c0 | KEY_BACK 158`）与 `HOME`（`BTN_MODE 0x13c`），新增 `InputAction::Home` 与 `SystemButtons`，`poll_ingame` 同步返回物理系统键实时按住状态。
  3. **数据驱动热键状态机、`HOME` 挂起 / 0ms 恢复与四级核心切换**（[`crates/flux-app/src/ui/hotkeys.rs`](../crates/flux-app/src/ui/hotkeys.rs)、[`crates/flux-app/src/ui/ingame.rs`](../crates/flux-app/src/ui/ingame.rs)、[`crates/flux-app/src/ui/mod.rs`](../crates/flux-app/src/ui/mod.rs)、[`crates/flux-app/src/ui/state.rs`](../crates/flux-app/src/ui/state.rs)、[`crates/flux-app/src/ui/render.rs`](../crates/flux-app/src/ui/render.rs)）：
     - 实现 `HotkeyStateMachine`：`BACK` 短按切暂停菜单 / 长按 `≥700ms` 立即存 `.srm` 退出、`BACK + R1` 快捷存档、`BACK + R2` 切换 2× 快进（触发组合后屏蔽本次短/长按）；`START` 150ms Tap-Hold 缓冲（`<150ms` 松手补发 2 帧 `START`、`>150ms` 透传、`START + L1` 读档、`START + Left/Right` 切槽位 `0..=9`、`START + Up` 切画面比例）。
     - 实现 `InGameExit::{Exited, Suspended}` 与 `SuspendedSession` 托管：按 `HOME` 立即停流并 `save_sram` 返回主界面，顶部状态栏显示「运行中: ... · HOME」胶囊徽标；主界面按 `HOME` 或重选同一 ROM 按 `A` 0ms 恢复；切不同 ROM 或退出/重启/关机前先 `save_sram` 并 `drop` 旧核心释放 `CORE_ACTIVE`。
     - 实现四级核心解析与 UI 切换：游戏列表副标题显示当前生效核心，系统菜单新增「当前平台核心」支持在默认核心与各 Core Mod 间切换并持久化至 `UserPrefs.platform_cores`。
- **本地与 CI 验证结果**:
  - `cargo test --workspace`：全量 43 项单元测试通过，**零警告**（含 `HotkeyConfig` TOML/JSON 往返、`discover_core_mods` 优先级排序、`HotkeyStateMachine` 5 项状态机单测）。
  - `cargo check --workspace --target aarch64-unknown-linux-gnu`：**零警告**。
  - GitHub Actions CI Run `#50011456290`（`Host Check & Test` + `Build Pocket AIS (aarch64)`）全绿通过，已通过 `tools/adb-update.ps1` 部署至真机（SHA256 `65f7814b...`）。
- **Pocket AIS 真机闭环验收结果**:
  - 通过 `/dev/input/event4` 实机按键注入验证 GBA（`釉色最终完美汉化版.gba` & `重装骑士.gba`）：
    - `BACK + R1` 快捷存档（`state0` 528448 bytes）、`START + Right` 切槽位 1 后 `BACK + R1` 存 `state1`、`START + L1` 读 `state1` 均生效；
    - `HOME` 挂起回主界面（`saved SRAM on suspend` 131072 bytes），主界面按 `HOME` 0ms 恢复同一核心实例；
    - 挂起状态下切不同游戏 `重装骑士.gba`：自动落盘旧游戏 `.srm` 并释放核心，无 `CoreBusy` 报错，长按 `BACK` 自动保存 `.srm` 并退出；
    - 临时构造 `/mnt/sdcard/Mods/test-gba-mod/mod.toml`（`priority = 100`）验证可被发现并优先加载 `test_armgba_libretro.so`，验收后已清理临时目录与测试存档。
- **遗留问题**: 无阻塞项，请 `Gemini-Web` 验收并合并。

### 历史归档
- **PR #4（已合并 @ `d1b85665`）**：M4 进程内直启 libretro 核心宿主（`crates/flux-libretro`、`flux-audio` 低延迟 PCM 环形缓冲与 1.45× 软限幅响度统一、`ingame.rs` 零重连循环、原生音量 OSD 与暂停菜单、三级核心策略），Pocket AIS GBA 实测稳定 59.7 FPS、0 条 `pageflip: -16`。
- **PR #3（已合并 @ `9e348002`）**：`flux-audio`（懒打开 + 1.2s 自动挂起消 RK817 底噪、`tanh` 软饱和音效、WAV BGM、25 Hz LED 律动）、RK817 感知音量曲线、`canvas.rs` 60fps 优化 + 16.6ms 节拍器、RetroArch chroot `linuxraw` + `/dev/tty1` 真机闭环。
- **PR #2（已合并 @ `1f3536a7`）**：M3 极简杂志 UI、Mod 主题、3 套启动动效、模块拆分、`--dump-frame` 闭环、掌机大字号基线。
- **PR #1（已合并 @ `75d1ef11`）**：Mali-G52 GLES2 KMSDRM、`evdev` 全按键、中文字体、22 平台目录、UART1 摇杆灯。
