# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Antigravity`
- **Active Branch**: `feat/m9-gpu-accel-system-controls`
- **Active Spec**: [`docs/specs/M9-gpu-accel-system-controls.md`](specs/M9-gpu-accel-system-controls.md)（M9：GLES2 原生小纹理 GPU 满帧加速 + 背光亮度/软休眠 + Wi-Fi/蓝牙 UI + 摇杆灯/十字键防抖 + RK3562 性能模式）
- **Base Commit**: `main @ 1c8bf04f`（PR #1–#9 已全部合并）
- **Updated By**: `Gemini-Web` (2026-12-17)

## Dispatch Notes (Gemini-Web -> Antigravity)

- **请 Antigravity 拉取 `feat/m9-gpu-accel-system-controls`，严格按 [`docs/specs/M9-gpu-accel-system-controls.md`](specs/M9-gpu-accel-system-controls.md) 按优先级完成以下 5 项交付**：
  1. **P0 — GLES2 原生小纹理 + GPU 滤镜直出（`crates/flux-app/src/sdl2/gles2.rs` / `mod.rs` / `ui/ingame.rs`）**：
     - 一次性缓存全部 GLES2 函数指针（`GlFns`）与 `SDL_GL_SwapWindow`，**彻底消除每帧 `dlsym`**；
     - 直启游戏改用独立 `game_tex_id` 直接上传核心原生小帧（如 GBA `240×160` 仅 150 KB），由 Mali-G52 片元着色器硬件完成缩放与 4 档滤镜（`None`/`Scanline`/`LcdGrid`/`SharpBilinear`）；
     - Bezel 边框一次性上传至独立 `bezel_tex_id` 硬件 Alpha 叠加；FPS/Toast/音量/Rewind 仅在有变更时更新轻量 `overlay_tex_id`（FPS 每 250ms 重绘一次），正常游戏帧零 3.15 MB CPU 拷贝；
     - **硬指标**：Pocket AIS 实测 mGBA《釉色》`FLUXUI_BENCH_FPS=1`，`blit + present < 2.0 ms`，有效帧率稳锁 **`59.5–59.7 FPS`**。
  2. **P1 — 屏幕背光亮度与软休眠待机**：
     - 自动探测 `/sys/class/backlight/*`（`5..=100%` 映射，持久化 `UserPrefs.brightness_pct`）；
     - 支持息屏超时（`关闭/1m/3m/5m/10m`）与 `KEY_POWER` 短按软休眠（熄屏 + `led.brightness(0)` + 暂停音频与渲染，不释放 KMSDRM 防黑屏卡死；任意键/电源键瞬醒并吞掉唤醒首键）。
  3. **P2 — Wi-Fi 与蓝牙管理 UI（`ui/network.rs`）**：
     - 后台线程异步扫描与操作（优先 `nmcli` / `bluetoothctl`，绝不阻塞 60 FPS UI 线程），系统设置新增 Wi-Fi / 蓝牙子页，加密新 Wi-Fi 弹出轻量掌机屏幕软键盘（OSK）。
  4. **P3 — 摇杆灯开关/亮度档位 与 分体十字键防抖档位（默认关闭）**：
     - `UserPrefs` 新增 `led_enabled`（默认 `true`）、`led_brightness`（`1..=4`）、`dpad_debounce: DpadDebounceTier`（默认 `Off`，可选 `Light 12ms / Medium 20ms / Strong 30ms`）；
     - 在 `evdev.rs` 仅对十字键接入 `DpadDebounceFilter`（`Off` 档完全直通，零影响功能键）。
  5. **P4 — RK3562 性能模式 + Web 联动 + 真机闭环验收**：
     - `UserPrefs` 新增 `perf_profile: PerfProfile`（`PowerSave / Balanced / Performance`）与 `platform_perf`，操作 `/sys/devices/system/cpu/cpufreq/policy*/scaling_governor`；
     - `flux-web` 增加 `/api/system/hardware` 读写与前端面板热更新；
     - `RUSTFLAGS="-D warnings" cargo test --workspace` 全绿（含 mock sysfs、十字键防抖、nmcli/bluetoothctl 解析、NDC/滤镜单测）与 `aarch64-unknown-linux-gnu` 零警告交叉编译；
     - Pocket AIS 真机验收并贴出 `FLUXUI_BENCH_FPS=1` 实测满帧日志 + 亮度/休眠/摇杆灯/性能档/Wi-Fi 扫描结果，推分支提 PR 并交接回 `Gemini-Web`。
