# FluxUI Handoff — 全功能真机 ADB 回归验收 & Wi-Fi / 蓝牙故障排查

- **Active Owner**: `Gemini-Web`
- **Branch**: `chore/device-acceptance-audit` (based on `main` @ `727cba04`)
- **Spec / Checklist**: `docs/ACCEPTANCE_CHECKLIST.md`
- **Review / Merge Owner**: `Gemini-Web` (PR merged only after explicit user approval)

## 硬性约束（必须遵守）
1. **编译一律在 GitHub Actions CI 完成**：本地禁止执行任何 `aarch64` 交叉编译；直接通过 `tools/adb-update.ps1` 拉取 `main` 最新 CI 产物刷入 Pocket AIS 后执行验收。
2. **安全边界**：绝不写入内部 eMMC `/dev/mmcblk0`；不直接 push `main` 或自行合并 PR；临时测试 ROM（`_flux_verify_*`）测完必须删除清理。
3. **截屏确认要求（用户本次特别授权）**：
   - 对于无法仅靠日志/API 确认的视觉与界面功能（UI 渲染、无图剪影、平台网格、中文字体、游戏缩略图、着色器/校色、PortMaster GUI 等），按 `docs/ACCEPTANCE_CHECKLIST.md` 生成并拉取截屏确认。
   - 注意 Pocket AIS 走 KMSDRM + Mali-G52 GLES2 且已清零 `/dev/fb0`，不要用 `fbgrab` / `cat /dev/fb0`（会是黑屏）；请优先用 `--dump-frame`、`.state0.png` 及探测设备实际可用的 DRM 抓屏工具。若实机缺少实时 DRM 抓屏手段，请在报告中标明 `NEED_LIVE_SCREENSHOT_HOOK`，由 `Gemini-Web` 补充 `FLUXUI_TEST_HOOK=1` 调试接口。

## 派单任务（请按顺序执行）

1. **刷入最新 `main` CI 产物**：用 `tools/adb-update.ps1` 将 `main` 最新构建包部署到 Pocket AIS 并确认 FluxUI 正常启动。
2. **优先执行模块 0（Wi-Fi & 蓝牙打不开专项诊断）**：完整记录 `rfkill`、`nmcli`、`wpa_cli`、`ip -br link`、`bluetoothctl`、`hciconfig`、后台守护进程及 `/tmp/fluxui.log` 输出，定位无法开启开关的确切底层原因。
3. **逐项执行 `docs/ACCEPTANCE_CHECKLIST.md` 模块 1 ~ 模块 8**：
   - 每项均通过 ADB 实机执行；
   - 日志/API 可判定的直接记录关键返回结果；
   - 无法仅凭日志确认的视觉/界面项，执行截屏并保存（或标明需要 `FLUXUI_TEST_HOOK=1`）。
4. **回填执行报告并交还持球权**：
   - 将完整验收汇总表、Wi-Fi/蓝牙诊断原文、发现的 Bug 列表及截屏核验结论回填到本文件下方 `## Execution Report (Antigravity)`；
   - 将顶部 `Active Owner` 改回 `Gemini-Web`，提交并推送到 `chore/device-acceptance-audit`。

## Execution Report (Antigravity)

- **测试固件 / CI Run**:
  - Branch `main` CI run `50506523089` (commit `727cba0`)
  - Artifact: `fluxui-pocket-ais` (7 files pushed to `/mnt/sdcard/Frontends/fluxui`)
  - Verified SHA256: `7f8b91b539f9cac6e45751282dd95c411b4d549e254244c6bf9c6ded623d1833`
  - 设备重启后实跑进程: `PID=307`, `/mnt/sdcard/Frontends/fluxui/bin/fluxui` (`FluxUI 0.1.0`)

