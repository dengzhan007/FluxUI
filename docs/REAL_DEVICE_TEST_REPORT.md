# FluxUI 全 21 平台端到端真机实测报告 (`docs/REAL_DEVICE_TEST_REPORT.md`)

- **测试分支**：`fix/all-platform-compat-launch`（PR #13，未合并）
- **测试构建**：GitHub Actions CI Run `#50293371239`（Commit `f0d4a21`），通过 `tools/adb-update.ps1` 完整同步至 `/mnt/sdcard/Frontends/fluxui/`（未写入 `/dev/mmcblk0`）
- **测试设备**：AISLPC Pocket AIS（RK3562，1024×768，Mali-G52，BaseOS + `baseos-emmc-bridge`）
- **测试时间**：2026-12-18

---

## 1. 部署一致性核验

部署前已通过 `adb-update.ps1` 校验 `bin/fluxui` SHA256 (`32abc1ede2ec566741b694f0ae9648d43f681cd0cc0125d6785b7066311fe364`)，并在机内确认 `md5sum` 与修改时间：

```text
33405118e456e0abc630ca27487add38  /mnt/sdcard/Frontends/fluxui/bin/fluxui
e257550e11572c111b7278071541d86f  /mnt/sdcard/Frontends/fluxui/config/platforms.toml
-rwxr-xr-x    1 root     root       6004080 Dec 18 04:18 /mnt/sdcard/Frontends/fluxui/bin/fluxui
-rwxr-xr-x    1 root     root          6037 Dec 18 04:18 /mnt/sdcard/Frontends/fluxui/config/platforms.toml
```

测试前已停止后台 `fluxui` 进程（原 PID `294`），释放 KMSDRM master 占用；每项外置模拟器测试最多运行 8 秒后清理进程，确保设备恢复可用。

---

## 2. 画面有效性检测规则升级

`crates/flux-app/src/main.rs` `--smoke-core` 已升级为同时统计：
- `unique_colors`：帧缓冲中不同 RGB (`px & 0x00FF_FFFF`) 颜色数
- `non_black`：非纯黑像素数 (`rgb != 0x000000`)
- `non_white`：非纯白像素数 (`rgb != 0x00FFFFFF`)

判定标准：
- **`PASS` (`REAL_OUTPUT`)**：`unique_colors >= 8` 且 `non_black > 0` 且 `non_white > 0`
- **`LOW_COLOR_SCREEN`**：`non_black > 0` 且 `non_white > 0`，但 `unique_colors < 8`（如 GB 4 阶灰度或 180 帧仍在 2–5 色版权/渐变 Logo 阶段）
- **`WHITE_SCREEN`**：`non_black > 0` 且 `non_white == 0`（全白屏）
- **`BLACK_SCREEN`**：`non_black == 0`（全黑屏）

---

## 3. 全 21 平台真机实测总表

> **说明**：
> - `config/platforms.toml` 中除 `psp`、`ports` 为 `emmc_bridge` 外，其余 19 个平台配置为 `runner = "retroarch"`。
> - 运行时 `crates/flux-app/src/ui/ingame.rs` 会先尝试 `try_load_direct_core`（直启 `flux-libretro`）；命中 `DIRECT_LIBRETRO_DENYLIST`（`beetle_pce_fast`、`mame2003_plus`、`fbneo`、`mupen64plus_next`、`yabasanshiro`、`flycast`）或直启加载失败时回退 `chroot RetroArch`（需 `/dev/tty1` stdin，与 `launch.sh` 一致）。

