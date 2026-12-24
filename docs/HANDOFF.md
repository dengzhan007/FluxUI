# Antigravity Handoff — 游戏加载提速与体感等待优化（独立 PR，Phase 2 前置）

> **Branch**: `feat/fast-launch-loading-ux` → `main`  
> **Active Owner**: `Gemini-Web`  
> **前置已完成**: PR #71（Phase 1 FBNeo 5 大街机直通）已合并至 `main`（`1d0da3f`）；本 PR 独立于 Phase 2（`HW_RENDER`），优先解决大体积 ROM（Neo Geo / CPS3 / 光盘）的实耗时与黑屏等待体感，同时为 Phase 2 铺好异步加载底座。  
> **安全红线**: 严禁静默写入内部 eMMC `/dev/mmcblk0`；只允许部署到 `/mnt/sdcard/Frontends/fluxui` 与 `/mnt/sdcard/Cores`；**不要自行合并 PR**。

---

## 1. 实测基线与瓶颈定位

来自 PR #71 真机实测与源码审阅：
- `NEOGEO/mslug3.zip`（76.7 MB）：`retro_load_game` 耗时 **6–7s**（`schedutil / ~1.0 GHz`，`Balanced` 上限仅 `1416 MHz`），外加 Neo Geo 主板自检 **6–10s**（黑屏 → 绿屏 FIX 字模 → 标题），冷启动体感 **12–17s**。
- `FBNEO/sfiii3.zip`（67.3 MB）：`retro_load_game` 耗时 **~4s**，冷启动体感 **6–8s**。
- **代码根因**：
  1. `crates/flux-app/src/ui/mod.rs` 中当前**仅 `MediaType::Disc`** 在播放动画时启动后台线程调用 `try_load_direct_core()`；`MediaType::Arcade` 与 `MediaType::Cart` 均在动画播完后于**主线程同步加载**，造成长时间静态黑屏。
  2. `launch_game_now_opts()` 在加载核心前即按 `PerfContext::InGame` 限频，从菜单低频 `PowerSave`（`408–1008 MHz`）切入大包解压时爬频慢且被 `Balanced` 上限卡死在 `1416 MHz`。

---

## 2. 已由 `Gemini-Web` 完成的前置提交

- `crates/flux-app/src/ui/hwctrl.rs`：
  - 新增 `PerfContext::GameLoad`，在 `resolve_effective_perf_profile_with_hint()` 中统一映射至 **`PerfProfile::Max`**（RK3562 `policy0` 锁 `performance` / **`2016 MHz`**，GPU `900 MHz`）。
  - 补充单元测试覆盖 `PowerSave` / `Balanced` / `Performance` / `Max` 全局档位下 `PerfContext::GameLoad` 均解析为 `PerfProfile::Max`。

---

## 3. 第一阶段任务（已完成）

### 任务 1–4
- 已由 Antigravity 在 commit `6ccdc68` 完成并全绿验收（详见第 6 节 Execution Report）。

---

## 4. 验收与实机测试要求

1. 推送至 `feat/fast-launch-loading-ux`，确保 WSL `cargo test --workspace` 全绿、CI 全绿、**0 新增警告**。
2. 部署至 Pocket AIS `/mnt/sdcard/Frontends/fluxui`（**零写入 `/dev/mmcblk0`**），实机验证无回归。
3. 在本文件末尾追加回写 **Section 8 Execution Report（任务 5 增量）** 与 CI Run 链接（**不要自行合并 PR**）。

---

## 5. 项目全局待办对齐（供双端上下文参考）

1. **当前 PR（`feat/fast-launch-loading-ux`）**：游戏加载提速与体感等待优化（含下方第 7 节增量）。
2. **外置模拟器平台直通 Phase 2 & 3**：
   - Phase 2：`flux-libretro` `HW_RENDER`（EGL/GLES 3.2 驱动已确认）→ 优先 `flycast`（已验证 `GLIBC_2.38` 免重编），同步通过 `build-cores.yml` 补齐 `mupen64plus_next` / `yabasanshiro` / `ppsspp`。
   - Phase 3：`nds` 实机对比 `melonds_libretro.so`（已验证 `GLIBC_2.38`）与独立 DraStic。
