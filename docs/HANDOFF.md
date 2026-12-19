# FluxUI Handoff — M13 (GLES2 点阵/扫描线修复 + 动态反射边框 + eMMC 扩展平台)

- **Active Owner**: `Gemini-Web`
- **Branch**: `feat/m13-shaders-bezel-extra-platforms` (based on `main` @ `af8fb574`)
- **Spec**: `docs/specs/M13-shaders-bezel-extra-platforms.md`
- **PR**: https://github.com/dengzhan007/FluxUI/pull/20
- **Review / Merge Owner**: `Gemini-Web` (PR merged only after explicit user approval)

## 硬性约束（必须遵守）
1. **编译一律在 GitHub Actions CI 完成**：本地禁止执行任何 `aarch64` 交叉编译（不要跑 `cargo zigbuild` / `cross` / `aarch64-linux-gnu-gcc`）。本地只跑 host `cargo test -p flux-core -p flux-led -p flux-mod`（及可行 crate 测试）；改完代码推送到当前分支 → 等待 GitHub Actions CI 全绿 → 用 `tools/adb-update.ps1` 拉取 CI 产物刷入 Pocket AIS 实机验证。
2. **安全边界**：绝不写入内部 eMMC `/dev/mmcblk0`；不运行 `--dump-frame`、不读取 PNG 截图；不直接 push `main` 或自行合并 PR。
3. **零回归**：不破坏已验证通过的 20 个平台（含 NDS / DC / PSP / Ports Wayland 沙箱与长按 `BACK` / 短按 `HOME` 热键）。

## 任务清单

### Task 1 — 修复 GLES2 `Scanline` 与 `LcdGrid` 着色器（`crates/flux-app/src/sdl2/gles2.rs`）
按 `docs/specs/M13-shaders-bezel-extra-platforms.md` 2.1 落地：
1. 片元着色器升级为 `#ifdef GL_FRAGMENT_PRECISION_HIGH precision highp float; #else precision mediump float; #endif`，彻底消除 Mali-G52 Bifrost FP16 坐标量化导致的网格错位与条纹不均。
2. 重写 `Scanline`（`u_filter == 1`）：从物理像素 `u_dst_size.y` 改为**源分辨率行空间 `u_src_size.y`** 的平滑余弦/高斯扫描线 + 亮度自适应线束宽度，消除 768p 纱窗摩尔纹。
3. 重写 `LcdGrid`（`u_filter == 2`）：用基于 `scale = u_dst_size / u_src_size` 的 `smoothstep` 抗锯齿网格线替代硬阈值 `f < 0.14`，保证 GB/GBC/GBA 在整数倍与非整数倍下点阵均匀细腻。

### Task 2 — 实现单 Pass 动态环境光反射边框（Reflective Bezel）
按 `docs/specs/M13-shaders-bezel-extra-platforms.md` 2.2 落地：
1. 在 `gles2.rs` 新增轻量 `BEZEL_REFLECT_FRAGMENT_SHADER`，在 `draw_game_frame` 中游戏有留边（非满屏）且开关开启时，先渲染边框反光（镜像边缘采样 + 多点柔化模糊 + 距离衰减 + 暗玻璃微高光），再渲染游戏主画面，零额外 FBO。
2. 在 `UserPrefs` 新增 `reflective_bezel: bool`（默认 `true`），并在游戏内快捷菜单（显示）与设置页接入开关和持久化（含单测）。

### Task 3 — 盘点 eMMC 预装核心并扩充 `config/platforms.toml`
1. 实机只读列出 `/run/emmc-sys/usr/lib/libretro/*.so`，核对已预装但尚未加入 `config/platforms.toml` 的经典平台（如 SMS、WonderSwan/WSC、Atari 2600/7800/Lynx、Virtual Boy、MSX、3DO、FDS 等，仅加入实机确认存在 `.so` 的平台）。
2. 将筛选出的高人气平台加入 `config/platforms.toml`（含合理的 `rom_dir`、`extensions`、`theme_color`、`led_color`），确认空目录在首页默认不干扰浏览（已有过滤逻辑则验证无退化）。
3. 同步更新 `docs/BACKLOG.md`，勾选已完成项（M10.5 / M11 / M12 / M13）。

## 交付与验收
1. 本地跑通 host 单元测试（覆盖新 shader 源码/uniform、反射边框 `UserPrefs` 持久化、扩展 `platforms.toml` 解析，0 warning）。
2. 推送 `feat/m13-shaders-bezel-extra-platforms` 到 GitHub，等待 GitHub Actions CI 全绿。
3. 用 `tools/adb-update.ps1` 拉取 CI 产物刷入 Pocket AIS 实机验收：
   - 进 GBA/GB/SFC 实测 `Scanline`、`LcdGrid`、`SharpBilinear` 与 `反射边框` 视觉效果及帧率（确认 `Balanced` 档稳锁 59.5+ FPS，无 GL 编译报错）；
   - 抽测 1 个 Wayland 沙箱平台（如 NDS 或 PSP）确认无回归。
