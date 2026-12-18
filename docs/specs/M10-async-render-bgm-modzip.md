# M10 Spec：直启异步双缓冲渲染线程、动态 CPU 调频与多档快进、分平台多格式 BGM 与 Web `.zip` 一键安装（`M10-async-render-bgm-modzip`）

- **状态**: Spec 定稿，待 `Antigravity` 实施
- **分支**: `feat/m10-async-render-bgm-modzip`（基于 `main @ b31fa4a5`）
- **前置里程碑**: M1–M9（PR #1–#10 已全部合入 `main`）

## 1. 背景与目标

M9 已把 CPU 侧 `blit` 从 `2.83 ms` 压至 `0.31–0.45 ms`，但在 RK3562 `schedutil`（1.416 GHz）均衡模式下，主线程因串行阻塞在 `SDL_GL_SwapWindow`（KMSDRM 同步等 VSync 翻页约 `5.5–6.0 ms`），导致 `core(10.5ms) + present(5.9ms)` 刚好触碰 `16.67 ms` 帧预算上限。同时，对照 `linkslot` 的实战策略，主菜单待机、正常游玩与多档快进（`2× / 3× / 4× / 6×`）应按场景自动动态调频。

M10 作为本轮功能全覆盖的收官里程碑，包含 3 项核心交付 + 代码清理：

1. **P0 — 直启异步双缓冲渲染线程 + `linkslot` 式三段动态 CPU 调频 + `2× / 3× / 4× / 6×` 多档快进（+ 清理 M9 2 处死代码）**：将 GLES2 绘制与 `SDL_GL_SwapWindow` 解耦到独立渲染线程，把白白空等的 `~5.5 ms` 还给 CPU，实现 **`schedutil` 均衡模式稳锁 59.5–59.7 FPS**；并实现主菜单/暂停自动省电、进游戏按平台生效档、多档快进临时拉满的去重动态调频。
2. **P1 — 分平台多格式 BGM（WAV / OGG / MP3）**：纯 Rust `symphonia` 解码、平台切换/进退游戏 350ms 平滑淡入淡出、**默认关闭**并保留 RK817 ALSA 1.2s 自动挂起无底噪特性。
3. **P2 — Web 端 `.zip` Mod / 主题 / 核心一键安装与管理**：纯 Rust `zip` 流式落盘 + Zip Slip / Zip Bomb 防护，自动识别 Mod/主题/核心包并热重载生效。

---

## 2. P0：直启异步双缓冲渲染线程、动态 CPU 调频与多档快进

### 2.1 EGL 上下文安全移交（零销毁、零黑屏）
- 在 `crates/flux-app/src/sdl2/mod.rs` 缓存并封装 `SDL_GL_MakeCurrent(window, ctx)`：
  - **进入直启游戏前**：主线程调用 `make_current_none()` 解绑当前线程的 EGL 上下文，随后启动直启渲染工作线程（`AsyncGamePresenter`），工作线程首句调用 `make_current()` 接管 `Gles2Pipeline` 与 `SDL_GL_SwapWindow`。
  - **退出或挂起直启游戏时**：发送 `RenderCmd::Shutdown` 并 `join()` 等待渲染线程调用 `make_current_none()` 优雅退出后，主线程立即 `make_current()` 恢复接管，无缝返回主界面（零上下文重建、零闪烁）。
  - 严禁主线程与渲染线程并发触碰 GLES2 或 `SDL_GL_SwapWindow`。

### 2.2 双缓冲异步提交（零每帧堆分配）
- 定义轻量双缓冲槽 `Arc<(Mutex<SharedFrameSlot>, Condvar)>`：
  - 维护两块复用像素缓冲（`Vec<u32>` 互换 `std::mem::swap`，消除逐帧内存分配）；
  - 主线程 `core.run_frame()` 完成后，将原生小帧（如 GBA `240×160` 仅 150 KB）与渲染元数据（`src_w/h`、`aspect_ratio`、`aspect_mode`、`filter`、`draw_bezel`、可选脏更新的轻量 `overlay` 缓冲）换入共享槽并 `notify_one()`，**无需等待 `SwapWindow` 即可按核心原生帧率节拍（如 59.7275 Hz）继续下一帧**；
  - 渲染线程每次取最新帧执行 `draw_game_frame` + `SDL_GL_SwapWindow`（保留 16.6ms KMSDRM 最小翻页间隔防 `-16`）；若主线程产帧快于屏幕 60Hz（如快进），中间旧帧自动覆盖丢弃（Zero-Backpressure 丢旧保新），绝不堆积延迟。
  - **暂停菜单与退出**：暂停菜单激活时，通过 `RenderCmd::PresentCanvas(Vec<u32>)` 走同一渲染线程同步绘制全屏 `Canvas`，保证单一线程持有 GL 上下文。
  - 无 GPU / 桌面测试桩下同步降级，保持单测全通。

