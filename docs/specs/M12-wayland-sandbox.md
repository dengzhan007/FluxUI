# M12 Spec — On-Demand Wayland Sandbox for Stock eMMC Emulators (NDS / Saturn / DC)

## 1. 背景与目标
M11.5 实机排查已确认：AISLPC Pocket AIS 原厂 eMMC 中的独立模拟器与 Mali Vulkan 驱动（`drastic_adv`、独立版 `yabasanshiro-sa`、独立版 `flycast`、`libmali-bifrost-g52-g24p0-wayland-aarch64.so`）均面向原厂 Sway/Wayland 环境构建，在纯 KMSDRM 下存在底层上下文/驱动硬伤。

本里程碑引入**按需 Wayland 沙箱（On-Demand Wayland Sandbox）**：
- **零常驻开销**：FluxUI 菜单及已跑通的 18 个 KMSDRM 平台保持 100% 纯 KMSDRM，平时不启动任何合成器，性能与待机功耗零变化。
- **按需拉起与退出即毁**：仅在启动指定 Wayland 平台（`nds`、`ss`、`dc`）时，在 `baseos-emmc-bridge` chroot 内拉起轻量 Wayland 合成器（优先复用 eMMC 原厂 `sway`），运行目标模拟器；模拟器退出或用户触发 `HOME+START` 强制退出后，立即销毁合成器与辅助进程，干净归还 DRM master 给 FluxUI。

## 2. 架构设计

### 2.1 通用 Wayland 沙箱包装器（`flux-wayland-run.sh`）
在 `crates/flux-core/src/launcher.rs` 中，启动前通过 `write_exec_script_if_changed` 将统一沙箱脚本写入 `/run/emmc-storage/.config/fluxui/flux-wayland-run.sh`（chroot 内路径 `/storage/.config/fluxui/flux-wayland-run.sh`），职责如下：
1. 创建并导出独立运行时目录：`XDG_RUNTIME_DIR=/tmp/flux-xdg`（`chmod 700`）。
2. 检查并按需准备 seat / DRM 后端环境变量（实机核对 eMMC 原厂 `sway` 启动脚本与 `seatd` / `LIBSEAT_BACKEND`、`WLR_BACKENDS=drm`、`WLR_LIBINPUT_NO_DEVICES=1`、输出分辨率 `1024x768` 等，严禁猜测）。
3. 生成最小化临时配置 `/tmp/flux-sway.conf`：
   - 无边框、纯黑背景、自动全屏（`default_border none`、`for_window [app_id=".*"] fullscreen enable` 等，按原厂 `sway` 配置验证为准）；
   - `exec sh -c '<inner_cmd>; swaymsg exit'`，确保模拟器退出瞬间自动关闭 `sway`。
4. 退出清理 `trap`：在脚本退出/收到 `TERM`/`INT` 时，清理可能残留的 `gptokeyb`、`drastic_sense.sh`、`sway` 以及临时 `seatd`（若本脚本拉起），确保不占用 `/dev/dri/card0` 或手柄设备。

### 2.2 分平台接入
- **P0 — NDS (`nds`)**：
  - 通过 Wayland 沙箱启动原厂 `/storage/.config/drastic/flux-launch.sh <chroot_rom>`。
  - 实机核对原厂 `start_drastic.sh` 在 Sway 下的完整行为（`LD_LIBRARY_PATH=/storage/.config/drastic/lib`、`gptokeyb`、`drastic_sense.sh`、`SDL_VIDEODRIVER=wayland`、ALSA 音频设备 `plughw:0,0`）。
  - 验收标准：双屏游戏画面正常渲染（非白屏/黑屏）、有声、手柄按键与热键正常、可正常退出并返回 FluxUI 且 DRM 恢复正常。
- **P1 — Saturn (`ss`)**：
  - 参照原厂 `/run/emmc-sys/usr/bin/start_yabasanshiro.sh`，通过 Wayland 沙箱启动独立版 `/usr/bin/yabasanshiro`（`yabasanshiro-sa`），绑定 BIOS `/storage/roms/bios/saturn_bios.bin` 与 ALSA 音频。
  - 验收标准：`Panzer Dragoon II Zwei (USA).chd` 等游戏正常出 3D 画面（无 `DATA_INVALID_FAULT`、无黑屏）、声音连贯、手柄可操作、可正常退出回 FluxUI。
- **P2 — Dreamcast (`dc`)**：
  - 参照原厂 `/run/emmc-sys/usr/bin/start_flycast.sh`（或实机检查 eMMC 内 flycast 脚本），通过 Wayland 沙箱测试独立版 `/usr/bin/flycast`（搭配已有的 `emu.cfg` `backend = alsa` 与 `/storage/roms/bios/dc/dc_boot.bin`）。
  - 若独立版 Flycast 在 Wayland 沙箱下正常出画面与声音，将 `config/platforms.toml` 中 `dc` 切至 Wayland 沙箱；若仍有底层缺陷，如实记录实机日志并保留现状。

### 2.3 `launcher.rs` 进程组清理保护
- 当用户长按 `HOME+START`（1.5s）触发 `cancel_flag` 时，除向子进程发 `TERM`/`KILL` 外，确保 chroot 内由沙箱拉起的 `sway`、模拟器及 `gptokeyb` 全部退出，不出现 DRM master 泄漏导致 FluxUI 恢复失败。

## 3. 安全与构建铁律
1. **所有 `aarch64` 交叉编译一律在 GitHub Actions CI 完成**：本地禁止执行 `aarch64` 交叉编译；本地仅跑 host `cargo check` / `cargo test`，推送分支 → 等待 CI 绿灯 → 用 `tools/adb-update.ps1` 拉取 CI 产物刷机验证。
2. 严禁写入内部 eMMC `/dev/mmcblk0`；严禁运行 `--dump-frame` 或读取 PNG 截图；严禁直接 push `main` 或自行合并 PR。
3. 严禁破坏已验证正常的 KMSDRM 平台（Sega CD、PS1、N64、PSP、GBA、Ports 等），必须抽测回归。
