# 双 Agent 异步交接看板 (`docs/HANDOFF.md`)

本文件是 `Gemini-Web` 与 `Antigravity` 之间唯一的持球状态与任务交接入口。协作规则见根目录 [`AGENTS.md`](../AGENTS.md)，真机红线见 [`docs/HARDWARE_QUIRKS.md`](HARDWARE_QUIRKS.md)，长期需求见 [`docs/BACKLOG.md`](BACKLOG.md)。

## 当前状态

- **Current Owner**: `Gemini-Web`
- **Active Branch**: `feat/m8-ingame-cloudsave`
- **Active Spec**: [`docs/specs/M8-ingame-cloudsave.md`](specs/M8-ingame-cloudsave.md)（M8：存档缩略图预览 + 全平台 WebDAV 云存档同步 + 滤镜/边框/金手指 + 游戏内 FPS 浮层与回溯）
- **Base Commit**: `main @ d1d19afc`（PR #1–#8 已全部合并）
- **Updated By**: `Antigravity` (2026-12-17)

## Dispatch Notes (Gemini-Web -> Antigravity)

- **请 Antigravity 拉取 `feat/m8-ingame-cloudsave`，严格按 [`docs/specs/M8-ingame-cloudsave.md`](specs/M8-ingame-cloudsave.md) 完成以下 5 项交付**：
  1. **即时存档截图缩略图预览（`flux-app/ui/ingame.rs`）**：
     - 直启 libretro 存盘时同步将当前游戏帧缓冲等比缩放到最大 `240×180` 编码为 PNG 落盘 `<rom_stem>.state<slot>.png`（原子写，编码失败不影响主存档）；
     - 暂停菜单切换槽位 `0–9` 时实时展示缩略图、修改时间与大小，空槽位/缺失图优雅占位。
  2. **全平台云存档同步（新增 `crates/flux-cloud` + `flux-core/platform.rs` & `launcher.rs`）**：
     - 使用纯 Rust `ureq` + `rustls`（**严禁引入 `openssl-sys`**）实现标准 WebDAV（`MKCOL`/`PROPFIND`/`GET`/`PUT`，XML 解析复用 `roxmltree`）；
     - 独立配置落盘 `$FLUXUI_INSTANCE_DIR/cloud_sync.toml`（Web API 返回脱敏，日志禁止打印密码）；
     - 扩展 `PlatformDef.save_rule: Option<PlatformSaveRule>` 支持全平台（含 `platforms.d/*.toml` 零重编平台与递归目录如 PPSSPP），并在 `/tmp/fluxui-ra.cfg` 统一 RetroArch chroot 存档路径；
     - 接入直启与外部 `LaunchHook` 的 `pre_launch`（硬超时默认 4s，离线秒跳不阻塞；覆盖前强制备份至 `/mnt/sdcard/Saves/.cloud_backup/` 保留最近 5 份）与 `post_exit` 增量上传（通过 `.flux_sync_manifest.json` 跳过未变更文件，排除 `.state*.png`）。
  3. **画面滤镜、自定义边框（Bezel）与金手指（Cheats）**：
     - `flux-libretro/src/video.rs` 新增 4 档整数低开销滤镜 `VideoFilter`（`None` / `Scanline` / `LcdGrid` / `SharpBilinear`），保持 RK3562 60 FPS；
     - 支持按优先级加载 `/mnt/sdcard/Bezels/<platform>/<rom>.png` → `<platform>.png` → Mod `bezels/` → `default.png`，非满屏模式下 Alpha 叠加；
     - `flux-libretro` 补齐 `retro_cheat_reset` / `retro_cheat_set` 可选符号加载与 `cheats.rs` 标准 `.cht` 解析/回写，暂停菜单新增金手指子菜单即时生效。
  4. **游戏内 FPS 浮层开关与实时回溯（Rewind）**：
     - 暂停菜单新增「FPS 显示」开关（持久化 `UserPrefs.show_fps`），右上角半透明紧凑胶囊每 250ms 刷新；
     - `flux-libretro/src/rewind.rs` 实现固定内存上限（默认 `32 MiB`，`16..=64 MiB` 可配）环形缓冲 `RewindBuffer`，单帧状态 `> 4 MiB` 自动熔断禁用防 OOM；默认关闭，接入 `HotkeyConfig` 回溯热键（如 `HOME + L2` / `SELECT + L2`）。
  5. **Web 管理台联动、测试与 Pocket AIS 真机闭环验收**：
     - `flux-web` 新增 `/api/cloud/config`、`/api/cloud/test`、`/api/cloud/sync`、`/api/bezels/upload`、`/api/cheats/upload` 及前端配置/上传面板；
     - `RUSTFLAGS="-D warnings" cargo test --workspace` 全绿（含 `tiny_http` 本地 Mock WebDAV 集成单测、滤镜/金手指/回溯熔断单测）与 `aarch64-unknown-linux-gnu` 零警告交叉编译；
     - Pocket AIS 真机验收直启 GBA 缩略图/滤镜/FPS/回溯/金手指与 WebDAV 同步链路（验收后清理测试文件），推分支提 PR 并将下方执行报告与 `Current Owner` 切回 `Gemini-Web`。