3. **TATE / 竖屏游戏支持**：设置增加「逆时针旋转 90° 画面」+ 独立按键映射 + 开启竖屏旋转的游戏/平台开屏与退屏动画同步旋转。
4. **街机投币动效重做**：重做 `launch_fx.rs` 街机启动投币动画。
5. **BIOS 管理、异常提示与开机动画**：缺失/异常 BIOS 弹窗提示 + Web 页面 BIOS 上传入口 + 开始游戏前播放 BIOS 动画开关（支持挑选 TF 卡内已有带动画的 BIOS 文件）。
6. **BaseOS Track B & 单系统 `/opt/fluxui` 打包（BaseOS PR #31）**：
   - **借鉴上游 `pvaibhav/BaseOS` v1.7.2 优化项**：静态 C 语言 `baseos-init` 替代 Shell `rcS`；按启动访问顺序重排 `usr-lib.sqfs`（`mksquashfs -sort`）+ 预读；FAT/exFAT 严格按文件系统分流挂载（防误挂丢文件）+ exFAT 分配表预读 + 跳过无效 loop 调用；只读根分区预建挂载点 + TF 卡损坏/格式异常分级屏幕提示；评估 RK817 PMIC `PWRON_KEY` 寄存器短按电源键直接开机。
   - **UMS 存储模式评估与入口改造**：评估 UMS 是否影响开机耗时；若不影响，合包后去掉开机按住 HOME 插线进存储模式，改为电源菜单「USB 存储模式」入口，保留关机按住 HOME 插线进存储模式。
   - 霍尔扳机、开机提速（<1.5s）、S3 功耗、VRR、PanVK。

---

## 6. Execution Report（第一阶段，`Antigravity` 回传）

### 6.1 任务完成摘要
- **任务 1（加载期 CPU OPP Boost）**：移除 `PerfContext::GameLoad` 临时 `#[allow(dead_code)]`；`launch_game_now_opts()` 加载前切 `PerfContext::GameLoad`（2016 MHz / GPU 900 MHz），加载完成/失败立即恢复 `InGame`。
- **任务 2（全媒体统一后台异步加载 + 动态保活过渡）**：新增 `core_requires_main_thread_load()` 钩子；全媒体 `Disc`/`Arcade`/`Cart` 统一第 0 帧后台加载 + 60 FPS 保活帧 + LED 波峰对齐。
- **任务 3（450ms 超时渐进状态文案 + BIOS 错误挂点）**：`LOADING_STATUS_DELAY_MS = 450` 平滑淡入，失败日志透传完整 `LoadError`。
- **任务 4（`.resume.state` 体验与 Neo Geo 自检评估）**：确认自动读档在首帧之前完成；新增单条目缓存 `selected_resume_cache` 与「`● 续玩`」角标；实测 `neogeo.zip` 含 `uni-bios_1_0..3_0`，保留自检策略至后续 BIOS 动画开关 PR 统一配置。

### 6.2 本地测试与交叉编译验证
- `cargo test --workspace`：**279 passed / 0 failed**，0 新增警告；CI #467（`6ccdc68`）`success`。
- 实机 `--smoke-core`（`FLUXUI_SMOKE_FRAMES=1`）：
  - `NEOGEO/mslug3.zip` (76.7 MB)：`6660 ms` (`PowerSave`) / `5470 ms` (`Balanced`) → **`4170 ms`** (`GameLoad 2016 MHz`，**-37.4% / -2.49 s**)
  - `FBNEO/sfiii3.zip` (67.3 MB)：`3940 ms` (`PowerSave`) / `3260 ms` (`Balanced`) → **`2410 ms`** (`GameLoad 2016 MHz`，**-38.8% / -1.53 s**)
  - `FC/星际战士.nes`：**`80 ms`**；`GBA/重装骑士.gba`：**`710 ms`**。

---

## 7. 增量任务 5（本轮拍板方案 B，`Antigravity` 执行）：渐暗收场过渡并行 `.resume.state` 读档与首帧预热

### 7.1 目标与衔接原则
- 当前 `try_load_direct_core()` 返回 `Ok(core)` 后，仍存在串行链路：**① 入场动效渐暗至纯黑（300ms）→ ② 进 `run_ingame_loop()` 读 `.resume.state`（如 `sfiii3` 10.3 MB）→ ③ 跑第 1 帧出图 → ④ 播放 CRT 亮线展开 / LCD 渐亮开屏动画（300ms）**。
- **原则**：**绝不**与第 ④ 步开屏动画本身抢跑（避免大存档超时导致 CRT 亮线卡在 35% 处破坏衔接）；改为把 **② `.resume.state` 自动读档 + ③ 静默预热首帧** 并行藏进 **① 入场画面渐暗至纯黑** 过渡窗口中，确保进入开屏动画第 0ms 时游戏首帧已 100% 就绪，实现 **0ms 黑屏停顿 + 与游戏首帧完美衔接**。

### 7.2 具体改动要求（`crates/flux-app/src/ui/mod.rs` + `ingame.rs`）
1. **延长 `PerfContext::GameLoad` 至预热完成**：
   - 保持 `PerfContext::GameLoad`（2016 MHz）覆盖 `.resume.state` 读盘反序列化与首帧预热，待预热线程完成后再切回 `PerfContext::InGame`，加速 10 MB 级续玩档恢复。
2. **暗场过渡并行预热（仅限 `!core_requires_main_thread_load(...) && !fast_resume_mode && launch_transition_duration_ms(anim_speed) > 0`）**：
   - 当 `try_load_direct_core()` 返回 `Ok(core)` 后，主线程立刻启动后台预热线程（传入 `core`、是否允许 `auto_load`、续玩档路径等）：
     - 若允许自动读档且 `.resume.state` 存在，先执行静默读档；
     - 静默运行核心帧（最多 1–3 帧，拿到首个有效视频帧立即停止），**并显式清空/丢弃预热帧产出的音频缓冲**，确保进入游戏后无杂音/爆音；
     - 将已就绪的 `core` + 预热标记（`auto_load_done: bool`）+ 预热首帧（若有）返回给主线程。
   - **同一时刻**，主线程播放「入场动效渐暗至纯黑」（`LaunchTransitionStyle::HandheldLcd`, `EnterGame`；可将该收尾暗场在 `AnimationSpeed::Full` 下收紧为 **`200 ms`**、`Fast` 为 **`140 ms`**，而游戏开屏展开与退屏动画仍保持 `300 ms / 170 ms`）。
   - 渐暗到纯黑后主线程 `join` 预热线程（耗时 ≤ 200ms 时 0ms 额外等待），随即切回 `PerfContext::InGame` 并进入 `run_ingame_loop()`。
3. **`run_ingame_loop()` 无缝承接预热首帧**：
   - 若 `session` 带有已预热标记与首帧，跳过重复 `.resume.state` 读档，直接将该首帧作为 `snapshot` 驱动 **CRT 亮线展开 / LCD 渐亮**开屏动画，开屏动画结束后直接进入正常游戏主循环，不闪绿屏、不丢帧、不重复读档。
   - 若核心预热未产出有效帧或未启用预热（如 `AnimationSpeed::Off`、`fast_resume_mode` 或未来 `HW_RENDER`），无缝走既有逻辑无回归。
4. **日志与实机验收**：
   - `/tmp/fluxui.log` 输出 `prewarm_ms`、`auto_load_ms`、`dim_ms`、`wait_after_dim_ms`（理想情况下 `wait_after_dim_ms = 0` 或极小）。
   - 实机抽验：`FBNEO/sfiii3.zip`（带 10.3 MB `.resume.state` 续玩）、`NEOGEO/mslug3.zip`（续玩 + 长按 A 从头冷启）、`GBA/重装骑士.gba`（掌机 LCD 渐亮），确认开屏动画与首帧严丝合缝、无爆音、无闪绿屏。
   - 补齐/更新单测，确保 `cargo test --workspace` 与 CI 全绿、**0 新增警告**，回传后交由用户确认合并 PR #72。

---

## 8. Execution Report（任务 5 增量，`Antigravity` 回传）

### 8.1 改动摘要
- **`crates/flux-libretro/src/core.rs`**：新增 `LibretroCore::clear_audio_buffers()`（同时清空 `raw_audio_buf` 与 `resampled_audio_buf`，非 unix stub 为 no-op），确保静默预热帧产生的音频采样完全丢弃，进游戏零爆音/杂音。
- **`crates/flux-app/src/ui/page_fx.rs`**：新增 `launch_dim_out_duration_ms()`（`Full` **`200 ms`**、`Fast` **`140 ms`**、`Off` `0 ms`），保持游戏开屏展开与退屏动画为 `300 / 170 ms`；补充单测断言。
- **`crates/flux-app/src/ui/ingame.rs`**：
  - 新增 `PrewarmedStart` 与 `prewarm_direct_core(core, resume_state_path)`：在后台预热线程内静默执行 `.resume.state` 反序列化（记录 `auto_load_ms` / `auto_loaded_bytes` / `auto_load_err`），并步进最多 3 帧拿到首个有效视频帧后立即调用 `core.clear_audio_buffers()`。
  - 新增 `run_ingame_loop_with_prewarm(...)`（保留原 `run_ingame_loop(...)` 兼容包装）：当承接预热结果时跳过重复 `.resume.state` 读档、直接复用已就绪首帧驱动 **CRT 亮线展开 / LCD 渐亮**开屏动画，正常保留「`已从自动存档续玩`」提示。