| # | 平台 | 核心 / 模拟器 | 实际路由 | 测试 ROM | 实测指标（180 帧 / 8 秒存活） | 判定 | 关键现象 / 原始日志摘要 |
|---|---|---|---|---|---|---|---|
| 1 | **GB** | `gambatte_libretro.so` | 直启 (`flux-libretro`) | `Zelda no Densetsu...gb` | `160×144`, `59.73Hz`, `unique_colors=3`, `non_black=8823`, `non_white=14249`, `exit=0` | `LOW_COLOR_SCREEN` | GB 本身仅 4 阶灰度，第 179 帧为 3 色标题画面 |
| 2 | **GBC** | `gambatte_libretro.so` | 直启 (`flux-libretro`) | `S 桑塔.gbc` | `160×144`, `59.73Hz`, `unique_colors=13`, `non_black=5854`, `non_white=23040`, `exit=0` | `PASS` | 第 179 帧 `REAL_OUTPUT` (`13` 色) |
| 3 | **GBA** | `mgba_libretro.so` | 直启 (`flux-libretro`) | `黄金太阳2 失落的时代.gba` | `240×160`, `59.73Hz`, `unique_colors=162`, `non_black=38400`, `non_white=38400`, `exit=0` | `PASS` | 第 59/179 帧均 `REAL_OUTPUT` (`162` 色) |
| 4 | **GG** | `genesis_plus_gx_libretro.so` | 直启 (`flux-libretro`) | `Sonic The Hedgehog 2 (World).gg` | `160×144`, `59.92Hz`, `unique_colors=2`, `non_black=23040`, `non_white=23040`, `exit=0` | `LOW_COLOR_SCREEN` | 第 179 帧为 2 色渐变开场（前 60 帧全黑） |
| 5 | **NGP** | `beetle_ngp_libretro.so` | 直启 (`flux-libretro`) | `SNK vs. Capcom...ngc` | `160×152`, `60.25Hz`, `unique_colors=1`, `non_black=0`, `non_white=24320`, `exit=0` | `BLACK_SCREEN` | 第 0 帧全白，第 59/179 帧全黑 (`non_black=0`) |
| 6 | **FC** | `fceumm_libretro.so` | 直启 (`flux-libretro`) | `星际战士.nes` | `256×240`, `60.10Hz`, `unique_colors=5`, `non_black=61440`, `non_white=50599`, `exit=0` | `LOW_COLOR_SCREEN` | 第 179 帧 5 色（含非黑非白），未达 8 色阈值 |
| 7 | **SFC** | `snes9x2010_libretro.so` | 直启 (`flux-libretro`) | `超级玛利欧 耀西岛.sfc` | `256×224`, `60.10Hz`, `unique_colors=2`, `non_black=301`, `non_white=57344`, `exit=0` | `LOW_COLOR_SCREEN` | 第 179 帧为 2 色版权字样 (`non_black=301`) |
| 8 | **MD** | `genesis_plus_gx_libretro.so` | 直启 (`flux-libretro`) | `火枪英雄(2018新dump)(16Mb).bin` | `320×224`, `59.92Hz`, `unique_colors=3`, `non_black=794`, `non_white=71680`, `exit=0` | `LOW_COLOR_SCREEN` | 第 179 帧为 3 色片头文字 (`non_black=794`) |
| 9 | **SEGACD** | `genesis_plus_gx_libretro.so` | 直启失败 → 回退 chroot RA | `Sonic CD (USA).chd` | 直启 `EXIT_CODE=1`；chroot RA `EXITED_EARLY code=1` | `MISSING_BIOS` | 直启报 `retro_load_game returned false`；chroot RA 报 `Unable to open CD BIOS: "/storage/roms/bios/bios_CD_U.bin"` |
| 10 | **PCE** | `beetle_pce_fast_libretro.so` | Denylist → chroot RA | `Soldier Blade (USA).pce` | `ALIVE_8S` (`< /dev/tty1`)；无 tty1 时 `EXITED_EARLY code=1` | `PASS` (`ALIVE_8S`) | `SET_GEOMETRY: 256x240`, `rk3562-joystick` + ALSA `plughw:0,0` 就绪（见第 4 节） |
| 11 | **PCECD** | `beetle_pce_fast_libretro.so` | Denylist → chroot RA | `Akumajou Dracula X...cue` | `ALIVE_8S` (`< /dev/tty1`)；无 tty1 时 `EXITED_EARLY code=1` | `PASS` (`ALIVE_8S`) | `SET_GEOMETRY: 256x240`, `syscard3.pce` 存在且正常加载 |
| 12 | **NEOGEO** | `fbneo_libretro.so` | Denylist → chroot RA | `mslug3.zip` | `ALIVE_8S` | `PASS` (`ALIVE_8S`) | 自动加载 `/storage/roms/bios/neogeo.zip`，`No missing files, proceeding` |
| 13 | **FBNEO** | `fbneo_libretro.so` | Denylist → chroot RA | `sfiii3.zip` | `ALIVE_8S` (`< /dev/tty1`)；无 tty1 时 `EXITED_EARLY code=1` | `PASS` (`ALIVE_8S`) | `640x480 60.00Hz`, `rk3562-joystick` + ALSA `plughw:0,0` 就绪 |
| 14 | **MAME** | `mame2003_plus_libretro.so` | Denylist → chroot RA | `ddonpach.zip` | `ALIVE_8S` | `PASS` (`ALIVE_8S`) | `DoDonPachi`, `240x320` 竖屏旋转初始化成功 |
| 15 | **NDS** | `melonds_libretro.so` | 直启 (`flux-libretro`) | `马力欧卡丁车DS.nds` | `256×384`, `59.90Hz`, `unique_colors=1`, `non_black=98304`, `non_white=0`, `exit=0` | `WHITE_SCREEN` | 缺 `bios7.bin`/`bios9.bin`/`firmware.bin` 回退 FreeBIOS，全 180 帧纯白 `0xFFFFFFFF` |
| 16 | **PS** | `pcsx_rearmed_libretro.so` | 直启 (`flux-libretro`) | `Bloody Roar II.cue` | `512×480`, `60.00Hz`, `unique_colors=26`, `non_black=5735`, `non_white=245760`, `exit=0` | `PASS` | 第 179 帧 `REAL_OUTPUT` (`26` 色) |
| 17 | **N64** | `mupen64plus_next_libretro.so` | Denylist → chroot RA | `007 - GoldenEye...n64` | `ALIVE_8S` (`< /dev/tty1`)；无 tty1 时 `EXITED_EARLY code=139` | `PASS` (`ALIVE_8S`) | 注：FluxUI 当前未传 `LD_PRELOAD=/usr/lib/libmali.so.1`，默认走 `Mesa softpipe`（见第 4 节） |
| 18 | **PSP** | `ppsspp` | `emmc_bridge` | `1521 - 战神-奥林匹斯之链...iso` | `ALIVE_8S` | `PASS` (`ALIVE_8S`) | 携带 `LD_PRELOAD=/usr/lib/libmali.so.1` + `kmsdrm` + `alsa` 稳定存活 |
| 19 | **SATURN** | `yabasanshiro_libretro.so` | Denylist → chroot RA | `Panzer Dragoon II Zwei (USA).chd` | `EXITED_EARLY code=1` | `MISSING_BIOS` | 缺 `/storage/roms/bios/saturn_bios.bin` / `sega_101.bin` / `mpr-17933.bin` |
| 20 | **DC** | `flycast_libretro.so` | Denylist → chroot RA | `Crazy Taxi (USA).chd` | `EXITED_EARLY code=139` (`SIGSEGV`) | `CRASH` | 无论是否加 `LD_PRELOAD=libmali.so.1` 均在 `SET_INPUT_DESCRIPTORS` 后 segfault（详见第 5 节） |
| 21 | **Ports** | `/bin/bash` (`Celeste64.sh`) | `emmc_bridge` | `Celeste64.sh` | `ALIVE_8S` | `PASS` (`ALIVE_8S`) | `/storage/roms/ports/Celeste64.sh` 正常启动并存活 |

