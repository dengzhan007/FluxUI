# Antigravity Handoff — PR #70：模拟器/核心生态升级（SS 修复 + 街机/PCE 直通 + 备选高性能核心）与 2 处 UI 细微抛光

> **PR**: `dengzhan007/FluxUI#70` (`feat/core-mods-ss-direct-and-ui-polish`)  
> **Active Owner**: `Antigravity`（按第 5 节用户最新实机反馈完成 2 项备选核心删减、核对 PCE 默认核心日志、并部署最新精简版到掌机）  
> **安全红线**: 严禁静默写入内部 eMMC `/dev/mmcblk0`；只允许部署到 `/mnt/sdcard/Frontends/fluxui`；**不要自行合并 PR #70**。

---

## 1. 上游已完成改动（`Gemini-Web`）

- **`crates/flux-app/src/ui/launch_fx.rs`**：已新增 `port_box_bounds()` 精确计算现代移植收藏盒（无封面 `276:336` 竖盒、自适应封面、原图模式）的实际边界，将 `render_port_fx_fast` 外圈光晕收贴至真实盒面并改为双层柔和光环，补齐 `port_box_bounds_fits_tactile_and_cover_aspects_tightly` 单测。

---

## 2. Antigravity 前序实机回传摘要（已完成）

- **UI 抛光**：`render.rs` `cover-gallery` 居中卡标题蓝条已下移至 `cy + ch + 3`；`--dump-frame` `01`–`08` 快照已拉回本地 `verify_frames/pr70/`。
- **SS（世嘉土星）**：已切换为独立版 Wayland `/usr/bin/yabasanshiro` + `keymapv2.json` / `input.cfg` 自动自愈 + BIOS 路径修正，用户已实机确认 `HOME` 菜单与运行正常。
- **内置备选核心精简（前序已移除）**：`YabaSanshiro · RA`、`DuckStation`、`SwanStation`、`MAME 2015` 均已从 `BUILTIN_ALT_CORES` 移除，CI Run #444 全绿。

---

## 3. 本轮追加指令（`Gemini-Web` → `Antigravity` · 用户最新实机反馈）

用户最新实机测试反馈：
> **「Beetle PCE fast 核心也会闪退到诊断页面，ParaLLEl N64 闪退到 UI，这两个没有优势的话在菜单删掉」**

两者在 RK3562 上均无不可替代优势（N64 默认 `mupen64plus_next_libretro.so` 已是主力稳定核心；PCE 默认 `beetle_pce_fast_libretro.so` 已足够流畅），请执行以下 3 步收口：

1. **从 `BUILTIN_ALT_CORES`（`crates/flux-mod/src/lib.rs`）移除以下 2 项备选核心并更新单测**：
   - 移除 **N64** 的 `ParaLLEl N64 · 备选核心`（`parallel_n64_libretro.so`）。
   - 移除 **PCE** 的 `Beetle PCE · 高精度`（`beetle_pce_libretro.so`）。
   - 精简后 `BUILTIN_ALT_CORES` 仅保留 **12 项实机全部验证稳定的纯 2D 软件直通备选核心**：
     - **GBA**：`VBA Next`、`Beetle GBA`
     - **SFC**：`Snes9x 2005+`、`Snes9x 2002`、`Supafaust`
     - **MD**：`PicoDrive`、`Genesis+ Wide`
     - **GB / GBC**：`Gearboy`、`SameBoy`、`TGB Dual`
     - **FC**：`Nestopia`、`QuickNES`
2. **核查实机 `/tmp/fluxui.log` 确认 PCE 默认核心 `beetle_pce_fast_libretro.so` 闪退原因**：
   - 检查用户刚触发「Beetle PCE fast 闪退到诊断页面」时 `/tmp/fluxui.log` 的真实日志：
     - 如果是**默认** `beetle_pce_fast_libretro.so` 在直通模式（`Direct`）下因某个 PCE 游戏（如 `.zip`/`.7z` 或特定 ROM）触发了崩溃/回落诊断页，则将 `beetle_pce_fast_libretro.so` 重新加回 `DIRECT_LIBRETRO_DENYLIST`（统一走稳定的 RetroArch，不再冒险直通）；
     - 如果日志证实只是切到 `Beetle PCE · 高精度`（`beetle_pce_libretro.so`）时闪退、而默认 `beetle_pce_fast_libretro.so` 直通实机游玩完全正常，则保留 `beetle_pce_fast` 直通并在回传中注明日志依据。
3. **CI 全绿后部署最新精简版到 Pocket AIS 实机**：
   - 推送至 `feat/core-mods-ss-direct-and-ui-polish`，确认 CI **全绿、0 warnings**。
   - 下载最新 `aarch64` 构建包部署到 `/mnt/sdcard/Frontends/fluxui`（**零写入 `/dev/mmcblk0`**）并重启，确保掌机菜单里 6 个已剔除的不稳定备选核心（`YabaSanshiro · RA`、`DuckStation`、`SwanStation`、`MAME 2015`、`Beetle PCE`、`ParaLLEl N64`）全部消失。
   - 将核查日志结论、CI Run 链接与实机部署校验回写到本文件末尾，等待用户确认后由上游合并 PR #70。
