# FluxUI 真机全功能 ADB 验收清单 (`docs/ACCEPTANCE_CHECKLIST.md`)

面向 **AISLPC Pocket AIS（RK3562 / 1024×768 4:3 / Mali-G52 / Ubuntu GLIBC 2.39 BaseOS）**，供本地 Agent（Antigravity）通过 ADB 逐项实机执行与回填。

## 执行前必读

1. **先刷入最新 `main` 产物**：使用 `tools/adb-update.ps1` 拉取 GitHub Actions `main` 最新 CI 产物刷入 Pocket AIS，并确认 FluxUI 进程正在运行。
2. **禁止写入 eMMC**：全程只读查询 `/run/emmc-sys`、`/sys`、`/proc`，严禁写入 `/dev/mmcblk0`。
3. **截屏规则（重要）**：
   - FluxUI 在 Pocket AIS 上走 **RK3562 KMSDRM + Mali-G52 GLES2** 直出，且启动时主动清零 `/dev/fb0`，**直接读 `/dev/fb0` 会是黑屏**。
   - 对标有 **[需截屏]** 的项目：
     - **UI 静态/布局项**：优先用 `fluxui --dump-frame /tmp/flux_verify` 生成 1024×768 PNG 快照并 `adb pull` 保存至本地 `verify_frames/`；
     - **游戏内缩略图**：实机退出直启游戏后 `adb pull` 存档目录下的 `.state0.png` 核验；
     - **实时画面 / 着色器 / 外置模拟器 / PortMaster**：先探测设备是否具备 DRM 抓屏能力（`which ffmpeg kmsgrab grim 2>&1`）；若设备不支持 DRM 实时抓屏，请在报告中明确标出 `NEED_LIVE_SCREENSHOT_HOOK`，由上游（Gemini-Web）补加 `FLUXUI_TEST_HOOK=1`（`/api/debug/screenshot` + `/api/debug/input`）后复测。
4. **单行命令风格**：所有 ADB 命令均为单行 `;` 分隔的 `adb shell '...'`。

---

## 模块 0：Wi-Fi & 蓝牙打不开专项诊断（最高优先级）**[日志]**

**背景**：真机反馈 Wi-Fi 和蓝牙均无法打开。`crates/flux-app/src/ui/network.rs` 当前仅调用 `nmcli radio wifi on/off` 与 `bluetoothctl power on/off`。

- **ADB 诊断命令**：
  ```sh
  adb shell 'echo "=== RFKILL ==="; rfkill list 2>&1; echo "=== NET ==="; which nmcli wpa_cli connmanctl iw 2>&1; ip -br link 2>&1; nmcli general status 2>&1; nmcli radio all 2>&1; echo "=== BT ==="; which bluetoothctl hciconfig btmgmt 2>&1; hciconfig -a 2>&1; bluetoothctl show 2>&1; echo "=== DAEMONS ==="; ps -ef | grep -E "NetworkManager|wpa_supplicant|bluetoothd|hci|connman" | grep -v grep; echo "=== FLUXUI LOG ==="; tail -n 40 /tmp/fluxui.log 2>/dev/null || true'
  ```
- **额外实测（手动试探开关）**：
  ```sh
  adb shell 'nmcli radio wifi on 2>&1; echo "rc=$?"; bluetoothctl power on 2>&1; echo "rc=$?"'
  ```
- **记录要求**：完整保留输出原文，明确标注失败原因（例如 `nmcli not found` / `rfkill soft blocked` / `No default controller available` / `bluetoothd not running` 等），供上游定向修复。

---

## 模块 1：基础启动、版本、46 平台目录与 ROM 扫描 **[日志/API]**

- **ADB 命令**：
  ```sh
  adb shell 'BIN=$(ls /mnt/sdcard/Frontends/fluxui/bin/fluxui /run/fluxui/bin/fluxui 2>/dev/null | head -n1); echo "BIN=$BIN"; $BIN --version; echo "PLATFORMS=$($BIN --list-platforms --platforms /mnt/sdcard/Frontends/fluxui/config/platforms.toml | wc -l)"; $BIN --scan --platforms /mnt/sdcard/Frontends/fluxui/config/platforms.toml; echo "=== API STATUS ==="; curl -sS http://127.0.0.1:8080/api/status; echo ""'
  ```
- **通过标准**：
  - 进程正常存活，`/api/status` 返回 HTTP 200 JSON；
  - `PLATFORMS >= 46`；
  - `--scan` 正确列出有 ROM 的平台，空平台自动隐藏不干扰首页。

---

## 模块 2：UI 渲染、主题、字号、无图剪影与平台网格 **[API + 需截屏]**

- **ADB 命令（生成 6 张 1024×768 无头快照 + 查询主题/配置）**：
  ```sh
  adb shell 'rm -rf /tmp/flux_verify && mkdir -p /tmp/flux_verify; /mnt/sdcard/Frontends/fluxui/bin/fluxui --dump-frame /tmp/flux_verify --platforms /mnt/sdcard/Frontends/fluxui/config/platforms.toml; ls -lh /tmp/flux_verify/*.png; curl -sS http://127.0.0.1:8080/api/themes; echo ""; curl -sS http://127.0.0.1:8080/api/prefs; echo ""'
  ```
