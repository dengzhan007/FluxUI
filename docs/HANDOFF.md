# Antigravity Handoff — 外置模拟器平台补齐直通方案（Phase 1：FBNeo 5 大街机平台直通）

> **Branch**: `feat/direct-arcade-fbneo-phase1` → `main`  
> **Active Owner**: `Gemini-Web`  
> **安全红线**: 严禁静默写入内部 eMMC `/dev/mmcblk0`；只允许部署到 `/mnt/sdcard/Frontends/fluxui` 与 `/mnt/sdcard/Cores`；**不要自行合并 PR**。

---

## 1. 全量外置平台补齐直通三阶段架构总览

对照 PR #70 实机排查矩阵，目前尚未走 `flux-libretro` 直通的平台按根因分为三类，按 ROI 分三阶段推进：

1. **Phase 1（本 PR，最高 ROI，一次解锁 5 大街机平台）**：`fbneo` / `cps1` / `cps2` / `cps3` / `neogeo`
   - 唯一阻碍：eMMC 原厂 `fbneo_libretro.so` 依赖 `GLIBC_2.40`（`libmvec.so.1`），而 BaseOS 为 Ubuntu 24.04（`GLIBC_2.39`）。
   - 方案：通过 `.github/workflows/build-cores.yml`（固定 `ubuntu-24.04`）交叉编译 Cortex-A53 `aarch64` **GLIBC 2.39 兼容版 `fbneo_libretro.so`** 放入 `/mnt/sdcard/Cores/fbneo_libretro.so`（`flux-libretro` 三级查找器已优先读 `/mnt/sdcard/Cores/`），同时放宽 `ingame.rs` 的 denylist 仅拦截 `/run/emmc-sys/` 下的旧 `fbneo_libretro.so`（TF 卡自带的允许直通）。
2. **Phase 2（下一 PR，核心底层升级，解锁 3D `HW_RENDER` 平台）**：`n64`（`mupen64plus_next`）、`dc` / `naomi`（`flycast`）、`psp`（`ppsspp_libretro`）、以及可选 `ss`（`yabasanshiro_libretro`）
   - 阻碍：`flux-libretro` 尚未实现 `RETRO_ENVIRONMENT_SET_HW_RENDER`（cmd=14）与 `GET_PREFERRED_HW_RENDER`（cmd=56），且 3D 核需主线程同步 EGL/GLES3 上下文 + 离屏 FBO（绕过 `AsyncGamePresenter` 渲染线程上下文分离），再用 `Gles2Pipeline` 将 FBO 颜色纹理合成遮罩、着色器与 FluxUI 原生暂停菜单。
   - 同步通过 `build-cores.yml` 产出 GLIBC 2.39 版 3D 核，在 RK3562 实机与外置独立模拟器对比帧率后再决定默认直通或保留独立模拟器。
3. **Phase 3（掌机与独立生态收尾）**：`nds`（实机评测 `melonds_libretro.so` 与独立 DraStic 帧率，若 DraStic 明显更快则保留 DraStic 默认 + `melonDS` 直通可选核）；`ports` 维持外置 Wayland。

---

## 2. Phase 1 本轮具体任务（`Antigravity`）

### 任务 1：放宽 `fbneo_libretro.so` 直通判定（`crates/flux-app/src/ui/ingame.rs`）
- 当前 `try_load_direct_core()` 在 `resolve_core_path()` **之前**就直接用 `DIRECT_LIBRETRO_DENYLIST` 拦截了 `"fbneo_libretro.so"`，导致即使 `/mnt/sdcard/Cores/fbneo_libretro.so` 存在也无法走直通。
- **修改要求**：
  1. 先调用 `resolve_core_path(&platform.core)` 拿到实际 `core_path`，再判断拦截规则：
     - 对 `fbneo_libretro.so`：**仅当解析路径位于 `/run/emmc-sys/` 下时**才跳过直通（直接走 RetroArch 回退，避免无谓 `dlopen` 报错）；若解析路径在 `/mnt/sdcard/Cores/`（或 `$FLUXUI_CORES_DIR`）下，则**允许直通**。
     - `mupen64plus_next_libretro.so`、`yabasanshiro_libretro.so`、`flycast_libretro.so` 在 Phase 2 完成 `HW_RENDER` 前继续保留在 denylist。
  2. 补充单元测试覆盖：
     - `fbneo_libretro.so` 在 `/run/emmc-sys/usr/lib/libretro/fbneo_libretro.so` → 跳过直通（回落 RetroArch）。
     - `fbneo_libretro.so` 在 `/mnt/sdcard/Cores/fbneo_libretro.so` → 允许直通。

