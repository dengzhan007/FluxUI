//! Editorial Dark / Paper magazine renderer, status cluster, keycap bar,
//! platform grid, folder browse view, and cross-platform search overlay.

use super::network::NetworkSnapshot;
use super::silhouettes::{render_platform_media_badge, render_tactile_media};
use super::state::{
    AppState, BgCache, BrowseItem, CategoryTab, DiscSelectState, NetworkPage, SearchFocus,
    SearchModalState, visible_window,
};
use super::sysinfo::SystemStatus;
use crate::canvas::{Canvas, DecodedImage, SCREEN_H, SCREEN_W, parse_hex_color, with_alpha};
use flux_core::{MediaType, format_play_duration};
use flux_mod::{AnimationSpeed, BrowseMode, ThemeScheme, ThemeVariant};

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

    // 1. Cached static gradient canvas + optional user/Mod background + subtle platform ambient glow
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

    // 2. Top Editorial Bar (62px)
    if theme.show_category_bar || theme.show_status_bar {
        if theme.show_category_bar {
            let brand_sz = theme.scaled_font(26);
            let tab_sz = theme.scaled_font(24);
            canvas.fill_circle(42, 34, 7, accent);
            canvas.draw_text(58, 18, brand_sz, txt_main, 96, "Flux");

            let mut tx = 146;
            for (idx, tab) in CategoryTab::ALL.iter().enumerate() {
                let active = idx == state.cat_idx;
                let label = tab.label();
                let lw = canvas.measure_text(tab_sz, label);
                canvas.draw_text(
                    tx,
                    20,
                    tab_sz,
                    if active { txt_main } else { txt_subtle },
                    lw + 12,
                    label,
                );
                if active {
                    canvas.fill_round_rect(tx, 53, lw.max(24), 4, 2, accent);
                }
                tx += lw + 18;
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

        canvas.fill_rect(36, 66, SCREEN_W as i32 - 72, 1, with_alpha(divider, 160));
    }

    // 3. Main Borderless Split Columns
    let ratio = theme.list_ratio.clamp(0.36, 0.58);
    let left_x = 36;
    let left_w = ((SCREEN_W as f32 - 104.0) * ratio) as i32;
    let right_x = left_x + left_w + 32;
    let right_w = SCREEN_W as i32 - right_x - 36;
    let content_y = 80;
    let content_h = 610;

    let is_virtual = state.is_virtual_tab();
    let browse_items = state.active_browse_items();
    let active_lib = state.active_library().cloned();
    let filtered_count = state.filtered_libraries().len();
    if is_virtual || active_lib.is_some() {
        let title_sz = theme.scaled_font(42);
        let idx_sz = theme.scaled_font(22);
        let sub_sz = theme.scaled_font(23);
        let (header_title, idx_badge, sub) = if is_virtual {
            let title = match state.current_category() {
                CategoryTab::Recent => "最近游玩",
                CategoryTab::Favorite => "我的收藏",
                _ => "",
            };
            let sub = format!("{} 款游戏  ·  跨平台视图", browse_items.len());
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
                    "{} 项  ·  B 返回上级  ·  {}",
                    browse_items.len(),
                    state.user_prefs.browse_mode.label()
                )
            } else if state.user_prefs.browse_mode == BrowseMode::Folder {
                format!(
                    "{} 项 (共 {} 款)  ·  核心: {}",
                    browse_items.len(),
                    lib.games.len(),
                    state.active_core_label(&lib.platform)
                )
            } else {
                format!(
                    "{} 款游戏  ·  核心: {}",
                    lib.games.len(),
                    state.active_core_label(&lib.platform)
                )
            };
            (
                title,
                format!("{:02} / {:02}", state.platform_idx + 1, filtered_count),
                sub,
            )
        };
        canvas.draw_text_ellipsis(left_x, content_y, title_sz, txt_main, left_w - 102, &header_title);
        let bw = canvas.measure_text(idx_sz, &idx_badge);
        canvas.draw_text(
            left_x + left_w - bw,
            content_y + 14,
            idx_sz,
            txt_subtle,
            bw + 8,
            &idx_badge,
        );
        canvas.draw_text_ellipsis(left_x, content_y + 52, sub_sz, txt_subtle, left_w, &sub);
        canvas.fill_rect(left_x, content_y + 86, left_w, 1, with_alpha(divider, 130));

        let visible = theme.visible_rows.clamp(4, 8);
        let list_y = content_y + 98;
        let row_h = ((content_h - 102) / visible as i32).clamp(62, 86);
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

        if !browse_items.is_empty() {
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

        let sel_sz = theme.scaled_font(34);
        let unsel_sz = theme.scaled_font(31);
        let gold_star = 0xFFFA_CC15;
        let cnt_sz = theme.scaled_font(20);
        for (slot, idx) in (start..end).enumerate() {
            let selected = idx == state.game_idx;
            let ry = list_y + slot as i32 * row_h;
            let text_col = if selected { txt_main } else { txt_subtle };
            let font_sz = if selected { sel_sz } else { unsel_sz };
            let ty = ry + (row_h - 6 - font_sz as i32) / 2;

            match &browse_items[idx] {
                BrowseItem::Folder {
                    name, game_count, ..
                } => {
                    let label = format!("📁  {name}");
                    let cnt_label = format!("{game_count} 款 ›");
                    let cw = canvas.measure_text(cnt_sz, &cnt_label);
                    let cy = ry + (row_h - 6 - cnt_sz as i32) / 2;
                    let cnt_col = if selected { accent } else { txt_subtle };
                    canvas.draw_text(left_x + left_w - 16 - cw, cy, cnt_sz, cnt_col, cw + 6, &cnt_label);
                    let max_w = (left_w - 44 - cw).max(60);
                    if selected {
                        if canvas.draw_text_marquee(
                            left_x + 22,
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
                        canvas.draw_text_ellipsis(left_x + 22, ty, font_sz, text_col, max_w, &label);
                    }
                }
                BrowseItem::Game(row) => {
                    let game = &row.game;
                    let is_fav = state
                        .play_stats
                        .is_favorite(&game.rom_path.to_string_lossy());
                    let mut label = if is_virtual {
                        format!("[{}] {}", row.platform.id.to_uppercase(), game.title)
                    } else {
                        game.title.clone()
                    };
                    if game.disc_paths.len() > 1 {
                        label = format!("{}  [{}CD]", label, game.disc_paths.len());
                    }
                    let star_reserve = if is_fav { 30 } else { 0 };
                    if is_fav {
                        let star_sz = theme.scaled_font(22);
                        let sy = ry + (row_h - 6 - star_sz as i32) / 2;
                        canvas.draw_text(left_x + left_w - 32, sy, star_sz, gold_star, 28, "★");
                    }
                    if selected {
                        if canvas.draw_text_marquee(
                            left_x + 22,
                            ty,
                            font_sz,
                            text_col,
                            left_w - 34 - star_reserve,
                            &label,
                            marquee_secs,
                        ) {
                            state.marquee_active = true;
                        }
                    } else {
                        canvas.draw_text_ellipsis(
                            left_x + 22,
                            ty,
                            font_sz,
                            text_col,
                            left_w - 34 - star_reserve,
                            &label,
                        );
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
                    let cx = right_x + 20;
                    let cy = content_y + 28;
                    let cw = right_w - 40;
                    let ch = 360;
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
                        theme.scaled_font(19),
                        txt_subtle,
                        cw - 56,
                        "按 A 进入子目录  ·  按 B 返回上级",
                    );
                }
                Some(BrowseItem::Game(row)) => {
                    let game = &row.game;
                    let plat = &row.platform;
                    let fade_dy = ((1.0 - state.cover_fade) * 14.0) as i32;
                    let stage_x = right_x;
                    let stage_y = content_y + 6 + fade_dy;
                    let stage_w = right_w;
                    let stage_h = 344;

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

                    // Editorial metadata block below showcase
                    let meta_y = content_y + 372;
                    let gtitle_sz = theme.scaled_font(34);
                    let pill_sz = theme.scaled_font(21);
                    let file_sz = theme.scaled_font(20);
                    let rom_str = game.rom_path.to_string_lossy();
                    let play_meta = state.play_stats.get(&rom_str).cloned();
                    let is_fav = play_meta.as_ref().is_some_and(|m| m.favorite);
                    let title_reserve = if is_fav { 30 } else { 0 };
                    if is_fav {
                        canvas.draw_text(right_x, meta_y + 4, theme.scaled_font(26), gold_star, 28, "★");
                    }
                    if canvas.draw_text_marquee(
                        right_x + title_reserve,
                        meta_y,
                        gtitle_sz,
                        txt_main,
                        right_w - title_reserve,
                        &game.title,
                        marquee_secs,
                    ) {
                        state.marquee_active = true;
                    }
                    canvas.fill_rect(right_x, meta_y + 48, right_w, 1, with_alpha(divider, 150));

                    let media_tag = match plat.media_type {
                        MediaType::Cart => "卡带",
                        MediaType::Disc => "光盘",
                        MediaType::Arcade => "街机",
                    };
                    let mut tags = vec![
                        plat.id.to_uppercase(),
                        media_tag.to_string(),
                        state.active_game_core_label(plat, &game.rom_path),
                    ];
                    if let Some(m) = play_meta {
                        let dur = format_play_duration(m.play_seconds);
                        if !dur.is_empty() {
                            tags.push(dur);
                        }
                    }
                    let mut px = right_x;
                    let pill_y = meta_y + 62;
                    for tag in tags {
                        let tw = canvas.measure_text(pill_sz, &tag);
                        let pw = tw + 22;
                        if px + pw <= right_x + right_w {
                            canvas.fill_round_rect(px, pill_y, pw, 36, 10, badge_bg);
                            canvas.stroke_round_rect(px, pill_y, pw, 36, 10, hairline);
                            canvas.draw_text(px + 11, pill_y + 6, pill_sz, badge_txt, tw + 4, &tag);
                            px += pw + 8;
                        }
                    }

                    let rom_name = game
                        .rom_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("");
                    if canvas.draw_text_marquee(right_x, meta_y + 112, file_sz, txt_subtle, right_w, rom_name, marquee_secs) {
                        state.marquee_active = true;
                    }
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
        let path_sz = theme.scaled_font(19);
        let pw = (canvas.measure_text(path_sz, &path_str) + 32).min(left_w);
        canvas.fill_round_rect(left_x, content_y + 126, pw, 40, 10, badge_bg);
        canvas.stroke_round_rect(left_x, content_y + 126, pw, 40, 10, hairline);
        canvas.draw_text_ellipsis(left_x + 16, content_y + 135, path_sz, txt_main, pw - 24, &path_str);

        let tip_sz = theme.scaled_font(19);
        canvas.draw_text(
            left_x,
            content_y + 194,
            tip_sz,
            txt_subtle,
            left_w,
            "•  按 Y / Select 浏览全部平台",
        );
        canvas.draw_text(
            left_x,
            content_y + 230,
            tip_sz,
            txt_subtle,
            left_w,
            "•  按 X 即时切换深色 / 暖白杂志主题",
        );
        canvas.draw_text(
            left_x,
            content_y + 266,
            tip_sz,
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
        let card_info_sz = theme.scaled_font(19);
        canvas.draw_text(cx + 28, cy + 188, card_info_sz, txt_subtle, cw - 56, "1024 × 768 · Mali-G52 GLES2");
        canvas.draw_text(cx + 28, cy + 224, card_info_sz, txt_subtle, cw - 56, "evdev 全按键 · UART1 摇杆灯");
        canvas.draw_text(cx + 28, cy + 260, card_info_sz, accent, cw - 56, "支持 scheme.toml / Mod 主题扩展");
    }

    // 3.5. Suspended Background Game Dock Card (right-column lower slot: y=608..692, zero overlap)
    if let Some(susp) = state.suspended_game.clone() {
        render_suspended_dock_card(
            canvas,
            &theme,
            state,
            &susp,
            right_x,
            608,
            right_w,
            84,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            accent,
            hairline,
            is_light,
            marquee_secs,
        );
    }

    if let Some((msg, _)) = &state.status_msg {
        let toast_sz = theme.scaled_font(19);
        let tw = canvas.measure_text(toast_sz, msg);
        let box_w = (tw + 48).clamp(200, 600);
        let bx = (SCREEN_W as i32 - box_w) / 2;
        let by = 648;
        canvas.draw_drop_shadow(bx, by, box_w, 44, 12, theme.shadow_strength);
        canvas.fill_round_rect(bx, by, box_w, 44, 12, card_bg);
        canvas.stroke_round_rect(bx, by, box_w, 44, 12, with_alpha(accent, 180));
        canvas.draw_text_centered(SCREEN_W as i32 / 2, by + 11, toast_sz, txt_main, box_w - 24, msg);
    }

    // 4. Bottom Physical Keycap Bar (60px)
    if theme.show_key_hints {
        canvas.fill_rect(36, 708, SCREEN_W as i32 - 72, 1, with_alpha(divider, 140));
        let key_sz = theme.scaled_font(20);
        let lbl_sz = theme.scaled_font(22);
        let mut kx = 36;
        let ky = 738;
        let a_lbl = match browse_items.get(state.game_idx) {
            Some(BrowseItem::Folder { .. }) => "进入",
            _ => "启动",
        };
        let b_lbl = if state.current_folder.is_some() {
            "上级"
        } else {
            "返回"
        };
        kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "A", a_lbl, accent, is_light, badge_bg, hairline, txt_subtle);
        kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "B", b_lbl, badge_bg, is_light, badge_bg, hairline, txt_subtle);
        kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "X", "主题", badge_bg, is_light, badge_bg, hairline, txt_subtle);
        kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "Y", "平台", badge_bg, is_light, badge_bg, hairline, txt_subtle);
        kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "SEL", "收藏", badge_bg, is_light, badge_bg, hairline, txt_subtle);
        kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "L2/R2", "跳转", badge_bg, is_light, badge_bg, hairline, txt_subtle);
        let _ = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "ST", "菜单", badge_bg, is_light, badge_bg, hairline, txt_subtle);

        let t_sz = theme.scaled_font(20);
        let tw = canvas.measure_text(t_sz, &theme.name);
        canvas.draw_text(SCREEN_W as i32 - 36 - tw, 726, t_sz, txt_subtle, tw + 8, &theme.name);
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

    // 6. START System Menu & Network Subpages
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
    } else if state.show_sys_menu {
        render_system_menu(
            canvas,
            &theme,
            state,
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

    // 7.5. Game Detail Modal (TXT synopsis + looping MP4 preview + guide entry)
    if state.game_detail.is_some() {
        super::details::render_game_detail_modal(canvas, &theme, state, accent);
    }

    // 7.6. Guide Reader Overlay (TXT / EPUB, layered above Game Detail)
    if let Some(reader) = state.guide_reader.as_mut() {
        super::guide::render_guide_reader(canvas, &theme, reader, accent);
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

    let mw = 944;
    let mh = 668;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, card_bg);
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(26);
    let hint_sz = theme.scaled_font(16);
    let lbl_sz = theme.scaled_font(20);
    let res_sz = theme.scaled_font(21);

    canvas.draw_text(mx + 28, my + 18, title_sz, txt_main, 220, "全库即时搜索");
    let top_hint = "支持拼音首字母 / 英文缩写 / 平台名 (例: emc · gba bkm)";
    let hw = canvas.measure_text(hint_sz, top_hint);
    canvas.draw_text(mx + mw - 28 - hw, my + 24, hint_sz, txt_subtle, hw + 8, top_hint);

    let results = state.search_all_games(&sm.query);

    // Search query box
    let qx = mx + 28;
    let qy = my + 60;
    let qw = mw - 56;
    let qh = 48;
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

    canvas.fill_rect(mx + 28, my + 120, mw - 56, 1, with_alpha(divider, 140));

    // Left pane: OSK keyboard
    let pane_y = my + 134;
    let pane_h = 476;
    let left_x = mx + 28;
    let left_w = 476;
    let right_x = left_x + left_w + 20;
    let right_w = mw - 56 - left_w - 20;

    let osk_border = if sm.focus == SearchFocus::Keyboard {
        with_alpha(accent, 180)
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
            let bg = if sel { with_alpha(accent, 230) } else { surface };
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
        with_alpha(accent, 180)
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
        let vis_rows = 9usize;
        let row_h = (pane_h - 16) / vis_rows as i32;
        let clamped_idx = sm.result_idx.min(results.len() - 1);
        let (ws, we) = visible_window(results.len(), clamped_idx, vis_rows);
        for (slot, idx) in (ws..we).enumerate() {
            let row = &results[idx];
            let ry = pane_y + 8 + slot as i32 * row_h;
            let sel = idx == clamped_idx;
            if sel {
                let bg = if sm.focus == SearchFocus::Results {
                    with_alpha(surface, 240)
                } else {
                    with_alpha(surface, 150)
                };
                canvas.fill_round_rect(right_x + 8, ry, right_w - 16, row_h - 4, 9, bg);
                canvas.stroke_round_rect(right_x + 8, ry, right_w - 16, row_h - 4, 9, hairline);
                let pcol = parse_hex_color(&row.platform.theme_color, accent);
                canvas.fill_round_rect(right_x + 12, ry + 8, 4, row_h - 20, 2, pcol);
            }
            let label = format!("[{}] {}", row.platform.id.to_uppercase(), row.game.title);
            let col = if sel { txt_main } else { txt_subtle };
            let ty = ry + (row_h - 4 - res_sz as i32) / 2;
            canvas.draw_text_ellipsis(right_x + 24, ty, res_sz, col, right_w - 36, &label);
        }
    }

    let foot = "A 输入/启动  ·  X 退格  ·  Y 切焦点(键盘/结果)  ·  START 直接启动  ·  B 返回";
    canvas.draw_text_ellipsis(mx + 28, my + mh - 38, hint_sz, txt_subtle, mw - 56, foot);
}

#[allow(clippy::too_many_arguments)]
fn render_suspended_dock_card(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    state: &mut AppState,
    susp: &super::state::SuspendedGameBadge,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    hairline: u32,
    is_light: bool,
    marquee_secs: f32,
) {
    let bg = if is_light {
        with_alpha(card_bg, 248)
    } else {
        with_alpha(surface, 232)
    };
    canvas.draw_drop_shadow(x, y, w, h, 14, theme.shadow_strength * 0.7);
    canvas.fill_round_rect(x, y, w, h, 14, bg);
    canvas.stroke_round_rect(x, y, w, h, 14, with_alpha(accent, 155));

    // Left 64x64 cover thumbnail (or sleek platform emblem if no cover art)
    let thumb_s = h - 20;
    let tx = x + 10;
    let ty = y + 10;
    canvas.fill_round_rect(tx, ty, thumb_s, thumb_s, 10, card_bg);

    let cover_ptr = susp
        .cover_path
        .as_ref()
        .and_then(|p| state.get_cover(p))
        .map(|img| img as *const DecodedImage);

    if let Some(ptr) = cover_ptr {
        let img = unsafe { &*ptr };
        let (rx, ry, rw, rh) = canvas.draw_image_fit(img, tx + 2, ty + 2, thumb_s - 4, thumb_s - 4);
        canvas.stroke_round_rect(rx, ry, rw, rh, 4, hairline);
    } else {
        let plat_tag = susp.platform_id.to_uppercase();
        let tag_sz = theme.scaled_font(17);
        canvas.fill_round_rect(tx, ty, thumb_s, thumb_s, 10, with_alpha(accent, 42));
        canvas.draw_text_centered(
            tx + thumb_s / 2,
            ty + (thumb_s - tag_sz as i32) / 2,
            tag_sz,
            accent,
            thumb_s - 8,
            &plat_tag,
        );
    }
    canvas.stroke_round_rect(tx, ty, thumb_s, thumb_s, 10, hairline);
    // Live green indicator dot on top-right corner of thumbnail
    canvas.fill_circle(tx + thumb_s - 4, ty + 4, 6, bg);
    canvas.fill_circle(tx + thumb_s - 4, ty + 4, 4, 0xFF22_C55E);

    // Right HOME keycap badge
    let key_sz = theme.scaled_font(15);
    let hint_sz = theme.scaled_font(14);
    let key_w = canvas.measure_text(key_sz, "HOME") + 16;
    let key_h = 26;
    let kx = x + w - key_w - 12;
    let ky = y + 16;
    canvas.fill_round_rect(kx, ky, key_w, key_h, 8, with_alpha(accent, 40));
    canvas.stroke_round_rect(kx, ky, key_w, key_h, 8, with_alpha(accent, 150));
    canvas.draw_text_centered(
        kx + key_w / 2,
        ky + (key_h - key_sz as i32) / 2,
        key_sz,
        accent,
        key_w - 6,
        "HOME",
    );
    canvas.draw_text_centered(
        kx + key_w / 2,
        ky + key_h + 6,
        hint_sz,
        txt_subtle,
        key_w + 8,
        "恢复",
    );

    // Middle metadata: status line + game title
    let mx = tx + thumb_s + 14;
    let mw = (kx - mx - 12).max(40);
    let sub_sz = theme.scaled_font(16);
    let title_sz = theme.scaled_font(22);
    let status_lbl = format!("后台运行中 · {}", susp.platform_id.to_uppercase());
    canvas.draw_text_ellipsis(mx, y + 15, sub_sz, 0xFF22_C55E, mw, &status_lbl);
    if canvas.draw_text_marquee(mx, y + 41, title_sz, txt_main, mw, &susp.game_title, marquee_secs) {
        state.marquee_active = true;
    }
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
    let mut rx = SCREEN_W as i32 - 36;
    let time_sz = theme.scaled_font(24);
    let bat_sz = theme.scaled_font(21);

    let tw = canvas.measure_text(time_sz, &sys.time_str);
    rx -= tw;
    canvas.draw_text(rx, 20, time_sz, txt_main, tw + 6, &sys.time_str);
    rx -= 18;

    if let Some(pct) = sys.battery_pct {
        let pct_s = format!("{pct}%");
        let pw = canvas.measure_text(bat_sz, &pct_s);
        rx -= pw;
        canvas.draw_text(rx, 21, bat_sz, txt_subtle, pw + 6, &pct_s);
        rx -= 36;

        let bx = rx;
        let by = 22;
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
        rx -= 18;
    }

    let wifi_col = if sys.wifi_up { accent } else { with_alpha(txt_subtle, 90) };
    canvas.fill_round_rect(rx - 15, 32, 3, 7, 1, wifi_col);
    canvas.fill_round_rect(rx - 10, 27, 3, 12, 1, wifi_col);
    canvas.fill_round_rect(rx - 5, 22, 3, 17, 1, wifi_col);
    let _ = (state, badge_bg);
}

fn draw_padlock_icon(canvas: &mut Canvas, x: i32, y: i32, color: u32, bg_col: u32) {
    // Crisp 13x15 vector padlock (avoids missing emoji glyphs in boot-cjk.ttc)
    canvas.stroke_round_rect(x + 2, y, 9, 8, 4, color);
    canvas.stroke_round_rect(x + 3, y + 1, 7, 7, 3, color);
    canvas.fill_round_rect(x, y + 6, 13, 9, 2, color);
    canvas.fill_rect(x + 6, y + 9, 1, 3, bg_col);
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
        34
    } else {
        (canvas.measure_text(key_sz, key) + 16).max(46)
    };
    let kh = 36;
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
    canvas.draw_text(x + kw + 6, cy - lbl_sz as i32 / 2 - 1, lbl_sz, txt_subtle, lw + 6, label);
    x + kw + 6 + lw + 14
}