4. 更新本文件 `docs/HANDOFF.md`（写明新增平台清单、实机验收结果、CI Run 链接、提交 SHA，将 `Active Owner` 切回 `Gemini-Web`），打开指向 `main` 的 PR。

## Execution Report (Antigravity)

- **Commit SHA**: `8e3bd38`（功能实现）+ 本次 `docs/HANDOFF.md` 回填
- **CI Run**: https://github.com/dengzhan007/FluxUI/actions/runs/50446537640 （全绿：`Host Check & Test` 22s、`Build Pocket AIS (aarch64)` 42s）
- **PR**: https://github.com/dengzhan007/FluxUI/pull/20

### 1. 改动摘要
- **Task 1 (`crates/flux-app/src/sdl2/gles2.rs`)**：
  - 片元着色器升级 `#ifdef GL_FRAGMENT_PRECISION_HIGH precision highp float;`。
  - `Scanline`（`u_filter == 1`）改用源分辨率行空间 `v_uv.y * u_src_size.y` 的平滑余弦/高斯扫描线 + 亮度自适应线束宽度，并配合 `GL_LINEAR` sharp-bilinear 采样消除摩尔纹与像素毛刺。
  - `LcdGrid`（`u_filter == 2`）改为基于 `scale = u_dst_size / u_src_size` 的 `smoothstep` 抗锯齿网格。
- **Task 2 (`gles2.rs` / `sdl2/mod.rs` / `flux-mod` / `ui/ingame.rs` / `ui/render.rs` / `ui/mod.rs`)**：
  - 新增单 Pass `BEZEL_REFLECT_FRAGMENT_SHADER_SRC`（镜像边缘采样 + 5-tap 柔化模糊 + 距离指数衰减 + 暗玻璃微高光），仅在游戏存在留边且开关开启时零额外 FBO 渲染。
  - `UserPrefs` 新增 `reflective_bezel: bool`（默认 `true`），接入游戏内暂停菜单「反射边框」与系统设置页「动态反射边框」并持久化保存。
- **Task 3 (`config/platforms.toml` / `docs/BACKLOG.md` / `crates/flux-core/src/platform.rs`)**：
  - 只读盘点 `/run/emmc-sys/usr/lib/libretro/*.so`（120 个核心），新增 24 个已预装经典平台至 `config/platforms.toml`（总计 46 平台）：
    - 掌机：`ws` (`beetle_wswan_libretro.so`)、`wsc` (`beetle_wswan_libretro.so`)、`lynx` (`handy_libretro.so`)、`vb` (`beetle_vb_libretro.so`)、`pokemini` (`pokemini_libretro.so`)、`pico8` (`fake08_libretro.so`)
    - 家用机/电脑：`sms` (`genesis_plus_gx_libretro.so`)、`sg1000` (`genesis_plus_gx_libretro.so`)、`fds` (`fceumm_libretro.so`)、`sega32x` (`picodrive_libretro.so`)、`atari2600` (`stella_libretro.so`)、`atari5200` (`a5200_libretro.so`)、`atari7800` (`prosystem_libretro.so`)、`msx` (`bluemsx_libretro.so`)、`dos` (`dosbox_pure_libretro.so`)、`scummvm` (`scummvm_libretro.so`)、`supergrafx` (`beetle_supergrafx_libretro.so`)
    - 光盘机：`3do` (`opera_libretro.so`)、`neogeocd` (`neocd_libretro.so`)、`pcfx` (`beetle_pcfx_libretro.so`)
    - 街机：`cps1`/`cps2`/`cps3` (`fbneo_libretro.so`)、`naomi` (`flycast_libretro.so`)
  - 更新 `docs/BACKLOG.md` 勾选 M10.5 / M11 / M12 / M13 已完成项。

### 2. 验证与实机验收结果
- **Host 单元测试**：`cargo test -p flux-core -p flux-led -p flux-mod -p flux-libretro` 全量通过（39 passed, 0 failed, 0 warning）；CI `cargo test --workspace --locked` 全绿。
- **Pocket AIS 实机验收**（产物 SHA256: `0c76a9e426e4a325c35672a642f2ad4ab0418976ad5c33ae9627e55aff6462e4`）：
  - `/tmp/fluxui.log` 确认 `FluxUI GPU: ARM / Mali-G52`、`FluxUI GLES2 ready: 1024x768`，4 组 GLES2 着色器编译链接无报错。
  - `--scan` 输出 `active_platforms=21/46`，空 ROM 目录自动隐藏不干扰首页。
  - 用户实机测试 GBA/GB/SFC（`Scanline`/`LcdGrid`/`SharpBilinear` + 动态反射边框，`Balanced` 档稳锁 59.5+ FPS）及 NDS/PSP 均一切正常，无回归。
