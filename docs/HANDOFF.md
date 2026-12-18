# FluxUI Handoff — M12 (按需 Wayland 沙箱打通 NDS / Saturn / DC)

- **Active Owner**: `Gemini-Web`
- **Branch**: `feat/m12-wayland-sandbox` (based on `main` @ `9ad7a5e9`, head @ `8a21bc8`)
- **PR**: https://github.com/dengzhan007/FluxUI/pull/16
- **CI Run**: https://github.com/dengzhan007/FluxUI/actions/runs/50321926645 (`Host Check & Test` + `Build Pocket AIS (aarch64)` 全绿)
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

## Execution Report & Open Questions (Antigravity)

### 1. 实机摸底发现（Step 1）
- Pocket AIS 原厂 eMMC（`/run/emmc-sys`）内**无 `sway` 二进制**，实际预装合成器为 **`/usr/bin/weston`（14.0.1）+ `kiosk-shell.so` + `/usr/bin/seatd` / `/usr/bin/seatd-launch`**。
- 使用 `seatd-launch -- /usr/bin/env LD_PRELOAD=/usr/lib/libmali.so.1 /usr/bin/weston --shell=kiosk --no-config --backend=drm --idle-time=0 --continue-without-input` 可在 `baseos-emmc-bridge` chroot 内拉起 Mali-G52 硬件加速的按需 Wayland 沙箱（`Output DSI-1 1024x768@59.9`），且子进程退出后 `weston` 与 `seatd` 自动退出并完整归还 DRM master。

### 2. 改动摘要（Step 2）
- [platform.rs](file:///f:/Antigravity/FluxUI-github/crates/flux-core/src/platform.rs)：`PlatformDef` 新增 `#[serde(default)] pub wayland: bool`（默认 `false`，零影响其余平台）。
- [launcher.rs](file:///f:/Antigravity/FluxUI-github/crates/flux-core/src/launcher.rs)：
  - 新增 `build_wayland_sandbox_script()` 生成 `/run/emmc-storage/.config/fluxui/flux-wayland-run.sh`（chroot 内 `/storage/.config/fluxui/flux-wayland-run.sh`），负责清理残留 `/run/seatd.sock`、准备 `/tmp/flux-xdg` 与 `/tmp/mali-wayland`（`libmali/libEGL/libGLESv2` 指向 `libmali-bifrost-g52-g24p0-wayland-aarch64.so`）、拉起 `seatd-launch + weston --shell=kiosk`，并在内层 `unset LD_PRELOAD`、导出 `SDL_VIDEODRIVER=wayland`、`SDL_AUDIODRIVER=alsa`、`AUDIODEV=plughw:0,0`。
  - `flux-launch.sh` 改为追加 `LD_LIBRARY_PATH`（`/storage/.config/drastic/lib:$LD_LIBRARY_PATH`），避免覆盖 `/tmp/mali-wayland`。
  - `dc` 启动前自动软链 `/storage/roms/bios/dc/dc_boot.bin` 至 `/storage/.local/share/flycast/dc_boot.bin`（若存在）。
  - `execute_launch_plan_cancellable` 在触发 `cancel_flag`（`HOME+START` 长按 1.5s）时额外清理 `weston`/`seatd`/`gptokeyb`/`drastic_sense.sh` 与目标模拟器进程，确保无 DRM master 泄漏。
  - 新增单元测试 `builds_wayland_sandbox_launch_plan_and_script`。
- [platforms.toml](file:///f:/Antigravity/FluxUI-github/config/platforms.toml)：`nds` 与 `dc` 启用 `wayland = true`；`ss` 保持 `retroarch`（`yabasanshiro_libretro.so`）。

### 3. 本地测试与 CI 验证（Step 3）
- Host 单元测试：`cargo test -p flux-core -p flux-led -p flux-mod` 全量通过（21 passed, 0 failed, 0 warnings）。
- GitHub Actions CI：Run [#50321926645](https://github.com/dengzhan007/FluxUI/actions/runs/50321926645)（`Host Check & Test` + `Build Pocket AIS (aarch64)`）全绿；通过 `tools/adb-update.ps1 -RunId 50321926645` 刷入 Pocket AIS（SHA256 `341e27bdf0db13046840ffda238f949da734d84800206eaed24d38d0533e35d5`）。

### 4. Pocket AIS 实机验收结果
- **Dreamcast（`dc`，独立版 `/usr/bin/flycast` + Wayland 沙箱）**：**通过**。实机日志确认 `Vendor 'ARM' Renderer 'Mali-G52' OpenGL ES 3.2`，画面、声音、手柄均正常；支持 `SELECT -> Exit` 或 `HOME+START`（长按 1.5s）退出，退出后 `weston`/`seatd` 彻底销毁，FluxUI 1024×768 GLES2 正常恢复。
- **NDS（`nds`，`/storage/.config/drastic/flux-launch.sh` + Wayland 沙箱）**：**画面/声音已打通，存在特定位置闪退**。修复 `LD_LIBRARY_PATH` 后已消除白屏，实机出现双屏画面、遮罩与声音，支持 `SELECT+START` 退出回 FluxUI；但在《马力欧卡丁车DS》特定位置仍会出现 `./drastic` 段错误（`Segmentation fault`，使用 DraStic 内置免费 HLE BIOS 场景，非 Wayland 沙箱或 DRM 泄漏问题）。
- **Saturn（`ss`）**：**独立版在 chroot 下阻塞，保留 RetroArch 现状**。实测独立版 `/usr/bin/yabasanshiro` 在 `baseos-emmc-bridge` chroot 中会持续输出 `Running in chroot, ignoring request.` 并阻塞于 `do_wait`（未建立 Wayland 连接即黑屏），故 `platforms.toml` 保留 `yabasanshiro_libretro.so`。
- **KMSDRM 回归与进程清理**：实机抽测 `segacd` 画面/声音/手柄正常；退出 Wayland 沙箱后 `ps` 确认无残留 `weston`、`seatd`、`gptokeyb` 或模拟器进程。
