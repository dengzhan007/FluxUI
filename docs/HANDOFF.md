# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Gemini-Web`
- **Active Branch**: `feat/m6-web-wallpaper-led`
- **Active Spec**: [`docs/specs/M6-web-wallpaper-led.md`](specs/M6-web-wallpaper-led.md)（M6 Phase 1：局域网 Web 管理台 + 壁纸主色调自动匹配摇杆灯 + 零重编平台/eMMC 模拟器扩展）
- **Base Commit**: `main @ 3d1204f7`（PR #1–#6 已全部合并）
- **Updated By**: `Antigravity` (2026-12-17)

## Dispatch Notes (Gemini-Web -> Antigravity)

- **请 Antigravity 拉取 `feat/m6-web-wallpaper-led`，严格按 [`docs/specs/M6-web-wallpaper-led.md`](specs/M6-web-wallpaper-led.md) 完成以下 4 个核心交付**：
  1. **壁纸系统 + 主色调自动匹配摇杆灯**（`crates/flux-mod`、`crates/flux-app/src/canvas.rs`、`ui/state.rs`、`ui/render.rs`、`ui/mod.rs`）：
     - 引入纯 Rust JPEG 解码（如 `jpeg-decoder` 或 `zune-jpeg`，零 C 依赖），新增 `load_image` 与 `Canvas::draw_image_cover`（等比铺满裁切 1024×768）+ `bg_cache` 压暗遮罩层；
     - 实现 `extract_dominant_color` + `nearest_led_color`，从壁纸提取主色调并自动映射到 Pocket AIS 摇杆灯最接近的预设色（`red / yellow / green / cyan / blue / magenta / white`）；
     - `UserPrefs` 新增 `wallpaper`、`wallpaper_dim`、`led_color_source`（`follow_platform` / `follow_wallpaper`），并在掌机 `START` 系统菜单新增「背景壁纸」与「摇杆灯效」切换项。
  2. **零重编平台与 eMMC 模拟器扩展**（`crates/flux-core/src/platform.rs`、`launcher.rs`、`crates/flux-app/src/main.rs`）：
     - `PlatformDef` 新增可选 `args: Vec<String>`（支持 `{rom}` / `{chroot_rom}` / `{core}` 占位符）与 `env: BTreeMap<String, String>`；
     - 实现 `PlatformCatalog::load_with_overlays`，自动合并 `/mnt/sdcard/Config/platforms.d/*.toml` 与 `/mnt/sdcard/Mods/*/platforms.toml`（同 `id` 覆盖、新 `id` 追加，升级不丢失）；
     - 实现只读 eMMC / TF 卡 libretro `.so` 自动探测函数供 Web 管理页下拉选用。
  3. **嵌入式局域网 Web 管理台（`crates/flux-web`）与免重启热重载**：
     - 后台线程启动轻量 HTTP 服务（建议 `tiny_http`，监听 `0.0.0.0:8080`，端口冲突降级不阻塞 UI），单页 Editorial Dark 前端通过 `include_str!` 内嵌，零外部 CDN；
     - 完整实现 Spec 第 4.2 节的 REST API（状态、偏好/热键编辑与重置、壁纸上传/预览/删除 + 主色调与灯色返回、主题与 Core Mod、自定义平台增删与 eMMC 核心列表），所有文件接口做好路径穿越防护；
     - 通过共享 `Arc<AtomicU64>`（`reload_seq`）通知 `ui/mod.rs` 在 `≤300ms` 内免重启热重载 `UserPrefs`、壁纸与摇杆灯色、主题、热键及平台目录；在系统菜单或状态区域展示本机局域网访问地址。
  4. **校验与 Pocket AIS 真机验收**：
     - `cargo test --workspace` 全绿零警告（补齐主色调映射、Cover 裁切、平台 Overlay/参数模板、Web API 与路径穿越防护单元测试）；
     - `cargo check --workspace --target aarch64-unknown-linux-gnu` 零警告；
     - Pocket AIS 真机验证：浏览器访问 `:8080`、上传壁纸即时热更新 + 摇杆灯自动匹配主色调、网页修改热键免重启生效、网页添加自定义平台覆盖项生效（验收后清理临时测试壁纸与测试平台配置）。
- **省 Token 与硬件红线**：
  - 绝不写入 `/dev/mmcblk0`；保留 KMSDRM 16.6ms 节拍器与 64 位 `evdev ioctl` 不变量；
  - 无需运行 `--dump-frame` PNG 快照，也不要用 `read_file` 读取任何 PNG 图片。完成后回填下方执行报告并将 `Current Owner` 切回 `Gemini-Web`。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

