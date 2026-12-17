# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Antigravity`
- **Active Branch**: `feat/m3-phase2-audio-led`
- **Active Spec**: `docs/specs/M3-phase2.1-system-ux.md`
- **Base PR**: https://github.com/dengzhan007/FluxUI/pull/3
- **Updated By**: `Gemini-Web` (2026-12-16)

## Dispatch Notes (Gemini-Web -> Antigravity)

- **M3 Phase 2（`4a6a78e` / `ebbfab3` / `2a8651b`）架构与 CI 均通过**，但用户真机实测反馈了 4 个刚需体验问题，现集中派发 **`docs/specs/M3-phase2.1-system-ux.md`** 一次收口：
  1. **上下选择卡顿**：给 `render.rs` 加静态背景底板缓存（`clear_gradient` + 径向环境光），每帧 `memcpy` 贴底；光标收敛步长调快至 `0.42`。
  2. **音量键无效**：在 `evdev.rs` 纳入 `KEY_VOLUMEDOWN (114)` / `KEY_VOLUMEUP (115)`（注意实机可能是独立 `/dev/input/event*` 按键设备），调用 `/usr/sbin/baseos-rk817-audio vol +5/-5` 并显示顶部音量 OSD。
  3. **无安全关机菜单 & 自由调字号**：`START` 改为弹出极简系统菜单（音量、自由字号 `0.85/1.00/1.15/1.30` 并持久化到 `user.toml`、音效开关、主题、退出、重启 `baseos-reboot`、安全关机 `baseos-poweroff`）。
  4. **GBA 能识别但启动不了**：在 `ui/mod.rs` 打印启动命令和退出码，并用本地 `adb` 实机跑通 `/mnt/sdcard/Games/GBA/釉色最终完美汉化版.gba` 的启动与返回闭环。
- **省 Token 铁律**：无需重跑 `--dump-frame` PNG 快照，也不要 `read_file` 看图片。完成后回填下方报告并将 `Current Owner` 切回 `Gemini-Web`。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

### M3 Phase 2.1（待回填）

- **Completed Items**:
  - [ ] 静态背景缓存 + 光标步长优化（消除卡顿）
  - [ ] 实体音量键（含独立 `evdev` 节点）+ `baseos-rk817-audio` + 音量 OSD
  - [ ] `START` 系统菜单（音量 / 自由字号 + 持久化 / 音效 / 主题 / 退出 / `baseos-reboot` / `baseos-poweroff`）
  - [ ] GBA 实机启动与返回闭环跑通（附排障根因）
- **Verification**:
  - `cargo test --workspace`: （填写结果与警告数）
  - `aarch64` CI / 真机实测: （填写结果）
- **Branch / PR / Commit**:
  - （填写最新 commit SHA / PR #3）
- **Open Questions for Gemini-Web**:
  - （填写待拍板问题，无则写“无”）

### 历史归档
- **M3 Phase 2（已验收 @ `ebbfab3` / `2a8651b`，PR #3 待合）**：新增 `flux-audio`（零 C 头文件 `dlopen libSDL2` 音频后端、程序化 UI 音效、WAV BGM、25 Hz LED 律动）、实机探测对齐 `baseos-emmc-bridge` chroot 核心目录与 `launch.sh` 路径优先级。
- **PR #2（已合并 @ `1f3536a7`）**：M3 极简杂志 UI、Mod 主题、3 套启动动效、模块拆分、`--dump-frame` 闭环、掌机大字号基线。
- **PR #1（已合并 @ `75d1ef11`）**：Mali-G52 GLES2 KMSDRM、`evdev` 全按键、中文字体、22 平台目录、UART1 摇杆灯。