- **拉取快照到本机**：
  ```sh
  adb pull /tmp/flux_verify ./verify_frames
  ```
- **通过标准**：
  - 生成全部 6 张 PNG（`01-dark-main.png` ~ `06-launch-arcade.png`），文件体积非空；
  - 截屏确认：中文字体无乱码/缺字；平台网格右侧显示迷你媒体徽章（卡带/光盘/街机）；无图封面按平台区分卡带/光盘/街机剪影且边界不溢出；
  - `/api/themes` 至少包含 `editorial-dark` 与 `editorial-paper`。

---

## 模块 3：硬件控制、CPU/GPU 调频与摇杆灯 **[日志/API]**

- **ADB 命令**：
  ```sh
  adb shell '/mnt/sdcard/Frontends/fluxui/bin/fluxui --led-test; echo "=== HW GET ==="; curl -sS http://127.0.0.1:8080/api/system/hardware; echo ""; echo "=== SET PERF ==="; curl -sS -X POST -H "Content-Type: application/json" -d "{\"perf_profile\":\"performance\"}" http://127.0.0.1:8080/api/system/hardware; echo ""; sleep 1; echo "CPU_GOV=$(cat /sys/devices/system/cpu/cpufreq/policy0/scaling_governor 2>/dev/null) GPU_GOV=$(cat /sys/class/devfreq/*gpu*/governor 2>/dev/null)"; echo "=== RESTORE BALANCED ==="; curl -sS -X POST -H "Content-Type: application/json" -d "{\"perf_profile\":\"balanced\"}" http://127.0.0.1:8080/api/system/hardware; echo ""'
  ```
- **通过标准**：
  - `--led-test` 正常返回且无 socket 错误；
  - `/api/system/hardware` 返回有效的 `cpu_governor`、`cpu_freq_mhz`、`gpu_governor`、`gpu_freq_mhz`；
  - 切换 `performance` 后恢复 `balanced`，均返回 HTTP 200。

---

## 模块 4：显示校色、护眼蓝光与 BCSH 面板 **[API + 需截屏]**

- **ADB 命令**：
  ```sh
  adb shell 'echo "=== DISPLAY GET ==="; curl -sS http://127.0.0.1:8080/api/system/display; echo ""; echo "=== APPLY PRESET ==="; curl -sS -X POST -H "Content-Type: application/json" -d "{\"preset\":\"warm_eye_care\",\"handheld_color\":\"gba\",\"gb_palette\":\"dmg_green\"}" http://127.0.0.1:8080/api/system/display; echo ""; sleep 1; echo "=== DISPLAY RESET ==="; curl -sS -X POST http://127.0.0.1:8080/api/system/display/reset; echo ""'
  ```
- **通过标准**：
  - `POST /api/system/display` 正确返回 `color_temp=22`、`blue_light="medium"`、`handheld_color="gba"`、`gb_palette="dmg_green"`；
  - `POST /api/system/display/reset` 归零为默认标准值；
  - **视觉项（需截屏/真机确认）**：GLES2 滤镜（`Scanline` / `LcdGrid` / `SharpBilinear`）、动态反射边框、护眼暖黄及 GB/GBA 液晶校色无花屏/编译报错（同步核查 `/tmp/fluxui.log` 无 GL shader compile error）。

---

## 模块 5：游戏库检索、收藏、单游戏核心、重命名联动与 Mod 安装 **[日志/API]**

- **ADB 命令（只读验证）**：
  ```sh
  adb shell 'echo "=== PINYIN SEARCH ==="; curl -sS "http://127.0.0.1:8080/api/library?q=a" | head -c 500; echo ""; echo "=== CORES ==="; curl -sS http://127.0.0.1:8080/api/cores | head -c 500; echo ""; echo "=== MODS ==="; curl -sS http://127.0.0.1:8080/api/mods/installed; echo ""'
  ```
- **ADB 命令（闭环 CRUD 冒烟：上传临时测试 ROM → 收藏 → 单游戏核心 → 重命名 → 删除清理）**：
  ```sh
  adb shell 'curl -sS -X POST -H "X-Platform-Id: gba" -H "X-Filename: _flux_verify_tmp.gba" --data-binary "TESTROM" http://127.0.0.1:8080/api/roms/upload; echo ""; curl -sS -X POST -H "Content-Type: application/json" -d "{\"platform_id\":\"gba\",\"filename\":\"_flux_verify_tmp.gba\",\"new_stem\":\"_flux_verify_renamed\"}" http://127.0.0.1:8080/api/roms/rename; echo ""; curl -sS -X DELETE -H "Content-Type: application/json" -d "{\"platform_id\":\"gba\",\"filename\":\"_flux_verify_renamed.gba\"}" http://127.0.0.1:8080/api/roms; echo ""'
  ```
- **通过标准**：
  - 搜索、核心列表、已安装 Mod 列表均返回 HTTP 200；
  - 临时 ROM 上传 → 重命名 → 删除三步均返回 `{"ok":true,...}`，且 `/mnt/sdcard/Games/GBA/` 无残留 `_flux_verify_*` 文件。

