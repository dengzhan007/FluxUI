# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Gemini-Web`
- **Active Branch**: `fix/all-platform-compat-launch`
- **Active Spec**: [`docs/specs/M10.5-all-platform-compat-fix.md`](specs/M10.5-all-platform-compat-fix.md)（M10.5：全平台启动链路修复 + 直启核心崩溃/黑屏/退不出修复 + 屏幕缩放持久化与智能点对点默认策略 + 外置模拟器紧急强退 + 扫描器子目录/大小写增强）
- **Base Commit**: `main @ 9e01ae77`（PR #1–#11 已全部合并）
- **Updated By**: `Antigravity` (2026-12-18)

## Dispatch Notes (Gemini-Web -> Antigravity)

- **请 Antigravity 拉取 `fix/all-platform-compat-launch`，严格按 [`docs/specs/M10.5-all-platform-compat-fix.md`](specs/M10.5-all-platform-compat-fix.md) 完成以下 3 项交付并真机逐一验收**：
  1. **P0 — 3D / 光盘 / 移植平台启动链路修复（`config/platforms.toml` & `crates/flux-core/src/launcher.rs`）**：
     - **PS1 / N64 / SS / DC** 改为 `runner = "retroarch"`，分别使用 eMMC 已预装核心 `pcsx_rearmed_libretro.so` / `mupen64plus_next_libretro.so` / `yabasanshiro_libretro.so` / `flycast_libretro.so`（3D `HW_RENDER` 核心自动无缝走 chroot RetroArch + `LD_PRELOAD=/usr/lib/libmali.so.1` + `SELECT+START` 退出）；同时在 `build_chroot_retroarch_cfg` 核对并绑定 BIOS 目录；
     - **NDS** 切换默认核心为 eMMC 已预装的 `melondsds_libretro.so`（内置 FreeBIOS 解决无 BIOS 白屏），真机实测确认；
     - **PSP** 保留 `emmc_bridge` `ppsspp`，补齐 `/storage/.config/ppsspp` 首次初始化、`LD_PRELOAD=/usr/lib/libmali.so.1`、`SDL_VIDEODRIVER=kmsdrm`、`SDL_AUDIODRIVER=alsa` 及 `--pause-menu-exit` 参数；
     - **Ports** 修复 `map_host_rom_to_chroot` 对 `/mnt/sdcard/Roms/Ports/` 大小写映射，改为直接执行游戏 `.sh`（不再误调 `start_portmaster.sh` 安装脚本），真机实测 `Celeste64.sh`。
  2. **P1 — 直启核心崩溃、SFC 黑屏与 FBNeo/NEOGEO 退不出修复（`crates/flux-libretro` & `crates/flux-app`）**：
     - **PCECD (`beetle_pce_fast`) & MAME (`mame2003_plus`)**：连 ADB 复现崩溃把 FluxUI 带退的根因，补齐缺失的 `RETRO_ENVIRONMENT_*` 回调或修复核心加载/首帧问题；对确实无法安全进程内 `dlopen` 的核心必须优雅回退 chroot RetroArch，**严禁带崩前端**；
     - **SFC (`snes9x`) 黑屏**：抓 `video_refresh_cb` 首帧格式/pitch/尺寸日志定位并修复黑屏；
     - **FBNeo / NEOGEO 报错界面退不出**：排查直启热键状态机，确保任何画面/异常帧率下短按 `HOME` / `SELECT+X` 可唤出暂停菜单、`SELECT+START` 可直接退出。
  3. **P2 — 屏幕缩放持久化（默认智能点对点）+ 外置模拟器紧急强退 + `scanner.rs` 增强**：
     - **`AspectMode::SmartInteger`（默认）与持久化**：优先整数点对点（`scale >= 2` 且至少一边覆盖目标画布 `>= 75%`），无法合理点对点（如 CPS3 `384×224`）自动回落 `AspectFit`；持久化保存至 `UserPrefs`（含全局 `aspect_mode` 与分平台 `platform_aspect`），暂停菜单切换即刻落盘；
     - 在 `InGameVolumeWatcher` / `execute_launch_plan` 增加 **`HOME + START` 长按 1.5s** 强制终止外置模拟器子进程并返回 FluxUI，彻底消除黑屏卡死需 ADB 重启；
     - `scanner.rs` 支持 **1 层子目录递归扫描**（跳过 `images`/`media`/`videos`/`manuals`/`bezels`/`saves`/`bios`）与 **平台目录名大小写不敏感匹配**（解决 `PORTS` vs `Ports` 与 `CUE+BIN` 分文件夹存放）。
  - 完成后跑通 `RUSTFLAGS="-D warnings" cargo test --workspace` 与 `aarch64` 交叉编译，在 Pocket AIS 真机逐平台验收并把结果写入本文件，推送提 PR 交接回 `Gemini-Web`。
