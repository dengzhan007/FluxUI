# Spec: M3 Phase 2 — 轻量音频（UI 音效 + 可选 BGM）与摇杆灯 20–30 Hz 律动联动

- **Branch**: `feat/m3-phase2-audio-led`
- **Owner**: `Antigravity`（跨 crate 新依赖接入，符合 `AGENTS.md` 70/30 分工）
- **Constraints**:
  - 严格遵守 [`docs/HARDWARE_QUIRKS.md`](../HARDWARE_QUIRKS.md) 全部真机契约（尤其 **ALSA `card0`**、**启动外部模拟器前释放音频设备**、**`baseos-led.sock` 20–30 Hz 节流**）。
  - `cargo test --workspace` 零警告通过；**不得破坏 `.github/workflows/ci.yml` 的 `aarch64-unknown-linux-gnu` 交叉编译与 `fluxui-pocket-ais.zip` 结构**。
  - 若引入 `cpal` / ALSA 相关依赖，必须确保 `aarch64` 交叉编译在 Ubuntu CI runner 可顺利通过（例如运行时 `dlopen` 或在 `ci.yml` 保持干净；优先评估零 C 头文件强耦合方案，或明确处理交叉编译特性门控，**禁止让 CI 红灯**）。

## 1. 目标

在保持 FluxUI 极简、低开销、零启动阻塞的前提下，补齐听觉与光效的联动质感：
1. **新建/完善 `crates/flux-audio`**（独立 crate，方便测试与后续复用）：
   - **极简程序化 UI 音效（SFX）**：无外部 WAV 文件依赖即可合成克制、温润的移动（tick）、确认（confirm）、返回（back）、切主题（toggle）微音效。
   - **可选循环 BGM**：当 `assets/bgm.*` 或当前主题/Mod 配置了背景音乐（优先支持轻量 WAV/OGG 解码）时自动淡入播放；**无 BGM 文件时静默，不报错、不占 CPU**。
2. **音频 → `/run/baseos-led.sock` 20–30 Hz 律动联动**：
   - 从正在播放的 BGM PCM 缓冲区实时计算 **总包络 `lvl (0..=100)` + 简易 3 频段能量（`bass` / `mid` / `treble`，`0..=100`）**。
   - 通过已有 `LedClient::audio(lvl, bass, mid, treble)` 非阻塞发送到 `/run/baseos-led.sock`。
   - **严格节流**：发送频率限制在 **20–30 Hz（每 33–50ms 至多 1 包）**，避免在 9600 波特 UART1 串口上堆积排队。
   - **无 BGM 播放时**：绝不覆盖当前的平台主题色摇杆灯（保持既有切平台变色与同色 70ms 亮度脉冲行为）。
3. **启动外部模拟器前的资源移交（硬要求）**：
   - 在 `ui/mod.rs` 调用 `execute_launch_plan(...)` 之前，**同时释放 `SdlVideo` 与音频输出流**（避免 RK817 ALSA `card0` 被 FluxUI 占用导致 RetroArch / 独立模拟器无声或启动失败）。
   - 游戏退出返回 FluxUI 后重新打开音频输出并恢复当前平台灯色。
   - 监听 `HOME`/静音开关或提供 `--no-audio` 参数，音频设备打开失败时优雅降级为静音模式，**绝不阻塞或退出 UI**。

## 2. 模块建议

- `crates/flux-audio/Cargo.toml` & `src/lib.rs`：
  - `AudioEngine`（`open_best_effort()`、`play_sfx(SfxKind)`、`start_bgm(path)`、`pause_and_release()`、`resume()`、`latest_spectrum() -> Option<SpectrumFrame>`）
  - `SpectrumAnalyzer`（纯 Rust 轻量 3 频段一阶滤波/RMS 包络，带完整单元测试，无需 FFT 重依赖）
  - 优雅降级：无音频设备或传 `--no-audio` 时为 no-op，不影响 UI 正常运行。
- `crates/flux-app/src/ui/mod.rs`：
  - 接通导航/确认/返回/切主题 SFX（低音量克制）。
  - 主循环中按 33–50ms 节流将 `SpectrumFrame` 发往 `LedClient::audio(...)`。
  - 启动游戏前与 `drop(sdl)` 一并释放音频句柄，退出返回后恢复。
- `crates/flux-app/src/main.rs`：
  - 新增 `--no-audio` CLI 标志（方便桌面或无声调试）。
- `crates/flux-mod/src/lib.rs`（可选最小扩展）：
  - 若方便，可在 `ThemeScheme` 增加可选 `bgm_file: Option<String>`、`ui_sfx: bool`（默认 `true`），向后兼容旧 `scheme.toml`。

## 3. 验收标准（DoD）

- [ ] `crates/flux-audio` 包含 `SpectrumAnalyzer` 节流与包络单元测试，且 `cargo test --workspace` 全量通过、**零警告**。
- [ ] 无音频设备 / 传入 `--no-audio` / 无 BGM 文件时均优雅降级，不报错、不阻塞、不覆盖静态平台灯色。
- [ ] 有 BGM 播放时，向 `FLUXUI_LED_SOCKET` 发送的 `audio <lvl> <bass> <mid> <treble>` 严格节流在 20–30 Hz。
- [ ] 启动外部模拟器前正确释放音频设备句柄，返回 FluxUI 后恢复。
- [ ] GitHub Actions `Build Pocket AIS (aarch64)` **交叉编译与打包通过**，不破坏 `dist/fluxui-pocket-ais.zip` 结构。
- [ ] 本轮为音频/LED 后端能力，**无需重跑 `--dump-frame` PNG 快照**（节省 Token）。
- [ ] 在 `docs/HANDOFF.md` 回填结果并将 `Current Owner` 切回 `Gemini-Web`。
