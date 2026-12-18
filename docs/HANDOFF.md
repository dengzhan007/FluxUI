# FluxUI Handoff — M12 (按需 Wayland 沙箱打通 NDS / Saturn / DC)

- **Active Owner**: `Antigravity`
- **Branch**: `feat/m12-wayland-sandbox` (based on `main` @ `9ad7a5e9`)
- **Spec**: `docs/specs/M12-wayland-sandbox.md`
- **Review / Merge Owner**: `Gemini-Web` (PR merged only after explicit user approval)

## 硬性约束（必须遵守）
1. **编译一律在 GitHub Actions CI 完成**：本地禁止执行任何 `aarch64` 交叉编译（不要跑 `cargo zigbuild` / `cross` / `aarch64-linux-gnu-gcc`）。本地只跑 host `cargo check` / `cargo test`；改完代码推送到当前分支 → 等待 GitHub Actions CI 绿灯 → 用 `tools/adb-update.ps1` 拉取 CI 产物刷入 Pocket AIS 实机验证。
2. **安全边界**：绝不写入内部 eMMC `/dev/mmcblk0`；不运行 `--dump-frame`、不读取 PNG 截图；不直接 push `main` 或自行合并 PR。
3. **零常驻 & 零回归**：仅 `nds`、`ss`、`dc` 走按需 Wayland 沙箱，其他 18 个平台与 FluxUI 菜单保持纯 KMSDRM 零变动；退出游戏后必须彻底清理 `sway` / `gptokeyb` / 辅助进程并恢复 FluxUI 画面与手柄响应。

## 执行步骤

### Step 1 — 实机只读摸底原厂 Sway 与启动脚本
在 Pocket AIS 上只读检查：
1. `/run/emmc-sys/usr/bin/` 下 `sway`、`swaymsg`、`seatd`、`cage` 等二进制，以及原厂 Sway 配置（`/run/emmc-sys/usr/config/sway/`、`/run/emmc-sys/etc/sway/` 或原厂启动脚本）。
2. `/run/emmc-sys/usr/bin/start_yabasanshiro.sh` 与 `/run/emmc-sys/usr/bin/start_flycast.sh`（或 `es_systems.cfg` 中 `nds / saturn / dreamcast` 的启动命令）。
3. 停掉 FluxUI 后，在 `adb shell` 中手动测试在 `baseos-emmc-bridge exec` 内拉起最小 `sway -c /tmp/flux-sway.conf`，确认：
   - 需要哪些环境变量（`XDG_RUNTIME_DIR`、`WLR_BACKENDS`、`LIBSEAT_BACKEND`、`LD_PRELOAD` 等）；
   - 模拟器退出后 `swaymsg exit` 是否自动退出且释放 `/dev/dri/card0`（随后重启 FluxUI 能正常点亮屏幕）。

### Step 2 — 实现通用按需 Wayland 沙箱（`launcher.rs` + `config/platforms.toml`）
按 `docs/specs/M12-wayland-sandbox.md` 落地：
1. 新增/更新沙箱包装脚本生成逻辑（`/run/emmc-storage/.config/fluxui/flux-wayland-run.sh`），每次启动按内容变更更新，内置 `trap` 清理所有子进程（`sway`、`gptokeyb`、`drastic_sense.sh`、临时 `seatd` 等）。
2. 逐个接入并实机打通：
   - **P0 NDS（DraStic）**：双屏正常显示（不再白屏）、有声、手柄与退出热键正常、返回 FluxUI 正常。
   - **P1 Saturn（独立版 `yabasanshiro`）**：3D 画面正常（无 `DATA_INVALID_FAULT`）、声音流畅、手柄与退出正常、返回 FluxUI 正常。
   - **P2 DC（独立版 `flycast`）**：实测 Wayland 沙箱下是否正常启动出画与出声；若成功则切到 Wayland 沙箱，若仍失败则如实记录日志并保留现状。
3. 补充 `flux-core` 单元测试（覆盖 Wayland 沙箱脚本与启动计划生成）。

### Step 3 — CI 构建、实机验收与交接
1. 本地跑通 `cargo test -p flux-core -p flux-led -p flux-mod`（0 warning）。
2. 推送 `feat/m12-wayland-sandbox` 到 GitHub，等待 GitHub Actions CI（`Host Check & Test` + `Build Pocket AIS (aarch64)`）全绿。
3. 用 `tools/adb-update.ps1` 拉取 CI 产物刷入 Pocket AIS，实机逐个验证：
   - NDS（DraStic）进游戏 → 操作 → 退出回 FluxUI；
   - Saturn（`yabasanshiro-sa`）进游戏 → 操作 → 退出回 FluxUI；
   - DC（`flycast`）实测结果；
   - 抽测 1 个 KMSDRM 平台（如 GBA 或 Sega CD）确认退出 Wayland 沙箱后 KMSDRM 渲染与手柄完全无回退；
   - 确认退回 FluxUI 后 `ps` 无残留 `sway` / `gptokeyb` / 模拟器进程。
4. 更新本文件 `docs/HANDOFF.md`（写明实机验收日志、CI Run 链接、提交 SHA，将 `Active Owner` 切回 `Gemini-Web`），打开指向 `main` 的 PR。
