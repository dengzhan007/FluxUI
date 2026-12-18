# M11 Spec：CPU OPP 甜点定频 + Mali-G52 GPU 联动 + NDS DraStic / DC / SS / Sega CD 调通 + 直启 `.zip` 解压

## 背景与目标

基于 M10.5 真机全 21 平台实测（`docs/REAL_DEVICE_TEST_REPORT.md`），本里程碑完成四项高价值升级：
1. **P0 — CPU 动态 OPP 甜点定频/保底频 + Mali-G52 GPU `devfreq` 联动 + 分平台默认性能表**；
2. **P1 — NDS 切换 eMMC 独立版 `DraStic`（免 BIOS 满帧）**；
3. **P2 — DC（Flycast）/ Saturn（YabaSanshiro）/ Sega CD（BRAM）专项调通**；
4. **P3 — 直启核心（`flux-libretro`）`.zip` ROM 自动内存解压**。

> 硬件红线：严禁写入 `/dev/mmcblk0`；严禁引入 `openssl-sys` 或 C 依赖；保持单线程 EGL 上下文与 16.6ms KMSDRM 节拍铁律。

---

## P0 — CPU 动态 OPP 频点 + Mali-G52 GPU `devfreq` 联动 + 分平台默认性能表 (`crates/flux-app/src/ui/hwctrl.rs` & `crates/flux-mod/src/lib.rs`)

Pocket AIS 真机已采集到完整 OPP 频点表：
- **CPU (`policy0` `scaling_available_frequencies`)**：`408000 600000 816000 1008000 1200000 1416000 1608000 1800000 2016000`（9 档，408–2016 MHz）
- **GPU (`/sys/class/devfreq/*gpu*/available_frequencies`)**：`900000000 800000000 700000000 600000000 500000000 400000000 300000000`（7 档，300–900 MHz）

1. **动态 OPP 读取与保底频/甜点频策略（禁止硬编码 kHz）**：
   - 启动/调频时读取 `scaling_available_frequencies`，按目标频率（如 `1416 MHz` / `1608 MHz` / `1800 MHz`）挑选最接近的合法 OPP 频点；
   - **三档性能模式升级（兼顾 H700 稳帧思路与 RK3562 续航）**：
     - `PowerSave`（主菜单/暂停/休眠/超轻平台）：CPU `powersave`（408 MHz，恢复 `scaling_min_freq` 至最低 OPP），GPU `devfreq` 设为 `simple_ondemand`（或 `powersave` 300 MHz）；
     - `Balanced`（常规 2D/掌机平台）：CPU `schedutil` + 写入合理保底最低频（如 `scaling_min_freq` 设为 `>= 1200 MHz` 最接近 OPP，消除轻载掉频引起的瞬时帧时间抖动，`scaling_max_freq` 为最高 OPP），GPU `devfreq` 保持 `simple_ondemand`（最低保底 400 MHz）；
     - `Performance`（3D 平台 / 快进 / 高负载）：CPU `performance`（锁定最高 OPP 2016 MHz），**GPU `devfreq` 同步切换至 `performance`（锁定最高 OPP 900 MHz）**，退出/松开快进后立即随 CPU 一起回落。
   - **可选自定义 CPU 定频覆盖**：支持 `UserPrefs` / Web `/api/system/hardware` 展示当前 CPU 与 GPU 实时频率及调速器，保留去重缓存避免重复写 sysfs。
2. **分平台默认性能档位表（`default_platform_perf(platform_id)`）**：
   - 当用户未手动覆盖 `user_prefs.platform_perf[id]` 且全局为 `Balanced` 时：
     - **默认 `Performance`（CPU 2016 MHz + GPU 900 MHz）**：`psp`、`dc`、`ss`、`n64`、`nds`（melonDS 回退时）
     - **默认 `Balanced`（CPU `schedutil` 1200MHz 保底 + GPU 自动）**：`gb`、`gbc`、`gba`、`gg`、`ngp`、`fc`、`sfc`、`md`、`segacd`、`pce`、`pcecd`、`neogeo`、`fbneo`、`mame`、`ps1`、`ports`
   - 用户的手动 `platform_perf` 覆盖优先级高于内置默认表；主菜单/暂停/休眠依然回落 `PowerSave`（408 MHz + GPU 300 MHz）。

---

## P1 — NDS 切换 eMMC 原厂独立版 `DraStic` (`config/platforms.toml` & `crates/flux-core/src/launcher.rs`)

已确认 eMMC `/run/emmc-sys/usr/config/drastic/` 完整预装了 ARM64 独立版 `drastic`（含 `usrcheat_chs.dat`、`game_database.xml`、`system/`），免外部 BIOS 且性能远超 `melonDS`：

1. 将 `config/platforms.toml` 中 `nds` 默认切换为 `runner = "emmc_bridge"`，调用 `/storage/.config/drastic/drastic`（或参考 `/run/emmc-sys/usr/bin/start_drastic.sh` 的真实启动参数与工作目录 `cd /storage/.config/drastic`）；
2. 在 `execute_launch_plan_cancellable` 为 `nds` 增加首次启动自动初始化：若 `/run/emmc-storage/.config/drastic/drastic` 不存在，从 `/run/emmc-sys/usr/config/drastic/*` 拷贝初始化，同时配置好 SDL KMSDRM + ALSA 环境变量（真机实测 `LD_PRELOAD=/usr/lib/libmali.so.1` 与 `SDL_VIDEODRIVER=kmsdrm` / `SDL_AUDIODRIVER=alsa` 组合及手柄映射，确保《马力欧卡丁车 DS》真实出画且流畅、退出可返回 FluxUI，并受 `HOME + START` 1.5s 强退兜底保护）；
3. 保留 `melonds_libretro.so` 作为 Core Mod 可选项。

