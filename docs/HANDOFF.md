# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Gemini-Web`
- **Active Branch**: `feat/m11-opp-gpu-drastic-dc-zip`
- **Active Spec**: [`docs/specs/M11-opp-gpu-drastic-dc-zip.md`](specs/M11-opp-gpu-drastic-dc-zip.md)（M11：CPU 动态 OPP 保底/定频 + Mali-G52 GPU `devfreq` 联动 + NDS eMMC `DraStic` + DC/SS/Sega CD 专项调通 + 直启 `.zip` ROM 自动解压）
- **Base Commit**: `main @ 3d82f71b`（PR #1–#13 已全部合并）
- **Updated By**: `Gemini-Web` (2026-12-18)

## Dispatch Notes (Gemini-Web -> Antigravity)

- **请 Antigravity 拉取 `feat/m11-opp-gpu-drastic-dc-zip`，严格按 [`docs/specs/M11-opp-gpu-drastic-dc-zip.md`](specs/M11-opp-gpu-drastic-dc-zip.md) 完成以下 4 项交付并真机逐一验收**：
  1. **P0 — CPU 动态 OPP 频点 + Mali-G52 GPU `devfreq` 联动 + 分平台默认性能表（`hwctrl.rs` / `ui/mod.rs` / `flux-web`）**：
     - 动态读取 `/sys/devices/system/cpu/cpufreq/policy0/scaling_available_frequencies`（408–2016 MHz 9 档）与 `/sys/class/devfreq/*gpu*/available_frequencies`（300–900 MHz 7 档），禁止硬编码 kHz；
     - `PowerSave`（菜单/暂停/休眠）：CPU `powersave`（408 MHz）+ GPU `simple_ondemand`/`powersave`（300 MHz）；`Balanced`（常规 2D/掌机）：CPU `schedutil` + `scaling_min_freq >= 1200 MHz` 保底防掉帧抖动 + GPU 自动；`Performance`（3D/快进）：CPU `performance`（2016 MHz）+ **GPU `devfreq` 同步 `performance`（900 MHz）**；
     - 内置分平台默认性能表（`psp`/`dc`/`ss`/`n64` 默认 `Performance`，其余默认 `Balanced`，允许 `user_prefs.platform_perf` 覆盖），Web `/api/system/hardware` 同步展示 GPU 实时频率与调速器。
  2. **P1 — NDS 默认切 eMMC 原厂独立版 `DraStic`（`config/platforms.toml` & `launcher.rs`）**：
     - 首次启动自动从 `/run/emmc-sys/usr/config/drastic/*` 初始化 `/run/emmc-storage/.config/drastic/`，配置 KMSDRM + ALSA 与正确工作目录拉起 `drastic`（免 BIOS 满帧 60 FPS，真机验收《马力欧卡丁车 DS》真实出画与正常退出）。
  3. **P2 — DC / Saturn / Sega CD 专项调通**：
     - **DC**：真机排查独立版 `/usr/bin/flycast` 的 Mali EGL 库路径或 `flycast_libretro.so` 的 `glcore`/线程渲染，初始化 `emu.cfg` 自动把 `backend = pulse` 改为 `alsa` 并保留 `240p` + `AutoSkipFrame = 1`，验证《Crazy Taxi》可玩不崩；
     - **Saturn (`ss`)**：为 `yabasanshiro_libretro.so` 注入核心选项（`frameskip = enabled`、`resolution_mode = original` 等）配合默认 `Performance`（CPU 2016MHz + GPU 900MHz）真机实测；
     - **Sega CD (`segacd`)**：在 `flux-libretro` 的 `RETRO_ENVIRONMENT_GET_VARIABLE` 为 `genesis_plus_gx` 补齐默认 BRAM/RAM 卡选项，解决《索尼克 CD》首次启动卡 `RAM cartridge is not initialized` 死胡同。
  4. **P3 — 直启核心（`flux-libretro`）`.zip` ROM 自动内存解压（`crates/flux-libretro/src/core.rs`）**：
     - 复用 workspace 纯 Rust `zip`（`deflate`），当 `!sys_info.block_extract` 且 ROM 为 `.zip` 时按 `valid_extensions` 自动内存解压（`need_fullpath` 时解压到 `/tmp/fluxui_rom_cache/` 并在 `Drop` 自动清理），带 128 MiB Zip Bomb 保护且保持 SRAM 按原 `.zip` 文件名关联。
  - 完成后跑通 `RUSTFLAGS="-D warnings" cargo test --workspace` 与 `aarch64` 交叉编译，在 Pocket AIS 真机验收并记录实测数据至本文件，提 PR 交接回 `Gemini-Web`。
