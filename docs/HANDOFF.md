# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Antigravity` (Implement Wi-Fi fan icon replacement on `feat/batch-cores-vertical-gallery-emmc-hook` / PR #67, run CI & real-device visual verification, then hand back to `Gemini-Web`)
- **Branch**: `feat/batch-cores-vertical-gallery-emmc-hook` (PR #67, based on `v1.0-multifrontend-baseline` / `43830570`)
- **Safety Boundary**: **Strictly no silent writes to internal eMMC (`/dev/mmcblk0`). `baseos-emmc-roms-hook install` may ONLY run upon explicit user confirmation (`A` button in modal or explicit click in Web UI). Never push directly to `main`; never merge PR without explicit user approval.**

## Next Task for `Antigravity` — 将右上角“手机信号柱”替换为标准扇形 Wi-Fi 图标

### 原因确认
当前右上角状态栏的 3 根递增竖条（`render_status_cluster` 与 `render_layout_status_bar`）实际上就是 **`sys.wifi_up`（Wi-Fi 状态指示）**，只是之前用竖条画法导致视觉上像手机蜂窝信号格；同时设置菜单中的 `SysCategory::Network` 与 `SysMenuItem::WifiManager | SysMenuItem::NetworkServices` 也沿用了同样的 3 根竖条。

### 精准改动清单（`crates/flux-app/src/ui/render.rs`）

1. **新增抗锯齿扇形 Wi-Fi 矢量绘制函数 `draw_wifi_icon`**（零堆分配、`<0.01ms`）：
   ```rust
   /// Crisp anti-aliased fan-shaped Wi-Fi icon (bottom dot + 3 concentric 90° upward arcs).
   /// `cx` is horizontal center; `bottom_y` is the baseline near the bottom of the dot.
   /// When `connected == false`, draws a subtle diagonal slash across the muted fan.
   fn draw_wifi_icon(
       canvas: &mut Canvas,
       cx: i32,
       bottom_y: i32,
       scale: f32,
       color: u32,
       connected: bool,
   ) {
       let base_a = ((color >> 24) & 0xFF) as f32;
       if base_a <= 0.5 || scale <= 0.1 {
           return;
       }
       let rgb = color & 0x00FF_FFFF;
       let dot_cy = bottom_y - (2.0 * scale).round() as i32;
       let dot_r = (1.9 * scale).max(1.2);
       let radii = [5.4 * scale, 9.2 * scale, 13.0 * scale];
       let half_thick = (1.05 * scale).max(0.85);
       let max_r = (radii[2] + half_thick + 2.0).ceil() as i32;

       let x0 = (cx - max_r).max(0);
       let x1 = (cx + max_r).min(SCREEN_W as i32 - 1);
       let y0 = (dot_cy - max_r).max(0);
       let y1 = (dot_cy + (dot_r + 1.5).ceil() as i32).min(SCREEN_H as i32 - 1);

       for py in y0..=y1 {
           let dy = (py - dot_cy) as f32;
           let row = py as usize * SCREEN_W;
           for px in x0..=x1 {
               let dx = (px - cx) as f32;
               let dist = (dx * dx + dy * dy).sqrt();
               let mut cov = (dot_r + 0.5 - dist).clamp(0.0, 1.0);
               // Upward 90° cone (|dx| <= -dy) with soft angular edge
               if dy < 0.0 {
                   let cone = ((-dy - dx.abs()) * 0.85 + 0.5).clamp(0.0, 1.0);
                   if cone > 0.0 {
                       for &r in &radii {
                           let arc_cov = (half_thick + 0.55 - (dist - r).abs()).clamp(0.0, 1.0) * cone;
                           if arc_cov > cov {
                               cov = arc_cov;
                           }
                       }
                   }
               }
               if cov > 0.01 {
                   let a = (base_a * cov).round().clamp(0.0, 255.0) as u32;
                   if a > 0 {
                       let src = (a << 24) | rgb;
                       canvas.pixels[row + px as usize] =
                           blend_pixel(canvas.pixels[row + px as usize], src);
                   }
               }
           }
       }

       if !connected {
           // Subtle diagonal slash from top-left to bottom-right indicating disconnected Wi-Fi
           let s_r = (8.0 * scale).round() as i32;
           let mid_y = dot_cy - (6.0 * scale).round() as i32;
           for i in -s_r..=s_r {
               let sx = cx + i;
               let sy = mid_y + i;
               for oy in 0..=1 {
                   let py = sy + oy;
                   if sx >= 0 && sx < SCREEN_W as i32 && py >= 0 && py < SCREEN_H as i32 {
                       let idx = py as usize * SCREEN_W + sx as usize;
                       canvas.pixels[idx] = blend_pixel(canvas.pixels[idx], with_alpha(rgb, 185));
                   }
               }
           }
       }
   }
   ```
2. **替换 4 处旧竖条调用**：
   - **`render_status_cluster`**（经典主题 & 设置菜单顶部栏）：
     替换原 3 行 `canvas.fill_round_rect(rx - 15/10/5, ...)` 为：
     ```rust
     let wifi_col = if sys.wifi_up { accent } else { with_alpha(txt_subtle, 105) };
     draw_wifi_icon(canvas, rx - 11, 35, 1.0, wifi_col, sys.wifi_up);
     ```
   - **`render_layout_status_bar`**（声明式主题如 `cover-gallery`）：
     替换原 `if rx - 15 >= x { ... }` 为：
     ```rust
     if rx - 22 >= x {
         let wifi_col = if sys.wifi_up {
             pal.accent
         } else {
             with_alpha(pal.txt_subtle, 105)
         };
         draw_wifi_icon(canvas, rx - 11, cy + 8, 1.0, wifi_col, sys.wifi_up);
     }
     ```
   - **`draw_category_icon` (`SysCategory::Network`)**：
     替换 3 根竖条为 `draw_wifi_icon(canvas, cx, cy + 8, 0.95, color, true);`。
   - **`draw_item_icon` (`SysMenuItem::WifiManager | SysMenuItem::NetworkServices`)**：
     替换 3 根竖条为 `draw_wifi_icon(canvas, cx, cy + 6, 0.72, color, true);`。
3. **补充单测**：
   - 在 `render.rs` `#[cfg(test)] mod tests` 中新增 `wifi_icon_renders_fan_arcs_connected_and_disconnected`，验证 `connected = true` 与 `connected = false` 均在预期边界内绘制且无越界 panic。

### 验收清单（`Antigravity`）
1. 推送至 `feat/batch-cores-vertical-gallery-emmc-hook`，确认 GitHub Actions `Host Check & Test` 与 `Build Pocket AIS (aarch64)` 双绿且零警告。
2. 部署至 Pocket AIS，确认在 `cover-gallery`、`editorial-dark` 及系统设置菜单右上角均显示清晰的**扇形 Wi-Fi 图标**（联网时强调色、断网时灰暗带斜杠），且设置菜单「网络」分类及 Wi-Fi 项左侧图标同步为扇形 Wi-Fi 图标。
3. 在下方追加简短验证结果，将 `Active Owner` 交回 `Gemini-Web`。

---

## Step 2 Implementation & Real-Device Verification Report (`Antigravity`, **PASS**)

- **Commit / CI / Deploy**:
  - Commit `76d0e9c` on `feat/batch-cores-vertical-gallery-emmc-hook` (PR #67):
    - **Feature 2a**: `crates/flux-web/src/lib.rs` (`POST /api/cores/upload`, 256 MiB limit, raw/multipart, `sanitize_plain_filename`, `*_libretro.so` ELF + `EM_AARCH64` check, atomic `.tmp.<pid>.<nanos>` → `rename` into `modzip::default_user_cores_dir()`, `.zip` delegation to `modzip::install_zip_package`, `/api/cores` discovers `default_user_cores_dir()`, unit test `cores_batch_upload_validation_and_atomic_write`) + `crates/flux-web/src/assets/index.html` (`core-batch-drop` / `uploadCoresBatch` sequential queue with progress bar, per-file status badges, and auto-refresh of `/api/cores` & `/api/mods/installed`).
    - **Feature 2b**: `crates/flux-app/src/ui/state.rs` (`start_page_transition_with_axis`), `crates/flux-app/src/ui/mod.rs` (passes `TransitionAxis::Vertical` on `cover-gallery` `Up`/`Down` platform switches, keeps `L1`/`R1` horizontal), `crates/flux-app/src/ui/render.rs` (applies `list_dy` to page-bound `Text`/`PlatformIcon`/`GameList`, `stage_dy` to `SpecPlate`/`MediaStage`, suppresses horizontal `render_page_sweep_rail` when `axis != Horizontal`).
    - **Feature 2c**: `crates/flux-app/src/ui/state.rs` (`EmmcHookStatus`, `EmmcHookModalState`, cached `emmc_hook_status`, `probe_emmc_hook_status`, `emmc_hook_pending_first_boot`, `run_emmc_hook_action`), `crates/flux-app/src/ui/menu.rs` (`SysMenuItem::EmmcRomsHook` under `SysCategory::System`), `crates/flux-app/src/ui/mod.rs` (first-boot prompt guarded by `!did_fast_resume`, modal handlers, `SysMenuItem::EmmcRomsHook` open, probes on `sys_menu.open_menu()`), `crates/flux-app/src/ui/render.rs` (icon, cached value label, `render_emmc_hook_modal` above `sys_menu`/`info_modal` and below `power_menu`), `crates/flux-web/src/ops.rs` (`GET`/`POST /api/ops/emmc-hook` + test).
  - **CI Run `51268244793`**: **双绿**（`Host Check & Test`: 1m5s, **256 passed / 0 failed / 零 Rust 警告**；`Build Pocket AIS (aarch64)`: 2m9s）。
  - 部署至 Pocket AIS `/mnt/sdcard/Frontends/fluxui/bin/fluxui` + `launch.sh`（SHA-256 `1b8d32c92628347d935488dd5e121f80b103c2d4d77f46067e71eb5464cd91ec`），冷启正常（`ARM / Mali-G52`, `GLES2 ready: 1024x768`, `evdev=3`, 零 panic/error/warning）。
- **Real-Device Verification Results**:
  1. **Web 批量上传核心（`http://192.168.10.154:8080`）— PASS**：2 个合法 `aarch64` 核心 `HTTP 200` 原子落盘并立即可见；非 ELF、x86_64、非法扩展名、路径穿越均 `HTTP 400` 拦截。
  2. **`cover-gallery` 垂直切平台动画（纯 `FLUXUI_BENCH_FPS=1`）— PASS**：垂直切平台 `total = 14.37–16.42ms` (~60.9–69.6 FPS 锁 60Hz)；水平轮播与分类切换 `14.22–16.40ms`；长标题跑马灯自动回落 `PowerSave`。
  3. **eMMC 原厂游戏库兼容脚本 UI & API（严格只读）— PASS**：`/usr/sbin/baseos-emmc-roms-hook status` 与 `GET /api/ops/emmc-hook` 准确返回 `installed`（未执行任何写操作）。