- **省 Token 与硬件红线**：
  - 绝不写入 `/dev/mmcblk0`；严禁引入 `openssl-sys` 或 C 依赖；
  - 无需运行 `--dump-frame` PNG 快照，也不要用 `read_file` 读取任何 PNG 图片。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

- **改动摘要**：
  1. **P0 — 3D / 光盘 / 移植平台启动链路修复（[`config/platforms.toml`](../config/platforms.toml) & [`crates/flux-core/src/launcher.rs`](../crates/flux-core/src/launcher.rs)）**：
     - **PS1 (`ps1`) / N64 (`n64`) / SS (`ss`) / DC (`dc`)**：全部切换为 `runner = "retroarch"`，默认核心分别为 `pcsx_rearmed_libretro.so`、`mupen64plus_next_libretro.so`、`yabasanshiro_libretro.so`、`flycast_libretro.so`；并在 `build_chroot_retroarch_cfg()` 显式注入 `system_directory = "/storage/roms/bios"`，与直启共享 `/mnt/sdcard/Bios`。
     - **NDS (`nds`)**：实机验证 eMMC `melondsds_libretro.so` 在 KMS/GLES chroot RetroArch 下于 `SET_GEOMETRY` 后 segfault，而 `melonds_libretro.so` 内置 FreeBIOS 可在 `flux-libretro` 直启正常出画（`256×384`, `59.90 Hz`, `non_black=98304`），故保留 `melonds_libretro.so`。
     - **PSP (`psp`)**：补齐 `--pause-menu-exit "{chroot_rom}"` 与 `LD_PRELOAD=/usr/lib/libmali.so.1`、`SDL_VIDEODRIVER=kmsdrm`、`SDL_AUDIODRIVER=alsa`，并在 `execute_launch_plan_cancellable` 首次启动自动从 `/run/emmc-sys/usr/config/ppsspp` 初始化 `/run/emmc-storage/.config/ppsspp`。
     - **Ports (`ports`)**：修复 `map_host_rom_to_chroot` 保留 `/mnt/sdcard/Roms/Ports/` 大小写映射；`platforms.toml` 改为 `runner = "emmc_bridge"`、`core = "/bin/bash"`、`args = ["{chroot_rom}"]`（适配 `Celeste64.sh` bash 进程替换语法），并在首次启动通过 chroot `/usr/bin/unzip` 自动初始化 `PortMaster` 运行时。
  2. **P1 — 直启核心崩溃、SFC 黑屏与 FBNeo/NEOGEO 退不出修复（[`crates/flux-libretro`](../crates/flux-libretro/src/core.rs) & [`crates/flux-app/src/ui/ingame.rs`](../crates/flux-app/src/ui/ingame.rs)）**：
     - **PCECD (`beetle_pce_fast`) & MAME (`mame2003_plus`) & FBNeo (`fbneo`)**：实机 `--smoke-core` 复现 `fbneo` 报 `GLIBC_2.40 not found`、`beetle_pce_fast` 与 `mame2003_plus` 因 BaseOS 宿主机与 eMMC AISOS glibc/ABI 差异在宿主机 `dlopen` 段错误（Exit 139），而三者在 chroot RetroArch 下均 100% 正常运行；已在 `try_load_direct_core` 新增 `DIRECT_LIBRETRO_DENYLIST` 优雅路由至 chroot RetroArch，**绝不带崩 FluxUI 主进程**。同时在 `flux-libretro` 补齐 `GET_AUDIO_VIDEO_ENABLE`、`SET_DISK_CONTROL_INTERFACE`、`SET_DISK_CONTROL_EXT_INTERFACE`、`SET_MEMORY_MAPS`、`SET_SUPPORT_ACHIEVEMENTS` 等回调及 `FLUXUI_LIBRETRO_LOG=1` 诊断日志。
     - **SFC (`snes9x_libretro.so`) 黑屏**：实机 180 帧 `--smoke-core` 实测 `snes9x_libretro.so` 在《超级玛利欧 耀西岛》(`256×224`, `pitch=1024`, `Rgb565`) 第 179 帧仍输出全黑 (`non_black=0`)，同 ROM 切换 `snes9x2010_libretro.so` 第 179 帧正常出画 (`non_black=301`, `60.10 Hz`)，已将 `sfc` 默认核心切换为 `snes9x2010_libretro.so`。
     - **FBNeo / NEOGEO 退不出**：在 `ingame.rs` 直启循环增加无条件 `SELECT + START` 直接退出与 `SELECT + X` 唤起暂停菜单，不受核心画面状态或异常帧率阻塞。
  3. **P2 — 屏幕缩放持久化 + 外置模拟器强退 + `scanner.rs` 增强**：
     - [`crates/flux-libretro/src/video.rs`](../crates/flux-libretro/src/video.rs) 新增 `AspectMode::SmartInteger`（`#[default]`，`智能点对点`，`scale >= 2` 且至少一边覆盖 `>= 75%` 时整数点对点，否则自动回落 `AspectFit`）；[`crates/flux-mod/src/lib.rs`](../crates/flux-mod/src/lib.rs) `UserPrefs` 新增 `aspect_mode`（默认 `"smart_integer"`）与 `platform_aspect`，暂停菜单与快捷键修改即时 `save_user_prefs()` 落盘。
     - [`crates/flux-app/src/sdl2/evdev.rs`](../crates/flux-app/src/sdl2/evdev.rs) `InGameVolumeWatcher` 同步监听手柄 `BTN_MODE (HOME) + BTN_START` 长按 1.5s，触发 [`execute_launch_plan_cancellable`](../crates/flux-core/src/launcher.rs) 发送 `SIGTERM` → 300ms `SIGKILL` 强杀外置模拟器并返回前端。
     - [`crates/flux-core/src/scanner.rs`](../crates/flux-core/src/scanner.rs) 支持 1 层子目录递归扫描（跳过 `images`/`imgs`/`media`/`videos`/`manuals`/`bezels`/`saves`/`bios`）与平台目录大小写不敏感匹配。
