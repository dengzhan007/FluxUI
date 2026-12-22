# Handoff: Wi-Fi 已保存网络查看/管理与开启自动连接 (`feat/wifi-saved-manage-autoconnect`)

- **Active Owner**: Gemini-Web
- **From**: Gemini-Web
- **Date**: 2026-12-22
- **Repo / Branch**: `dengzhan007/FluxUI` / `feat/wifi-saved-manage-autoconnect` (based on `main` `6e8b0512`)
- **BaseOS 改动**: **无需改动 BaseOS**（`overlay/usr/sbin/baseos-wifi-connect` 已正确清理 `disabled=1` 并从 `/data/wpa_supplicant.conf` 同步启动，本次纯 FluxUI 变更即可解决全部问题）

## 1. 背景与根因分析

用户反馈三项诉求：
1. **能看到所有已保存的 Wi-Fi**（包括当前不在附近、或 Wi-Fi 处于关闭状态时）。
2. **能直接管理已保存的 Wi-Fi**（连接、断开、忘记/删除，无论 Wi-Fi 开关与否都能删除）。
3. **打开 Wi-Fi 开关时能可靠自动连接已保存的 Wi-Fi**。

代码排查定位到的根因：
1. **打开 Wi-Fi 不自动连**：
   - `toggle_wifi_radio(false)` 仅执行 `wpa_cli disconnect` + `ip link set wlan0 down` + `rfkill block`，`wpa_supplicant` 进程仍在后台处于 `INTERFACE_DISABLED` 陈旧状态。
   - `toggle_wifi_radio(true)` 在 `rfkill unblock` + `ip link set wlan0 up` 后**没有 `aic8800_fdrv` 就绪等待**；`ensure_wpa_supplicant_running()` 只做 `wpa_cli ping -> PONG`，从未调用 `wpa_cli reconfigure` 重新加载 `/data/wpa_supplicant.conf`。
   - `active_wpa_conf_path()` 只要 `/run/wpa_supplicant.conf` 存在就直接返回，不会从 `/data/wpa_supplicant.conf` 同步最新已保存列表。
   - `wait_for_wpa_autoconnect(8s)` 在 `aic8800_fdrv` 刚解封错过首轮扫描时不会重试 `scan + reconnect`。
2. **看不到/管不了已保存 Wi-Fi**：
   - Wi-Fi 关闭时 `query_wifi_state()` 直接返回空列表，已保存网络完全不可见。
   - Wi-Fi 开启时只显示附近扫描结果，不在附近的已保存网络不可见；且 `saved_ssids` 只从 `wpa_cli list_networks` 读取，未直接解析 `/data/wpa_supplicant.conf`（也未解码 `wpa_supplicant` 对中文 SSID 的十六进制 / `\xHH` 编码）。
   - `forget_wifi()` 仅调用 `wpa_cli remove_network`，Wi-Fi 关闭或 `wpa_supplicant` 未运行时直接报“无法删除网络”。
   - `Wi-Fi 网络` 页缺少专门的 `已保存的网络 (N)` 管理入口，且附近列表未将已保存网络排在未保存邻近网络之前。

## 2. 本次实现内容（已本地 `cargo test -p flux-app` 94/94 全绿）

补丁已拆分为两份已验证可干净应用的标准 git diff（基于 `main` `6e8b0512`）：
- `docs/patches/01-wifi-saved-ui.patch`（`state.rs`、`mod.rs`、`render.rs`）
  - 新增 `NetworkPage::WifiSaved` 与 `AppState.wifi_saved_idx`，并在 `net_mgr.poll()` 中安全钳制 `wifi_idx` / `wifi_saved_idx`。
  - `Wi-Fi 网络` 页新增第 3 行入口：`已保存的网络 (N) · A 管理`；附近列表索引顺移至 `idx - 3`。
  - 新增 `已保存的 Wi-Fi` 管理子页：展示所有已保存网络（含锁图标、状态标记 `✓ 已连接 · XX%` / `附近可用 · XX%` / `不在附近` / `Wi-Fi 已关闭`），支持 `A` 连接/断开（Wi-Fi 关闭时按 `A` 会自动开启 Wi-Fi 并连接）、`X` 忘记网络（开关状态均可用）、`Y` 断开、`B` 返回。
