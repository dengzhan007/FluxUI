# Antigravity Handoff — Phase 2a：libretro `HW_RENDER`（EGL/GLES 3/2）底座与 `flycast` 直通

> **Branch**: `feat/direct-hw-render-phase2` → `main`  
> **Active Owner**: `Antigravity`  
> **前置已完成**: PR #71（Phase 1 FBNeo 5 大街机直通，`1d0da3f`）与 PR #72（加载提速 + 暗场并行预热，`4f8178a`）均已合并至 `main`。  
> **安全红线**: 严禁静默写入内部 eMMC `/dev/mmcblk0`；只允许部署到 `/mnt/sdcard/Frontends/fluxui` 与 `/mnt/sdcard/Cores`；**不要自行合并 PR**。

---

## 1. Phase 2a 目标与硬件探测基线

已通过真机探测确认：
- **GPU 驱动**：`/usr/lib/aarch64-linux-gnu/libmali-bifrost-g52-g29p1.so`（59.8 MB，由 `libGLESv2.so*` / `libGLESv3.so.3` / `libEGL.so*` 软链指向）完整导出 **`OpenGL ES 3.2`** 与 **`EGL_KHR_create_context`**。
- **零重编首个目标核心**：eMMC `/run/emmc-sys/usr/lib/libretro/flycast_libretro.so`（34.5 MB）仅依赖 **`GLIBC_2.38`**，在当前 BaseOS（GLIBC 2.39）下可直接 `dlopen`，唯一阻塞就是宿主缺少 `RETRO_ENVIRONMENT_SET_HW_RENDER (14)`。
- **Phase 2a 聚焦范围**：完成 `flux-libretro` + `flux-app` 的 `HW_RENDER`（GLES 3.0 优先 / GLES 2.0 回退）渲染底座，并优先跑通 **`flycast_libretro.so`（`dc` / `naomi`）实机直通**；`GLIBC_2.40` 核心（`mupen64plus_next` / `yabasanshiro`）与 `ppsspp` 留在 Phase 2b 通过 `build-cores.yml` 补齐。

---

## 2. 已由 `Gemini-Web` 完成的前置提交

- `crates/flux-libretro/src/ffi.rs`：
  - 新增 `RETRO_HW_FRAME_BUFFER_VALID`（`(-1isize) as *const c_void`）、`RETRO_HW_CONTEXT_*`（`NONE=0` .. `D3D9=10`）、`RETRO_ENVIRONMENT_SET_HW_SHARED_CONTEXT`。
  - 新增 `RetroHwContextResetFn` / `RetroHwGetCurrentFramebufferFn` / `RetroHwGetProcAddressFn` 回调类型、`#[repr(C)] pub struct RetroHwRenderCallback`（完整 `libretro.h` 字段顺序 + `Default`）及 ABI 单元测试。

---

## 3. `Antigravity` 执行任务清单

### 任务 1：`SdlVideo` GLES 3.0 优先 + GLES 2.0 回退与 `get_proc_address`（`crates/flux-app/src/sdl2/mod.rs`）
1. `SdlVideo::open()` 创建 SDL GL 上下文时，优先请求 `SDL_GL_CONTEXT_PROFILE_ES` **`3.0`**，若创建失败则自动回退 **`2.0`**；记录 `active_gles_major: u32` 并在启动日志打印实际 `GL_VERSION`。
2. 暴露 `pub fn gl_get_proc_address(sym: *const c_char) -> *const c_void`（透传 `SDL_GL_GetProcAddress`）与 `pub fn active_gles_major(&self) -> u32`。
3. 确认既有 `Gles2Pipeline` 着色器（ESSL 1.00）在 GLES 3.0 上下文中无编译/绘制回归，现有 2D 核心与菜单渲染完全不变。

