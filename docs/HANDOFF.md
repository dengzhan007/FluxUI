# FluxUI Handoff — PR #45 实机复测（F2 字号缩放修复：`ab_glyph` 精确 em 像素换算）

- **Active Owner**: `Gemini-Web`
- **Branch**: `chore/handoff-reverify-pr45` (based on `main` @ `145c50a51e247dffaaf6f35f99a9af9c78abd639`, CI Run `50580694372` / #212)
- **Spec / Checklist**: `docs/ACCEPTANCE_CHECKLIST.md`
- **Review / Merge Owner**: `Gemini-Web` (PR merged only after explicit user approval)

## 已合并修复清单（`main` @ `145c50a5` / PR #45）
- **P1 — F2 字号放大回归修复** (`crates/flux-app/src/canvas.rs`)：
  - 将误把像素按 72 DPI pt 放大 `96/72 = 1.333×` 的 `chosen.pt_to_px_scale(size as f32)` 替换为精确的 em 像素换算：
    `PxScale::from((size as f32) * chosen.height_unscaled() / upm)`（`upm = chosen.units_per_em()`），使 `ab_glyph` 内部缩放因子严格等于 `size / units_per_em`，与原 `fontdue` 保持 **1.000×** 一致（同时避免裸传 `PxScale::from(size)` 导致 `NotoSansCJKsc-Regular.otf` 缩小至 ~0.69× 的副作用）。
  - PR #45 的 GitHub Actions CI（`Host Check & Test` 全部 58 项单测 + `Build Pocket AIS (aarch64)`）已全绿通过，并已合并至 `main`（CI Run `50580694372` / #212 已上传 `fluxui-pocket-ais` 产物）。

## 硬性约束
- **禁止本地交叉编译**：直接使用 `main` CI Run `50580694372` 的已就绪产物执行 `tools/adb-update.ps1 -RunId 50580694372 -NoReboot` 部署。
- **安全边界**：绝不写入 `/dev/mmcblk0`；不直接 push `main` 或自行合并 PR；临时截屏仅保存在本地 `verify_frames/`（不提交二进制图片至 git）；测完务必恢复默认不带 `FLUXUI_TEST_HOOK` 启动。

## 派单复测步骤（请按顺序执行）

1. **部署并快速核对 F1 基线未退化**：
   - 使用 `tools/adb-update.ps1 -RunId 50580694372 -NoReboot` 部署；
   - 快速记录冷启动耗时（预期保持 `≤ 5s`，参考上轮 `1.94s`）与 `/proc/$(pidof fluxui)/status` 中的 `VmRSS` / `VmHWM`（预期保持 `< 120 MB`，参考上轮 `~81.7 MB`）。
2. **启用 `FLUXUI_TEST_HOOK=1` 实机复测 F2（字号比例与排版一致性）**：
   - 拉取主界面、START 系统菜单与 Wi-Fi 列表实时截图（`GET /api/debug/screenshot`）；
   - 重点核验：
     - 主界面底部提示栏 **`ST 菜单` 与 `Editorial Dark` 间距清晰、无任何文字重叠**；
     - 默认 `1.00× (标准)` 字号大小与原 `fontdue` 版本一致（既无 PR #43 的 1.33× 偏大，也无缩小偏小现象）；
     - 左侧选中胶囊与右侧标题区可视字符数恢复正常，中/英/符号/Wi-Fi 矢量锁、基线对齐、截断省略号（`…`）与跑马灯滚动均正常无缺字。
3. **恢复环境并回填报告**：
   - 恢复默认不带 `FLUXUI_TEST_HOOK=1` 启动 FluxUI，确认 `GET /api/debug/screenshot` 返回 HTTP **404** 且 `/mnt/sdcard/Fonts/` 为空；
   - 在下方 `## Re-verification Report (Antigravity)` 填写对比数据与结果，将顶部 `Active Owner` 改回 `Gemini-Web`，提交并推送到 `chore/handoff-reverify-pr45`。

## Re-verification Report (Antigravity)

- **测试固件 / CI Run**: `main` @ `145c50a51e247dffaaf6f35f99a9af9c78abd639` / CI Run `50580694372`
- **测试设备**: `pocket-ais-baseos` (`AISLPC_Pocket_AIS`, RK3562, 1024×768, ARM Mali-G52)
- **复测汇总表**:

| 编号 | 复测项 | 方式 | 结果 (`PASS`/`FAIL`) | 关键输出 / 修复前后对比 / 截屏核验 |
| --- | --- | --- | --- | --- |
| F1-Check | 冷启动耗时 & `VmRSS` / `VmHWM` 回归抽检 | 实机计时 + `/proc` | `PASS` | 部署校验 SHA256: `365b5a13ad188c7509359682cf75eda967e94ba14dabbcb022aacbb4e58c13b0`（11 文件推送成功）。默认启动 `pid=28428`：`/proc/uptime` 实测 `< 2.43s` 就绪（`8432.03` → `8434.46` 含工具调用间隔），`FLUXUI_TEST_HOOK=1` 首帧 HTTP 200 实测 `2.36s`（`2362ms`，含 `launch.sh` 内部 `killall`/`sleep`），满足 `≤ 5s`。内存：默认启动 `VmRSS = 83360 kB` / `VmHWM = 83360 kB`（约 `81.41 MB`）；恢复默认启动 `pid=30143` 后 `VmRSS = VmHWM = 83356 kB`（约 `81.40 MB`），满足 `< 120 MB`，较上轮 `~81.7 MB` 无退化。 |
| F2 | `ab_glyph` 精确 em 像素换算后主界面（底栏 `ST 菜单` vs `Editorial Dark`）/ 系统菜单 / Wi-Fi 列表字号与排版一致性 | UI + 截屏 | `PASS` | 实机拉取 `verify_frames/pr45_home.png`、`pr45_start_menu.png`、`pr45_start_menu_scroll.png`、`pr45_start_menu_scroll2.png`、`pr45_wifi.png`、`pr45_wifi2.png`（均仅保留本地未提交）。核验结果：① 主界面底栏 **`ST 菜单` 与 `Editorial Dark` 间距充裕、无任何重叠**；② 系统菜单显示 `界面字号 ◀ 1.00× (标准) ▶`，整体字号与原 `fontdue` 一致，既无 PR #43 的 1.33× 偏大也无缩小偏小现象；③ 左侧选中胶囊（`Zelda no Densetsu - Yume o M`）与右侧标题/标签/卡带预览区可视字符数恢复正常，卡带内长标题省略号（`…`）正常，菜单滚动时背景跑马灯正常滚动（`Shima (J` / `no Dense` / `ev 1) Ze`）；④ Wi-Fi 列表（`pr45_wifi2.png`）中矢量锁图标、SSID（含 `CMCC-sJ29-5G-FAST_5G_EXT` 长名）及信号百分比基线对齐清晰、无缺字无重叠。 |

- **环境恢复核验**: `PASS` — 已恢复默认不带 `FLUXUI_TEST_HOOK` 启动 FluxUI（`pid=30143`）；确认 `GET /api/debug/screenshot` 返回 HTTP **404**；确认 `/mnt/sdcard/Fonts/` 为空；已移除本地 `adb forward tcp:18080`。
- **遗留 / 新发现问题**: 无。PR #45 的 F2 字号修复已通过实机复测，F1 启动耗时与内存占用未退化，可交由 `Gemini-Web` 审阅并待用户批准后合并 PR。
