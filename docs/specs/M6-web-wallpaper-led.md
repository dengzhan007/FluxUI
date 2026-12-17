# M6 Spec: 局域网 Web 管理台 + 壁纸主色调摇杆灯 + 零重编平台扩展

- **Branch**: `feat/m6-web-wallpaper-led`
- **Base**: `main @ 3d1204f7`（含 PR #1–#6）
- **Target Hardware**: AISLPC Pocket AIS（RK3562 / 1024×768 4:3 / Mali-G52 GLES2 KMSDRM / RK817 ALSA / UART1 RGB 摇杆灯 / Ubuntu GLIBC 2.39 BaseOS）
- **Scope**: M6 Phase 1（Web 管理台 + 壁纸与主色调摇杆灯 + 零重编 eMMC/TF 平台与模拟器扩展 + 免重启热重载）。ROM/封面网页拖拽上传与 `LinkSave` 云存档执行留作 M6 Phase 2。

---

## 1. 目标与非目标

### 目标
1. **壁纸系统 + 主色调自动匹配摇杆灯**：支持 PNG/JPG 壁纸扫描、Cover 铺满裁切与暗化遮罩，自动提取壁纸主色调并映射到 Pocket AIS 摇杆灯最接近的预设色。
2. **零重编平台与模拟器扩展**：eMMC 新增独立模拟器或 libretro 核心后，无需修改或重编前端，通过 TF 卡扩展目录（`platforms.d/*.toml`）或 Web 管理页即可追加/覆盖平台定义，支持自定义命令行参数模板与环境变量。
3. **嵌入式局域网 Web 管理台（`crates/flux-web`）**：单页无外部 CDN，支持手机/电脑浏览器局域网访问，提供热键可视编辑、壁纸上传与灯效预览、主题/字号/音效/Core Mod 切换，以及自定义平台与 eMMC 核心探测。
4. **免重启热重载**：Web 端保存任何配置或切换壁纸后，掌机 UI 主循环在 `≤300ms` 内自动生效，不中断当前体验、不破坏 60 FPS 与零空转 CPU 原则。

### 非目标（M6 Phase 2）
- 网页端批量上传/刮削 ROM 与封面；
- `LinkSave` / WebDAV 云存档的自动上传下载执行。

---

## 2. 模块一：壁纸系统与主色调摇杆灯联动

### 2.1 存储与持久化（`crates/flux-mod/src/lib.rs`）
- 新增壁纸目录解析函数 `default_wallpapers_dir() -> PathBuf`：
  - 优先环境变量 `FLUXUI_WALLPAPERS_DIR`，默认 `/mnt/sdcard/Wallpapers`。
- `UserPrefs` 新增字段（均带 `#[serde(default)]`，保持向后兼容）：
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
  #[serde(rename_all = "snake_case")]
  pub enum LedColorSource {
      #[default]
      FollowPlatform,
      FollowWallpaper,
  }

  // UserPrefs 新增字段：
  pub wallpaper: Option<String>,        // 壁纸文件名或绝对路径；None 表示使用主题默认背景
  pub wallpaper_dim: Option<f32>,       // 暗化遮罩强度 0.0..=0.85，默认 0.45
  pub led_color_source: LedColorSource, // 摇杆灯颜色来源（跟随平台 / 跟随壁纸主色调）
  ```
- 新增 `discover_wallpapers(dir: &Path) -> Vec<PathBuf>`：扫描 `.png` / `.jpg` / `.jpeg`（大小写不敏感），按文件名升序排列。

### 2.2 图片解码、Cover 铺满渲染与暗化遮罩（`crates/flux-app/src/canvas.rs`）
- 引入轻量纯 Rust JPEG 解码依赖（如 `jpeg-decoder` 或 `zune-jpeg`，零 C 依赖，不破坏 `aarch64-unknown-linux-gnu` 交叉编译）。
- 新增 `pub fn load_image(path: &Path) -> Option<DecodedImage>`，按魔数/后缀自动分发 `load_png` / `load_jpeg`。
- 新增 `Canvas::draw_image_cover(&mut self, img: &DecodedImage, x: i32, y: i32, w: i32, h: i32)`：
  - 按 `scale = (w / img.w).max(h / img.h)` 居中裁切铺满目标矩形，消除非 4:3 壁纸黑边。
- 渲染集成（`crates/flux-app/src/ui/render.rs`）：
  - 在 `bg_cache` 静态背景缓存生成阶段：若存在用户壁纸则调用 `draw_image_cover(bg, 0, 0, 1024, 768)`，再叠加一层 `with_alpha(0x0000_0000, (dim.clamp(0.0, 0.85) * 255.0) as u8)` 全屏暗化遮罩，确保深/浅文字对比度；
  - `BgCache` 键需纳入 `wallpaper_version: u64` 与 `wallpaper_dim_pct: u8`，避免切壁纸或调压暗时命中旧缓存。

### 2.3 壁纸主色调提取与最接近摇杆灯映射（`crates/flux-app/src/canvas.rs` 或 `crates/flux-led/src/lib.rs`）
- 硬件摇杆灯已知预设色（见 `config/platforms.toml` 与 BaseOS `baseos-ledd`）：
  - `red` (`#EF4444`)、`yellow` (`#FACC15`)、`green` (`#22C55E`)、`cyan` (`#06B6D4`)、`blue` (`#3B82F6`)、`magenta` (`#D946EF`)、`white` (`#F8FAFC`)。
