//! Editorial Dark / Paper magazine renderer, status cluster, keycap bar, and platform grid.

use super::silhouettes::render_tactile_media;
use super::state::{AppState, CategoryTab, visible_window};
use super::sysinfo::SystemStatus;
use crate::canvas::{Canvas, DecodedImage, SCREEN_H, SCREEN_W, parse_hex_color, with_alpha};
use flux_core::MediaType;
use flux_mod::ThemeVariant;

pub fn render_frame(canvas: &mut Canvas, state: &mut AppState, sys: &SystemStatus) {
    let theme = state.theme().clone();
    let is_light = theme.variant == ThemeVariant::Light;

    let bg_top = parse_hex_color(&theme.bg_color, 0xFF0D_1016);
    let bg_bot = parse_hex_color(&theme.bg_bottom, 0xFF08_0A0E);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_muted = parse_hex_color(&theme.text_muted, 0xFF8B_96AC);
    // Higher-contrast secondary text: #9BA5B7 on Editorial Dark, #4B5563 on Editorial Paper
    let txt_subtle = if is_light {
        0xFF4B_5563
    } else if theme.id == "editorial-dark" {
        0xFF9B_A5B7
    } else {
        txt_muted
    };
    let badge_bg = parse_hex_color(&theme.badge_bg, 0xFF23_2A39);
    let badge_txt = parse_hex_color(&theme.badge_text, 0xFFDC_E4F2);
    let divider = parse_hex_color(&theme.divider_color, 0xFF26_2E3F);
    let accent = parse_hex_color(state.active_platform_color().0, 0xFF38_BDF8);
    let hairline = with_alpha(
        if is_light { 0x0000_0000 } else { 0x00FF_FFFF },
        (theme.hairline_alpha.clamp(0.0, 1.0) * 255.0) as u8,
    );

    // 1. Clean gradient canvas + optional Mod background + subtle platform ambient glow
    canvas.clear_gradient(bg_top, bg_bot);
    if let Some(bg) = state.bg_image.as_ref() {
        canvas.draw_image_fit(bg, 0, 0, SCREEN_W as i32, SCREEN_H as i32);
    }
    canvas.draw_radial_glow(820, 180, 440, accent, theme.ambient_glow);
    canvas.draw_radial_glow(160, 680, 280, accent, theme.ambient_glow * 0.35);

    // 2. Top Editorial Bar (54px)
    if theme.show_category_bar || theme.show_status_bar {
        if theme.show_category_bar {
            canvas.fill_circle(42, 31, 6, accent);
            canvas.draw_text(58, 19, 20, txt_main, 84, "Flux");

            let mut tx = 140;
            for (idx, tab) in CategoryTab::ALL.iter().enumerate() {
                let active = idx == state.cat_idx;
                let label = tab.label();
                let lw = canvas.measure_text(18, label);
                canvas.draw_text(
                    tx,
                    20,
                    18,
                    if active { txt_main } else { txt_subtle },
                    lw + 12,
                    label,
                );
                if active {
                    canvas.fill_round_rect(tx, 46, lw.max(24), 3, 2, accent);
                }
                tx += lw + 26;
            }
        }

        if theme.show_status_bar {
            render_status_cluster(canvas, sys, txt_main, txt_subtle, accent);
        }

        canvas.fill_rect(36, 56, SCREEN_W as i32 - 72, 1, with_alpha(divider, 160));
    }

    // 3. Main Borderless Split Columns
    let ratio = theme.list_ratio.clamp(0.36, 0.58);
    let left_x = 36;
    let left_w = ((SCREEN_W as f32 - 104.0) * ratio) as i32;
    let right_x = left_x + left_w + 32;
    let right_w = SCREEN_W as i32 - right_x - 36;
    let content_y = 74;
    let content_h = 626;

    let filtered_count = state.filtered_libraries().len();
    if let Some(lib) = state.active_library().cloned() {
        canvas.draw_text_ellipsis(left_x, content_y, 30, txt_main, left_w - 86, &lib.platform.name);
        let idx_badge = format!("{:02} / {:02}", state.platform_idx + 1, filtered_count);
        let bw = canvas.measure_text(15, &idx_badge);
        canvas.draw_text(
            left_x + left_w - bw,
            content_y + 11,
            15,
            txt_subtle,
            bw + 8,
            &idx_badge,
        );

        let sub = format!("{} 款游戏", lib.games.len());
        canvas.draw_text(left_x, content_y + 38, 15, txt_subtle, left_w, &sub);
        canvas.fill_rect(left_x, content_y + 64, left_w, 1, with_alpha(divider, 130));

        let visible = theme.visible_rows.clamp(5, 11);
        let list_y = content_y + 78;
        let row_h = ((content_h - 86) / visible as i32).clamp(44, 62);
        let (start, end) = visible_window(lib.games.len(), state.game_idx, visible);

        if !lib.games.is_empty() {
            let pill_y = list_y + (state.cursor_y_anim * row_h as f32).round() as i32;
            let pill_h = row_h - 6;
            let pill_col = if is_light {
                with_alpha(card_bg, 248)
            } else {
                with_alpha(surface, 225)
            };
            if is_light {
                canvas.draw_drop_shadow(
                    left_x,
                    pill_y,
                    left_w,
                    pill_h,
                    theme.item_radius,
                    theme.shadow_strength * 0.65,
                );
            }
            canvas.fill_round_rect(left_x, pill_y, left_w, pill_h, theme.item_radius, pill_col);
            canvas.stroke_round_rect(left_x, pill_y, left_w, pill_h, theme.item_radius, hairline);
            canvas.fill_round_rect(left_x + 6, pill_y + 10, 4, pill_h - 20, 2, accent);
        }

        for (slot, idx) in (start..end).enumerate() {
            let game = &lib.games[idx];
            let selected = idx == state.game_idx;
            let ry = list_y + slot as i32 * row_h;
            let text_col = if selected { txt_main } else { txt_subtle };
            let mut label = game.title.clone();
            if game.disc_paths.len() > 1 {
                label = format!("{}  [{}CD]", label, game.disc_paths.len());
            }
            let font_sz = if selected { 20 } else { 18 };
            let ty = ry + (row_h - 6 - font_sz as i32) / 2;
            canvas.draw_text_ellipsis(left_x + 22, ty, font_sz, text_col, left_w - 34, &label);
        }

        if theme.show_media_stage {
            if let Some(game) = lib.games.get(state.game_idx).cloned() {
                let fade_dy = ((1.0 - state.cover_fade) * 14.0) as i32;
                let stage_x = right_x;
                let stage_y = content_y + 8 + fade_dy;
                let stage_w = right_w;
                let stage_h = 418;

                let cover_ptr = game
                    .cover_path
                    .as_ref()
                    .and_then(|p| state.get_cover(p))
                    .map(|img| img as *const DecodedImage);

                if let Some(ptr) = cover_ptr {
                    let img = unsafe { &*ptr };
                    let sw = (stage_w - 24) as f32 / img.width.max(1) as f32;
                    let sh = (stage_h - 20) as f32 / img.height.max(1) as f32;
                    let sc = sw.min(sh);
                    let dw = ((img.width as f32 * sc) as i32).max(1);
                    let dh = ((img.height as f32 * sc) as i32).max(1);
                    let ox = stage_x + (stage_w - dw) / 2;
                    let oy = stage_y + (stage_h - dh) / 2;
                    canvas.draw_drop_shadow(ox, oy, dw, dh, 10, theme.shadow_strength);
                    let (rx, ry, rw, rh) = canvas.draw_image_fit(
                        img,
                        stage_x + 12,
                        stage_y + 10,
                        stage_w - 24,
                        stage_h - 20,
                    );
                    canvas.stroke_round_rect(rx, ry, rw, rh, 2, hairline);
                } else {
                    render_tactile_media(
                        canvas,
                        &lib.platform,
                        &game.title,
                        accent,
                        card_bg,
                        surface,
                        txt_main,
                        txt_subtle,
                        hairline,
                        theme.shadow_strength,
                        is_light,
                        stage_x,
                        stage_y,
                        stage_w,
                        stage_h,
                    );
                }

                // Editorial metadata block below showcase
                let meta_y = content_y + 456;
                canvas.draw_text_ellipsis(right_x, meta_y, 26, txt_main, right_w, &game.title);
                canvas.fill_rect(right_x, meta_y + 42, right_w, 1, with_alpha(divider, 150));

                let media_tag = match lib.platform.media_type {
                    MediaType::Cart => "卡带",
                    MediaType::Disc => "光盘",
                    MediaType::Arcade => "街机",
                };
                let mut px = right_x;
                let pill_y = meta_y + 56;
                for tag in [
                    lib.platform.id.to_uppercase(),
                    media_tag.to_string(),
                    lib.platform.core.replace("_libretro.so", ""),
                ] {
                    let tw = canvas.measure_text(14, &tag);
                    let pw = tw + 20;
                    if px + pw <= right_x + right_w {
                        canvas.fill_round_rect(px, pill_y, pw, 26, 8, badge_bg);
                        canvas.stroke_round_rect(px, pill_y, pw, 26, 8, hairline);
                        canvas.draw_text(px + 10, pill_y + 5, 14, badge_txt, tw + 4, &tag);
                        px += pw + 8;
                    }
                }

                let rom_name = game
                    .rom_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("");
                canvas.draw_text_ellipsis(right_x, meta_y + 96, 14, txt_subtle, right_w, rom_name);
            }
        }
    } else {
        canvas.draw_text(left_x, content_y + 32, 30, txt_main, left_w, "准备好装入游戏");
        canvas.draw_text(
            left_x,
            content_y + 84,
            17,
            txt_subtle,
            left_w,
            "将 ROM 放入对应平台目录即可自动识别：",
        );
        let path_str = format!("{}", state.games_dir.display());
        let pw = (canvas.measure_text(16, &path_str) + 28).min(left_w);
        canvas.fill_round_rect(left_x, content_y + 120, pw, 36, 10, badge_bg);
        canvas.stroke_round_rect(left_x, content_y + 120, pw, 36, 10, hairline);
        canvas.draw_text_ellipsis(left_x + 14, content_y + 129, 16, txt_main, pw - 20, &path_str);

        canvas.draw_text(
            left_x,
            content_y + 184,
            16,
            txt_subtle,
            left_w,
            "•  按 Y / Select 浏览全部 22 个平台",
        );
        canvas.draw_text(
            left_x,
            content_y + 218,
            16,
            txt_subtle,
            left_w,
            "•  按 X 即时切换深色 / 暖白杂志主题",
        );
        canvas.draw_text(
            left_x,
            content_y + 252,
            16,
            txt_subtle,
            left_w,
            "•  放入 themes/ 或 mods/ 目录即可扩展主题包",
        );

        let cx = right_x + 36;
        let cy = content_y + 36;
        let cw = right_w - 72;
        let ch = 410;
        canvas.draw_drop_shadow(cx, cy, cw, ch, theme.card_radius, theme.shadow_strength);
        canvas.fill_round_rect(cx, cy, cw, ch, theme.card_radius, card_bg);
        canvas.stroke_round_rect(cx, cy, cw, ch, theme.card_radius, hairline);
        canvas.fill_round_rect(cx + 28, cy + 28, 44, 6, 3, accent);
        canvas.draw_text(cx + 28, cy + 64, 34, txt_main, cw - 56, "FluxUI");
        canvas.draw_text_ellipsis(
            cx + 28,
            cy + 114,
            17,
            txt_subtle,
            cw - 56,
            &format!("当前主题 · {}", theme.name),
        );
        canvas.fill_rect(cx + 28, cy + 162, cw - 56, 1, with_alpha(divider, 140));
        canvas.draw_text(cx + 28, cy + 188, 16, txt_subtle, cw - 56, "1024 × 768 · Mali-G52 GLES2");
        canvas.draw_text(cx + 28, cy + 220, 16, txt_subtle, cw - 56, "evdev 全按键 · UART1 摇杆灯");
        canvas.draw_text(cx + 28, cy + 252, 16, accent, cw - 56, "支持 scheme.toml / Mod 主题扩展");
    }

    if let Some((msg, _)) = &state.status_msg {
        let tw = canvas.measure_text(16, msg);
        let box_w = (tw + 44).clamp(180, 560);
        let bx = (SCREEN_W as i32 - box_w) / 2;
        let by = 656;
        canvas.draw_drop_shadow(bx, by, box_w, 40, 12, theme.shadow_strength);
        canvas.fill_round_rect(bx, by, box_w, 40, 12, card_bg);
        canvas.stroke_round_rect(bx, by, box_w, 40, 12, with_alpha(accent, 180));
        canvas.draw_text_centered(SCREEN_W as i32 / 2, by + 11, 16, txt_main, box_w - 24, msg);
    }

    // 4. Bottom Physical Keycap Bar (48px)
    if theme.show_key_hints {
        canvas.fill_rect(36, 718, SCREEN_W as i32 - 72, 1, with_alpha(divider, 140));
        let mut kx = 40;
        let ky = 743;
        kx = draw_keycap_hint(canvas, kx, ky, "A", "启动", accent, is_light, badge_bg, hairline, txt_subtle);
        kx = draw_keycap_hint(canvas, kx, ky, "B", "返回", badge_bg, is_light, badge_bg, hairline, txt_subtle);
        kx = draw_keycap_hint(canvas, kx, ky, "X", "主题", badge_bg, is_light, badge_bg, hairline, txt_subtle);
        kx = draw_keycap_hint(canvas, kx, ky, "Y", "平台", badge_bg, is_light, badge_bg, hairline, txt_subtle);
        kx = draw_keycap_hint(canvas, kx, ky, "L/R", "分类", badge_bg, is_light, badge_bg, hairline, txt_subtle);
        let _ = draw_keycap_hint(canvas, kx, ky, "ST", "退出", badge_bg, is_light, badge_bg, hairline, txt_subtle);

        let tw = canvas.measure_text(14, &theme.name);
        canvas.draw_text(SCREEN_W as i32 - 40 - tw, 735, 14, txt_subtle, tw + 8, &theme.name);
    }

    // 5. Platform Grid Overlay
    if state.show_grid {
        render_platform_grid(
            canvas,
            state,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            hairline,
            theme.shadow_strength,
            theme.card_radius,
            is_light,
        );
    }
}

