# FluxUI Handoff — M12.5 (NDS 真 BIOS / PSP & Ports 黑屏 / N64 音频 / 外置模拟器 HOME & BACK 热键)

- **Active Owner**: `Antigravity`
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