- 实现纯函数 `extract_dominant_color(img: &DecodedImage) -> (u8, u8, u8)` 与 `nearest_led_color(r: u8, g: u8, b: u8) -> &'static str`：
  1. **采样与过滤**：按步长均匀采样约 `~4000` 像素（全图 ≤1ms）；跳过过暗像素（亮度 `V < 0.14`）与近白/过曝像素（`V > 0.96 && S < 0.08`）。
  2. **主色聚合**：将彩色像素按色相分 12 桶（或量化到 4-bit/通道 RGB 桶），以 `weight = saturation^1.5 * value` 加权求和，选权重最高桶的加权平均 RGB；若有效彩色像素占比 `< 8%`（黑白/灰阶壁纸），直接返回 `(240, 244, 248)`。
  3. **映射到摇杆灯**：若主色饱和度 `S < 0.16`，返回 `"white"`；否则按色相区间 / 感知加权 RGB 距离映射到 6 个彩色预设中最接近的一个：
     - `red` / `yellow` / `green` / `cyan` / `blue` / `magenta`。
- 联动策略（`ui/state.rs` & `ui/mod.rs`）：
  - 当 `led_color_source == FollowWallpaper` 且当前已加载壁纸时，主界面与平台切换均保持壁纸主色调对应的摇杆灯颜色（不再被平台色覆盖）；切回 `FollowPlatform` 或无壁纸时立即恢复平台色联动。
  - 启动游戏时仍按游戏平台 `led_color`（或保留壁纸色），退出回主界面恢复当前策略。
- 掌机 `START` 系统菜单新增 2 项（紧凑排布，保证 1024×768 弹窗不溢出）：
  - **「背景壁纸」**：`◀ 默认 / <文件名> ▶`（左右切换并即时预览 + 联动摇杆灯）；
  - **「摇杆灯效」**：`◀ 跟随平台 / 跟随壁纸 (主色) ▶`。

---

## 3. 模块二：零重编平台与 eMMC 模拟器扩展

### 3.1 `PlatformDef` 扩展（`crates/flux-core/src/platform.rs` & `launcher.rs`）
- `PlatformDef` 新增两个可选字段（向后兼容现有 `config/platforms.toml`）：
  ```rust
  #[serde(default)]
  pub args: Vec<String>,                  // 可选自定义参数模板，支持 {rom} / {chroot_rom} / {core}
  #[serde(default)]
  pub env: BTreeMap<String, String>,      // 可选附加环境变量（如 LD_PRELOAD、SDL_VIDEODRIVER 等）
  ```
- `build_launch_plan_with_bridge` 行为：
  - 若 `platform.args` 为空：保持现有默认行为 100% 不变（`retroarch` / `emmc_bridge` / `direct`）；
  - 若 `platform.args` 非空：
    - 将每个参数中的 `{rom}` 替换为宿主机 ROM 路径、`{chroot_rom}` 替换为 `map_host_rom_to_chroot(&game.rom_path)`、`{core}` 替换为 `resolve_chroot_core_path(&platform.core)`；
    - `RunnerKind::EmmcBridge`：以 `baseos-emmc-bridge exec [/usr/bin/env K=V ...] <core> <expanded_args...>` 执行；
    - `RunnerKind::Direct`：以 `<core> <expanded_args...>` 执行并附加 `platform.env`；
    - `RunnerKind::Retroarch`：仍走 libretro 流程，若配置了 `env` 则在外部 RetroArch 回退命令中注入。

### 3.2 TF 卡外部平台目录合并加载（升级不覆盖）
- 新增 `PlatformCatalog::load_with_overlays(base_path: &Path, overlay_dirs: &[PathBuf]) -> Result<Self, String>`：
  - 先加载包内 `config/platforms.toml`；
  - 再按序扫描以下目录中的所有 `.toml`（忽略不存在目录，单文件语法错误仅 `eprintln!` 警告不阻塞启动）：
    1. `/mnt/sdcard/Config/platforms.d/`（支持环境变量 `FLUXUI_PLATFORMS_DIR` 覆盖，Web 管理页新增/编辑的自定义平台写入此处 `custom.toml`）；
    2. `/mnt/sdcard/Mods/*/platforms.toml`（允许 Mod 包直接自带新平台声明）。
  - 合并规则：相同 `id` 的平台项后者覆盖前者；新 `id` 按发现顺序追加到目录末尾。