- **Wi-Fi & 蓝牙诊断原文**:
  ```text
  === RFKILL ===
  sh: rfkill: not found
  === NET TOOLS ===
  /usr/sbin/wpa_cli
  /usr/sbin/iw
  /sbin/ip
  === IP LINK ===
  BusyBox v1.36.1 (2025-11-23 14:32:18 UTC) multi-call binary. (不支持 -br 选项)
  === NMCLI GENERAL ===
  sh: nmcli: not found
  === NMCLI RADIO ===
  sh: nmcli: not found
  === BT TOOLS ===
  (无 bluetoothctl / hciconfig / btmgmt)
  === HCICONFIG ===
  sh: hciconfig: not found
  === BLUETOOTHCTL SHOW ===
  sh: bluetoothctl: not found
  === DAEMONS ===
  150 root 0:00 [sdhci]  (无 NetworkManager / wpa_supplicant / bluetoothd / connman)
  === MANUAL TOGGLE ===
  sh: nmcli: not found
  nmcli_rc=127
  sh: bluetoothctl: not found
  bt_rc=127
  === HARDWARE / BASEOS STACK ===
  ip link show:
    1: lo: <LOOPBACK,UP,LOWER_UP>
    2: wlan0: <BROADCAST,MULTICAST> mtu 1500 qdisc noop state DOWN
  /sys/class/rfkill/rfkill0: name=phy0 type=wlan state=1 soft=0 hard=0
  /sys/class/bluetooth: (空目录)
  /run/wifi-driver: aic8800
  /run/wifi-status: unconfigured
  lsmod: aic8800_fdrv (536576), aic8800_bsp (98304)
  可用工具: /usr/sbin/wpa_supplicant, /usr/sbin/wpa_cli, /usr/sbin/iw, /sbin/udhcpc
  BaseOS 原生脚本: /usr/sbin/baseos-wifi-connect, /usr/sbin/baseos-wifi-load
  /lib/firmware/aic8800/: fmacfwbt_8800d80_u02.bin, fmacfwbt_8800d80_h_u02.bin (有固件但无 BT 模块/守护进程)
  === FLUXUI LOG ===
  FluxUI GPU: ARM / Mali-G52
  FluxUI SNTP startup sync skipped/offline: 所有 NTP 服务器均不可达: ... Temporary failure in name resolution
  FluxUI GLES2 ready: 1024x768 (canvas 1024x768), evdev=3, sdl_joy=0
  ```
  - **根因结论**：
    1. **Wi-Fi**：Pocket AIS BaseOS 是 BusyBox v1.36.1 环境，**无 `nmcli` / `NetworkManager` / `rfkill` CLI**。实际使用 `aic8800_fdrv` + `wlan0`（`rfkill0` 未锁定 `soft=0 hard=0`）+ `wpa_supplicant` / `wpa_cli` / `iw` / `udhcpc` 及 `/usr/sbin/baseos-wifi-connect`。`crates/flux-app/src/ui/network.rs` 仅调用 `nmcli radio wifi on/off` 导致 `rc=127`。
    2. **蓝牙**：BaseOS 当前**无 `bluetoothctl` / `hciconfig` / `btmgmt` / `bluetoothd`**，无 BT 内核模块加载且 `/sys/class/bluetooth` 为空（仅有固件文件）。`network.rs` 调用 `bluetoothctl power on/off` 导致 `rc=127`。

- **模块 0 ~ 8 验收汇总表**:

