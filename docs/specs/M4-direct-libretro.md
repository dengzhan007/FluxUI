# M4 规格：进程内直启 libretro 核心宿主 (`crates/flux-libretro`)

## 1. 背景与真机前提（已实测）

- **宿主机 glibc**：Pocket AIS BaseOS 为 **Ubuntu GLIBC 2.39**（`/usr/lib/aarch64-linux-gnu/libc.so.6`）。
- **核心依赖**：eMMC 内的 `/run/emmc-sys/usr/lib/libretro/mgba_libretro.so` 仅依赖 `libc.so.6` 与 `libm.so.6`，最高符号版本 `GLIBC_2.38`。
- **结论**：宿主机可直接进程内 `libloading::Library::new()` 加载 libretro 核心 `.so`，**无需 chroot、无需 RetroArch、无需释放/重连 KMSDRM 或 ALSA**。
- **兼容性目标**：升级 eMMC 镜像或在 `AISOS` / `AisRock` 双系统间切换时，无需重新适配前端代码。

## 2. 三级策略与零成本跨系统解耦

在加载核心时严格按以下顺序执行：

1. **优先 TF 卡独立核心**：`/mnt/sdcard/Cores/<core>.so`（允许用户自带特定版本核心，彻底脱离 eMMC 系统）。
2. **多路径自动探测 eMMC 核心**：
   - `/run/emmc-sys/usr/lib/libretro/<core>.so`
   - `/run/emmc-sys/usr/lib64/libretro/<core>.so`
   - `/usr/lib/libretro/<core>.so`
   - `/usr/lib/aarch64-linux-gnu/libretro/<core>.so`
   - 若以上均未找到且 `/usr/sbin/baseos-emmc-bridge` 存在，可先触发一次轻量的 eMMC 只读挂载检查，再重新探测一次。
3. **自动无缝回退 RetroArch**：
   - 若找不到 `.so`、`dlopen` 报错（如未来镜像升级到 GLIBC 2.40+ 或核心缺依赖库）、核心请求 `RETRO_ENVIRONMENT_SET_HW_RENDER`（3D 硬件上下文，首期暂不托管）、或 `retro_load_game` 返回 `false`，**自动回退到 PR #3 已验证的 `execute_launch_plan` RetroArch 启动路径**，绝不黑屏或卡死。

## 3. 新建 `crates/flux-libretro`（零 C 头文件）

在根 `Cargo.toml` 的 `workspace.members` 中加入 `crates/flux-libretro`，仅依赖 `libloading`（已在 workspace 中）和标准库：

- `src/ffi.rs`：最小可用 libretro C ABI 类型与常量（`retro_game_info`、`retro_system_info`、`retro_system_av_info`、`retro_game_geometry`、`retro_system_timing`、`RETRO_PIXEL_FORMAT_{0RGB1555, XRGB8888, RGB565}`、`RETRO_DEVICE_JOYPAD`、`RETRO_DEVICE_ID_JOYPAD_*`、`RETRO_MEMORY_SAVE_RAM`、`RETRO_ENVIRONMENT_*` 常用项）。
- `src/core.rs`：`LibretroCore` 封装：
  - `resolve_core_path(core_name: &str) -> Option<PathBuf>`（实现第 2 节多路径探测）
  - `load(core_path: &Path, rom_path: &Path, system_dir: &Path, save_dir: &Path) -> Result<Self, LoadError>`
  - 处理核心回调：`environment`、`video_refresh`、`audio_sample`、`audio_sample_batch`、`input_poll`、`input_state`
  - **关键环境变量**：`SET_PIXEL_FORMAT`、`GET_SYSTEM_DIRECTORY`（指向 `/mnt/sdcard/Bios`）、`GET_SAVE_DIRECTORY`（指向 `/mnt/sdcard/Saves/<platform>`）、`GET_CAN_DUPE`、`SET_HW_RENDER`（返回 `false` 并在 `load` 后触发回退判断或拒绝托管）、`GET_VARIABLE`（默认安全空实现）、`GET_LOG_INTERFACE`（可选忽略或转 `eprintln!`）。
  - `run_frame(&mut self, input: &JoypadState)`：执行一帧 `retro_run()`。
  - `save_sram(&self, path: &Path)` / `load_sram(&mut self, path: &Path)`：读写 `RETRO_MEMORY_SAVE_RAM`。
  - `serialize(&self) -> Option<Vec<u8>>` / `unserialize(&mut self, data: &[u8]) -> bool`：即时存档/读档。
  - `Drop` 严格按 `retro_unload_game()` → `retro_deinit()` 顺序释放，然后 drop `Library`。