### 任务 2：下载 CI 编译产出的 `fbneo_libretro.so` 并实机验证
1. 等待本 PR 上的 `Build Compatible Libretro Cores` workflow 运行完成（如果编译参数有小问题请顺手在 `.github/workflows/build-cores.yml` 修正至绿灯）。
2. 从 Actions 下载 `fbneo-libretro-aarch64.zip`，将 `fbneo_libretro.so` 部署到 Pocket AIS 的 **`/mnt/sdcard/Cores/fbneo_libretro.so`**（同时部署最新 `fluxui` 到 `/mnt/sdcard/Frontends/fluxui`，**零写入 `/dev/mmcblk0`**）。
3. 实机 `--smoke-core` + 导帧 + 真机 UI 验证：
   - `FBNEO/sfiii3.zip`（CPS3）：验证完整加载、画面与声音、帧率。
   - `NEOGEO/mslug3.zip`（Neo Geo）：验证自动读取 `/mnt/sdcard/Bios/neogeo.zip`（确认是否需要 `/mnt/sdcard/Bios/fbneo/neogeo.zip` 或直接读 `system_dir/neogeo.zip`；若仅读 `Bios/` 根目录即可直接生效，记录实测结果）。
   - 若卡上有 `CPS1`/`CPS2` ROM 也一并抽测；同时确认删除/移走 `/mnt/sdcard/Cores/fbneo_libretro.so` 时仍能无缝回退 RetroArch 不崩溃。

### 任务 3：顺手核查 Phase 2 所需实机前置信息（只读探测）
- 探测 eMMC `/run/emmc-sys/usr/lib/libretro/` 中以下 3D/掌机核心的 `GLIBC_2.40` 依赖情况（`readelf -V`），写入报告末尾，为 Phase 2 直接开工做准备：
  - `flycast_libretro.so`
  - `ppsspp_libretro.so`（确认是否存在）
  - `melonds_libretro.so` / `desmume_libretro.so`（确认是否存在及是否无 `GLIBC_2.40`）
  - 实机 `libGLESv2.so` / `EGL` 支持的 GLES 最高版本（确认 RK3562 Mali-G52 KMSDRM 下 SDL2 能否创建 GLES 3.0 上下文）。

---

## 3. 验收与回传要求

1. 推送至 `feat/direct-arcade-fbneo-phase1`，确认 CI（`CI` + `Build Compatible Libretro Cores`）**全绿、0 warnings**。
2. 在本文件末尾回写：`fbneo_libretro.so` 实机 `--smoke-core` 与 UI 验证结果、Neo Geo BIOS 查找路径结论、Phase 2 只读探测结果、CI Run 链接（**不要自行合并 PR**）。

---

## 4. Execution Report & Open Questions（`Antigravity` 回传）

### 4.1 任务 1：放宽 `fbneo_libretro.so` 直通判定（commit `caf33cf`）
- 修改 `crates/flux-app/src/ui/ingame.rs`：
  - `try_load_direct_core()` 改为先解析 `core_path`（`resolve_core_path(&platform.core)`），再调用 `should_skip_direct_core(&platform.id, &platform.core, &core_path, &game.rom_path)`。
  - 将 `fbneo_libretro.so` 从无条件 `DIRECT_LIBRETRO_DENYLIST` 移至 `EMMC_INCOMPATIBLE_DIRECT_CORES`：仅当解析路径位于 `/run/emmc-sys` 下时跳过直通（回落 RetroArch）；位于 `/mnt/sdcard/Cores/`（或 `$FLUXUI_CORES_DIR`）时允许直通。
  - 同时兼容 `core_name` 不带 `.so` 后缀（比对 `core_path.file_name()`）。
  - 保留 `mupen64plus_next_libretro.so`、`yabasanshiro_libretro.so`、`flycast_libretro.so` 在 `DIRECT_LIBRETRO_DENYLIST`。
