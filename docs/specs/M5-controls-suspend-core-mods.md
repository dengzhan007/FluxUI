# M5 Spec: 实体人体工学热键系统、HOME 挂后台零延迟恢复与 linkSlot 式核心 Mod 扩展

- **Branch**: `feat/m5-controls-suspend-core-mods`
- **Base**: `main @ d1b85665`（PR #4 进程内直启 libretro 核心宿主已合并）
- **Target Device**: AISLPC Pocket AIS（RK3562 / 1024×768 / Mali-G52 / Ubuntu GLIBC 2.39 BaseOS）

## 1. 背景与目标

PR #4 完成了进程内直启 libretro 核心、统一响度音频推流与原生暂停菜单。真机实测暴露了三项体验升级需求：
1. **Pocket AIS 实体按键人体工学**：屏幕左侧从上到下为「左摇杆 → 十字键 → `BACK` + `HOME`（相邻）」，屏幕右侧从上到下为「`ABXY` → 右摇杆 → `SELECT` + `START`（同排）」，顶部为 `L1/L2`、`R1/R2` 以及右侧 `Vol-` / `Vol+` / `Power`。此前 `SELECT + X` 同手上下跨度极大极别扭，且物理 `BACK` / `HOME` 在游戏内无响应。
2. **游戏挂后台与瞬切恢复**：玩家希望按 `HOME` 直接挂起当前游戏回主界面浏览或切主题，再按 `HOME` 0ms 瞬切回游戏，无需重新冷启动。
3. **无编译核心扩展（Core Mod）**：希望通过类似 `linkSlot` 的 Mod 目录规范（`mod.toml` + `*_libretro.so`）随时新增或切换第三方核心（如 `armgba`），且后续可由 M6 `flux-web` 局域网后台统一管理热键与核心。

---

## 2. 模块一：数据驱动热键系统（`HotkeyConfig`）与 `evdev` 独立追踪