| 模块 | 检查项 | 验收方式 | 结果 | 关键输出 / 截屏路径 / 备注 |
| --- | --- | --- | --- | --- |
| 0 | Wi-Fi & 蓝牙底层诊断 | 日志 | `FAIL` | `nmcli`、`bluetoothctl`、`hciconfig`、`rfkill` 均不存在（`rc=127`）；BaseOS 实际走 `wpa_supplicant`/`iw`/`baseos-wifi-connect`；BT 无内核模块与守护进程 |
| 1 | 启动、46 平台目录与扫描 | 日志/API | `PASS` | `BIN=/mnt/sdcard/Frontends/fluxui/bin/fluxui`，`PLATFORMS=46`，`/api/status` HTTP 200（`game_count=26`, `platform_count=46`）；注：手动 `--scan` 未传 ROM 根目录时显示 `active_platforms=0/46` |
| 2 | UI、主题、字号、剪影、平台网格 | API + 截屏 | `PASS` | `--dump-frame` 生成全部 6 张 PNG（159K~340K），已拉取至本地 `verify_frames/` 核验：中文无缺字、平台网格 46 平台 4 页且右侧迷你媒体徽章清晰、卡带/光盘/街机无图剪影与启动动画无溢出；`/api/themes` 含 `editorial-dark`、`editorial-paper` |
| 3 | 硬件控制、CPU/GPU 调频、摇杆灯 | 日志/API | `PARTIAL` | 切换到 `/mnt/sdcard/Frontends/fluxui` 后 `--led-test` 返回 `sent LED beat test to baseos-ledd` (`rc=0`)；但 `POST /api/system/hardware` 切 `performance` 后 `CPU_GOV` 仍为 `powersave`、`GPU_GOV` 仍为 `simple_ondemand`（未实际写入调频节点） |
| 4 | 显示校色、护眼蓝光、BCSH | API + 截屏 | `PASS` (API) / `NEED_LIVE_SCREENSHOT_HOOK` | `POST /api/system/display` 返回 `color_temp=22, blue_light=medium, handheld_color=gba, gb_palette=dmg_green`；reset 正常归零；`/tmp/fluxui.log` 无 GL shader 编译错误；实时滤镜/校色画面因设备无 DRM 抓屏工具需 `FLUXUI_TEST_HOOK=1` |
| 5 | 检索、核心选择、重命名、Mod | 日志/API | `PASS` | `/api/library?q=a`、`/api/cores`（返回空数组，eMMC 核心位于 `/run/emmc-sys/usr/lib/libretro` 而非预期路径）、`/api/mods/installed` 均 HTTP 200；`_flux_verify_tmp.gba` 上传→重命名→删除全 `{"ok":true}` 且无残留 |
| 6 | 直启核心、`.zip`、Wayland、PortMaster | 日志 + 截屏 | `FAIL` (FBNeo) / `NEED_LIVE_SCREENSHOT_HOOK` | `mgba_libretro.so` 正常加载（`240x160 Rgb565`，frame 179 `BLACK_SCREEN`, `shutdown=false`）；`snes9x2010_libretro.so` 正常加载（`256x224 Rgb565`，frame 179 `LOW_COLOR_SCREEN`, `shutdown=false`）；**`fbneo_libretro.so` 加载失败**：`libmvec.so.1: version 'GLIBC_2.40' not found`；2 张 `.state0.png` 核验正常；`flux-wayland-run.sh` 不存在；PortMaster 位于小写 `/mnt/sdcard/Roms/ports/Celeste64.sh`；实时画面/暂停菜单/PortMaster 需 `FLUXUI_TEST_HOOK=1` |
| 7 | 云存档（LinkSave/WebDAV）、Web 运维 | 日志/API | `FAIL` | `/mnt/sdcard/Frontends/fluxui/bin/linksave` 存在（2.2MB，`linksave 0.0.9`），但 `/api/cloud/profiles` 报错 `linksave 未返回有效 JSON 结果` 导致 `installed=false`；`/api/cloud/conflicts` HTTP 200 `[]`；**`/api/ops/health` 返回 HTTP 404** `{"error":"unknown ops endpoint"}` |
| 8 | 休眠节点与抓屏/注入能力探测 | 日志 | `PASS` | `/sys/power/state`=`freeze mem`，`/sys/power/mem_sleep`=`s2idle [deep]`；`usb/online=1, battery/status=Full`；`/dev/uinput` 与 `/dev/dri/card0` 存在；无 `ffmpeg`/`grim`/`fbgrab`/`evemu-event`/`kmsgrab`，已确认 **`NEED_LIVE_SCREENSHOT_HOOK`** |