- `docs/patches/02-wifi-saved-network.patch`（`network.rs`）
  - 新增 `SavedWifiNetwork`、`decode_wpa_escaped_bytes`、`decode_wpa_conf_ssid`（支持引号转义及无引号 hex UTF-8 中文 SSID）、`parse_wpa_conf_saved_networks`、`remove_ssid_from_wpa_conf`、`sync_wpa_conf_for_runtime`、`build_saved_wifi_list`。
  - `query_wifi_state()` 在 Wi-Fi 开启和关闭状态下都填充 `saved_networks`；`finalize_wifi_list()` 按 `已连接 > 已保存 > 信号强度 > SSID` 排序。
  - 新增 `bring_up_wifi_and_sync_wpa()`：`rfkill unblock` -> `ip link set wlan0 up` -> `350ms` `aic8800_fdrv` 就绪等待 -> 同步 `/data/wpa_supplicant.conf` 至 `/run/wpa_supplicant.conf`（剥离 `disabled=1`）-> 启动或 `reconfigure` `wpa_supplicant`（若已保存列表为空则干净重启守护进程）。
  - `wait_for_wpa_autoconnect(12s)` 在 4 秒未连上时自动重试一次 `enable_network all` + `scan` + `reconnect`，连上后自动 `udhcpc` 获取 IPv4。
  - `forget_wifi()` 同步执行 `wpa_cli remove_network` 与直接清理 `/run/wpa_supplicant.conf` + `/data/wpa_supplicant.conf`（保持 `0600` 权限），关机/关 Wi-Fi 也能可靠删除。
  - `connect_wifi()` 连接全新网络失败（如输错密码）时自动移除临时失败配置块，避免污染已保存列表。
  - 新增 4 项单元测试（CJK/hex SSID 解码、离线解析与忘记、在线/离线已保存列表合并排序、`/data` -> `/run` 同步剥离 `disabled=1`），`flux-app` 全部 94 项测试通过、无新增告警。

## 3. Antigravity 执行步骤

1. **应用补丁、清理临时补丁目录并验证测试**：
   ```bash
   git fetch origin && git checkout feat/wifi-saved-manage-autoconnect && git pull
   git apply docs/patches/01-wifi-saved-ui.patch docs/patches/02-wifi-saved-network.patch
   git rm -r docs/patches
   cargo test -p flux-app
   ```
2. **提交并推送，等待 GitHub Actions `aarch64` CI 构建绿灯**：
   ```bash
   git add crates/flux-app/src/ui/
   git commit -m "feat(wifi): add saved Wi-Fi manager and reliable auto-connect on toggle"
   git push origin feat/wifi-saved-manage-autoconnect
   ```
3. **部署到 Pocket AIS 实机验收**（使用 `tools/adb-update.ps1` 或从 CI Artifact 更新 `fluxui`）：
   - **测试 1（查看已保存）**：系统设置 -> `Wi-Fi 网络` -> 确认出现 `已保存的网络 (N)` -> 按 `A` 进入 `已保存的 Wi-Fi` 页，核对所有历史网络（含不在附近及中文 SSID）均正常显示。
   - **测试 2（打开 Wi-Fi 自动连接）**：在 `Wi-Fi 网络` 页关闭 Wi-Fi（确认顶部显示 `Wi-Fi 已关闭`，且进入 `已保存的网络` 仍能看到全部已保存项）-> 再次开启 Wi-Fi 开关 -> 观察 3–12 秒内是否自动连上范围内已保存 Wi-Fi 并拿到 IPv4（顶部显示 `已连 <SSID> (<IP>)`）。
   - **测试 3（已保存页面直接连接/断开/忘记）**：
     - Wi-Fi 关闭状态下，进入 `已保存的网络` 对范围内网络按 `A`，确认能自动打开 Wi-Fi 并连上。
     - 对某已保存测试热点按 `X` 忘记，分别在 Wi-Fi 开启与关闭状态下验证 `/data/wpa_supplicant.conf` 中对应 `network={...}` 已被移除且不再重连。
   - 辅助检查单行 `adb` 命令：
     `adb shell 'cat /data/wpa_supplicant.conf; echo "---"; wpa_cli -i wlan0 status; ip -4 addr show wlan0'`
4. **回写本文件验证结论**（将 `Active Owner` 改回 `Gemini-Web` 并附上实机验收结果，待用户确认后再合并 PR）。

---

## 4. Verification Report（Antigravity 回填区）