### 2.3 `linkslot` 式三段动态 CPU 调频与 `2× / 3× / 4× / 6×` 多档快进
- **多档快进（`UserPrefs.fast_forward_speed: u8`）**：
  - 预设倍率 **`[2, 3, 4, 6]`**（默认 `4`，带 `#[serde(default)]` 向后兼容），支持在暂停菜单、系统设置与 Web 端实时切换；
  - 开启快进时，主线程在每个 60 Hz 显示周期内按设定倍率最多连续推进 `speed` 帧（带单周期时间护栏，例如超出 `15.5 ms` 即提前提交当前最新帧，确保画面持续流畅不卡死、且只推送末帧音频避免爆音）；
  - Toast 与 FPS 胶囊动态显示当前倍率（如 `4× 快进: 开启` / `FF 4× 238 FPS`）。
- **三段动态 CPU 调频（`hwctrl.rs` + `ui/mod.rs` + `ui/ingame.rs`）**：
  - 在 `crates/flux-app/src/ui/hwctrl.rs` 维护去重缓存 `last_applied_profile`，仅在目标档位真正变化时写入 `cpufreq` sysfs（零冗余 IO）。
  - 实现统一解析函数 `resolve_effective_perf_profile(global: PerfProfile, platform_override: Option<PerfProfile>, context: PerfContext) -> PerfProfile`：
    - `PerfContext::Menu` / `PerfContext::Paused` / `PerfContext::Sleep`：当全局为 `Balanced` 时自动切 `PowerSave`（待机省电降温）；若用户手动锁定 `Performance` 则保留用户设定（软休眠始终切 `PowerSave`）。
    - `PerfContext::InGame`：优先采用 `platform_override`，否则采用 `global`（默认 `Balanced` / `schedutil`，配合异步渲染线程低频稳锁 60 FPS）。
    - `PerfContext::FastForward`：开启快进时临时切至 `Performance`（2.016 GHz），关闭快进、进入暂停菜单或退回主界面时立即自动回落。

### 2.4 清理 M9 遗留 2 处死代码警告
- 删除 `crates/flux-app/src/sdl2/evdev.rs` `mod linux_impl` 内误粘贴的重复 `DpadDir`/`DirDebounceState`/`DpadDebounceFilter` 死代码（约 100 行）；
- 为 `crates/flux-app/src/ui/hwctrl.rs` 的 `read_cpu_freq_info()` 清理或合理标注，确保全 workspace 在 `RUSTFLAGS="-D warnings"` 下 **0 warning**。

### 2.5 P0 真机验收硬指标
- Pocket AIS 实机运行 `FLUXUI_BENCH_FPS=1` + mGBA《釉色》：
  - **`schedutil` 均衡模式（1.416 GHz）**：主线程 `submit < 0.5 ms`，整机有效帧率稳锁 **`59.5–59.7 FPS`**，**0 条 `pageflip: -16`**；
  - 验证主菜单（自动省电 `powersave`）→ 进游戏（切 `schedutil`）→ 开启快进（支持 `2× / 3× / 4× / 6×` 切换并临时切 `performance` 2016 MHz）→ 关快进/退回主菜单（自动回落）；
  - 进入/退出/挂起/恢复直启游戏及开关暂停菜单无黑屏、无崩溃、无上下文丢失。

---

## 3. P1：分平台多格式 BGM（WAV / OGG / MP3）

### 3.1 纯 Rust 多格式解码（`crates/flux-audio`）
- 新增工作区依赖 `symphonia`（`default-features = false, features = ["ogg", "vorbis", "mp3", "wav", "pcm"]`，**零 C 依赖**）。
- 新增 `crates/flux-audio/src/decoder.rs`：
  - 支持 `.ogg`（Vorbis）、`.mp3`、`.wav` 统一解码并重采样至 44100 Hz 立体声 `i16`（单文件体积上限 `30 MiB`，解码异常优雅跳过不崩溃）；
  - 保留原有 `wav.rs` 单测兼容。

### 3.2 分平台检索与平滑淡入淡出
- 平台切换时的 BGM 搜索优先级：
  1. `/mnt/sdcard/Bgm/<platform_id>.{ogg,mp3,wav}`（大小写不敏感）
  2. 当前激活主题/Mod 目录下的 `bgm/<platform_id>.{ogg,mp3,wav}`
  3. `/mnt/sdcard/Bgm/default.{ogg,mp3,wav}` 或主题 `scheme.bgm_file`