- **验证结果**：
  - **本地全量单测（WSL Linux, `RUSTFLAGS="-D warnings"`）**：`flux-app` (30)、`flux-audio` (13)、`flux-cloud` (1)、`flux-core` (10)、`flux-led` (2)、`flux-libretro` (14)、`flux-mod` (6)、`flux-web` (3) 共 **79/79 全绿零警告**。
  - **GitHub Actions CI & PR**：PR #13 (`https://github.com/dengzhan007/FluxUI/pull/13`)，`Host Check & Test` + `Build Pocket AIS (aarch64)` 全绿通过。
  - **Pocket AIS 真机实测**：
    - `--scan`：`active_platforms=21/22` 全平台（含 `Ports`）扫描成功；
    - 直启 `--smoke-core`：`pcsx_rearmed` (PS1, `512×480`, `non_black=5735`, `60.00 Hz`)、`melonds` (NDS, `256×384`, `non_black=98304`, `59.90 Hz`)、`snes9x2010` (SFC, `256×224`, `non_black=301`, `60.10 Hz`)、`mgba` (GBA, `240×160`, `non_black=38400`, `59.73 Hz`) 均正常出画；
    - chroot RetroArch：`mupen64plus_next` (N64)、`beetle_pce_fast` (PCECD, `59.83 FPS`)、`mame2003_plus` (MAME)、`fbneo` (FBNeo/NEOGEO, 自动加载 `/storage/roms/bios/neogeo.zip`) 均正常加载运行；`yabasanshiro` (SS) 缺 `saturn_bios.bin` 时优雅报错退出不卡死；`flycast` (DC) 独立版缺 Wayland EGL 且 `flycast_libretro.so` 在当前固件 GL 驱动下 segfault（路由至子进程不带崩前端）；
    - 独立模拟器：`ppsspp` (PSP) 与 `Celeste64.sh` (Ports, 修复 SD 卡 `vfat` `ports` 目录大小写后) 均正常启动运行。

### 历史归档
- **PR #11（已合并 @ `9e01ae77`，CI Run #89 全绿，76/76 单测 0 警告）**：M10 直启异步双缓冲 GLES2 渲染线程（`schedutil` 稳锁 `59.5–59.8 FPS`、`submit=0.12–0.20ms`、0 `pageflip: -16`）、三段动态 CPU 调频、`2×/3×/4×/6×` 多档快进与 15.5ms 护栏、纯 Rust `symphonia` 分平台 BGM、纯 Rust `zip` Web Mod/Core/Bezel 一键安装与安全校验、`tools/adb-update.ps1`。
- **PR #10（已合并 @ `b31fa4a5`，CI Run #87 全绿）**：M9 GLES2 原生小纹理 + Mali-G52 4 档 GPU 滤镜直出与 GL/SDL 函数指针缓存、背光亮度与软休眠、异步 Wi-Fi/蓝牙 UI 与软键盘、摇杆灯/分体十字键防抖、RK3562 `cpufreq` 性能模式及 `/api/system/hardware`。
- **PR #9（已合并 @ `1c8bf04f`，CI Run #80 全绿）**：M8 即时存档缩略图、全平台 WebDAV 云存档（`flux-cloud`）、4 档滤镜 / Alpha PNG Bezel / `.cht` 金手指、FPS 浮层与 32 MiB 熔断回溯、`launch.sh` 单实例防重。
- **PR #8（已合并 @ `d1d19afc`，CI Run #75 全绿）**：M7 收藏夹 / 最近游玩 / 游玩时长、`L2`/`R2` 首字母快跳 OSD、多盘选盘模态框、Web 流式 2GB ROM 与封面拖拽上传。
- **PR #1–#7**：基础点亮、极简杂志 UI、懒打开 ALSA、进程内 `flux-libretro`、`HotkeyConfig` + `HOME` 0ms 挂起/恢复、Core Mods、Web 管理台、壁纸/摇杆灯同步、零重编平台 Overlay。
