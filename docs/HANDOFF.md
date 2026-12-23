# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Antigravity` (Implement fan-shaped Wi-Fi icon replacement on `feat/wifi-fan-icon`, run CI & real-device visual verification, then hand back to `Gemini-Web`)
- **Branch**: `feat/wifi-fan-icon` (based on `main` @ `06546f3b`, post-PR #67)
- **Safety Boundary**: **Strictly no writes to internal eMMC (`/dev/mmcblk0`). Never push directly to `main`; never merge PR without explicit user approval.**

## Task — 将状态栏与设置菜单中的“手机信号柱”统一替换为标准扇形 Wi-Fi 图标

### 背景
右上角状态栏的 3 根递增竖条实际为 `sys.wifi_up`（Wi-Fi 状态指示），设置菜单中一级分类「网络」（`SysCategory::Network`）与二级项「Wi-Fi / 网络服务」（`SysMenuItem::WifiManager | SysMenuItem::NetworkServices`）也沿用了同样的 3 根竖条，视觉上容易误认为手机蜂窝信号格。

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
           // Subtle diagonal slash indicating disconnected Wi-Fi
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
   - **`draw_category_icon` (`SysCategory::Network`)**：
     替换为 `draw_wifi_icon(canvas, cx, cy + 8, 0.95, color, true);`。
   - **`draw_item_icon` (`SysMenuItem::WifiManager | SysMenuItem::NetworkServices`)**：
     替换为 `draw_wifi_icon(canvas, cx, cy + 6, 0.72, color, true);`。
3. **补充单测**：
   - 在 `crates/flux-app/src/ui/render.rs` `#[cfg(test)] mod tests` 新增 `wifi_icon_renders_fan_arcs_connected_and_disconnected`，校验联网/断网两种状态均正常渲染且无越界。

## Verification Checklist (for `Antigravity`)

1. 推送至 `feat/wifi-fan-icon`，确认 GitHub Actions `Host Check & Test` 与 `Build Pocket AIS (aarch64)` 双绿且零 Rust 警告。
2. 部署至 Pocket AIS，确认在 `cover-gallery`、`editorial-dark`、系统设置顶部栏、设置一级「网络」分类与二级「Wi-Fi / 网络服务」项均显示清晰的扇形 Wi-Fi 图标（联网高亮、断网灰暗带斜杠）。
3. 在下方追加验证报告并将 `Active Owner` 交回 `Gemini-Web`。