fn render_status_cluster(
    canvas: &mut Canvas,
    sys: &SystemStatus,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
) {
    let mut rx = SCREEN_W as i32 - 36;

    let tw = canvas.measure_text(17, &sys.time_str);
    rx -= tw;
    canvas.draw_text(rx, 21, 17, txt_main, tw + 6, &sys.time_str);
    rx -= 20;

    if let Some(pct) = sys.battery_pct {
        let pct_s = format!("{pct}%");
        let pw = canvas.measure_text(15, &pct_s);
        rx -= pw;
        canvas.draw_text(rx, 22, 15, txt_subtle, pw + 6, &pct_s);
        rx -= 34;

        let bx = rx;
        let by = 22;
        canvas.stroke_round_rect(bx, by, 26, 15, 3, txt_subtle);
        canvas.fill_rect(bx + 26, by + 4, 2, 7, txt_subtle);
        let fill_w = ((pct as i32 * 20) / 100).clamp(2, 20);
        let fill_col = if sys.charging {
            accent
        } else if pct <= 15 {
            0xFFEF_4444
        } else {
            txt_main
        };
        canvas.fill_round_rect(bx + 3, by + 3, fill_w, 9, 2, fill_col);
        rx -= 18;
    }

    let wifi_col = if sys.wifi_up { accent } else { with_alpha(txt_subtle, 90) };
    canvas.fill_round_rect(rx - 14, 31, 3, 6, 1, wifi_col);
    canvas.fill_round_rect(rx - 9, 27, 3, 10, 1, wifi_col);
    canvas.fill_round_rect(rx - 4, 22, 3, 15, 1, wifi_col);
}