- **Commits**：
  - `9b8ef44`：`feat(wifi): add saved Wi-Fi manager and reliable auto-connect on toggle`（应用 `docs/patches/01-wifi-saved-ui.patch` 与 `02-wifi-saved-network.patch` 并清理 `docs/patches/`）
  - `5d1436b`：`fix(wifi): restart wpa_supplicant cleanly from off state and retry connect scan`（实机复测发现关闭状态下首次按 `A` 仅开启 Wi-Fi 未连上的竞态后补修）
- **CI Runs / Artifact**：
  - 初版 CI Run [`51073994242`](https://github.com/dengzhan007/FluxUI/actions/runs/51073994242)（commit `9b8ef44`）：`Host Check & Test` 40s + `Build Pocket AIS (aarch64)` 5m21s 双绿
  - 最终 CI Run [`51077567561`](https://github.com/dengzhan007/FluxUI/actions/runs/51077567561)（commit `5d1436b`）：`Host Check & Test` 42s + `Build Pocket AIS (aarch64)` 2m22s 双绿
  - 部署产物 `bin/fluxui` SHA-256：`cd1aa1b2d2230df3c9d2d464858b5c406a1d10b418e46fb9c46c227f35973144`（`tools/adb-update.ps1 -RunId 51077567561 -DeviceName pocket-ais-baseos -NoReboot` + 整机重启，`boot_id: 3c0f4f9b-699d-4fdc-b248-1c753d3e17b6`）
  - 本地说明：Windows GNU 环境缺少 `gcc.exe` / `dlltool.exe` 无法本地编译 `ring` / `parking_lot_core`，全量 `cargo test --workspace` 与 `aarch64` 交叉编译均由 GitHub Actions Linux CI 验证通过。
- **实机发现并修复的问题（`5d1436b`）**：
  - **现象**：用户实机复测初版（`9b8ef44`）时，Wi-Fi 关闭状态下进入 `已保存的 Wi-Fi` 按第 1 次 `A` 只开启了 Wi-Fi 并显示正在连接但连不上，按第 2 次 `A` 才能连上。
  - **修复**：
    1. `sync_wpa_conf_for_runtime()` 对同步后的 `/run/wpa_supplicant.conf` 维持 `0600` 权限。
    2. `bring_up_wifi_and_sync_wpa()` 在唤醒前记录 `was_off = !is_wifi_radio_enabled()`；若 `was_off` 且旧 `wpa_supplicant` 仍在运行，则对齐 `baseos-wifi-connect` 做法先干净终止并按新配置重启，避免残留 `INTERFACE_DISABLED` 状态导致首轮连接丢失；同时在唤醒后等待接口离开 `INTERFACE_DISABLED` 状态。
    3. `connect_wifi()` 对 `is_existing` 已保存网络不再重复执行 `set_network <id> ssid`；`select_network` + `enable_network` 后补发 `scan` + `reconnect`；等待超时由 8s 提升至 12s，并在 4s 若尚未进入关联/握手阶段自动重试一次；连上后仅在缺少 IPv4 时调用 `udhcpc` 并在状态栏回显 IP。
- **实机验收结果（`pocket-ais-baseos`）**：
  - **开机自动连接与运行态（ADB）**：PASS — 重启后 `fluxui`（PID `281`）与 GLES2 1024×768 正常运行，`/tmp/fluxui.log` 无报错，自动连上已保存 5G 网络并获取 IPv4（`wpa_state=COMPLETED`）。
  - **开关自动重连 & 配置持久化（ADB）**：PASS — `rfkill` sysfs 路径（`/sys/class/rfkill/rfkill0/soft`）生效；关闭→开启 2s 恢复 `COMPLETED`；临时写入含 `disabled=1` 的测试网络经剥离同步 `/run/wpa_supplicant.conf`（`0600`）并 `reconfigure` 后 `list_networks` 立即可见，测试后已完整恢复原始 2 条已保存网络并清理临时文件。
  - **用户实机按键验收（测试 1–3，含修复版复测）**：PASS — 已保存网络列表查看、开关 Wi-Fi 自动重连、关闭状态进入 `已保存的 Wi-Fi` 首次按 `A` 直接开启并连接、以及忘记网络流程，用户确认全部正常。
- **安全与交接状态**：全程零触碰 `/dev/mmcblk0` 与 U-Boot；未在文档/日志提交任何 Wi-Fi 密码；PR #63 未合并，交回 `Gemini-Web` 审阅并待用户确认后合并。
