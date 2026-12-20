# FluxUI Handoff — 第 2 轮实机验收（PR #39 / #40 / #41：Wi-Fi 矢量锁、Noto 字体回退链、自定义字体双通道）

- **Active Owner**: `Gemini-Web`
- **Branch**: `chore/handoff-verify-pr39-pr41` (based on `main` @ `8d04ba5993dbe510e4b9872b7a49edbb7ca08fa2`, CI Run `50577306209` / #201 green)
- **Spec / Checklist**: `docs/ACCEPTANCE_CHECKLIST.md`（重点执行 **模块 9**）
- **Review / Merge Owner**: `Gemini-Web` (PR merged only after explicit user approval)

## 本轮已合并改动清单（`main` @ `8d04ba59`）
1. **PR #39 (`a8b63341`) — 加密 Wi-Fi 矢量锁 & 弹窗状态清理**：
   - 加密热点右侧改用矢量绘制小锁图标，消除缺字豆腐块；
   - 切换热点或退出/重开网络弹窗时自动清理旧的状态提示（toast）。
2. **PR #40 (`9bc716fc`) — 内置 OFL 1.1 Noto 三字体回退链**：
   - CI 打包并随包分发 `NotoSansCJKsc-Regular.otf` + `NotoSansSymbols2-Regular.ttf` + 单色 `NotoEmoji-Regular.ttf`（位于 `/mnt/sdcard/Frontends/fluxui/fonts/`）；
   - `Canvas` 支持主字体 + 符号/Emoji 回退链，彻底消除中/日/符号缺字方块。
3. **PR #41 (`8d04ba59`) — 自定义字体双通道（LinkSlot 即放即用 + Web 端管理）**：
   - **TF 卡即放即用**：向 `/mnt/sdcard/Fonts/`（支持 `FLUXUI_FONTS_DIR`）放入 `.ttf`/`.otf`/`.ttc`，当 `user_prefs.font_file` 未指定时自动加载按名称排序的首个字体；清空目录自动回退主题字体 → 内置 Noto；
   - **Web 管理台**：新增 `GET /api/fonts`、`POST /api/fonts/upload`（上限 32 MiB + 魔数/文件名校验）、`POST /api/fonts/select`（指定字体 / `""` 目录自动 / `"default"` 强制内置）、`DELETE /api/fonts/<name>`，变更通过 `reload_seq` 实时热重载生效；
   - **掌机端零菜单负担**：START 系统菜单保持 27 项，不新增字体菜单行。

## 硬性约束
- **禁止本地交叉编译**：直接拉取 `main` 最新 GitHub Actions `aarch64` 产物（Run `50577306209`）并用 `tools/adb-update.ps1` 部署。
- **安全边界**：绝不写入 `/dev/mmcblk0`；不直接 push `main` 或自行合并 PR；临时截屏放在本地 `verify_frames/`（不提交二进制图片至 git）；验收完成后务必清理 `/mnt/sdcard/Fonts/` 下的临时测试字体并恢复默认不带 `FLUXUI_TEST_HOOK` 启动。

## 派单验收步骤（请按顺序执行）

1. **部署最新 `main` CI 产物**：
   - 使用 `tools/adb-update.ps1 -RunId 50577306209 -NoReboot`（或拉取 `main` 最新绿 CI 产物）刷入 Pocket AIS；
   - 运行基线预检，确认 `/mnt/sdcard/Frontends/fluxui/fonts/` 内 3 个 Noto 字体齐全，`/api/status` 含 `"font_file"`，`/api/fonts` 返回 HTTP 200。
2. **启用 `FLUXUI_TEST_HOOK=1` 执行视觉与交互验收（A1 / A2 / B1）**：
   - **A1（Wi-Fi 矢量锁）**：注入按键进入 `START → 系统菜单 → Wi-Fi 网络`，开启扫描后抓屏，核验加密热点右侧矢量锁图标清晰、无豆腐块；
   - **A2（弹窗残留清理）**：在 Wi-Fi 页触发一次状态提示后切到 `蓝牙设备` 页抓屏，核验旧提示已清空无跨页残留；
   - **B1（Noto 回退链 + 27 项菜单回归）**：抓取主界面、游戏列表、系统菜单截图，确认中/英/日文及各类符号无缺字，系统菜单仍为 27 项且无字体设置项。
3. **执行自定义字体双通道闭环验收（C1 / C2 / C3）**：
   - **C1（TF 卡目录自动加载）**：保持 `user.toml` 无 `font_file`，临时拷贝 `/usr/share/baseos/boot-cjk.ttc` 到 `/mnt/sdcard/Fonts/_verify_auto.ttc`，触发重载后抓屏确认已自动加载；随后删除该文件并重载，确认平滑回退内置 Noto；
   - **C2（Web 上传与安全拦截）**：`POST /api/fonts/upload` 分别测试 1 个伪造文本 `.ttf`（预期 HTTP 400 拦截）与 2 个合法字体（含中文/空格文件名，预期 HTTP 200）；
   - **C3（Web 切换、优先级、热重载与删除）**：依次调用 `POST /api/fonts/select` 切换字体 1 → 字体 2 → `""`（自动）→ `"default"`（强制内置），核验每次热重载生效且 `/api/status` 一致；最后 `DELETE /api/fonts/<name>` 删除所有临时字体并确认回退无崩溃、目录无残留。
4. **（可选）S3 深度休眠待机功耗基线（D1）**：
   - 若条件允许（可拔 USB 静置 2h+），按 `docs/ACCEPTANCE_CHECKLIST.md` 模块 9.5 采样前后电量与 `suspend_stats`；若本次仅做即时回归，可标注 `DEFERRED (需拔 USB 长测)`。
5. **恢复环境并回填报告**：
   - 恢复默认不带 `FLUXUI_TEST_HOOK=1` 启动 FluxUI，确认 `/api/debug/screenshot` 返回 HTTP 404；
   - 在下方 `## Acceptance Report (Antigravity)` 填写各项结果，将顶部 `Active Owner` 改回 `Gemini-Web`，提交并推送到 `chore/handoff-verify-pr39-pr41`。

## Acceptance Report (Antigravity)

- **测试固件 / CI Run**: CI Run `50577306209` (`main` @ `8d04ba59`, `tools/adb-update.ps1 -RunId 50577306209 -NoReboot`, `11 files pushed`, verified SHA256: `148eb0dd8154cfa1326b9e8dfd5db2f8075058bf39296df7e404c2d4b438618a`)
- **测试设备**: `pocket-ais-baseos` (`AISLPC_Pocket_AIS` / RK3562 / Mali-G52 / 1024×768 KMSDRM + GLES2)
- **验收汇总表**:

| 编号 | 验收项 | 方式 | 结果 (`PASS`/`FAIL`/`DEFERRED`) | 关键输出 / 截屏核验 |
| --- | --- | --- | --- | --- |
| 0 | 基线部署 + 内置 Noto 三字体文件 + `/api/status` & `/api/fonts` | 日志/API | `PASS` | 实际路径 `/mnt/sdcard/Frontends/fluxui/assets/fonts/`（含 `NotoSansCJKsc-Regular.otf` 15.7M、`NotoEmoji-Regular.ttf` 1.9M、`NotoSansSymbols2-Regular.ttf` 1.2M、`OFL-Noto.txt` 4.2K）；日志 `FluxUI fonts: primary=.../NotoSansCJKsc-Regular.otf fallbacks=2`；`/api/status` HTTP 200 含 `"font_file":null`、`platform_count:46`、`game_count:26`；`/api/fonts` HTTP 200 返回 `{"active":null,"configured":null,"fonts":[],"fonts_dir":"/mnt/sdcard/Fonts","mode":"auto"}`。 |
| A1 | 加密 Wi-Fi 矢量锁图标无缺字 (PR #39) | UI + 截屏 | `PASS` | `verify_frames/pr39_41_09_wifi_hotspots.png`：开启 Wi-Fi 扫描出 7 个加密热点（`CMCC-t9P4` 等），矢量锁图标清晰锐利无缺字方框（位于 SSID 左侧）。 |
| A2 | 网络弹窗切页/退出残留状态清理 (PR #39) | UI + 截屏 | `PASS` | `verify_frames/pr39_41_06_wifi_on.png` 触发底部 `Wi-Fi 已关闭` 提示后，退出并进入蓝牙页（`verify_frames/pr39_41_08_bt_after_wifi_toast.png`），底部旧提示已清空无跨页残留。 |
| B1 | 内置 Noto 多字体回退链 & START 27 项菜单回归 (PR #40) | API + 截屏 | `PASS` | `verify_frames/pr39_41_01_main.png`、`verify_frames/pr39_41_04_sysmenu_bottom.png`：中/英、箭头三角（`◀`/`▶`）、圆点、电量、Wi-Fi 图标均无缺字；系统菜单仍为 27 项，无字体设置行。 |
| C1 | TF 卡 `/mnt/sdcard/Fonts/` 即放即用自动加载与清空回退 (PR #41) | 文件 + 截屏 | `PASS` | 拷贝 `/usr/share/baseos/boot-cjk.ttc` 至 `/mnt/sdcard/Fonts/_verify_auto.ttc` 后 `/api/fonts` 自动识别为 `active:"_verify_auto.ttc", mode:"auto"`，触发重载无崩溃（`verify_frames/pr39_41_10_c1_auto_loaded.png`）；删除并重载后平滑回退 `active:null, fonts:[]`（`verify_frames/pr39_41_11_c1_auto_cleared.png`）。 |
| C2 | Web `/api/fonts/upload` 合法上传与伪造文件魔数拦截 (PR #41) | API | `PASS` | 伪造文本 `_verify_fake.ttf` 返回 `HTTP 400` 拦截；合法字体 `_verify_f1.ttf`（78628B）与含空格/中文名 `_verify 测试.ttf`（URL 编码上传，1233128B）均返回 `HTTP 200 {"ok":true}` 并正确出现在 `GET /api/fonts`。 |
| C3 | Web `/api/fonts/select` 切换/自动/强制默认热重载 & `DELETE` 清理 (PR #41) | API + 截屏 | `PASS` | 依次调用 `POST /api/fonts/select`（请求字段为 `"name"`）：`_verify_f1.ttf`（`verify_frames/pr39_41_12_c3_f1.png` 实机即时热重载生效）→ `_verify 测试.ttf` → `""`（`mode:"auto"`）→ `"default"`（`mode:"default", active:null`），`/api/status` 实时一致；`DELETE` 清理两测试字体后重置 `auto`，`/mnt/sdcard/Fonts/` 为空无残留。 |
| D1 | S3 深度休眠待机功耗（拔 USB 2h+，可选） | 日志 | `DEFERRED` | 本轮为即时 ADB 回归，需拔 USB 静置 2h+ 长测，建议单独安排。 |

- **环境恢复核验**:
  - 已恢复默认不带 `FLUXUI_TEST_HOOK=1` 启动 FluxUI（26s 就绪），`GET /api/debug/screenshot` 返回 `HTTP 404`；
  - `/mnt/sdcard/Fonts/` 已清空，`/api/fonts` 返回 `{"active":null,"configured":null,"fonts":[],"fonts_dir":"/mnt/sdcard/Fonts","mode":"auto"}`；
  - 已移除临时 `adb forward tcp:18080`。

- **遗留 / 新发现问题**:
  - **内存与启动耗时**：加载内置 15.7 MB `NotoSansCJKsc-Regular.otf` + 2 个回退字体后，真机启动约 **26s** 才开启 Web 端口，进程 `VmRSS` 达 **746312 kB (~729 MB)**（整机 1965 MB，剩余 `available` 1173 MB），建议后续排查字体缓存/常驻内存占用。
  - **自定义纯拉丁字体缺 CJK 回退**：`C3` 选中 `/usr/share/baseos/boot.ttf`（`_verify_f1.ttf`）时，热重载生效但所有汉字变为 `.notdef` 缺字框（见 `verify_frames/pr39_41_12_c3_f1.png`），因为 `fallback_fonts` 未在自定义主字体生效时保留 `NotoSansCJKsc-Regular.otf` 作为中文回退。
  - **文档与实际细节差异（供同步文档）**：内置字体实际打包路径为 `/mnt/sdcard/Frontends/fluxui/assets/fonts/`（非 `/fonts/`）；`GET /api/fonts` 字段为 `active`/`configured`/`mode`（非 `selected`）；`POST /api/fonts/select` 参数名为 `"name"`；Wi-Fi 矢量锁位于 SSID **左侧**（文档写右侧）。
