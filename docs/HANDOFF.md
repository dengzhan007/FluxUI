# FluxUI Handoff — PR #37 修复项实机复测（Wi-Fi / Cloud / Ops / Cores / Test Hook）

- **Active Owner**: `Antigravity`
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

- **测试固件 / CI Run**: (待填写)
- **复测汇总表**:

| 编号 | 复测项 | 方式 | 结果 | 关键输出 / 截屏核验 |
| --- | --- | --- | --- | --- |
| R1 | `/api/cloud/profiles` (`linksave` v0.0.9) | API | `PENDING` | |
| R2 | `/api/ops/health` | API | `PENDING` | |
| R3 | `/api/cores` (`emmc_cores`) | API | `PENDING` | |
| R4 | `/api/system/hardware` 实时调频 + 亮度热重载 | API + sysfs | `PENDING` | |
| R5 | `FLUXUI_TEST_HOOK=1` 抓屏 + 按键注入 | API + 截屏 | `PENDING` | |
| R6 | 底栏 `L2/R2` 键帽完整显示 | 截屏 | `PENDING` | |
| R7 | Wi-Fi 开关 / 扫描 / SSID 列表（BaseOS 链路） | UI + 截屏 + sysfs | `PENDING` | |
| R8 | 蓝牙页固件不支持提示 | UI + 截屏 | `PENDING` | |

- **遗留 / 新发现问题**: (待填写)
