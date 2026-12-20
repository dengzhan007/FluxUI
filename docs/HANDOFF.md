# FluxUI Handoff — PR #37 修复项实机复测（Wi-Fi / Cloud / Ops / Cores / Test Hook）

- **Active Owner**: `Gemini-Web`
- **Branch**: `chore/handoff-reverify-pr37` (based on `main` @ `ab938386`, includes PR #37 @ `1ef9f7fd`)
- **Spec / Checklist**: `docs/ACCEPTANCE_CHECKLIST.md`
- **Review / Merge Owner**: `Gemini-Web` (PR merged only after explicit user approval)

## 已合并修复清单（`main` @ `1ef9f7fd` / PR #37）
1. **P0 Wi-Fi BusyBox BaseOS 适配** (`crates/flux-app/src/ui/network.rs`)：无 `nmcli` 时自动回退到 `/sys/class/rfkill/rfkill*` + `/sys/class/net/wlan0/flags` + `/usr/sbin/baseos-wifi-load` + `ip link set wlan0 up/down` + `ip -4 addr show wlan0` + `wpa_supplicant`/`wpa_cli`/`iw` + `udhcpc`。
2. **P0 蓝牙缺失驱动提示优化** (`crates/flux-app/src/ui/network.rs`, `render.rs`)：无 `bluetoothctl`/BlueZ 时界面与状态栏明确显示 `当前固件未启用蓝牙` / `当前固件不支持` / `当前固件未安装蓝牙驱动/BlueZ，暂不支持蓝牙`。
3. **P0 `linksave` v0.0.9 JSON 探测修复** (`crates/flux-cloud/src/linksave.rs`)：容错解析字符串 `"version": "0.0.9"` 及 `"features"`，新增 `/mnt/sdcard/Frontends/fluxui/bin/linksave` 探测路径。
4. **P0 `/api/ops/health` 补齐** (`crates/flux-web/src/ops.rs`)：聚合 `clock` + `storage` 健康状态，消除 404。
5. **P1 `/api/cores` eMMC 核心路径** (`crates/flux-core/src/platform.rs`)：默认扫描新增 `/run/emmc-sys/usr/lib/libretro`。
6. **P1 Web 设置热重载实时调频与亮度** (`crates/flux-app/src/ui/mod.rs`)：`reload_seq` 触发时立即调用 `hwctrl::apply_backlight_pct` 和 `hwctrl::apply_perf_profile_for_context`。
7. **P2 `FLUXUI_TEST_HOOK=1` 实机调试接口** (`canvas.rs`, `ui/mod.rs`, `flux-web/src/lib.rs`)：
   - `GET /api/debug/screenshot` → 返回当前渲染帧 1024×768 PNG（未启用时返回 404）；
   - `POST /api/debug/input` → 注入按键 `{"action":"start"}` 或批量 `{"actions":["start","down","a"]}`。
8. **P2 底部键帽 `L2/R2` 防截断** (`crates/flux-app/src/ui/render.rs`)：动态测量多字符键帽宽度。

## 硬性约束
- **禁止本地交叉编译**：直接拉取 `main` 最新 GitHub Actions `aarch64` 产物并用 `tools/adb-update.ps1` 部署。
- **安全边界**：绝不写入 `/dev/mmcblk0`；不直接 push `main` 或自行合并 PR；临时截屏放在本地 `verify_frames/`（不提交二进制图片至 git）。

## 派单复测步骤（请按顺序执行）

1. **部署最新 `main` CI 产物**：等待 `main` (`ab938386`) 的 `Build Pocket AIS (aarch64)` Artifact 就绪，使用 `tools/adb-update.ps1` 刷入 Pocket AIS。
2. **确认核心 API 修复**（普通模式启动即可）：
   - `GET /api/cloud/profiles`：验证 `linksave.installed == true` 且识别出 `version: "0.0.9"`；
   - `GET /api/ops/health`：验证 HTTP 200 且包含 `clock` 与 `storage` 字段；
   - `GET /api/cores`：验证 `emmc_cores` 非空（列出 `/run/emmc-sys/usr/lib/libretro/*.so`）；
   - `POST /api/system/hardware` 切换 `perf_profile: "performance"`，随后检查 CPU/GPU governor 是否实际变化，测完恢复 `balanced`。
3. **启用 `FLUXUI_TEST_HOOK=1` 执行实时界面 + Wi-Fi/蓝牙复测**：
   - 临时以 `FLUXUI_TEST_HOOK=1` 重启 FluxUI（测完恢复默认不带该变量启动）：
     - `GET /api/debug/screenshot` 拉取主界面 PNG → 核验底栏 `L2/R2` 不再截断为 `L2/…`；
     - `POST /api/debug/input` 注入按键进入 `START → 系统菜单 → Wi-Fi 网络`：
       - 抓取 Wi-Fi 界面截图；
       - 按 `A` 切换 Wi-Fi 开关（开 → 扫描附近 SSID 列表 → 关 → 再开），验证 `/sys/class/rfkill/rfkill0/soft`、`ip link show wlan0` 与 UI 列表实时同步；
     - 返回系统菜单进入 `蓝牙设备`：
       - 抓取蓝牙界面截图，核验显示 `当前固件未启用蓝牙` / `当前固件不支持`；按 `A` 核验底部提示清晰无崩溃。
4. **回填复测报告并交还持球权**：
   - 在下方 `## Re-verification Report (Antigravity)` 填写各项结果（PASS/FAIL、关键输出、本地截屏核验结论）；
   - 将顶部 `Active Owner` 改回 `Gemini-Web`，提交并推送到 `chore/handoff-reverify-pr37`。

## Re-verification Report (Antigravity)

- **测试固件 / CI Run**: `main` @ `ab9383860309d7a3b35c6bb5a97229f5f9a45e9a`（含 PR #37 @ `1ef9f7fd`），GitHub Actions Run `50571412753`，SHA256 `24162463a1262f4031c7d6b494929585ab2a26b69fa27779144bfa87a876dfc4`（通过 `tools/adb-update.ps1 -RunId 50571412753 -NoReboot` 部署至 `pocket-ais-baseos`，未本地交叉编译，未写入 `/dev/mmcblk0`）。
- **复测汇总表**:

| 编号 | 复测项 | 方式 | 结果 | 关键输出 / 截屏核验 |
| --- | --- | --- | --- | --- |
| R1 | `/api/cloud/profiles` (`linksave` v0.0.9) | API | `PASS` | HTTP 200；`linksave_cli.installed=true`，`bin_path="/mnt/sdcard/Frontends/fluxui/bin/linksave"`，`version="0.0.9"`，解析出 20 项 `features`（注：实际 JSON 字段名为 `linksave_cli`）。 |
| R2 | `/api/ops/health` | API | `PASS` | HTTP 200；`healthy=true`，`ok=true`，含 `clock`（`rtc_present=true`, `timezone="Asia/Shanghai"`）与 `storage`（`status="healthy"`, `device="/dev/mmcblk1p4"`, `fs_type="vfat"`, `write_probe_ok=true`）。 |
| R3 | `/api/cores` (`emmc_cores`) | API | `PASS` | HTTP 200；`emmc_cores` 返回 **119** 个 `/run/emmc-sys/usr/lib/libretro/*_libretro.so` 核心。 |
| R4 | `/api/system/hardware` 实时调频 + 亮度热重载 | API + sysfs | `PASS` | `POST` `{"perf_profile":"performance","brightness_pct":80}` 后，`scaling_governor` 从 `powersave`→`performance`（`408000`→`2016000` kHz），GPU devfreq 从 `simple_ondemand`→`performance`（`300`→`900` MHz），背光从 `128`→`204`；恢复 `balanced` + `50` 后回落为 `powersave` / `408000` / `simple_ondemand` / `128`。 |
| R5 | `FLUXUI_TEST_HOOK=1` 抓屏 + 按键注入 | API + 截屏 | `PASS` | 普通模式 `GET /api/debug/screenshot` 返回 HTTP 404；启用 `FLUXUI_TEST_HOOK=1` 后返回 1024×768 PNG（`reverify_home.png`, 243,992 B），`POST /api/debug/input` 单键与批量 `actions` 注入正常响应。测完已恢复无 `FLUXUI_TEST_HOOK` 启动（`TEST_HOOK_ABSENT`）。 |
| R6 | 底栏 `L2/R2` 键帽完整显示 | 截屏 | `PASS` | 本地核验 `verify_frames/reverify_home.png`：底栏完整显示 `L2/R2 跳转`，无截断。 |
| R7 | Wi-Fi 开关 / 扫描 / SSID 列表（BaseOS 链路） | UI + 截屏 + sysfs | `PASS` | 初始关闭态 `wlan0` DOWN（`reverify_wifi_01.png`）；按 `A` 开启后 `rfkill0/soft=0`、`wlan0` UP，扫出 **7 个真实 SSID**（`CMCC-t9P4-5G`, `luckydog`, `luckydog_5G`, `CMCC-t9P4`, `CMCC-sJ29-5G-FAST`, `CMCC-sJ29-5G-FAST_5G_EXT`, `CU_s28X`，见 `reverify_wifi_02_on.png`）；再按 `A` 关闭后 `rfkill0/soft=1`、`wlan0` DOWN（`reverify_wifi_03_off.png`）；重新开启后恢复 `rfkill0/soft=0`、`wlan0` UP。 |
| R8 | 蓝牙页固件不支持提示 | UI + 截屏 | `PASS` | 本地核验 `verify_frames/reverify_bt_01.png` 与 `reverify_bt_02_pressed.png`：右上角显示 `当前固件未启用蓝牙`，`蓝牙电源` 行显示 `当前固件不支持`；按 `A` 后底部提示 `当前固件未安装蓝牙驱动/BlueZ，暂不支持蓝牙`，无崩溃。 |

- **遗留 / 新发现问题**:
  1. **（轻微/体验）热重载唤醒延迟**：`POST /api/system/hardware` 触发 `reload_seq` 后，约 2s 时 sysfs 尚未变化，需等空闲主循环周期唤醒（数秒内）才完成调频与亮度写入；后续可考虑通过 `eventfd`/管道或缩短空闲等待以即时生效。
  2. **（轻微/视觉）Wi-Fi 列表加密图标缺字**：`verify_frames/reverify_wifi_02_on.png` 中 SSID 左侧锁形图标在 `/usr/share/baseos/boot-cjk.ttc` 中缺失，渲染为方框豆腐块；建议改用矢量小锁或 ASCII/已存在字形。
  3. **（轻微/外观）蓝牙页左下角残留提示**：刚从 Wi-Fi 开启态切入蓝牙页时，底部 toast 短暂残留 `Wi-Fi 已开启`，按 `A` 后被蓝牙不支持提示覆盖，属正常 toast 超时行为但可按需在切页时清空。
  4. **（环境说明）**：本地未提交的 `tools/adb-update.ps1`、`adb-update.ps1` 与 `verify_frames/` 均未纳入本次提交。