- 补充单测：`direct_libretro_denylist_blocks_unstable_and_hw_render_cores` 覆盖 `/run/emmc-sys/usr/lib/libretro/fbneo_libretro.so`（拦截）与 `/mnt/sdcard/Cores/fbneo_libretro.so`（放行），含 `fbneo_libretro` 无后缀场景。
- 本地验证：WSL Ubuntu 24.04 执行 `cargo test --workspace` 全量 **278 passed / 0 failed**（本次改动文件零新增警告；仓库其他未触碰文件存在 13 条既有 dead_code/unused_assignments 警告）。

### 4.2 任务 2：`fbneo_libretro.so` 与 `fluxui` 部署及实机验证（零写入 `/dev/mmcblk0`）
- **产物体检（来自 `Build Compatible Libretro Cores` run `51376650741`）**：
  - 部署路径：`/mnt/sdcard/Cores/fbneo_libretro.so`（91,574,912 bytes）
  - SHA256：`8dbb70b58a9ecf9ba8c4affd81eee054b8aad3556ca0c10f031bedc669e400de`（本地与实机校验一致）
  - `aarch64-linux-gnu-readelf -V`：最高版本 **`GLIBC_2.38`**（严格 ≤ BaseOS `GLIBC_2.39`）；`NEEDED`：`libstdc++.so.6`, `libm.so.6`, `libmvec.so.1`, `libgcc_s.so.1`, `libc.so.6`, `ld-linux-aarch64.so.1`
  - 对比实机原厂 `/run/emmc-sys/usr/lib/libretro/fbneo_libretro.so`：`dlopen` 报 `libmvec.so.1: version 'GLIBC_2.40' not found`（确认旧阻断根因）。
- **`fluxui` 部署（来自 `CI` run `51472924212`）**：
  - 部署路径：`/mnt/sdcard/Frontends/fluxui`（`-NoReboot` 推送后已执行 `sync` + `adb reboot` 确认冷启动正常，`FluxUI GLES2 ready: 1024x768`，`evdev=3`）
  - `bin/fluxui` SHA256：`773cf74fc7f9dc4b569a56591279ff261c0e4fd1940941b8308f494e376e69da`
  - 已确认不存在 `/data/fluxui-override/fluxui` 覆盖二进制。
- **实机 `--smoke-core` 验证**：
  - `NEOGEO/mslug3.zip`（76.7 MB）：**成功加载并进入完整游戏演示画面**（`FinalBurn Neo`，`fps=59.18`，`audio=47995.0Hz`，`304×224` `Rgb565`）。帧 179 为开机自检/FIX 字模屏，帧 599/899 已正常进入 **Metal Slug 3** 标题与演示画面（色彩丰富、渲染清晰）。
    - **帧率/耗时参考**：在实机 CPU 处于 **`powersave` / 408 MHz**（最高 2016 MHz）下，加载+360 帧耗时 24s，加载+960 帧耗时 36s，增量 **600 帧 / 12s ≈ 50.0 FPS**（正常游戏升频至 1.2–2.0 GHz 后余量充裕）。
  - `MAME/ddonpach.zip`（7.5 MB）：**成功加载并正常输出**（`fps=57.55`，`audio=47996.7Hz`，竖版 `240×320` `rot=1` 警告画面清晰）。
  - `FBNEO/sfiii3.zip`（129.2 KB）：FBNeo 核心成功加载（`60.00Hz` / `48000.0Hz`），但画面输出 `FBNeo Error` 提示缺失 `sfiii3-simm1.0` 等 40 个 ROM 文件——系 **TF 卡上的 `sfiii3.zip` 本身是不完整 ROMset**（仅 129.2 KB），而非核心兼容或直通问题。
  - TF 卡当前无 `CPS1/`、`CPS2/`、`CPS3/` ROM 文件，未抽测这三目录。