---

## 4. 关键调用命令与原始错误日志摘录

### 4.1 `launcher.rs` chroot RetroArch 的两项关键发现
1. **必须绑定 `/dev/tty1` 作为 stdin**：不带 `< /dev/tty1` 时，`pce`/`pcecd`/`fbneo`/`n64`/`dc` 在 `linuxraw` 下报：
   ```text
   [ERROR] [Video] Cannot initialize input driver. Exiting...
   [ERROR] Fatal error received in: "video_driver_init_internal()"
   ```
   带 `< /dev/tty1` 后，`[INFO] [LinuxRaw] Device name is "rk3562-joystick".` 正常初始化。
2. **chroot RetroArch 当前未注入 `LD_PRELOAD=/usr/lib/libmali.so.1`**：
   - 当前 FluxUI 调用（无 `LD_PRELOAD`）：
     ```text
     [INFO] [GL] Vendor: Mesa, Renderer: softpipe.
     [INFO] [GL] Version: OpenGL ES 3.1 Mesa 24.3.4.
     ```
   - 对比加了 `LD_PRELOAD=/usr/lib/libmali.so.1` 后（如 N64）：
     ```text
     arm_release_ver: g24p0-00eac0, rk_so_ver: 7
     plugin_start_gfx
     ```
     RetroArch 才会使用硬件 `Mali-G52`（OpenGL ES 3.2）而非 CPU `softpipe`。