#[allow(clippy::too_many_arguments)]
fn draw_keycap_hint(
    canvas: &mut Canvas,
    x: i32,
    cy: i32,
    key: &str,
    label: &str,
    cap_bg: u32,
    is_light: bool,
    neutral_bg: u32,
    hairline: u32,
    txt_subtle: u32,
) -> i32 {
    let is_accent = cap_bg != neutral_bg;
    let kw = if key.len() <= 1 { 24 } else { 36 };
    let cap_txt = if is_accent {
        0xFF0A_0D12
    } else if is_light {
        0xFF1E_2430
    } else {
        0xFFE6_ECF8
    };
    canvas.fill_round_rect(x, cy - 12, kw, 24, 12, cap_bg);
    canvas.stroke_round_rect(x, cy - 12, kw, 24, 12, hairline);
    canvas.draw_text_centered(x + kw / 2, cy - 8, 13, cap_txt, kw, key);

    let lw = canvas.measure_text(15, label);
    canvas.draw_text(x + kw + 8, cy - 8, 15, txt_subtle, lw + 6, label);
    x + kw + 8 + lw + 24
}

#[allow(clippy::too_many_arguments)]
fn render_platform_grid(
    canvas: &mut Canvas,
    state: &AppState,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    hairline: u32,
    shadow_strength: f32,
    card_radius: i32,
    is_light: bool,
) {
    let scrim = if is_light { 0xC8F0_ECE4 } else { 0xD407_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mx = 56;
    let my = 58;
    let mw = 912;
    let mh = 652;
    canvas.draw_drop_shadow(mx, my, mw, mh, card_radius, shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, card_radius, card_bg);
    canvas.stroke_round_rect(mx, my, mw, mh, card_radius, hairline);

    canvas.draw_text(mx + 32, my + 24, 24, txt_main, 300, "选择平台");
    let items = state.grid_platforms();
    let per_page = 20usize;
    let total_pages = items.len().max(1).div_ceil(per_page);
    let cur_page = (state.grid_idx / per_page) + 1;
    let count_hint = format!(
        "第 {cur_page} / {total_pages} 页  ·  {} 个平台  ·  A 确认  ·  B/Y 关闭",
        items.len()
    );
    let hw = canvas.measure_text(15, &count_hint);
    canvas.draw_text(mx + mw - 32 - hw, my + 30, 15, txt_subtle, hw + 8, &count_hint);

    let cols = 4;
    let card_w = 200;
    let card_h = 84;
    let gap = 16;
    let start_x = mx + 32;
    let start_y = my + 78;

    let page_offset = (state.grid_idx / per_page) * per_page;
    for (slot, plat) in items.iter().skip(page_offset).take(per_page).enumerate() {
        let abs_idx = page_offset + slot;
        let col = (slot % cols) as i32;
        let row = (slot / cols) as i32;
        let cx = start_x + col * (card_w + gap);
        let cy = start_y + row * (card_h + gap);
        let selected = abs_idx == state.grid_idx;
        let pcol = parse_hex_color(&plat.theme_color, 0xFF38_BDF8);

        let fill = if selected { pcol } else { surface };
        if selected {
            canvas.draw_drop_shadow(cx, cy, card_w, card_h, 12, shadow_strength * 0.55);
        }
        canvas.fill_round_rect(cx, cy, card_w, card_h, 12, fill);
        let (sel_title, sel_sub, sel_bar) = if color_luminance(pcol) < 165 {
            (0xFFFF_FFFF, 0xFFE2_E8F0, 0xFFFF_FFFF)
        } else {
            (0xFF0A_0D12, 0xFF1A_202C, 0xFF0A_0D12)
        };
        if !selected {
            canvas.stroke_round_rect(cx, cy, card_w, card_h, 12, hairline);
            canvas.fill_round_rect(cx + 8, cy + 18, 4, card_h - 36, 2, pcol);
        } else {
            canvas.fill_round_rect(cx + 8, cy + 18, 4, card_h - 36, 2, sel_bar);
        }
        let short_name = grid_short_name(&plat.name);
        canvas.draw_text_ellipsis(
            cx + 22,
            cy + 20,
            17,
            if selected { sel_title } else { txt_main },
            card_w - 30,
            short_name,
        );
        canvas.draw_text_ellipsis(
            cx + 22,
            cy + 48,
            14,
            if selected { sel_sub } else { txt_subtle },
            card_w - 30,
            &plat.rom_dir,
        );
    }

    if total_pages > 1 {
        let track_x = mx + mw - 18;
        let track_y = start_y + 4;
        let track_h = 5 * card_h + 4 * gap - 8;
        canvas.fill_round_rect(track_x, track_y, 4, track_h, 2, with_alpha(txt_subtle, 60));
        let thumb_h = (track_h / total_pages as i32).max(48);
        let thumb_y = track_y
            + ((track_h - thumb_h) * (cur_page as i32 - 1)) / (total_pages as i32 - 1).max(1);
        canvas.fill_round_rect(track_x, thumb_y, 4, thumb_h, 2, with_alpha(txt_main, 200));

        let page_footer = format!("{cur_page} / {total_pages} 页");
        canvas.draw_text_centered(
            mx + mw / 2,
            my + mh - 36,
            14,
            txt_subtle,
            160,
            &page_footer,
        );
    }
}

fn grid_short_name(name: &str) -> &str {
    name.split(" / ").next().unwrap_or(name)
}

fn color_luminance(argb: u32) -> u32 {
    let r = (argb >> 16) & 0xFF;
    let g = (argb >> 8) & 0xFF;
    let b = argb & 0xFF;
    (r * 299 + g * 587 + b * 114) / 1000
}