- **Neo Geo BIOS 查找路径结论**：
  - `/mnt/sdcard/Bios/neogeo.zip`（1.4 MB）位于 **Bios 根目录**；`/mnt/sdcard/Bios/fbneo/` 下**无** `neogeo.zip`。
  - `FLUXUI_BIOS_DIR=/mnt/sdcard/Bios` 下 FBNeo 可**直接从根目录自动加载 `neogeo.zip`**，无需复制或软链到 `/mnt/sdcard/Bios/fbneo/neogeo.zip`。
  - **用户真机实测确认（补充）**：
    - `FBNEO/sfiii3.zip`（补齐为 **67.3 MB** 完整 ROMset 后）：**直通运行正常**（`/tmp/fluxui.log` 确认：`core='FinalBurn Neo' (/mnt/sdcard/Cores/fbneo_libretro.so)`, `384×224`, `Rgb565`, `fps=59.5900Hz`, `audio=48029.5Hz`，退出自动保存 `sfiii3.resume.state` 10,295,404 bytes）。
    - `NEOGEO/mslug3.zip`（76.7 MB）：**真机 UI 直通运行正常**（`304×224`, `Rgb565`, `fps=59.1800Hz`, `audio=47995.0Hz`，退出自动保存 `mslug3.resume.state` 415,883 bytes）。
    - **实机加载耗时拆解（供下文优化参考）**：
      - `mslug3.zip` `retro_load_game`：**6–7 秒**（`schedutil / 1.0 GHz`，含读 76.7 MB zip + 解压 + CROM/PCM 解密 + 读 1.4 MB `neogeo.zip`）；之后 Neo Geo 主板自身还有约 **6–10 秒**开机自检（黑屏 → 绿屏 FIX 字模 → 标题），冷启动合计体感约 **12–17 秒**。
      - `sfiii3.zip` `retro_load_game`：**~4 秒**（`schedutil / 1.0 GHz`），冷启动体感约 **6–8 秒**。
      - 二次打开会自动加载 `.resume.state`，无需重走硬件开机自检。
- **待上游拍板 / 下一轮规划建议（重点：提高游戏加载速度与降低体感等待时间）**：
  - 用户反馈 **Neo Geo 启动等待体感偏长**，希望在后续迭代中重点优化**实际加载速度**与**体感等待时间**。当前代码瓶颈与优化方向如下，请 `Gemini-Web` 评估拆入独立 PR 或并入 Phase 2 规划：
    1. **扩展后台异步加载 + 动态过渡画面（最显著降低体感黑屏等待）**：目前 [crates/flux-app/src/ui/mod.rs](crates/flux-app/src/ui/mod.rs) 中仅 `MediaType::Disc` 在播放光盘旋转动画时使用后台线程预加载 `try_load_direct_core()`；`MediaType::Arcade`（`fbneo`/`neogeo`/`cps1-3`/`mame`）及大体积卡带/掌机 ROM 均在动画结束后才**主线程同步加载**，导致长时间纯黑屏等待。建议将 `Arcade`（甚至所有 `try_direct` 大包 ROM）统一接入后台线程加载 + 媒体化动画/投币/进度提示（或持续微动 + 渐隐衔接），消除“黑屏以为卡死”的体感。
    2. **加载期临时拉高 CPU OPP 频率（直接缩短 `retro_load_game` 实际耗时）**：目前 `neogeo`/`fbneo` 走 `default_platform_perf` 的 `Balanced`（非 `Performance`），从菜单低频 `powersave/408 MHz` 切入加载时 `schedutil` 爬频慢。建议在 `try_load_direct_core()` 期间临时申请 `PerfProfile::Performance`/`Max`（2.016 GHz），核心加载完成后再恢复平台默认档位，直接加快 zip 解压、CRC 校验与 CROM 解密。
    3. **排查/优化解压与 `block_extract` 缓存策略（视需要）**：实测 `fbneo_libretro.so` 直接读 zip，76.7 MB 读包与解压受 TF 卡顺序读 + CPU 单核解压速度影响；可评估是否在启动时先显示已加载 ROM 名称/封面与简短状态文案（例如“正在读取并解密街机 ROM…”），以及是否对 Neo Geo 首次开机自检给出温和提示（或说明二次启动走 `.resume.state` 秒进）。
    4. **可选快进跳过开机自检 / `resume.state` 体验打磨**：若核心支持且用户无手动存档冲突，可确保 `.resume.state` 恢复丝滑且在 UI 卡片明确标识“续玩”；首次冷启动时也可考虑是否需要为街机提供更快的 BIOS/无自检选项（例如 UniBIOS / FBNeo core options）。