- `src/video.rs`：将 `RGB565` / `XRGB8888` / `0RGB1555` 源帧缩放 blit 到现有 `1024×768 ARGB8888` `Canvas`（支持 `AspectFit` / `Integer` / `Full` 三档比例，最近邻采样保证像素锐利且在 RK3562 上 `< 2ms/frame`）。
- `src/audio.rs`：简单线性重采样器，将核心 `sample_rate`（如 GBA 32768 Hz / SNES 32040 Hz）立体声 `i16` PCM 转为 `44100 Hz` 立体声，直接送入 `flux-audio`（与 UI 音效共用同一套 ALSA/SDL2 队列和 RK817 音量曲线，**彻底统一响度**）。

## 4. `crates/flux-app` 接入与原生覆盖层

1. **游戏运行循环（`ui/ingame.rs`）**：
   - 在 `InputAction::Confirm` 启动游戏时，若 `platform.runner == RunnerKind::Retroarch`，先尝试 `LibretroCore` 进程内直启；成功则直接进入 `run_ingame_loop(&mut sdl, &mut canvas, &mut audio, &mut state, &mut core)`，**不释放 `sdl` / `audio`**。
   - 失败则打一行日志并无缝回退现有 RetroArch 流程。
2. **手柄映射**：
   - 复用现有 `evdev` 轮询，按 `rk3562-joystick` 映射 `RETRO_DEVICE_JOYPAD` 全按键与左摇杆（阈值死区 8000）。
   - 热键：`SELECT + START` 保存 `.srm` 并退出回列表；`SELECT + X` 打开/关闭原生暂停菜单；`SELECT + R1` 快速存档；`SELECT + L1` 快速读档。
3. **原生杂志风叠加层（零闪屏、零抢屏）**：
   - **音量条 OSD**：游戏内按机身 `Vol+` / `Vol-` 直接调用 `state.adjust_volume(±5)`，复用 `render_volume_osd` 绘制在游戏画面顶部，1.5s 自动消失。
   - **`SELECT + X` 暂停菜单**：半透明暗遮罩 + 简洁杂志风卡片，包含：
     1. 继续游戏
     2. 即时存档（槽位 0）
     3. 即时读档（槽位 0）
     4. 画面比例（保持比例 / 整数缩放 / 满屏）
     5. 系统音量（`←/→` 实时调整）
     6. 退出回游戏列表（自动落盘 `.srm`）
4. **存档与 BIOS 路径（跨系统固定在 TF 卡）**：
   - BIOS：`/mnt/sdcard/Bios`
   - 电池存档：`/mnt/sdcard/Saves/<platform_id>/<rom_stem>.srm`
   - 即时存档：`/mnt/sdcard/Saves/<platform_id>/<rom_stem>.state0`
5. **帧节拍**：沿用 PR #3 已验证的 `16.6ms` 节拍器（严格规避 RK3562 KMSDRM `-16` pageflip 报错），若核心 `fps` 非 60Hz（如 GBA 59.7275Hz），按 `1_000_000 / fps` 动态对齐。

## 5. 单元测试与真机验收标准

- **主机端 CI 单测**：
  - `resolve_core_path` 多路径优先级单元测试（TF 卡 > eMMC > `None`）。
  - `RGB565` / `XRGB8888` / `0RGB1555` → `ARGB8888` 像素转换与 `AspectFit` / `Integer` / `Full` 缩放单元测试。
  - `i16` 立体声线性重采样单元测试（如 `32768 Hz → 44100 Hz` 长度与幅值边界）。
  - `cargo test --workspace` 全绿且零警告。
  - `cargo check --workspace --target aarch64-unknown-linux-gnu` 通过且零警告。
- **Pocket AIS 真机验收（GBA `/mnt/sdcard/Roms/GBA/釉色最终完美汉化版.gba`）**：
  - 按 A 秒进游戏，无黑屏、无诊断页闪屏、无进程切换抖动。
  - 画面 60fps 流畅、声音清晰且与 UI 音效响度一致、无爆音或断音。
  - 游戏内按机身音量键实时弹出 FluxUI 顶部音量条 OSD，且音量同步回主界面。
  - `SELECT + X` 弹出原生暂停菜单，即时存/读档正常、画面比例切换即时生效。
  - `SELECT + START` 退出回 FluxUI，`.srm` 成功写入 `/mnt/sdcard/Saves/gba/`，无 `Could not queue pageflip: -16` 报错。
  - 手动模拟核心缺失时，自动无缝回退到 RetroArch 正常游玩。

## 6. 交接约束（遵守 `AGENTS.md`）

- 禁止直接 push `main`，禁止写入内部 eMMC `/dev/mmcblk0`。
- 无需运行 `--dump-frame` PNG 快照，也不要用 `read_file` 读取任何 PNG 图片（省 Token）。
- 完成后更新 `docs/HANDOFF.md` 报告并将 `Current Owner` 切回 `Gemini-Web`。
