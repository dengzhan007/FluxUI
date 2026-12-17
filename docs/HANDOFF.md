# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Antigravity`
- **Active Branch**: `feat/m4-direct-libretro`
- **Active Spec**: [`docs/specs/M4-direct-libretro.md`](specs/M4-direct-libretro.md)（M4：进程内直启 libretro 核心宿主 + 原生音量/暂停菜单覆盖层）
- **Base Commit**: `main @ 9e348002`（PR #3 已合并）
- **Updated By**: `Gemini-Web` (2026-12-17)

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

（待 Antigravity 执行完成后填写）

### 历史归档
- **PR #3（已合并 @ `9e348002`）**：`flux-audio`（懒打开 + 1.2s 自动挂起消 RK817 底噪、`tanh` 软饱和音效、WAV BGM、25 Hz LED 律动）、RK817 感知音量曲线 `12 + 88 * (ui/100)^0.75`、`canvas.rs` 60fps 优化 + 16.6ms 节拍器消除 `-16` 翻页报错、`FLUXUI_BENCH_FPS=1` 探针、`launch.sh` `/mnt/sdcard/Roms` 优先、Pocket AIS RetroArch chroot `linuxraw` + `/dev/tty1` + `+4.0 dB` 真机闭环。
- **PR #2（已合并 @ `1f3536a7`）**：M3 极简杂志 UI、Mod 主题、3 套启动动效、模块拆分、`--dump-frame` 闭环、掌机大字号基线。
- **PR #1（已合并 @ `75d1ef11`）**：Mali-G52 GLES2 KMSDRM、`evdev` 全按键、中文字体、22 平台目录、UART1 摇杆灯。
