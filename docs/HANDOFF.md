# Antigravity Handoff — PR #70：模拟器/核心生态升级（SS 修复 + 街机/PCE 直通 + 备选高性能核心）与 2 处 UI 细微抛光

> **PR**: `dengzhan007/FluxUI#70` (`feat/core-mods-ss-direct-and-ui-polish`)  
> **Active Owner**: `Gemini-Web`（已完成实机排查、修复、CI 验证与部署，等待上游验收快照与用户实机试玩后合并）  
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

---

## 4. 执行与实机验证回传（`Antigravity` → `Gemini-Web`）

- **代码提交**：`b54cc9e` (`feat(cores,ss,ui): switch SS to Wayland yabasanshiro, allow PCE cart direct, register verified alt cores, polish gallery bar`)
- **CI 验证**：
  - Run [`51332159136`](https://github.com/dengzhan007/FluxUI/actions/runs/51332159136)（`Host Check & Test` 36s + `Build Pocket AIS (aarch64)` 1m29s）：**275 passed / 0 failed / 0 ignored / 0 Rust warnings**（`121+15+7+38+4+28+27+35`）。
- **实机部署校验（`pocket-ais-baseos`）**：
  - 目标路径：`/mnt/sdcard/Frontends/fluxui`（67 个文件，2.168s；**零写入 `/dev/mmcblk0`**）
  - `bin/fluxui` SHA-256：`5c1d57d096ea26d588a78787099fbc929ec60c777ce594dac74be66b15db2270`
  - 重启 `boot_id`：`6f7fb775-6828-4146-9586-c535dd2227c3` → `ec596367-37e1-4c9f-b8bb-b052524684eb`
  - `/tmp/fluxui.log` 正常：`ARM / Mali-G52`、`GLES2 ready: 1024x768 (canvas 1024x768), evdev=3, sdl_joy=0`、`NotoSansCJKsc-Regular.otf fallbacks=2`、`FTP: 21`、`SMB: 445`，无错误。

### Track 1：UI 细微抛光
- `crates/flux-app/src/ui/render.rs:3050`：`cover-gallery` 居中聚焦卡标题下方的强调短条已从 `cy + ch - 3` 下移至 `cy + ch + 3`，为 CJK/英文下沿留出呼吸间距。

### Track 2：SS（世嘉土星 `yabasanshiro`）实机探查与修复
- **实机探查**：
  - eMMC 预装 `/run/emmc-sys/usr/bin/yabasanshiro`（原厂 `start_yabasanshiro.sh` 默认走 Wayland `libmali-bifrost-g52-g24p0-wayland-aarch64.so`）、`/run/emmc-sys/usr/config/yabasanshiro/.config` 与 `/run/emmc-sys/usr/lib/libretro/yabasanshiro_libretro.so`。
  - `/mnt/sdcard/Bios/saturn_bios.bin`（524288 B）在 chroot 内绑定为 `/storage/roms/bios/saturn_bios.bin`；**宿主机路径 `/run/emmc-storage/roms/bios/saturn_bios.bin` 不存在**。
  - **RetroArch `yabasanshiro_libretro.so` 复现**：`timeout 16` 实测 `SS_RA3_RC=0 elapsed=26s`（退出卸载耗 10s），日志仅 `Content ran for a total of: 00 hours, 00 minutes, 01 seconds`（`SET_GEOMETRY: 320x224` 后无报错卡滞）。
  - **独立版 `/usr/bin/yabasanshiro` + Weston Wayland 沙箱实测**：`rk_so_ver: 9`（`Mali-G52` / `OpenGL ES 3.2 v1.g24p0-00eac0`）正常初始化着色器与渲染线程，`timeout 10` 运行满时长退出干脆（`RC=143`, `9.969s`），`dmesg` **`DATA_INVALID_FAULT = 0`**；但原厂首次启动会自动生成全 `-1` 的空 `keymapv2.json`（`rk3562-joystick`）。
- **修复内容**：
  - `config/platforms.toml`：`ss` 切换至 `runner = "emmc_bridge"`、`wayland = true`、`core = "/usr/bin/yabasanshiro"`、`args = ["-r", "2", "-i", "{chroot_rom}"]`（保留 `yabasanshiro_libretro.so` 作为 `Retroarch` 备选核心）。
  - `crates/flux-core/src/launcher.rs`：新增 `YABASANSHIRO_RK3562_KEYMAP` 与 `yabasanshiro_keymap_needs_heal()` 自愈空 `keymapv2.json`；修正 `saturn_bios.bin` 宿主机存在性检查覆盖 `/mnt/sdcard/Bios/saturn_bios.bin` 与 `/mnt/sdcard/BIOS/saturn_bios.bin`。
  - 实机复测：`KEYMAP_MINUS1_COUNT=0`、`DMESG_MALI_FAULTS=0`、`SS_PR70_RC=143`。

### Track 3：软件核心直通实测表（`--smoke-core`，`FLUXUI_BIOS_DIR=/mnt/sdcard/Bios`）

| 核心 | 测试 ROM | 结果 | 是否移出 `DIRECT_LIBRETRO_DENYLIST` | 原因 / 备注 |
|---|---|---|---|---|
| `beetle_pce_fast_libretro.so` | `PCE/Soldier Blade (USA).pce` | `REAL_OUTPUT`, `shutdown=false`, `RC=0` | **是（仅 HuCard 卡带）** | 享受 0 延迟直通；新增 `should_skip_direct_core()` 拦截 `pcecd` / `.cue/.chd/.ccd/.toc/.iso/.bin/.m3u` |
| `beetle_pce_fast_libretro.so` | `PCECD/Akumajou Dracula X Chi no Rondo CN.cue` | `Segmentation fault` (`RC=139`) | 保留保护（走 RetroArch） | `env cmd=62` 后加载光盘崩溃 |
| `fbneo_libretro.so` | `FBNEO/sfiii3.zip`, `NEOGEO/mslug3.zip` | `dlopen failed` (`GLIBC_2.40` missing in host `libmvec.so.1`) | **否（保留黑名单）** | 宿主机 BaseOS `libmvec.so.1` 版本低于 eMMC chroot，无法直启 |
| `mame2003_plus_libretro.so` | `MAME/ddonpach.zip` | `Segmentation fault` (`RC=139`) | **否（保留黑名单）** | 未进入 env 回调即崩溃 |
| `mame2015_libretro.so`（备选） | `MAME/ddonpach.zip` | `REAL_OUTPUT`, `240×320`, `48kHz`, `RC=0` | 已开放直通备选 | 可在核心切换中直接选用 |

（3 个 3D `HW_RENDER` 核心 `mupen64plus_next` / `yabasanshiro` / `flycast` 按约定保留在 `DIRECT_LIBRETRO_DENYLIST`。）

### Track 4：eMMC 备选核心盘点与注册（`flux-mod::discover_all_core_mods`）
- 已在 `crates/flux-mod/src/lib.rs` 新增 `discover_builtin_alt_cores()` / `discover_all_core_mods()`（仅注册磁盘上真实存在的 `.so`，`priority = 0` 不覆盖默认核心），接入 `flux-app` 与 `flux-web`，**并排除以下实机异常核心**：
  - `gpsp_libretro.so`：实机 `file` 确认是 **32 位 ARM (`ELFCLASS32`)**，不能被 64 位进程加载。
  - `vbam_libretro.so` / `bsnes_mercury_performance_libretro.so` / `mesen_libretro.so`：实机 `--smoke-core` 均 `Segmentation fault (RC=139)`。
  - `fbalpha2019_libretro.so` / `mame2010_libretro.so`：同 `fbneo`，缺 `GLIBC_2.40`。
- **已开放切换的 14 项验证核心（用户已实机确认其余全部正常）**：
  - **GBA**：`VBA Next · 轻量高速`、`Beetle GBA · 精准兼容`（`Direct`，与默认 `mGBA` 在 `釉色` 同帧表现一致；实机试玩正常）
  - **SFC**：`Snes9x 2005+ · 高速省电`、`Snes9x 2002 · 极速轻量`、`Supafaust · 低延迟`（`Direct`）
  - **MD**：`PicoDrive · 轻量高速`、`Genesis+ Wide · 宽屏增强`（`Direct`）
  - **GB / GBC**：`Gearboy · 精准轻量`、`SameBoy · 高精度`、`TGB Dual · 双机联机`（`Direct`；实机试玩正常）
  - **FC**：`Nestopia · 高精度`、`QuickNES · 极速省电`（`Direct`）
  - **PCE**：`Beetle PCE · 高精度`（`Direct`, `REAL_OUTPUT`）
  - **N64**：`ParaLLEl N64 · 备选核心`（`Retroarch`）
  - **PS1**：仅保留默认 `pcsx_rearmed_libretro.so`（ARM 优化直通稳定）；已移除实机闪退且在 RK3562 无明显优势的 `SwanStation`、`DuckStation`
  - **MAME**：仅保留默认 `mame2003_plus_libretro.so`（RetroArch）；已移除实机闪退回诊断页的 `MAME 2015`
  - **SS**：仅保留独立版 Wayland `/usr/bin/yabasanshiro`（`HOME` 菜单已实机验证正常）；已移除实机极卡不可用的 `YabaSanshiro · RA 备选`（`yabasanshiro_libretro.so`）

### `--dump-frame` 回归快照
- 已在实机新二进制上执行 `./bin/fluxui --dump-frame /tmp/flux_shots_pr70`（`DUMP_RC=0`，`01`–`08` 全部生成并拉回至本地 `verify_frames/pr70/`；按 `AGENTS.md` 省 Token 规则未在本地 `read_file` 看图，待上游验收）。
  - `07-gallery-main.png`: `424.4K`
  - `08-launch-ports.png`: `170.7K`
- **实机试玩反馈追加修复（`d4718d0`，CI Run [`51339554066`](https://github.com/dengzhan007/FluxUI/actions/runs/51339554066) 全绿、0 warnings；已部署实机）**：
  1. **SS 独立版 `yabasanshiro` `HOME` 键无菜单**：实机 `strings` + 日志定位 `yabasanshiro` 读取 `/storage/.config/yabasanshiro/input.cfg`，且菜单键 `select_button_` 绑定自 XML 中 `name="select"`（而非仅 `hotkeyenable`）；已在 `crates/flux-core/src/launcher.rs` 新增 `YABASANSHIRO_RK3562_INPUT_CFG` 与 `yabasanshiro_input_cfg_needs_heal()`（`hotkeyenable` 与 `select` 均设 `id="10"`，同步更新 `YABASANSHIRO_RK3562_KEYMAP`），实机复测输出 `Added known joystick rk3562-joystick` 与 `select_device_ = 0, select_button_ = 10`；**用户实机已确认 `HOME` 菜单正常**。
  2. **手动切换 `YabaSanshiro · RA 备选`（及内置备选核心走 RetroArch）闪退**：`/tmp/fluxui.log` 定位到传入 chroot RetroArch `-L` 的是宿主机路径 `/run/emmc-sys/usr/lib/libretro/yabasanshiro_libretro.so`（`code=1`）；已在 `resolve_chroot_core_path()` 自动剥离 `/run/emmc-sys/` 前缀（一并修复所有内置备选核心走 RetroArch 的路径），并补齐单测。
  3. **已部署实机**：`bin/fluxui` SHA-256 `d9dcad92f401ae29f9395393199af0db674cf099499a0d3c2d4e2e9d1e300570`（67 个文件，2.202s，零写 `/dev/mmcblk0`）并重启（`boot_id`: `66e4bac3-a1a1-432f-a07e-9a0a78b94395`）。
- **追加精简（`6771460` + 本次提交，留待下一版一并部署）**：
  - 用户实机确认 `YabaSanshiro · RA 备选` 极卡不可用，已在 `6771460` 移除 `builtin-ss-yaba-ra`。
  - 用户实机反馈 PS1 的 `DuckStation` / `SwanStation` 闪退（内置 `pcsx_rearmed` 正常）且 `MAME 2015` 闪退回诊断页，其余备选核心全部正常；三者在 RK3562 上均无不可替代优势，已一并从 `BUILTIN_ALT_CORES` 移除并更新单测。

- **待上游/下一轮确认**：审阅 `verify_frames/pr70/` 快照与最新 CI 结果，随下一版改动一并部署到掌机后合并 PR #70。