### 3.3 eMMC 模拟器 / 核心自动探测
- 在 `flux-core` 或 `flux-web` 新增只读探测辅助函数（绝不写入 eMMC）：
  - 探测 `/usr/lib/libretro/*.so`、`/mnt/emmc/usr/lib/libretro/*.so`、`/mnt/sdcard/Cores/*.so` 以及 `/mnt/sdcard/Mods/*` 中的 `.so`；
  - 返回去重排序后的可用 libretro 核心列表，供 Web 页「平台与模拟器」下拉框直接选择。

---

## 4. 模块三：嵌入式局域网 Web 管理台（`crates/flux-web`）

### 4.1 架构与依赖约束
- 保持轻量零重框架：使用 `tiny_http`（纯同步多线程/单线程轻量 HTTP 服务器，无 `tokio` 膨胀，二进制增量极小，交叉编译 `aarch64-unknown-linux-gnu` 零风险）或标准库 `TcpListener` 封装。推荐使用 `tiny_http = "0.12"`（自带 multipart/chunked/大文件流式读取支持，非常适合壁纸上传）。
- 启动方式：
  - `flux-app` 启动 UI 时，若 `WebConfig.enabled` 为 `true`，在后台线程启动 `flux_web::spawn_server(ctx)`，监听 `0.0.0.0:8080`（可通过 `FLUXUI_WEB_PORT` 覆盖）；
  - 端口被占用或绑定失败时仅 `eprintln!` 降级记录，**严禁阻塞或崩溃掌机 UI 主循环**。
- 免重启热重载机制：
  - `WebServerContext` 持有共享 `Arc<AtomicU64>`（`reload_seq`）及 `user_prefs_path` / `wallpapers_dir` / `platforms_overlay_dir` / `mods_roots` / `base_platforms_path`；
  - Web 端每次成功修改配置、上传/切换壁纸或修改自定义平台后，`reload_seq.fetch_add(1, Ordering::Release)`；
  - `ui/mod.rs` 主循环每次迭代做一次无锁 `reload_seq.load(Ordering::Acquire)`（零系统调用、零空转开销），发现版本号变化时立即重载 `UserPrefs`、壁纸与主色调摇杆灯、主题、热键与（若平台变化则）游戏库，并置 `dirty_frames = 2`。

### 4.2 REST API 契约
| 方法与路径 | 说明 |
|---|---|
| `GET /` | 返回内嵌单页管理界面（`include_str!("assets/index.html")`，零外部 CDN，响应式适配手机与桌面） |
| `GET /api/status` | 返回 FluxUI 版本、本机局域网 IP 与端口、当前平台数/游戏数、当前挂起游戏、当前壁纸主色调 `#RRGGBB` 与匹配摇杆灯色 |
| `GET /api/prefs` | 返回当前完整 `UserPrefs`（含 `hotkeys`、`wallpaper`、`wallpaper_dim`、`led_color_source`、`theme_id`、`font_scale`、`ui_sfx`、`platform_cores`） |
| `PUT /api/prefs` | 校验并原子写入 `user.toml`，递增 `reload_seq`，返回更新后的 `UserPrefs` 与当前生效灯色 |
| `POST /api/prefs/hotkeys/reset` | 一键恢复 `HotkeyConfig::default()` 并触发热重载 |
| `GET /api/wallpapers` | 列出 `/mnt/sdcard/Wallpapers/` 下所有壁纸（文件名、大小、是否当前激活、提取出的主色调 `#RRGGBB` 与匹配摇杆灯名） |
| `GET /api/wallpapers/file/<name>` | 返回壁纸原图（带路径穿越防护，禁止 `..` / `/`）供前端缩略图预览 |
| `POST /api/wallpapers/upload` | 上传 PNG/JPG 壁纸（支持 `Content-Type: application/octet-stream` + `X-Filename` 头或 multipart，限制单文件 ≤15MB），保存后返回主色调与匹配灯色 |
| `DELETE /api/wallpapers/<name>` | 删除指定壁纸（若正激活则自动清空 `UserPrefs.wallpaper` 并触发热重载） |
| `GET /api/themes` | 列出所有内置与 Mod 主题（`id`, `name`, `variant`） |
| `GET /api/cores` | 列出已发现的 Core Mod 与 eMMC/TF 自动探测到的 `.so` 核心列表 |
| `GET /api/platforms` | 列出当前生效的完整平台目录（标注来源：`builtin` / `overlay`） |
| `POST /api/platforms` | 新增或更新自定义平台（写入 `/mnt/sdcard/Config/platforms.d/custom.toml`）并触发热重载 |
| `DELETE /api/platforms/<id>` | 从 `custom.toml` 删除自定义覆盖项并触发热重载 |

