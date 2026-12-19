# FluxUI Handoff — M12.5 (NDS 真 BIOS / PSP & Ports 黑屏 / N64 音频 / 外置模拟器 HOME & BACK 热键)

- **Active Owner**: `Gemini-Web`
- **Branch**: `fix/m12.5-bios-psp-ports-n64-hotkeys` (based on `main` @ `33235dd3`)
- **Review / Merge Owner**: `Gemini-Web` (PR merged only after explicit user approval)

## 硬性约束（必须遵守）
1. **编译一律在 GitHub Actions CI 完成**：本地禁止执行任何 `aarch64` 交叉编译（不要跑 `cargo zigbuild` / `cross` / `aarch64-linux-gnu-gcc`）。本地只跑 host `cargo test -p flux-core -p flux-led -p flux-mod`；改完代码推送到当前分支 → 等待 GitHub Actions CI 绿灯 → 用 `tools/adb-update.ps1` 拉取 CI 产物刷入 Pocket AIS 实机验证。
2. **安全边界**：绝不写入内部 eMMC `/dev/mmcblk0`；不运行 `--dump-frame`、不读取 PNG 截图；不直接 push `main` 或自行合并 PR。
3. **零回归**：不破坏已验证正常的 DC（Flycast）、Sega CD、PS1、NeoGeo 等平台；退出 Wayland 沙箱后 `ps` 确认零残留进程。

## 任务清单

### Task 1 — NDS 真 BIOS 自动软链 & 闪退复测
1. 在 Pocket AIS 实机检查 `/mnt/sdcard/Bios/` 中用户刚放入的 NDS BIOS 文件名与字节大小（标准真 BIOS 大小：`nds_bios_arm7.bin` / `bios7.bin` = 16,384 bytes，`nds_bios_arm9.bin` / `bios9.bin` = 4,096 bytes，`nds_firmware.bin` / `firmware.bin` = 262,144 bytes）。
2. 修改 `crates/flux-core/src/launcher.rs` 的 `nds` 启动准备逻辑：
   - 若 `/run/emmc-storage/roms/bios/` 存在标准大小（16,384 B）的 `nds_bios_arm7.bin` 或 `bios7.bin`，自动软链（或拷贝）为 `/run/emmc-storage/.config/drastic/system/nds_bios_arm7.bin`；
   - 若存在标准大小（4,096 B）的 `nds_bios_arm9.bin` 或 `bios9.bin`，自动软链（或拷贝）为 `/run/emmc-storage/.config/drastic/system/nds_bios_arm9.bin`；
   - 若存在标准大小（262,144 B）的 `nds_firmware.bin` 或 `firmware.bin`，自动软链为 `/run/emmc-storage/.config/drastic/system/nds_firmware.bin`；
   - 不满足标准大小的文件不盲目覆盖，避免把坏 BIOS 塞给 DraStic。
3. 实机运行 DraStic 确认已加载真 BIOS，并复测《马力欧卡丁车 DS》原闪退位置；如仍闪退，记录完整日志与根因。

### Task 2 — 修复 PSP 黑屏 & Ports 黑屏
1. 在 Pocket AIS 实机抓取 `psp`（`ppsspp`）与 `ports`（如 `Celeste64.sh`）当前启动日志，查明黑屏根因。
2. 优先验证切入 M12 刚落地的 **Weston Wayland 沙箱（`wayland = true`）** 是否直接修复黑屏与音频/手柄问题（对于 `ports`，注意检查 PortMaster 脚本是否依赖 `WAYLAND_DISPLAY` / `SDL_VIDEODRIVER=wayland` 或特定路径/库）。
3. 修复 `config/platforms.toml` 与 `crates/flux-core/src/launcher.rs`，实机确认 PSP 与 Ports 均能正常出画、出声、操作并干净退出回 FluxUI。

### Task 3 — 修复 N64 声音卡顿
1. 在 Pocket AIS 实机抓取 `n64`（`mupen64plus_next_libretro.so`）运行帧率与 ALSA 日志。
2. 在 `crates/flux-core/src/launcher.rs` 的 `n64` 启动准备中写入面向 RK3562 4×A53 的 core options（例如 `mupen64plus-cpucore = "dynamic_recompiler"`、`mupen64plus-EnableFBEmulation = "False"`、`mupen64plus-43screensize = "320x240"`、`mupen64plus-ThreadedRenderer = "True"` 等；如有必要同步对比 `/run/emmc-sys/usr/lib/libretro/` 中是否存在 `parallel_n64_libretro.so` 并择优）。
3. 实机确认 N64 画面正常且音频流畅不卡顿。

