# Antigravity Handoff — PR #70：模拟器/核心生态升级（SS 修复 + 街机/PCE 直通 + 备选高性能核心）与 2 处 UI 细微抛光

> **PR**: `dengzhan007/FluxUI#70` (`feat/core-mods-ss-direct-and-ui-polish`)  
> **Active Owner**: `Antigravity`（需实机 `adb` 探查 eMMC 核心、复现 SS 日志并验证 `--smoke-core`）  
> **安全红线**: 严禁静默写入内部 eMMC `/dev/mmcblk0`；只允许部署到 `/mnt/sdcard/Frontends/fluxui`；PR 验收完回写本文件，**不要自行合并 PR #70**。

---

## 1. 上游已完成改动（`Gemini-Web`）

- **`crates/flux-app/src/ui/launch_fx.rs`**：已新增 `port_box_bounds()` 精确计算现代移植收藏盒（无封面 `276:336` 竖盒、自适应封面、原图模式）的实际边界，将 `render_port_fx_fast` 外圈光晕收贴至真实盒面并改为双层柔和光环，补齐 `port_box_bounds_fits_tactile_and_cover_aspects_tightly` 单测。

---

## 2. Antigravity 四条执行任务（按顺序推进）

### Track 1：补齐最后 1 处 UI 细微抛光（`render.rs`）
- 在 `crates/flux-app/src/ui/render.rs` 的 `cover-gallery`（`ListStyle::Carousel`）居中聚焦卡标题绘制处：
  - 当前强调短条绘制在 `cy + ch - 3`，在 `07-gallery-main.png` 中略微贴近中文字符下沿。
  - 改为下移至 `cy + ch + 3`（或将标题文字上移 `3px`），保证中文/英文下缘与蓝条留出清晰呼吸间距。

### Track 2：SS（世嘉土星 `yabasanshiro`）启动失败实机定位与修复
当前 `config/platforms.toml` 中 `ss` 指向 `runner = "retroarch"` + `core = "yabasanshiro_libretro.so"`（且在 `ingame.rs` `DIRECT_LIBRETRO_DENYLIST` 中），同时 `crates/flux-core/src/launcher.rs` 已保留了 `plan.platform_id == "ss"` 的 **Wayland 独立版 `yabasanshiro` 沙箱分支**（会拷贝 `/run/emmc-sys/usr/config/yabasanshiro/.config` 并自动传 `-b /storage/roms/bios/saturn_bios.bin`）。

**请先在 Pocket AIS 实机执行只读探查（严禁盲猜）**：
1. 检查 eMMC 实际预装的土星核心与独立二进制：
   ```sh
   ls -la /run/emmc-sys/usr/lib/libretro/*yaba* /run/emmc-sys/usr/lib/libretro/*saturn* /run/emmc-sys/usr/lib/libretro/*kronos* 2>&1
   ls -la /run/emmc-sys/usr/bin/*yaba* /run/emmc-sys/usr/config/yabasanshiro* 2>&1
   ```
2. 检查 TF 卡土星 ROM 与 BIOS 现状：
   ```sh
   ls -la /mnt/sdcard/Games/SATURN /mnt/sdcard/Games/SS /mnt/sdcard/Bios/*saturn* /mnt/sdcard/Bios/*sega* 2>&1
   ```
3. 抓取当前 RetroArch 启动 `yabasanshiro_libretro.so` 的 `--verbose` 完整 stderr 与退出码（重点观察是缺 `.so`、Mali-G52 KMS `video_driver = "gl"` GLES3 上下文初始化失败、还是缺 BIOS / ROM 格式问题）。
4. 若 eMMC 存在独立版 `/usr/bin/yabasanshiro`（类似 `ppsspp` / `flycast` / `drastic`），实测经 `baseos-emmc-bridge` Wayland 沙箱启动的表现与帧率；若仅存在 libretro 核心，则定位并修复 RetroArch 配置/选项（例如 `glcore` / 核心选项 / BIOS 路径）。
5. 确定最稳方案后更新 `config/platforms.toml`（及必要时的 `launcher.rs`）并补齐对应单测，确保 Pocket AIS 实机真实启动土星游戏正常出画面、可正常退出返回 FluxUI。

### Track 3：推进软件核心直通（`pce` / `cps1`/`cps2`/`cps3` / `neogeo` / `fbneo` / `mame`）
当前 `crates/flux-app/src/ui/ingame.rs:404-411` 的 `DIRECT_LIBRETRO_DENYLIST` 拦截了 3 个纯软件渲染核心：
- `beetle_pce_fast_libretro.so`（`pce` / `pcecd`）
- `fbneo_libretro.so`（`cps1` / `cps2` / `cps3` / `neogeo` / `fbneo`）
- `mame2003_plus_libretro.so`（`mame`）

