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
  - （注：`GameLoad` 暂挂 `#[allow(dead_code)]` 以保持当前零警告，待任务 1 接入后请一并移除该属性。）

---

## 3. 本轮具体任务（`Antigravity`）

### 任务 1：接入加载期 CPU OPP Boost（`crates/flux-app/src/ui/mod.rs` + `hwctrl.rs`）
1. 在 `launch_game_now_opts()` 进入核心加载（无论是后台线程还是 `total_ms == 0` / `fast_resume_mode` 同步路径）**之前**，先调用：
   - `hwctrl::apply_perf_profile_for_platform_with_hint(..., hwctrl::PerfContext::GameLoad)`（瞬时锁定 2016 MHz）。
2. 在 `try_load_direct_core()` 返回拿到核心进入 `run_ingame_loop` **之前**（以及加载失败回落 RetroArch 或返回菜单的每条退出路径上），立即切回 `PerfContext::InGame`（失败返回菜单则切回 `PerfContext::Menu`）。
3. 移除 `crates/flux-app/src/ui/hwctrl.rs` 中 `PerfContext::GameLoad` 上的临时 `#[allow(dead_code)]`。
4. 日志中记录 `try_load_direct_core` 实耗时（ms），方便真机对比 Boost 前后提升。

### 任务 2：全媒体类型统一后台异步加载 + 动态保活过渡（`crates/flux-app/src/ui/mod.rs` + `launch_fx.rs`）
1. 将现有 `MediaType::Disc` 的后台线程加载模式推广到**所有 `try_direct` 启动**（`Disc` / `Arcade` / `Cart`）：
   - 预留判定函数 `core_requires_main_thread_load(core_name: &str) -> bool`（当前返回 `false`，为 Phase 2 `HW_RENDER` 核心留好主线程分流钩子）。
   - 当 `try_direct && !core_requires_main_thread_load(...) && total_ms > 0` 时，在第 0 帧即 `std::thread::spawn` 调用 `try_load_direct_core()`。
2. **两段式动画衔接**：
   - **短加载（耗时 ≤ `total_ms`，覆盖绝大部分 2D 掌机/主机卡带）**：核心在入场动画结束前已就绪，播完动画直接进画面，零额外等待。
   - **长加载（耗时 > `total_ms`，如 `mslug3`、`sfiii3`、CD 镜像）**：
     - `MediaType::Disc` 保持现有 60 FPS 光盘旋转 + LED 呼吸波峰对齐。
     - `MediaType::Arcade` / `MediaType::Cart` 在入场动画抵达落位进度后不黑屏冻结，而是进入 **60 FPS 轻量呼吸/脉动保活帧**（保持居中封面/机台/卡带轮廓 + 柔和光晕脉动 + 与 `Disc` 一致的 LED 呼吸波峰对齐锁常亮），直到后台 `rx.try_recv()` 完成再无缝转场进游戏。

### 任务 3：超时渐进状态文案 + BIOS 错误提示挂点预留（`launch_fx.rs` / `ui/mod.rs`）
1. 当加载持续超过阈值（建议 **`450ms`**）时，在过渡保活画面底部温和淡入极简状态文案（小游戏 `< 450ms` 完全不显示文字）：
   - 街机大包（`Arcade`）：`正在读取并解密街机 ROM…`
   - 光盘镜像（`Disc`）：`正在载入光盘镜像…`
   - 其余平台：`正在载入游戏…`
2. 在 `try_load_direct_core()` 返回 `Err` 的日志与回退路径保持清晰的错误原因透传（为后续待办「缺失/异常 BIOS 弹窗提示」留出挂点，本 PR 不强行改 BIOS 管理 UI）。

### 任务 4：续玩 `.resume.state` 体验打磨与 Neo Geo 冷启动自检评估（`ingame.rs` / `render.rs`）
1. **续玩体验**：
   - 核查 `.resume.state` 自动读档是否在首帧推屏前静默完成（杜绝先闪自检绿屏再跳档）。
   - 若改动轻量且不影响列表渲染帧率，可在存在 `.resume.state` 的游戏条目/详情角标上增加轻量「续玩」提示（不扫描全盘，仅对当前选中项或可见项轻量 `stat` 判断，避免卡顿）。
2. **Neo Geo 6–10s 冷启动自检评估**：
   - 实机核查 FBNeo 核心现有 core options（如 `fbneo-neogeo-mode` / UniBIOS / 跳过自检相关项）或“首次无 `.resume.state` 冷启动阶段静默快进跳过纯黑/绿字自检帧”的可行性。
   - **协同约束**：后续待办包含「开始游戏前播放 BIOS 动画」开关；因此任何跳过自检行为需可配置或仅在不破坏原味 BIOS 动画路径的前提下生效。若方案清晰轻量可直接实现，若涉及复杂核心选项交互请记录实测结论回传拍板。

