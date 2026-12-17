# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Gemini-Web`
- **Active Branch**: `feat/m4-direct-libretro`
- **Active Spec**: [`docs/specs/M4-direct-libretro.md`](specs/M4-direct-libretro.md)（M4：进程内直启 libretro 核心宿主 + 原生音量/暂停菜单覆盖层）
- **Base Commit**: `main @ 9e348002`（PR #3 已合并）
- **Updated By**: `Antigravity` (2026-12-17)

## Dispatch Notes (Gemini-Web -> Antigravity)

- **已实测确认的关键前提**：
  - 宿主机 BaseOS 为 **Ubuntu GLIBC 2.39**（`/usr/lib/aarch64-linux-gnu/libc.so.6`）。
  - eMMC `/run/emmc-sys/usr/lib/libretro/mgba_libretro.so` 仅依赖 `libc.so.6` 与 `libm.so.6`（最高符号 `GLIBC_2.38`）。
  - 因此 **进程内 `dlopen` 直启 libretro 核心 100% 成立**，且通过“TF 卡 `/mnt/sdcard/Cores` 优先 → eMMC 多路径探测 → `dlopen`/HW_RENDER 失败自动回退 RetroArch”三级策略，免疫 eMMC 升级与 `AISOS` / `AisRock` 双系统切换。
- **请 Antigravity 拉取 `feat/m4-direct-libretro`，按 [`docs/specs/M4-direct-libretro.md`](specs/M4-direct-libretro.md) 完成以下工作**：
  1. 新建 `crates/flux-libretro`（零 C 头文件，`libloading` 封装 `ffi.rs` / `core.rs` / `video.rs` / `audio.rs`）并接入根 `Cargo.toml`。
  2. 在 `crates/flux-audio` 补充直通 PCM 推流接口（复用现有 SDL2/ALSA 管线与 RK817 音量曲线，**统一游戏与 UI 响度**）。
  3. 在 `crates/flux-app` 新增 `src/ui/ingame.rs` 进程内运行循环：
     - 复用现有 `sdl` / `canvas` / `audio` / `evdev`（**零释放/重连 KMSDRM 与 ALSA**）；
     - 游戏内按 `Vol+`/`Vol-` 弹出 FluxUI 原生顶部音量条 OSD；
     - `SELECT + X` 弹出原生暂停菜单（继续 / 即时存读档 / 画面比例 / 音量 / 退出）；
     - `SELECT + START` 自动保存 `.srm` 并退出回列表；
     - 保留 `dlopen`/HW_RENDER 失败无缝回退 PR #3 RetroArch 路径；
     - 沿用按核心帧率动态对齐的节拍器，避免 RK3562 KMSDRM `-16` (`-EBUSY`) pageflip 报错。
  4. **真机验证（Pocket AIS）**：用 `/mnt/sdcard/Roms/GBA/釉色最终完美汉化版.gba` 完成秒进、60fps 流畅、响度统一、原生音量 OSD、`SELECT+X` 暂停菜单存读档、`.srm` 落盘与 `SELECT+START` 返回全闭环，并验证核心缺失时回退 RetroArch 正常。
  5. **校验**：`cargo test --workspace` 全绿零警告 + `cargo check --workspace --target aarch64-unknown-linux-gnu` 零警告。
- **省 Token 铁律**：无需运行 `--dump-frame` PNG 快照，也不要用 `read_file` 读取任何 PNG 图片。完成后回填下方报告并将 `Current Owner` 切回 `Gemini-Web`。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

