# Handoff: Wi-Fi 已保存网络查看/管理与开启自动连接 (`feat/wifi-saved-manage-autoconnect`)

- **Active Owner**: Antigravity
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