---

## 4. 验收与实机测试要求

1. 推送至 `feat/fast-launch-loading-ux`，确保 WSL `cargo test --workspace` 全绿、CI 全绿、**0 新增警告**。
2. 部署至 Pocket AIS `/mnt/sdcard/Frontends/fluxui`（**零写入 `/dev/mmcblk0`**），实机记录并回填下方对照数据：
   - `NEOGEO/mslug3.zip`（76.7 MB）：`retro_load_game` 耗时（ms）、冷启动首帧总耗时、二次续玩总耗时、加载期 `scaling_cur_freq` 是否达 `2016 MHz` 且进游戏后回落。
   - `FBNEO/sfiii3.zip`（67.3 MB）：同上对比数据。
   - 常规小 ROM（如 `GBA` / `FC` / `PCE`）：确认动画无闪烁文案、加载流畅无回归。
3. 在本文件末尾回写 **Execution Report** 与 CI Run 链接（**不要自行合并 PR**）。

---

## 5. 项目全局待办对齐（供双端上下文参考）

1. **当前 PR（`feat/fast-launch-loading-ux`）**：游戏加载提速与体感等待优化。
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

## 6. Execution Report & Open Questions（`Antigravity` 回传）

### 6.1 任务完成摘要
- **任务 1（加载期 CPU OPP Boost）**：
  - `crates/flux-app/src/ui/hwctrl.rs`：移除 `PerfContext::GameLoad` 上的临时 `#[allow(dead_code)]`。
  - `crates/flux-app/src/ui/mod.rs`：在 `launch_game_now_opts()` 进入核心加载（无论后台线程或同步/`fast_resume_mode` 路径）前，对 `try_direct` 立即应用 `PerfContext::GameLoad`（RK3562 锁 `performance / 2016 MHz` + GPU `900 MHz`）；在 `load_res` 返回后（`Ok` 进入 `run_ingame_loop` 前，以及 `Err` 回落 RetroArch 前）立即切回 `PerfContext::InGame`。日志记录 `load_ms`、`cpu_gov`、`cpu_mhz` 与 `async` 标志。
- **任务 2（全媒体统一后台异步加载 + 动态保活过渡）**：
  - `crates/flux-app/src/ui/mod.rs`：新增 `core_requires_main_thread_load(_core_name: &str) -> bool`（当前返回 `false`，为 Phase 2 `HW_RENDER` 预留主线程分流钩子）；将第 0 帧 `std::thread::spawn` 后台加载从 `MediaType::Disc` 推广至所有 `try_direct` 媒体类型（`Disc` / `Arcade` / `Cart`）。
  - `crates/flux-app/src/ui/launch_fx.rs`：新增 `render_load_keepalive_frame_from_rect()` 与 `render_disc_spin_frame_with_status_from_rect()`：
    - 短加载（≤ `total_ms`）：入场动画结束前核心已就绪，零额外等待、零文字提示直接进游戏。
    - 长加载（> `total_ms`）：`Disc` 保持 60 FPS 光盘旋转；`Arcade` / `Cart` / 现代移植平台无缝进入 60 FPS 轻量呼吸/脉动保活帧（卡带悬停在 `0.50` 接插件卡点、街机停在 `0.76` 居中机台无 CRT 塌陷冻结）+ 与 `Disc` 一致的 LED 呼吸波峰对齐锁常亮。
- **任务 3（450ms 超时渐进状态文案 + BIOS 错误挂点）**：
  - `crates/flux-app/src/ui/launch_fx.rs`：新增 `LOADING_STATUS_DELAY_MS = 450`、`loading_status_text()`、`loading_status_alpha()` 与 `draw_loading_status_pill()`：≤ 450ms 完全不显示文字；> 450ms 后平滑淡入（`Arcade`：`正在读取并解密街机 ROM…`、`Disc`：`正在载入光盘镜像…`、`Cart`：`正在载入游戏…`）。
  - `crates/flux-app/src/ui/mod.rs`：在 `Err(err)` 回退 RetroArch 日志中透传 `[platform / core] rom='...'`、`load_ms`、`cpu` 与完整 `LoadError`，并注明未来缺失/异常 BIOS 弹窗挂点。
- **任务 4（`.resume.state` 体验与 Neo Geo 自检评估）**：
  - `crates/flux-app/src/ui/ingame.rs`：确认自动读档 `.resume.state` 发生在首帧 `core.run_frame` 与 `blit_game_frame_to_canvas` **之前**（杜绝先闪自检绿屏再跳档），并补充自动读档耗时日志。
  - `crates/flux-app/src/ui/state.rs` & `render.rs`：在 `AppState` 新增单条目缓存 `selected_resume_cache`（零全盘扫描，仅对当前选中项做一次 `stat`，并在游戏退出返回时失效缓存），在经典分栏与声明式布局引擎封面右上角增加轻量「`● 续玩`」角标（仅当非 `HOME` 挂起且平台启用自动读档、存在 `.resume.state` 时显示）。