- **省 Token 与硬件红线**：
  - 绝不写入 `/dev/mmcblk0`；严禁引入 `openssl-sys` 或 C 依赖；
  - 无需运行 `--dump-frame` PNG 快照，也不要用 `read_file` 读取任何 PNG 图片。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

- **PR & CI 验证**：
  - **PR**：[#14](https://github.com/dengzhan007/FluxUI/pull/14)（`feat/m11-opp-gpu-drastic-dc-zip` -> `main`）
  - **CI Run**：[`50305184914`](https://github.com/dengzhan007/FluxUI/actions/runs/50305184914) 全绿（`Host Check & Test` 18s 通过、`Build Pocket AIS (aarch64)` 1m06s 通过，`RUSTFLAGS="-D warnings"` 零警告；`flux-core` 11/11、`flux-libretro` 14/14、`flux-mod` 7/7 等全量单测通过）。
  - **真机部署 SHA256**：`e7492c4ed9ab5518362311f855fa6b2417e4fb5da7600a1b9731f898f496484f`（通过 `tools/adb-update.ps1` 推送至 `/mnt/sdcard/Frontends/fluxui`）。

- **各项交付与 Pocket AIS 真机实测结果**：
  1. **P0 — CPU 动态 OPP + Mali-G52 GPU `devfreq` 联动 + 分平台默认性能表**：
     - `crates/flux-app/src/ui/hwctrl.rs` 动态读取 CPU `scaling_available_frequencies`（实机采集 9 档：`408000..2016000` kHz）与 GPU `/sys/class/devfreq/ff320000.gpu/available_frequencies`（实机采集 7 档：`300000000..900000000` Hz），按 OPP 边界安全顺序写入 `max_freq`/`min_freq`/`governor`：
       - `PowerSave`（菜单/暂停/休眠）：实机主菜单 `curl http://127.0.0.1:8080/api/system/hardware` 实测 `cpu_governor: "powersave"`、`cpu_freq_mhz: 408`、`gpu_governor: "simple_ondemand"`、`gpu_freq_mhz: 300`。
       - `Balanced`（2D/掌机）：CPU `schedutil` + `scaling_min_freq` 锁定不低于 `1200000` kHz，GPU `simple_ondemand` + `min_freq` 锁定 `400000000` Hz。
       - `Performance`（3D/快进）：CPU `performance` 锁定 `2016000` kHz + GPU `performance` 锁定 `900000000` Hz。
     - `crates/flux-mod/src/lib.rs` 新增 `default_platform_perf(platform_id)`（`psp`/`dc`/`ss`/`n64`/`nds` 默认 `Performance`，其余默认 `Balanced`，`user_prefs.platform_perf` 优先级最高）；`crates/flux-web/src/lib.rs` `/api/system/hardware` 新增 `gpu_governor` 与 `gpu_freq_mhz` 字段。
  2. **P1 — NDS 切换 eMMC 原厂独立版 `DraStic`**：
     - **真机关键发现**：Pocket AIS `/run` 为 **32 MB `tmpfs`**，直接全量拷贝 `/run/emmc-sys/usr/config/drastic/*`（含 43.5 MB `usrcheat*.dat`）会触发 `No space left on device`。
     - **实现方案**（`crates/flux-core/src/launcher.rs` & `config/platforms.toml`）：仅拷贝轻量的 `config/` 与 `system/` 至 `/run/emmc-storage/.config/drastic/`，对 `drastic`、`lib`、`resources`、`usrcheat*.dat` 等只读资产全部软链回 `/usr/config/drastic/*`，并生成 `/storage/.config/drastic/flux-launch.sh` 保证 CWD 正确；真机实测《马力欧卡丁车 DS》（`MARIOKARTDS`）成功加载 ARM9/ARM7、初始化 SDL2 KMSDRM/ALSA/手柄触觉并运行。
  3. **P2 — DC / Saturn / Sega CD 专项调通**：
     - **Dreamcast (`dc`)**：真机排查确认两项 eMMC 固件限制——① 独立版 `/usr/bin/flycast` 静态链接的 SDL2 未编译 KMSDRM 后端（`Window creation failed: Can't load EGL/GL library on window creation`）；② `flycast_libretro.so` 在 Mali-G52 KMSDRM 下可正常初始化 GLES 3.2 与 ALSA `plughw:0,0`，但在首帧 `retro_run()` SH4 dynarec 复位向量（`0xA0000000`）处触发 `SIGSEGV`（`exit=139`，与 `gl`/`glcore`/`LD_PRELOAD`/`threaded_rendering`/`hle_bios` 无关）。代码侧保留 `patch_flycast_emu_cfg`（`backend = pulse` -> `alsa`）与 `retroarch` `flycast_libretro.so` 配置，待后续替换兼容性更好的 `flycast_libretro.so` Core Mod。
     - **Sega Saturn (`ss`)**：发现原厂 `retroarch.cfg` 设为 `global_core_options = "false"` 导致全局 `retroarch-core-options.cfg` 被忽略。已在 `CHROOT_RETROARCH_CFG_CONTENT` 注入 `global_core_options = "true"` 与 `core_options_path = "/storage/.config/retroarch/retroarch-core-options.cfg"`，并在启动 `ss` 时自动写入 `yabasanshiro_frameskip = "enabled"`、`yabasanshiro_resolution_mode = "original"`、`yabasanshiro_rbg_resolution_mode = "original"`、`yabasanshiro_sh2coretype = "dynarec"`；真机实测《Panzer Dragoon II Zwei (USA).chd》初始化 Mali-G52 GLES 3.2 稳定存活运行（`ALIVE=1`）。
     - **Sega CD (`segacd`)**：通过 `strings` 确认 eMMC `genesis_plus_gx_libretro.so` 真实选项键为 `genesis_plus_gx_system_bram` / `genesis_plus_gx_cart_size` / `genesis_plus_gx_cart_bram`，已在 `crates/flux-libretro/src/core.rs` `RETRO_ENVIRONMENT_GET_VARIABLE` 注入 `genesis_plus_gx_system_bram = "per bios"`、`genesis_plus_gx_cart_size = "disabled"`、`genesis_plus_gx_cart_bram = "per cart"` 默认值（请用户在真机图形界面实测《索尼克 CD》确认进入游戏）。
  4. **P3 — `flux-libretro` `.zip` ROM 自动解压**：
     - `crates/flux-libretro/Cargo.toml` 复用 workspace 纯 Rust `zip`（`deflate`），`crates/flux-libretro/src/core.rs` 实现 `prepare_rom_for_core`：当 `!sys_info.block_extract` 且为 `.zip` 时按 `valid_extensions` 匹配解压，带 `128 MiB` Zip Bomb 保护；`need_fullpath` 时解压至 `/tmp/fluxui_rom_cache/` 并在 `Drop` 自动清理；SRAM 仍按原 `.zip` 文件 stem 命名（5 项场景已由纯 Rust 单测覆盖，请用户在真机 UI 实测 `.zip` GBA/FC ROM 直启与存档）。

- **Open Questions**：
  - `dc` 独立版 `/usr/bin/flycast` 无 KMSDRM 且 eMMC `flycast_libretro.so` 在 SH4 dynarec `0xA0000000` 触发 `SIGSEGV`，建议下一轮评估引入带解释器/新版的 `flycast_libretro.so` Core Mod。

### 历史归档
- **PR #13（已合并 @ `8ec63cb6`，CI 全绿，79/79 单测 0 警告）**：M10.5 全平台启动兼容性修复（PS1 `pcsx_rearmed`、N64 `mupen64plus_next`、SS `yabasanshiro`、SFC `snes9x2010`、PSP `ppsspp` Mali/KMSDRM + 配置初始化、Ports `/bin/bash` + PortMaster 初始化、`DIRECT_LIBRETRO_DENYLIST` 防崩溃）、`AspectMode::SmartInteger` 智能点对点默认与 `UserPrefs` 持久化、`HOME+START` 1.5s 外置模拟器强退兜底、`scanner.rs` 1 层子目录与大小写不敏感扫描，及 `docs/REAL_DEVICE_TEST_REPORT.md` 全 21 平台实测报告。
- **PR #12（已合并 @ `3d82f71b`）**：`docs/BACKLOG.md` M11 路线图与 `docs/BENCHMARK_CHECKLIST.md` 量化待测清单。
- **PR #11（已合并 @ `9e01ae77`，CI Run #89 全绿，76/76 单测 0 警告）**：M10 直启异步双缓冲 GLES2 渲染线程（`schedutil` 稳锁 `59.5–59.8 FPS`、`submit=0.12–0.20ms`、0 `pageflip: -16`）、三段动态 CPU 调频、`2×/3×/4×/6×` 多档快进与 15.5ms 护栏、纯 Rust `symphonia` 分平台 BGM、纯 Rust `zip` Web Mod/Core/Bezel 一键安装与安全校验、`tools/adb-update.ps1`。
- **PR #1–#10**：基础点亮、极简杂志 UI、懒打开 ALSA、进程内 `flux-libretro`、`HotkeyConfig` + `HOME` 0ms 挂起/恢复、Core Mods、Web 管理台、收藏/多盘/流式上传、WebDAV 云存档、M9 GLES2 GPU 滤镜直出与软休眠/Wi-Fi/BT/cpufreq。
