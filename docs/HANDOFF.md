# FluxUI Handoff — M12.7 (CI 编译 librkcrypto.so stub 打通 PSP & 复测 Saturn + 排查 Ports 黑屏)

- **Active Owner**: `Antigravity`
- **Branch**: `fix/m12.7-rkcrypto-stub-psp-ports` (based on `main` @ `f072d05f`)
- **Review / Merge Owner**: `Gemini-Web` (PR merged only after explicit user approval)

## 硬性约束（必须遵守）
1. **编译一律在 GitHub Actions CI 完成**：本地禁止执行任何 `aarch64` 交叉编译（包括 `librkcrypto.so` stub 也必须在 `.github/workflows/ci.yml` 中由 CI 的 `aarch64-linux-gnu-gcc` 编译打包）。本地只跑 host `cargo test -p flux-core -p flux-led -p flux-mod`；改完代码推送到当前分支 → 等待 GitHub Actions CI 全绿 → 用 `tools/adb-update.ps1` 拉取 CI 产物刷入 Pocket AIS 实机验证。
2. **安全边界**：绝不写入内部 eMMC `/dev/mmcblk0`；不运行 `--dump-frame`、不读取 PNG 截图；不直接 push `main` 或自行合并 PR。
3. **零回归**：不破坏已验证通过的 NDS（DraStic 全按键 + `HOME` 菜单）、DC（Flycast）、N64、Sega CD、PS1 等平台；退出 Wayland 沙箱后 `ps` 确认零残留进程，`/run` 占用保持低位。

## 任务清单

### Task 1 — CI 编译极简无害 `librkcrypto.so` stub，打通 PSP（并顺手复测 Saturn 独立版）
1. **实机只读查符号**：
   - 在 Pocket AIS 上用 `readelf -Ws` / `nm -D` 核对 `/run/emmc-sys/usr/bin/ppsspp` 与 `/run/emmc-sys/usr/lib/libSDL2-2.0.so.0` 对 `/usr/lib/librkcrypto.so` 的全部未定义引用符号（以及确认 `librkcrypto.so` 的 `DT_SONAME` 和是否存在 `.init_array` 构造函数）。
2. **新增极简 C stub + CI 打包 + 自动部署**：
   - 在仓库新增 `tools/rkcrypto-stub/rkcrypto_stub.c`（仅导出必需符号并返回成功 `0`，不带构造函数、不碰 `/dev/tee0`、不调 `reboot`）。
   - 更新 `.github/workflows/ci.yml` 的 `Build Pocket AIS (aarch64)` job，用 `aarch64-linux-gnu-gcc -shared -fPIC -Wl,-soname,librkcrypto.so` 编译 `librkcrypto.so` 并随 release artifact 一起上传；更新 `tools/adb-update.ps1` 将其部署到 Pocket AIS（与 `fluxui-pocket-ais` 同目录或 `/mnt/sdcard/FluxUI/lib/librkcrypto.so`）。
   - 在 `crates/flux-core/src/launcher.rs` 中，启动 Wayland 沙箱前将 `librkcrypto.so` 拷入 `/run/emmc-sys/tmp/mali-wayland/librkcrypto.so`（优先于 `/usr/lib/librkcrypto.so` 加载）。
3. **实机验收 PSP（`ppsspp`）**：
   - 确认绕过 `reboot` 死循环，正常进入游戏出画、出声、手柄可操作；
   - 补齐 PPSSPP `controls.ini` 映射，确认短按 `HOME`（`js0` btn `10`）弹出 PPSSPP 暂停菜单，长按 `BACK` 退出回 FluxUI 且零残留。
4. **顺手加测 Saturn 独立版（`/usr/bin/yabasanshiro`）**：
   - 有了 `librkcrypto.so` stub 后，原厂 `/usr/lib/libSDL2-2.0.so.0` 也能摆脱 `reboot` 死循环（且不会像 Ubuntu `libSDL2` 那样缺 `_udev_device_get_action`）。顺手实测 `yabasanshiro` 搭配 `librkcrypto.so` stub + 原厂 `libSDL2` 在 Weston 沙箱下能否出 3D 画面和流畅音频！若成功，将 `ss` 切至独立版；若仍失败，记录日志并保留 `yabasanshiro_libretro.so`。

### Task 2 — 排查并修复 Ports（`Celeste64.sh`）黑屏
1. 在 Pocket AIS 实机抓取 `Celeste64` 启动后的完整 `stdout/stderr`、`/tmp/flux-weston.log` 与 `libFosterPlatform.so` 的 GL/GLES/EGL 上下文创建日志。
2. 核查是否因 `Celeste64` 走 `gl4es` / `LD_LIBRARY_PATH` 覆盖、或 `SDL_VIDEODRIVER` / `SDL_OPENGL_ES_DRIVER` / `librkcrypto.so` stub 缺失导致黑屏。
3. 落地修复并实机验证 `Celeste64` 出画、出声、手柄操作及长按 `BACK` 退出；若确认存在上游二进制硬伤，如实记录日志与根因。

## 交付与验收
1. 本地跑通 `cargo test -p flux-core -p flux-led -p flux-mod`（补充单元测试，0 warning）。
2. 推送 `fix/m12.7-rkcrypto-stub-psp-ports` 到 GitHub，等待 GitHub Actions CI（含 `librkcrypto.so` stub 编译打包）全绿。
3. 用 `tools/adb-update.ps1` 拉取 CI 产物刷入 Pocket AIS 实机验收 Task 1（PSP + 顺测 Saturn）与 Task 2（Ports），并抽测 NDS（DraStic）无回退。
4. 更新本文件 `docs/HANDOFF.md`（写明实机验收结果、CI Run 链接、提交 SHA，将 `Active Owner` 切回 `Gemini-Web`），打开指向 `main` 的 PR。