- **发现的问题 / 需要上游修复项**:
  1. **P0 — Wi-Fi/蓝牙控制适配 BaseOS**：`crates/flux-app/src/ui/network.rs` 依赖 `nmcli`/`bluetoothctl`，但 BaseOS 仅有 `wpa_supplicant`/`wpa_cli`/`iw`/`udhcpc` + `/usr/sbin/baseos-wifi-connect`（无 BT 工具链与内核模块）。需改为优先适配 `wpa_cli`/`iw`/`baseos-wifi-connect` + sysfs `/sys/class/rfkill`，蓝牙缺工具链时给出明确“当前固件不支持蓝牙”提示而非静默失败。
  2. **P0 — `/api/cloud/profiles` 解析 `linksave` 输出失败**：`bin/linksave`（`0.0.9`）实际存在且输出包含 `{"action":"version","error":"none","event":"result",...}`，但 FluxUI 误报 `linksave 未返回有效 JSON 结果` 并标记 `installed: false`。
  3. **P0 — `/api/ops/health` 404**：返回 `{"error":"unknown ops endpoint"}`。
  4. **P1 — `fbneo_libretro.so` GLIBC 版本不兼容**：`/run/emmc-sys/usr/lib/libretro/fbneo_libretro.so` 依赖 `GLIBC_2.40`（`libmvec.so.1`），而 BaseOS 为 GLIBC 2.39。
  5. **P1 — `/api/system/hardware` 切换 `performance` 未生效**：返回 HTTP 200 且 `perf_profile` 变为 `performance`，但实机 `cpu_governor` 仍为 `powersave`、`gpu_governor` 仍为 `simple_ondemand`。
  6. **P1 — `/api/cores` 返回空 `emmc_cores`**：实际核心路径为 `/run/emmc-sys/usr/lib/libretro/`，而非 `/run/emmc-sys/lib/libretro`。
  7. **P2 — `NEED_LIVE_SCREENSHOT_HOOK`**：设备无 DRM 实时抓屏工具（`ffmpeg`/`grim`/`fbgrab`/`kmsgrab` 均未安装），请上游补充 `FLUXUI_TEST_HOOK=1`（`/api/debug/screenshot` + `/api/debug/input`）以便后续复测滤镜、暂停菜单、攻略阅读器、改键页与 PortMaster GUI。
  8. **P2 — CLI 工作目录提示 & 小细节**：直接从 `/` 调用 `--led-test` 或 `--scan` 未传 `--platforms`/`--roms-root` 时会报错或显示 `0/46`；Ports 目录实机为小写 `/mnt/sdcard/Roms/ports/`；`01-dark-main.png`/`02-paper-main.png` 底栏 `L2/...` 键位提示轻微截断。

- **截屏确认记录**:
  - 本地拉取路径：`verify_frames/`（未提交二进制图片至 git）：
    - `01-dark-main.png` (304.5K)、`02-paper-main.png` (302.9K)：Editorial Dark / Paper 双主题中文渲染清晰无缺字，卡带无图剪影精致无溢出；底栏 `L2/...` 轻微截断。
    - `03-platform-grid.png` (244.7K)：46 平台 4 页网格，右侧迷你卡带/光盘徽章准确清晰。
    - `04-launch-cart.png` (260.0K)、`05-launch-disc.png` (339.6K)、`06-launch-arcade.png` (159.1K)：卡带插槽、光盘旋转、街机框体启动动画均无溢出。
    - `state0-gb-zelda.png` (15.8K)、`state0-gba-pokemon.png` (32.2K)：实机退出存档缩略图清晰完整。
  - **实时画面截屏项**（滤镜/校色/暂停菜单/攻略/改键/Wayland/PortMaster）：标记 `NEED_LIVE_SCREENSHOT_HOOK`。