### Task 4 — 外置模拟器统一热键：长按 `BACK` 退出 + 短按 `HOME` 弹出对应模拟器菜单
用户明确需求：**所有外置模拟器支持长按 `BACK` 退出回 FluxUI，短按 `HOME` 弹出该模拟器自带菜单**。
1. 先在 Pocket AIS 实机核对 `BACK` 与 `HOME` 两个按键在 `evdev`（`BTN_*` / `KEY_*`）和 `/dev/input/js0` 中的确切键码与按钮索引（不要猜测）。
2. **长按 `BACK` 退出（全外置模拟器通用）**：
   - 在 `crates/flux-app` 启动外置模拟器的后台按键监听线程中（当前仅监听 `HOME+START` 长按 1.5s），新增 **单独长按 `BACK`（约 1.2s–1.5s）** 触发 `cancel_flag` 干净退出外置模拟器并返回 FluxUI（同时保留 `HOME+START` 兜底；短按 `BACK` 绝不误触发）。
3. **短按 `HOME` 弹出对应模拟器自带菜单**：
   - **RetroArch 外置核心（N64 / PCE / 街机 / Saturn 等）**：在 `CHROOT_RETROARCH_CFG_CONTENT` 中配置短按 `HOME` 直接弹出/关闭 RetroArch 菜单（注意确认 `input_menu_toggle_btn` 与 `input_enable_hotkey_btn` 不冲突，使单按 `HOME` 即可唤起菜单）。
   - **DraStic（NDS）**：在 `drastic.gptk` / `config/drastic.cfg` 中将 `HOME` 映射为 DraStic 菜单键。
   - **PPSSPP（PSP）**：在 PPSSPP `controls.ini`（或初始化补丁）中将 `HOME` 映射为 `Pause` 菜单键。
   - **Flycast（DC）**：在 `emu.cfg` / 输入配置中将 `HOME` 映射为 Flycast 菜单键。
4. 实机逐类抽测确认：短按 `HOME` 能弹出对应模拟器菜单、长按 `BACK` 能干净退出并返回 FluxUI 且无残留进程。

## 交付与验收
1. 本地跑通 `cargo test -p flux-core -p flux-led -p flux-mod`（补充 NDS BIOS 软链、N64 core options 与新热键逻辑的单元测试，0 warning）。
2. 推送 `fix/m12.5-bios-psp-ports-n64-hotkeys` 到 GitHub，等待 GitHub Actions CI 全绿。
3. 用 `tools/adb-update.ps1` 拉取 CI 产物刷入 Pocket AIS 实机验收 Task 1–4。
4. 更新本文件 `docs/HANDOFF.md`（写明实机验收日志、CI Run 链接、提交 SHA，将 `Active Owner` 切回 `Gemini-Web`），打开指向 `main` 的 PR。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

- **Branch**: `fix/m12.5-bios-psp-ports-n64-hotkeys`
- **PR**: https://github.com/dengzhan007/FluxUI/pull/17
- **CI Run (all green)**: https://github.com/dengzhan007/FluxUI/actions/runs/50431333593 (host `cargo test --workspace` + `aarch64-unknown-linux-gnu` build)
- **Host Tests**: `cargo test -p flux-core -p flux-led -p flux-mod` — 23 passed, 0 failed, 0 warnings (`flux-core` 14, `flux-led` 2, `flux-mod` 7).

