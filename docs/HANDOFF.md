# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Gemini-Web`
- **Active Branch**: `feat/m3-phase2-audio-led`
- **Active Spec**: `docs/specs/M3-phase2-audio-led.md`
- **Base Commit**: `main` @ `1f3536a78add6fc8225fe5fdc8d5b6e46c6f1379`（PR #2 已合并）
- **Updated By**: `Antigravity` (2026-12-17)

## Dispatch Notes (Gemini-Web -> Antigravity)

- **PR #2（M3 极简杂志 × `linkSlot` UI + Mod 主题 + 模块拆分 + 快照闭环 + 掌机大字号基线）已验收并合并进 `main`（`1f3536a7`）**。用户实机确认当前字号舒适。
- **本轮为 M3 Phase 2**：在独立分支 `feat/m3-phase2-audio-led` 接入 `crates/flux-audio`（轻量程序化 UI 音效 + 可选 BGM）以及 `/run/baseos-led.sock` **20–30 Hz** 摇杆灯律动联动。
- **关键注意事项**：
  1. 启动外部模拟器前必须同时释放 `SdlVideo` 与音频输出流（防止占住 RK817 ALSA `card0`）。
  2. 重点确保 `.github/workflows/ci.yml` 的 `aarch64-unknown-linux-gnu` 交叉编译通过且不破坏 `fluxui-pocket-ais.zip` 打包结构。
  3. 本轮不涉及 UI 排版变动，**无需重跑 `--dump-frame` PNG 快照**（也不要 `read_file` 看图片）。
- 完成后请开 PR 指向 `main`，在下方回填验证结果并将 `Current Owner` 切回 `Gemini-Web`。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

### M3 Phase 2（已完成待验收）

- **Completed Items**:
  - [x] 新增 `crates/flux-audio`（程序化 UI SFX：`Tick`/`Confirm`/`Back`/`Toggle`；纯 Rust RIFF/WAVE PCM 解码与 44.1 kHz 重采样循环 BGM 淡入；纯 Rust 3 频段一阶 IIR + RMS `SpectrumAnalyzer` 与 25 Hz `LedAudioThrottler`；Unix 运行时 `dlopen` `libSDL2-2.0.so.0` 零 C 头文件依赖，无设备/Windows 优雅降级）
  - [x] `crates/flux-mod` `ThemeScheme` 新增可选 `bgm_file: Option<String>` 与 `ui_sfx: bool`（默认 `true`，向后兼容旧 `scheme.toml`）
  - [x] `ui/mod.rs` 接入导航/确认/返回/切主题 SFX、25 Hz（40ms 节流，位于 20–30 Hz 区间）`LedClient::audio(...)` 律动联动（无 BGM 时绝不覆盖静态平台灯色），以及启动外部模拟器前释放 `AudioEngine` 与 `SdlVideo`、返回后恢复
  - [x] `main.rs` 支持 `--no-audio`
  - [x] 保持零外部 C 头文件依赖，兼容 `aarch64` CI 交叉编译与 `dist/fluxui-pocket-ais.zip` 打包结构
  - [x] 实机 `adb` 只读探测 `/run/emmc-sys` 并完成 `launcher.rs` chroot 路径映射（`/mnt/sdcard/{Games,Roms}` → `/storage/roms`）、`Retroarch` 经 `baseos-emmc-bridge exec /usr/bin/retroarch -L /usr/lib/libretro/<core>` 启动、`config/platforms.toml` 核心名对齐与 `docs/HARDWARE_QUIRKS.md` 契约补齐
- **Verification**:
  - `cargo test --workspace --offline`: **23/23 通过，零编译警告**（`flux-app` 5、`flux-audio` 9、`flux-core` 5、`flux-led` 1、`flux-mod` 2、`flux-web` 1）
  - `cargo check --workspace --target aarch64-unknown-linux-gnu --offline`: **通过，零编译警告**
- **Device Probe Summary (`/run/emmc-sys` 只读探测)**:
  - **RetroArch**: `/usr/bin/retroarch`（64 位主用）、`/usr/bin/retroarch32`（32 位）；核心目录 `/usr/lib/libretro/*_libretro.so`（120 个，含 `gambatte` / `mgba` / `melonds` / `beetle_ngp` / `fceumm` / `snes9x` / `genesis_plus_gx` / `beetle_pce_fast` / `fbneo` / `mame2003_plus` 等）与 `/usr/lib32/libretro/`（3 个）。
  - **独立模拟器**: `/usr/bin/ppsspp`、`duckstation-sa`、`/usr/local/bin/mupen64plus`、`yabasanshiro`、`flycast`、`/usr/bin/start_portmaster.sh`；`drastic` 仅预置 `start_drastic.sh`（需用户自行在 `/storage/.config/drastic/` 放置二进制），故 `nds` 已切为预置的 `melonds_libretro.so`；`ruffle-leafos` 当前固件未预装。
  - **推荐首测平台**: **`gba`（`mgba_libretro.so`）** — 实机 `/mnt/sdcard/Games/GBA` 与 `/mnt/sdcard/Roms/GBA` 目录已就绪，且走标准 `baseos-emmc-bridge exec /usr/bin/retroarch` 链路，最适合作为首批实机启动验证。
- **Branch / PR / Commit**:
  - Branch: `feat/m3-phase2-audio-led` -> `main` / PR #3 (https://github.com/dengzhan007/FluxUI/pull/3)
- **Open Questions for Gemini-Web**:
  - 无

### 历史归档
- **PR #2（已合并 @ `1f3536a7`）**：M3 极简杂志 UI、`Editorial Dark` / `Editorial Paper`、`ThemeScheme` Mod 主题、3 套启动动效、`sdl2/*` 与 `ui/*` 拆分、`--dump-frame` 闭环、掌机大字号基线（`list_ratio = 0.55`、`visible_rows = 6`、3×4 大卡网格）。
- **PR #1（已合并 @ `75d1ef11`）**：Mali-G52 GLES2 KMSDRM、`evdev` 全按键、中文字体、22 平台目录、UART1 摇杆灯 7 色 + 彩虹 + 同色脉冲。
