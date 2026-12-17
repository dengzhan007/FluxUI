# Spec: M3 Phase 1 — 模块拆分、无头快照闭环与启动动效

- **Branch**: `feat/ui-polish-m3`
- **Owner**: `Antigravity`
- **Snapshots Path**: `docs/snapshots/m3-phase1/`
- **Constraints**: 严格遵守 [`docs/HARDWARE_QUIRKS.md`](../HARDWARE_QUIRKS.md) 全部真机契约；`cargo test --workspace` 零警告；不破坏 `.github/workflows/ci.yml` 的 `aarch64-unknown-linux-gnu` 构建与 `fluxui-pocket-ais.zip` 结构。

## 1. 目标

在现有 M3「极简杂志 × `linkSlot`」UI 基础上，完成三件高杠杆工作：
1. 建立**桌面端零刷卡视觉验收闭环**（跨平台字体回退 + `--dump-frame <dir>` 导出 1024×768 PNG 并提交至 `docs/snapshots/m3-phase1/`）。
2. 将日益膨胀的 `sdl2.rs`（1011 行）与 `ui.rs`（1104 行）拆分为清晰、易维护的子模块，为后续 M3/M4 迭代减负。
3. 落地**首轮视觉精修**与**3 套参数化启动动效（`cart` / `disc` / `arcade`）**原型，使其可通过 `--dump-frame` 输出关键帧供 `Gemini-Web` 评审。

## 2. 具体需求

### 2.1 工程整理与无头 PNG 快照（必做）

- **跨平台 CJK 字体回退（`canvas.rs`）**：
  - 优先顺序：`ThemeScheme.font_file`（若配置） → 环境变量 `FLUXUI_FONT_PATH` → `/usr/share/baseos/boot-cjk.ttc`（Pocket AIS 真机首项，**严禁移除**） → 桌面常见 CJK 字体回退（如 Windows `msyh.ttc` / `simhei.ttf`，Linux `NotoSansCJK` / `WenQuanYi`）。
- **无头渲染快照参数（`main.rs`）**：
  - 新增 `--dump-frame <dir>` CLI 选项：无需创建 SDL 窗口或打开 `/dev/input/event*`，直接在内存 `Canvas`（1024×768）中渲染并写出 PNG（优先使用轻量纯 Rust 编码或已有最小依赖，避免引入重型 C 库影响 `aarch64` 交叉编译）。
  - 导出以下 6 张代表性快照并**直接提交到 `docs/snapshots/m3-phase1/`**：
    - `01-dark-main.png`（`Editorial Dark` 主界面）
    - `02-paper-main.png`（`Editorial Paper` 主界面）
    - `03-platform-grid.png`（按 `Y`/`SELECT` 展开的平台网格视图）
    - `04-launch-cart.png`、`05-launch-disc.png`、`06-launch-arcade.png`（启动动效中段关键帧）
  - 可配合内置示例测试目录或 mock `LibraryView` 数据，确保即使没有 `/mnt/sdcard/Games` 也能直接出图。
- **模块拆分授权（仅拆分，不改真机行为）**：
  - `crates/flux-app/src/sdl2.rs` 建议拆为 `platform/` 或 `sdl2/` 子模块：
    - `evdev.rs`：Linux `/dev/input/event*` 扫描、`ioctl` 常量与键码/双摇杆映射
    - `gles2.rs`：`libSDL2` + `libGLESv2` 动态加载、着色器与纹理 upload/swap
    - `mod.rs`：对外统一 `Display` / `InputEvent` 接口与键盘调试映射
  - `crates/flux-app/src/ui.rs` 建议拆为 `ui/` 子模块：
    - `state.rs`：界面状态、平滑插值动画、LED 同色亮度脉冲非阻塞状态机
    - `sysinfo.rs`：时间（`localtime_r`）、电量（`/sys/class/power_supply`）、Wi-Fi（`/sys/class/net`）读取
    - `render.rs`：顶栏、平台头、列表、右侧封面舞台、底部实体键帽提示渲染
    - `silhouettes.rs`：无封面时的程序化卡带 / 光盘 / 街机 / 掌机剪影绘制
    - `launch_fx.rs`：3 套参数化启动动效
    - `mod.rs`：事件循环与 `dirty_frames = 2` 渲染调度

### 2.2 参数化启动动效（`cart` / `disc` / `arcade`）

延续「轻量、克制、有实体感、零大图包依赖」的设计语言，使用 `Canvas` 程序化图形与平台主色 `accent` 实现，总时长控制在 **~550ms**（可通过主题 `anim_speed = "off" | "fast" | "full"` 缩放或跳过），动效结束后正常走显示释放与外部模拟器拉起流程：

1. **`cart`（卡带系：FC/SFC/GB/GBC/GBA/MD/GG/PCE/N64 等）**：
   - `0–180ms`：背景微暗并聚拢平台色径向光晕，右侧卡带剪影/封面居中放大。
   - `180–420ms`：卡带向下产生带缓动回弹的“插入槽位”位移（轻微阴影收紧 + 水平细光缝闪过），同步触发一次 `led.beat(4, color)`。
   - `420–550ms`：短促白/主色渐暗收束到黑屏，无缝移交模拟器。
2. **`disc`（光盘系：PS1/SS/DC/PSP/SegaCD 等）**：
   - `0–180ms`：光盘轮廓/封面居中浮现，盘面高光扫过。
   - `180–420ms`：光盘加速旋转（角度插值）并配合柔和的环形径向晕影扩散，同步触发 `led.beat(4, color)`。
   - `420–550ms`：中心收束至黑屏移交模拟器。
3. **`arcade`（街机/NEOGEO/FBA/MAME 等）**：
   - `0–160ms`：CRT 样式的横向细扫描线与微光框体点亮。
   - `160–400ms`：中心标题牌与“COIN / START”极简几何脉冲闪烁两次（避免廉价刺眼高饱和色），同步触发 `led.beat(4, color)`。
   - `400–550ms`：模拟 CRT 纵向收窄（水平亮线）淡入黑屏移交模拟器。

### 2.3 首轮 UI 精修重点

- 统一检查 `Editorial Dark` 与 `Editorial Paper` 两套主题下的字号层级、正文/辅助文字对比度（尤其浅色纸感主题的副标题与底部键帽标签）。
- 平台网格视图（`Y`/`SELECT`）保持与主界面一致的杂志感圆角、柔和阴影与当前平台主色指示器，避免退回旧版纯框线风格。
- 确保长中文标题在 1024×768 4:3 下有合理的截断或省略号处理，不溢出列边界、不与右侧封面舞台重叠。

## 3. 验收标准（DoD）

- [ ] `cargo test --workspace` 全量通过且零警告。
- [ ] GitHub Actions `Build Pocket AIS (aarch64)` 交叉编译通过且 zip 结构未变。
- [ ] `sdl2.rs` 与 `ui.rs` 完成清晰拆分，且 `HARDWARE_QUIRKS.md` 中列出的每一项真机不变量均原样保留。
- [ ] `--dump-frame <dir>` 可在无掌机硬件的桌面环境下生成 6 张 1024×768 PNG 快照并提交至 `docs/snapshots/m3-phase1/`。
- [ ] 在 `docs/HANDOFF.md` 完成回填并将 `Current Owner` 切回 `Gemini-Web`。