---

## 模块 6：直启核心（含 `.zip` 解压）、外置 Wayland 模拟器与 PortMaster **[日志 + 需截屏]**

- **ADB 命令（直启核心像素出图冒烟，抽测 GBA / SFC / PS1 / FBNeo，至少含 1 个 `.zip` ROM）**：
  ```sh
  adb shell 'BIN=/mnt/sdcard/Frontends/fluxui/bin/fluxui; GBA=$(ls /mnt/sdcard/Games/GBA/*.gba /mnt/sdcard/Games/GBA/*.zip 2>/dev/null | head -n1); [ -n "$GBA" ] && $BIN --smoke-core mgba_libretro.so "$GBA" 2>&1 | tail -n 10; SFC=$(ls /mnt/sdcard/Games/SFC/*.sfc /mnt/sdcard/Games/SFC/*.smc /mnt/sdcard/Games/SFC/*.zip 2>/dev/null | head -n1); [ -n "$SFC" ] && $BIN --smoke-core snes9x2010_libretro.so "$SFC" 2>&1 | tail -n 10'
  ```
- **检查退出自动存档缩略图 & Wayland/PortMaster 脚本**：
  ```sh
  adb shell 'ls -lt /mnt/sdcard/Saves/*/*.state0.png 2>/dev/null | head -n 5; ls -la /mnt/sdcard/Frontends/fluxui/bin/flux-wayland-run.sh /mnt/sdcard/Games/Ports/*.sh 2>/dev/null | head -n 10'
  ```
- **通过标准**：
  - `--smoke-core` 在第 179 帧输出 `verdict=REAL_OUTPUT` 且 `shutdown=false`；
  - 若已有 `.state0.png` 缩略图，确认文件非空且画面正常；
  - **需截屏确认项**：游戏内暂停菜单、TXT/EPUB 攻略阅读器、改键/连发页、快进/倒带 HUD、外置 Wayland 模拟器（NDS/PSP/DC）及 **PortMaster GUI** 中英文排版与 A/B 按键。

---

## 模块 7：云存档（LinkSave / WebDAV）与 Web 运维套件 **[日志/API]**

- **ADB 命令**：
  ```sh
  adb shell 'echo "=== CLOUD PROFILES ==="; curl -sS http://127.0.0.1:8080/api/cloud/profiles; echo ""; echo "=== CLOUD CONFLICTS ==="; curl -sS http://127.0.0.1:8080/api/cloud/conflicts; echo ""; echo "=== LINKSAVE BIN ==="; ls -la /mnt/sdcard/Frontends/fluxui/bin/linksave* 2>&1; echo "=== OPS HEALTH ==="; curl -sS http://127.0.0.1:8080/api/ops/health 2>&1; echo ""'
  ```
- **通过标准**：
  - `linksave_cli` 探测正常且 `/mnt/sdcard/Frontends/fluxui/bin/linksave` 存在可执行；
  - `/api/cloud/conflicts` 返回合法 JSON；
  - `/api/ops/health` 返回时钟、存储读写状态正常（TF 卡非只读）。

---

## 模块 8：休眠节点、充电检测与 DRM 抓屏能力探测 **[日志]**

- **ADB 命令**：
  ```sh
  adb shell 'echo "=== POWER ==="; cat /sys/power/state 2>&1; cat /sys/power/mem_sleep 2>&1; grep -H . /sys/class/power_supply/*/online /sys/class/power_supply/*/status 2>/dev/null; echo "=== INPUT/CAPTURE ==="; ls -l /dev/uinput /dev/dri/card* 2>&1; which ffmpeg grim fbgrab evemu-event 2>&1 || true'
  ```
- **通过标准**：
  - 确认 `/sys/power/mem_sleep` 包含 `[deep]`；
  - 确认 `/dev/uinput` 及抓屏工具可用情况，决定是否需要上游补充 `FLUXUI_TEST_HOOK=1` 实时截屏/按键注入接口。

---

## 验收结果汇总表（由 Antigravity 回填至 `docs/HANDOFF.md`）

| 模块 | 检查项 | 验收方式 | 结果 (`PASS` / `FAIL` / `BLOCKED`) | 关键输出 / 截屏路径 / 备注 |
| --- | --- | --- | --- | --- |
| 0 | Wi-Fi & 蓝牙底层诊断 | 日志 | | |
| 1 | 启动、46 平台目录与扫描 | 日志/API | | |
| 2 | UI、主题、字号、剪影、平台网格 | API + 截屏 | | |
| 3 | 硬件控制、CPU/GPU 调频、摇杆灯 | 日志/API | | |
| 4 | 显示校色、护眼蓝光、BCSH | API + 截屏 | | |
| 5 | 检索、核心选择、重命名、Mod | 日志/API | | |
| 6 | 直启核心、`.zip`、Wayland、PortMaster | 日志 + 截屏 | | |
| 7 | 云存档（LinkSave/WebDAV）、Web 运维 | 日志/API | | |
| 8 | 休眠节点与抓屏/注入能力探测 | 日志 | | |
