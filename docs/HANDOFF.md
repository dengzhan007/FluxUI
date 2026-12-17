# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Gemini-Web`
- **Active Branch**: `feat/m7-library-history-upload`
- **Active Spec**: [`docs/specs/M7-library-history-upload.md`](specs/M7-library-history-upload.md)（M7：收藏夹 / 最近游玩 / 游玩时长 + 首字母快速跳转 / 多盘选盘 + Web 端流式 ROM & 封面上传）
- **Base Commit**: `main @ 4d2e5dcc`（PR #1–#7 已全部合并）
- **Updated By**: `Antigravity` (2026-12-17)

## Dispatch Notes (Gemini-Web -> Antigravity)

- **请 Antigravity 拉取 `feat/m7-library-history-upload`，严格按 [`docs/specs/M7-library-history-upload.md`](specs/M7-library-history-upload.md) 完成以下 4 个核心交付**：
  1. **收藏夹 / 最近游玩 / 游玩时长统计**（`PlayStatsStore` 独立落盘 `play_stats.toml`，不污染 `user.toml`）：
     - 顶部 `CategoryTab` 增加「最近」「收藏」虚拟视图（注意测量 1024px 宽度避免与右侧状态栏重叠，可将「街机与移植」简写为「街机」）；
     - 主界面列表按 `SELECT`（`InputAction::ToggleFavorite`）一键切换收藏，带金色星标与 Toast；
     - 直启 libretro（仅统计活跃游戏时间，挂起期不计）与外部模拟器退出后自动累加游玩时长并落盘，右侧元数据胶囊展示游玩时长。
  2. **游戏快捷跳转与多盘选盘**：
     - 接入 `L2` / `R2` 在游戏列表按首字符分组快速跳转，并弹出 `1.0s` 大字首字母 OSD；
     - 启动 `disc_paths.len() > 1` 的多盘游戏时弹出「选择光盘启动」模态框（支持 `.m3u` 默认启动或指定 Disc 1/2/3；若已挂起同一游戏则直接 0ms 恢复）。
  3. **Web 端流式 ROM 与封面拖拽上传 / 替换**（`crates/flux-web` + `flux-core/scanner.rs` + `ui/state.rs`）：
     - 新增 `GET /api/library`、`POST /api/library/favorite`、`POST /api/roms/upload`（**必须流式分块写临时文件再 rename，严禁整包读入内存**，校验平台/后缀/路径穿越）、`DELETE /api/roms`、`POST /api/covers/upload`（≤15MB PNG/JPG 写入 `<platform>/Imgs/<rom_stem>.<ext>`）、`GET /api/covers/file`；
     - 确保 `scanner.rs` 与 `state.rs::get_cover` 使用 `load_image` 完整兼容 PNG/JPG 封面，且 `apply_hot_reload` 清空 `cover_cache` 实现替换封面 ≤300ms 生效；
     - `index.html` 新增「游戏库与上传」页签（平台筛选、关键词搜索、拖拽上传 ROM 带进度条、收藏切换、单游戏更换封面与时长展示）。
  4. **校验与 Pocket AIS 真机闭环验收**：
     - `cargo test --workspace` 全绿零警告（含 `PlayStatsStore`、首字母跳转、多盘选盘、Web 流式上传/后缀校验/路径穿越/封面替换集成单测）；
     - `cargo check --workspace --target aarch64-unknown-linux-gnu` 零警告；
     - Pocket AIS 真机验收：`SELECT` 收藏与「收藏」/「最近」Tab + 游玩时长统计、`L2`/`R2` 快捷跳转 OSD、Web 拖拽上传测试 ROM + 替换封面并免重启生效（验收后清理临时 ROM、封面与测试游玩记录）。
- **省 Token 与硬件红线**：
  - 绝不写入 `/dev/mmcblk0`；保留 KMSDRM 16.6ms 节拍器与 64 位 `evdev ioctl` 不变量；大 ROM 上传必须流式落盘防 OOM；
  - 无需运行 `--dump-frame` PNG 快照，也不要用 `read_file` 读取任何 PNG 图片。完成后回填下方执行报告并将 `Current Owner` 切回 `Gemini-Web`。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