---

## P2 — DC / Saturn / Sega CD 专项调通

1. **Dreamcast (`dc`)**：
   - 本地 ADB 排查独立版 `/usr/bin/flycast` 在 chroot 下启动时的真实 EGL/Mali 库加载路径（对比不加 `LD_PRELOAD`、`LD_LIBRARY_PATH=/usr/lib`、`/tmp/mali-gbm` 软链 `libEGL.so.1`/`libGLESv2.so.2` -> `libmali.so.1` 等方案，以及 `flycast_libretro.so` 换 `video_driver = "glcore"` 或关闭 threaded rendering）；
   - 初始化 `/run/emmc-storage/.config/flycast/emu.cfg` 时，将原厂 `backend = pulse` 自动修正为 **`backend = alsa`**，保留 `pvr.AutoSkipFrame = 1`、`rend.Resolution = 240`、`rend.vsync = no`、`ta.skip = 1`，配合 P0 的 `Performance`（CPU 2016MHz + GPU 900MHz）在真机实测《Crazy Taxi》确认能真实出画、不崩溃、帧率可玩且可正常退出。
2. **Sega Saturn (`ss`)**：
   - 为 `yabasanshiro_libretro.so`（chroot RetroArch）写入核心选项（`retroarch-core-options.cfg` 或专属 append 配置）：开启 `yabasanshiro_frameskip = "enabled"`、`yabasanshiro_resolution_mode = "original"`、`yabasanshiro_sh2core = "dynarec"`（以核心实际支持选项名为准），配合 P0 默认 `Performance`（CPU 2016MHz + GPU 900MHz）真机实测《Panzer Dragoon II Zwei》核验画面与流畅度。
3. **Sega CD (`segacd`)**：
   - 在 `flux-libretro` 的 `RETRO_ENVIRONMENT_GET_VARIABLE` 回调中为 `genesis_plus_gx` 增加轻量内置默认核心选项映射（例如 `genesis_plus_gx_bram = "per game"`，或按需提供 `genesis_plus_gx_cd_ram_cart = "disabled"` 等，实测确认哪个选项可让《索尼克 CD》首次启动不再卡在 `RAM cartridge is not initialized` 死胡同并能正常进游戏游玩）。

---

## P3 — 直启核心（`flux-libretro`）`.zip` ROM 自动解压 (`crates/flux-libretro/src/core.rs`)

1. 在 `crates/flux-libretro/Cargo.toml` 复用 workspace 已有的纯 Rust `zip`（`deflate`）依赖（零 C 依赖）；
2. 在 `LibretroCore::load_inner` 中按 libretro 标准检查：当 `rom_path` 后缀为 `.zip`（不区分大小写）且 **`!sys_info.block_extract`** 时：
   - 解析 `sys_info.valid_extensions`（`|` 分隔）挑选 zip 内首个匹配后缀的 ROM 条目（带 Zip Bomb 上限保护如 `128 MiB`，忽略目录与非 ROM 文件）；
   - 若 `!sys_info.need_fullpath`：直接内存解压为 `Vec<u8>` 传给 `retro_load_game`（`RetroGameInfo.data`），零磁盘临时文件；
   - 若 `sys_info.need_fullpath`：解压至 `/tmp/fluxui_rom_cache/<sanitized_name>` 传路径给核心，并在 `LibretroCore::Drop` 时自动删除临时文件；
   - **存档路径不变**：SRAM（`.srm`）与即时存档继续使用原始 `.zip` 文件 stem 命名，避免解压后丢档。
3. 补充纯 Rust 单元测试（验证 `!block_extract` 自动解压、`block_extract == true` 街机核心直通 `.zip` 不解压、无匹配后缀报错优雅回退）。

---

## 验收标准

1. `RUSTFLAGS="-D warnings" cargo test --workspace` 全绿、零警告（含 CPU/GPU OPP 解析与去重单测、分平台默认性能表单测、`flux-libretro` `.zip` 解压单测）；
2. `RUSTFLAGS="-D warnings" cargo check --workspace --target aarch64-unknown-linux-gnu` 零警告，`--profile device` 编译成功；
3. Pocket AIS 真机实测验收并写入 `docs/HANDOFF.md`：
   - CPU `Balanced` 保底频与 `Performance` 锁定 2016 MHz + Mali-G52 GPU 900 MHz 实测验证（含回退主菜单恢复 408 MHz / 300 MHz）；
   - **NDS（DraStic）** 正常出画且流畅可退出；
   - **Sega CD（索尼克 CD）** 正常进游戏不卡 RAM 初始化；
   - **DC / Saturn** 真机实测记录实际出画与帧率改善；
   - **GBA/FC `.zip` ROM** 直启不回退 RetroArch，正常出画且 SRAM 正常读写。