#[allow(clippy::too_many_arguments)]
fn render_platform_grid(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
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
    let items = state.grid_platforms();
    let per_page = 12usize;
    let total_pages = items.len().max(1).div_ceil(per_page);
    let cur_page = (state.grid_idx / per_page) + 1;
    let count_hint = format!(
        "第 {cur_page} / {total_pages} 页  ·  {} 个平台  ·  A 确认  ·  B/Y 关闭",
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
        let icon_primary = if selected { sel_bar } else { pcol };
        let icon_secondary = if selected {
            with_alpha(sel_bar, 55)
        } else {
            card_bg
        };
        render_platform_media_badge(
            canvas,
            plat.media_type,
            cx + card_w - 50,
            cy + (card_h - 36) / 2,
            36,
            icon_primary,
            icon_secondary,
        );
        let short_name = grid_short_name(&plat.name);
        canvas.draw_text_ellipsis(
            cx + 22,
            cy + 18,
            name_sz,
            if selected { sel_title } else { txt_main },
            card_w - 78,
            short_name,
        );
        canvas.draw_text_ellipsis(
            cx + 22,
            cy + 62,
            dir_sz,
            if selected { sel_sub } else { txt_subtle },
            card_w - 78,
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

fn color_luminance(argb: u32) -> u32 {
    let r = (argb >> 16) & 0xFF;
    let g = (argb >> 8) & 0xFF;
    let b = argb & 0xFF;
    (r * 299 + g * 587 + b * 114) / 1000
}

#[allow(clippy::too_many_arguments)]
fn render_system_menu(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    state: &AppState,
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

    let mw = 660;
    let mh = 612;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, card_bg);
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(28);
    let hint_sz = theme.scaled_font(18);
    canvas.draw_text(mx + 30, my + 20, title_sz, txt_main, 220, "系统菜单");
    let hint = if let Some(addr) = &state.web_listen_addr {
        format!("Web: http://{addr}")
    } else {
        "◀▶ 调节  ·  A 确认  ·  B/ST 关闭".to_string()
    };
    let hw = canvas.measure_text(hint_sz, &hint);
    canvas.draw_text(mx + mw - 30 - hw, my + 26, hint_sz, txt_subtle, hw + 12, &hint);
    canvas.fill_rect(mx + 28, my + 64, mw - 56, 1, with_alpha(divider, 160));

    let sfx_label = if state.effective_ui_sfx() { "开" } else { "关" };
    let bgm_on_label = if state.user_prefs.bgm_enabled { "开" } else { "关" };
    let led_on_label = if state.user_prefs.led_enabled { "开" } else { "关" };
    let refl_bezel_label = if state.user_prefs.reflective_bezel { "开" } else { "关" };
    let core_label = if let Some(lib) = state.active_library() {
        let active = state.active_core_label(&lib.platform);
        if state.platform_core_mods(&lib.platform.id).is_empty() {
            format!("{active} (无 Mod)")
        } else {
            format!("◀  {active}  ▶")
        }
    } else {
        "无激活平台".to_string()
    };
    let game_core_label = if let Some(row) = state.active_selected_row() {
        let lbl = state.game_core_override_label(&row.platform, &row.game.rom_path);
        if state.platform_core_mods(&row.platform.id).is_empty() {
            lbl
        } else {
            format!("◀  {lbl}  ▶")
        }
    } else {
        "未选中游戏".to_string()
    };
    let rows: [(&str, String); 27] = [
        ("全库搜索", "A 打开 · 拼音/首字母".to_string()),
        ("游戏详情", "A 简介 / MP4 预览 / 攻略".to_string()),
        ("系统音量", format!("◀  {}%  ▶", state.system_volume)),
        (
            "屏幕亮度",
            format!("◀  {}%  ▶", state.user_prefs.effective_brightness_pct()),
        ),
        (
            "护眼蓝光过滤",
            format!("◀  {}  ▶", state.user_prefs.display_color.blue_light.label()),
        ),
        ("自动息屏", format!("◀  {}  ▶", state.sleep_timeout_label())),
        (
            "性能模式",
            format!("◀  {}  ▶", state.user_prefs.perf_profile.label()),
        ),
        (
            "快进倍率",
            format!("◀  {}×  ▶", state.user_prefs.effective_fast_forward_speed()),
        ),
        ("界面字号", format!("◀  {}  ▶", state.font_scale_label())),
        ("界面音效", format!("◀  {sfx_label}  ▶")),
        ("背景音乐", format!("◀  {bgm_on_label}  ▶")),
        (
            "BGM 音量",
            format!("◀  {}%  ▶", state.user_prefs.effective_bgm_volume()),
        ),
        ("切换主题", format!("◀  {}  ▶", theme.name)),
        ("背景壁纸", format!("◀  {}  ▶", state.wallpaper_label())),
        ("摇杆灯开关", format!("◀  {led_on_label}  ▶")),
        (
            "摇杆灯亮度",
            format!("◀  {} / 4  ▶", state.user_prefs.effective_led_brightness()),
        ),
        ("摇杆灯效", format!("◀  {}  ▶", state.led_source_label())),
        (
            "十字键防抖",
            format!("◀  {}  ▶", state.user_prefs.dpad_debounce.label()),
        ),
        ("当前平台核心", core_label),
        ("当前游戏核心", game_core_label),
        (
            "列表浏览模式",
            format!("◀  {}  ▶", state.user_prefs.browse_mode.label()),
        ),
        ("动态反射边框", format!("◀  {refl_bezel_label}  ▶")),
        ("Wi-Fi 网络", "A 进入管理".to_string()),
        ("蓝牙设备", "A 进入管理".to_string()),
        ("退出到 BaseOS", "返回系统".to_string()),
        ("重启掌机", "baseos-reboot".to_string()),
        ("安全关机", "baseos-poweroff".to_string()),
    ];

    let row_h = 51;
    let start_y = my + 76;
    let lbl_sz = theme.scaled_font(22);
    let val_sz = theme.scaled_font(19);
    let (win_start, win_end) = visible_window(rows.len(), state.sys_menu_idx, 10);

    for (vis_i, idx) in (win_start..win_end).enumerate() {
        let (label, value) = &rows[idx];
        let ry = start_y + vis_i as i32 * row_h;
        let selected = idx == state.sys_menu_idx;
        if selected {
            canvas.fill_round_rect(mx + 24, ry, mw - 48, row_h - 6, 11, surface);
            canvas.stroke_round_rect(mx + 24, ry, mw - 48, row_h - 6, 11, hairline);
            let bar_col = if idx >= 24 { 0xFFEF_4444 } else { accent };
            canvas.fill_round_rect(mx + 30, ry + 10, 4, row_h - 26, 2, bar_col);
        }
        let lcol = if selected { txt_main } else { txt_subtle };
        let vcol = if selected {
            if idx >= 24 { 0xFFEF_4444 } else { accent }
        } else {
            txt_subtle
        };
        let ty = ry + (row_h - 6 - lbl_sz as i32) / 2;
        canvas.draw_text(mx + 46, ty, lbl_sz, lcol, 240, label);
        let vw = canvas.measure_text(val_sz, value).min(300);
        let vy = ry + (row_h - 6 - val_sz as i32) / 2;
        canvas.draw_text_ellipsis(mx + mw - 42 - vw, vy, val_sz, vcol, 300, value);
    }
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

    let mw = 740;
    let mh = 590;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, card_bg);
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(26);
    let hint_sz = theme.scaled_font(16);
    let lbl_sz = theme.scaled_font(20);
    let val_sz = theme.scaled_font(17);

    if state.network_page == NetworkPage::WifiOsk {
        if let Some(osk) = &state.wifi_osk {
            canvas.draw_text_ellipsis(
                mx + 28,
                my + 20,
                title_sz,
                txt_main,
                mw - 56,
                &format!("输入密码: {}", osk.target_ssid),
            );
            let box_y = my + 66;
            canvas.fill_round_rect(mx + 28, box_y, mw - 56, 48, 10, surface);
            canvas.stroke_round_rect(mx + 28, box_y, mw - 56, 48, 10, with_alpha(accent, 180));
            let masked: String = if osk.input.is_empty() {
                "使用方向键选字 · A 输入 · X 退格 · Y 切页 · START 确认".to_string()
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
                let key_h = 68;
                let ky = grid_y + r_idx as i32 * (key_h + 10);
                for (c_idx, &k_lbl) in keys.iter().enumerate() {
                    let kx = mx + 28 + c_idx as i32 * (key_w + key_gap);
                    let sel = r_idx == osk.row && c_idx == osk.col;
                    let bg = if sel { with_alpha(accent, 220) } else { surface };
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
        let sw = canvas.measure_text(hint_sz, &status_txt).min(380);
        canvas.draw_text_ellipsis(mx + mw - 28 - sw, my + 26, hint_sz, accent, 380, &status_txt);
        canvas.fill_rect(mx + 28, my + 62, mw - 56, 1, with_alpha(divider, 160));

        // Row 0: Toggle Wi-Fi, Row 1: Rescan, Row 2..: Networks
        let total = 2 + snap.wifi_networks.len();
        let (ws, we) = visible_window(total, state.wifi_idx, 7);
        let row_h = 48;
        let start_y = my + 74;
        for (vis_i, idx) in (ws..we).enumerate() {
            let ry = start_y + vis_i as i32 * row_h;
            let sel = idx == state.wifi_idx;
            if sel {
                canvas.fill_round_rect(mx + 24, ry, mw - 48, row_h - 6, 10, surface);
                canvas.stroke_round_rect(mx + 24, ry, mw - 48, row_h - 6, 10, hairline);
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
                    ry + 13,
                    lcol,
                    if sel { surface } else { card_bg },
                );
                mx + 62
            } else {
                mx + 42
            };
            let max_left_w = if secured { 320 } else { 340 };
            canvas.draw_text_ellipsis(text_x, ry + 11, lbl_sz, lcol, max_left_w, &left);
            let rw = canvas.measure_text(val_sz, &right).min(280);
            canvas.draw_text_ellipsis(mx + mw - 42 - rw, ry + 13, val_sz, rcol, 280, &right);
        }
        // Compact read-only LAN services bar (SMB / FTP / SSH + root/root; toggles live in Web UI)
        let svc_y = my + mh - 102;
        canvas.fill_round_rect(mx + 24, svc_y, mw - 48, 56, 10, surface);
        canvas.stroke_round_rect(mx + 24, svc_y, mw - 48, 56, 10, hairline);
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
        let line1 = format!("共享服务 (Web端开关)  ·  IP: {ip_str}  ·  账密: root / root");
        let line2 = format!(
            "SMB(445): {}   ·   FTP({ftp_port}): {}   ·   SSH(22): {}",
            fmt_st(smb_on),
            fmt_st(ftp_on),
            fmt_st(ssh_on)
        );
        let svc_sz = theme.scaled_font(15);
        canvas.draw_text_ellipsis(mx + 40, svc_y + 8, svc_sz, txt_main, mw - 80, &line1);
        canvas.draw_text_ellipsis(mx + 40, svc_y + 31, svc_sz, accent, mw - 80, &line2);

        let foot = snap
            .last_result
            .as_deref()
            .unwrap_or("A 确认  ·  X 忘记已保存  ·  Y 断开  ·  B 返回");
        canvas.draw_text_ellipsis(mx + 28, my + mh - 36, hint_sz, txt_subtle, mw - 56, foot);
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
        let sw = canvas.measure_text(hint_sz, &status_txt).min(340);
        canvas.draw_text_ellipsis(mx + mw - 28 - sw, my + 26, hint_sz, accent, 340, &status_txt);
        canvas.fill_rect(mx + 28, my + 62, mw - 56, 1, with_alpha(divider, 160));

        let total = 2 + snap.bt_devices.len();
        let (ws, we) = visible_window(total, state.bt_idx, 9);
        let row_h = 48;
        let start_y = my + 74;
        for (vis_i, idx) in (ws..we).enumerate() {
            let ry = start_y + vis_i as i32 * row_h;
            let sel = idx == state.bt_idx;
            if sel {
                canvas.fill_round_rect(mx + 24, ry, mw - 48, row_h - 6, 10, surface);
                canvas.stroke_round_rect(mx + 24, ry, mw - 48, row_h - 6, 10, hairline);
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
            canvas.draw_text_ellipsis(mx + 42, ry + 11, lbl_sz, lcol, 340, &left);
            let rw = canvas.measure_text(val_sz, &right).min(280);
            canvas.draw_text_ellipsis(mx + mw - 42 - rw, ry + 13, val_sz, rcol, 280, &right);
        }
        let foot = snap
            .last_result
            .as_deref()
            .unwrap_or("A 配对/连接/断开  ·  X 移除设备  ·  B 返回");
        canvas.draw_text_ellipsis(mx + 28, my + mh - 36, hint_sz, txt_subtle, mw - 56, foot);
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
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    divider: u32,
    hairline: u32,
) {
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, with_alpha(0x0000_0000, 165));
    let row_h = 54;
    let visible = ds.options.len().clamp(1, 6);
    let mw = 600;
    let mh = 112 + visible as i32 * row_h;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;

    canvas.draw_drop_shadow(mx, my, mw, mh, 18, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, 18, card_bg);
    canvas.stroke_round_rect(mx, my, mw, mh, 18, hairline);

    let title_sz = theme.scaled_font(26);
    let hint_sz = theme.scaled_font(18);
    canvas.draw_text(mx + 28, my + 22, title_sz, txt_main, 260, "选择光盘启动");
    let hint = "A 启动  ·  B 取消";
    let hw = canvas.measure_text(hint_sz, hint);
    canvas.draw_text(mx + mw - 28 - hw, my + 28, hint_sz, txt_subtle, hw + 10, hint);
    canvas.fill_rect(mx + 26, my + 66, mw - 52, 1, with_alpha(divider, 160));

    let (start, end) = visible_window(ds.options.len(), ds.selected_idx, visible);
    let opt_sz = theme.scaled_font(22);
    for (slot, idx) in (start..end).enumerate() {
        let opt = &ds.options[idx];
        let ry = my + 82 + slot as i32 * row_h;
        let selected = idx == ds.selected_idx;
        if selected {
            canvas.fill_round_rect(mx + 22, ry, mw - 44, row_h - 6, 11, surface);
            canvas.stroke_round_rect(mx + 22, ry, mw - 44, row_h - 6, 11, hairline);
            canvas.fill_round_rect(mx + 28, ry + 10, 4, row_h - 26, 2, accent);
        }
        let col = if selected { txt_main } else { txt_subtle };
        let ty = ry + (row_h - 6 - opt_sz as i32) / 2;
        canvas.draw_text_ellipsis(mx + 44, ty, opt_sz, col, mw - 80, &opt.label);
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