- **改动摘要**：
  1. **收藏夹 / 最近游玩 / 游玩时长统计（`flux-core`）**：
     - 新增 [`crates/flux-core/src/history.rs`](../crates/flux-core/src/history.rs)（`PlayStatsStore`、`GamePlayMeta`、`default_play_stats_path`、`format_play_duration`），独立原子落盘 `$FLUXUI_INSTANCE_DIR/play_stats.toml`（回退 `/mnt/sdcard/Config/play_stats.toml`）。
     - [`crates/flux-core/src/scanner.rs`](../crates/flux-core/src/scanner.rs) 新增 `Imgs/` / `imgs/` 封面扫描回退，支持 `.png` / `.jpg` / `.jpeg`。
  2. **掌机 UI 交互与多盘选盘 / 首字母跳转（`flux-app`）**：
     - [`crates/flux-app/src/sdl2/mod.rs`](../crates/flux-app/src/sdl2/mod.rs) 与 [`crates/flux-app/src/sdl2/evdev.rs`](../crates/flux-app/src/sdl2/evdev.rs) 接入 `InputAction::ToggleFavorite`（`SELECT` / `F`）与 `JumpPrev` / `JumpNext`（`L2`/`R2`，同时支持数字按键 `BTN_TL2`/`BTN_TR2` 与霍尔扳机 `ABS_Z`/`ABS_RZ` 滞后防抖）。
     - [`crates/flux-app/src/ui/state.rs`](../crates/flux-app/src/ui/state.rs) 扩展 `CategoryTab`（`全部 / 最近 / 收藏 / 掌机 / 卡带 / 光盘 / 街机`）、跨平台虚拟视图、首字符分组跳转 `compute_initial_jump`、多盘选盘 `build_disc_options`，`get_cover` 改用 `load_image` 完整兼容 PNG/JPG 并在 `apply_hot_reload` 清空 `cover_cache` 与重载 `play_stats`。
     - [`crates/flux-app/src/ui/render.rs`](../crates/flux-app/src/ui/render.rs) 与 [`crates/flux-app/src/ui/mod.rs`](../crates/flux-app/src/ui/mod.rs) 实现星标 `★`、跨平台 `[TAG]`、游玩时长胶囊、1.0s 首字母大字 OSD、「选择光盘启动」模态框，以及直启 libretro（仅活跃游戏时间）与外部模拟器游玩时长统计。
  3. **Web 端流式 ROM & 封面上传（`flux-web`）**：
     - [`crates/flux-web/src/lib.rs`](../crates/flux-web/src/lib.rs) 新增 `GET /api/library`、`POST /api/library/favorite`、`POST /api/roms/upload`（`BufWriter` + `std::io::copy` 流式写 `.uploading` 临时文件再原子 `rename`，上限 2GB 防 OOM，校验平台/后缀/路径穿越）、`DELETE /api/roms`、`POST /api/covers/upload`（≤15MB PNG/JPG 校验与替换写入 `Imgs/<rom_stem>.<ext>`）、`GET /api/covers/file`。
     - [`crates/flux-web/src/assets/index.html`](../crates/flux-web/src/assets/index.html) 新增第 5 页签「游戏库与上传」（平台筛选、关键词搜索、拖拽上传进度条、收藏星标、更换封面、删除 ROM）。