**实机验证与解禁步骤**：
1. 先查阅 `git log -S DIRECT_LIBRETRO_DENYLIST -p` 确认当初加入黑名单的历史原因。
2. 在 Pocket AIS 实机使用内置 `--smoke-core` 逐一实测（开启 `FLUXUI_LIBRETRO_LOG=1` 打印未处理的 env cmd）：
   ```sh
   FLUXUI_LIBRETRO_LOG=1 /mnt/sdcard/Frontends/fluxui/bin/fluxui --smoke-core beetle_pce_fast_libretro.so <PCE_ROM>
   FLUXUI_LIBRETRO_LOG=1 /mnt/sdcard/Frontends/fluxui/bin/fluxui --smoke-core fbneo_libretro.so <CPS_OR_NEOGEO_ZIP>
   FLUXUI_LIBRETRO_LOG=1 /mnt/sdcard/Frontends/fluxui/bin/fluxui --smoke-core mame2003_plus_libretro.so <MAME_ZIP>
   ```
3. **判定与修复**：
   - 若直接返回 `verdict=REAL_OUTPUT` 且 `shutdown=false`（180 帧稳定，画面/音频正常），则将其从 `DIRECT_LIBRETRO_DENYLIST` 移除，让对应平台享受 0 延迟内嵌直通、原生暂停菜单、即时存档相册、金手指、时光回溯与 HOME 挂起。
   - 若某核心报 `BLACK_SCREEN` / `LoadGameFailed` / 崩溃：结合 `FLUXUI_LIBRETRO_LOG=1` 输出在 `crates/flux-libretro/src/core.rs` 补齐缺失的 `environment_cb` / `default_core_variable`（例如 BIOS 路径、街机 dipswitch/frameskip、或 pixel format / rotation 回调），加单测并复测至 `REAL_OUTPUT` 后再移除黑名单；若确认某核心存在硬性不兼容则保留在黑名单并记录实证原因。
   - **保留 3 个 3D `HW_RENDER` 核心**（`mupen64plus_next_libretro.so`、`yabasanshiro_libretro.so`、`flycast_libretro.so`）在 `DIRECT_LIBRETRO_DENYLIST` 中。

### Track 4：盘点 eMMC 备选/高性能核心并扩充 Core Mods（`gba` / `sfc` / `md` / `n64` / `ps1` / `gb`）
1. 在 Pocket AIS 实机盘点全部原生预装核心：
   ```sh
   ls -1 /run/emmc-sys/usr/lib/libretro/*.so | sort
   ```
2. 重点核对以下 6 个主力平台的备选/高性能核心是否已预装在 eMMC 中：
   - **GBA**：`gpsp_libretro.so`（极速省电/高帧率）、`vba_next_libretro.so`、`mgba_libretro.so`（当前默认）
   - **SFC**：`snes9x2005_plus_libretro.so` / `snes9x2005_libretro.so`、`snes9x2010_libretro.so`（当前默认）
   - **MD**：`picodrive_libretro.so`（轻量高速）、`genesis_plus_gx_libretro.so`（当前默认）
   - **N64**：`parallel_n64_libretro.so`、`mupen64plus_next_libretro.so`（当前默认）
   - **PS1**：`swanstation_libretro.so` / `duckstation_libretro.so`、`pcsx_rearmed_libretro.so`（当前默认）
   - **GB/GBC**：`sameboy_libretro.so` / `gearboy_libretro.so` / `tgbdual_libretro.so`、`gambatte_libretro.so`（当前默认）
3. 对 eMMC 实机确认存在的备选核心：
   - 软件核心用 `--smoke-core` 抽验直通可用性（确认不黑屏、不崩溃）。
   - 在 FluxUI 的内置 Core Mods / 平台核心切换清单中注册这些已验证存在的备选核心（保持默认核心稳定不变，用户可在游戏详情/设置中一键切换高性能或高精度核心，附中文简介标签如「高速省电」「高精度」）。

---

## 3. 验收与回传要求

完成后推送至 `feat/core-mods-ss-direct-and-ui-polish`，并在本文件追加 **执行与实机验证回传**，包含：
1. GitHub Actions CI 状态（`Host Check & Test` 全绿、0 warnings + `Build Pocket AIS (aarch64)` 成功）。
2. 实机部署校验（仅写 `/mnt/sdcard/Frontends/fluxui`，零写 `/dev/mmcblk0`）。
3. **SS 世嘉土星**：实机探查结果、根因、修复方式与实机试玩结果。
4. **直通核心实测表**：`beetle_pce_fast` / `fbneo` / `mame2003_plus` 的 `--smoke-core` 结论及是否已移出 `DIRECT_LIBRETRO_DENYLIST`。
5. **备选核心清单**：eMMC 实机盘点结果与已开放切换的核心列表。
6. **`--dump-frame` 回归**：确认 `07-gallery-main.png`（标题蓝条下移）与 `08-launch-ports.png`（光晕紧贴竖版收藏盒）视觉 PASS。