### 4.2 缺 BIOS / 失败平台原始日志
- **SEGACD**：
  - 直启命令：`/mnt/sdcard/Frontends/fluxui/bin/fluxui --platforms /mnt/sdcard/Frontends/fluxui/config/platforms.toml --smoke-core genesis_plus_gx_libretro.so "/mnt/sdcard/Roms/SEGACD/Sonic CD (USA).chd"` → `smoke-core: load error: retro_load_game returned false` (`EXIT_CODE=1`)
  - 回退 chroot RetroArch 命令：`/usr/sbin/baseos-emmc-bridge exec /usr/bin/retroarch -v --appendconfig /tmp/fluxui-retroarch-append.cfg -L /usr/lib/libretro/genesis_plus_gx_libretro.so "/storage/roms/SEGACD/Sonic CD (USA).chd"`
  - 原始报错：`[libretro ERROR] Unable to open CD BIOS: "/storage/roms/bios/bios_CD_U.bin".`
- **SATURN (`ss`)**：
  - 调用命令：`/usr/sbin/baseos-emmc-bridge exec /usr/bin/retroarch -v --appendconfig /tmp/fluxui-retroarch-append.cfg -L /usr/lib/libretro/yabasanshiro_libretro.so "/storage/roms/SATURN/Panzer Dragoon II Zwei (USA).chd"`
  - 原始报错：
    ```text
    [libretro WARN] /storage/roms/bios/saturn_bios.bin NOT FOUND
    [libretro ERROR] We are missing the bios, ABORTING
    ```
- **NDS**：
  - 调用命令：`/mnt/sdcard/Frontends/fluxui/bin/fluxui --platforms /mnt/sdcard/Frontends/fluxui/config/platforms.toml --smoke-core melonds_libretro.so "/mnt/sdcard/Roms/NDS/马力欧卡丁车DS.nds"`
  - 原始输出：
    ```text
    Missing bios/firmware in system directory. Using FreeBIOS.bios7.bin, bios9.bin, firmware.bin
    smoke-core: frame 0 size=256x384 unique_colors=1 non_black=98304 non_white=0 verdict=WHITE_SCREEN shutdown=false
    smoke-core: frame 179 size=256x384 unique_colors=1 non_black=98304 non_white=0 verdict=WHITE_SCREEN shutdown=false
    ```
