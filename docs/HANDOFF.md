# FluxUI Handoff — M11.5 (NDS DraStic & Saturn 实机修复)

- **Active Owner**: `Gemini-Web`
- **Branch**: `fix/m11.5-nds-drastic-saturn` (based on `main` @ `95f72497`)
- **Review / Merge Owner**: `Gemini-Web` (PR merged only after explicit user approval)

## 硬性约束（必须遵守）
1. **编译一律在 GitHub Actions CI 完成**：本地禁止执行任何 `aarch64` 交叉编译（不要跑 `cargo zigbuild` / `cross` / `aarch64-linux-gnu-gcc`）。本地只跑 host `cargo check --workspace` 与 `cargo test --workspace`；改完代码推送到当前分支 → 等待 GitHub Actions CI 绿灯 → 用 `tools/adb-update.ps1` 拉取 CI 产物刷入 Pocket AIS 实机验证。
2. **安全边界**：绝不写入内部 eMMC `/dev/mmcblk0`；不运行 `--dump-frame`、不读取 PNG 截图；不直接 push `main` 或自行合并 PR。
3. **回归保护**：已验证正常的 18+ 平台（包括刚修好的 Sega CD、PS1、N64、PSP、Ports）不可回退；只针对 `nds` 与 `ss` 精准修复。

## 实机反馈（PR #14 合并后现状）
- **Sega CD**：已可正常游玩。
- **NDS（DraStic）**：进入游戏后黑屏，按下任意按键即闪退回 FluxUI。
- **Saturn（`yabasanshiro_libretro.so`）**：进游戏白闪一下后全程黑屏无画面，声音极其卡顿。

## 任务清单

### Task 1 — 修复 NDS（DraStic）黑屏 & 按键闪退
1. 先在 Pocket AIS 实机只读排查原厂 DraStic 环境：
   - 查看 `/run/emmc-sys/usr/config/drastic/lib/` 内含哪些 `.so`（重点看是否自带定制版 `libSDL2`）、查看 `config/drastic.cfg` 与 `drastic.gptk`、`ldd /run/emmc-sys/usr/config/drastic/drastic`。
   - 对比原厂 `/run/emmc-sys/usr/bin/start_drastic.sh`（设置 `LD_LIBRARY_PATH=/storage/.config/drastic/lib` 并启动 `gptokeyb -k "drastic" -c "drastic.gptk" --killsignal 15 &`，未强制 `LD_PRELOAD=/usr/lib/libmali.so.1`）与当前 `config/platforms.toml` + `flux-launch.sh`。
2. 临时停掉 FluxUI，在 `adb shell` 下通过 `baseos-emmc-bridge exec` 直接运行 DraStic 并捕获完整 `stdout/stderr` 与退出码，逐项定位：
   - `LD_PRELOAD=/usr/lib/libmali.so.1` 是否与 DraStic 自带 `lib/` 冲突；
   - `SDL_VIDEODRIVER=kmsdrm` / `SDL_AUDIODRIVER=alsa` / `AUDIODEV=plughw:0,0` 在 chroot 下是否导致 EGL/Surface 或音频初始化失败；
   - `drastic.cfg` / `gptokeyb` 映射是否导致按键触发退出或 SDL 输入崩溃。
3. 修复 `crates/flux-core/src/launcher.rs`（注意 `/storage/.config/drastic/flux-launch.sh` 若已存在则更新而非跳过覆盖！）与 `config/platforms.toml`，确保：
   - DraStic 正常出双屏画面且有声音；
   - 手柄按键正常响应不闪退，可正常退出并清理 `gptokeyb`（若启用）返回 FluxUI。

