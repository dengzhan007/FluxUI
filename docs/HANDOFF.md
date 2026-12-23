# Antigravity Handoff — 外置模拟器平台补齐直通方案（Phase 1：FBNeo 5 大街机平台直通）

> **Branch**: `feat/direct-arcade-fbneo-phase1` → `main`  
> **Active Owner**: `Antigravity`  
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