### 4.3 Web 前端界面要求（`crates/flux-web/src/assets/index.html`）
- 与 FluxUI 掌机端保持一致的 **Editorial Dark** 视觉风格（深蓝灰底 `#0D1016` + 卡片 `#131720` + 青色强调 `#38BDF8`），纯原生 HTML/CSS/JS，零外部依赖。
- 顶部显示设备状态胶囊（局域网地址、当前摇杆灯色实时圆点、当前挂起游戏）。
- 4 个清晰页签：
  1. **壁纸与灯效**：上传 PNG/JPG、网格缩略图预览、每张卡显示自动提取的**主色调色块 + 匹配摇杆灯色**、一键设为壁纸、压暗遮罩滑块（0%–85%）、摇杆灯模式切换（跟随壁纸 / 跟随平台）；
  2. **热键设置**：多选共享修饰键（`HOME` / `SELECT` / `BACK`）、各动作触发器下拉编辑、`tap_hold_ms` 与长按退出时长滑块、保存与一键恢复默认；
  3. **主题与核心**：主题切换、字号预设、界面音效开关、各平台 Core Mod 下拉切换；
  4. **平台与模拟器**：查看所有平台、下拉选取 eMMC 自动探测到的 libretro 核心、或新增 eMMC 独立模拟器（填写 `id`、`name`、`rom_dir`、`extensions`、`runner`、`core`、`args`、`env`）。

---

## 5. 硬件红线与兼容性要求
1. **绝不写入 eMMC `/dev/mmcblk0`**：所有用户配置、壁纸、`platforms.d/custom.toml` 均落在 TF 卡（`/mnt/sdcard/...` 或 `$FLUXUI_INSTANCE_DIR`）。
2. **保持 60 FPS 与零空转**：`bg_cache` 缓存壁纸 + 暗化层，Web 线程与 UI 线程通过 `AtomicU64` 通信；无动画/无跑马灯时仍保持低功耗休眠。
3. **保留 KMSDRM 16.6ms 节拍器与 64 位 `evdev ioctl` 不变量**（见 `docs/HARDWARE_QUIRKS.md`）。
4. **安全校验**：所有文件上传/读取接口必须严格净化文件名（禁止路径穿越 `..`、绝对路径与非图片后缀）。

---

## 6. 单元测试与真机验收清单

### 自动化测试（必须全部通过且 0 警告）
1. `cargo test --workspace`：
   - **主色调与摇杆灯映射单测**：纯红/纯黄/纯绿/纯青/纯蓝/纯紫/黑白灰阶合成图分别准确映射到 `red/yellow/green/cyan/blue/magenta/white`；
   - **壁纸 Cover 铺满单测**：宽屏（16:9）与竖屏（9:16）图片调用 `draw_image_cover` 后目标区域无黑边且无越界 panic；
   - **平台 Overlay 与参数模板单测**：`load_with_overlays` 正确覆盖同 `id` 并追加新平台；`build_launch_plan_with_bridge` 正确展开 `{rom}` / `{chroot_rom}` / `{core}` 与 `env`；
   - **Web API 集成单测**：在随机端口启动 `flux-web` 测试实例，验证 `GET /api/status`、`GET/PUT /api/prefs`、`POST /api/wallpapers/upload` + 主色调返回、`POST /api/platforms` 写入 `custom.toml` 与 `reload_seq` 递增，以及路径穿越请求返回 `400/403`。
2. `cargo check --workspace --target aarch64-unknown-linux-gnu`：零警告。

### Pocket AIS 真机闭环验收
1. 启动 FluxUI 后通过局域网浏览器访问 `http://<pocket-ais-ip>:8080`，确认页面正常加载且掌机端 UI 帧率无掉帧；
2. 网页上传一张彩色 JPG/PNG 壁纸并设为当前壁纸，开启「跟随壁纸」：掌机端 ≤300ms 自动热切换壁纸，UART1 摇杆灯自动变为最接近的主色调颜色；
3. 网页修改一条热键（如调整 `tap_hold_ms` 或修饰键）并保存，掌机端免重启生效，刷新网页状态持久化；
4. 网页新增一条自定义平台覆盖项（写入 `/mnt/sdcard/Config/platforms.d/custom.toml`），确认掌机端免重启识别；验收后清理临时测试壁纸与测试平台配置。