- **省 Token 与硬件红线**：
  - 绝不写入 `/dev/mmcblk0`；保留 KMSDRM 16.6ms 节拍器与 64 位 `evdev ioctl` 不变量；严禁引入 `openssl-sys`；
  - 无需运行 `--dump-frame` PNG 快照，也不要用 `read_file` 读取任何 PNG 图片。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

- *(待 Antigravity 完成后填写改动摘要、单测/CI 结果与真机 `FLUXUI_BENCH_FPS=1` 验收日志)*

### 历史归档
- **PR #9（已合并 @ `1c8bf04f`，CI Run #80 全绿）**：M8 即时存档 `240×180` PNG 缩略图预览、全平台 WebDAV 云存档同步（`crates/flux-cloud` 纯 Rust `ureq`+`rustls`、`PlatformSaveRule`、`.cloud_backup` 防丢档备份、RetroArch chroot 存档统一）、4 档滤镜 / Alpha PNG Bezel / `.cht` 金手指、FPS 浮层与 32 MiB 熔断回溯，以及 `launch.sh` 单实例防重修复双开 `pageflip: -16` 闪屏。
- **PR #8（已合并 @ `d1d19afc`，CI Run #75 全绿）**：M7 收藏夹 / 最近游玩 / 游玩时长统计（`PlayStatsStore` 独立 `play_stats.toml`、`SELECT` 切换收藏与跨平台虚拟视图）、`L2`/`R2`（含霍尔扳机滞后防抖）首字母分组快捷跳转 OSD、多盘游戏选盘启动模态框，以及 Web 端流式 ROM（2GB 零 OOM）与 PNG/JPG 封面拖拽上传/热替换。
- **PR #7（已合并 @ `4d2e5dcc`，CI Run #72 全绿）**：M6 Phase 1 嵌入式局域网 Web 管理台（`tiny_http` `:8080`、零 CDN 单页、`Arc<AtomicU64>` 免重启热重载）、PNG/JPG（`zune-jpeg`）壁纸 Cover 铺满 + 压暗遮罩 + 主色调自动匹配 7 色摇杆灯（`follow_wallpaper` / `follow_platform`），以及零重编平台 Overlay（`platforms.d/*.toml`、`Mods/*/platforms.toml`、`{rom}`/`{chroot_rom}`/`{core}` 参数模板与只读 eMMC 核心探测）。
- **PR #6（已合并 @ `3d1204f7`，CI Run #69 全绿）**：右栏下方独立后台挂起游戏卡片（`64×64` 真实封面缩略图 + 绿色运行圆点 + `HOME 恢复`）与像素裁剪水平跑马灯滚动（`Canvas::draw_text_marquee`，短文本零空转唤醒 CPU）。
- **PR #5（已合并 @ `933b6316`，CI Run #67 全绿）**：M5 数据驱动 `HotkeyConfig`（`HOME` / `SELECT` 共享修饰键 + `SELECT` 150ms Tap-Hold + `START` 0ms 纯游戏透传 + `reset_with_held` 修复 `HOME` 恢复弹回）、`HOME` 内存挂起 / 0ms 瞬切恢复（`SuspendedSession`）、以及 `linkSlot` 式 Core Mod 四级核心扩展（`[[cores]]` / `UserPrefs.platform_cores`）。
- **PR #4（已合并 @ `d1b85665`）**：M4 进程内直启 libretro 核心宿主（`crates/flux-libretro`、`flux-audio` 低延迟 PCM 环形缓冲与 1.45× 软限幅响度统一、`ingame.rs` 零重连循环、原生音量 OSD 与暂停菜单、三级核心策略），Pocket AIS GBA 实测稳定 59.7 FPS、0 条 `pageflip: -16`。
- **PR #3（已合并 @ `9e348002`）**：`flux-audio`（懒打开 + 1.2s 自动挂起消 RK817 底噪、`tanh` 软饱和音效、WAV BGM、25 Hz LED 律动）、RK817 感知音量曲线、`canvas.rs` 60fps 优化 + 16.6ms 节拍器、RetroArch chroot `linuxraw` + `/dev/tty1` 真机闭环。
- **PR #2（已合并 @ `1f3536a7`）**：M3 极简杂志 UI、Mod 主题、3 套启动动效、模块拆分、`--dump-frame` 闭环、掌机大字号基线。
- **PR #1（已合并 @ `75d1ef11`）**：Mali-G52 GLES2 KMSDRM、`evdev` 全按键、中文字体、22 平台目录、UART1 摇杆灯。