### 实机验收与根因汇总（Pocket AIS RK3562）
1. **Task 1（NDS 真 BIOS 软链 & 闪退复测）**：
   - 修复：`sync_nds_real_bios` 扫描宿主 `/mnt/sdcard/Bios`（及 `/mnt/sdcard/BIOS`、`/run/emmc-storage/roms/bios`），按精确字节数校验后自动软链到 `/run/emmc-storage/.config/drastic/system/`。
   - 实机确认：`nds_bios_arm7.bin`（16,384 B）与 `nds_bios_arm9.bin`（4,096 B）已成功软链至 `/storage/roms/bios/nds_bios_arm7.bin` 与 `nds_bios_arm9.bin`；`/mnt/sdcard/BIOS/firmware.bin` 为 131,072 B（非标准 262,144 B），已按约束跳过未覆盖。
   - 复测结果：《马力欧卡丁车 DS》在加载真 ARM7/ARM9 BIOS 后仍于同一位置发生 `Segmentation fault ./drastic "$@"`（`nds_firmware.bin` 缺失或 DraStic r2.5.2.0 Wayland/ROM 兼容问题，需后续更换标准 262,144 B `nds_firmware.bin` 或切换 `melonds_libretro.so` 验证）。
2. **Task 2（PSP & Ports 黑屏）**：
   - 改动：`config/platforms.toml` 已将 `psp` 与 `ports` 切入 `wayland = true`，并在 `launcher.rs` Wayland 清理列表补齐 `ppsspp`、`PPSSPPSDL`、`Celeste64`、`gptokeyb2`。
   - 实机根因（`strace` 实测）：原厂 eMMC SYSTEM 中的 `/usr/lib/libSDL2-2.0.so.0`（及 `glesonly` 版本）链接了 `/usr/lib/librkcrypto.so`，启动时探测 `/dev/tee0..9`（OP-TEE）；因 BaseOS 内核未开启 `/dev/tee0`，`ppsspp`（甚至 `ppsspp --help`）与 PortMaster `sdl_resolution.aarch64` 在初始化阶段即陷入无限 `execve("/bin/sh", ["sh", "-c", "--", "reboot"])` 死循环（`Running in chroot, ignoring request.`），导致画面黑屏。需 BaseOS 侧内核启用 TEE/OP-TEE 或更换无 `librkcrypto` 依赖的 `libSDL2-2.0.so.0` 才能根本解决。
   - 长按 `BACK` 退出在 PSP 与 Ports 下均正常工作，退出后 `ps` 确认零残留进程。
3. **Task 3（N64 声音卡顿）**：
   - 改动：`launcher.rs` 为 `n64` 自动写入 RK3562 调优的 `mupen64plus-next` core options（`dynamic_recompiler`、`320x240`、`EnableFBEmulation = "False"`、`ThreadedRenderer = "True"`、`EnableCopyColorToRDRAM = "Off"`、`EnableCopyDepthToRDRAM = "Off"` 等）。
   - 实机确认：《007 GoldenEye》声音流畅不再卡顿，画面与操作正常（偶有轻微掉帧）。
4. **Task 4（长按 `BACK` 退出 + 短按 `HOME` 菜单）**：
   - 实机键码确认（`/proc/bus/input/devices` `rk3562-joystick`）：`HOME` = `BTN_MODE`（`0x13c`，`js0` btn `10`），`BACK` = `BTN_TRIGGER_HAPPY1`（`0x2c0`，`js0` btn `17`）。
   - 长按 `BACK`（1.3s）退出：`crates/flux-app/src/sdl2/evdev.rs` 新增 `ExternalExitTracker`，实机验证 **NDS / PSP / Ports / N64 / DC** 全数支持长按 `BACK` 干净退出回 FluxUI，零残留进程。
   - 短按 `HOME` 弹出模拟器菜单：
     - **RetroArch（N64 等）**：`input_enable_hotkey_btn = "nul"`、`input_menu_toggle_btn = "10"`、`input_menu_toggle_gamepad_combo = "0"` —— **实机确认正常**。
     - **Flycast（DC）**：生成 `mappings/SDL_rk3562-joystick.cfg` 将 `btn_menu` 改为 `10:btn_menu` —— **实机确认正常**（`HOME` 弹菜单、`BACK` 退出、游戏正常）。
     - **DraStic（NDS）**：已为 `drastic.gptk` 写入 `guide = m` 并在 `flux-launch.sh` 注入含 `guide:b10` 的 `SDL_GAMECONTROLLERCONFIG`，但因 `baseos-emmc-bridge` chroot 内无 `udevd`，Weston 无法热插拔 `gptokeyb` 后创建的 `uinput` 虚拟键盘，导致 `HOME` 仍无效（待后续在 `flux-wayland-run.sh` 中预加载或改由直读手柄按键解决）。