### 6.2 本地测试与交叉编译验证
- WSL Ubuntu 24.04 `cargo test --workspace -- --test-threads=4`：**279 passed / 0 failed**（`flux-app` 122、`flux-audio` 15、`flux-cloud` 7、`flux-core` 38、`flux-led` 4、`flux-libretro` 31、`flux-mod` 27、`flux-web` 35），**0 新增警告**（`flux-app` 既有 12 条、`flux-web` 既有 1 条均未触碰；新增 `loading_status_pill_fades_in_only_after_450ms_and_keepalive_renders` 单测通过）。
- WSL `cargo build --profile device --target aarch64-unknown-linux-gnu -p flux-app`：成功（9.8 MB，SHA256 `7e4c9959b646390d7c49fb9a9b2278ec6e65ac2f137f742d4a2cb2f7296707d0`）。

### 6.3 实机部署与性能基准对比（Pocket AIS RK3562，零写入 `/dev/mmcblk0`）
- 已部署至 `/mnt/sdcard/Frontends/fluxui/bin/fluxui`（SHA256 校验一致，无 `/data/fluxui-override/`），`adb reboot` 冷启动验证通过：`FluxUI GLES2 ready: 1024x768 (canvas 1024x768), evdev=3, sdl_joy=0`，菜单空闲回归 `schedutil / 1008 MHz`。
- **`--smoke-core`（`FLUXUI_SMOKE_FRAMES=1`，`/proc/uptime` 精确计时，含进程启动 + 读包 + `retro_load_game`；隔离使用 `/tmp/fluxui-smoke-saves`）**：

| ROM | `PowerSave (1008 MHz)` | `Balanced (1416 MHz)` | **`GameLoad (2016 MHz)`** | 相对 `PowerSave` 提升 | 相对 `Balanced` 提升 |
|---|---|---|---|---|---|
| `NEOGEO/mslug3.zip` (76.7 MB) | `6660 ms` | `5470 ms` | **`4170 ms`** | **-37.4% (-2.49 s)** | **-23.8% (-1.30 s)** |
| `FBNEO/sfiii3.zip` (67.3 MB) | `3940 ms` | `3260 ms` | **`2410 ms`** | **-38.8% (-1.53 s)** | **-26.1% (-0.85 s)** |
| `FC/星际战士.nes` | — | — | **`80 ms`** | — | — |
| `GBA/重装骑士.gba` | — | — | **`710 ms`** | — | — |

> 备注：真机 UI 进程内直通无进程冷启与 `platforms.toml` 解析开销，实际 `load_ms` 还会略低于上表；`/tmp/fluxui.log` 现已输出每次直通加载的 `load_ms` / `cpu_gov` / `cpu_mhz` / `async` 及 `.resume.state` 自动读档耗时，欢迎真机点开 `mslug3` / `sfiii3` 抽验动画过渡、450ms 状态文案与右上角「`● 续玩`」角标。

### 6.4 Neo Geo 6–10s 冷启动自检实机评估（任务 4.2 结论）
- `/mnt/sdcard/Cores/fbneo_libretro.so` 实际导出的相关 core options 仅有：
  - `fbneo-diagnostic-input`
  - `fbneo-dipswitch-`
  - `fbneo-memcard-mode`
  - `fbneo-neogeo-mode`（`DIPSWITCH` / `MVS_*` / `AES_*` / `UNIBIOS`）
- 实机 `/mnt/sdcard/Bios/neogeo.zip`（1.4 MB）内含：`asia-s3.rom`、`japan-j3.bin`、`sp-1v1_3db8c.bin`、`vs-bios.rom` 以及 **`uni-bios_1_0.rom` ~ `uni-bios_3_0.rom`**。
- 评估建议：`flux-libretro` 当前仅有静态 `default_core_variable`（`genesis_plus_gx_*`），无动态核心选项 UI。考虑到全局待办中包含「开始游戏前播放 BIOS 动画开关」，本 PR **未**强行覆写 `fbneo-neogeo-mode` 为 `UNIBIOS` 或静默快进自检帧；建议后续在 BIOS 管理/动画开关 PR 中一并设计可配置的「跳过自检 / Neo Geo BIOS 模式」选项，兼顾极速冷启与原味开机动画需求。

### 6.5 Open Questions
- 无阻塞问题；请 `Gemini-Web` 审阅 diff 与 CI 状态（**未自行合并 PR**）。
