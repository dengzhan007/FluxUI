//! Editorial Dark / Paper magazine renderer, persistent status cluster, keycap bar,
//! bottom-right suspended game pill, 6-category linkSlot settings menu with left-side vector
//! icons, START quick modal (core + cloud sync), manual cloud sync overlay, 3-item power modal,
//! platform grid with CC0 console icons, folder browse view, and search / Wi-Fi OSK overlays.

use super::menu::{PowerAction, SysCategory, SysMenuItem};
use super::network::NetworkSnapshot;
use super::silhouettes::{render_framed_cover, render_platform_media_badge, render_tactile_media};
use super::state::{
    AppState, BgCache, BrowseItem, CategoryTab, CloudSyncOverlayState, CloudSyncStage,
    DiscSelectState, NetworkPage, SearchFocus, SearchModalState, StartQuickModalState,
    visible_window,
};
use super::sysinfo::SystemStatus;
use crate::canvas::{
    Canvas, DecodedImage, SCREEN_H, SCREEN_W, blend_pixel, parse_hex_color, with_alpha,
};
use flux_core::{MediaType, PlatformDef};
use flux_libretro::AspectMode;
use flux_mod::{AnimationSpeed, BrowseMode, CoverPresentation, ThemeScheme, ThemeVariant};
use std::cell::Cell;
use std::time::{Duration, Instant};

pub fn render_frame(canvas: &mut Canvas, state: &mut AppState, sys: &SystemStatus) {
    render_frame_with_net(canvas, state, sys, None);
}

