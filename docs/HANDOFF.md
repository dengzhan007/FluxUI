# FluxUI Handoff — 全功能真机 ADB 回归验收 & Wi-Fi / 蓝牙故障排查

- **Active Owner**: `Antigravity`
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

> （待 Antigravity 执行完毕后回填）

- **测试固件 / CI Run**:
- **Wi-Fi & 蓝牙诊断原文**:
- **模块 0 ~ 8 验收汇总表**:
- **发现的问题 / 需要上游修复项**:
- **截屏确认记录**:
