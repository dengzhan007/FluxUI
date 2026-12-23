# Antigravity Handoff — PR #70 实机画面缺陷修复：MAME 显示异常 + PCE 黑屏（均有声音）

> **PR**: `dengzhan007/FluxUI#70` (`feat/core-mods-ss-direct-and-ui-polish`)  
> **Active Owner**: `Antigravity`  
> **安全红线**: 严禁静默写入内部 eMMC `/dev/mmcblk0`；只允许部署到 `/mnt/sdcard/Frontends/fluxui`；**不要自行合并 PR #70**。

---

## 1. 用户实机反馈

在 Pocket AIS 实机 UI 启动新开启直通的两个平台时，**两者均有声音，但画面异常**：
1. **MAME（`mame2003_plus_libretro.so`）**：画面显示不正常，有声音。
2. **PCE / PCECD（`beetle_pce_fast_libretro.so`）**：黑屏，有声音。

---

## 2. 根因分析与修复任务

### 任务 1：修复 MAME（`mame2003_plus`）竖屏/旋转与画面显示异常

**已确认的代码缺陷（`crates/flux-libretro/src/core.rs:473`）**：
```rust
RETRO_ENVIRONMENT_SET_ROTATION => {
    if data.is_null() {
        return false;
    }
    *(data as *const c_uint) == 0
}
```
- `ddonpach.zip`（怒首领蜂）等竖版街机游戏会通过 `RETRO_ENVIRONMENT_SET_ROTATION` 上报 `1`（逆时针 90°）或 `3`（逆时针 270°）。当前直接返回 `false` 且未旋转帧缓冲，导致画面横置或与核心上报的竖屏 `aspect_ratio`（3:4）错配挤压变形。
- **实现要求**：
  1. 在 `CallbackContext` 新增 `rotation: u32`（默认 `0`），在 `RETRO_ENVIRONMENT_SET_ROTATION` 中接受 `0..=3` 并保存后返回 `true`（在 `FLUXUI_LIBRETRO_LOG=1` 下打印 `rotation` 与 `av_info.geometry`）。
  2. 在 `crates/flux-libretro/src/video.rs` 新增旋转辅助函数（带单元测试），并在 `video_refresh_cb` 中按 `ctx.rotation` 旋转 `ARGB8888` 帧缓冲：
     - `0`：不旋转 `(w, h)`
     - `1`（90° CCW）：目标尺寸 `(h, w)`，`(x, y) -> (y, w - 1 - x)`
     - `2`（180°）：目标尺寸 `(w, h)`，`(x, y) -> (w - 1 - x, h - 1 - y)`
     - `3`（270° CCW / 90° CW）：目标尺寸 `(h, w)`，`(x, y) -> (h - 1 - y, x)`
  3. 实机检查 `mame2003_plus` 在 `ddonpach.zip` 上报的 `av_info.geometry.aspect_ratio` 是旋转前（`4:3`）还是旋转后（`3:4`）：若核心在 `SET_ROTATION` 为 `1|3` 时仍报旋转前 `> 1.0` 的宽高比（libretro 标准做法），则在 `aspect_ratio()` 中于 `rotation % 2 == 1` 时取倒数 `1.0 / ar`（同步核对 `fbalpha2012` / 竖屏游戏表现）。
  4. 同步检查实机 `MAME` 是否有其他异常（如 `pitch`、`pixel_format`、帧尺寸突变或黑框遮罩）；截取 `ddonpach.zip` 实际帧 PNG 确认画面方向、比例、色彩完全正常。

---

### 任务 2：定位并修复 PCE / PCECD（`beetle_pce_fast`）实机黑屏（有声音）

**排查重点**（之前 `--smoke-core` 报 `REAL_OUTPUT` `256x243` `unique_colors=13`，但用户实机 UI 进游戏黑屏有声，必须先抓实机真相，切勿盲猜）：
1. **实机抓日志与导帧**：
   - 分别从实机 UI / `FLUXUI_LIBRETRO_LOG=1` 启动 `PCE`（`Soldier Blade (USA).pce` 及卡上其他 PCE ROM）与 `PCECD`（`Akumajou Dracula X Chi no Rondo CN.cue`），抓取完整 stderr：
     - 检查 `FluxUI libretro: first frame ...`（`w`, `h`, `pitch`, `fmt`）、`aspect_ratio`、`SET_PIXEL_FORMAT`、`SET_GEOMETRY`、`SET_SYSTEM_AV_INFO`。
     - 检查是否有 `FluxUI render thread draw_game_frame error`、GLES2 FBO 错误、或 `bezel` 遮罩异常（检查 `/mnt/sdcard/Bezels/` 下是否有无透明洞的 `pce.png` / `pcecd.png`）。
   - 将 `--smoke-core` 在第 60 / 180 / 360 帧的 `core.frame_pixels()` 实际导出为 PNG 并检查像素值（确认到底是核心本身输出黑屏/极暗像素/错位 `pixel_format`，还是 `run_ingame_loop` + `gles2.rs` 渲染管线在 PCE 上出了问题）。
2. **重点核查项**：
   - `beetle_pce_fast` 动态切换分辨率（`256px` / `341px` / `512px`）或 `SET_PIXEL_FORMAT` 时机（是否在 `retro_run` 首帧之后才切换 `RGB565`/`XRGB8888`，或者是否依赖某个 `GET_VARIABLE` 默认项）。
   - 若 `beetle_pce_fast` 实机直通存在难以短期根治的渲染问题，同步实机对比 `beetle_pce_libretro.so` 在真实 UI 中的表现；若能直接修通 `beetle_pce_fast` 则优先修通，若仅 `beetle_pce` 画面完全正常则切换，若两者均有底层障碍则先回退 denylist 并报告根因，**绝不留黑屏给用户**。

---

## 3. 验收与回传要求

1. 补齐对应单元测试（含 `SET_ROTATION` 0/1/2/3 像素映射与 PCE 修复回归测试）。
2. 推送至 `feat/core-mods-ss-direct-and-ui-polish`，确认 GitHub Actions CI **全绿、0 warnings**。
3. 部署最新 `aarch64` 构建包至 `/mnt/sdcard/Frontends/fluxui`（**零写入 `/dev/mmcblk0`**），在 Pocket AIS 实机确认 **PCE、PCECD、MAME** 画面与声音均正常。
4. 在本文件末尾回写：PCE 黑屏真实根因、MAME 旋转/显示修复详情、实机帧/截图校验结果、CI Run 链接（**不要自行合并 PR #70**）。