### Task 2 — 修复 Saturn（`yabasanshiro_libretro.so`）黑屏无画面 & 声音卡顿
1. 在 Pocket AIS 实机停掉 FluxUI 后，用 `retroarch -v` 抓取 `yabasanshiro_libretro.so` 在以下配置下的完整日志（重点关注 GL/GLES3 上下文创建、framebuffer/shader 错误与 FPS）：
   - `video_driver = "gl"`（当前 `CHROOT_RETROARCH_CFG_CONTENT` 默认值）vs `video_driver = "glcore"`；
   - `yabasanshiro_videocoretype` / `yabasanshiro_frameskip` / `yabasanshiro_resolution_mode` / `yabasanshiro_sh2coretype` 组合；
   - 顺便检查 `/run/emmc-sys/usr/lib/libretro/` 与 `/run/emmc-sys/usr/bin/` 是否有备选 Saturn 核心或独立模拟器（例如 `kronos`、`beetle_saturn`、`yabasanshiro` standalone）。
2. 根据实测结果在 `crates/flux-core/src/launcher.rs`（如在 `build_chroot_retroarch_cfg(platform_id)` 对 `ss` 单独覆写 `video_driver = "glcore"` 及经实测有效的 core options，避免影响其他平台）和/或 `config/platforms.toml` 落地修复。
3. 若所有原厂 Saturn 核心在 RK3562 + Mali-G52 上均有硬伤，如实记录实测日志、FPS 与根因，不要盲目猜测。

## 交付与验收
1. 本地通过 `cargo check --workspace` 与 `cargo test --workspace`（0 warning）。
2. 推送 `fix/m11.5-nds-drastic-saturn` 到 GitHub，等待 GitHub Actions CI（`Host Check & Test` + `Build Pocket AIS (aarch64)`）全部绿灯。
3. 使用 `tools/adb-update.ps1` 拉取 CI 产物部署到 Pocket AIS，实机验证 NDS 与 Saturn 修复效果，并抽测 Sega CD 无回退。
4. 更新本文件 `docs/HANDOFF.md`（写明实机验证结果、CI Run 链接、提交 SHA，并将 `Active Owner` 切回 `Gemini-Web`），打开指向 `main` 的 PR。

## Execution Report & Open Questions (`Antigravity`)

- **PR**: https://github.com/dengzhan007/FluxUI/pull/15
- **CI Runs**:
  - `50311505899` (`4a269a3`) — `Host Check & Test` + `Build Pocket AIS (aarch64)` 全绿通过
  - `50313983699` (`4c172e5`) — `Host Check & Test` + `Build Pocket AIS (aarch64)` 全绿通过
  - 本次最终移除 `SDL_RENDER_DRIVER=software` 后将触发新一轮 CI，待绿灯后可供审阅。
- **本地验证**：
  - `cargo test -p flux-core -p flux-led -p flux-mod` 全量通过（20 passed, 0 failed, 0 warning）。
  - 注：Windows 宿主默认 `stable-x86_64-pc-windows-gnu` 工具链缺少 `gcc.exe`，编译 `flux-app` 依赖 `ring` 的 C 构建在 CI `ubuntu-latest` 上完成并全绿通过。

### Task 1 实机排查与修复结果（NDS DraStic）
1. **定位到的根因**：
   - `/run/emmc-storage/.config/drastic/system/` 为空：`launcher.rs` 原先调用 BusyBox `cp -rn` 未能将 `/run/emmc-sys/usr/config/drastic/system/` 下的 `drastic_bios_arm7.bin`、`drastic_bios_arm9.bin`、`drastic_bios_readme.txt` 拷入，导致 DraStic 启动即报 `FATAL: Could not load system files.`（黑屏并按键退出）。
   - `config/platforms.toml` 中 `LD_PRELOAD = "/usr/lib/libmali.so.1"` 与 DraStic 自带 `libSDL2-2.0.so.0.3200.8`（2,281,824 bytes，区别于系统 `/usr/lib/libSDL2-2.0.so.0.3200.8` 2,259,344 bytes）冲突，实测触发 `Illegal instruction`（`exit=132`）。
2. **代码修复（`config/platforms.toml` & `crates/flux-core/src/launcher.rs`）**：
   - 移除 `nds` 的 `LD_PRELOAD`，`LD_LIBRARY_PATH` 设为 `/storage/.config/drastic/lib`。
   - `launcher.rs` 改用纯 Rust `copy_missing_files` 拷贝 `system/` 与 `config/` 文件，并新增 `write_exec_script_if_changed` 在每次启动时按内容变更更新 `flux-launch.sh`（支持自动拉起/清理 `gptokeyb`）。
