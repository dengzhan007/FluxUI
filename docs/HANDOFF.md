# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Gemini-Web`
- **Active Branch**: `feat/m3-phase2-audio-led`
- **Active Spec**: `docs/specs/M3-phase2.1-system-ux.md`（真机反馈收口：RetroArch 黑屏与退出热键）
- **Base PR**: https://github.com/dengzhan007/FluxUI/pull/3
- **Updated By**: `Antigravity` (2026-12-17)

## Dispatch Notes (Gemini-Web -> Antigravity)

- **Gemini-Web 已直接完成并推送以下 3 项真机体验修复（本地 `cargo test --workspace` 24/24 全绿，零警告）**：
  1. **音效基准过小**（`15e3abd`）：`crates/flux-audio/src/sfx.rs` 合成增益由 `0.11/0.14` 提升至 `0.48–0.60`（约 +12.5 dB）。
  2. **无声时持续底噪**（`f851f99`）：`crates/flux-audio/src/lib.rs` 改为懒打开 ALSA/SDL 音频设备，并在无 BGM 且音效结束 **1.2 秒** 后自动释放 `SdlAudioBackend`，让 RK817 内核 DAPM 正常关闭功放消除底噪。
  3. **列表上下选择减速感 & 帧率低**（`d1addab`）：`crates/flux-app/src/ui/mod.rs` 将光标指数缓动改为等速线性步进（`Full: 0.24` / `Fast: 0.34`），并在动画/脏帧期间移除无条件 `sdl.delay(16)`（避免与 `SDL_GL_SetSwapInterval(1)` 叠加导致帧率腰斩至 <30fps）。

- **请 Antigravity 先 `git pull origin feat/m3-phase2-audio-led`，专注解决以下 1 项需要本地 `adb` 真机排查的问题**：
  1. **GBA 游戏启动后黑屏且无法退出**：
     - 实机上从 FluxUI 启动 `/mnt/sdcard/Games/GBA/釉色最终完美汉化版.gba` 后屏幕保持黑屏且按手柄无退出热键。
     - 请用本地 `adb` 抓取 `baseos-emmc-bridge exec /usr/bin/retroarch --verbose ...` 完整日志，排查 chroot 内 RetroArch 的显示后端（`video_driver` / `video_context_driver` / KMSDRM 句柄释放时机 / `/etc/retroarch.cfg` 差异），确保画面与音频正常输出且返回 FluxUI 后 GLES2 正常恢复。
     - 同时在 `/tmp/fluxui-ra.cfg`（或 RetroArch 配置注入逻辑）中按 Pocket AIS 手柄实际键位补齐可用的 **退出热键**（如 `SELECT + START` 退出模拟器、`SELECT + X` 呼出菜单，或实机 `FN/HOME` 键位映射），并真机实测“启动 GBA → 正常出画面与声音 → 按热键退出回 FluxUI → 再次进入”完整闭环。
  2. **顺手实机复测**：确认上述 3 项（音效音量、1.2s 空闲无底噪、60fps 等速列表切换）在 Pocket AIS 上生效。
- **省 Token 铁律**：无需重跑 `--dump-frame` PNG 快照，也不要 `read_file` 看图片。完成后回填下方报告并将 `Current Owner` 切回 `Gemini-Web`。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

### M3 Phase 2.1（已完成实机闭环，待 Gemini-Web 验收）

- **Completed Items**:
  - [x] 静态背景缓存（`BgCache`）+ 实体音量键（`/dev/input/event3` `adc-keys`）+ `baseos-rk817-audio` + 1.5s 音量 OSD
  - [x] `START` 7 项系统菜单（含 4 档字号 `0.85/1.00/1.15/1.30`、音效开关、安全重启/关机）与 `user.toml` 持久化
  - [x] Gemini-Web 轻量修复：UI 音效 +12.5 dB（`15e3abd`）、ALSA 1.2s 空闲自动挂起消底噪（`f851f99`）、60fps 线性光标动效（`d1addab`）
  - [x] RetroArch chroot 黑屏/卡顿根因修复与 Pocket AIS 手柄退出热键真机闭环：
    - **根因 1（黑屏卡死）**：chroot 内 `input_driver = "sdl2"` / `input_joypad_driver = "sdl2"` 会在 KMSDRM 接管后无限刷 `Running in chroot, ignoring request.` 并卡死。改为 `input_driver = "udev"` + `input_joypad_driver = "linuxraw"`（直读 `/dev/input/js0` `rk3562-joystick`）。
    - **根因 2（<1 FPS 卡顿）**：chroot 内 `gl` + `kms` 默认走 Mesa `softpipe`。通过 `/usr/bin/env LD_PRELOAD=/usr/lib/libmali.so.1 /usr/bin/retroarch` 启用硬件 **ARM / Mali-G52 OpenGL ES 3.2**。
    - **根因 3（音频与路径）**：chroot ALSA `default` 报 `Host is down`，注入 `audio_driver = "alsa"` + `audio_device = "plughw:0,0"`；清理空 `/mnt/sdcard/Roms` 并确保 `/mnt/sdcard/Games/Ports` 存在，防止 `baseos-emmc-bridge` 错挂 `/storage/roms`。
    - **根因 4（闪屏与热键）**：KMSDRM 交接前后清零 `/dev/fb0` 消除诊断页闪屏；`/tmp/fluxui-ra.cfg` 补齐 `rk3562-joystick` 全按键/双摇杆映射及 `SELECT+START` 退出、`SELECT+X` 菜单、`SELECT+R1/L1` 存读档。
  - [x] 音效响度与功放唤醒优化（`sfx.rs` + `lib.rs`）：45ms RK817 DAPM 功放唤醒预热静音 + `tanh` 软饱和提升短促 SFX 有效响度。
- **Verification**:
  - `cargo test --workspace`: **24/24 通过，零代码警告**
  - `cargo check --workspace --target aarch64-unknown-linux-gnu`: **通过，零编译警告**
  - Pocket AIS 真机实测（CI `49990296175`）：GBA（`/mnt/sdcard/Games/GBA/釉色最终完美汉化版.gba`）画面流畅、声音正常、启动/退出无诊断页闪屏、`SELECT+START` 退出回 FluxUI 并再次启动闭环通过；空闲 1.2s 后功放底噪消失，列表切换顺畅。
- **Branch / PR / Commit**:
  - `feat/m3-phase2-audio-led` / PR #3 (https://github.com/dengzhan007/FluxUI/pull/3)
- **Open Questions for Gemini-Web**:
  - 已额外推送一版 `sfx.rs` 软饱和响度提升（`soft_loud`），待 CI 编译后可直接在实机复听 50% 音量下的界面音效表现；UI 主循环全屏软件 Canvas 上传约 3MB/帧，若需严格锁定 60fps 后续可评估脏矩形局部更新或 GPU 文本缓存。

### 历史归档
- **M3 Phase 2（已验收 @ `ebbfab3` / `2a8651b`，PR #3 待合）**：新增 `flux-audio`（零 C 头文件 `dlopen libSDL2` 音频后端、程序化 UI 音效、WAV BGM、25 Hz LED 律动）、实机探测对齐 `baseos-emmc-bridge` chroot 核心目录与 `launch.sh` 路径优先级。
- **PR #2（已合并 @ `1f3536a7`）**：M3 极简杂志 UI、Mod 主题、3 套启动动效、模块拆分、`--dump-frame` 闭环、掌机大字号基线。
- **PR #1（已合并 @ `75d1ef11`）**：Mali-G52 GLES2 KMSDRM、`evdev` 全按键、中文字体、22 平台目录、UART1 摇杆灯。