- **验证结果**：
  - `RUSTFLAGS="-D warnings" cargo test --workspace`：54/54 单元测试全绿、**零警告**（含 `PlayStatsStore`、`initial_jump_groups_and_wraps`、`multi_disc_options_include_m3u_and_discs`、Web API 流式上传/后缀校验/路径穿越/封面替换/收藏/删除集成单测）。
  - **GitHub Actions CI（Run `50066355827`）**：`Host Check & Test` 与 `Build Pocket AIS (aarch64)` 全绿通过；PR #8：https://github.com/dengzhan007/FluxUI/pull/8 。
  - **Pocket AIS 真机闭环验收**：已通过 `adb-update.ps1` 下发 CI 产物（SHA256 `fba3261c0e88646f17e0235fb8748bf9c4e670b2a2d052f1bdf0ee82fabba227`）并重启 `fluxui`（`ARM / Mali-G52` GLES2 1024×768、`evdev=2`）；实测 `POST /api/roms/upload`、`POST /api/covers/upload`、`GET /api/library`（`has_cover: true`）、`GET /api/covers/file`（HTTP 200）、`POST /api/library/favorite`（`play_stats.toml` 落盘于 `/mnt/sdcard/.baseos/instances/fluxui--pocket-ais/play_stats.toml`）、`DELETE /api/roms` 全流程通过，且已清理测试 ROM、测试封面与测试 `play_stats.toml`（注：物理按键 `SELECT` / `L2` / `R2` 与实机游玩时长交互已由代码与单测覆盖，待掌机持握复测）。

### 历史归档
- **PR #7（已合并 @ `4d2e5dcc`，CI Run #72 全绿）**：M6 Phase 1 嵌入式局域网 Web 管理台（`tiny_http` `:8080`、零 CDN 单页、`Arc<AtomicU64>` 免重启热重载）、PNG/JPG（`zune-jpeg`）壁纸 Cover 铺满 + 压暗遮罩 + 主色调自动匹配 7 色摇杆灯（`follow_wallpaper` / `follow_platform`），以及零重编平台 Overlay（`platforms.d/*.toml`、`Mods/*/platforms.toml`、`{rom}`/`{chroot_rom}`/`{core}` 参数模板与只读 eMMC 核心探测）。
- **PR #6（已合并 @ `3d1204f7`，CI Run #69 全绿）**：右栏下方独立后台挂起游戏卡片（`64×64` 真实封面缩略图 + 绿色运行圆点 + `HOME 恢复`）与像素裁剪水平跑马灯滚动（`Canvas::draw_text_marquee`，短文本零空转唤醒 CPU）。
- **PR #5（已合并 @ `933b6316`，CI Run #67 全绿）**：M5 数据驱动 `HotkeyConfig`（`HOME` / `SELECT` 共享修饰键 + `SELECT` 150ms Tap-Hold + `START` 0ms 纯游戏透传 + `reset_with_held` 修复 `HOME` 恢复弹回）、`HOME` 内存挂起 / 0ms 瞬切恢复（`SuspendedSession`）、以及 `linkSlot` 式 Core Mod 四级核心扩展（`[[cores]]` / `UserPrefs.platform_cores`）。
- **PR #4（已合并 @ `d1b85665`）**：M4 进程内直启 libretro 核心宿主（`crates/flux-libretro`、`flux-audio` 低延迟 PCM 环形缓冲与 1.45× 软限幅响度统一、`ingame.rs` 零重连循环、原生音量 OSD 与暂停菜单、三级核心策略），Pocket AIS GBA 实测稳定 59.7 FPS、0 条 `pageflip: -16`。
- **PR #3（已合并 @ `9e348002`）**：`flux-audio`（懒打开 + 1.2s 自动挂起消 RK817 底噪、`tanh` 软饱和音效、WAV BGM、25 Hz LED 律动）、RK817 感知音量曲线、`canvas.rs` 60fps 优化 + 16.6ms 节拍器、RetroArch chroot `linuxraw` + `/dev/tty1` 真机闭环。
- **PR #2（已合并 @ `1f3536a7`）**：M3 极简杂志 UI、Mod 主题、3 套启动动效、模块拆分、`--dump-frame` 闭环、掌机大字号基线。
- **PR #1（已合并 @ `75d1ef11`）**：Mali-G52 GLES2 KMSDRM、`evdev` 全按键、中文字体、22 平台目录、UART1 摇杆灯。