3. **实机验证现状与遗留问题**：
   - 刷入 `50311505899` 后实测：DraStic 不再黑屏闪退，能够加载 `1024x768` 遮罩（`vertical_2.0x_2.0x.png`），按 `SELECT+START` 可退出回 FluxUI（`code=137`），**但中间双屏区域仍呈白屏且长按 `BACK` 无法退出**；补充测试 `SDL_RENDER_DRIVER=software`（`50313983699`）导致 `SIGSEGV`（`code=139`），已回退该变量。
   - 根因判断：`/run/emmc-sys/usr/config/drastic/drastic`（r2.5.2.0 `drastic_adv`）使用 `SDL_CreateRenderer` + `SDL_CreateTexture` 并为原厂 Sway/Wayland 环境构建（日志可见 `swaymsg: command not found`、`show_splash.sh: command not found`、`Got output device -1, frequency 44100`）；在 KMSDRM 下无 `libmali` 时动态纹理无法呈像（仅静态 PNG 遮罩出画），加 `libmali` 则 `Illegal instruction`。原厂 `melonds_libretro.so` 在 RK3562 上实测 15 秒内无法跑完 120 帧且无声。

### Task 2 实机排查结果（Saturn）
对 `/run/emmc-sys` 内所有 Saturn 核心/独立程序进行了实机测试（测试 ROM：`/mnt/sdcard/Roms/SATURN/Panzer Dragoon II Zwei (USA).chd`，BIOS `saturn_bios.bin` MD5 `af5828fdff51384f99b3c4926be27762` 校验一致）：
1. **`yabasanshiro_libretro.so`（v2.6.8）+ `video_driver = "gl"`**（`video_threaded = "false"` 与 `"true"` 均测试）：
   - 成功初始化 GLES 3.2（`ARM / Mali-G52`），但进入渲染后每帧触发内核 `dmesg` 报错：
     `mali ff320000.gpu: error detected from slot 0, job status 0x00000058 (DATA_INVALID_FAULT)`
   - 每次 GPU 故障阻塞约 130ms，导致实际帧率降至 ~7.7 FPS，画面全黑且音频严重卡顿。
2. **`yabasanshiro_libretro.so`（v2.6.8）+ `video_driver = "glcore"`**：
   - 未触发 `DATA_INVALID_FAULT`，成功创建 EGL 共享上下文与 Slang 着色器后端，但在约 13s（`[INFO] [Environ] SET_GEOMETRY: 320x224, Aspect: 1.333`）处稳定触发 `SIGSEGV`（signal 11）崩溃。
3. **独立版 `/usr/bin/yabasanshiro`（`yabasanshiro-sa`，原厂 `es_systems.cfg` 默认核心）**：
   - 原厂 `start_yabasanshiro.sh` 强制使用 `SDL_VIDEODRIVER=wayland` 与 `libmali-bifrost-g52-g24p0-wayland-aarch64.so`。
   - 在 FluxUI 的 KMSDRM 环境下（无论是否加 `LD_PRELOAD=/usr/lib/libmali.so.1`），实机启动后主线程阻塞于 `do_wait`（`/proc/<pid>/task/*/wchan`），不断输出 `Running in chroot, ignoring request.`，表现为黑屏无画面且无法正常退出。
4. **其他 Saturn 核心**：`/run/emmc-sys/usr/lib/libretro/` 下仅存在 `beetle_saturn_libretro.info`、`kronos_libretro.info`、`yabause_libretro.info`，均无对应 `.so` 文件。
- **结论**：原厂 eMMC 预装的所有 Saturn 核心在 RK3562 + Mali-G52 KMSDRM 环境下均有底层驱动/上下文硬伤，`config/platforms.toml` 保持 `retroarch` + `yabasanshiro_libretro.so` 未强行切走。

### 回归抽测
- **Sega CD**（`Sonic CD (USA).chd` + `genesis_plus_gx_libretro.so`）：实机直连 libretro 运行正常（`fps=59.9227Hz`、`audio=44100.0Hz`、`first frame 256x192`），无回退。