### 2.1 数据驱动配置（`crates/flux-mod/src/lib.rs`）
为 M6 `flux-web` 网页端完全自定义热键做好零重构准备，**禁止在 `ingame.rs` 硬编码组合键**。在 `flux-mod` 新增可序列化（TOML + JSON）配置结构并挂入 `UserPrefs`（字段 `#[serde(default)] pub hotkeys: HotkeyConfig`）：

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyButton {
    Back,   // 物理 FN/BACK (BTN_TRIGGER_HAPPY1 0x2c0 / KEY_BACK 158)
    Home,   // 物理 HOME (BTN_MODE 0x13c)
    Start,
    Select,
    A, B, X, Y,
    L1, R1, L2, R2,
    Up, Down, Left, Right,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HotkeyTrigger {
    ShortPress { button: HotkeyButton },
    LongPress { button: HotkeyButton, hold_ms: u64 },
    Combo { modifier: HotkeyButton, key: HotkeyButton },
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    pub back_short_max_ms: u64,   // 默认 600
    pub start_tap_hold_ms: u64,   // 默认 150（START 作为修饰键时的延迟透传窗口）
    pub pause_menu: HotkeyTrigger,
    pub exit_game: HotkeyTrigger,
    pub suspend_home: HotkeyTrigger,
    pub quick_save: HotkeyTrigger,
    pub quick_load: HotkeyTrigger,
    pub slot_prev: HotkeyTrigger,
    pub slot_next: HotkeyTrigger,
    pub aspect_cycle: HotkeyTrigger,
    pub fast_forward: HotkeyTrigger,
}
```

### 2.2 Pocket AIS 默认人体工学映射（彻底移除 `SELECT + X` / `SELECT + R1/L1` / `SELECT + START`）
- `pause_menu`: `ShortPress { button: Back }`（按住 `< 600ms` 松手打开/关闭原生暂停菜单；菜单内按 `BACK` 或 `B` 均关闭菜单继续）
- `exit_game`: `LongPress { button: Back, hold_ms: 700 }`（按住达到 `700ms` 立即音效反馈、自动保存 `.srm` 并退出，无需等松手）
- `suspend_home`: `ShortPress { button: Home }`（挂起当前游戏回主界面；主界面按 `HOME` 0ms 恢复）
- `quick_save`: `Combo { modifier: Back, key: R1 }`（左手拇指 `BACK` + 右手食指 `R1`）
- `fast_forward`: `Combo { modifier: Back, key: R2 }`（切换 2× 快进，状态提示 Toast）
- `quick_load`: `Combo { modifier: Start, key: L1 }`（右手拇指 `START` + 左手食指 `L1`）
- `slot_prev` / `slot_next`: `Combo { modifier: Start, key: Left / Right }`（切换存档槽位 `0..=9`，同步用于暂停菜单与快捷存读档，文件路径 `<stem>.state<slot>`）
- `aspect_cycle`: `Combo { modifier: Start, key: Up }`（或 `Down`，循环切换等比 / 整数 / 铺满）
- `Vol-` / `Vol+`：硬件音量键保持全局直通 + 原生顶部 OSD。

### 2.3 `evdev.rs` 与 `SdlVideo` 键码解耦
- **禁止破坏现有 64 位 `ioctl` 常量与 `EVIOCGABS` 摇杆归一化逻辑**。
- 在 `HeldButtons` 与对外输入状态中独立追踪：
  - `back: bool`（仅对应物理 `BTN_TRIGGER_HAPPY1 (0x2c0)` 与 `KEY_BACK (158)`，**不再与面键 `BTN_SOUTH / B` 混淆**）
  - `home: bool`（对应 `BTN_MODE (0x13c)`）
- `InputAction` 新增 `InputAction::Home`（主界面按下 `BTN_MODE` 触发），菜单/列表中 `BTN_TRIGGER_HAPPY1 | KEY_BACK` 仍可产生 `InputAction::Back` 以兼容返回操作。
- `SdlVideo::poll_ingame()` 额外返回物理系统键实时按住状态（如 `SystemButtons { back: bool, home: bool }`），供 `ingame.rs` 热键状态机精确计时。

### 2.4 状态机细节（防误触与 `START` Tap-Hold 缓冲）
- **`BACK` 组合屏蔽**：按住 `BACK` 期间一旦触发任意 `Combo { modifier: Back, .. }`，标记 `back_combo_consumed = true`，本次按下不再触发 `LongPress` 退出，松手也不触发 `ShortPress` 菜单。
- **`START` Tap-Hold 缓冲（`start_tap_hold_ms = 150ms`）**：
  - 当配置中存在以 `Start` 为 `modifier` 的有效 `Combo` 时：按下 `START` 先进入 `Pending(t0)` 阶段，暂不将 `joy.start = true` 送入核心；
  - 若在 `Pending` 阶段触发了任意 `Start + key` 组合，标记 `Consumed`，整次按住期间屏蔽 `joy.start`（及对应触发键），游戏完全无感；
  - 若在 `< 150ms` 内松手且未触发组合，则向核心补发 `2` 帧（~33ms）的 `joy.start = true` 脉冲，确保游戏正常响应单击 `START`；
  - 若按住超过 `150ms` 仍未按组合键，则切换为 `Passthrough` 透传 `joy.start = true` 给核心。
  - 若用户将来在 Web 端清空所有 `Start` 修饰键组合，Tap-Hold 自动旁路，实现 0ms 零延迟透传。

---

## 3. 模块二：`HOME` 挂后台与 0ms 零延迟恢复

### 3.1 会话托管模型（`crates/flux-app/src/ui/ingame.rs` & `ui/mod.rs`）
- `run_ingame_loop` 返回值升级为 `Result<InGameExit, String>`：
  ```rust
  pub enum InGameExit {
      Exited,
      Suspended,
  }
  ```
- 新增 `SuspendedSession`（持于 `ui/mod.rs` 主循环，避免将非 `Send`/大对象塞进 `AppState`）：
  ```rust
  pub struct SuspendedSession {
      pub platform: PlatformDef,
      pub game: GameEntry,
      pub core: LibretroCore,
      pub aspect_mode: AspectMode,
      pub save_slot: u8,
      pub fast_forward: bool,
  }
  ```
- 在 `AppState` 中仅记录轻量展示元信息 `pub suspended_game: Option<SuspendedGameBadge>`（`platform_id`, `game_title`, `rom_path`），供 `render.rs` 在顶部状态栏绘制精致的杂志风胶囊徽标（例如：`● 运行中: 釉色最终完美汉化版 · HOME 恢复`）。

### 3.2 生命周期与 `CORE_ACTIVE` 单实例安全契约
- **按 `HOME` 挂起时**：
  1. `audio.clear_game_stream()` + `audio.end_game_stream()`（立即释放游戏音频推流，恢复 UI 音效与 BGM/空闲挂起）；
  2. 立刻执行一次 `core.save_sram(&sram_path)`（防止挂起期间断电/强退丢档）；
  3. 不调用 `drop(core)`，返回 `Ok(InGameExit::Suspended)`，由 `ui/mod.rs` 存入 `suspended_session`，刷新 `dirty_frames = 2` 并恢复平台 LED。
- **恢复路径（0ms 瞬切）**：
  - 主界面按下 `InputAction::Home`，或在主界面重新选中同一款游戏（`rom_path` 相同）按 `A`：直接跳入 `run_ingame_loop`，复用内存中的 `LibretroCore`、`aspect_mode`、`save_slot` 与 `fast_forward`，零重加载、零闪烁。
- **切换其他游戏或退出 FluxUI**：
  - 启动**不同 ROM**（无论是直启核心还是回退 RetroArch/独立模拟器）前，或退出 FluxUI 前：**必须先 `save_sram` 并 `drop(suspended_session)`**，保证 `CORE_ACTIVE` 原子锁释放、旧核心完整 `retro_unload_game` → `retro_deinit` → `dlclose`，再启动新游戏。
- **暂停菜单更新**：
  - 保留并扩展槽位显示（当前槽位 `0..9` 即时存档/读档），新增「挂起回主界面（HOME）」选项，底部快捷键提示同步更新为 `BACK 菜单 / 长按退出 · HOME 挂起`。

---

## 4. 模块三：`linkSlot` 式核心 Mod 扩展（支持 `armgba` 等第三方核心）

### 4.1 目录与 `mod.toml` 声明规范（`crates/flux-mod/src/lib.rs`）
沿用现有 `mods/<mod_id>/mod.toml` 体系，支持扫描两个根目录（按优先级排序）：
1. `$FLUXUI_MODS_DIR`（若设置）或前端包同级 `mods/`（如 `/mnt/sdcard/Frontends/fluxui/mods/`）；
2. `/mnt/sdcard/Mods/`（与 TF 卡用户资源目录解耦，升级 FluxUI 或切换 eMMC 系统不丢失）。

扩展 `ModManifest`（向后兼容旧主题 Mod，全部新增字段 `#[serde(default)]`）：
```toml
id = "core-armgba"
name = "armGBA Core Mod"
version = "1.0.0"
enabled = true

[[cores]]
id = "armgba"                           # 核心唯一标识
name = "armGBA"                         # UI 展示名
platforms = ["gba"]                     # 支持的平台 id 列表
core_so = "cores/armgba_libretro.so"    # 相对 mod 目录路径，或绝对路径
runner = "direct"                       # "direct"（默认，优先进程内直启）| "retroarch"
priority = 100                          # 同平台多核心默认优先级（数值越大越优先）
```

在 `flux-mod` 新增：
- `CoreModEntry`、`CoreRunnerPreference`（`Direct` / `Retroarch`）、`DiscoveredCoreMod`（含解析后的绝对 `so_path: PathBuf`、`mod_id`、`mod_root`）
- `discover_core_mods(mods_roots: &[PathBuf]) -> Vec<DiscoveredCoreMod>`：仅收集 `enabled == true` 且 `so_path.is_file()` 的有效核心，按 `priority` 降序 + `id` 升序排列。
- `UserPrefs` 新增 `#[serde(default)] pub platform_cores: BTreeMap<String, String>`（记录每个 `platform_id` 用户选定的核心 `id`，如 `"gba" => "armgba"` 或 `"default"`）。

### 4.2 四级核心解析与 UI 切换
- **4 级核心优先级**：
  1. **用户选定的 Core Mod**（`UserPrefs.platform_cores[platform.id]` 匹配到的 `DiscoveredCoreMod`）；
  2. **高优先级 Core Mod**（若该平台存在 `priority > 0` 的已启用 Core Mod 且用户未显式锁定默认核心）；
  3. **TF 卡通用核心目录**（`/mnt/sdcard/Cores/<platform.core>`）；
  4. **eMMC 多路径探测 + 按需只读 `baseos-emmc-bridge mount`** → 失败则回退 RetroArch。
  - 若选定的 Core Mod 指定 `runner = "retroarch"`，或直启 `dlopen`/符号/`HW_RENDER` 失败，记录清晰日志并自动回退。
- **UI 核心切换与展示**：
  - 在游戏列表 / 平台设置或信息栏中展示当前平台生效的核心名（如 `GBA · mgba` 或 `GBA · armGBA (Mod)`）；
  - 当当前平台存在 `≥ 1` 个可用 Core Mod 时，支持在平台设置/快捷键面板中一键循环切换该平台的核心（默认核心 ↔ 各 Core Mod）并持久化至 `UserPrefs`。

---

## 5. 验收与测试要求

1. **单元测试（`cargo test --workspace` 全绿零警告）**：
   - `flux-mod`：`HotkeyConfig` 默认值与 TOML/JSON 往返序列化；`ModManifest` 含 `[[cores]]` 的解析与 `discover_core_mods` 优先级排序；`UserPrefs.platform_cores` 持久化。
   - `flux-app`：`HotkeyConfig` 状态机单元测试（`BACK` 短按/长按、`BACK+R1` 抑制短长按、`START` Tap-Hold `<150ms` 补发脉冲、`START+L1` 消费屏蔽 `START`、`START` 长按透传）。
2. **交叉编译**：`cargo check --workspace --target aarch64-unknown-linux-gnu` 零警告。
3. **Pocket AIS 真机闭环**：
   - 游戏内短按物理 `BACK` 秒开/关暂停菜单；长按 `BACK`（≥700ms）自动存 `.srm` 退出；
   - 游戏内按 `HOME` 瞬回主界面且顶部显示「运行中」徽标，主界面按 `HOME` 0ms 恢复原画面与声音；切另一款游戏时旧游戏 `.srm` 落盘且无 `CoreBusy` 报错；
   - `BACK + R1` 快捷存档、`START + 左/右` 切换槽位、`START + L1` 读档、`BACK + R2` 2× 快进均生效，单击 `START` 仍正常触发游戏内暂停；
   - 构造测试 Core Mod 目录（`mods/test-gba-mod/mod.toml`）验证可被发现、切换并优先于默认路径加载（测试后清理临时目录）。