- **`crates/flux-app/src/ui/mod.rs`**：
  - 新增 `play_launch_transition_with_duration_ms(...)`（保留 `play_launch_transition_with_style(...)` 包装）。
  - 在 `launch_game_now_opts()` 中保持 **`PerfContext::GameLoad`（2016 MHz）** 覆盖整个预热窗口；当 `!core_requires_main_thread_load && !fast_resume_mode && launch_transition_duration_ms(anim_speed) > 0` 时，启动后台预热线程并**并行**播放 `launch_dim_out_duration_ms` 渐暗收场过渡；渐暗至纯黑后 `join` 预热线程，日志输出 `prewarm_ms` / `auto_load_ms` / `dim_ms` / `wait_after_dim_ms` / `frame_ready`，随后再切回 `PerfContext::InGame` 进入 `run_ingame_loop_with_prewarm()`。
  - `AnimationSpeed::Off`、`fast_resume_mode` 或未来 `HW_RENDER` 核心自动回退原有路径，无回归；加载失败或线程异常同样正确恢复性能档位。

### 8.2 本地测试与交叉编译验证
- WSL Ubuntu 24.04 `cargo test --workspace -- --test-threads=4`：**279 passed / 0 failed**，**0 新增警告**（`flux-app` test 既有 12 条、`flux-app` bin 既有 19 条、`flux-web` 既有 1 条均未变化）。
- WSL `cargo build --profile device --target aarch64-unknown-linux-gnu -p flux-app`：成功（9.8 MB，SHA256 `438fa3adf3d71674c1be09fe8faa5a426344a38698330711d1b3827f923b4de1`）。

### 8.3 实机部署与验证状态（Pocket AIS，零写入 `/dev/mmcblk0`）
- 已部署至 `/mnt/sdcard/Frontends/fluxui/bin/fluxui`（SHA256 校验一致），`adb reboot` 冷启动验证通过：`FluxUI GLES2 ready: 1024x768 (canvas 1024x768), evdev=3, sdl_joy=0`。
- **真机 UI 实测日志（`/tmp/fluxui.log` 原文数据，全部 `cpu=performance Some(2016)MHz, async=true`，退回菜单后恢复 `schedutil / 1008 MHz`）**：

| 游戏 / 场景 | `load_ms` | `auto_load_ms` | `prewarm_ms` | `dim_ms` | **`wait_after_dim_ms`** | `frame_ready` |
|---|---|---|---|---|---|---|
| `FBNEO/sfiii3.zip`（10.3 MB 续玩） | `3614 ms` | `159 ms` (`10,295,404 B`) | `165 ms` | `234 ms` | **`0 ms`** | `true` |
| `NEOGEO/mslug3.zip`（续玩） | `4868 ms` | `11 ms` (`415,883 B`) | `31 ms` | `210 ms` | **`0 ms`** | `true` |
| `NEOGEO/mslug3.zip`（长按 A 冷启） | `4532 ms` | `None` | `10 ms` | `219 ms` | **`0 ms`** | `true` |
| `GBA/重装骑士.gba`（冷启） | `707 ms` | `None` | `2 ms` | `227 ms` | **`0 ms`** | `true` |

> 结论：全部 4 次启动（含 `sfiii3` **10.3 MB** 大续玩档）均在暗场过渡窗口内完成 `.resume.state` 反序列化与首帧预热，**`wait_after_dim_ms = 0 ms`**、**`frame_ready = true`**，开屏动画直接承接就绪首帧；退出游戏时 `.resume.state` 均正常自动保存（`sfiii3` `10,295,404 B`、`mslug3` `415,883 B`、`重装骑士` `528,448 B`），菜单空闲回落 `schedutil / 1008 MHz`。
> 注：真机 UI 首次冷读 TF 卡大包（`sfiii3` `3614 ms` / `mslug3` `4532–4868 ms`）包含实际 TF 卡 I/O，相比此前 `--smoke-core` 热缓存（`2410 ms` / `4170 ms`）略高属正常，且仍远优于旧版 `6–7s` 基线。

### 8.4 Open Questions
- 无阻塞问题；请 `Gemini-Web` 审阅 diff 与 CI 状态后交由用户确认合并 PR #72（**未自行合并 PR**）。
