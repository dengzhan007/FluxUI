# M13 Spec — GLES2 点阵/扫描线着色器修复 + 动态反射边框 + eMMC 扩展平台

## 1. 背景与目标
M12.7 完成后，Pocket AIS 21 个核心平台已有 20 个实机打通。本里程碑聚焦**视觉质感与平台完整性**，落实 `docs/BACKLOG.md` 中三项高价值体验项：
1. **P0 — 修复 GLES2 `Scanline`（扫描线）与 `LcdGrid`（点阵）着色器显示异常**；
2. **P1 — 新增轻量化单 Pass 动态环境光反射边框（Mega Bezel 风格）**，可在快捷菜单/设置开关并持久化；
3. **P2 — 盘点 eMMC `/run/emmc-sys/usr/lib/libretro/`，补齐已预装的高人气扩展平台到 `config/platforms.toml`**（空目录自动隐藏，即放即认）。

## 2. 技术设计

### 2.1 P0 — 修复 `crates/flux-app/src/sdl2/gles2.rs` 片元着色器
已定位现有 `GAME_FRAGMENT_SHADER_SRC` 的三处根因：
1. **Mali-G52 FP16 坐标量化**：当前顶部为 `precision mediump float;`，在 Mali-G52 Bifrost 上 `mediump` 为 FP16（仅 10-bit 尾数），坐标乘以 `u_dst_size`（最高 1024）时精度坍塌至 `0.5~1.0` 像素，导致网格抖动、条纹粗细不均与摩尔纹。
   - **修复**：片元着色器顶部改为：
     ```glsl
     #ifdef GL_FRAGMENT_PRECISION_HIGH
     precision highp float;
     #else
     precision mediump float;
     #endif
     ```
2. **`Scanline`（`u_filter == 1`）错误按屏幕物理像素隔行变暗**：当前 `mod(floor(v_uv.y * u_dst_size.y), 2.0)` 在 768p 物理屏幕上每 2 像素画黑线，产生细密纱窗摩尔纹而非 240p CRT 扫描线。
   - **修复**：改在**游戏源分辨率空间**（`v_uv.y * u_src_size.y`）计算平滑余弦/高斯扫描线轮廓，并结合像素亮度做轻度辉光补偿（亮像素线束更饱满、暗部扫描线更深，非整数倍缩放也无摩尔纹）；同步配合 sharp-bilinear 水平采样消除像素毛刺。
3. **`LcdGrid`（`u_filter == 2`）硬阈值锯齿**：当前 `if (f.x < 0.14 || f.y < 0.14)` 在非整数倍缩放（如 GBA 4.267×）下网格线宽忽粗忽细。
   - **修复**：在 `highp` 下基于 `scale = u_dst_size / u_src_size` 使用抗锯齿 `smoothstep` 边缘过渡绘制均匀柔和的掌机 LCD 像素间隙（并在缩放比 >= 2.0 时自动适配线宽），确保 GB/GBC/GBA 整数倍与非整数倍下点阵清晰均匀、无闪烁。

### 2.2 P1 — 单 Pass 动态环境光反射边框（Reflective Bezel）
- **零额外 FBO、零帧率回退**：在 `Gles2Pipeline::draw_game_frame` 中，当启用反射边框且游戏显示区域未铺满 1024×768（例如 `SmartInteger` / `Integer` / `AspectFit` 留有黑边）时：
  1. 在绘制游戏主画面**之前**，用全屏 Quad + 专用 `BEZEL_REFLECT_FRAGMENT_SHADER` 直接采样已上传的 `game_tex_id`：将游戏矩形外的像素坐标镜像/夹取回游戏边缘，做轻量 5~9 tap 模糊 + 随离边距离指数衰减 + 细腻暗玻璃光泽与内缘微弱高光（强度约 `0.18~0.28`，不喧宾夺主）。
  2. 再绘制游戏主画面（与静态 Alpha Bezel / HUD 叠加层兼容）。
- **配置与持久化**：在 `UserPrefs` 新增 `reflective_bezel: bool`（默认 `true`），在游戏内 `HOME` 快捷菜单（显示项）与设置页提供即时开关并持久化保存。
- **性能护栏**：在 Pocket AIS `Balanced` 档下开启 `LcdGrid` / `Scanline` + 反射边框，实测 GBA/FC/SFC 仍须稳锁 `59.5+ FPS`，渲染线程提交耗时 `< 1.0 ms`。

### 2.3 P2 — 盘点并补齐 eMMC 预装扩展平台
1. 实机只读扫描 `/run/emmc-sys/usr/lib/libretro/`，核对所有真实存在的 `.so` 核心（绝不添加无 `.so` 的空壳平台）。
2. 在 `config/platforms.toml` 增补高人气且核心已预装的经典平台（按实机扫描结果为准，典型候选：`sms` Master System、`ws`/`wsc` WonderSwan/Color、`atari2600`、`atari7800`、`lynx` Atari Lynx、`vb` Virtual Boy、`msx`、`fds`、`ngpc` 或已整合、`3do`、`cps1`/`cps2`/`cps3` 等），同时确认 `scanner.rs` 与前端平台列表对空 ROM 目录的隐藏逻辑正常，不让首页变得臃肿。
3. 同步检查是否需更新 `DIRECT_LIBRETRO_DENYLIST`（若有 glibc ABI 冲突的核心自动路由至 chroot RetroArch）。

## 3. 安全与构建铁律
1. **所有 `aarch64` 交叉编译一律在 GitHub Actions CI 完成**：本地禁止执行任何 `aarch64` 交叉编译；本地仅跑 host `cargo test`，推送分支 → 等待 CI 全绿 → 用 `tools/adb-update.ps1` 刷入 Pocket AIS 实机验证。
2. 严禁写入内部 eMMC `/dev/mmcblk0`；严禁运行 `--dump-frame` 或读取 PNG 截图；严禁直接 push `main` 或自行合并 PR。
3. 零回归：不破坏已打通的 20 个平台（含 NDS/DC/PSP/Ports Wayland 沙箱、长按 `BACK` 退出、短按 `HOME` 菜单）。