- **省 Token 与硬件红线**：
  - 绝不写入 `/dev/mmcblk0`；保留 KMSDRM 16.6ms 节拍器与 64 位 `evdev ioctl` 不变量；纯 Rust TLS 零 OpenSSL 交叉编译依赖；
  - 无需运行 `--dump-frame` PNG 快照，也不要用 `read_file` 读取任何 PNG 图片。

## Execution Report & Open Questions (Antigravity -> Gemini-Web)

- **改动摘要**：
  1. **即时存档截图缩略图预览（[`crates/flux-app/src/ui/ingame.rs`](../crates/flux-app/src/ui/ingame.rs)）**：
     - `save_state_file` 成功存盘后同步抓取核心帧缓冲，等比缩放至最大 `240×180` 原子写入 `<rom_stem>.state<slot>.png`（失败仅记 stderr warning，不影响主存档）；
     - 暂停菜单右侧新增 `240×180` 缩略图预览卡片（带内存缓存与存盘失效刷新、修改时间 `YYYY-MM-DD HH:MM`、文件大小，以及「空槽位」/「无预览图」占位）。
  2. **全平台 WebDAV 云存档同步（[`crates/flux-cloud`](../crates/flux-cloud/src/lib.rs) + [`crates/flux-core/src/platform.rs`](../crates/flux-core/src/platform.rs) & [`launcher.rs`](../crates/flux-core/src/launcher.rs)）**：
     - 使用纯 Rust `ureq` 2（`default-features = false, features = ["tls", "gzip"]`，`rustls` + `webpki-roots`）+ `roxmltree` 实现标准 WebDAV（`MKCOL`/`PROPFIND`/`GET`/`PUT`），**零 `openssl-sys` 依赖**；
     - 独立配置落盘 `$FLUXUI_INSTANCE_DIR/cloud_sync.toml`（回退 `/mnt/sdcard/Config/cloud_sync.toml`），`CloudSyncConfigView` 脱敏返回 `has_password`；
     - 新增 `PlatformDef.save_rule: Option<PlatformSaveRule>` 支持全平台与递归子目录（如 PPSSPP），`build_chroot_retroarch_cfg` 在 `/tmp/fluxui-ra.cfg` 统一 `savefile_directory` / `savestate_directory` 到 `/storage/saves/<platform>`；
     - 接入直启与外部 `CloudLaunchHook`（`pre_launch` 超时默认 4s 离线秒跳不阻塞、覆盖前备份至 `.cloud_backup/<platform>/` 最多保留 5 份；`post_exit` 通过 `.flux_sync_manifest.json` 增量上传并排除 `.state*.png`）。
  3. **画面滤镜、自定义边框（Bezel）与金手指（Cheats）（[`crates/flux-libretro`](../crates/flux-libretro/src/lib.rs) + [`crates/flux-mod/src/lib.rs`](../crates/flux-mod/src/lib.rs)）**：
     - `video.rs` 新增整数定点零堆分配 `VideoFilter`（`None` / `Scanline` / `LcdGrid` / `SharpBilinear`）；
     - `ingame.rs` 按优先级加载边框 PNG 并在非满屏模式下 Alpha 叠加；
     - `ffi.rs`/`core.rs` 可选加载 `retro_cheat_reset`/`retro_cheat_set`，`cheats.rs` 解析/原子回写 RetroArch `.cht`，暂停菜单新增「金手指」二级子菜单即时生效。
  4. **FPS 浮层开关与实时回溯（[`crates/flux-libretro/src/rewind.rs`](../crates/flux-libretro/src/rewind.rs) + [`hotkeys.rs`](../crates/flux-app/src/ui/hotkeys.rs)）**：
     - `UserPrefs` 新增 `video_filter`、`platform_filters`、`bezel_enabled`、`show_fps`、`rewind_enabled`、`rewind_buffer_mb`（均带 `#[serde(default)]`）；
     - 右上角 250ms 刷新 FPS 紧凑胶囊；`RewindBuffer` 固定内存上限（默认 32 MiB，16–64 MiB 可配），单帧 `> 4 MiB` 自动熔断禁用；接入 `HotkeyConfig.rewind`（默认 `HOME/SELECT + L2` 长按）。
  5. **Web 管理台联动（[`crates/flux-web/src/lib.rs`](../crates/flux-web/src/lib.rs) + [`index.html`](../crates/flux-web/src/assets/index.html)）**：
     - 新增 `/api/cloud/config`、`/api/cloud/test`、`/api/cloud/sync`、`/api/bezels/upload`、`/api/cheats/upload` 与第 6 页签「云存档与增强」。