- **PR**: [#7](https://github.com/dengzhan007/FluxUI/pull/7)（`feat/m6-web-wallpaper-led` → `main`）
- **核心改动摘要**：
  1. **壁纸系统与主色调摇杆灯**（`crates/flux-led/src/lib.rs`、`crates/flux-mod/src/lib.rs`、`crates/flux-app/src/canvas.rs`、`ui/state.rs`、`ui/render.rs`、`ui/mod.rs`）：
     - 引入纯 Rust `zune-jpeg`（零 C 依赖），新增 `load_image`（PNG/JPG 魔数+后缀分发）与 `Canvas::draw_image_cover`（居中等比铺满裁切，无黑边）及 `BgCache`（纳入 `wallpaper_version` 与 `wallpaper_dim_pct`）+ 暗化遮罩层。
     - 实现 `extract_dominant_color_argb`（~4000 像素采样、12 色相桶、`S^1.5 * V` 加权）与 `nearest_led_color`（映射 7 种预设摇杆灯色：`red / yellow / green / cyan / blue / magenta / white`）。
     - `UserPrefs` 新增 `wallpaper`、`wallpaper_dim`、`led_color_source`（`follow_platform` / `follow_wallpaper`），并在掌机 `START` 系统菜单新增「背景壁纸」与「摇杆灯效」切换项及顶部局域网 Web 地址提示。
  2. **零重编平台与 eMMC 模拟器扩展**（`crates/flux-core/src/platform.rs`、`launcher.rs`、`crates/flux-app/src/main.rs`）：
     - `PlatformDef` 新增可选 `args: Vec<String>`（支持 `{rom}` / `{chroot_rom}` / `{core}` 模板替换）与 `env: BTreeMap<String, String>`；`build_launch_plan_with_bridge` 与 `execute_launch_plan` 已适配注入。
     - 实现 `PlatformCatalog::load_with_overlays`（自动合并 `/mnt/sdcard/Config/platforms.d/*.toml` 与 `/mnt/sdcard/Mods/*/platforms.toml`，同 `id` 覆盖、新 `id` 追加）与只读 `discover_emmc_cores`。
  3. **嵌入式局域网 Web 管理台与免重启热重载**（`crates/flux-web/src/lib.rs`、`assets/index.html`、`crates/flux-app/src/ui/mod.rs`）：
     - 基于 `tiny_http` 在后台线程监听 `0.0.0.0:8080`（`FLUXUI_WEB_PORT` 可覆盖，绑定失败降级不阻塞 UI），内嵌 Editorial Dark 零 CDN 单页前端（4 个页签：壁纸与灯效、热键设置、主题与核心、平台与模拟器）。
     - 完整实现 Spec 4.2 REST API 与路径穿越防护（`sanitize_filename`），通过共享 `Arc<AtomicU64>`（`reload_seq`）通知 `ui/mod.rs` 在主循环内免重启热重载偏好、壁纸/灯色、主题、热键与平台目录。
- **验证与 CI 结果**：
  - `cargo test --workspace --offline`：**50 项单元测试全绿，零警告**（含 7 色主色调映射、16:9/9:16 Cover 裁切、Overlay 合并与参数模板、Web API 集成与路径穿越防护单测）。
  - **GitHub Actions CI（Run `50059892735`）**：`Host Check & Test`（25s）与 `Build Pocket AIS (aarch64)`（44s）全绿，产物 `fluxui-pocket-ais.zip` 通过 `adb-update.ps1` 部署至真机 `/mnt/sdcard/Frontends/fluxui`（SHA256: `95738cd7a877c59a11b601e92ce065742df281e1299151bb5b175f3ad7dc3a17`）。
  - **Pocket AIS 真机闭环验收**：
    - `GET /` 返回 `200`（22,887 字节），`GET /api/status` 返回 `platform_count=22`；
    - 上传红色测试 PNG `m6-test-red.png` 返回 `dominant_hex="#EF4444"`, `led_color="red"`，切换 `follow_wallpaper` 后掌机端热更新生效；
    - 修改 `modifier_tap_hold_ms=220` 持久化并免重启生效；新增 `m6test` 平台覆盖项写入 `custom.toml` 并即时识别；
    - 验收完成后已清理临时测试壁纸、`m6test` 自定义平台配置并恢复默认热键与 `follow_platform` 模式。
- **未决问题**：无（待 `Gemini-Web` 审阅 PR #7）。

### 历史归档
- **PR #6（已合并 @ `3d1204f7`，CI Run #69 全绿）**：右栏下方独立后台挂起游戏卡片（`64×64` 真实封面缩略图 + 绿色运行圆点 + `HOME 恢复`，替换原 1024×768 下会被静默跳过的顶栏胶囊）与像素裁剪水平跑马灯滚动（`Canvas::draw_text_marquee`，短文本零空转唤醒 CPU）。
- **PR #5（已合并 @ `933b6316`，CI Run #67 全绿）**：M5 数据驱动 `HotkeyConfig`（`HOME` / `SELECT` 共享修饰键 + `SELECT` 150ms Tap-Hold + `START` 0ms 纯游戏透传 + `reset_with_held` 修复 `HOME` 恢复弹回）、`HOME` 内存挂起 / 0ms 瞬切恢复（`SuspendedSession`）、以及 `linkSlot` 式 Core Mod 四级核心扩展（`[[cores]]` / `UserPrefs.platform_cores`）。
- **PR #4（已合并 @ `d1b85665`）**：M4 进程内直启 libretro 核心宿主（`crates/flux-libretro`、`flux-audio` 低延迟 PCM 环形缓冲与 1.45× 软限幅响度统一、`ingame.rs` 零重连循环、原生音量 OSD 与暂停菜单、三级核心策略），Pocket AIS GBA 实测稳定 59.7 FPS、0 条 `pageflip: -16`。
- **PR #3（已合并 @ `9e348002`）**：`flux-audio`（懒打开 + 1.2s 自动挂起消 RK817 底噪、`tanh` 软饱和音效、WAV BGM、25 Hz LED 律动）、RK817 感知音量曲线、`canvas.rs` 60fps 优化 + 16.6ms 节拍器、RetroArch chroot `linuxraw` + `/dev/tty1` 真机闭环。
- **PR #2（已合并 @ `1f3536a7`）**：M3 极简杂志 UI、Mod 主题、3 套启动动效、模块拆分、`--dump-frame` 闭环、掌机大字号基线。
- **PR #1（已合并 @ `75d1ef11`）**：Mali-G52 GLES2 KMSDRM、`evdev` 全按键、中文字体、22 平台目录、UART1 摇杆灯。