- **NGP**：
  - 调用命令：`/mnt/sdcard/Frontends/fluxui/bin/fluxui --platforms /mnt/sdcard/Frontends/fluxui/config/platforms.toml --smoke-core beetle_ngp_libretro.so "/mnt/sdcard/Roms/NGP/SNK vs. Capcom - The Match of the Millennium (World) (En,Ja).ngc"`
  - 原始输出：
    ```text
    smoke-core: frame 0 size=160x152 unique_colors=1 non_black=24320 non_white=0 verdict=WHITE_SCREEN shutdown=false
    smoke-core: frame 179 size=160x152 unique_colors=1 non_black=0 non_white=24320 verdict=BLACK_SCREEN shutdown=false
    ```

---

## 5. Dreamcast (DC) 三方案对比实测

测试 ROM：`/storage/roms/DC/Crazy Taxi (USA).chd`（机内 `/mnt/sdcard/Bios/dc/` 仅含 `vmu_save_*.bin` 与 `data/`，无 `dc_boot.bin`）：

| 方案 | 实际调用命令 | 结果 | 原始错误摘要 |
|---|---|---|---|
| **1. `flycast_libretro.so` (chroot RA, +`libmali`)** | `/usr/sbin/baseos-emmc-bridge exec /usr/bin/env LD_PRELOAD=/usr/lib/libmali.so.1 /usr/bin/retroarch -v --appendconfig /tmp/fluxui-retroarch-append.cfg -L /usr/lib/libretro/flycast_libretro.so "/storage/roms/DC/Crazy Taxi (USA).chd"` | `EXITED_EARLY code=139` (`CRASH`) | 成功识别 `Vendor 'ARM' Renderer 'Mali-G52' Version 'OpenGL ES 3.2'` 及 `glBlitFramebuffer test successful`，但在 `[Environ] SET_INPUT_DESCRIPTORS` 后段错误 (`139`) |
| **2. `flycast2021_libretro.so` (chroot RA, +`libmali`)** | `/usr/sbin/baseos-emmc-bridge exec /usr/bin/env LD_PRELOAD=/usr/lib/libmali.so.1 /usr/bin/retroarch -v --appendconfig /tmp/fluxui-retroarch-append.cfg -L /usr/lib/libretro/flycast2021_libretro.so "/storage/roms/DC/Crazy Taxi (USA).chd"` | `EXITED_EARLY code=139` (`CRASH`) | 同样在 `SET_INPUT_DESCRIPTORS` / `content_history.lpl` 后段错误 (`139`) |
| **3. 独立 `/usr/bin/flycast` (+`LD_PRELOAD=/usr/lib/libmali.so.1`)** | `/usr/sbin/baseos-emmc-bridge exec /usr/bin/env LD_PRELOAD=/usr/lib/libmali.so.1 SDL_VIDEODRIVER=kmsdrm SDL_AUDIODRIVER=alsa /usr/bin/flycast "/storage/roms/DC/Crazy Taxi (USA).chd"` | `EXITED_EARLY code=133` (`CRASH`) | `Window creation failed: Can't load EGL/GL library on window creation.` / `Fatal error : Cannot initialize the graphics API (switcher.cpp : 90)` |

`dmesg` 末尾记录：
```text
[ 1128.904590] rockchip-dmc dmc: Get wrong frequency, Request 780000000, Current 798000000
```

**结论**：当前固件下 DC 的三个可用二进制（`flycast_libretro.so`、`flycast2021_libretro.so`、`/usr/bin/flycast`）均无法真实出画。

---

## 6. RK3562 CPU 与 GPU 频点表

```text
=== CPU (/sys/devices/system/cpu/cpufreq/policy0/scaling_available_frequencies) ===
408000 600000 816000 1008000 1200000 1416000 1608000 1800000 2016000

=== GPU (/sys/class/devfreq/*gpu*/available_frequencies) ===
900000000 800000000 700000000 600000000 500000000 400000000 300000000
```