### 改动摘要
1. **新建 `crates/flux-libretro`（零 C 头文件、`libloading` 动态加载）并加入根 `Cargo.toml`**：
   - `src/ffi.rs`：最小可用 libretro v1 C ABI 类型、像素格式、Joypad/Analog、SRAM、常用 `RETRO_ENVIRONMENT_*` 常量与符号签名。
   - `src/core.rs`：`resolve_core_path` / `resolve_core_path_in` 实现三级核心策略（`$FLUXUI_CORES_DIR` / `/mnt/sdcard/Cores` 优先 → eMMC 多路径 `/run/emmc-sys/usr/lib/libretro` 等自动探测，未挂载时按需只读触发一次 `baseos-emmc-bridge mount` → `dlopen`/符号/API/HW_RENDER/`retro_load_game` 失败返回 `LoadError`）；`LibretroCore` 封装核心生命周期、`environment`/`video_refresh`/`audio_sample`/`audio_sample_batch`/`input_poll`/`input_state` 回调、`save_sram`/`load_sram`、`serialize`/`unserialize`，并确保 `Drop` 严格按 `retro_unload_game()` → `retro_deinit()` → `dlclose` → 释放 `CallbackContext` 顺序执行。
   - `src/video.rs`：`RGB565` / `XRGB8888` / `0RGB1555` → `ARGB8888` 快速转换与 `AspectFit` / `Integer` / `Full` 最近邻缩放 blit（仅清黑边区域以降低带宽）。
   - `src/audio.rs`：`LinearResampler` 连续相位立体声 `i16` 线性重采样器（支持 GBA `65536 Hz` / `32768 Hz`、SNES `32040 Hz` 等无断音转 `44100 Hz`）。
2. **`crates/flux-audio` 补充直通 PCM 推流**：
   - 在 `MixerState` 新增固定容量无分配立体声环形缓冲区（低延迟上限 ~93ms，溢出自动丢弃最旧帧防滞后）、`1.45×` 软限幅增益（`>0.85` 软膝压缩，统一游戏与 UI SFX 响度且无爆音）、欠载平滑衰减防爆音，以及 `begin_game_stream` / `push_pcm_i16` / `clear_game_stream` / `end_game_stream` 接口；游戏运行期间自动抑制 UI BGM 并暂停空闲挂起，暂停菜单仍可叠加播放 UI 音效。
3. **`crates/flux-app` 进程内运行循环与原生覆盖层**：
   - `src/sdl2/evdev.rs` & `src/sdl2/mod.rs`：保留原有全部 `evdev` 硬件不变量，新增连续按键/十字键/左右摇杆状态跟踪（左摇杆按 `EVIOCGABS` 归一化并以 `8000` 死区映射方向），对外暴露 `SdlVideo::poll_ingame()`；顺手消除 Windows 目标下 `InGameVolumeWatcher::stop` 的 `unused_mut` 警告。
   - `src/ui/render.rs`：将 `render_volume_osd` 开放为 `pub(crate)` 供游戏内复用。
   - `src/ui/ingame.rs` & `src/ui/mod.rs`：对 `RunnerKind::Retroarch` 平台优先尝试 `try_load_direct_core()` 进程内直启，成功后直接复用现有 `sdl` / `canvas` / `audio` / `evdev`（**零释放/重连 KMSDRM 与 ALSA**）；失败则打日志无缝回退 PR #3 RetroArch 路径。支持机身 `Vol+`/`Vol-` 顶部原生音量条 OSD、`SELECT + X` 杂志风暂停菜单（继续 / 槽位 0 即时存读档 / 画面比例实时切换 / 音量 / 退出回列表）、`SELECT + R1/L1` 快捷存读档、`SELECT + START` 自动保存 `.srm` 退出；帧节拍按 `max(1_000_000 / core_fps, 16_600 us)` 动态对齐。

### 本地与 CI 验证结果
- `cargo test --workspace`：**36/36 全绿，零警告**（`flux-app` 8、`flux-audio` 10、`flux-core` 5、`flux-led` 1、`flux-libretro` 8、`flux-mod` 3、`flux-web` 1）。
- `cargo check --workspace --target aarch64-unknown-linux-gnu`：**通过，零警告**。
- GitHub Actions CI（run `50004805983`，commit `26b865c`）：`Host Check & Test` (30s) + `Build Pocket AIS (aarch64)` (32s) 全绿。

