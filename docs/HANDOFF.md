# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Antigravity` (Complete the 3-item **视觉与仪式感打磨包** on `feat/wifi-fan-icon` / PR #68, run CI & real-device visual/60 FPS verification, then hand back to `Gemini-Web`)
- **Branch**: `feat/wifi-fan-icon` (PR #68, based on `main` @ `06546f3b`)
- **Safety Boundary**: **Strictly no writes to internal eMMC (`/dev/mmcblk0`). Never push directly to `main`; never merge PR without explicit user approval.**

## 已由 `Gemini-Web` 完成的部分

- `crates/flux-app/src/ui/page_fx.rs`：已实现零堆分配、60 FPS 级分平台进/出游戏过渡渲染引擎及 3 个单测：
  - `LaunchTransitionStyle::{Crt, HandheldLcd}` + `LaunchTransitionStyle::for_platform_category(PlatformCategory)`（`Handheld` → `HandheldLcd`，其余家用机/街机/移植 → `Crt`）
  - `LaunchTransitionDir::{EnterGame, ExitGame}`
  - `launch_transition_duration_ms(AnimationSpeed)`（`Full => 300ms`, `Fast => 170ms`, `Off => 0ms`）
  - `render_launch_transition_frame(canvas, snapshot, style, dir, progress, accent)`：CRT 两段式（纵向压扁伴随荧光增亮 + 横向收束至中心光点熄灭）与掌机 LCD 柔和背光淡入淡出（带微弱边缘暗角）。

---

## 待 `Antigravity` 完成的 3 项接线与实现

### Task 1 — 将状态栏与设置菜单中的 4 处“手机信号柱”统一替换为标准扇形 Wi-Fi 图标（`crates/flux-app/src/ui/render.rs`）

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
               if dy < 0.0 {
                   let cone = ((-dy - dx.abs()) * 0.85 + 0.5).clamp(0.0, 1.0);
                   if cone > 0.0 {
                       for &r in &radii {
                           let arc_cov =
                               (half_thick + 0.55 - (dist - r).abs()).clamp(0.0, 1.0) * cone;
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
2. **替换全部 4 处旧竖条绘制**：
   - **`render_status_cluster`**（经典主题 & 设置菜单顶部栏右上角）：
     ```rust
     let wifi_col = if sys.wifi_up { accent } else { with_alpha(txt_subtle, 105) };
     draw_wifi_icon(canvas, rx - 11, 35, 1.0, wifi_col, sys.wifi_up);
     ```
   - **`render_layout_status_bar`**（声明式主题如 `cover-gallery` 右上角）：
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
   - **`draw_category_icon` (`SysCategory::Network`)**：`draw_wifi_icon(canvas, cx, cy + 8, 0.95, color, true);`
   - **`draw_item_icon` (`SysMenuItem::WifiManager | SysMenuItem::NetworkServices`)**：`draw_wifi_icon(canvas, cx, cy + 6, 0.72, color, true);`
3. **补充单测**：在 `render.rs` `#[cfg(test)] mod tests` 新增 `wifi_icon_renders_fan_arcs_connected_and_disconnected`。

### Task 2 — 分平台进/出游戏过渡动画接线（`crates/flux-app/src/ui/mod.rs`）

1. 复用已在 `page_fx.rs` 实现的 `LaunchTransitionStyle`、`LaunchTransitionDir`、`launch_transition_duration_ms`、`render_launch_transition_frame`（接线完成后可移除 `page_fx.rs` 中对应的 `#[allow(dead_code)]`）。
2. 在 `crates/flux-app/src/ui/mod.rs` 添加轻量 helper（如 `play_launch_transition`）：
   - 当 `launch_transition_duration_ms(state.user_prefs.animation_speed) == 0` 时直接返回（不阻塞）。
   - **进入游戏前（`EnterGame`）**：在释放 DRM / 启动模拟器子进程之前，抓取当前 `canvas.pixels` 作为 `snapshot`，根据当前平台 `platform.category` 计算 `LaunchTransitionStyle::for_platform_category(platform.category)`，以 `Instant::now()` 驱动循环渲染并 `present` 每一帧直至 `progress >= 1.0`（最后一帧落纯黑，再移交显示控制权给模拟器）。
   - **退出游戏返回 UI（`ExitGame`）**：在重新接管显示并完成第一帧 UI `render(...)` 后，以该帧 `canvas.pixels` 作为 `snapshot` 播放 `ExitGame`（从纯黑 CRT 展开 / LCD 背光渐亮至完整 UI）。
   - **开机 `FastResume`**：保持零额外阻塞，不播放 `EnterGame` 动画。

### Task 3 — 摇杆灯呼吸频率档位标注（`crates/flux-app/src/ui/render.rs`）

1. 基于 Pocket AIS UART1 LED MCU 实测标定周期（无独立速度字节，亮度档位直接决定呼吸周期）：
   - `1` → `"~1.3s"`
   - `2` → `"~2.5s"`
   - `3` → `"~4.3s"`
   - `4` → `"~5.7s"`
2. 在 `render.rs` 新增 helper `led_breath_period_label(brightness: u8) -> &'static str`（含单测），并更新 `sys_item_value_label` 中两处文案：
   - 当 `matches!(state.user_prefs.led_effect, LedEffect::Breath | LedEffect::RainbowBreath)` 时：
     - `SysMenuItem::LedControl`（开启态）显示：`format!("◀  开 · {} · 亮度 {}/4 (呼吸 {})  ▶", state.led_source_label(), bri, led_breath_period_label(bri))`
     - `SysMenuItem::LedEffect` 显示：`format!("◀  {} ({} · 随亮度调节)  ▶", state.user_prefs.led_effect.label(), led_breath_period_label(bri))`
   - 其它灯效（`Solid` / `Rainbow`）保持原有简洁文案不变。

## Verification Checklist (for `Antigravity`)

1. 推送至 `feat/wifi-fan-icon`，确认 GitHub Actions `Host Check & Test` 与 `Build Pocket AIS (aarch64)` 双绿且零 Rust 警告。
2. 部署至 Pocket AIS 实机验证：
   - **Wi-Fi 图标**：`cover-gallery`、`editorial-dark`、系统设置顶部栏、设置「网络」分类与「Wi-Fi / 网络服务」项均显示清晰扇形 Wi-Fi（联网高亮、断网灰暗带斜杠）。
   - **分平台过渡**：进入/退出 GBA/PSP（`Handheld`）显示流畅 LCD 背光渐暗/渐亮；进入/退出 FC/SFC/PS1/街机显示 CRT 纵向收束 + 中心光点熄灭/展开；切换 `AnimationSpeed::Off` 后零延迟跳过。
   - **摇杆灯呼吸周期**：设置中切到「硬件呼吸」或「彩虹呼吸」时，`LedControl` 与 `LedEffect` 随亮度 `1..4` 实时显示 `~1.3s / ~2.5s / ~4.3s / ~5.7s`。
3. 在下方追加验证报告并将 `Active Owner` 交回 `Gemini-Web`。
