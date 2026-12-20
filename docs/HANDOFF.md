# FluxUI Handoff — PR #43 实机复测（`ab_glyph` 懒加载降内存/提速 + 纯拉丁自定义字体 CJK 回退）

- **Active Owner**: `Antigravity`
- **Branch**: `chore/handoff-reverify-pr43` (based on `main` @ `a9f1a2be1ca5cf3457a9b00ade0acd61fb3f7433`, CI Run `50579289933` / #206)
- **Spec / Checklist**: `docs/ACCEPTANCE_CHECKLIST.md`
- **Review / Merge Owner**: `Gemini-Web` (PR merged only after explicit user approval)

## 已合并修复清单（`main` @ `a9f1a2be` / PR #43）
1. **P0 — 冷启动 ~26s & `VmRSS` ~729 MB 修复** (`Cargo.toml`, `crates/flux-app/Cargo.toml`, `crates/flux-app/src/canvas.rs`)：
   - 字体光栅化引擎从全量预解析的 `fontdue` 切换为按需解析的 **`ab_glyph`**（仅保存原始字体字节，按需光栅化至 `glyph_cache`，并通过 `pt_to_px_scale` 保持原字号比例）；
   - `Canvas` 新增 `primary_font_path` 去重（消除启动时 `Canvas::new()` + `apply_theme_assets()` 连续两次解析内置字体的开销）与 `default_cjk_font: Option<(PathBuf, FontArc)>` 零拷贝复用。
2. **P1 — 自定义纯拉丁字体自动保留中文回退** (`crates/flux-app/src/canvas.rs`)：
   - 当用户通过 `/mnt/sdcard/Fonts/` 或 Web 端选择纯拉丁字体（如 `/usr/share/baseos/boot.ttf`）时，`rebuild_fallback_fonts()` 自动将内置 CJK 字体置入 `fallback_fonts` 首位（位于 Symbols2 和 Emoji 之前），中文不再显示 `.notdef` 缺字框。

## 硬性约束
- **禁止本地交叉编译**：等待 `main` CI Run `50579289933`（`Build Pocket AIS (aarch64)`）Artifact 就绪后，直接使用 `tools/adb-update.ps1 -RunId 50579289933 -NoReboot` 部署。
- **安全边界**：绝不写入 `/dev/mmcblk0`；不直接 push `main` 或自行合并 PR；临时截屏放在本地 `verify_frames/`（不提交二进制图片至 git）；测完务必清理 `/mnt/sdcard/Fonts/` 临时测试字体并恢复默认不带 `FLUXUI_TEST_HOOK` 启动。

## 派单复测步骤（请按顺序执行）

1. **部署并实测冷启动耗时与 `VmRSS`（F1）**：
   - 使用 `tools/adb-update.ps1 -RunId 50579289933 -NoReboot` 部署；
   - 记录从拉起 FluxUI 到 `http://127.0.0.1:8080/api/status` 返回 HTTP 200 的耗时（对比修复前 **~26s**，预期降至 **≤ 5s**）；
   - 读取 `/proc/$(pidof fluxui)/status` 中的 `VmRSS` 与 `VmHWM`（对比修复前 **746,312 kB / ~729 MB**，预期大幅降至 **< 120 MB**）；
   - 检查 `/tmp/fluxui.log` 确认无重复加载主字体的日志。
2. **启用 `FLUXUI_TEST_HOOK=1` 验证 `ab_glyph` 排版与字号一致性（F2）**：
   - 拉取主界面、系统菜单与 Wi-Fi 列表实时截图（`GET /api/debug/screenshot`）；
   - 核验中/英/符号/矢量锁字号比例、垂直基线对齐、截断省略号与滚动跑马灯均正常无偏移、无缺字。
3. **验证纯拉丁自定义字体中文回退（F3）**：
   - 经 `POST /api/fonts/upload` 上传 `/usr/share/baseos/boot.ttf` 为 `_verify_latin.ttf`，调用 `POST /api/fonts/select`（`{"name":"_verify_latin.ttf"}`）热重载；
   - 抓取主界面与系统菜单截图，核验：英文/数字已切换为 `_verify_latin.ttf` 风格，同时所有中文菜单与游戏名均通过内置 `NotoSansCJKsc-Regular.otf` 回退正常渲染，无 `.notdef` 缺字框；
   - 记录切换热重载耗时与此时 `VmRSS`；随后 `DELETE /api/fonts/_verify_latin.ttf` 清理并核验平滑回退默认字体。
4. **恢复环境并回填报告**：
   - 恢复默认不带 `FLUXUI_TEST_HOOK=1` 启动 FluxUI，确认 `GET /api/debug/screenshot` 返回 HTTP 404 且 `/mnt/sdcard/Fonts/` 为空；
   - 在下方 `## Re-verification Report (Antigravity)` 填写对比数据与结果，将顶部 `Active Owner` 改回 `Gemini-Web`，提交并推送到 `chore/handoff-reverify-pr43`。

## Re-verification Report (Antigravity)

- **测试固件 / CI Run**: `TBD`
- **复测汇总表**:

| 编号 | 复测项 | 方式 | 结果 (`PASS`/`FAIL`) | 关键输出 / 修复前后对比 / 截屏核验 |
| --- | --- | --- | --- | --- |
| F1 | 冷启动耗时（≤ 5s）& 内存占用 `VmRSS` / `VmHWM`（对比 26s / 729 MB） | 实机计时 + `/proc` | | |
| F2 | `ab_glyph` 主界面 / 系统菜单 / Wi-Fi 列表排版、基线对齐与字号一致性 | UI + 截屏 | | |
| F3 | 纯拉丁自定义字体（`_verify_latin.ttf`）热重载 + 中文自动回退无缺字框 + 清理回退 | API + 截屏 | | |

- **遗留 / 新发现问题**:
  - （待填写）