- **默认关闭 + 音量控制**：
  - `UserPrefs` 新增 `bgm_enabled: bool`（**默认 `false`**）与 `bgm_volume: u8`（`0..=100`，默认 `55`，均带 `#[serde(default)]`）；
  - BGM 关闭时彻底停播，保持 ALSA 1.2s 自动挂起零底噪；
  - 切换平台、开关 BGM 或启动游戏前执行 **350ms 淡出 → 换曲 → 350ms 淡入**，杜绝切换爆音。
- 系统设置与 Web 端硬件/外观面板均提供「背景音乐：开/关」与「BGM 音量」热更新。

---

## 4. P2：Web 端 `.zip` Mod / 主题 / 核心一键安装与管理

### 4.1 纯 Rust Zip 解压与安全红线（`crates/flux-web`）
- 新增工作区依赖 `zip`（`default-features = false, features = ["deflate"]`，纯 Rust 零 C 依赖）。
- 新增接口：
  - `POST /api/mods/install`：流式接收 `.zip` 写入临时文件（上传上限 **`128 MiB`** 防 OOM）：
    - **Zip Slip 防护**：校验每个条目路径，严禁 `..`、绝对路径、盘符前缀、符号链接；
    - **Zip Bomb 防护**：限制总解压字节数 `<= 256 MiB` 且文件总数 `<= 2000`；
    - **自动剥离冗余顶层目录**并识别包类型：
      1. 含 `theme.toml` / `scheme.toml` / `mod.toml` / `cores.toml` / `platforms.toml` → 原子安装至 `/mnt/sdcard/Mods/<sanitized_name>/`；
      2. 仅含 `*_libretro.so` 核心文件 → 安装至 `/mnt/sdcard/Cores/`；
      3. 仅含 `.png` 边框图（无上述清单）→ 安装至 `/mnt/sdcard/Bezels/`；
      4. 无法识别的非法压缩包返回 `400 Bad Request` 明确提示。
    - 安装成功后递增 `reload_counter`，FluxUI 无需重启自动重扫 Mod/主题/核心/平台。
  - `GET /api/mods/installed`：列出 `/mnt/sdcard/Mods` 与 `/mnt/sdcard/Cores` 中用户已安装的条目（名称、类型、大小、路径标识）。
  - `DELETE /api/mods/installed`：仅允许删除 TF 卡用户目录（`/mnt/sdcard/Mods/<name>` 或 `/mnt/sdcard/Cores/<file>.so`），严格校验路径归属，**绝不触碰 `/dev/mmcblk0` 或内置包目录**；删除后触发热重载。
- `index.html` 新增「Mod 与资源包安装」拖拽上传区（带进度条与安装类型反馈）及已安装列表一键卸载按钮。

---

## 5. 测试与验收标准

### 5.1 自动化测试（`RUSTFLAGS="-D warnings" cargo test --workspace` 全绿零警告）
1. **异步渲染槽、动态调频与多档快进**：`SharedFrameSlot` 双缓冲互换、旧帧覆盖不堆积、关闭唤醒无死锁单测；`resolve_effective_perf_profile` 覆盖主菜单/暂停/休眠/进游戏/快进 5 种场景单测；`fast_forward_speed` 预设 `[2, 3, 4, 6]` 边界钳制与循环单测。
2. **多格式 BGM 与淡入淡出**：`flux-audio` 淡入淡出增益斜坡平滑性单测、WAV/非法音频降级单测、分平台路径优先级单测。
3. **Zip 安装安全单测**：`flux-web` 集成测试覆盖合法 Mod/Core `.zip` 自动识别安装与卸载、Zip Slip（`../evil.txt`）拦截、超限 Zip Bomb 拒绝。
4. **交叉编译**：`cargo check --workspace --target aarch64-unknown-linux-gnu` 零警告（零 C/OpenSSL 依赖）。

### 5.2 Pocket AIS 真机闭环验收
1. **P0 满帧与动态调频验收**：`FLUXUI_BENCH_FPS=1` + `schedutil` 均衡模式运行 mGBA《釉色》，贴出实测日志确认 **`59.5–59.7 FPS`、0 条 `pageflip: -16`**，验证主菜单省电 / 进游戏均衡 / 快进（`2×/3×/4×/6×`）满频自动切换，以及进入/暂停/挂起/恢复/退出无黑屏。
2. **P1 & P2 验收**：通过 Web 端实测开关 BGM + 上传临时测试 Mod `.zip` 验证安装、`/api/mods/installed` 列表与 `DELETE` 卸载热重载；验收后清理全部临时测试文件。
