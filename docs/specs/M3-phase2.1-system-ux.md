# Spec: M3 Phase 2.1 — 渲染提速、音量键/系统关机菜单、自由字号与 GBA 实机启动闭环

- **Branch**: `feat/m3-phase2-audio-led`（PR #3）
- **Owner**: `Antigravity`（涉及跨模块改动 + 本地 `adb` 实机验证 GBA 启动与音量键）
- **Constraints**:
  - 严格遵守 [`docs/HARDWARE_QUIRKS.md`](../HARDWARE_QUIRKS.md) 全部真机契约；严禁向 `/dev/mmcblk0` 写入任何数据。
  - `cargo test --workspace` 零警告通过；不破坏 `aarch64` CI 构建与 `fluxui-pocket-ais.zip` 结构。
  - **省 Token 铁律**：本轮如需跑 `--dump-frame`，仅在需要时生成，**严禁 `read_file` 看任何 PNG 图片**，留给网页版验收。

## 1. 实机反馈与已确认的硬件接口

用户在 Pocket AIS 真机上实测发现 4 个核心体验问题，且已确认 BaseOS 底层工具齐全：
- **音量控制**：`/usr/sbin/baseos-rk817-audio vol [0-100|+N|-N]`（自动路由耳机/扬声器并持久化到 `/data/audio.conf`）
- **安全关机 / 重启**：`/usr/sbin/baseos-poweroff`、`/usr/sbin/baseos-reboot`（内置 RK817 PMIC 关机前处理）
- **GBA 启动**：实机 chroot 中 `/usr/bin/retroarch -L /usr/lib/libretro/mgba_libretro.so /storage/roms/GBA/<rom>` 已确认能加载 mGBA 与 ROM，需排查从 FluxUI 内按 `A` 启动失败/退出的具体原因并实机跑通闭环。

## 2. 具体需求

### 2.1 消除上下选择动效卡顿（背景帧缓冲缓存）
- **根因**：`render.rs` 每帧动画都在 CPU 上重算全屏渐变 + 两大块 `draw_radial_glow`（约 85 万像素逐点 `sqrt`），导致 RK3562 单帧耗时过高。
- **要求**：
  - 在 `AppState`（或独立 `BgCache`）中按 `(theme_idx, accent_argb)` 缓存静态底板像素 `Vec<u32>`（包含 `clear_gradient` + 可选 `bg_image` + 径向环境光）。
  - 仅在主题或当前平台色变化时重算一次底板；每帧渲染直接 `canvas.pixels.copy_from_slice(&cache)`（<1ms）。
  - 将 `AnimationSpeed::Full` 的光标收敛步长从 `0.28` 调至 `0.42`（`Fast` 调至 `0.60`），让上下选择跟手、无拖影卡顿。

### 2.2 实体音量键 + 顶部音量 OSD
- **`sdl2/evdev.rs`**：新增监听 `KEY_VOLUMEDOWN (114)` 与 `KEY_VOLUMEUP (115)`（注意检查它们所在输入设备是否与手柄是不同 `/dev/input/event*` 节点，若是独立按键设备需一并纳入 `EvdevDevice::open_all()` 扫描！），映射到 `InputAction::VolumeDown` / `InputAction::VolumeUp`（键盘调试可映射 `-` / `=`）。
- **调用 BaseOS 音频控制**：收到音量按键时非阻塞调用 `/usr/sbin/baseos-rk817-audio vol +5` 或 `-5`（若不存在则忽略），读取当前音量百分比，在屏幕顶部弹出 1.5s 极简音量进度条 OSD（与当前主题风格一致）。

### 2.3 `START` 极简系统 / 关机菜单（顺带落地「自由调字号」）
- 按 `START` 不再直接静默退出，改为弹出极简杂志风**系统菜单**（上下选择，左右调值，`A` 确认，`B` / `START` 关闭），包含 7 项：
  1. **系统音量**：`◀  85%  ▶`（左右键 `±5%`，同步调用 `baseos-rk817-audio vol`）
  2. **界面字号**：`◀  1.00× (标准)  ▶`（左右键在 `0.85 / 1.00 / 1.15 / 1.30` 间实时切换并生效，持久化到 `$FLUXUI_INSTANCE_DIR/user.toml` 覆盖主题默认 `font_scale`）
  3. **界面音效**：`开 / 关`（持久化到 `user.toml`）
  4. **切换主题**：实时轮切当前可用主题（持久化所选 `theme_id` 到 `user.toml`）
  5. **退出到 BaseOS**：`led.restore()` + 正常退出进程
  6. **重启掌机**：`led.restore()` + 释放显示/音频 + 执行 `/usr/sbin/baseos-reboot`（回退 `reboot`）
  7. **安全关机**：`led.restore()` + 释放显示/音频 + 执行 `/usr/sbin/baseos-poweroff`（回退 `poweroff`）

### 2.4 实机跑通 GBA 游戏启动闭环 + 启动错误日志
- 在 `ui/mod.rs` 调用 `execute_launch_plan` 前将完整启动命令打印到 stderr（`/tmp/fluxui.log`），若返回 `Ok(code)` 且 `code != 0` 同样记录日志并弹 toast 提示（如 `模拟器退出 (code=...)`）。
- 用本地 `adb` 实机排查 `/mnt/sdcard/Games/GBA/釉色最终完美汉化版.gba` 从 FluxUI 按 `A` 启动时的真实表现（重点检查：`SdlVideo` Drop 是否完全释放 DRM master、chroot 内 `retroarch` 是否需要额外参数/环境变量如 `XDG_RUNTIME_DIR` 或指定视频驱动），确保**按 `A` 进 GBA 正常出画有声 → 退出 RetroArch 正常返回 FluxUI**。

## 3. 验收标准（DoD）

- [ ] `BgCache` 背景缓存落地，上下选择动效在实机上明显流畅。
- [ ] 实体音量键（含独立 `evdev` 按键节点探测）可调音量并弹出顶部音量条。
- [ ] `START` 系统菜单完整可用（音量、自由字号 4 档 + 持久化、音效开关、主题、退出、重启 `baseos-reboot`、安全关机 `baseos-poweroff`）。
- [ ] 实机验证 GBA（`釉色最终完美汉化版.gba`）从 FluxUI 启动与返回闭环跑通，并在 `docs/HANDOFF.md` 写明排障结论。
- [ ] `cargo test --workspace` 零警告通过，`aarch64` CI 通过。
- [ ] 更新 `docs/HANDOFF.md` 并将 `Current Owner` 切回 `Gemini-Web`。