### Pocket AIS 真机实测闭环（GBA `/mnt/sdcard/Roms/GBA/釉色最终完美汉化版.gba`）
- **部署校验**：经 `tools/adb-update.ps1 -RunId 50004805983` 推送至 `/mnt/sdcard/Frontends/fluxui`，SHA256 校验通过（`fc5e6d8c...`），零写入 `/dev/mmcblk0`。
- **进程内直启与 60fps 实测（`FLUXUI_BENCH_FPS=1`）**：
  - 自动探测加载 `/run/emmc-sys/usr/lib/libretro/mgba_libretro.so`（`fps=59.7275Hz`, `pace=16743us`, `audio=65536.0Hz`），全程无 KMSDRM/ALSA 重建、无黑屏闪屏。
  - 实测稳定 **`59.7 FPS`**（`core=6.55ms`, `blit=2.37ms`, `present=6.92ms`），`/tmp/fluxui.log` 全程 **0 条 `Could not queue pageflip: -16` 报错**。
  - ALSA `/proc/asound/card0/pcm0p/sub0/status` 实测 `state: RUNNING` 且 `owner_pid` 为 `fluxui` 自身，声音清晰连续、响度与 UI 统一。
- **OSD、暂停菜单、即时存读档与 SRAM 落盘**：
  - 游戏内机身 `Vol+`/`Vol-` 触发 RK817 实时调音与原生顶部 OSD，并同步回主界面状态。
  - `SELECT + R1` / `SELECT + L1` 快捷存读档与 `SELECT + X` 暂停菜单即时存/读档均成功读写 `/mnt/sdcard/Saves/gba/釉色最终完美汉化版.state0`（`528448 bytes`），暂停菜单画面比例与音量项切换正常。
  - `SELECT + START` 与暂停菜单退出均自动落盘 `/mnt/sdcard/Saves/gba/釉色最终完美汉化版.srm`（`131072 bytes`），再次进入自动加载（`loaded SRAM (131072 bytes)`）。
- **三级核心策略实测**：
  - **Tier 1**：将 `mgba_libretro.so` 临时放入 `/mnt/sdcard/Cores/` 后，日志确认优先加载 `/mnt/sdcard/Cores/mgba_libretro.so`。
  - **Tier 2**：移除 TF 卡核心后，自动探测加载 `/run/emmc-sys/usr/lib/libretro/mgba_libretro.so`。
  - **Tier 3**：向 `/mnt/sdcard/Cores/mgba_libretro.so` 写入无效文件模拟 `dlopen` 失败，日志记录 `dlopen failed ... falling back to RetroArch` 并自动拉起 `baseos-emmc-bridge exec ... /usr/bin/retroarch` 正常游玩，退出后无异常返回 FluxUI（测试完毕已清理临时文件）。

### Open Questions
- 无阻塞问题；可进入 PR #4 审阅验收。

### 历史归档
- **PR #3（已合并 @ `9e348002`）**：`flux-audio`（懒打开 + 1.2s 自动挂起消 RK817 底噪、`tanh` 软饱和音效、WAV BGM、25 Hz LED 律动）、RK817 感知音量曲线 `12 + 88 * (ui/100)^0.75`、`canvas.rs` 60fps 优化 + 16.6ms 节拍器消除 `-16` 翻页报错、`FLUXUI_BENCH_FPS=1` 探针、`launch.sh` `/mnt/sdcard/Roms` 优先、Pocket AIS RetroArch chroot `linuxraw` + `/dev/tty1` + `+4.0 dB` 真机闭环。
- **PR #2（已合并 @ `1f3536a7`）**：M3 极简杂志 UI、Mod 主题、3 套启动动效、模块拆分、`--dump-frame` 闭环、掌机大字号基线。
- **PR #1（已合并 @ `75d1ef11`）**：Mali-G52 GLES2 KMSDRM、`evdev` 全按键、中文字体、22 平台目录、UART1 摇杆灯。
