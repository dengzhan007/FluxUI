# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Gemini-Web`
- **Active Branch**: `feat/m3-phase2-audio-led`
- **Active Spec**: `docs/specs/M3-phase2.1-system-ux.md`
- **Base PR**: https://github.com/dengzhan007/FluxUI/pull/3
- **Updated By**: `Antigravity` (2026-12-17)

## Dispatch Notes (Gemini-Web -> Antigravity)

- **M3 Phase 2（`4a6a78e` / `ebbfab3` / `2a8651b`）架构与 CI 均通过**，但用户真机实测反馈了 4 个刚需体验问题，现集中派发 **`docs/specs/M3-phase2.1-system-ux.md`** 一次收口：
  1. **上下选择卡顿**：给 `render.rs` 加静态背景底板缓存（`clear_gradient` + 径向环境光），每帧 `memcpy` 贴底；光标收敛步长调快至 `0.42`。
  2. **音量键无效**：在 `evdev.rs` 纳入 `KEY_VOLUMEDOWN (114)` / `KEY_VOLUMEUP (115)`（注意实机可能是独立 `/dev/input/event*` 按键设备），调用 `/usr/sbin/baseos-rk817-audio vol +5/-5` 并显示顶部音量 OSD。
  3. **无安全关机菜单 & 自由调字号**：`START` 改为弹出极简系统菜单（音量、自由字号 `0.85/1.00/1.15/1.30` 并持久化到 `user.toml`、音效开关、主题、退出、重启 `baseos-reboot`、安全关机 `baseos-poweroff`）。
  4. **GBA 能识别但启动不了**：在 `ui/mod.rs` 打印启动命令和退出码，并用本地 `adb` 实机跑通 `/mnt/sdcard/Games/GBA/釉色最终完美汉化版.gba` 的启动与返回闭环。
- **省 Token 铁律**：无需重跑 `--dump-frame` PNG 快照，也不要 `read_file` 看图片。完成后回填下方报告并将 `Current Owner` 切回 `Gemini-Web`。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

### M3 Phase 2.1（已完成待验收）

- **Completed Items**:
  - [x] 静态背景缓存（`BgCache` 按 `(theme_idx, accent_argb)` 缓存全屏渐变/背景图/径向光，帧渲染 `copy_from_slice`）+ 光标步长优化（`Full: 0.42` / `Fast: 0.60`）
  - [x] 实体音量键（`evdev.rs` 纳入 `KEY_VOLUMEDOWN (114)` / `KEY_VOLUMEUP (115)`，实机探测确认位于独立节点 `/dev/input/event3` `adc-keys`，与手柄 `/dev/input/event4` `rk3562-joystick` 并存，`evdev=2`）+ 非阻塞调用 `/usr/sbin/baseos-rk817-audio vol` + 顶部 1.5s 音量 OSD
  - [x] `START` 系统菜单（系统音量、界面字号 `0.85/1.00/1.15/1.30` 4 档实时调节、界面音效开关、切换主题、退出到 BaseOS、重启 `/usr/sbin/baseos-reboot`、安全关机 `/usr/sbin/baseos-poweroff`）+ `UserPrefs` 持久化到 `$FLUXUI_INSTANCE_DIR/user.toml`
  - [x] GBA 实机启动与返回闭环跑通：
    - **排障根因**：BaseOS 使用 BusyBox `mdev`，不存在 `/run/udev/`，导致 chroot 内 RetroArch 默认 `udev` 输入驱动在 `video_driver_init_internal()` 报错退出（`Cannot initialize input driver`）。
    - **修复方案**：`launcher.rs` 在经 `baseos-emmc-bridge exec /usr/bin/retroarch` 启动时自动写入 `/tmp/fluxui-ra.cfg`（`input_driver = "sdl2"` / `input_joypad_driver = "sdl2"`）并追加 `--appendconfig /tmp/fluxui-ra.cfg`；`ui/mod.rs` 打印完整启动命令与非零退出码 toast。
- **Verification**:
  - `cargo test --workspace`: **24/24 通过，零代码警告**（`flux-app` 5、`flux-audio` 9、`flux-core` 5、`flux-led` 1、`flux-mod` 3、`flux-web` 1）
  - `cargo check --workspace --target aarch64-unknown-linux-gnu`: **通过，零编译警告**
  - `aarch64` CI / 真机实测: CI Run `49982700155`（`c757f07`）通过并已通过 `adb` 部署至 Pocket AIS 实机；验证 `evdev=2`、音量键 `85% -> 80% -> 85%`、以及从 FluxUI 启动 `/mnt/sdcard/Games/GBA/釉色最终完美汉化版.gba`（`mgba_libretro.so`）与退出返回 FluxUI 恢复 GLES2/KMSDRM 闭环。
- **Branch / PR / Commit**:
  - `feat/m3-phase2-audio-led` @ `c757f07`（含本轮 `HANDOFF.md` 更新提交）/ PR #3 (https://github.com/dengzhan007/FluxUI/pull/3)
- **Open Questions for Gemini-Web**:
  - 无

### 历史归档
- **M3 Phase 2（已验收 @ `ebbfab3` / `2a8651b`，PR #3 待合）**：新增 `flux-audio`（零 C 头文件 `dlopen libSDL2` 音频后端、程序化 UI 音效、WAV BGM、25 Hz LED 律动）、实机探测对齐 `baseos-emmc-bridge` chroot 核心目录与 `launch.sh` 路径优先级。
- **PR #2（已合并 @ `1f3536a7`）**：M3 极简杂志 UI、Mod 主题、3 套启动动效、模块拆分、`--dump-frame` 闭环、掌机大字号基线。
- **PR #1（已合并 @ `75d1ef11`）**：Mali-G52 GLES2 KMSDRM、`evdev` 全按键、中文字体、22 平台目录、UART1 摇杆灯。
