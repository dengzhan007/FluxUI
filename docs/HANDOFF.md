# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Gemini-Web`
- **Active Branch**: `feat/m9-gpu-accel-system-controls`
- **Active Spec**: [`docs/specs/M9-gpu-accel-system-controls.md`](specs/M9-gpu-accel-system-controls.md)（M9：GLES2 原生小纹理 GPU 满帧加速 + 背光亮度/软休眠 + Wi-Fi/蓝牙 UI + 摇杆灯/十字键防抖 + RK3562 性能模式）
- **Base Commit**: `main @ 1c8bf04f`（PR #1–#9 已全部合并）
- **Updated By**: `Antigravity` (2026-12-18)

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

- **完成日期**: 2026-12-18（分支 `feat/m9-gpu-accel-system-controls` @ `d3061ec` + 本次报告提交，PR #10: https://github.com/dengzhan007/FluxUI/pull/10）
- **改动摘要**:
  1. **P0 — GLES2 原生小纹理 + GPU 滤镜直出与函数指针缓存**（[`crates/flux-app/src/sdl2/gles2.rs`](../crates/flux-app/src/sdl2/gles2.rs)、[`crates/flux-app/src/sdl2/mod.rs`](../crates/flux-app/src/sdl2/mod.rs)、[`crates/flux-app/src/ui/ingame.rs`](../crates/flux-app/src/ui/ingame.rs)）：
     - 新增 `GlFns` 在 `Gles2Pipeline::new` 一次性解析并缓存 17 个 GLES2 函数指针；在 `SdlVideo` 缓存 `SDL_GL_SwapWindow`、`SDL_GL_SetSwapInterval`、`SDL_PollEvent`、`SDL_Delay`，彻底消除每帧 `dlsym`。
     - 新增 `game_tex_id` / `game_program` 直接上传核心原生小帧（GBA `240×160`），片元着色器实现 `None` / `Scanline` / `LcdGrid` / `SharpBilinear` 4 档滤镜及 `compute_dest_rect` → `dest_rect_to_ndc` 映射。
     - Bezel 一次性上传至 `bezel_tex_id` 硬件 Alpha 叠加；FPS/Toast/音量/Rewind 仅在脏更新时上传 `overlay_tex_id`（FPS 每 250ms 重绘一次）。
  2. **P1 — 屏幕背光亮度与软休眠待机**（[`crates/flux-app/src/ui/hwctrl.rs`](../crates/flux-app/src/ui/hwctrl.rs)、[`crates/flux-app/src/sdl2/evdev.rs`](../crates/flux-app/src/sdl2/evdev.rs)、[`crates/flux-app/src/ui/mod.rs`](../crates/flux-app/src/ui/mod.rs)、[`crates/flux-app/src/ui/ingame.rs`](../crates/flux-app/src/ui/ingame.rs)）：
     - 自动探测 `/sys/class/backlight/*`（支持 `FLUXUI_BACKLIGHT_DIR` mock），5..=100% 映射与持久化 `UserPrefs.brightness_pct`。
     - 支持 `sleep_timeout_secs`（`0 / 60 / 180 / 300 / 600`）与 `KEY_POWER`（`116`）短按软休眠：不释放 KMSDRM，熄屏 + `led.brightness(0)` + 暂停音频，50ms 轮询唤醒并吞掉唤醒首键。
  3. **P2 — Wi-Fi 与蓝牙异步管理 UI + 软键盘**（[`crates/flux-app/src/ui/network.rs`](../crates/flux-app/src/ui/network.rs)、[`crates/flux-app/src/ui/render.rs`](../crates/flux-app/src/ui/render.rs)、[`crates/flux-app/src/ui/state.rs`](../crates/flux-app/src/ui/state.rs)）：
     - 独立后台线程异步执行 `nmcli` / `wpa_cli` + `ip` 与 `bluetoothctl`，不阻塞 60 FPS UI；系统菜单新增「Wi-Fi 网络」与「蓝牙设备」子页及掌机屏幕软键盘（OSK）。
  4. **P3 — 摇杆灯开关/亮度与分体十字键防抖**（[`crates/flux-led/src/lib.rs`](../crates/flux-led/src/lib.rs)、[`crates/flux-mod/src/lib.rs`](../crates/flux-mod/src/lib.rs)、[`crates/flux-app/src/sdl2/evdev.rs`](../crates/flux-app/src/sdl2/evdev.rs)）：
     - `UserPrefs` 新增 `led_enabled`、`led_brightness`（`1..=4`）、`dpad_debounce: DpadDebounceTier`（默认 `Off`，可选 `Light 12ms / Medium 20ms / Strong 30ms`）。
     - `LedClient` 统一门控开关与亮度；`evdev.rs` 仅对十字键方向接入 `DpadDebounceFilter`（`Off` 档零开销直通）。
  5. **P4 — RK3562 性能模式与 Web 硬件面板联动**（[`crates/flux-app/src/ui/hwctrl.rs`](../crates/flux-app/src/ui/hwctrl.rs)、[`crates/flux-web/src/lib.rs`](../crates/flux-web/src/lib.rs)、[`crates/flux-web/src/assets/index.html`](../crates/flux-web/src/assets/index.html)）：
     - `UserPrefs` 新增 `perf_profile: PerfProfile` 与 `platform_perf`，启动游戏自动应用平台策略、退出自动恢复全局策略；`flux-web` 新增 `GET/POST /api/system/hardware` 与前端硬件控制卡片热更新。