pub fn render_frame_with_net(
    canvas: &mut Canvas,
    state: &mut AppState,
    sys: &SystemStatus,
    net: Option<&NetworkSnapshot>,
) {
    state.marquee_active = false;
    let theme = state.effective_theme();
    let marquee_secs = if theme.anim_speed == AnimationSpeed::Off {
        0.0
    } else {
        state.marquee_start.elapsed().as_secs_f32()
    };
    let rapid_scrolling =
        theme.anim_speed != AnimationSpeed::Off && update_rapid_scroll_damping(state.marquee_start);
    if rapid_scrolling {
        state.marquee_active = true;
    }
    let is_light = theme.variant == ThemeVariant::Light;

    let bg_top = parse_hex_color(&theme.bg_color, 0xFF0D_1016);
    let bg_bot = parse_hex_color(&theme.bg_bottom, 0xFF08_0A0E);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_muted = parse_hex_color(&theme.text_muted, 0xFF8B_96AC);
    let txt_subtle = if is_light {
        0xFF4B_5563
    } else if theme.id == "editorial-dark" {
        0xFF9B_A5B7
    } else {
        txt_muted
    };
    let badge_bg = parse_hex_color(&theme.badge_bg, 0xFF23_2A39);
    let _badge_txt = parse_hex_color(&theme.badge_text, 0xFFDC_E4F2);
    let divider = parse_hex_color(&theme.divider_color, 0xFF26_2E3F);
    let accent_hex = state.resolved_accent_hex();
    let accent = parse_hex_color(&accent_hex, 0xFF38_BDF8);
    let hairline = with_alpha(
        if is_light { 0x0000_0000 } else { 0x00FF_FFFF },
        (theme.hairline_alpha.clamp(0.0, 1.0) * 255.0) as u8,
    );

    // 1. Cached static gradient canvas + wallpaper (custom, per-platform, or built-in default)
    let wallpaper_dim_pct = (state.user_prefs.effective_wallpaper_dim() * 100.0).round() as u8;
    let cache_hit = state.bg_cache.as_ref().is_some_and(|c| {
        c.theme_idx == state.theme_idx
            && c.accent_argb == accent
            && c.wallpaper_version == state.wallpaper_version
            && c.wallpaper_dim_pct == wallpaper_dim_pct
    });
    if cache_hit {
        if let Some(c) = state.bg_cache.as_ref() {
            canvas.pixels.copy_from_slice(&c.pixels);
        }
    } else {
        if let Some(wp) = state.wallpaper_image.as_ref() {
            canvas.draw_image_cover(wp, 0, 0, SCREEN_W as i32, SCREEN_H as i32);
            let dim_alpha = (state.user_prefs.effective_wallpaper_dim() * 255.0).round() as u8;
            if dim_alpha > 0 {
                canvas.fill_rect(
                    0,
                    0,
                    SCREEN_W as i32,
                    SCREEN_H as i32,
                    with_alpha(0x0000_0000, dim_alpha),
                );
            }
            // Extra top/bottom readability bands for status bar and keycap bar over bright wallpapers
            canvas.fill_rect(0, 0, SCREEN_W as i32, 58, with_alpha(0x0000_0000, 110));
            canvas.fill_rect(0, 706, SCREEN_W as i32, 62, with_alpha(0x0000_0000, 125));
        } else {
            canvas.clear_gradient(bg_top, bg_bot);
            if let Some(bg) = state.bg_image.as_ref() {
                canvas.draw_image_fit(bg, 0, 0, SCREEN_W as i32, SCREEN_H as i32);
            }
        }
        canvas.draw_radial_glow(820, 180, 440, accent, theme.ambient_glow);
        canvas.draw_radial_glow(160, 680, 280, accent, theme.ambient_glow * 0.35);
        state.bg_cache = Some(BgCache {
            theme_idx: state.theme_idx,
            accent_argb: accent,
            wallpaper_version: state.wallpaper_version,
            wallpaper_dim_pct,
            pixels: canvas.pixels.clone(),
        });
    }

    // 2. Top Editorial Bar (y = 0..56)
    let visible_tabs = state.visible_tabs();
    if theme.show_category_bar || theme.show_status_bar {
        if theme.show_category_bar {
            let brand_sz = theme.scaled_font(24);
            let tab_sz = theme.scaled_font(26);
            canvas.fill_circle(34, 28, 6, accent);
            canvas.draw_text(48, 15, brand_sz, txt_main, 72, "Flux");

            let mut tx = 114;
            let pill_h = 42;
            let pill_y = 7;
            for (idx, tab) in visible_tabs.iter().enumerate() {
                let active = idx == state.cat_idx;
                let label = tab.label();
                let lw = canvas.measure_text(tab_sz, label);
                let pw = lw + 20;
                if active {
                    fill_horizontal_fade_rect(
                        canvas,
                        tx + 4,
                        pill_y + 4,
                        (pw - 8).max(16),
                        pill_h - 10,
                        accent,
                        if is_light { 24 } else { 22 },
                        0,
                    );
                    fill_horizontal_fade_rect(
                        canvas,
                        tx + 8,
                        pill_y + pill_h - 4,
                        (pw - 16).max(16),
                        3,
                        accent,
                        235,
                        55,
                    );
                }
                let ty = pill_y + (pill_h - tab_sz as i32) / 2 - 1;
                canvas.draw_text(
                    tx + 10,
                    ty,
                    tab_sz,
                    if active { txt_main } else { txt_subtle },
                    lw + 8,
                    label,
                );
                tx += pw + 6;
            }
        }

        if theme.show_status_bar {
            render_status_cluster(
                canvas,
                &theme,
                state,
                sys,
                badge_bg,
                txt_main,
                txt_subtle,
                accent,
            );
        }

        canvas.fill_rect(28, 56, SCREEN_W as i32 - 56, 1, with_alpha(divider, 160));
    }

    // 3. Main Two-Column Layout (y = 66..698)
    let ratio = theme.list_ratio.clamp(0.46, 0.56);
    let left_x = 32;
    let left_w = ((SCREEN_W as f32 - 92.0) * ratio) as i32;
    let right_x = left_x + left_w + 28;
    let right_w = SCREEN_W as i32 - right_x - 32;
    let content_y = 66;
    let content_h = 632;

    let is_virtual = state.is_virtual_tab();
    let browse_items = state.active_browse_items();
    let active_lib = state.active_library().cloned();
    let filtered_count = state.filtered_libraries().len();
    let green_live = 0xFF22_C55E;

    if is_virtual || active_lib.is_some() {
        let title_sz = theme.scaled_font(38);
        let idx_sz = theme.scaled_font(22);
        let sub_sz = theme.scaled_font(21);
        let (header_title, idx_badge, sub) = if is_virtual {
            let title = match state.current_category() {
                CategoryTab::Recent => "最近游玩",
                CategoryTab::Favorite => "我的收藏",
                _ => "",
            };
            let sub = format!("{} 款游戏 · 跨平台视图", browse_items.len());
            (title.to_string(), format!("{:02} 款", browse_items.len()), sub)
        } else {
            let lib = active_lib.as_ref().unwrap();
            let title = if let Some(folder) = state.current_folder.as_deref() {
                format!("{} / {}", lib.platform.name, folder)
            } else {
                lib.platform.name.clone()
            };
            let sub = if state.current_folder.is_some() {
                format!(
                    "{} 项 · B 返回上级 · {}",
                    browse_items.len(),
                    state.user_prefs.browse_mode.label()
                )
            } else if state.user_prefs.browse_mode == BrowseMode::Folder {
                format!("{} 项 ({} 款)", browse_items.len(), lib.games.len())
            } else {
                format!("{} 款游戏", lib.games.len())
            };
            (
                title,
                format!("{:02} / {:02}", state.platform_idx + 1, filtered_count),
                sub,
            )
        };
        canvas.draw_text_ellipsis(left_x, content_y, title_sz, txt_main, left_w - 96, &header_title);
        let bw = canvas.measure_text(idx_sz, &idx_badge);
        canvas.draw_text(
            left_x + left_w - bw,
            content_y + 12,
            idx_sz,
            txt_subtle,
            bw + 8,
            &idx_badge,
        );

        let sub_y = content_y + 48;
        canvas.draw_text_ellipsis(left_x, sub_y, sub_sz, txt_subtle, left_w, &sub);
        canvas.fill_rect(left_x, content_y + 82, left_w, 1, with_alpha(divider, 135));

        // Main Game List: Scheme D borderless left-bleed ribbon + rapid-scroll damping
        let visible = theme.visible_rows.clamp(4, 6);
        let list_y = content_y + 92;
        let row_h = ((content_h - 94) / visible as i32).clamp(74, 86);
        let (start, end) = visible_window(browse_items.len(), state.game_idx, visible);

        if browse_items.is_empty() && is_virtual {
            let empty_msg = match state.current_category() {
                CategoryTab::Recent => "暂无游玩记录，启动任意游戏后自动记录",
                CategoryTab::Favorite => "暂无收藏游戏，在列表按 SELECT 一键收藏",
                _ => "暂无游戏",
            };
            canvas.draw_text_ellipsis(
                left_x + 12,
                list_y + 24,
                theme.scaled_font(22),
                txt_subtle,
                left_w - 24,
                empty_msg,
            );
        }

        let has_wallpaper = state.wallpaper_image.is_some();
        if !browse_items.is_empty() {
            let pill_y = list_y + (state.cursor_y_anim * row_h as f32).round() as i32;
            let pill_h = row_h - 8;
            draw_borderless_selection_row(
                canvas,
                left_x,
                pill_y,
                left_w,
                pill_h,
                accent,
                is_light,
                has_wallpaper,
                true,
                Some(left_x + 24),
                240,
                rapid_scrolling,
            );
        }

        let unsel_sz = theme.scaled_font(27);
        let sel_sz = if rapid_scrolling {
            unsel_sz
        } else {
            theme.scaled_font(30)
        };
        let gold_star = 0xFFFA_CC15;
        let cnt_sz = theme.scaled_font(20);
        let susp_badge_sz = theme.scaled_font(18);
        for (slot, idx) in (start..end).enumerate() {
            let selected = idx == state.game_idx;
            let ry = list_y + slot as i32 * row_h;
            let text_col = if selected { txt_main } else { txt_subtle };
            let font_sz = if selected { sel_sz } else { unsel_sz };
            let text_x = if selected && !rapid_scrolling {
                left_x + 24
            } else {
                left_x + 18
            };
            let ty = ry + (row_h - 8 - font_sz as i32) / 2;

            match &browse_items[idx] {
                BrowseItem::Folder {
                    name, game_count, ..
                } => {
                    let label = format!("📁  {name}");
                    let cnt_label = format!("{game_count} 款 ›");
                    let cw = canvas.measure_text(cnt_sz, &cnt_label);
                    let cy = ry + (row_h - 8 - cnt_sz as i32) / 2;
                    let cnt_col = if selected { accent } else { txt_subtle };
                    canvas.draw_text(left_x + left_w - 16 - cw, cy, cnt_sz, cnt_col, cw + 6, &cnt_label);
                    let max_w = (left_w - (text_x - left_x) - 22 - cw).max(60);
                    if selected {
                        if canvas.draw_text_marquee(
                            text_x,
                            ty,
                            font_sz,
                            text_col,
                            max_w,
                            &label,
                            marquee_secs,
                        ) {
                            state.marquee_active = true;
                        }
                    } else {
                        canvas.draw_text_ellipsis(text_x, ty, font_sz, text_col, max_w, &label);
                    }
                }
                BrowseItem::Game(row) => {
                    let game = &row.game;
                    let is_fav = state
                        .play_stats
                        .is_favorite(&game.rom_path.to_string_lossy());
                    let is_susp = state.is_suspended_rom(&game.rom_path);
                    let mut label = if is_virtual {
                        format!("[{}] {}", row.platform.id.to_uppercase(), game.title)
                    } else {
                        game.title.clone()
                    };
                    if game.disc_paths.len() > 1 {
                        label = format!("{}  [{}CD]", label, game.disc_paths.len());
                    }
                    let mut right_reserve = 16;
                    if is_fav {
                        let star_sz = theme.scaled_font(22);
                        let sy = ry + (row_h - 8 - star_sz as i32) / 2;
                        canvas.draw_text(left_x + left_w - 32, sy, star_sz, gold_star, 28, "★");
                        right_reserve += 30;
                    }
                    if is_susp {
                        let btxt = "挂起中";
                        let btw = canvas.measure_text(susp_badge_sz, btxt);
                        let bpw = btw + 18;
                        let bph = 28;
                        let bpx = left_x + left_w - right_reserve - bpw;
                        let bpy = ry + (row_h - 8 - bph) / 2;
                        canvas.fill_round_rect(bpx, bpy, bpw, bph, 14, with_alpha(green_live, 45));
                        canvas.stroke_round_rect(bpx, bpy, bpw, bph, 14, with_alpha(green_live, 200));
                        canvas.draw_text_centered(
                            bpx + bpw / 2,
                            bpy + (bph - susp_badge_sz as i32) / 2,
                            susp_badge_sz,
                            green_live,
                            bpw - 6,
                            btxt,
                        );
                        right_reserve += bpw + 8;
                    }
                    let max_w = (left_w - (text_x - left_x) - 4 - right_reserve).max(60);
                    if selected {
                        if canvas.draw_text_marquee(
                            text_x,
                            ty,
                            font_sz,
                            text_col,
                            max_w,
                            &label,
                            marquee_secs,
                        ) {
                            state.marquee_active = true;
                        }
                    } else {
                        canvas.draw_text_ellipsis(text_x, ty, font_sz, text_col, max_w, &label);
                    }
                }
            }
        }

        if theme.show_media_stage {
            match browse_items.get(state.game_idx).cloned() {
                Some(BrowseItem::Folder {
                    name,
                    rel_path,
                    game_count,
                }) => {
                    let cx = right_x + 12;
                    let cy = content_y + 24;
                    let cw = right_w - 24;
                    let ch = 370;
                    canvas.draw_drop_shadow(cx, cy, cw, ch, theme.card_radius, theme.shadow_strength);
                    canvas.fill_round_rect(cx, cy, cw, ch, theme.card_radius, card_bg);
                    canvas.stroke_round_rect(cx, cy, cw, ch, theme.card_radius, hairline);
                    canvas.fill_round_rect(cx + 28, cy + 28, 52, 6, 3, accent);
                    canvas.draw_text(cx + 28, cy + 56, theme.scaled_font(56), accent, 90, "📁");
                    canvas.draw_text_ellipsis(
                        cx + 28,
                        cy + 132,
                        theme.scaled_font(34),
                        txt_main,
                        cw - 56,
                        &name,
                    );
                    let rom_dir_prefix = active_lib
                        .as_ref()
                        .map(|l| l.platform.rom_dir.as_str())
                        .unwrap_or("");
                    let full_rel = if rom_dir_prefix.is_empty() {
                        rel_path
                    } else {
                        format!("{rom_dir_prefix}/{rel_path}")
                    };
                    canvas.draw_text_ellipsis(
                        cx + 28,
                        cy + 186,
                        theme.scaled_font(20),
                        txt_subtle,
                        cw - 56,
                        &full_rel,
                    );
                    canvas.fill_rect(cx + 28, cy + 228, cw - 56, 1, with_alpha(divider, 150));
                    canvas.draw_text(
                        cx + 28,
                        cy + 250,
                        theme.scaled_font(24),
                        txt_main,
                        cw - 56,
                        &format!("包含 {game_count} 款游戏"),
                    );
                    canvas.draw_text(
                        cx + 28,
                        cy + 296,
                        theme.scaled_font(20),
                        txt_subtle,
                        cw - 56,
                        "按 A 进入子目录 · 按 B 返回上级",
                    );
                }
                Some(BrowseItem::Game(row)) => {
                    let game = &row.game;
                    let plat = &row.platform;
                    let is_susp = state.is_suspended_rom(&game.rom_path);
                    let fade_dy = ((1.0 - state.cover_fade) * 14.0) as i32;
                    let stage_x = right_x;
                    let stage_y = content_y + 8 + fade_dy;
                    let stage_w = right_w;
                    let stage_h = 424;

                    let cover_ptr = game
                        .cover_path
                        .as_ref()
                        .and_then(|p| state.get_cover(p))
                        .map(|img| img as *const DecodedImage);

                    if let Some(ptr) = cover_ptr {
                        let img = unsafe { &*ptr };
                        if state.user_prefs.cover_presentation == CoverPresentation::Framed {
                            render_framed_cover(
                                canvas,
                                &theme,
                                plat,
                                &game.title,
                                Some(img),
                                0.0,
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
                        } else {
                            let sw = (stage_w - 20) as f32 / img.width.max(1) as f32;
                            let sh = (stage_h - 16) as f32 / img.height.max(1) as f32;
                            let sc = sw.min(sh);
                            let dw = ((img.width as f32 * sc) as i32).max(1);
                            let dh = ((img.height as f32 * sc) as i32).max(1);
                            let ox = stage_x + (stage_w - dw) / 2;
                            let oy = stage_y + (stage_h - dh) / 2;
                            canvas.draw_drop_shadow(ox, oy, dw, dh, 10, theme.shadow_strength);
                            let (rx, ry, rw, rh) = canvas.draw_image_fit(
                                img,
                                stage_x + 10,
                                stage_y + 8,
                                stage_w - 20,
                                stage_h - 16,
                            );
                            canvas.stroke_round_rect(rx, ry, rw, rh, 2, hairline);
                        }
                    } else {
                        render_tactile_media(
                            canvas,
                            &theme,
                            plat,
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

                    // Top-right cover badge when the highlighted game is currently suspended in background
                    if is_susp {
                        let btxt = "● HOME 秒回";
                        let bsz = theme.scaled_font(19);
                        let bw = canvas.measure_text(bsz, btxt) + 22;
                        let bh = 34;
                        let bx = stage_x + stage_w - bw - 14;
                        let by = stage_y + 14;
                        canvas.fill_round_rect(bx, by, bw, bh, 17, 0xE00B_1018);
                        canvas.stroke_round_rect(bx, by, bw, bh, 17, with_alpha(green_live, 220));
                        canvas.draw_text_centered(
                            bx + bw / 2,
                            by + (bh - bsz as i32) / 2,
                            bsz,
                            green_live,
                            bw - 8,
                            btxt,
                        );
                    }

                    // Editorial Spec Plate below showcase (compact Play Record + Hardware Watermark).
                    // Adapts cleanly to Dark/Light themes and protects readability over bright/busy wallpapers.
                    let has_wp = state.wallpaper_image.is_some();
                    let meta_y = content_y + 458;
                    let col_w = right_w / 3;
                    let lbl_sz = theme.scaled_font(15);
                    let val_sz = theme.scaled_font(20);
                    let spec_sz = theme.scaled_font(15);

                    if has_wp {
                        let grad_top = meta_y - 24;
                        let grad_h = (706 - grad_top).max(1);
                        let tint_rgb = if is_light { 0x00F6_F4EE } else { 0x0008_0A0E };
                        let max_a: f32 = if is_light { 125.0 } else { 115.0 };
                        let steps = 16;
                        for s in 0..steps {
                            let y0 = grad_top + (grad_h * s) / steps;
                            let y1 = grad_top + (grad_h * (s + 1)) / steps;
                            let t = (s as f32 + 0.5) / steps as f32;
                            let a = (t * t * max_a).round() as u8;
                            if a > 0 && y1 > y0 {
                                canvas.fill_rect(
                                    right_x,
                                    y0,
                                    right_w,
                                    y1 - y0,
                                    with_alpha(tint_rgb, a),
                                );
                            }
                        }
                    }

                    let rom_str = game.rom_path.to_string_lossy();
                    let play_meta = state.play_stats.get(&rom_str);
                    let play_secs = play_meta.map(|m| m.play_seconds).unwrap_or(0);
                    let play_count = play_meta.map(|m| m.play_count).unwrap_or(0);

                    let dur_val = format_compact_play_time(play_secs);
                    let cnt_val = format!("{play_count} 次");
                    let core_val = state.active_game_core_label(plat, &game.rom_path);

                    let lbl_col = with_alpha(
                        txt_subtle,
                        if has_wp {
                            235
                        } else if is_light {
                            205
                        } else {
                            185
                        },
                    );
                    let sep_col = with_alpha(
                        divider,
                        if has_wp {
                            170
                        } else if is_light {
                            135
                        } else {
                            115
                        },
                    );
                    let spec_col = with_alpha(
                        txt_subtle,
                        if has_wp {
                            205
                        } else if is_light {
                            145
                        } else {
                            115
                        },
                    );
                    let muted_val_col = with_alpha(
                        txt_subtle,
                        if has_wp {
                            235
                        } else if is_light {
                            215
                        } else {
                            195
                        },
                    );
                    let wp_shadow = if is_light {
                        with_alpha(0x00FF_FFFF, 185)
                    } else {
                        with_alpha(0x0000_0000, 180)
                    };

                    let metrics: [(&str, &str, u32); 3] = [
                        (
                            "游玩时长",
                            dur_val.as_str(),
                            if play_secs > 0 { txt_main } else { muted_val_col },
                        ),
                        (
                            "游玩次数",
                            cnt_val.as_str(),
                            if play_count > 0 { txt_main } else { muted_val_col },
                        ),
                        ("运行核心", core_val.as_str(), txt_main),
                    ];

                    for (i, (lbl, val, vcol)) in metrics.iter().enumerate() {
                        let cx = right_x + col_w * i as i32 + col_w / 2;
                        let cell_max_w = (col_w - 12).max(48);
                        if i > 0 {
                            let sx = right_x + col_w * i as i32;
                            canvas.fill_rect(sx, meta_y + 6, 1, 38, sep_col);
                        }
                        if has_wp {
                            canvas.draw_text_centered(cx, meta_y + 1, lbl_sz, wp_shadow, cell_max_w, lbl);
                            canvas.draw_text_centered(cx, meta_y + 25, val_sz, wp_shadow, cell_max_w, val);
                        }
                        canvas.draw_text_centered(cx, meta_y, lbl_sz, lbl_col, cell_max_w, lbl);
                        canvas.draw_text_centered(cx, meta_y + 24, val_sz, *vcol, cell_max_w, val);
                    }

                    canvas.fill_rect(
                        right_x + 12,
                        meta_y + 66,
                        (right_w - 24).max(40),
                        1,
                        sep_col,
                    );
                    let hw_spec = platform_hardware_spec(plat);
                    let spec_max_w = (right_w - 12).max(80);
                    if has_wp {
                        canvas.draw_text_centered(
                            right_x + right_w / 2,
                            meta_y + 81,
                            spec_sz,
                            wp_shadow,
                            spec_max_w,
                            &hw_spec,
                        );
                    }
                    canvas.draw_text_centered(
                        right_x + right_w / 2,
                        meta_y + 80,
                        spec_sz,
                        spec_col,
                        spec_max_w,
                        &hw_spec,
                    );
                }
                None => {}
            }
        }
    } else {
        canvas.draw_text(left_x, content_y + 32, theme.scaled_font(36), txt_main, left_w, "准备好装入游戏");
        canvas.draw_text(
            left_x,
            content_y + 88,
            theme.scaled_font(20),
            txt_subtle,
            left_w,
            "将 ROM 放入对应平台目录即可自动识别：",
        );
        let path_str = format!("{}", state.games_dir.display());
        let path_sz = theme.scaled_font(20);
        let pw = (canvas.measure_text(path_sz, &path_str) + 32).min(left_w);
        canvas.fill_round_rect(left_x, content_y + 126, pw, 42, 10, badge_bg);
        canvas.stroke_round_rect(left_x, content_y + 126, pw, 42, 10, hairline);
        canvas.draw_text_ellipsis(left_x + 16, content_y + 135, path_sz, txt_main, pw - 24, &path_str);

        let tip_sz = theme.scaled_font(20);
        canvas.draw_text(left_x, content_y + 196, tip_sz, txt_subtle, left_w, "•  短按 Y 浏览平台 · 长按 Y 手动云同步");
        canvas.draw_text(left_x, content_y + 234, tip_sz, txt_subtle, left_w, "•  按 START 切换核心与云存档方式");
        canvas.draw_text(left_x, content_y + 272, tip_sz, txt_subtle, left_w, "•  按 BACK 打开系统设置菜单");

        let cx = right_x + 24;
        let cy = content_y + 32;
        let cw = right_w - 48;
        let ch = 410;
        canvas.draw_drop_shadow(cx, cy, cw, ch, theme.card_radius, theme.shadow_strength);
        canvas.fill_round_rect(cx, cy, cw, ch, theme.card_radius, card_bg);
        canvas.stroke_round_rect(cx, cy, cw, ch, theme.card_radius, hairline);
        canvas.fill_round_rect(cx + 28, cy + 28, 44, 6, 3, accent);
        canvas.draw_text(cx + 28, cy + 64, theme.scaled_font(36), txt_main, cw - 56, "FluxUI");
        canvas.draw_text_ellipsis(
            cx + 28,
            cy + 116,
            theme.scaled_font(20),
            txt_subtle,
            cw - 56,
            &format!("当前主题 · {}", theme.name),
        );
        canvas.fill_rect(cx + 28, cy + 162, cw - 56, 1, with_alpha(divider, 140));
        let card_info_sz = theme.scaled_font(20);
        canvas.draw_text(cx + 28, cy + 188, card_info_sz, txt_subtle, cw - 56, "1024 × 768 · Mali-G52 GLES2");
        canvas.draw_text(cx + 28, cy + 226, card_info_sz, txt_subtle, cw - 56, "evdev 全按键 · UART1 摇杆灯");
        canvas.draw_text(cx + 28, cy + 264, card_info_sz, accent, cw - 56, "支持 Web 强调色与平台壁纸");
    }

    if let Some((msg, _)) = &state.status_msg {
        let toast_sz = theme.scaled_font(20);
        let tw = canvas.measure_text(toast_sz, msg);
        let box_w = (tw + 48).clamp(220, 680);
        let bx = (SCREEN_W as i32 - box_w) / 2;
        let by = 648;
        canvas.draw_drop_shadow(bx, by, box_w, 46, 12, theme.shadow_strength);
        canvas.fill_round_rect(bx, by, box_w, 46, 12, card_bg);
        canvas.stroke_round_rect(bx, by, box_w, 46, 12, with_alpha(accent, 190));
        canvas.draw_text_centered(SCREEN_W as i32 / 2, by + 12, toast_sz, txt_main, box_w - 24, msg);
    }

    // Long-press Y hold progress pill on main screen
    if state.y_hold_progress > 0.08
        && !state.sys_menu.open
        && !state.power_menu.open
        && !state.show_grid
        && state.start_modal.is_none()
        && state.cloud_sync_overlay.is_none()
        && state.search_modal.is_none()
        && state.game_detail.is_none()
        && state.guide_reader.is_none()
        && state.disc_select.is_none()
        && state.info_modal.is_none()
        && state.network_page == NetworkPage::None
    {
        let bw = 340;
        let bh = 54;
        let bx = (SCREEN_W as i32 - bw) / 2;
        let by = 636;
        canvas.draw_drop_shadow(bx, by, bw, bh, 14, theme.shadow_strength);
        canvas.fill_round_rect(bx, by, bw, bh, 14, with_alpha(card_bg, 244));
        canvas.stroke_round_rect(bx, by, bw, bh, 14, with_alpha(accent, 210));
        canvas.draw_text_centered(
            SCREEN_W as i32 / 2,
            by + 8,
            theme.scaled_font(18),
            txt_main,
            bw - 24,
            "继续按住 Y 触发手动云同步",
        );
        let track_x = bx + 20;
        let track_y = by + 36;
        let track_w = bw - 40;
        canvas.fill_round_rect(track_x, track_y, track_w, 7, 3, surface);
        let fill_w = ((track_w as f32 * state.y_hold_progress.clamp(0.0, 1.0)) as i32).max(6);
        canvas.fill_round_rect(track_x, track_y, fill_w, 7, 3, accent);
    }

    // 4. Bottom Physical Keycap Bar (left) + Fixed-Width Suspended Game Pill (bottom-right)
    if theme.show_key_hints {
        canvas.fill_rect(28, 708, SCREEN_W as i32 - 56, 1, with_alpha(divider, 140));
        let key_sz = theme.scaled_font(17);
        let lbl_sz = theme.scaled_font(19);
        let mut kx = 28;
        let ky = 738;
        let a_lbl = match browse_items.get(state.game_idx) {
            Some(BrowseItem::Folder { .. }) => "进入",
            Some(BrowseItem::Game(row)) if state.is_suspended_rom(&row.game.rom_path) => "继续",
            _ => "启动",
        };
        let b_lbl = if state.current_folder.is_some() {
            "上级"
        } else {
            "返回"
        };
        kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "A", a_lbl, accent, is_light, badge_bg, hairline, txt_subtle);
        kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "B", b_lbl, badge_bg, is_light, badge_bg, hairline, txt_subtle);
        kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "X", "搜索", badge_bg, is_light, badge_bg, hairline, txt_subtle);
        kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "Y", "平台", badge_bg, is_light, badge_bg, hairline, txt_subtle);
        kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "SEL", "收藏", badge_bg, is_light, badge_bg, hairline, txt_subtle);
        kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "ST", "核心/云", badge_bg, is_light, badge_bg, hairline, txt_subtle);
        let _ = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "BACK", "菜单", badge_bg, is_light, badge_bg, hairline, txt_subtle);
    }

    // Bottom-right fixed-width suspended background game pill (right of keycap bar)
    if let Some(susp) = state.suspended_game.as_ref() {
        let pill_w = 272;
        let pill_h = 40;
        let px = SCREEN_W as i32 - 28 - pill_w;
        let py = 718;
        canvas.fill_round_rect(px, py, pill_w, pill_h, 20, with_alpha(surface, 242));
        canvas.stroke_round_rect(px, py, pill_w, pill_h, 20, with_alpha(green_live, 215));
        canvas.fill_circle(px + 16, py + pill_h / 2, 5, green_live);

        let home_sz = theme.scaled_font(17);
        let home_txt = "HOME";
        let home_w = canvas.measure_text(home_sz, home_txt) + 14;
        let home_x = px + pill_w - home_w - 8;
        canvas.fill_round_rect(home_x, py + 7, home_w, 26, 13, with_alpha(green_live, 42));
        canvas.draw_text_centered(
            home_x + home_w / 2,
            py + 7 + (26 - home_sz as i32) / 2,
            home_sz,
            green_live,
            home_w - 4,
            home_txt,
        );

        let title_sz = theme.scaled_font(20);
        let title_max_w = (home_x - (px + 28) - 8).max(64);
        canvas.draw_text_ellipsis(
            px + 28,
            py + (pill_h - title_sz as i32) / 2,
            title_sz,
            txt_main,
            title_max_w,
            &susp.game_title,
        );
    }

    // 5. Platform Grid Overlay
    if state.show_grid {
        render_platform_grid(
            canvas,
            &theme,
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

    // 6. BACK System Menu (6-category linkSlot hierarchy) & Network Subpages
    if state.network_page != NetworkPage::None {
        render_network_modal(
            canvas,
            &theme,
            state,
            net,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            accent,
            divider,
            hairline,
            is_light,
        );
    } else if state.sys_menu.open {
        render_system_menu(
            canvas,
            &theme,
            state,
            sys,
            net,
            card_bg,
            surface,
            badge_bg,
            txt_main,
            txt_subtle,
            accent,
            divider,
            hairline,
            is_light,
        );
    }

    // 6.2. Info Modal (Hotkeys / Controls Help / Network Services / Mods / DateTime / About)
    if let Some((title, lines)) = state.info_modal.as_ref() {
        render_info_modal(
            canvas,
            &theme,
            title,
            lines,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            accent,
            divider,
            hairline,
            is_light,
        );
    }

    // 6.5. Cross-Platform Search Modal
    if let Some(sm) = state.search_modal.as_ref() {
        render_search_modal(
            canvas,
            &theme,
            state,
            sm,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            accent,
            divider,
            hairline,
            is_light,
        );
    }

    // 7. Multi-disc Selection Modal
    if let Some(ds) = state.disc_select.as_ref() {
        render_disc_select_modal(
            canvas,
            &theme,
            ds,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            accent,
            divider,
            hairline,
        );
    }

    // 7.2. START Quick Modal (Core + Cloud Sync Profile/Content + Manual Sync)
    if let Some(sm) = state.start_modal.as_ref() {
        render_start_quick_modal(
            canvas,
            &theme,
            state,
            sm,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            accent,
            divider,
            hairline,
            is_light,
        );
    }

    // 7.5. Game Detail Modal (TXT synopsis + looping MP4 preview + guide entry)
    if state.game_detail.is_some() {
        super::details::render_game_detail_modal(canvas, &theme, state, accent);
    }

    // 7.6. Guide Reader Overlay (TXT / EPUB, layered above Game Detail)
    if let Some(reader) = state.guide_reader.as_mut() {
        super::guide::render_guide_reader(canvas, &theme, reader, accent);
    }

    // 7.7. Manual Cloud Sync Progress / Result Overlay
    if let Some(overlay) = state.cloud_sync_overlay.as_ref() {
        render_cloud_sync_overlay(
            canvas,
            &theme,
            overlay,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            accent,
            divider,
            hairline,
            is_light,
        );
    }

    // 7.8. Long-Press Power Menu Modal (topmost interactive modal)
    if state.power_menu.open {
        render_power_menu_modal(
            canvas,
            &theme,
            state.power_menu.selected_idx,
            sys.battery_pct,
            accent,
        );
    }

    // 8. Quick-Jump Initial Letter OSD (1.0s)
    if let Some((letter, _)) = state.jump_osd.as_ref() {
        render_jump_osd(canvas, &theme, letter, card_bg, txt_main, accent);
    }

    // 9. Top Volume OSD (1.5s)
    if let Some((vol, _)) = state.volume_osd {
        render_volume_osd(
            canvas,
            &theme,
            vol,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            accent,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_start_quick_modal(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    state: &AppState,
    sm: &StartQuickModalState,
    card_bg: u32,
    _surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    divider: u32,
    hairline: u32,
    is_light: bool,
) {
    let scrim = if is_light { 0xC8F0_ECE4 } else { 0xD807_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mw = 680;
    let mh = 424;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, 18, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, 18, with_alpha(card_bg, 248));
    canvas.stroke_round_rect(mx, my, mw, mh, 18, hairline);

    let title_sz = theme.scaled_font(26);
    let badge_sz = theme.scaled_font(18);
    let plat_tag = sm.platform.id.to_uppercase();
    let bw = canvas.measure_text(badge_sz, &plat_tag) + 20;
    canvas.fill_round_rect(mx + mw - 28 - bw, my + 22, bw, 30, 10, with_alpha(accent, 42));
    canvas.stroke_round_rect(mx + mw - 28 - bw, my + 22, bw, 30, 10, with_alpha(accent, 190));
    canvas.draw_text_centered(
        mx + mw - 28 - bw / 2,
        my + 27,
        badge_sz,
        accent,
        bw - 6,
        &plat_tag,
    );

    let header = sm
        .game
        .as_ref()
        .map(|g| g.title.as_str())
        .unwrap_or(sm.platform.name.as_str());
    canvas.draw_text_ellipsis(mx + 28, my + 22, title_sz, txt_main, mw - 72 - bw, header);
    canvas.fill_rect(mx + 26, my + 66, mw - 52, 1, with_alpha(divider, 160));

    let core_val = if let Some(g) = sm.game.as_ref() {
        format!("◀  {}  ▶", state.game_core_override_label(&sm.platform, &g.rom_path))
    } else {
        format!("◀  {}  ▶", state.active_core_label(&sm.platform))
    };
    let cloud_profile_val = format!("◀  {}  ▶", state.cloud_profile_label());
    let cloud_content_val = format!("◀  {}  ▶", state.cloud_sync_content_label());
    let rows: [(&str, String); 4] = [
        ("当前核心", core_val),
        ("云存档方式", cloud_profile_val),
        ("云同步内容", cloud_content_val),
        ("立即手动云同步", "A / Y 立即同步 ›".to_string()),
    ];

    let row_h = 68;
    let start_y = my + 82;
    let lbl_sz = theme.scaled_font(23);
    let val_sz = theme.scaled_font(20);
    for (idx, (label, val)) in rows.iter().enumerate() {
        let ry = start_y + idx as i32 * row_h;
        let sel = idx == sm.selected_idx;
        if sel {
            draw_borderless_selection_row(
                canvas,
                mx + 22,
                ry,
                mw - 44,
                row_h - 8,
                accent,
                is_light,
                false,
                false,
                None,
                0,
                false,
            );
        }
        let lcol = if sel { txt_main } else { txt_subtle };
        let vcol = if sel { accent } else { txt_subtle };
        let ly = ry + (row_h - 8 - lbl_sz as i32) / 2;
        let vy = ry + (row_h - 8 - val_sz as i32) / 2;
        canvas.draw_text(mx + 44, ly, lbl_sz, lcol, 220, label);
        let vw = canvas.measure_text(val_sz, val).min(360);
        canvas.draw_text_ellipsis(mx + mw - 42 - vw, vy, val_sz, vcol, 360, val);
    }

    canvas.fill_rect(mx + 26, my + mh - 52, mw - 52, 1, with_alpha(divider, 150));
    canvas.draw_text_centered(
        mx + mw / 2,
        my + mh - 36,
        theme.scaled_font(18),
        txt_subtle,
        mw - 52,
        "[◀▶] 切换   ·   [A / Y] 立即云同步   ·   [B / START] 关闭",
    );
}

#[allow(clippy::too_many_arguments)]
fn render_cloud_sync_overlay(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    ov: &CloudSyncOverlayState,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    divider: u32,
    hairline: u32,
    is_light: bool,
) {
    let scrim = if is_light { 0xC8F0_ECE4 } else { 0xDC07_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mw = 640;
    let mh = 310;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, 18, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, 18, with_alpha(card_bg, 248));
    canvas.stroke_round_rect(mx, my, mw, mh, 18, hairline);

    let title_sz = theme.scaled_font(26);
    let sub_sz = theme.scaled_font(20);
    let body_sz = theme.scaled_font(21);
    let hint_sz = theme.scaled_font(18);
    let green_ok = 0xFF22_C55E;
    let red_err = 0xFFEF_4444;

    canvas.draw_text(mx + 28, my + 22, title_sz, txt_main, 260, "手动云存档同步");
    let pw = canvas.measure_text(hint_sz, &ov.profile_label).min(280);
    canvas.draw_text_ellipsis(
        mx + mw - 28 - pw,
        my + 26,
        hint_sz,
        accent,
        280,
        &ov.profile_label,
    );
    canvas.fill_rect(mx + 26, my + 64, mw - 52, 1, with_alpha(divider, 160));

    let scope_txt = if ov.sync_states {
        "电池 + 即时存档"
    } else {
        "仅电池存档"
    };
    let target_line = match ov.game_title.as_deref() {
        Some(gt) => format!("{} ({}) · {}", ov.platform_name, ov.platform_id.to_uppercase(), gt),
        None => format!("{} ({})", ov.platform_name, ov.platform_id.to_uppercase()),
    };
    canvas.draw_text_ellipsis(mx + 28, my + 82, sub_sz, txt_main, mw - 56, &target_line);
    canvas.draw_text_ellipsis(
        mx + 28,
        my + 112,
        hint_sz,
        txt_subtle,
        mw - 56,
        &format!("同步范围：{scope_txt}（SHA-256 双向比对）"),
    );

    let box_y = my + 150;
    let box_h = 84;
    canvas.fill_round_rect(mx + 28, box_y, mw - 56, box_h, 12, surface);
    match &ov.stage {
        CloudSyncStage::Running => {
            canvas.stroke_round_rect(mx + 28, box_y, mw - 56, box_h, 12, with_alpha(accent, 180));
            let elapsed = ov.started_at.elapsed().as_secs();
            let msg = format!("正在连接云端并校验/传输存档... ({elapsed}s)");
            canvas.draw_text_ellipsis(mx + 44, box_y + 16, body_sz, txt_main, mw - 88, &msg);

            // Smooth indeterminate progress bar
            let bar_x = mx + 44;
            let bar_y = box_y + 56;
            let bar_w = mw - 88;
            canvas.fill_round_rect(bar_x, bar_y, bar_w, 8, 4, with_alpha(txt_subtle, 60));
            let t = (ov.started_at.elapsed().as_secs_f32() * 0.75) % 1.0;
            let seg_w = bar_w / 3;
            let seg_x = bar_x + ((bar_w - seg_w) as f32 * (0.5 - 0.5 * (t * std::f32::consts::TAU).cos())) as i32;
            canvas.fill_round_rect(seg_x, bar_y, seg_w, 8, 4, accent);
        }
        CloudSyncStage::Done(msg) => {
            canvas.stroke_round_rect(mx + 28, box_y, mw - 56, box_h, 12, with_alpha(green_ok, 210));
            canvas.draw_text_ellipsis(mx + 44, box_y + 28, body_sz, green_ok, mw - 88, msg);
        }
        CloudSyncStage::Error(err) => {
            canvas.stroke_round_rect(mx + 28, box_y, mw - 56, box_h, 12, with_alpha(red_err, 210));
            canvas.draw_text_ellipsis(
                mx + 44,
                box_y + 28,
                body_sz,
                red_err,
                mw - 88,
                &format!("同步失败：{err}"),
            );
        }
    }

    canvas.fill_rect(mx + 26, my + mh - 50, mw - 52, 1, with_alpha(divider, 150));
    let foot = if ov.is_running() {
        "[B] 隐藏到后台继续同步"
    } else {
        "[A / B] 关闭"
    };
    canvas.draw_text_centered(mx + mw / 2, my + mh - 35, hint_sz, txt_subtle, mw - 52, foot);
}

#[allow(clippy::too_many_arguments)]
fn render_search_modal(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    state: &AppState,
    sm: &SearchModalState,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    divider: u32,
    hairline: u32,
    is_light: bool,
) {
    let scrim = if is_light { 0xC8F0_ECE4 } else { 0xD807_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mw = 952;
    let mh = 676;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, card_bg);
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(26);
    let hint_sz = theme.scaled_font(18);
    let lbl_sz = theme.scaled_font(22);
    let res_sz = theme.scaled_font(22);

    canvas.draw_text(mx + 28, my + 18, title_sz, txt_main, 220, "全库即时搜索");
    let mode_lbl = sm.mode_label();
    let mode_w = canvas.measure_text(hint_sz, mode_lbl) + 22;
    canvas.fill_round_rect(mx + 206, my + 18, mode_w, 30, 10, with_alpha(accent, 42));
    canvas.stroke_round_rect(mx + 206, my + 18, mode_w, 30, 10, with_alpha(accent, 190));
    canvas.draw_text_centered(
        mx + 206 + mode_w / 2,
        my + 23,
        hint_sz,
        accent,
        mode_w - 6,
        mode_lbl,
    );

    let top_hint = "拼音首字母 / 英文缩写 / 平台名 (例: emc · gba bkm)";
    let hw = canvas.measure_text(hint_sz, top_hint);
    canvas.draw_text(mx + mw - 28 - hw, my + 22, hint_sz, txt_subtle, hw + 8, top_hint);

    let results = state.search_all_games(&sm.query);

    // Search query box
    let qx = mx + 28;
    let qy = my + 60;
    let qw = mw - 56;
    let qh = 50;
    canvas.fill_round_rect(qx, qy, qw, qh, 10, surface);
    canvas.stroke_round_rect(qx, qy, qw, qh, 10, with_alpha(accent, 190));

    let count_badge = format!("{} 款匹配", results.len());
    let cbw = canvas.measure_text(hint_sz, &count_badge);
    canvas.draw_text(qx + qw - 16 - cbw, qy + 15, hint_sz, accent, cbw + 8, &count_badge);

    let query_display = if sm.query.is_empty() {
        "输入拼音首字母或关键词检索全部平台 ROM..."
    } else {
        sm.query.as_str()
    };
    let qcol = if sm.query.is_empty() { txt_subtle } else { txt_main };
    canvas.draw_text_ellipsis(qx + 16, qy + 13, lbl_sz, qcol, qw - cbw - 48, query_display);

    canvas.fill_rect(mx + 28, my + 122, mw - 56, 1, with_alpha(divider, 140));

    // Left pane: OSK keyboard
    let pane_y = my + 134;
    let pane_h = 480;
    let left_x = mx + 28;
    let left_w = 480;
    let right_x = left_x + left_w + 20;
    let right_w = mw - 56 - left_w - 20;

    let osk_border = if sm.focus == SearchFocus::Keyboard {
        with_alpha(accent, 190)
    } else {
        hairline
    };
    canvas.stroke_round_rect(left_x, pane_y, left_w, pane_h, 12, osk_border);

    let rows = sm.rows();
    let pad = 12;
    let key_gap = 6;
    let row_gap = 10;
    let key_h = (pane_h - pad * 2 - row_gap * (rows.len() as i32 - 1)) / rows.len() as i32;

    for (r_idx, keys) in rows.iter().enumerate() {
        let cols = keys.len() as i32;
        let key_w = (left_w - pad * 2 - key_gap * (cols - 1)) / cols;
        let ky = pane_y + pad + r_idx as i32 * (key_h + row_gap);
        for (c_idx, &k_lbl) in keys.iter().enumerate() {
            let kx = left_x + pad + c_idx as i32 * (key_w + key_gap);
            let sel = sm.focus == SearchFocus::Keyboard && r_idx == sm.osk_row && c_idx == sm.osk_col;
            let bg = if sel { with_alpha(accent, 235) } else { surface };
            let fg = if sel { 0xFF0A_0D12 } else { txt_main };
            canvas.fill_round_rect(kx, ky, key_w, key_h, 9, bg);
            canvas.stroke_round_rect(kx, ky, key_w, key_h, 9, hairline);
            canvas.draw_text_centered(
                kx + key_w / 2,
                ky + (key_h - lbl_sz as i32) / 2,
                lbl_sz,
                fg,
                key_w - 4,
                k_lbl,
            );
        }
    }

    // Right pane: Live cross-platform search results
    let res_border = if sm.focus == SearchFocus::Results {
        with_alpha(accent, 190)
    } else {
        hairline
    };
    canvas.stroke_round_rect(right_x, pane_y, right_w, pane_h, 12, res_border);

    if results.is_empty() {
        canvas.draw_text_centered(
            right_x + right_w / 2,
            pane_y + pane_h / 2 - 14,
            lbl_sz,
            txt_subtle,
            right_w - 24,
            "未找到匹配的游戏",
        );
    } else {
        let vis_rows = 8usize;
        let row_h = (pane_h - 16) / vis_rows as i32;
        let clamped_idx = sm.result_idx.min(results.len() - 1);
        let (ws, we) = visible_window(results.len(), clamped_idx, vis_rows);
        for (slot, idx) in (ws..we).enumerate() {
            let row = &results[idx];
            let ry = pane_y + 8 + slot as i32 * row_h;
            let sel = idx == clamped_idx;
            if sel {
                let pcol = parse_hex_color(&row.platform.theme_color, accent);
                draw_borderless_selection_row(
                    canvas,
                    right_x + 8,
                    ry,
                    right_w - 16,
                    row_h - 4,
                    pcol,
                    is_light,
                    false,
                    false,
                    None,
                    0,
                    sm.focus != SearchFocus::Results,
                );
            }
            let label = format!("[{}] {}", row.platform.id.to_uppercase(), row.game.title);
            let col = if sel { txt_main } else { txt_subtle };
            let ty = ry + (row_h - 4 - res_sz as i32) / 2;
            canvas.draw_text_ellipsis(right_x + 24, ty, res_sz, col, right_w - 36, &label);
        }
    }

    let foot = "[A]输入/启动  [B]退格  [Y]大小写  [X]符号  [SEL]切焦点  [START]确认  [BACK]取消";
    canvas.draw_text_ellipsis(mx + 28, my + mh - 40, hint_sz, txt_subtle, mw - 56, foot);
}

#[allow(clippy::too_many_arguments)]
fn render_status_cluster(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    state: &AppState,
    sys: &SystemStatus,
    badge_bg: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
) {
    let mut rx = SCREEN_W as i32 - 28;
    let time_sz = theme.scaled_font(22);
    let bat_sz = theme.scaled_font(20);

    let tw = canvas.measure_text(time_sz, &sys.time_str);
    rx -= tw;
    canvas.draw_text(rx, 17, time_sz, txt_main, tw + 6, &sys.time_str);
    rx -= 16;

    if let Some(pct) = sys.battery_pct {
        let pct_s = format!("{pct}%");
        let pw = canvas.measure_text(bat_sz, &pct_s);
        rx -= pw;
        canvas.draw_text(rx, 18, bat_sz, txt_subtle, pw + 6, &pct_s);
        rx -= 34;

        let bx = rx;
        let by = 19;
        canvas.stroke_round_rect(bx, by, 28, 17, 3, txt_subtle);
        canvas.fill_rect(bx + 28, by + 5, 2, 7, txt_subtle);
        let fill_w = ((pct as i32 * 22) / 100).clamp(2, 22);
        let fill_col = if sys.charging {
            accent
        } else if pct <= 15 {
            0xFFEF_4444
        } else {
            txt_main
        };
        canvas.fill_round_rect(bx + 3, by + 3, fill_w, 11, 2, fill_col);
        rx -= 16;
    }

    let wifi_col = if sys.wifi_up { accent } else { with_alpha(txt_subtle, 90) };
    canvas.fill_round_rect(rx - 15, 29, 3, 7, 1, wifi_col);
    canvas.fill_round_rect(rx - 10, 24, 3, 12, 1, wifi_col);
    canvas.fill_round_rect(rx - 5, 19, 3, 17, 1, wifi_col);
    let _ = (state, badge_bg);
}

fn draw_padlock_icon(canvas: &mut Canvas, x: i32, y: i32, color: u32, bg_col: u32) {
    canvas.stroke_round_rect(x + 2, y, 9, 8, 4, color);
    canvas.stroke_round_rect(x + 3, y + 1, 7, 7, 3, color);
    canvas.fill_round_rect(x, y + 6, 13, 9, 2, color);
    canvas.fill_rect(x + 6, y + 9, 1, 3, bg_col);
}

/// Crisp vector icons for the 6 top-level settings categories.
fn draw_category_icon(canvas: &mut Canvas, cat: SysCategory, x: i32, y: i32, size: i32, color: u32) {
    canvas.fill_round_rect(x, y, size, size, 10, with_alpha(color, 30));
    canvas.stroke_round_rect(x, y, size, size, 10, with_alpha(color, 115));
    let cx = x + size / 2;
    let cy = y + size / 2;
    match cat {
        SysCategory::Display => {
            // Monitor bezel + stand
            canvas.stroke_round_rect(cx - 10, cy - 8, 20, 13, 3, color);
            canvas.fill_rect(cx - 7, cy - 5, 14, 7, with_alpha(color, 75));
            canvas.fill_rect(cx - 2, cy + 5, 4, 3, color);
            canvas.fill_rect(cx - 6, cy + 8, 12, 2, color);
        }
        SysCategory::MainUi => {
            // 2x2 editorial layout tiles
            canvas.fill_round_rect(cx - 9, cy - 9, 8, 8, 2, color);
            canvas.fill_round_rect(cx + 1, cy - 9, 8, 8, 2, with_alpha(color, 150));
            canvas.fill_round_rect(cx - 9, cy + 1, 8, 8, 2, with_alpha(color, 150));
            canvas.stroke_round_rect(cx + 1, cy + 1, 8, 8, 2, color);
        }
        SysCategory::Game => {
            // Cartridge silhouette with recessed label + notch
            canvas.stroke_round_rect(cx - 8, cy - 9, 16, 18, 3, color);
            canvas.fill_round_rect(cx - 5, cy - 6, 10, 8, 1, with_alpha(color, 120));
            canvas.fill_rect(cx - 4, cy + 4, 8, 2, color);
            canvas.fill_rect(cx - 3, cy + 7, 6, 2, with_alpha(color, 180));
        }
        SysCategory::Controls => {
            // Gamepad D-pad cross + action dots
            canvas.stroke_round_rect(cx - 11, cy - 7, 22, 14, 6, color);
            canvas.fill_rect(cx - 8, cy - 1, 6, 2, color);
            canvas.fill_rect(cx - 6, cy - 3, 2, 6, color);
            canvas.fill_circle(cx + 5, cy - 2, 2, color);
            canvas.fill_circle(cx + 7, cy + 2, 2, color);
        }
        SysCategory::Network => {
            // 3 ascending Wi-Fi signal bars
            canvas.fill_round_rect(cx - 8, cy + 2, 4, 6, 1, color);
            canvas.fill_round_rect(cx - 2, cy - 3, 4, 11, 1, color);
            canvas.fill_round_rect(cx + 4, cy - 8, 4, 16, 1, color);
        }
        SysCategory::System => {
            // 3 horizontal hardware slider bars
            canvas.fill_rect(cx - 9, cy - 6, 18, 2, with_alpha(color, 150));
            canvas.fill_circle(cx - 3, cy - 5, 3, color);
            canvas.fill_rect(cx - 9, cy, 18, 2, with_alpha(color, 150));
            canvas.fill_circle(cx + 4, cy + 1, 3, color);
            canvas.fill_rect(cx - 9, cy + 6, 18, 2, with_alpha(color, 150));
            canvas.fill_circle(cx - 2, cy + 7, 3, color);
        }
    }
}

/// Crisp 26x26 vector icon rendered left of every level-2 settings option label.
fn draw_item_icon(canvas: &mut Canvas, item: SysMenuItem, x: i32, y: i32, size: i32, color: u32) {
    canvas.fill_round_rect(x, y, size, size, 7, with_alpha(color, 26));
    canvas.stroke_round_rect(x, y, size, size, 7, with_alpha(color, 95));
    let cx = x + size / 2;
    let cy = y + size / 2;
    match item {
        SysMenuItem::Brightness | SysMenuItem::BlueLight => {
            canvas.fill_circle(cx, cy, 4, color);
            canvas.fill_rect(cx - 1, cy - 8, 2, 3, color);
            canvas.fill_rect(cx - 1, cy + 5, 2, 3, color);
            canvas.fill_rect(cx - 8, cy - 1, 3, 2, color);
            canvas.fill_rect(cx + 5, cy - 1, 3, 2, color);
        }
        SysMenuItem::AspectRatio | SysMenuItem::BezelOverlay | SysMenuItem::DynamicBezel => {
            canvas.stroke_round_rect(cx - 8, cy - 6, 16, 12, 2, color);
            canvas.fill_rect(cx - 5, cy - 3, 10, 6, with_alpha(color, 85));
        }
        SysMenuItem::ShaderFilter | SysMenuItem::HandheldColor | SysMenuItem::GbPalette => {
            canvas.fill_circle(cx - 3, cy - 2, 4, with_alpha(color, 210));
            canvas.fill_circle(cx + 3, cy - 2, 4, with_alpha(color, 130));
            canvas.fill_circle(cx, cy + 3, 4, with_alpha(color, 175));
        }
        SysMenuItem::ThemeSelect | SysMenuItem::AccentMode => {
            canvas.fill_round_rect(cx - 7, cy - 7, 14, 14, 7, with_alpha(color, 70));
            canvas.stroke_round_rect(cx - 7, cy - 7, 14, 14, 7, color);
            canvas.fill_circle(cx, cy, 3, color);
        }
        SysMenuItem::Wallpaper | SysMenuItem::WallpaperDim => {
            canvas.stroke_round_rect(cx - 8, cy - 6, 16, 12, 2, color);
            canvas.fill_circle(cx - 3, cy - 2, 2, color);
            canvas.fill_rect(cx - 6, cy + 2, 12, 2, with_alpha(color, 180));
        }
        SysMenuItem::CoverPresentation => {
            // Compact cartridge/disc media badge
            canvas.stroke_round_rect(cx - 6, cy - 7, 12, 14, 2, color);
            canvas.fill_rect(cx - 4, cy - 4, 8, 6, with_alpha(color, 110));
            canvas.fill_rect(cx - 3, cy + 4, 6, 2, color);
        }
        SysMenuItem::FontScale | SysMenuItem::ListLayout | SysMenuItem::ShowRecentTab => {
            canvas.fill_rect(cx - 7, cy - 5, 14, 2, color);
            canvas.fill_rect(cx - 7, cy - 1, 10, 2, with_alpha(color, 190));
            canvas.fill_rect(cx - 7, cy + 3, 12, 2, with_alpha(color, 150));
        }
        SysMenuItem::SystemVolume | SysMenuItem::UiSfx | SysMenuItem::BgmToggle | SysMenuItem::BgmVolume => {
            canvas.fill_round_rect(cx - 7, cy - 3, 4, 6, 1, color);
            canvas.fill_round_rect(cx - 4, cy - 5, 4, 10, 1, color);
            canvas.fill_rect(cx + 2, cy - 3, 2, 6, color);
            canvas.fill_rect(cx + 5, cy - 5, 2, 10, with_alpha(color, 150));
        }
        SysMenuItem::MainControlsHelp
        | SysMenuItem::FastForwardRate
        | SysMenuItem::ShowFps
        | SysMenuItem::AutoSaveLoad
        | SysMenuItem::HotkeyOverview
        | SysMenuItem::HotkeyRemap
        | SysMenuItem::DpadDebounce => {
            canvas.fill_rect(cx - 7, cy - 1, 8, 2, color);
            canvas.fill_rect(cx - 4, cy - 4, 2, 8, color);
            canvas.fill_circle(cx + 4, cy - 2, 2, color);
            canvas.fill_circle(cx + 6, cy + 2, 2, color);
        }
        SysMenuItem::WifiManager | SysMenuItem::NetworkServices => {
            canvas.fill_rect(cx - 6, cy + 1, 3, 5, color);
            canvas.fill_rect(cx - 1, cy - 2, 3, 8, color);
            canvas.fill_rect(cx + 4, cy - 6, 3, 12, color);
        }
        SysMenuItem::CloudSyncProfile | SysMenuItem::CloudSyncContent => {
            // Minimal cloud silhouette
            canvas.fill_circle(cx - 3, cy, 4, with_alpha(color, 180));
            canvas.fill_circle(cx + 2, cy - 2, 5, color);
            canvas.fill_round_rect(cx - 7, cy, 14, 5, 2, color);
        }
        SysMenuItem::BluetoothManager => {
            canvas.fill_rect(cx - 1, cy - 7, 2, 14, color);
            canvas.fill_rect(cx + 1, cy - 5, 4, 2, color);
            canvas.fill_rect(cx + 1, cy + 3, 4, 2, color);
            canvas.fill_rect(cx + 3, cy - 3, 2, 6, with_alpha(color, 180));
        }
        SysMenuItem::PowerProfile | SysMenuItem::AutoSleep => {
            canvas.stroke_circle(cx, cy, 6, color);
            canvas.fill_rect(cx - 1, cy - 8, 2, 6, color);
        }
        SysMenuItem::LedControl => {
            canvas.stroke_circle(cx, cy, 6, color);
            canvas.fill_circle(cx, cy, 3, color);
        }
        SysMenuItem::ModsManager | SysMenuItem::RescanLibrary => {
            canvas.fill_round_rect(cx - 7, cy - 5, 6, 3, 1, color);
            canvas.stroke_round_rect(cx - 7, cy - 3, 14, 10, 2, color);
        }
        SysMenuItem::DateTime => {
            canvas.stroke_circle(cx, cy, 7, color);
            canvas.fill_rect(cx - 1, cy - 4, 2, 5, color);
            canvas.fill_rect(cx, cy, 4, 2, color);
        }
        SysMenuItem::About => {
            canvas.stroke_circle(cx, cy, 7, color);
            canvas.fill_circle(cx, cy - 3, 1, color);
            canvas.fill_rect(cx - 1, cy - 1, 2, 5, color);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_keycap_hint(
    canvas: &mut Canvas,
    x: i32,
    cy: i32,
    key_sz: u16,
    lbl_sz: u16,
    key: &str,
    label: &str,
    cap_bg: u32,
    is_light: bool,
    neutral_bg: u32,
    hairline: u32,
    txt_subtle: u32,
) -> i32 {
    let is_accent = cap_bg != neutral_bg;
    let kw = if key.len() <= 1 {
        28
    } else {
        (canvas.measure_text(key_sz, key) + 10).max(36)
    };
    let kh = 32;
    let cap_txt = if is_accent {
        0xFF0A_0D12
    } else if is_light {
        0xFF1E_2430
    } else {
        0xFFE6_ECF8
    };
    canvas.fill_round_rect(x, cy - kh / 2, kw, kh, kh / 2, cap_bg);
    canvas.stroke_round_rect(x, cy - kh / 2, kw, kh, kh / 2, hairline);
    canvas.draw_text_centered(x + kw / 2, cy - key_sz as i32 / 2 - 1, key_sz, cap_txt, kw - 4, key);

    let lw = canvas.measure_text(lbl_sz, label);
    canvas.draw_text(x + kw + 5, cy - lbl_sz as i32 / 2 - 1, lbl_sz, txt_subtle, lw + 4, label);
    x + kw + 5 + lw + 8
}

#[allow(clippy::too_many_arguments)]
fn render_platform_grid(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    state: &mut AppState,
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

    let mx = 48;
    let my = 46;
    let mw = 928;
    let mh = 676;
    canvas.draw_drop_shadow(mx, my, mw, mh, card_radius, shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, card_radius, card_bg);
    canvas.stroke_round_rect(mx, my, mw, mh, card_radius, hairline);

    let title_sz = theme.scaled_font(32);
    let hint_sz = theme.scaled_font(21);
    canvas.draw_text(mx + 32, my + 22, title_sz, txt_main, 260, "选择平台");
    let items: Vec<PlatformDef> = state.grid_platforms().into_iter().cloned().collect();
    let per_page = 12usize;
    let total_pages = items.len().max(1).div_ceil(per_page);
    let cur_page = (state.grid_idx / per_page) + 1;
    let count_hint = format!(
        "第 {cur_page} / {total_pages} 页 · {} 个平台 · A 确认 · B/Y 关闭",
        items.len()
    );
    let hw = canvas.measure_text(hint_sz, &count_hint);
    canvas.draw_text(mx + mw - 32 - hw, my + 28, hint_sz, txt_subtle, hw + 8, &count_hint);

    let cols = 3;
    let card_w = 276;
    let card_h = 112;
    let gap = 18;
    let start_x = mx + 32;
    let start_y = my + 86;

    let name_sz = theme.scaled_font(27);
    let dir_sz = theme.scaled_font(21);

    let page_offset = (state.grid_idx / per_page) * per_page;
    for (slot, plat) in items.iter().skip(page_offset).take(per_page).enumerate() {
        let abs_idx = page_offset + slot;
        let col = (slot % cols) as i32;
        let row = (slot / cols) as i32;
        let cx = start_x + col * (card_w + gap);
        let cy = start_y + row * (card_h + gap);
        let selected = abs_idx == state.grid_idx;
        let pcol = parse_hex_color(
            theme.resolve_silhouette_accent(&plat.id, &plat.theme_color),
            0xFF38_BDF8,
        );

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

        // Prefer real CC0 console PNG icon from /mnt/sdcard/PlatformIcons/<id>.png, else vector badge
        if let Some(icon) = state.get_platform_icon(&plat.id) {
            let icon_cloned = icon.clone();
            canvas.draw_image_fit(&icon_cloned, cx + card_w - 66, cy + (card_h - 54) / 2, 54, 54);
        } else {
            let icon_primary = if selected { sel_bar } else { pcol };
            let icon_secondary = if selected {
                with_alpha(sel_bar, 55)
            } else {
                card_bg
            };
            render_platform_media_badge(
                canvas,
                plat.media_type,
                cx + card_w - 52,
                cy + (card_h - 38) / 2,
                38,
                icon_primary,
                icon_secondary,
            );
        }

        let short_name = grid_short_name(&plat.name);
        canvas.draw_text_ellipsis(
            cx + 22,
            cy + 18,
            name_sz,
            if selected { sel_title } else { txt_main },
            card_w - 92,
            short_name,
        );
        canvas.draw_text_ellipsis(
            cx + 22,
            cy + 62,
            dir_sz,
            if selected { sel_sub } else { txt_subtle },
            card_w - 92,
            &plat.rom_dir,
        );
    }

    if total_pages > 1 {
        let track_x = mx + mw - 18;
        let track_y = start_y + 4;
        let track_h = 4 * card_h + 3 * gap - 8;
        canvas.fill_round_rect(track_x, track_y, 4, track_h, 2, with_alpha(txt_subtle, 60));
        let thumb_h = (track_h / total_pages as i32).max(48);
        let thumb_y = track_y
            + ((track_h - thumb_h) * (cur_page as i32 - 1)) / (total_pages as i32 - 1).max(1);
        canvas.fill_round_rect(track_x, thumb_y, 4, thumb_h, 2, with_alpha(txt_main, 200));

        let page_footer = format!("{cur_page} / {total_pages} 页");
        canvas.draw_text_centered(
            mx + mw / 2,
            my + mh - 38,
            theme.scaled_font(20),
            txt_subtle,
            220,
            &page_footer,
        );
    }
}

fn grid_short_name(name: &str) -> &str {
    name.split(" / ").next().unwrap_or(name)
}

fn format_compact_play_time(secs: u64) -> String {
    if secs == 0 {
        "未游玩".to_string()
    } else if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        format!("{:.1}h", secs as f64 / 3600.0)
    }
}

fn platform_hardware_spec(plat: &PlatformDef) -> String {
    let known = match plat.id.as_str() {
        "gb" => Some("GB · 160×144 · 10:9 · LR35902 · 60Hz"),
        "gbc" => Some("GBC · 160×144 · 10:9 · 8MHz LR35902 · 60Hz"),
        "gba" => Some("GBA · 240×160 · 3:2 · ARM7TDMI · 60Hz"),
        "nds" => Some("NDS · 256×192×2 · 4:3 · ARM9+ARM7 · 60Hz"),
        "psp" => Some("PSP · 480×272 · 16:9 · MIPS R4000 · 60Hz"),
        "gg" => Some("GG · 160×144 · 10:9 · Z80 3.58MHz · 60Hz"),
        "ngp" => Some("NGP · 160×152 · 20:19 · TLCS-900H · 60Hz"),
        "ws" => Some("WS · 224×144 · 14:9 · NEC V30MZ · 75Hz"),
        "wsc" => Some("WSC · 224×144 · 14:9 · NEC V30MZ · 75Hz"),
        "lynx" => Some("LYNX · 160×102 · 80:51 · Mikey 16MHz · 60Hz"),
        "vb" => Some("VB · 384×224 · 12:7 · NEC V810 · 50Hz"),
        "pokemini" => Some("MINI · 96×64 · 3:2 · S1C88 4MHz · 72Hz"),
        "pico8" => Some("PICO-8 · 128×128 · 1:1 · Fantasy Console · 60Hz"),
        "fc" => Some("FC / NES · 256×240 · 4:3 · Ricoh 2A03 · 60Hz"),
        "fds" => Some("FDS · 256×240 · 4:3 · 2A03 + Disk · 60Hz"),
        "sfc" => Some("SFC / SNES · 256×224 · 4:3 · Ricoh 5A22 · 60Hz"),
        "md" => Some("MD / GEN · 320×224 · 4:3 · M68000 + Z80 · 60Hz"),
        "pce" => Some("PCE · 256×240 · 4:3 · HuC6280 · 60Hz"),
        "supergrafx" => Some("SGX · 256×240 · 4:3 · Dual HuC6270 · 60Hz"),
        "n64" => Some("N64 · 320×240 · 4:3 · MIPS R4300i · 60Hz"),
        "ps1" => Some("PS1 · 320×240 · 4:3 · MIPS R3000A · CD-ROM"),
        "ss" => Some("SATURN · 320×224 · 4:3 · Dual SH-2 · CD-ROM"),
        "dc" => Some("DC · 640×480 · 4:3 · Hitachi SH-4 · GD-ROM"),
        "pcecd" => Some("PCE-CD · 256×240 · 4:3 · HuC6280 · CD-ROM"),
        "segacd" => Some("SEGA CD · 320×224 · 4:3 · Dual M68000 · CD-ROM"),
        "3do" => Some("3DO · 320×240 · 4:3 · ARM60 12.5MHz · CD-ROM"),
        "neogeocd" => Some("NEO·CD · 320×224 · 4:3 · M68000 · CD-ROM"),
        "pcfx" => Some("PC-FX · 256×240 · 4:3 · NEC V810 · CD-ROM"),
        "sms" => Some("SMS · 256×192 · 4:3 · Z80 3.58MHz · 60Hz"),
        "sg1000" => Some("SG-1000 · 256×192 · 4:3 · Z80 + TMS9918 · 60Hz"),
        "sega32x" => Some("32X · 320×224 · 4:3 · Dual SH-2 · 60Hz"),
        "atari2600" => Some("2600 · 160×192 · 4:3 · MOS 6507 · 60Hz"),
        "atari5200" => Some("5200 · 320×192 · 4:3 · MOS 6502C · 60Hz"),
        "atari7800" => Some("7800 · 320×240 · 4:3 · Sally 6502 · 60Hz"),
        "msx" => Some("MSX · 256×212 · 4:3 · Z80A 3.58MHz · 60Hz"),
        "dos" => Some("DOS · 320×200 · 4:3 · x86 Protected · 70Hz"),
        "scummvm" => Some("SCUMM · 320×200 · 4:3 · Point & Click Engine"),
        "fbneo" => Some("ARCADE · 4:3 · FinalBurn Neo · 60Hz"),
        "mame" => Some("ARCADE · 4:3 · MAME 2003-Plus · 60Hz"),
        "neogeo" => Some("MVS / AES · 320×224 · 4:3 · M68000 + Z80 · 60Hz"),
        "cps1" => Some("CPS-1 · 384×224 · 4:3 · M68000 10MHz · 60Hz"),
        "cps2" => Some("CPS-2 · 384×224 · 4:3 · M68000 + QSound · 60Hz"),
        "cps3" => Some("CPS-3 · 384×224 · 4:3 · Hitachi SH-2 · 60Hz"),
        "naomi" => Some("NAOMI · 640×480 · 4:3 · Hitachi SH-4 · 60Hz"),
        "ports" => Some("PORTS · 1024×768 · 4:3 · Native ARM64 Linux"),
        "flash" => Some("FLASH · Vector · Ruffle AVM · 60Hz"),
        _ => None,
    };
    if let Some(s) = known {
        s.to_string()
    } else {
        let media = match plat.media_type {
            MediaType::Cart => "Cartridge",
            MediaType::Disc => "Optical Disc",
            MediaType::Arcade => "Arcade System",
        };
        format!("{} · {media}", plat.id.to_uppercase())
    }
}

fn color_luminance(argb: u32) -> u32 {
    let r = (argb >> 16) & 0xFF;
    let g = (argb >> 8) & 0xFF;
    let b = argb & 0xFF;
    (r * 299 + g * 587 + b * 114) / 1000
}

fn sys_item_value_label(
    state: &AppState,
    theme: &ThemeScheme,
    net: Option<&NetworkSnapshot>,
    item: SysMenuItem,
) -> String {
    let active_plat_id = state
        .active_library()
        .map(|l| l.platform.id.as_str())
        .unwrap_or("global");
    match item {
        SysMenuItem::Brightness => {
            format!("◀  {}%  ▶", state.user_prefs.effective_brightness_pct())
        }
        SysMenuItem::BlueLight => {
            format!("◀  {}  ▶", state.user_prefs.display_color.blue_light.label())
        }
        SysMenuItem::AspectRatio => {
            let mode = AspectMode::from_str_lossy(
                state.user_prefs.effective_aspect_mode_str(active_plat_id),
            );
            format!("◀  {}  ▶", mode.label())
        }
        SysMenuItem::ShaderFilter => {
            let f = state.user_prefs.effective_video_filter(active_plat_id);
            format!("◀  {}  ▶", f.label())
        }
        SysMenuItem::HandheldColor => {
            format!(
                "◀  {}  ▶",
                state.user_prefs.display_color.handheld_color.label()
            )
        }
        SysMenuItem::GbPalette => {
            format!("◀  {}  ▶", state.user_prefs.display_color.gb_palette.label())
        }
        SysMenuItem::BezelOverlay => {
            if state.user_prefs.bezel_enabled {
                "◀  开启  ▶".into()
            } else {
                "◀  关闭  ▶".into()
            }
        }
        SysMenuItem::DynamicBezel => {
            if state.user_prefs.reflective_bezel {
                "◀  开启  ▶".into()
            } else {
                "◀  关闭  ▶".into()
            }
        }
        SysMenuItem::ThemeSelect => format!("◀  {}  ▶", theme.name),
        SysMenuItem::AccentMode => format!("◀  {}  ▶", state.accent_mode_label()),
        SysMenuItem::Wallpaper => format!("◀  {}  ▶", state.wallpaper_label()),
        SysMenuItem::WallpaperDim => {
            let pct = (state.user_prefs.effective_wallpaper_dim() * 100.0).round() as u8;
            format!("◀  {}%  ▶", pct)
        }
        SysMenuItem::CoverPresentation => {
            format!("◀  {}  ▶", state.cover_presentation_label())
        }
        SysMenuItem::FontScale => format!("◀  {}  ▶", state.font_scale_label()),
        SysMenuItem::ListLayout => format!("◀  {}  ▶", state.user_prefs.browse_mode.label()),
        SysMenuItem::ShowRecentTab => {
            if state.user_prefs.show_recent_tab {
                "◀  显示  ▶".into()
            } else {
                "◀  隐藏  ▶".into()
            }
        }
        SysMenuItem::SystemVolume => format!("◀  {}%  ▶", state.system_volume),
        SysMenuItem::UiSfx => {
            if state.effective_ui_sfx() {
                "◀  开启  ▶".into()
            } else {
                "◀  关闭  ▶".into()
            }
        }
        SysMenuItem::BgmToggle => {
            if state.user_prefs.bgm_enabled {
                "◀  开启  ▶".into()
            } else {
                "◀  关闭  ▶".into()
            }
        }
        SysMenuItem::BgmVolume => {
            format!("◀  {}%  ▶", state.user_prefs.effective_bgm_volume())
        }
        SysMenuItem::MainControlsHelp => "A 查看 ›".into(),
        SysMenuItem::FastForwardRate => {
            format!("◀  {}×  ▶", state.user_prefs.effective_fast_forward_speed())
        }
        SysMenuItem::ShowFps => {
            if state.user_prefs.show_fps {
                "◀  开启  ▶".into()
            } else {
                "◀  关闭  ▶".into()
            }
        }
        SysMenuItem::AutoSaveLoad => {
            let on = state.user_prefs.auto_save_state && state.user_prefs.auto_load_state;
            if on {
                "◀  开启  ▶".into()
            } else {
                "◀  关闭  ▶".into()
            }
        }
        SysMenuItem::HotkeyOverview => "A 查看 ›".into(),
        SysMenuItem::HotkeyRemap => "Web 端 / 游戏内设置 ›".into(),
        SysMenuItem::DpadDebounce => format!("◀  {}  ▶", state.user_prefs.dpad_debounce.label()),
        SysMenuItem::WifiManager => {
            if let Some(ssid) = net.and_then(|n| n.wifi_ssid.as_deref()) {
                format!("{ssid} ›")
            } else {
                "A 进入管理 ›".into()
            }
        }
        SysMenuItem::CloudSyncProfile => format!("◀  {}  ▶", state.cloud_profile_label()),
        SysMenuItem::CloudSyncContent => format!("◀  {}  ▶", state.cloud_sync_content_label()),
        SysMenuItem::NetworkServices => {
            if let Some(addr) = state.web_listen_addr.as_deref() {
                format!("http://{addr} ›")
            } else {
                "未联网 ›".into()
            }
        }
        SysMenuItem::BluetoothManager => {
            if net.is_some_and(|n| n.bt_powered) {
                "已开启 ›".into()
            } else {
                "A 进入管理 ›".into()
            }
        }
        SysMenuItem::PowerProfile => format!("◀  {}  ▶", state.user_prefs.perf_profile.label()),
        SysMenuItem::AutoSleep => format!("◀  {}  ▶", state.sleep_timeout_label()),
        SysMenuItem::LedControl => {
            if state.user_prefs.led_enabled {
                format!(
                    "◀  开 · {} · 亮度 {}/4  ▶",
                    state.led_source_label(),
                    state.user_prefs.effective_led_brightness()
                )
            } else {
                "◀  已关闭  ▶".into()
            }
        }
        SysMenuItem::ModsManager => format!("{} 个核心 Mod · A 查看 ›", state.core_mods.len()),
        SysMenuItem::RescanLibrary => "A 立即扫描 ›".into(),
        SysMenuItem::DateTime => "A 查看系统时间 ›".into(),
        SysMenuItem::About => format!("v{} ›", env!("CARGO_PKG_VERSION")),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_system_menu(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    state: &AppState,
    sys: &SystemStatus,
    net: Option<&NetworkSnapshot>,
    card_bg: u32,
    _surface: u32,
    badge_bg: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    divider: u32,
    hairline: u32,
    is_light: bool,
) {
    // Keep persistent top status bar (y = 0..56) visible above the settings panel
    let top_bar_bg = if is_light {
        with_alpha(card_bg, 244)
    } else {
        0xF00B_0E14
    };
    canvas.fill_rect(0, 0, SCREEN_W as i32, 56, top_bar_bg);
    canvas.fill_rect(0, 56, SCREEN_W as i32, 1, with_alpha(divider, 180));

    let hdr_sz = theme.scaled_font(26);
    canvas.fill_circle(34, 28, 6, accent);
    let top_title = match state.sys_menu.active_category {
        Some(cat) => format!("设置  ›  {}", cat.title()),
        None => "系统设置".to_string(),
    };
    canvas.draw_text(50, 15, hdr_sz, txt_main, 460, &top_title);
    render_status_cluster(canvas, theme, state, sys, badge_bg, txt_main, txt_subtle, accent);

    // Scrim below top status bar
    let scrim = if is_light { 0xC8F0_ECE4 } else { 0xD807_090E };
    canvas.fill_rect(0, 57, SCREEN_W as i32, SCREEN_H as i32 - 57, scrim);

    // Main settings panel: 952 x 676 at y = 60..736
    let mx = 36;
    let my = 60;
    let mw = 952;
    let mh = 676;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, with_alpha(card_bg, 238));
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let hint_sz = theme.scaled_font(19);
    let bt_available = net.map(|n| n.bt_available).unwrap_or(true);

    if let Some(cat) = state.sys_menu.active_category {
        // Level 2: Category items with left-side vector icons
        let items = SysMenuItem::items_for_category(cat, bt_available);
        let vis_rows = 7usize;
        let row_h = 78;
        let start_y = my + 24;
        let lbl_sz = theme.scaled_font(25);
        let val_sz = theme.scaled_font(21);
        let grp_sz = theme.scaled_font(18);
        let scroll = state
            .sys_menu
            .item_scroll
            .min(items.len().saturating_sub(vis_rows));
        let end = (scroll + vis_rows).min(items.len());

        for (slot, idx) in (scroll..end).enumerate() {
            let item = items[idx];
            let ry = start_y + slot as i32 * row_h;
            let selected = idx == state.sys_menu.item_idx;
            if selected {
                draw_borderless_selection_row(
                    canvas,
                    mx + 24,
                    ry,
                    mw - 48,
                    row_h - 8,
                    accent,
                    is_light,
                    false,
                    false,
                    None,
                    0,
                    false,
                );
            }
            let lcol = if selected { txt_main } else { txt_subtle };
            let vcol = if selected { accent } else { txt_subtle };
            let icon_col = if selected { accent } else { txt_subtle };
            draw_item_icon(canvas, item, mx + 44, ry + (row_h - 8 - 28) / 2, 28, icon_col);

            let val = sys_item_value_label(state, theme, net, item);
            if let Some(grp) = item.group_header() {
                canvas.draw_text(mx + 84, ry + 8, grp_sz, accent, 260, grp);
                canvas.draw_text_ellipsis(mx + 84, ry + 34, lbl_sz, lcol, 390, item.label());
            } else {
                let ty = ry + (row_h - 8 - lbl_sz as i32) / 2;
                canvas.draw_text_ellipsis(mx + 84, ty, lbl_sz, lcol, 390, item.label());
            }
            let vw = canvas.measure_text(val_sz, &val).min(380);
            let vy = ry + (row_h - 8 - val_sz as i32) / 2;
            canvas.draw_text_ellipsis(mx + mw - 44 - vw, vy, val_sz, vcol, 380, &val);
        }

        if items.len() > vis_rows {
            let track_x = mx + mw - 16;
            let track_y = start_y + 4;
            let track_h = vis_rows as i32 * row_h - 12;
            canvas.fill_round_rect(track_x, track_y, 4, track_h, 2, with_alpha(txt_subtle, 55));
            let thumb_h = ((track_h * vis_rows as i32) / items.len() as i32).max(48);
            let max_scroll = items.len().saturating_sub(vis_rows).max(1);
            let thumb_y = track_y + ((track_h - thumb_h) * scroll as i32) / max_scroll as i32;
            canvas.fill_round_rect(track_x, thumb_y, 4, thumb_h, 2, with_alpha(accent, 210));
        }

        canvas.fill_rect(mx + 24, my + mh - 60, mw - 48, 1, with_alpha(divider, 150));
        canvas.draw_text(
            mx + 28,
            my + mh - 42,
            hint_sz,
            txt_subtle,
            mw - 56,
            "[◀▶ / A] 调整或确认   ·   [B] 返回分类   ·   [BACK] 关闭设置",
        );
    } else {
        // Level 1: 6 top-level categories with left-side vector icons (1 page, zero scroll)
        let row_h = 92;
        let start_y = my + 24;
        let cat_sz = theme.scaled_font(28);
        let sub_sz = theme.scaled_font(20);
        let chev_sz = theme.scaled_font(26);

        for (idx, cat) in SysCategory::ALL.iter().enumerate() {
            let ry = start_y + idx as i32 * row_h;
            let selected = idx == state.sys_menu.category_idx;
            if selected {
                draw_borderless_selection_row(
                    canvas,
                    mx + 24,
                    ry,
                    mw - 48,
                    row_h - 10,
                    accent,
                    is_light,
                    false,
                    false,
                    None,
                    0,
                    false,
                );
            }
            let lcol = if selected { txt_main } else { txt_subtle };
            let scol = if selected { accent } else { txt_subtle };
            draw_category_icon(canvas, *cat, mx + 46, ry + (row_h - 10 - 38) / 2, 38, scol);
            canvas.draw_text(mx + 98, ry + 14, cat_sz, lcol, 360, cat.title());
            canvas.draw_text_ellipsis(mx + 98, ry + 48, sub_sz, txt_subtle, mw - 230, cat.subtitle());
            let count = SysMenuItem::items_for_category(*cat, bt_available).len();
            let badge = format!("{count} 项  ›");
            let bw = canvas.measure_text(chev_sz, &badge);
            let by = ry + (row_h - 10 - chev_sz as i32) / 2;
            canvas.draw_text(mx + mw - 46 - bw, by, chev_sz, scol, bw + 8, &badge);
        }

        canvas.fill_rect(mx + 24, my + mh - 60, mw - 48, 1, with_alpha(divider, 150));
        canvas.draw_text(
            mx + 28,
            my + mh - 42,
            hint_sz,
            txt_subtle,
            520,
            "[A] 进入分类   ·   [B / BACK] 关闭设置",
        );
        if let Some(addr) = state.web_listen_addr.as_deref() {
            let web_s = format!("Web 管理: http://{addr}");
            let ww = canvas.measure_text(hint_sz, &web_s);
            canvas.draw_text(mx + mw - 28 - ww, my + mh - 42, hint_sz, accent, ww + 8, &web_s);
        } else {
            let web_s = "Web 管理: 未联网";
            let ww = canvas.measure_text(hint_sz, web_s);
            canvas.draw_text(mx + mw - 28 - ww, my + mh - 42, hint_sz, txt_subtle, ww + 8, web_s);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_info_modal(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    title: &str,
    lines: &[String],
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    _txt_subtle: u32,
    accent: u32,
    divider: u32,
    hairline: u32,
    is_light: bool,
) {
    let scrim = if is_light { 0xC8F0_ECE4 } else { 0xD807_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mw = 780;
    let mh = 540;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, card_bg);
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(28);
    let line_sz = theme.scaled_font(22);
    let hint_sz = theme.scaled_font(19);
    canvas.draw_text_ellipsis(mx + 30, my + 22, title_sz, txt_main, mw - 60, title);
    canvas.fill_rect(mx + 28, my + 66, mw - 56, 1, with_alpha(divider, 160));

    let mut ly = my + 84;
    for line in lines.iter().take(10) {
        canvas.fill_round_rect(mx + 28, ly, mw - 56, 36, 8, with_alpha(surface, 150));
        canvas.draw_text_ellipsis(mx + 42, ly + 6, line_sz, txt_main, mw - 84, line);
        ly += 40;
    }

    canvas.fill_rect(mx + 28, my + mh - 56, mw - 56, 1, with_alpha(divider, 150));
    canvas.draw_text_centered(
        mx + mw / 2,
        my + mh - 38,
        hint_sz,
        accent,
        mw - 56,
        "[A / B / BACK] 关闭",
    );
}

/// Shared 3-item Long-Press Power Menu modal (used by both main UI and in-game).
/// Strictly 3 items: `重启`, `关机` (default index 1, red bar), `休眠`.
pub(crate) fn render_power_menu_modal(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    selected_idx: usize,
    battery_pct: Option<u8>,
    accent: u32,
) {
    let is_light = theme.variant == ThemeVariant::Light;
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_subtle = if is_light { 0xFF4B_5563 } else { 0xFF9B_A5B7 };
    let divider = parse_hex_color(&theme.divider_color, 0xFF26_2E3F);
    let hairline = with_alpha(
        if is_light { 0x0000_0000 } else { 0x00FF_FFFF },
        (theme.hairline_alpha.clamp(0.0, 1.0) * 255.0) as u8,
    );

    let scrim = if is_light { 0xC8F0_ECE4 } else { 0xDC07_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mw = 480;
    let mh = 368;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, 18, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, 18, with_alpha(card_bg, 248));
    canvas.stroke_round_rect(mx, my, mw, mh, 18, hairline);

    let title_sz = theme.scaled_font(28);
    let bat_sz = theme.scaled_font(20);
    canvas.draw_text(mx + 28, my + 20, title_sz, txt_main, 160, "电源");
    let bat_label = match battery_pct {
        Some(pct) => format!("电量 {pct}%"),
        None => "电源选项".to_string(),
    };
    let bw = canvas.measure_text(bat_sz, &bat_label);
    canvas.draw_text(mx + mw - 28 - bw, my + 25, bat_sz, txt_subtle, bw + 8, &bat_label);
    canvas.fill_rect(mx + 24, my + 62, mw - 48, 1, with_alpha(divider, 160));

    let row_h = 78;
    let start_y = my + 76;
    let lbl_sz = theme.scaled_font(26);
    let sub_sz = theme.scaled_font(18);
    let red_col = 0xFFEF_4444;

    for (idx, act) in PowerAction::ALL.iter().enumerate() {
        let ry = start_y + idx as i32 * row_h;
        let selected = idx == selected_idx;
        let bar_col = if act.is_destructive() { red_col } else { accent };
        if selected {
            draw_borderless_selection_row(
                canvas,
                mx + 20,
                ry,
                mw - 40,
                row_h - 8,
                bar_col,
                is_light,
                false,
                false,
                None,
                0,
                false,
            );
        }
        let lcol = if selected {
            if act.is_destructive() { red_col } else { txt_main }
        } else {
            txt_subtle
        };
        canvas.draw_text(mx + 44, ry + 10, lbl_sz, lcol, mw - 88, act.label());
        canvas.draw_text_ellipsis(mx + 44, ry + 42, sub_sz, txt_subtle, mw - 88, act.subtitle());
    }

    canvas.fill_rect(mx + 24, my + mh - 48, mw - 48, 1, with_alpha(divider, 150));
    canvas.draw_text_centered(
        mx + mw / 2,
        my + mh - 34,
        theme.scaled_font(18),
        txt_subtle,
        mw - 48,
        "[A] 确认执行   ·   [B / BACK] 取消",
    );
}

#[allow(clippy::too_many_arguments)]
fn render_network_modal(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    state: &AppState,
    net: Option<&NetworkSnapshot>,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    divider: u32,
    hairline: u32,
    is_light: bool,
) {
    let scrim = if is_light { 0xC8F0_ECE4 } else { 0xD407_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mw = 800;
    let mh = 610;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, card_bg);
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(26);
    let hint_sz = theme.scaled_font(18);
    let lbl_sz = theme.scaled_font(22);
    let val_sz = theme.scaled_font(19);

    if state.network_page == NetworkPage::WifiOsk {
        if let Some(osk) = &state.wifi_osk {
            let mode_lbl = osk.mode_label();
            let mode_w = canvas.measure_text(hint_sz, mode_lbl) + 22;
            canvas.draw_text_ellipsis(
                mx + 28,
                my + 20,
                title_sz,
                txt_main,
                mw - 84 - mode_w,
                &format!("输入密码: {}", osk.target_ssid),
            );
            canvas.fill_round_rect(mx + mw - 28 - mode_w, my + 20, mode_w, 30, 10, with_alpha(accent, 42));
            canvas.stroke_round_rect(mx + mw - 28 - mode_w, my + 20, mode_w, 30, 10, with_alpha(accent, 190));
            canvas.draw_text_centered(
                mx + mw - 28 - mode_w / 2,
                my + 25,
                hint_sz,
                accent,
                mode_w - 6,
                mode_lbl,
            );

            let box_y = my + 66;
            canvas.fill_round_rect(mx + 28, box_y, mw - 56, 50, 10, surface);
            canvas.stroke_round_rect(mx + 28, box_y, mw - 56, 50, 10, with_alpha(accent, 190));
            let masked: String = if osk.input.is_empty() {
                "方向键选字 · A 输入 · B 退格 · Y 大小写 · X 符号".to_string()
            } else {
                osk.input.clone()
            };
            let col = if osk.input.is_empty() { txt_subtle } else { txt_main };
            canvas.draw_text_ellipsis(mx + 42, box_y + 13, lbl_sz, col, mw - 84, &masked);

            let rows = osk.rows();
            let grid_y = my + 134;
            for (r_idx, keys) in rows.iter().enumerate() {
                let cols = keys.len() as i32;
                let key_gap = 8;
                let key_w = (mw - 56 - key_gap * (cols - 1)) / cols;
                let key_h = 84;
                let ky = grid_y + r_idx as i32 * (key_h + 12);
                for (c_idx, &k_lbl) in keys.iter().enumerate() {
                    let kx = mx + 28 + c_idx as i32 * (key_w + key_gap);
                    let sel = r_idx == osk.row && c_idx == osk.col;
                    let bg = if sel { with_alpha(accent, 230) } else { surface };
                    let fg = if sel { 0xFF0B_0E14 } else { txt_main };
                    canvas.fill_round_rect(kx, ky, key_w, key_h, 10, bg);
                    canvas.stroke_round_rect(kx, ky, key_w, key_h, 10, hairline);
                    canvas.draw_text_centered(
                        kx + key_w / 2,
                        ky + (key_h - lbl_sz as i32) / 2,
                        lbl_sz,
                        fg,
                        key_w - 8,
                        k_lbl,
                    );
                }
            }

            let foot = "[A]输入  [B]退格  [Y]大小写  [X]符号  [SEL]空格  [START]确认  [BACK]取消";
            canvas.draw_text_ellipsis(mx + 28, my + mh - 40, hint_sz, txt_subtle, mw - 56, foot);
        }
        return;
    }

    let Some(snap) = net else {
        return;
    };

    if state.network_page == NetworkPage::Wifi {
        canvas.draw_text(mx + 28, my + 20, title_sz, txt_main, 240, "Wi-Fi 网络");
        let status_txt = if let Some(busy) = &snap.busy_msg {
            busy.clone()
        } else if let Some(ssid) = &snap.wifi_ssid {
            match &snap.wifi_ip {
                Some(ip) => format!("已连 {ssid} ({ip})"),
                None => format!("已连 {ssid}"),
            }
        } else if !snap.wifi_available {
            "未检测到 Wi-Fi 工具".to_string()
        } else if !snap.wifi_enabled {
            "Wi-Fi 已关闭".to_string()
        } else {
            "未连接".to_string()
        };
        let sw = canvas.measure_text(hint_sz, &status_txt).min(420);
        canvas.draw_text_ellipsis(mx + mw - 28 - sw, my + 24, hint_sz, accent, 420, &status_txt);
        canvas.fill_rect(mx + 28, my + 62, mw - 56, 1, with_alpha(divider, 160));

        let total = 2 + snap.wifi_networks.len();
        let (ws, we) = visible_window(total, state.wifi_idx, 7);
        let row_h = 52;
        let start_y = my + 74;
        for (vis_i, idx) in (ws..we).enumerate() {
            let ry = start_y + vis_i as i32 * row_h;
            let sel = idx == state.wifi_idx;
            if sel {
                draw_borderless_selection_row(
                    canvas,
                    mx + 24,
                    ry,
                    mw - 48,
                    row_h - 6,
                    accent,
                    is_light,
                    false,
                    false,
                    None,
                    0,
                    false,
                );
            }
            let (secured, left, right) = match idx {
                0 => (
                    false,
                    "Wi-Fi 开关".to_string(),
                    if snap.wifi_enabled { "开启 (A 切换)" } else { "关闭 (A 切换)" }.to_string(),
                ),
                1 => (false, "重新扫描附近网络".to_string(), "A 扫描".to_string()),
                _ => {
                    let net_item = &snap.wifi_networks[idx - 2];
                    let tag = if net_item.connected {
                        "✓ 已连接 (Y 断开)"
                    } else if net_item.saved {
                        "已保存 (A 连接 / X 忘记)"
                    } else {
                        "A 连接"
                    };
                    (
                        net_item.is_secured(),
                        net_item.ssid.clone(),
                        format!("{}% · {tag}", net_item.signal),
                    )
                }
            };
            let lcol = if sel { txt_main } else { txt_subtle };
            let rcol = if sel { accent } else { txt_subtle };
            let text_x = if secured {
                draw_padlock_icon(
                    canvas,
                    mx + 42,
                    ry + 15,
                    lcol,
                    if sel { surface } else { card_bg },
                );
                mx + 62
            } else {
                mx + 42
            };
            let max_left_w = if secured { 350 } else { 370 };
            canvas.draw_text_ellipsis(text_x, ry + 11, lbl_sz, lcol, max_left_w, &left);
            let rw = canvas.measure_text(val_sz, &right).min(300);
            canvas.draw_text_ellipsis(mx + mw - 42 - rw, ry + 13, val_sz, rcol, 300, &right);
        }

        let svc_y = my + mh - 108;
        canvas.fill_round_rect(mx + 24, svc_y, mw - 48, 58, 10, surface);
        canvas.stroke_round_rect(mx + 24, svc_y, mw - 48, 58, 10, hairline);
        let ip_str = snap
            .wifi_ip
            .as_deref()
            .or_else(|| {
                state
                    .web_listen_addr
                    .as_deref()
                    .and_then(|s| s.split(':').next())
            })
            .unwrap_or("未联网");
        let (smb_on, ftp_port, ftp_on, ssh_on) = if let Some(ref mgr) = state.net_services {
            let s = mgr.snapshot(ip_str);
            (s.smb.running, s.ftp.port, s.ftp.running, s.ssh.running)
        } else {
            (
                state.user_prefs.smb_enabled,
                21,
                state.user_prefs.ftp_enabled,
                state.user_prefs.ssh_enabled,
            )
        };
        let fmt_st = |on: bool| if on { "开" } else { "关" };
        let line1 = format!("共享服务 (Web端开关) · IP: {ip_str} · 账密: root / root");
        let line2 = format!(
            "SMB(445): {}  ·  FTP({ftp_port}): {}  ·  SSH(22): {}",
            fmt_st(smb_on),
            fmt_st(ftp_on),
            fmt_st(ssh_on)
        );
        let svc_sz = theme.scaled_font(18);
        canvas.draw_text_ellipsis(mx + 40, svc_y + 7, svc_sz, txt_main, mw - 80, &line1);
        canvas.draw_text_ellipsis(mx + 40, svc_y + 32, svc_sz, accent, mw - 80, &line2);

        let foot = snap
            .last_result
            .as_deref()
            .unwrap_or("A 确认 · X 忘记已保存 · Y 断开 · B 返回");
        canvas.draw_text_ellipsis(mx + 28, my + mh - 38, hint_sz, txt_subtle, mw - 56, foot);
    } else if state.network_page == NetworkPage::Bluetooth {
        canvas.draw_text(mx + 28, my + 20, title_sz, txt_main, 240, "蓝牙设备");
        let status_txt = if let Some(busy) = &snap.busy_msg {
            busy.clone()
        } else if !snap.bt_available {
            "当前固件未启用蓝牙".to_string()
        } else if snap.bt_powered {
            "蓝牙已开启".to_string()
        } else {
            "蓝牙已关闭".to_string()
        };
        let sw = canvas.measure_text(hint_sz, &status_txt).min(380);
        canvas.draw_text_ellipsis(mx + mw - 28 - sw, my + 24, hint_sz, accent, 380, &status_txt);
        canvas.fill_rect(mx + 28, my + 62, mw - 56, 1, with_alpha(divider, 160));

        let total = 2 + snap.bt_devices.len();
        let (ws, we) = visible_window(total, state.bt_idx, 9);
        let row_h = 52;
        let start_y = my + 74;
        for (vis_i, idx) in (ws..we).enumerate() {
            let ry = start_y + vis_i as i32 * row_h;
            let sel = idx == state.bt_idx;
            if sel {
                draw_borderless_selection_row(
                    canvas,
                    mx + 24,
                    ry,
                    mw - 48,
                    row_h - 6,
                    accent,
                    is_light,
                    false,
                    false,
                    None,
                    0,
                    false,
                );
            }
            let (left, right) = match idx {
                0 => (
                    "蓝牙电源".to_string(),
                    if !snap.bt_available {
                        "当前固件不支持"
                    } else if snap.bt_powered {
                        "开启 (A 切换)"
                    } else {
                        "关闭 (A 切换)"
                    }
                    .to_string(),
                ),
                1 => ("扫描附近蓝牙设备".to_string(), "A 扫描".to_string()),
                _ => {
                    let dev = &snap.bt_devices[idx - 2];
                    let state_str = if dev.connected {
                        "✓ 已连接 (A 断开)"
                    } else if dev.paired {
                        "已配对 (A 连接 / X 移除)"
                    } else {
                        "未配对 (A 配对连接)"
                    };
                    (dev.name.clone(), state_str.to_string())
                }
            };
            let lcol = if sel { txt_main } else { txt_subtle };
            let rcol = if sel { accent } else { txt_subtle };
            canvas.draw_text_ellipsis(mx + 42, ry + 11, lbl_sz, lcol, 370, &left);
            let rw = canvas.measure_text(val_sz, &right).min(300);
            canvas.draw_text_ellipsis(mx + mw - 42 - rw, ry + 13, val_sz, rcol, 300, &right);
        }
        let foot = snap
            .last_result
            .as_deref()
            .unwrap_or("A 配对/连接/断开 · X 移除设备 · B 返回");
        canvas.draw_text_ellipsis(mx + 28, my + mh - 38, hint_sz, txt_subtle, mw - 56, foot);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_volume_osd(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    vol: u8,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
) {
    let bw = 340;
    let bh = 46;
    let bx = (SCREEN_W as i32 - bw) / 2;
    let by = 14;
    canvas.draw_drop_shadow(bx, by, bw, bh, 23, theme.shadow_strength);
    canvas.fill_round_rect(bx, by, bw, bh, 23, card_bg);
    canvas.stroke_round_rect(bx, by, bw, bh, 23, with_alpha(accent, 190));

    let lbl_sz = theme.scaled_font(19);
    let ty = by + (bh - lbl_sz as i32) / 2;
    canvas.draw_text(bx + 20, ty, lbl_sz, txt_subtle, 60, "音量");

    let bar_x = bx + 76;
    let bar_w = 186;
    let bar_h = 8;
    let bar_y = by + (bh - bar_h) / 2;
    canvas.fill_round_rect(bar_x, bar_y, bar_w, bar_h, 4, surface);
    let fill_w = ((bar_w * vol as i32) / 100).max(if vol > 0 { 6 } else { 0 });
    if fill_w > 0 {
        canvas.fill_round_rect(bar_x, bar_y, fill_w, bar_h, 4, accent);
    }

    let pct_s = format!("{vol}%");
    let pw = canvas.measure_text(lbl_sz, &pct_s);
    canvas.draw_text(bx + bw - 20 - pw, ty, lbl_sz, txt_main, pw + 6, &pct_s);
}

#[allow(clippy::too_many_arguments)]
fn render_disc_select_modal(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    ds: &DiscSelectState,
    card_bg: u32,
    _surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    divider: u32,
    hairline: u32,
) {
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, with_alpha(0x0000_0000, 165));
    let row_h = 56;
    let visible = ds.options.len().clamp(1, 6);
    let mw = 620;
    let mh = 114 + visible as i32 * row_h;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;

    canvas.draw_drop_shadow(mx, my, mw, mh, 18, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, 18, card_bg);
    canvas.stroke_round_rect(mx, my, mw, mh, 18, hairline);

    let title_sz = theme.scaled_font(26);
    let hint_sz = theme.scaled_font(18);
    canvas.draw_text(mx + 28, my + 22, title_sz, txt_main, 260, "选择光盘启动");
    let hint = "A 启动 · B 取消";
    let hw = canvas.measure_text(hint_sz, hint);
    canvas.draw_text(mx + mw - 28 - hw, my + 28, hint_sz, txt_subtle, hw + 10, hint);
    canvas.fill_rect(mx + 26, my + 66, mw - 52, 1, with_alpha(divider, 160));

    let (start, end) = visible_window(ds.options.len(), ds.selected_idx, visible);
    let opt_sz = theme.scaled_font(22);
    let is_light = theme.variant == ThemeVariant::Light;
    for (slot, idx) in (start..end).enumerate() {
        let opt = &ds.options[idx];
        let ry = my + 82 + slot as i32 * row_h;
        let selected = idx == ds.selected_idx;
        if selected {
            draw_borderless_selection_row(
                canvas,
                mx + 22,
                ry,
                mw - 44,
                row_h - 6,
                accent,
                is_light,
                false,
                false,
                None,
                0,
                false,
            );
        }
        let col = if selected { txt_main } else { txt_subtle };
        let ty = ry + (row_h - 6 - opt_sz as i32) / 2;
        canvas.draw_text_ellipsis(mx + 44, ty, opt_sz, col, mw - 80, &opt.label);
    }
}

/// Detect consecutive rapid cursor steps (<= 280 ms apart) and hold rapid-scroll damping
/// for 160 ms after the last step so list typography stays calm without flashing during fast scroll.
fn update_rapid_scroll_damping(move_stamp: Instant) -> bool {
    thread_local! {
        static LAST_STAMP: Cell<Option<Instant>> = const { Cell::new(None) };
        static RAPID_UNTIL: Cell<Option<Instant>> = const { Cell::new(None) };
    }
    let now = Instant::now();
    LAST_STAMP.with(|last| {
        RAPID_UNTIL.with(|until| {
            let prev = last.get();
            if prev != Some(move_stamp) {
                if let Some(p) = prev {
                    if move_stamp.saturating_duration_since(p) <= Duration::from_millis(280) {
                        until.set(Some(now + Duration::from_millis(160)));
                    }
                }
                last.set(Some(move_stamp));
            }
            let active = until.get().is_some_and(|u| now < u);
            if !active {
                until.set(None);
            }
            active
        })
    })
}

/// Fill a horizontal gradient rectangle whose alpha fades smoothly from `start_alpha` at `x`
/// to `end_alpha` at `x + w - 1` using a quadratic ease-out curve when fading down.
#[allow(clippy::too_many_arguments)]
fn fill_horizontal_fade_rect(
    canvas: &mut Canvas,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: u32,
    start_alpha: u8,
    end_alpha: u8,
) {
    if w <= 0 || h <= 0 || (start_alpha == 0 && end_alpha == 0) {
        return;
    }
    let x0 = x.max(0) as usize;
    let y0 = y.max(0) as usize;
    let x1 = (x + w).min(SCREEN_W as i32).max(0) as usize;
    let y1 = (y + h).min(SCREEN_H as i32).max(0) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let rgb = color & 0x00FF_FFFF;
    let denom = (w - 1).max(1) as f32;
    let sa = start_alpha as f32;
    let ea = end_alpha as f32;
    let mut col_colors = [0u32; SCREEN_W];
    for (px, slot) in col_colors.iter_mut().enumerate().take(x1).skip(x0) {
        let t = ((px as i32 - x) as f32 / denom).clamp(0.0, 1.0);
        let a_f = if sa >= ea {
            let inv = 1.0 - t;
            ea + (sa - ea) * inv * inv
        } else {
            sa + (ea - sa) * t
        };
        let a = a_f.round().clamp(0.0, 255.0) as u32;
        *slot = (a << 24) | rgb;
    }
    for py in y0..y1 {
        let row = py * SCREEN_W;
        for (px, &src) in col_colors.iter().enumerate().take(x1).skip(x0) {
            let a = src >> 24;
            if a == 0 {
                continue;
            }
            if a == 255 {
                canvas.pixels[row + px] = src;
            } else {
                canvas.pixels[row + px] = blend_pixel(canvas.pixels[row + px], src);
            }
        }
    }
}

/// Scheme D borderless selection highlight: soft left-bleed horizontal fade ribbon,
/// sleek left accent anchor with subtle halo, and optional fading underline that softens
/// during rapid scrolling.
#[allow(clippy::too_many_arguments)]
fn draw_borderless_selection_row(
    canvas: &mut Canvas,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    accent: u32,
    is_light: bool,
    has_wallpaper: bool,
    bleed_left: bool,
    underline_x: Option<i32>,
    underline_w: i32,
    rapid_scrolling: bool,
) {
    let (ribbon_x, ribbon_w, bar_x) = if bleed_left {
        (0, (x + w + 28).min(SCREEN_W as i32), 0)
    } else {
        (x, w, x)
    };
    if has_wallpaper {
        fill_horizontal_fade_rect(canvas, ribbon_x, y, ribbon_w, h, 0x0000_0000, 72, 0);
    }
    let start_alpha = if has_wallpaper {
        50
    } else if is_light {
        34
    } else {
        38
    };
    fill_horizontal_fade_rect(canvas, ribbon_x, y, ribbon_w, h, accent, start_alpha, 0);

    let bar_pad = (h / 6).clamp(8, 14);
    let bar_h = (h - bar_pad * 2).max(16);
    canvas.fill_round_rect(bar_x, y + bar_pad, 4, bar_h, 2, accent);
    canvas.fill_rect(bar_x + 4, y + bar_pad + 2, 2, (bar_h - 4).max(8), with_alpha(accent, 75));

    if let Some(ux) = underline_x {
        if underline_w > 0 {
            let line_alpha = if rapid_scrolling { 42 } else { 160 };
            fill_horizontal_fade_rect(canvas, ux, y + h - 4, underline_w, 2, accent, line_alpha, 0);
        }
    }
}

fn render_jump_osd(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    letter: &str,
    card_bg: u32,
    txt_main: u32,
    accent: u32,
) {
    let bw = 128;
    let bh = 128;
    let bx = (SCREEN_W as i32 - bw) / 2;
    let by = (SCREEN_H as i32 - bh) / 2;
    canvas.draw_drop_shadow(bx, by, bw, bh, 22, theme.shadow_strength);
    canvas.fill_round_rect(bx, by, bw, bh, 22, with_alpha(card_bg, 238));
    canvas.stroke_round_rect(bx, by, bw, bh, 22, with_alpha(accent, 210));
    let sz = theme.scaled_font(60);
    canvas.draw_text_centered(
        bx + bw / 2,
        by + (bh - sz as i32) / 2 - 4,
        sz,
        txt_main,
        bw - 16,
        letter,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use flux_core::{PlatformCategory, RunnerKind};

    fn dummy_plat(id: &str, media: MediaType) -> PlatformDef {
        PlatformDef {
            id: id.to_string(),
            name: id.to_uppercase(),
            category: PlatformCategory::Handheld,
            media_type: media,
            theme_color: "#38BDF8".to_string(),
            led_color: "cyan".to_string(),
            rom_dir: id.to_uppercase(),
            extensions: vec![],
            runner: RunnerKind::Retroarch,
            core: "mgba_libretro.so".to_string(),
            args: vec![],
            env: Default::default(),
            wayland: false,
            save_rule: None,
            perf_profile: None,
        }
    }

    #[test]
    fn compact_play_time_formats_cleanly() {
        assert_eq!(format_compact_play_time(0), "未游玩");
        assert_eq!(format_compact_play_time(42), "42s");
        assert_eq!(format_compact_play_time(780), "13m");
        assert_eq!(format_compact_play_time(5400), "1.5h");
    }

    #[test]
    fn hardware_spec_covers_known_and_custom_platforms() {
        assert!(platform_hardware_spec(&dummy_plat("gba", MediaType::Cart)).contains("240×160"));
        assert!(platform_hardware_spec(&dummy_plat("ps1", MediaType::Disc)).contains("R3000A"));
        assert_eq!(
            platform_hardware_spec(&dummy_plat("custom99", MediaType::Cart)),
            "CUSTOM99 · Cartridge"
        );
    }

    #[test]
    fn horizontal_fade_rect_dissolves_monotonically_to_right() {
        let mut canvas = Canvas::new();
        canvas.pixels.fill(0xFF00_0000);
        fill_horizontal_fade_rect(&mut canvas, 10, 20, 200, 16, 0x00FF_FFFF, 128, 0);
        let left_r = (canvas.pixels[24 * SCREEN_W + 10] >> 16) & 0xFF;
        let mid_r = (canvas.pixels[24 * SCREEN_W + 110] >> 16) & 0xFF;
        let right_r = (canvas.pixels[24 * SCREEN_W + 209] >> 16) & 0xFF;
        assert!(left_r > 100, "expected strong left alpha, got {left_r}");
        assert!(mid_r > 10 && mid_r < left_r, "expected smooth mid fade, got {mid_r}");
        assert_eq!(right_r, 0, "expected right edge fully transparent");
    }

    #[test]
    fn rapid_scroll_damping_engages_on_quick_consecutive_moves() {
        let t0 = Instant::now();
        // First cold step does not trigger rapid-scroll damping
        assert!(!update_rapid_scroll_damping(t0));
        // Second step within 280 ms engages damping
        assert!(update_rapid_scroll_damping(t0 + Duration::from_millis(80)));
    }
}