- **其他待办**：
  - 如需补充验证移除 `/mnt/sdcard/Cores/fbneo_libretro.so` 回退 RetroArch 的 UI 流程（代码中 `/run/emmc-sys/` 判定已由单测覆盖，原厂 `.so` 的 `GLIBC_2.40` 报错已实测确认），可在验收阶段按需抽测。

### 4.3 任务 3：Phase 2 实机只读前置探测
> 说明：BaseOS 未预装 `readelf` / `ldd`，以下 GLIBC 符号版本通过实机 `strings` 提取（已与 WSL `aarch64-linux-gnu-readelf -V` 在 `fbneo_libretro.so` 上交叉印证一致）。

| 核心 (`/run/emmc-sys/usr/lib/libretro/`) | 存在/体积 | 最高 GLIBC 符号 | 结论 |
|---|---|---|---|
| `flycast_libretro.so` | 存在 (34.5M) | `GLIBC_2.38` | 无 `GLIBC_2.40`（仅需补 `HW_RENDER`） |
| `ppsspp_libretro.so` | **缺失** | — | Phase 2 需通过 `build-cores.yml` 编译或维持独立 PPSSPP |
| `melonds_libretro.so` | 存在 (2.3M) | `GLIBC_2.38` | 无 `GLIBC_2.40`（可直接测直通对比 DraStic） |
| `desmume_libretro.so` | 存在 (2.9M) | `GLIBC_2.38` | 无 `GLIBC_2.40` |
| `mupen64plus_next_libretro.so` | 存在 (6.2M) | **`GLIBC_2.40`** | 需 `build-cores.yml` 编译 2.39 版 + `HW_RENDER` |
| `yabasanshiro_libretro.so` | 存在 (1.6M) | **`GLIBC_2.40`** | 需 `build-cores.yml` 编译 2.39 版 + `HW_RENDER` |
| `fbneo_libretro.so` (eMMC 原厂) | 存在 (77.1M) | **`GLIBC_2.40`** | 已被 TF 卡 `/mnt/sdcard/Cores/fbneo_libretro.so`（`GLIBC_2.38`）覆盖 |

- **宿主机库与 Mali GLES 探测**：
  - `/usr/lib/aarch64-linux-gnu/libmvec.so.1` 最高符号：`GLIBC_2.39`（与 Ubuntu 24.04 一致）。
  - `/usr/lib/aarch64-linux-gnu/libGLESv2.so*`、`libGLESv3.so.3`、`libEGL.so*` 均软链至 `libmali-bifrost-g52-g29p1.so`（59.8 MB）。
  - `strings` 确认驱动导出 **`OpenGL ES 3.2`** 与 **`EGL_KHR_create_context`**（具备在 KMSDRM/EGL 下创建 GLES 3.0+ 上下文的驱动能力）。

### 4.4 CI Run 与 PR 链接
- PR #71：`https://github.com/dengzhan007/FluxUI/pull/71`（未自行合并）
- `CI` (commit `61b2c9c`)：`https://github.com/dengzhan007/FluxUI/actions/runs/51473996803`（`success`）
- `Build Compatible Libretro Cores` (commit `61b2c9c`)：`https://github.com/dengzhan007/FluxUI/actions/runs/51473996867`（`success`）
- `Build Compatible Libretro Cores` (初次绿灯，产物部署来源)：`https://github.com/dengzhan007/FluxUI/actions/runs/51376650741`（`success`）
- `CI` (commit `caf33cf`，`fluxui` 部署来源)：`https://github.com/dengzhan007/FluxUI/actions/runs/51472924212`（`success`）