### 任务 2：`flux-libretro` `HW_RENDER` 回调与 offscreen FBO 管理（`crates/flux-libretro/src/core.rs`）
1. **宿主能力注入**：支持在加载核心前向 `LibretroCore` 传入宿主 `HwRenderHost` 能力（`active_gles_major: u32` 与 `get_proc_address` 函数指针；无 GL 宿主或 `--smoke-core` 无上下文时保持 `None`，安全拒绝 `SET_HW_RENDER`）。
2. **Environment 命令处理**：
   - `RETRO_ENVIRONMENT_GET_PREFERRED_HW_RENDER (56)`：有 GL 宿主时写入 `RETRO_HW_CONTEXT_OPENGLES3`（`active_gles_major >= 3`）或 `RETRO_HW_CONTEXT_OPENGLES2`，返回 `true`。
   - `RETRO_ENVIRONMENT_SET_HW_RENDER (14)`：校验 `context_type` 为 `OPENGLES3` / `OPENGLES2` / `OPENGLES_VERSION`（`version_major <= active_gles_major`），保存核心的 `context_reset`、`context_destroy`、`depth`、`stencil`、`bottom_left_origin`，向核心结构体回填宿主的 `get_current_framebuffer` 与 `get_proc_address`，返回 `true`。
   - `RETRO_ENVIRONMENT_SET_HW_SHARED_CONTEXT (44 | EXPERIMENTAL)`：显式返回 `false`（声明非共享上下文模式，避免核心误判）。
3. **Offscreen FBO 生命周期（主线程执行）**：
   - 在 `retro_load_game()` 成功后、首次 `retro_run()` 前，按 `av_info.geometry.max_width × max_height`（至少保底 `640×480`）分配 GL FBO（`GL_RGBA` color texture + 按需 `depth`/`stencil` renderbuffer，ES3 优先 `GL_DEPTH24_STENCIL8`），随后调用 `context_reset()`。
   - 若核心通过 `SET_GEOMETRY` / `SET_SYSTEM_AV_INFO` 扩大分辨率超出当前 FBO 尺寸，在主线程重建 FBO；`get_current_framebuffer()` 始终返回当前 FBO ID。
   - 核心卸载 / `Drop` 前，在主线程调用 `context_destroy()` 并释放 FBO / color texture / RBO。
4. **`video_refresh` 识别 `RETRO_HW_FRAME_BUFFER_VALID`**：
   - 当 `data == RETRO_HW_FRAME_BUFFER_VALID` 时，不执行 CPU 像素拷贝，记录本帧 `(width, height)` 并标记 `hw_frame_ready = true`，暴露 `hw_render_frame() -> Option<HwFrameInfo { tex_id, fbo_w, fbo_h, frame_w, frame_h, bottom_left_origin }>`。

### 任务 3：`Gles2Pipeline` 外部 FBO 纹理直出与 GL 状态隔离（`crates/flux-app/src/sdl2/gles2.rs` + `mod.rs`）
1. 在 `Gles2Pipeline` 中新增直接渲染外部 `GLuint` 纹理的方法（复用现有画面比例、双线性/锐利过滤与 CRT 滤镜管线），支持：
   - `bottom_left_origin` 导致的 Y 轴翻转；
   - 按 `(frame_w / fbo_w, frame_h / fbo_h)` 采样有效子区域（避免 FBO 边缘未用区域露边）。
2. **关键防坑 — GL 状态隔离**：`flycast` 在 `retro_run()` 内会改动大量 GL 状态（bound FBO、VAO/VBO、active texture、program、viewport、scissor、depth/stencil/cull/blend/colorMask）。在 `retro_run()` 之后、宿主绘制画面与菜单覆盖层之前，必须显式恢复安全基线：
   - `glBindFramebuffer(GL_FRAMEBUFFER, 0)`
   - `glDisable(GL_DEPTH_TEST)` / `glDisable(GL_STENCIL_TEST)` / `glDisable(GL_CULL_FACE)` / `glDisable(GL_SCISSOR_TEST)`
   - `glColorMask(GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE)`、`glActiveTexture(GL_TEXTURE0)`
   - 若为 GLES 3.0 上下文且拿到 `glBindVertexArray`，执行 `glBindVertexArray(0)` 防止核心 VAO 污染宿主顶点属性。
3. **主线程同步呈像**：`core.is_hw_render()` 时跳过 `AsyncGamePresenter` 后台呈像线程（EGL 上下文归属主线程），直接在主线程完成 FBO 纹理合成 + UI/菜单绘制 + `SDL_GL_SwapWindow`。