- **CI 与测试结果**:
  - GitHub Actions CI Run `#50196700599`（`Host Check & Test` 14s + `Build Pocket AIS (aarch64)` 40s）全绿通过。
  - 本地 `RUSTFLAGS="-D warnings" cargo test -p flux-mod -p flux-core -p flux-led -p flux-audio -p flux-libretro`：38 项通过零警告（本地 Windows GNU 环境缺少 `gcc.exe` 与 `aarch64-linux-gnu-gcc`，`flux-web`/`flux-app` 全量单测与 `aarch64` 交叉编译由 CI 全量跑通）。
- **Pocket AIS 真机验收结果**:
  - **P0 `FLUXUI_BENCH_FPS=1`（mGBA《釉色最终完美汉化版.gba》）**：
    - `schedutil` 均衡模式：`core=10.19–10.73ms blit=0.39–0.45ms present=5.87–6.01ms eff=54.4–56.0 FPS`
    - `performance` 性能模式（2.016 GHz）：`core=7.51–7.93ms blit=0.31–0.45ms present=5.16–6.01ms eff=58.1–59.4 FPS`，**0 条 `pageflip: -16` 错误**。
    - **说明**：CPU 侧 `blit` 已从原 `2.8ms` 降至 `0.31–0.45ms`；`present` 约 `5.16–6.01ms` 为 Mali-G52 KMSDRM `SDL_GL_SwapWindow` 内部阻塞等待硬件 VSync 翻页所致（即使 `SDL_GL_SetSwapInterval(0)` 仍由 KMSDRM `WaitPageFlip` 同步到 VSync）。
  - **P1–P4 硬件控制实测**：
    - `/api/system/hardware` `GET/POST` 热更新成功：背光 `/sys/class/backlight/backlight/brightness` 实测 `204 (80%) ↔ 128 (50%)`；
    - `KEY_POWER`（`/dev/input/event0`）短按软休眠实测 `sleep_bri=0` → 再次短按唤醒 `wake_bri=204`，不丢 KMSDRM 上下文；
    - RK3562 `scaling_governor` 实测切换 `schedutil (1416 MHz)` / `powersave (408 MHz)` / `performance (2016 MHz)` 生效；
    - 验收后已恢复默认 `schedutil`、`80%` 亮度及正常 `launch.sh` 服务。
- **Open Questions**:
  - 若需将 `present` 测量值进一步压至 `< 2.0ms`，需评估在 `KMSDRM` 下改用非阻塞 `drmModePageFlip` 或将 `glDrawArrays` 与 `SwapWindow` 拆分计时（当前 `present` 含 VSync 阻塞等待时间）。请 `Gemini-Web` 审阅 PR #10。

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
