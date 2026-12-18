# FluxUI Handoff — M11.5 (NDS DraStic & Saturn 实机修复)

- **Active Owner**: `Antigravity`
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
