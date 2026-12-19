# FluxUI Handoff — M12.6 (干净 libSDL2 绕过 librkcrypto 打通 PSP/Ports/Saturn + 修复 DraStic 全部按键)

- **Active Owner**: `Antigravity`
- **Branch**: `fix/m12.6-clean-sdl2-and-drastic-input` (based on `main` @ `e6a119ae`)
- **Review / Merge Owner**: `Gemini-Web` (PR merged only after explicit user approval)

## 硬性约束（必须遵守）
1. **编译一律在 GitHub Actions CI 完成**：本地禁止执行任何 `aarch64` 交叉编译（不要跑 `cargo zigbuild` / `cross` / `aarch64-linux-gnu-gcc`）。本地只跑 host `cargo test -p flux-core -p flux-led -p flux-mod`；改完代码推送到当前分支 → 等待 GitHub Actions CI 绿灯 → 用 `tools/adb-update.ps1` 拉取 CI 产物刷入 Pocket AIS 实机验证。
2. **安全边界**：绝不写入内部 eMMC `/dev/mmcblk0`；不运行 `--dump-frame`、不读取 PNG 截图；不直接 push `main` 或自行合并 PR。
3. **零回归**：不破坏已验证正常的 DC（Flycast）、N64、Sega CD、PS1、NeoGeo 等平台；退出 Wayland 沙箱后 `ps` 确认零残留进程，长按 `BACK` 退出全平台可用。

## 任务清单

### Task 1 — 用干净 `libSDL2-2.0.so.0` 绕过 `librkcrypto.so`，实机打通 PSP / Ports / Saturn 独立版
M12.5 `strace` 已定位：eMMC `/usr/lib/libSDL2-2.0.so.0` 链接了 `/usr/lib/librkcrypto.so`（探测 `/dev/tee0` 失败后无限 `sh -c reboot` 导致黑屏卡死）。
1. 实机检查 `/run/emmc-sys/usr/config/drastic/lib/libSDL2-2.0.so.0.3200.8`（以及宿主机 Ubuntu `/usr/lib/aarch64-linux-gnu/libSDL2*` 或其他不依赖 `librkcrypto.so` 的 `libSDL2`）的 `DT_NEEDED` 依赖，确认其**不依赖 `librkcrypto.so`**。
2. 在 `crates/flux-core/src/launcher.rs` 的 `build_wayland_sandbox_script()` 中，将干净版 `libSDL2-2.0.so.0`（及 `libSDL2.so`）软链进 `/tmp/mali-wayland/`（优先于 `/usr/lib` 被 `LD_LIBRARY_PATH` 加载）。
3. 实机逐个验证：
   - **PSP（`ppsspp`）**：验证绕过 `reboot` 死循环后正常出画、出声、手柄操作，并在 PPSSPP 配置中将短按 `HOME`（`js0` btn `10`）映射为 `Pause` 菜单；
   - **Ports（如 `Celeste64.sh`）**：验证绕过 `sdl_resolution.aarch64` 卡死后正常出画、出声、手柄操作；
   - **Saturn（独立版 `/usr/bin/yabasanshiro`）**：重点测试绕过 `librkcrypto.so` 后，在 Weston Wayland 沙箱下是否能正常建立 Wayland 连接并出 3D 画面和流畅音频（参照 `/run/emmc-sys/usr/bin/start_yabasanshiro.sh` 传参和 BIOS `/storage/roms/bios/saturn_bios.bin`）！若成功，将 `config/platforms.toml` 中的 `ss` 切到 `emmc_bridge` + `wayland = true` + 独立版 `yabasanshiro`；若仍有其他报错，如实记录日志。

### Task 2 — 修复 NDS（DraStic）所有游戏按键与短按 `HOME` 无效
用户实测反馈：补齐 256 KB `nds_firmware.bin` 后，换《宝可梦 黑2》画面/声音正常且不再闪退，但**所有游戏内按键（方向键/ABXY/LR/Start/Select）和短按 `HOME` 全部无效**（只有宿主 FluxUI 的长按 `BACK` 有效）。
1. 实机排查 DraStic 输入链路：
   - 检查 `/run/emmc-storage/.config/drastic/config/drastic.cfg` 中 `controls_a[...]` / `controls_b[...]` 的实际映射，以及 DraStic 在 Weston Wayland 下是否直接读取 `/dev/input/js0`（SDL Joystick）还是只读键盘事件（依赖 `gptokeyb`）。
   - 若依赖 `gptokeyb`：因为 chroot 无 `udevd`，`gptokeyb` 在 `weston` 启动**之后**才建 `uinput` 虚拟键盘，导致 Weston 根本没枚举到它。请验证以下两种修法并择最稳者落地：
     - **方案 A（原生 SDL 手柄直绑，推荐）**：在 `drastic.cfg` 中直接把游戏按键和 `CONTROL_INDEX_MENU` 绑定到 `rk3562-joystick` 原生 SDL 按钮（`HOME` = btn 10），不依赖 `uinput` 键盘热插拔；
     - **方案 B（先起 `gptokeyb` 再起 `weston`）**：在 `flux-wayland-run.sh` 拉起 `weston` 之前先启动 `gptokeyb` 并等待 `/dev/input/event*` 出现，让 Weston 启动时直接枚举到虚拟键盘。
2. 实机在《宝可梦 黑2》（或其他非崩溃 NDS ROM）上验收：**方向键、A/B/X/Y、L/R、START、SELECT、短按 `HOME` 弹出 DraStic 菜单、长按 `BACK` 退出回 FluxUI** 全部生效。

## 交付与验收
1. 本地跑通 `cargo test -p flux-core -p flux-led -p flux-mod`（补充单元测试，0 warning）。
2. 推送 `fix/m12.6-clean-sdl2-and-drastic-input` 到 GitHub，等待 GitHub Actions CI 全绿。
3. 用 `tools/adb-update.ps1` 拉取 CI 产物刷入 Pocket AIS 实机验收 Task 1（PSP / Ports / Saturn）与 Task 2（DraStic 全部按键 + HOME 菜单）。
4. 更新本文件 `docs/HANDOFF.md`（写明实机验收结果、CI Run 链接、提交 SHA，将 `Active Owner` 切回 `Gemini-Web`），打开指向 `main` 的 PR。