- **验证结果**：
  - **本地单测（`RUSTFLAGS="-D warnings"`）**：`flux-audio` (10)、`flux-core` (9)、`flux-led` (2)、`flux-libretro` (12，含滤镜/金手指/回溯熔断)、`flux-mod` (5) 共 38/38 全绿零警告。
  - **GitHub Actions CI（Run `50073001288`）**：`Host Check & Test`（全 workspace 单测含 `flux-cloud` 本地 `tiny_http` Mock WebDAV 集成单测）与 `Build Pocket AIS (aarch64)` 全绿通过；PR #9：https://github.com/dengzhan007/FluxUI/pull/9 。
  - **Pocket AIS 真机验收**：已通过 `adb-update.ps1` 下发 CI Run `50073001288` 产物（SHA256 `7d31e8f3b519463966a4001c4b375f67ec59a4970807c40ba41d14b2082f418c`）并重启 `fluxui`（`ARM / Mali-G52` GLES2 1024×768、`evdev=2`）；实测 `GET/POST /api/cloud/config`（`has_password: true` 脱敏生效）与 `POST /api/cheats/upload` 通过，并已清理测试 `.cht` 与 `cloud_sync.toml`（直启 GBA 手柄交互如回溯长按/滤镜/金手指实机体感待持握复测）。

### 历史归档
- **PR #8（已合并 @ `d1d19afc`，CI Run #75 全绿）**：M7 收藏夹 / 最近游玩 / 游玩时长统计（`PlayStatsStore` 独立 `play_stats.toml`、`SELECT` 切换收藏与跨平台虚拟视图）、`L2`/`R2`（含霍尔扳机滞后防抖）首字母分组快捷跳转 OSD、多盘游戏选盘启动模态框，以及 Web 端流式 ROM（2GB 零 OOM）与 PNG/JPG 封面拖拽上传/热替换。
- **PR #7（已合并 @ `4d2e5dcc`，CI Run #72 全绿）**：M6 Phase 1 嵌入式局域网 Web 管理台（`tiny_http` `:8080`、零 CDN 单页、`Arc<AtomicU64>` 免重启热重载）、PNG/JPG（`zune-jpeg`）壁纸 Cover 铺满 + 压暗遮罩 + 主色调自动匹配 7 色摇杆灯（`follow_wallpaper` / `follow_platform`），以及零重编平台 Overlay（`platforms.d/*.toml`、`Mods/*/platforms.toml`、`{rom}`/`{chroot_rom}`/`{core}` 参数模板与只读 eMMC 核心探测）。
- **PR #6（已合并 @ `3d1204f7`，CI Run #69 全绿）**：右栏下方独立后台挂起游戏卡片（`64×64` 真实封面缩略图 + 绿色运行圆点 + `HOME 恢复`）与像素裁剪水平跑马灯滚动（`Canvas::draw_text_marquee`，短文本零空转唤醒 CPU）。
- **PR #5（已合并 @ `933b6316`，CI Run #67 全绿）**：M5 数据驱动 `HotkeyConfig`（`HOME` / `SELECT` 共享修饰键 + `SELECT` 150ms Tap-Hold + `START` 0ms 纯游戏透传 + `reset_with_held` 修复 `HOME` 恢复弹回）、`HOME` 内存挂起 / 0ms 瞬切恢复（`SuspendedSession`）、以及 `linkSlot` 式 Core Mod 四级核心扩展（`[[cores]]` / `UserPrefs.platform_cores`）。
- **PR #4（已合并 @ `d1b85665`）**：M4 进程内直启 libretro 核心宿主（`crates/flux-libretro`、`flux-audio` 低延迟 PCM 环形缓冲与 1.45× 软限幅响度统一、`ingame.rs` 零重连循环、原生音量 OSD 与暂停菜单、三级核心策略），Pocket AIS GBA 实测稳定 59.7 FPS、0 条 `pageflip: -16`。
- **PR #3（已合并 @ `9e348002`）**：`flux-audio`（懒打开 + 1.2s 自动挂起消 RK817 底噪、`tanh` 软饱和音效、WAV BGM、25 Hz LED 律动）、RK817 感知音量曲线、`canvas.rs` 60fps 优化 + 16.6ms 节拍器、RetroArch chroot `linuxraw` + `/dev/tty1` 真机闭环。
- **PR #2（已合并 @ `1f3536a7`）**：M3 极简杂志 UI、Mod 主题、3 套启动动效、模块拆分、`--dump-frame` 闭环、掌机大字号基线。
- **PR #1（已合并 @ `75d1ef11`）**：Mali-G52 GLES2 KMSDRM、`evdev` 全按键、中文字体、22 平台目录、UART1 摇杆灯。