### 任务 4：`flycast_libretro.so` 主线程加载与平台直通接入（`crates/flux-app/src/ui/mod.rs`、`ingame.rs`、core 路由）
1. `core_requires_main_thread_load(core_name)` 对 `flycast_libretro.so`（及后续 `mupen64plus_next` / `yabasanshiro` / `ppsspp`）返回 `true`，确保 `retro_load_game()` 与 `context_reset()` 均在主线程执行，自动避开后台加载线程与后台预热线程。
2. 放行 `dc`（及 `naomi`，如存在）的 `flycast_libretro.so` 直通映射，确认 `RETRO_ENVIRONMENT_GET_SYSTEM_DIRECTORY` 正确返回 `/mnt/sdcard/BIOS`（含 `dc/dc_boot.bin` / `dc/dc_flash.bin`）。
3. 核查 `HOME` 暂停菜单、退出回主界面、快存/快读与 `.resume.state` 在 `HW_RENDER` 模式下的表现：暂停菜单背景可直接渲染当前 FBO 纹理（无需 `glReadPixels` 拖慢或破坏状态），退出游戏后确保 GL 状态完全还原，菜单无黑屏/错位。

---

## 4. 验收与实机测试要求

1. WSL `cargo test --workspace` 全绿、CI 全绿、**0 新增警告**。
2. 部署至 Pocket AIS `/mnt/sdcard/Frontends/fluxui`（**零写入 `/dev/mmcblk0`**）：
   - 验证启动日志显示 `OpenGL ES 3.x` 上下文初始化成功；
   - 回归验证 1 款 2D 软件核心（如 `mslug3.zip` 或 `GBA`）无画面/音频/性能回归；
   - 实机验证 Dreamcast（`dc`）游戏通过 `flycast_libretro.so` 直通启动、画面方向正确（无倒置/裁切）、音频流畅、`HOME` 暂停菜单与退出回主界面均无异常（若当前 TF 卡无 DC ROM，请在报告中说明实际测试的 ROM/BIOS 情况）。
3. 在本文件末尾追加回写 **Section 6 Execution Report** 与 CI Run 链接（**不要自行合并 PR**）。

---

## 5. 项目全局待办对齐（供双端上下文参考）

1. **当前 PR（Phase 2a `feat/direct-hw-render-phase2`）**：`flux-libretro` `HW_RENDER`（EGL/GLES 3/2）底座 + `flycast_libretro.so`（`dc`/`naomi`）实机直通。
2. **外置模拟器平台直通 Phase 2b & 3**：
   - Phase 2b：通过 `build-cores.yml` 构建 GLIBC 2.39 版 `mupen64plus_next` / `yabasanshiro`（及评估 `ppsspp_libretro.so` vs 独立 PPSSPP），复用本 PR 的 `HW_RENDER` 底座逐个验收。
   - Phase 3：`nds` 实机对比 `melonds_libretro.so`（已验证 `GLIBC_2.38` 免重编）与独立 DraStic。
3. **TATE / 竖屏游戏支持**：设置增加「逆时针旋转 90° 画面」+ 独立按键映射 + 开启竖屏旋转的游戏/平台开屏与退屏动画同步旋转。
4. **街机投币动效重做**：重做 `launch_fx.rs` 街机启动投币动画。
5. **BIOS 管理、异常提示与开机动画**：缺失/异常 BIOS 弹窗提示 + Web 页面 BIOS 上传入口 + 开始游戏前播放 BIOS 动画开关（支持挑选 TF 卡内已有带动画的 BIOS 文件）。
6. **Web 页面增加「游戏内关闭摇杆灯」功能**：在 Web 管理端灯光设置中新增开关，支持进入游戏后自动关闭摇杆 RGB 灯、退出回主界面后自动恢复，避免暗光游玩晃眼。
7. **FluxUI 细节打磨**：排查 `editorial-paper` 主题 `--dump-frame` 底部细条。
8. **BaseOS Track B & 单系统 `/opt/fluxui` 打包（BaseOS PR #31）**：
   - **借鉴上游 `pvaibhav/BaseOS` v1.7.2 优化项**：静态 C 语言 `baseos-init` 替代 Shell `rcS`；按启动访问顺序重排 `usr-lib.sqfs`（`mksquashfs -sort`）+ 预读；FAT/exFAT 严格按文件系统分流挂载（防误挂丢文件）+ exFAT 分配表预读 + 跳过无效 loop 调用；只读根分区预建挂载点 + TF 卡损坏/格式异常分级屏幕提示；评估 RK817 PMIC `PWRON_KEY` 寄存器短按电源键直接开机。
   - **UMS 存储模式评估与入口改造**：评估 UMS 是否影响开机耗时；若不影响，合包后去掉开机按住 HOME 插线进存储模式，改为电源菜单「USB 存储模式」入口，保留关机按住 HOME 插线进存储模式。
   - 霍尔扳机、开机提速（<1.5s）、S3 功耗、VRR、PanVK。
