//! Editorial Dark / Paper magazine renderer, declarative free-layout theme engine (`layout.toml`),
//! persistent status cluster, keycap bar, bottom-right suspended game pill, 6-category linkSlot
//! settings menu with left-side vector icons, START quick modal (core + cloud sync), manual cloud
//! sync overlay, 4-item power modal, platform grid with CC0 console icons, folder browse view,
//! and search / Wi-Fi OSK overlays.

use super::menu::{PowerAction, SysCategory, SysMenuItem};
use super::network::NetworkSnapshot;
use super::page_fx::{PageTransitionFrame, TransitionAxis, render_page_sweep_rail};
use super::silhouettes::{
    render_framed_cover, render_platform_media_badge_for_platform, render_tactile_media,
};
use super::state::{
    AppState, BiosAlertModalState, BrowseItem, CategoryTab, CloudSyncOverlayState,
    CloudSyncStage, DiscSelectState, EmmcHookModalState, EmmcHookStatus, NetworkPage,
    SearchFocus, SearchModalState, StartQuickItem, StartQuickModalState, visible_window,
};
use super::sysinfo::{SystemStatus, WifiStatus};
use crate::canvas::{
    Canvas, DecodedImage, SCREEN_H, SCREEN_W, blend_pixel, parse_hex_color, with_alpha,
};
use flux_core::{MediaType, PlatformDef};
use flux_libretro::AspectMode;
use flux_mod::{
    AnimationSpeed, BrowseMode, CategoryHighlightStyle, CoverMode, CoverPresentation,
    ElementFocusKind, ElementKind, GradientDir, ImageFit, LayoutElement, LedEffect, ListStyle,
    NineSliceSpec, OsdPosition, SelectionStyle, TextAlign, ThemeLayout, ThemeScheme, ThemeVariant,
};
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
    render_frame_with_net_inner(canvas, state, sys, net, None);
}

pub(crate) fn render_frame_with_net_timed(
    canvas: &mut Canvas,
    state: &mut AppState,
    sys: &SystemStatus,
    net: Option<&NetworkSnapshot>,
    timing: &mut super::boot_fx::FirstRenderBreakdown,
) {
    render_frame_with_net_inner(canvas, state, sys, net, Some(timing));
}

fn render_frame_with_net_inner(
    canvas: &mut Canvas,
    state: &mut AppState,
    sys: &SystemStatus,
    net: Option<&NetworkSnapshot>,
    mut timing: Option<&mut super::boot_fx::FirstRenderBreakdown>,
) {
    let t_total = timing.as_ref().map(|_| Instant::now());
    state.marquee_active = false;
    state.ensure_theme_phase2_assets_loaded();
    let theme = state.effective_theme();
    if let Some(t) = timing.as_deref_mut() {
        t.theme_id = theme.id.clone();
        t.declarative = theme.layout.is_some();
    }
    // Option A: in GLES2 dynamic shader mode, render long titles with ellipsis so the CPU
    // stays idle and `present_dynamic_bg_cached` holds a locked 30/60 FPS (`render=0.00ms`).
    let marquee_secs = if state.has_active_dynamic_bg_shader() {
        -1.0
    } else if theme.anim_speed == AnimationSpeed::Off {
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
    let target_accent = parse_hex_color(&accent_hex, 0xFF38_BDF8);
    let page_fx = state.sample_page_transition(Instant::now(), target_accent);
    let accent = page_fx.display_accent;
    // System chrome (status bar, global settings, network, power, search, OSD) uses the
    // theme's stable default accent so switching platforms never repaints system UI.
    let system_accent = parse_hex_color(&theme.accent_color, 0xFF38_BDF8);
    let hairline = with_alpha(
        if is_light { 0x0000_0000 } else { 0x00FF_FFFF },
        (theme.hairline_alpha.clamp(0.0, 1.0) * 255.0) as u8,
    );

    // Modal backdrop snapshot cache: while any modal overlay (e.g. sys_menu) is open and
    // the underlying main UI is static, reuse the captured main-UI framebuffer (< 1ms memcpy)
    // so modal scrolling and pop-in/out animations hit ~60 FPS on RK3562; freed immediately
    // when all modals close (0 bytes idle RAM).
    let modal_active = state.sys_menu.open
        || state.power_menu.open
        || state.show_grid
        || state.network_page != NetworkPage::None
        || state.info_modal.is_some()
        || state.search_modal.is_some()
        || state.disc_select.is_some()
        || state.start_modal.is_some()
        || state.game_detail.is_some()
        || state.guide_reader.is_some()
        || state.cloud_sync_overlay.is_some()
        || state.emmc_hook_modal.is_some()
        || state.bios_alert_modal.is_some()
        || state.trigger_test_modal.is_some()
        || state.game_switcher.is_some()
        || state.screenshot_gallery.is_some()
        || state.closing_overlay_key != 0;
    let can_cache_modal_backdrop = modal_active
        && state.animated_bg.is_none()
        && state.page_transition.is_none()
        && !rapid_scrolling;
    let modal_backdrop_key = if can_cache_modal_backdrop {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut h = DefaultHasher::new();
        state.theme_idx.hash(&mut h);
        state.wallpaper_version.hash(&mut h);
        state.cat_idx.hash(&mut h);
        state.platform_idx.hash(&mut h);
        state.game_idx.hash(&mut h);
        target_accent.hash(&mut h);
        state.has_active_dynamic_bg_shader().hash(&mut h);
        state.effective_dynamic_bg_shader().as_uniform_id().hash(&mut h);
        ((state.user_prefs.effective_wallpaper_dim() * 100.0).round() as u32).hash(&mut h);
        theme.scaled_font(20).hash(&mut h);
        std::mem::discriminant(&state.user_prefs.cover_presentation).hash(&mut h);
        std::mem::discriminant(&state.user_prefs.browse_mode).hash(&mut h);
        state.user_prefs.show_recent_tab.hash(&mut h);
        Some(h.finish())
    } else {
        if !modal_active {
            state.modal_backdrop = None;
        }
        None
    };

    let backdrop_reused = if let (Some(key), Some((cached_key, cached_alpha, cached_px))) =
        (modal_backdrop_key, state.modal_backdrop.as_ref())
    {
        if *cached_key == key && cached_px.len() == canvas.pixels.len() {
            canvas.pixels.copy_from_slice(cached_px);
            canvas.alpha_mode = *cached_alpha;
            true
        } else {
            false
        }
    } else {
        false
    };

    if !backdrop_reused {
    if let Some(layout) = theme.layout.clone() {
        let palette = LayoutPalette {
            bg_top,
            bg_bot,
            surface,
            card_bg,
            txt_main,
            txt_subtle,
            badge_bg,
            divider,
            accent,
            platform_color: parse_hex_color(state.active_platform_color().0, accent),
            hairline,
        };
        render_declarative_layout(
            canvas,
            state,
            &theme,
            &layout,
            sys,
            &palette,
            target_accent,
            page_fx,
            is_light,
            marquee_secs,
            rapid_scrolling,
            timing.as_deref_mut(),
        );
    } else {
        let t_bg = timing.as_ref().map(|_| Instant::now());
        // 1. Cached static gradient canvas + wallpaper (custom, per-platform, or built-in default).
        // Keyed on `target_accent` (not interpolated `display_accent`) so page-turn transitions
        // hit the memcpy fast path on every frame and hold a steady 60 FPS on RK3562.
        if state.has_active_dynamic_bg_shader() {
            // Dynamic-bg dimming is applied directly in the GPU fragment shader (`u_color_a.a`),
            // keeping the CPU canvas at pure `0x0000_0000` (`da == 0`) so subsequent UI fills,
            // shadows, and anti-aliased glyphs hit the zero-division fast path.
            canvas.clear_transparent();
        } else if let Some(anim) = state.animated_bg.as_ref() {
            canvas.alpha_mode = false;
            let dim = state.effective_dynamic_bg_dim();
            anim.blit_cover(
                state.animated_bg_frame,
                &mut canvas.pixels,
                SCREEN_W,
                SCREEN_H,
                dim,
            );
            canvas.fill_rect(0, 0, SCREEN_W as i32, 58, with_alpha(0x0000_0000, 110));
            canvas.fill_rect(0, 706, SCREEN_W as i32, 62, with_alpha(0x0000_0000, 125));
        } else {
            canvas.alpha_mode = false;
            let wallpaper_dim_pct =
                (state.user_prefs.effective_wallpaper_dim() * 100.0).round() as u8;
            let theme_idx = state.theme_idx;
            let wp_ver = state.wallpaper_version;
            if !state.bg_cache_get(
                theme_idx,
                target_accent,
                wp_ver,
                wallpaper_dim_pct,
                &mut canvas.pixels,
            ) {
                if let Some(wp) = state.wallpaper_image.as_ref() {
                    canvas.draw_image_cover(wp, 0, 0, SCREEN_W as i32, SCREEN_H as i32);
                    let dim_alpha =
                        (state.user_prefs.effective_wallpaper_dim() * 255.0).round() as u8;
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
                canvas.draw_radial_glow(820, 180, 440, target_accent, theme.ambient_glow);
                canvas.draw_radial_glow(160, 680, 280, target_accent, theme.ambient_glow * 0.35);
                state.bg_cache_put(
                    theme_idx,
                    target_accent,
                    wp_ver,
                    wallpaper_dim_pct,
                    &canvas.pixels,
                );
            }
        }

        if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_bg) {
            t.bg_ms += t0.elapsed().as_millis() as u64;
        }

        // 2. Top Editorial Bar (y = 0..56)
        let t_top = timing.as_ref().map(|_| Instant::now());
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
            if page_fx.active {
                render_page_sweep_rail(
                    canvas,
                    55,
                    page_fx.sweep_dir,
                    page_fx.sweep_progress,
                    accent,
                );
            }
        }

        if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_top) {
            t.topbar_ms += t0.elapsed().as_millis() as u64;
        }

        // 3. Main Two-Column Layout (y = 66..698)
        let mut t_list = timing.as_ref().map(|_| Instant::now());
        let ratio = theme.list_ratio.clamp(0.46, 0.56);
        let base_left_x = 32;
        let left_w = ((SCREEN_W as f32 - 92.0) * ratio) as i32;
        let base_right_x = base_left_x + left_w + 28;
        let right_w = SCREEN_W as i32 - base_right_x - 32;
        let left_x = base_left_x + page_fx.list_dx;
        let right_x = base_right_x + page_fx.stage_dx;
        let page_txt_main = apply_alpha_mul(txt_main, page_fx.content_alpha);
        let page_txt_subtle = apply_alpha_mul(txt_subtle, page_fx.content_alpha);
        let content_y = 66;
        let content_h = 632;

        let is_virtual = state.is_virtual_tab();
        let browse_len = state.active_browse_len();
        let active_lib_meta = state.active_library().map(|lib| {
            (
                lib.platform.name.clone(),
                lib.platform.rom_dir.clone(),
                lib.games.len(),
            )
        });
        let filtered_count = state.filtered_libraries().len();
        let green_live = 0xFF22_C55E;

        if is_virtual || active_lib_meta.is_some() {
            let title_sz = theme.scaled_font(38);
            let idx_sz = theme.scaled_font(22);
            let sub_sz = theme.scaled_font(21);
            let (header_title, idx_badge, sub) = if is_virtual {
                let base_title = match state.current_category() {
                    CategoryTab::Recent => "最近游玩",
                    CategoryTab::Favorite => "我的收藏",
                    _ => "",
                };
                if let Some(fp) = state.virtual_filter_platform() {
                    let short = grid_short_name(&fp.name);
                    let title = format!("{base_title} · {short}");
                    let sub = format!("{browse_len} 款游戏 · 按 B 显示全部");
                    (title, format!("{browse_len:02} 款"), sub)
                } else {
                    let sub = format!("{browse_len} 款游戏 · 跨平台视图 · Y 筛选平台");
                    (base_title.to_string(), format!("{browse_len:02} 款"), sub)
                }
            } else {
                let (plat_name, _, lib_games_len) = active_lib_meta.as_ref().unwrap();
                let title = if let Some(folder) = state.current_folder.as_deref() {
                    format!("{plat_name} / {folder}")
                } else {
                    plat_name.clone()
                };
                let sub = if state.current_folder.is_some() {
                    format!(
                        "{browse_len} 项 · B 返回上级 · {}",
                        state.user_prefs.browse_mode.label()
                    )
                } else if state.user_prefs.browse_mode == BrowseMode::Folder {
                    format!("{browse_len} 项 ({lib_games_len} 款)")
                } else {
                    format!("{lib_games_len} 款游戏")
                };
                (
                    title,
                    format!("{:02} / {:02}", state.platform_idx + 1, filtered_count),
                    sub,
                )
            };
            canvas.draw_text_ellipsis(
                left_x,
                content_y,
                title_sz,
                page_txt_main,
                left_w - 96,
                &header_title,
            );
            let bw = canvas.measure_text(idx_sz, &idx_badge);
            canvas.draw_text(
                left_x + left_w - bw,
                content_y + 12,
                idx_sz,
                page_txt_subtle,
                bw + 8,
                &idx_badge,
            );

            let sub_y = content_y + 48;
            canvas.draw_text_ellipsis(left_x, sub_y, sub_sz, page_txt_subtle, left_w, &sub);
            canvas.fill_rect(left_x, content_y + 82, left_w, 1, with_alpha(divider, 135));

            // Main Game List: Scheme D borderless left-bleed ribbon + rapid-scroll damping
            let visible = theme.visible_rows.clamp(4, 6);
            let list_y = content_y + 92;
            let row_h = ((content_h - 94) / visible as i32).clamp(74, 86);
            let (start, end) = visible_window(browse_len, state.game_idx, visible);
            let browse_window = state.active_browse_window(start, end);

            if browse_len == 0 && is_virtual {
                let empty_msg = match state.current_category() {
                    CategoryTab::Recent => "暂无游玩记录，启动任意游戏后自动记录",
                    CategoryTab::Favorite => "暂无收藏游戏，在列表按 SELECT 一键收藏",
                    _ => "暂无游戏",
                };
                canvas.draw_text_ellipsis(
                    left_x + 12,
                    list_y + 24,
                    theme.scaled_font(22),
                    page_txt_subtle,
                    left_w - 24,
                    empty_msg,
                );
            }

            let has_wallpaper = state.has_backdrop_visual();
            if browse_len > 0 {
                let pill_y = list_y + (state.cursor_y_anim * row_h as f32).round() as i32;
                let pill_h = row_h - 8;
                if let Some((spec, img)) = theme
                    .frames
                    .selection
                    .as_ref()
                    .and_then(|s| state.cached_theme_asset(&s.src).map(|i| (s, i)))
                {
                    canvas.draw_nine_slice(
                        img,
                        left_x,
                        pill_y,
                        left_w,
                        pill_h,
                        spec.slice,
                        spec.alpha,
                        spec.fill_center,
                    );
                } else {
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
            }

            let unsel_sz = theme.scaled_font(27);
            let sel_sz = if rapid_scrolling {
                unsel_sz
            } else {
                theme.scaled_font(30)
            };
            let gold_star = apply_alpha_mul(0xFFFA_CC15, page_fx.content_alpha);
            let cnt_sz = theme.scaled_font(20);
            let susp_badge_sz = theme.scaled_font(18);
            for (slot, idx) in (start..end).enumerate() {
                let selected = idx == state.game_idx;
                let ry = list_y + slot as i32 * row_h;
                let text_col = if selected { page_txt_main } else { page_txt_subtle };
                let font_sz = if selected { sel_sz } else { unsel_sz };
                let text_x = if selected && !rapid_scrolling {
                    left_x + 24
                } else {
                    left_x + 18
                };
                let ty = ry + (row_h - 8 - font_sz as i32) / 2;

                match &browse_window[slot] {
                    BrowseItem::Folder {
                        name, game_count, ..
                    } => {
                        let label = format!("📁  {name}");
                        let cnt_label = format!("{game_count} 款 ›");
                        let cw = canvas.measure_text(cnt_sz, &cnt_label);
                        let cy = ry + (row_h - 8 - cnt_sz as i32) / 2;
                        let cnt_col = if selected { accent } else { page_txt_subtle };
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

            if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_list.take()) {
                t.list_ms += t0.elapsed().as_millis() as u64;
            }

            if theme.show_media_stage {
                let t_stage = timing.as_ref().map(|_| Instant::now());
                let selected_item = if state.game_idx >= start && state.game_idx < end {
                    browse_window.get(state.game_idx - start).cloned()
                } else {
                    state.active_browse_item_at(state.game_idx)
                };
                match selected_item {
                    Some(BrowseItem::Folder {
                        name,
                        rel_path,
                        game_count,
                    }) => {
                        let cx = right_x + 12;
                        let cy = content_y + 24;
                        let cw = right_w - 24;
                        let ch = 370;
                        draw_panel_surface(
                            canvas,
                            state,
                            theme.frames.card.as_ref(),
                            cx,
                            cy,
                            cw,
                            ch,
                            theme.card_radius,
                            card_bg,
                            hairline,
                            theme.shadow_strength,
                        );
                        canvas.fill_round_rect(cx + 28, cy + 28, 52, 6, 3, accent);
                        canvas.draw_text(cx + 28, cy + 56, theme.scaled_font(56), accent, 90, "📁");
                        canvas.draw_text_ellipsis(
                            cx + 28,
                            cy + 132,
                            theme.scaled_font(34),
                            page_txt_main,
                            cw - 56,
                            &name,
                        );
                        let rom_dir_prefix = active_lib_meta
                            .as_ref()
                            .map(|(_, rom_dir, _)| rom_dir.as_str())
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
                            page_txt_subtle,
                            cw - 56,
                            &full_rel,
                        );
                        canvas.fill_rect(cx + 28, cy + 228, cw - 56, 1, with_alpha(divider, 150));
                        canvas.draw_text(
                            cx + 28,
                            cy + 250,
                            theme.scaled_font(24),
                            page_txt_main,
                            cw - 56,
                            &format!("包含 {game_count} 款游戏"),
                        );
                        canvas.draw_text(
                            cx + 28,
                            cy + 296,
                            theme.scaled_font(20),
                            page_txt_subtle,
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

                        let cover_ptr = game.cover_path.as_ref().and_then(|p| {
                            let t_cov = timing.as_ref().map(|_| Instant::now());
                            let img = state.get_cover(p).map(|img| img as *const DecodedImage);
                            if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_cov) {
                                t.cover_ms += t0.elapsed().as_millis() as u64;
                                t.cover_count += 1;
                            }
                            img
                        });
                        let cover_pending = cover_ptr.is_none()
                            && game
                                .cover_path
                                .as_deref()
                                .is_some_and(|p| state.is_cover_pending(p));
                        state.prefetch_adjacent_covers();

                        let t_stage_media = timing.as_ref().map(|_| Instant::now());
                        if !state.hide_selected_cover_for_launch {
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
                                    page_txt_main,
                                    page_txt_subtle,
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
                        } else if !cover_pending {
                            render_tactile_media(
                                canvas,
                                &theme,
                                plat,
                                &game.title,
                                accent,
                                card_bg,
                                surface,
                                page_txt_main,
                                page_txt_subtle,
                                hairline,
                                theme.shadow_strength,
                                is_light,
                                stage_x,
                                stage_y,
                                stage_w,
                                stage_h,
                            );
                        }

                        }
                        if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_stage_media) {
                            t.stage_media_ms += t0.elapsed().as_millis() as u64;
                        }

                        // Top-right cover badge when highlighted game is suspended in background or has `.resume.state`
                        let t_stage_resume = timing.as_ref().map(|_| Instant::now());
                        let has_resume = !is_susp && state.selected_has_resume_state(&plat.id, &game.rom_path);
                        if !state.hide_selected_cover_for_launch && (is_susp || has_resume) {
                            let (btxt, bcol) = if is_susp {
                                ("● HOME 秒回", green_live)
                            } else {
                                ("● 续玩", accent)
                            };
                            let bsz = theme.scaled_font(19);
                            let bw = canvas.measure_text(bsz, btxt) + 22;
                            let bh = 34;
                            let bx = stage_x + stage_w - bw - 14;
                            let by = stage_y + 14;
                            canvas.fill_round_rect(bx, by, bw, bh, 17, 0xE00B_1018);
                            canvas.stroke_round_rect(bx, by, bw, bh, 17, with_alpha(bcol, 220));
                            canvas.draw_text_centered(
                                bx + bw / 2,
                                by + (bh - bsz as i32) / 2,
                                bsz,
                                bcol,
                                bw - 8,
                                btxt,
                            );
                        }

                        if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_stage_resume) {
                            t.stage_resume_ms += t0.elapsed().as_millis() as u64;
                        }

                        // Editorial Spec Plate below showcase (compact Play Record + Hardware Watermark).
                        let t_stage_spec = timing.as_ref().map(|_| Instant::now());
                        // Adapts cleanly to Dark/Light themes and protects readability over bright/busy wallpapers.
                        let has_wp = state.has_backdrop_visual();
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
                            let denom = (grad_h - 1).max(1) as f32;
                            for py in grad_top..706 {
                                let t = ((py - grad_top) as f32 / denom).clamp(0.0, 1.0);
                                let a = (t * t * max_a).round() as u8;
                                if a > 0 {
                                    canvas.fill_rect(
                                        right_x,
                                        py,
                                        right_w,
                                        1,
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

                        let lbl_col = apply_alpha_mul(
                            with_alpha(
                                txt_subtle,
                                if has_wp {
                                    235
                                } else if is_light {
                                    205
                                } else {
                                    185
                                },
                            ),
                            page_fx.content_alpha,
                        );
                        let sep_col = apply_alpha_mul(
                            with_alpha(
                                divider,
                                if has_wp {
                                    170
                                } else if is_light {
                                    135
                                } else {
                                    115
                                },
                            ),
                            page_fx.content_alpha,
                        );
                        let spec_col = apply_alpha_mul(
                            with_alpha(
                                txt_subtle,
                                if has_wp {
                                    205
                                } else if is_light {
                                    145
                                } else {
                                    115
                                },
                            ),
                            page_fx.content_alpha,
                        );
                        let muted_val_col = apply_alpha_mul(
                            with_alpha(
                                txt_subtle,
                                if has_wp {
                                    235
                                } else if is_light {
                                    215
                                } else {
                                    195
                                },
                            ),
                            page_fx.content_alpha,
                        );
                        let wp_shadow = apply_alpha_mul(
                            if is_light {
                                with_alpha(0x00FF_FFFF, 185)
                            } else {
                                with_alpha(0x0000_0000, 180)
                            },
                            page_fx.content_alpha,
                        );

                        let metrics: [(&str, &str, u32); 3] = [
                            (
                                "游玩时长",
                                dur_val.as_str(),
                                if play_secs > 0 { page_txt_main } else { muted_val_col },
                            ),
                            (
                                "游玩次数",
                                cnt_val.as_str(),
                                if play_count > 0 { page_txt_main } else { muted_val_col },
                            ),
                            ("运行核心", core_val.as_str(), page_txt_main),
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
                        if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_stage_spec) {
                            t.stage_spec_ms += t0.elapsed().as_millis() as u64;
                        }
                    }
                    None => {}
                }
                if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_stage) {
                    t.stage_ms += t0.elapsed().as_millis() as u64;
                }
            }
        } else {
            canvas.draw_text(left_x, content_y + 32, theme.scaled_font(36), page_txt_main, left_w, "准备好装入游戏");
            canvas.draw_text(
                left_x,
                content_y + 88,
                theme.scaled_font(20),
                page_txt_subtle,
                left_w,
                "将 ROM 放入对应平台目录即可自动识别：",
            );
            let path_str = format!("{}", state.games_dir.display());
            let path_sz = theme.scaled_font(20);
            let pw = (canvas.measure_text(path_sz, &path_str) + 32).min(left_w);
            canvas.fill_round_rect(left_x, content_y + 126, pw, 42, 10, badge_bg);
            canvas.stroke_round_rect(left_x, content_y + 126, pw, 42, 10, hairline);
            canvas.draw_text_ellipsis(left_x + 16, content_y + 135, path_sz, page_txt_main, pw - 24, &path_str);

            let tip_sz = theme.scaled_font(20);
            canvas.draw_text(left_x, content_y + 196, tip_sz, page_txt_subtle, left_w, "•  短按 Y 浏览平台 · 长按 Y 手动云同步");
            canvas.draw_text(left_x, content_y + 234, tip_sz, page_txt_subtle, left_w, "•  按 START 切换核心与云存档方式");
            canvas.draw_text(left_x, content_y + 272, tip_sz, page_txt_subtle, left_w, "•  按 BACK 打开系统设置菜单");

            let cx = right_x + 24;
            let cy = content_y + 32;
            let cw = right_w - 48;
            let ch = 410;
            draw_panel_surface(
                canvas,
                state,
                theme.frames.card.as_ref(),
                cx,
                cy,
                cw,
                ch,
                theme.card_radius,
                card_bg,
                hairline,
                theme.shadow_strength,
            );
            canvas.fill_round_rect(cx + 28, cy + 28, 44, 6, 3, accent);
            canvas.draw_text(cx + 28, cy + 64, theme.scaled_font(36), page_txt_main, cw - 56, "FluxOS");
            canvas.draw_text_ellipsis(
                cx + 28,
                cy + 116,
                theme.scaled_font(20),
                page_txt_subtle,
                cw - 56,
                &format!("当前主题 · {}", theme.name),
            );
            canvas.fill_rect(cx + 28, cy + 162, cw - 56, 1, with_alpha(divider, 140));
            let card_info_sz = theme.scaled_font(20);
            canvas.draw_text(cx + 28, cy + 188, card_info_sz, page_txt_subtle, cw - 56, "1024 × 768 · Mali-G52 GLES2");
            canvas.draw_text(cx + 28, cy + 226, card_info_sz, page_txt_subtle, cw - 56, "evdev 全按键 · UART1 摇杆灯");
            canvas.draw_text(cx + 28, cy + 264, card_info_sz, accent, cw - 56, "支持 Web 强调色与平台壁纸");
        }

        if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_list.take()) {
            t.list_ms += t0.elapsed().as_millis() as u64;
        }
        let t_rest = timing.as_ref().map(|_| Instant::now());

        // 4. Bottom Physical Keycap Bar (left) + Fixed-Width Suspended Game Pill (bottom-right)
        if theme.show_key_hints {
            canvas.fill_rect(28, 708, SCREEN_W as i32 - 56, 1, with_alpha(divider, 140));
            let key_sz = theme.scaled_font(17);
            let lbl_sz = theme.scaled_font(19);
            let mut kx = 28;
            let ky = 738;
            let a_lbl = match state.active_browse_item_at(state.game_idx) {
                Some(BrowseItem::Folder { .. }) => "进入",
                Some(BrowseItem::Game(row)) if state.is_suspended_rom(&row.game.rom_path) => "继续",
                _ => "启动",
            };
            let b_lbl = if state.is_virtual_tab() && state.virtual_platform_filter.is_some() {
                "全部"
            } else if state.current_folder.is_some() {
                "上级"
            } else {
                "返回"
            };
            kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "A", a_lbl, accent, is_light, badge_bg, hairline, txt_subtle, state.cached_theme_key_icon("A"));
            kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "B", b_lbl, badge_bg, is_light, badge_bg, hairline, txt_subtle, state.cached_theme_key_icon("B"));
            kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "X", "搜索", badge_bg, is_light, badge_bg, hairline, txt_subtle, state.cached_theme_key_icon("X"));
            kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "Y", "平台", badge_bg, is_light, badge_bg, hairline, txt_subtle, state.cached_theme_key_icon("Y"));
            kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "SEL", "收藏", badge_bg, is_light, badge_bg, hairline, txt_subtle, state.cached_theme_key_icon("SEL"));
            kx = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "ST", "核心/云", badge_bg, is_light, badge_bg, hairline, txt_subtle, state.cached_theme_key_icon("ST"));
            let _ = draw_keycap_hint(canvas, kx, ky, key_sz, lbl_sz, "BACK", "菜单", badge_bg, is_light, badge_bg, hairline, txt_subtle, state.cached_theme_key_icon("BACK"));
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
        if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_rest) {
            t.rest_ms += t0.elapsed().as_millis() as u64;
        }
    }
        if let Some(key) = modal_backdrop_key {
            state.modal_backdrop = Some((key, canvas.alpha_mode, canvas.pixels.clone()));
        }
    }

    let t_overlays = timing.as_ref().map(|_| Instant::now());
    // Shared toast notification (visible over both classic and declarative layouts)
    if let Some((msg, _)) = &state.status_msg {
        let ov = &theme.overlay;
        let toast_sz = theme.scaled_font(20);
        let tw = canvas.measure_text(toast_sz, msg);
        let box_w = (tw + 48).clamp(220, 680);
        let bx = (SCREEN_W as i32 - box_w) / 2;
        let by = ov.toast_y.unwrap_or(648).clamp(12, 710);
        let tr = ov.toast_radius.unwrap_or(12).clamp(0, 23);
        let t_bg = resolve_overlay_color(
            ov.toast_bg.as_deref(),
            card_bg,
            system_accent,
            card_bg,
            surface,
            txt_main,
            divider,
            hairline,
        );
        let t_border = resolve_overlay_color(
            ov.toast_border.as_deref(),
            with_alpha(system_accent, 190),
            system_accent,
            card_bg,
            surface,
            txt_main,
            divider,
            hairline,
        );
        let t_text = resolve_overlay_color(
            ov.toast_text.as_deref(),
            txt_main,
            system_accent,
            card_bg,
            surface,
            txt_main,
            divider,
            hairline,
        );
        let toast_frame = theme
            .overlay
            .toast_frame
            .as_ref()
            .or(theme.frames.toast.as_ref());
        draw_panel_surface(
            canvas,
            state,
            toast_frame,
            bx,
            by,
            box_w,
            46,
            tr,
            t_bg,
            t_border,
            theme.shadow_strength,
        );
        canvas.draw_text_centered(SCREEN_W as i32 / 2, by + 12, toast_sz, t_text, box_w - 24, msg);
    }

    // Long-press Y hold progress pill on main screen (deadzone handled by YButtonTracker)
    if state.y_hold_progress > 0.0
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

    // Determine active overlay key for popup animation transform (applied to topmost overlay only).
    let top_overlay_key: u16 = if state.power_menu.open {
        12
    } else if state.screenshot_gallery.is_some() {
        16
    } else if state.game_switcher.is_some() {
        15
    } else if state.trigger_test_modal.is_some() {
        14
    } else if state.bios_alert_modal.is_some() {
        13
    } else if state.emmc_hook_modal.is_some() {
        11
    } else if state.cloud_sync_overlay.is_some() {
        10
    } else if state.guide_reader.is_some() {
        9
    } else if state.game_detail.is_some() {
        8
    } else if state.start_modal.is_some() {
        7
    } else if state.disc_select.is_some() {
        6
    } else if state.search_modal.is_some() {
        5
    } else if state.info_modal.is_some() {
        4
    } else if state.network_page != NetworkPage::None {
        3
    } else if state.sys_menu.open {
        2
    } else if state.show_grid {
        1
    } else {
        0
    };
    let (pop_alpha, pop_dy, _) =
        state
            .popup_anim
            .sample(Instant::now(), state.effective_anim_speed(), false);
    let apply_top_popup = |canvas: &mut Canvas, key: u16| {
        if top_overlay_key == key && (pop_dy != 0 || pop_alpha < 0.999) {
            canvas.set_draw_transform(pop_dy, pop_alpha);
        }
    };

    // 5. Platform Grid Overlay
    if state.show_grid {
        apply_top_popup(canvas, 1);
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
        canvas.reset_draw_transform();
    }

    // 6. BACK System Menu (6-category linkSlot hierarchy) & Network Subpages
    if state.network_page != NetworkPage::None {
        apply_top_popup(canvas, 3);
        render_network_modal(
            canvas,
            &theme,
            state,
            net,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            system_accent,
            divider,
            hairline,
            is_light,
        );
        canvas.reset_draw_transform();
    } else if state.sys_menu.open {
        let chrome_cached = if top_overlay_key == 2 && pop_alpha >= 0.999 && pop_dy == 0 {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            std::hash::Hash::hash(&modal_backdrop_key, &mut hasher);
            std::hash::Hash::hash(&is_light, &mut hasher);
            std::hash::Hash::hash(&card_bg, &mut hasher);
            std::hash::Hash::hash(&divider, &mut hasher);
            std::hash::Hash::hash(&hairline, &mut hasher);
            std::hash::Hash::hash(&theme.card_radius, &mut hasher);
            std::hash::Hash::hash(&theme.shadow_strength.to_bits(), &mut hasher);
            std::hash::Hash::hash(&state.sys_menu.active_category, &mut hasher);
            std::hash::Hash::hash(&state.sys_menu.sub_page, &mut hasher);
            std::hash::Hash::hash(&canvas.alpha_mode, &mut hasher);
            let chrome_key = std::hash::Hasher::finish(&hasher);
            let hit = state
                .sys_menu_chrome
                .as_ref()
                .map(|(k, px)| *k == chrome_key && px.len() == canvas.pixels.len())
                .unwrap_or(false);
            if hit {
                if let Some((_, ref px)) = state.sys_menu_chrome {
                    canvas.pixels.copy_from_slice(px);
                }
            } else {
                draw_sys_menu_chrome(canvas, &theme, state, card_bg, divider, hairline, is_light);
                state.sys_menu_chrome = Some((chrome_key, canvas.pixels.clone()));
            }
            true
        } else {
            false
        };
        apply_top_popup(canvas, 2);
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
            system_accent,
            divider,
            hairline,
            is_light,
            chrome_cached,
        );
        canvas.reset_draw_transform();
    }

    // 6.2. Info Modal (Hotkeys / Controls Help / Network Services / Mods / DateTime / About)
    if let Some((title, lines)) = state.info_modal.as_ref() {
        apply_top_popup(canvas, 4);
        if title == "关于 FluxOS" {
            render_about_modal(
                canvas,
                state,
                &theme,
                card_bg,
                surface,
                txt_main,
                txt_subtle,
                system_accent,
                divider,
                hairline,
                is_light,
            );
        } else {
            render_info_modal(
                canvas,
                &theme,
                title,
                lines,
                card_bg,
                surface,
                txt_main,
                txt_subtle,
                system_accent,
                divider,
                hairline,
                is_light,
            );
        }
        canvas.reset_draw_transform();
    }

    // 6.5. Cross-Platform Search Modal
    if let Some(sm) = state.search_modal.as_ref() {
        apply_top_popup(canvas, 5);
        render_search_modal(
            canvas,
            &theme,
            state,
            sm,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            system_accent,
            divider,
            hairline,
            is_light,
        );
        canvas.reset_draw_transform();
    }

    // 7. Multi-disc Selection Modal
    if let Some(ds) = state.disc_select.as_ref() {
        apply_top_popup(canvas, 6);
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
        canvas.reset_draw_transform();
    }

    // 7.2. START Quick Modal (Core + Platform/Game Perf + Cloud Sync Profile/Content + Manual Sync)
    if let Some(sm) = state.start_modal.as_ref() {
        apply_top_popup(canvas, 7);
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
        canvas.reset_draw_transform();
    }

    // 7.5. Game Detail Modal (TXT synopsis + looping MP4 preview + guide entry)
    if state.game_detail.is_some() {
        apply_top_popup(canvas, 8);
        super::details::render_game_detail_modal(canvas, &theme, state, accent);
        canvas.reset_draw_transform();
    }

    // 7.6. Guide Reader Overlay (TXT / EPUB, layered above Game Detail)
    if let Some(reader) = state.guide_reader.as_mut() {
        apply_top_popup(canvas, 9);
        super::guide::render_guide_reader(canvas, &theme, reader, accent);
        canvas.reset_draw_transform();
    }

    // 7.7. Manual Cloud Sync Progress / Result Overlay
    if let Some(overlay) = state.cloud_sync_overlay.as_ref() {
        apply_top_popup(canvas, 10);
        render_cloud_sync_overlay(
            canvas,
            &theme,
            overlay,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            system_accent,
            divider,
            hairline,
            is_light,
        );
        canvas.reset_draw_transform();
    }

    // 7.75. eMMC Stock ROMs Hook Confirmation Modal
    if let Some(em) = state.emmc_hook_modal.as_ref() {
        apply_top_popup(canvas, 11);
        render_emmc_hook_modal(
            canvas,
            &theme,
            em,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            system_accent,
            divider,
            hairline,
            is_light,
        );
        canvas.reset_draw_transform();
    }

    // 7.78. Hall-Effect Linear Trigger Live Test Modal
    if let Some(tm) = state.trigger_test_modal {
        apply_top_popup(canvas, 14);
        render_trigger_test_modal(
            canvas,
            &theme,
            tm,
            state.user_prefs.trigger_digital,
            state.user_prefs.stick_deadzone_pct,
            (
                state.user_prefs.stick_cal_lx,
                state.user_prefs.stick_cal_ly,
                state.user_prefs.stick_cal_rx,
                state.user_prefs.stick_cal_ry,
            ),
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            system_accent,
            divider,
            hairline,
        );
        canvas.reset_draw_transform();
    }

    // 7.79. R2 Game Switcher Carousel Modal (P1-1)
    if state.game_switcher.is_some() {
        apply_top_popup(canvas, 15);
        render_game_switcher_modal(
            canvas,
            state,
            &theme,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            system_accent,
            divider,
            hairline,
            is_light,
        );
        canvas.reset_draw_transform();
    }

    // 7.795. Simple Screenshot Gallery Modal (P2-2)
    if state.screenshot_gallery.is_some() {
        apply_top_popup(canvas, 16);
        render_screenshot_gallery_modal(
            canvas,
            state,
            &theme,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            system_accent,
            hairline,
            is_light,
        );
        canvas.reset_draw_transform();
    }

    // 7.8. Pre-launch Missing / Corrupted BIOS Alert Modal
    if let Some(bm) = state.bios_alert_modal.as_ref() {
        apply_top_popup(canvas, 13);
        render_bios_alert_modal(
            canvas,
            &theme,
            bm,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            system_accent,
            divider,
            hairline,
            is_light,
        );
        canvas.reset_draw_transform();
    }

    // 7.8. Long-Press Power Menu Modal (topmost interactive modal)
    if state.power_menu.open {
        apply_top_popup(canvas, 12);
        render_power_menu_modal(
            canvas,
            &theme,
            state.power_menu.selected_idx,
            sys.battery_pct,
            system_accent,
        );
        canvas.reset_draw_transform();
    }

    // 7.9. Smooth Exit Animation for Closing Menus/Overlays (non-blocking reverse slide+fade)
    if !state.sys_menu.open {
        state.sys_menu_chrome = None;
    }

    if top_overlay_key == 0 && state.closing_overlay_key != 0 && pop_alpha > 0.004 {
        canvas.set_draw_transform(pop_dy, pop_alpha);
        match state.closing_overlay_key {
            1 => render_platform_grid(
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
            ),
            2 => render_system_menu(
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
                system_accent,
                divider,
                hairline,
                is_light,
                false,
            ),
            12 => render_power_menu_modal(
                canvas,
                &theme,
                state.power_menu.selected_idx,
                sys.battery_pct,
                system_accent,
            ),
            _ => {}
        }
        canvas.reset_draw_transform();
    }

    // 8. Quick-Jump Initial Letter OSD (1.0s)
    if let Some((letter, _)) = state.jump_osd.as_ref() {
        render_jump_osd(canvas, &theme, letter, card_bg, txt_main, accent);
    }

    // 9. Top Volume & Brightness OSD pills (animated enter/lerp/exit)
    let osd_now = Instant::now();
    let osd_speed = state.effective_anim_speed();
    let mut osd_y_stack = 0i32;
    let osd_frame = theme
        .osd
        .frame
        .as_ref()
        .or(theme.frames.osd.as_ref())
        .and_then(|spec| state.cached_theme_asset(&spec.src).map(|img| (spec, img)));
    if let Some((alpha, dy, bar_val)) = state.volume_osd_anim.sample(osd_now, osd_speed) {
        canvas.set_draw_transform(dy + osd_y_stack, alpha);
        render_osd_bar_with_frame(
            canvas,
            &theme,
            state.active_audio_output.osd_label(),
            bar_val,
            state.volume_osd_anim.target_val,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            system_accent,
            osd_frame,
        );
        canvas.reset_draw_transform();
        osd_y_stack += 54;
    } else if let Some((vol, _)) = state.volume_osd {
        render_osd_bar_with_frame(
            canvas,
            &theme,
            state.active_audio_output.osd_label(),
            vol as f32,
            vol,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            system_accent,
            osd_frame,
        );
        osd_y_stack += 54;
    }
    if let Some((alpha, dy, bar_val)) = state.brightness_osd_anim.sample(osd_now, osd_speed) {
        canvas.set_draw_transform(dy + osd_y_stack, alpha);
        render_osd_bar_with_frame(
            canvas,
            &theme,
            "亮度",
            bar_val,
            state.brightness_osd_anim.target_val,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            system_accent,
            osd_frame,
        );
        canvas.reset_draw_transform();
    }

    if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_overlays) {
        let ms = t0.elapsed().as_millis() as u64;
        t.overlays_ms += ms;
        t.rest_ms += ms;
    }
    if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_total) {
        t.total_ms = t0.elapsed().as_millis() as u64;
    }
}

// ============================================================================
// Declarative Free-Layout Theme Engine (`layout.toml`)
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct LayoutPalette {
    bg_top: u32,
    bg_bot: u32,
    surface: u32,
    card_bg: u32,
    txt_main: u32,
    txt_subtle: u32,
    badge_bg: u32,
    divider: u32,
    accent: u32,
    platform_color: u32,
    hairline: u32,
}

#[derive(Debug, Clone)]
struct LayoutTemplateCtx {
    platform_name: String,
    platform_id: String,
    platform_upper: String,
    platform_index: String,
    platform_count: String,
    platform_spec: String,
    game_title: String,
    game_index: String,
    game_count: String,
    game_core: String,
    play_time: String,
    play_count: String,
    disc_count: String,
    category: String,
    folder: String,
    time: String,
    battery: String,
    theme_name: String,
    web_addr: String,
}

fn resolve_layout_color(spec: &str, pal: &LayoutPalette) -> Option<u32> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "transparent" | "none" => Some(0x0000_0000),
        "accent" => Some(pal.accent),
        "bg" | "background" => Some(pal.bg_top),
        "bg_bottom" => Some(pal.bg_bot),
        "card" => Some(pal.card_bg),
        "surface" => Some(pal.surface),
        "text" | "text_primary" => Some(pal.txt_main),
        "muted" | "text_muted" => Some(pal.txt_subtle),
        "divider" => Some(pal.divider),
        "badge" | "badge_bg" => Some(pal.badge_bg),
        "platform" => Some(pal.platform_color),
        "hairline" => Some(pal.hairline),
        _ => {
            let hex = trimmed.trim_start_matches('#');
            if hex.len() == 6 {
                u32::from_str_radix(hex, 16)
                    .ok()
                    .map(|rgb| 0xFF00_0000 | rgb)
            } else if hex.len() == 8 {
                u32::from_str_radix(hex, 16).ok()
            } else {
                None
            }
        }
    }
}

fn apply_alpha_mul(argb: u32, alpha_mul: f32) -> u32 {
    let base_a = ((argb >> 24) & 0xFF) as f32;
    let out_a = (base_a * alpha_mul.clamp(0.0, 1.0)).round().clamp(0.0, 255.0) as u8;
    with_alpha(argb, out_a)
}

fn build_layout_template_ctx(
    state: &AppState,
    theme: &ThemeScheme,
    sys: &SystemStatus,
    browse_items: &[BrowseItem],
) -> LayoutTemplateCtx {
    let is_virtual = state.is_virtual_tab();
    let active_lib = state.active_library();
    let filtered_count = state.filtered_libraries().len();
    let selected_item = browse_items.get(state.game_idx);

    let (platform_name, platform_id, platform_spec) = if is_virtual {
        let base_name = match state.current_category() {
            CategoryTab::Recent => "最近游玩",
            CategoryTab::Favorite => "我的收藏",
            _ => "跨平台视图",
        };
        let (name, id) = if let Some(fp) = state.virtual_filter_platform() {
            (format!("{base_name} · {}", grid_short_name(&fp.name)), fp.id.clone())
        } else {
            let id = match state.current_category() {
                CategoryTab::Recent => "recent",
                CategoryTab::Favorite => "favorite",
                _ => "all",
            };
            (base_name.to_string(), id.to_string())
        };
        let spec = match selected_item {
            Some(BrowseItem::Game(row)) => platform_hardware_spec(&row.platform),
            _ if state.virtual_platform_filter.is_some() => {
                format!("{} 款游戏 · 按 B 显示全部", browse_items.len())
            }
            _ => format!("{} 款游戏 · 跨平台视图", browse_items.len()),
        };
        (name, id, spec)
    } else if let Some(lib) = active_lib {
        let name = if let Some(folder) = state.current_folder.as_deref() {
            format!("{} / {}", lib.platform.name, folder)
        } else {
            lib.platform.name.clone()
        };
        (
            name,
            lib.platform.id.clone(),
            platform_hardware_spec(&lib.platform),
        )
    } else {
        ("FluxOS".to_string(), String::new(), "1024 × 768 · Pocket AIS".to_string())
    };

    let (game_title, game_core, play_time, play_count, disc_count) = match selected_item {
        Some(BrowseItem::Game(row)) => {
            let rom_str = row.game.rom_path.to_string_lossy();
            let meta = state.play_stats.get(&rom_str);
            let secs = meta.map(|m| m.play_seconds).unwrap_or(0);
            let cnt = meta.map(|m| m.play_count).unwrap_or(0);
            (
                row.game.title.clone(),
                state.active_game_core_label(&row.platform, &row.game.rom_path),
                format_compact_play_time(secs),
                cnt.to_string(),
                row.game.disc_paths.len().max(1).to_string(),
            )
        }
        Some(BrowseItem::Folder {
            name, game_count, ..
        }) => (
            format!("📁 {name}"),
            format!("{game_count} 款游戏"),
            "—".to_string(),
            "0".to_string(),
            "0".to_string(),
        ),
        None => {
            let core = active_lib
                .map(|l| state.active_core_label(&l.platform))
                .unwrap_or_else(|| "—".to_string());
            (
                "暂无游戏".to_string(),
                core,
                "未游玩".to_string(),
                "0".to_string(),
                "0".to_string(),
            )
        }
    };

    let game_index = if browse_items.is_empty() {
        "0".to_string()
    } else {
        (state.game_idx.min(browse_items.len() - 1) + 1).to_string()
    };

    LayoutTemplateCtx {
        platform_upper: platform_id.to_uppercase(),
        platform_name,
        platform_id,
        platform_index: if is_virtual || filtered_count == 0 {
            "01".to_string()
        } else {
            format!("{:02}", state.platform_idx + 1)
        },
        platform_count: format!("{:02}", filtered_count.max(1)),
        platform_spec,
        game_title,
        game_index,
        game_count: browse_items.len().to_string(),
        game_core,
        play_time,
        play_count,
        disc_count,
        category: state.current_category().label().to_string(),
        folder: state.current_folder.clone().unwrap_or_default(),
        time: sys.time_str.clone(),
        battery: sys
            .battery_pct
            .map(|p| format!("{p}%"))
            .unwrap_or_default(),
        theme_name: theme.name.clone(),
        web_addr: state.web_listen_addr.clone().unwrap_or_default(),
    }
}

fn expand_layout_template(template: &str, ctx: &LayoutTemplateCtx) -> String {
    if !template.contains('{') {
        return template.to_string();
    }
    template
        .replace("{platform_name}", &ctx.platform_name)
        .replace("{platform_id}", &ctx.platform_id)
        .replace("{platform_upper}", &ctx.platform_upper)
        .replace("{platform_index}", &ctx.platform_index)
        .replace("{platform_count}", &ctx.platform_count)
        .replace("{platform_spec}", &ctx.platform_spec)
        .replace("{game_title}", &ctx.game_title)
        .replace("{game_index}", &ctx.game_index)
        .replace("{game_count}", &ctx.game_count)
        .replace("{game_core}", &ctx.game_core)
        .replace("{play_time}", &ctx.play_time)
        .replace("{play_count}", &ctx.play_count)
        .replace("{disc_count}", &ctx.disc_count)
        .replace("{category}", &ctx.category)
        .replace("{folder}", &ctx.folder)
        .replace("{time}", &ctx.time)
        .replace("{battery}", &ctx.battery)
        .replace("{theme_name}", &ctx.theme_name)
        .replace("{web_addr}", &ctx.web_addr)
}

#[allow(clippy::too_many_arguments)]
fn fill_linear_gradient_rect(
    canvas: &mut Canvas,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    from: u32,
    to: u32,
    dir: GradientDir,
) {
    if w <= 0 || h <= 0 {
        return;
    }
    let x0 = x.max(0) as usize;
    let y0 = y.max(0) as usize;
    let x1 = (x + w).min(SCREEN_W as i32).max(0) as usize;
    let y1 = (y + h).min(SCREEN_H as i32).max(0) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let fa = ((from >> 24) & 0xFF) as f32;
    let fr = ((from >> 16) & 0xFF) as f32;
    let fg = ((from >> 8) & 0xFF) as f32;
    let fb = (from & 0xFF) as f32;
    let ta = ((to >> 24) & 0xFF) as f32;
    let tr = ((to >> 16) & 0xFF) as f32;
    let tg = ((to >> 8) & 0xFF) as f32;
    let tb = (to & 0xFF) as f32;

    match dir {
        GradientDir::Vertical => {
            let denom = (h - 1).max(1) as f32;
            for py in y0..y1 {
                let t = ((py as i32 - y) as f32 / denom).clamp(0.0, 1.0);
                let a = (fa + (ta - fa) * t).round().clamp(0.0, 255.0) as u32;
                if a == 0 {
                    continue;
                }
                let r = (fr + (tr - fr) * t).round().clamp(0.0, 255.0) as u32;
                let g = (fg + (tg - fg) * t).round().clamp(0.0, 255.0) as u32;
                let b = (fb + (tb - fb) * t).round().clamp(0.0, 255.0) as u32;
                let src = (a << 24) | (r << 16) | (g << 8) | b;
                let row = py * SCREEN_W;
                if a == 255 {
                    canvas.pixels[row + x0..row + x1].fill(src);
                } else {
                    for px in x0..x1 {
                        canvas.pixels[row + px] = blend_pixel(canvas.pixels[row + px], src);
                    }
                }
            }
        }
        GradientDir::Horizontal => {
            let denom = (w - 1).max(1) as f32;
            let mut col_colors = [0u32; SCREEN_W];
            for (px, slot) in col_colors.iter_mut().enumerate().take(x1).skip(x0) {
                let t = ((px as i32 - x) as f32 / denom).clamp(0.0, 1.0);
                let a = (fa + (ta - fa) * t).round().clamp(0.0, 255.0) as u32;
                let r = (fr + (tr - fr) * t).round().clamp(0.0, 255.0) as u32;
                let g = (fg + (tg - fg) * t).round().clamp(0.0, 255.0) as u32;
                let b = (fb + (tb - fb) * t).round().clamp(0.0, 255.0) as u32;
                *slot = (a << 24) | (r << 16) | (g << 8) | b;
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
        GradientDir::None => {
            canvas.fill_rect(x, y, w, h, from);
        }
    }
}

fn is_page_bound_text_template(el: &LayoutElement) -> bool {
    el.text.as_deref().is_some_and(|raw| {
        raw.contains("{platform_") || raw.contains("{game_") || raw.contains("{folder}")
    })
}

#[allow(clippy::too_many_arguments)]
fn render_declarative_layout(
    canvas: &mut Canvas,
    state: &mut AppState,
    theme: &ThemeScheme,
    layout: &ThemeLayout,
    sys: &SystemStatus,
    pal: &LayoutPalette,
    target_accent: u32,
    page_fx: PageTransitionFrame,
    is_light: bool,
    marquee_secs: f32,
    rapid_scrolling: bool,
    mut timing: Option<&mut super::boot_fx::FirstRenderBreakdown>,
) {
    let t_bg = timing.as_ref().map(|_| Instant::now());
    let has_wallpaper_el = layout
        .elements
        .iter()
        .any(|el| el.visible && el.kind == ElementKind::Wallpaper);

    // Cache static declarative gradient + radial ambient glow in `state.bg_cache` LRU keyed on
    // `target_accent`, avoiding per-frame 1024x768 radial glow recomputation during paging.
    if !has_wallpaper_el {
        if state.has_active_dynamic_bg_shader() {
            // GPU dynamic-bg shader applies `wallpaper_dim` via `u_color_a.a`; keep CPU canvas `da == 0`.
            canvas.clear_transparent();
        } else if let Some(anim) = state.animated_bg.as_ref() {
            canvas.alpha_mode = false;
            let dim = state.effective_dynamic_bg_dim();
            anim.blit_cover(
                state.animated_bg_frame,
                &mut canvas.pixels,
                SCREEN_W,
                SCREEN_H,
                dim,
            );
        } else {
            canvas.alpha_mode = false;
            let wallpaper_dim_pct =
                (state.user_prefs.effective_wallpaper_dim() * 100.0).round() as u8;
            let theme_idx = state.theme_idx;
            let wp_ver = state.wallpaper_version;
            if !state.bg_cache_get(
                theme_idx,
                target_accent,
                wp_ver,
                wallpaper_dim_pct,
                &mut canvas.pixels,
            ) {
                canvas.clear_gradient(pal.bg_top, pal.bg_bot);
                if layout.ambient_glow && theme.ambient_glow > 0.005 {
                    canvas.draw_radial_glow(820, 180, 440, target_accent, theme.ambient_glow);
                    canvas.draw_radial_glow(160, 680, 280, target_accent, theme.ambient_glow * 0.35);
                }
                state.bg_cache_put(
                    theme_idx,
                    target_accent,
                    wp_ver,
                    wallpaper_dim_pct,
                    &canvas.pixels,
                );
            }
        }
    } else if state.has_active_dynamic_bg_shader() {
        canvas.clear_transparent();
    } else {
        canvas.clear_gradient(pal.bg_top, pal.bg_bot);
    }
    if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_bg) {
        t.bg_ms += t0.elapsed().as_millis() as u64;
    }

    let content_pal = LayoutPalette {
        txt_main: apply_alpha_mul(pal.txt_main, page_fx.content_alpha),
        txt_subtle: apply_alpha_mul(pal.txt_subtle, page_fx.content_alpha),
        ..*pal
    };

    let browse_items = state.active_browse_items_arc();
    let tpl_ctx = build_layout_template_ctx(state, theme, sys, &browse_items);
    let order = layout.sorted_element_indices();
    let anim_enabled = state.effective_anim_speed() != AnimationSpeed::Off;
    let now_anim = Instant::now();
    let enter_elapsed_ms = now_anim
        .saturating_duration_since(state.page_entered_at)
        .as_secs_f32()
        * 1000.0;
    let idle_elapsed_secs = now_anim
        .saturating_duration_since(state.ui_started_at)
        .as_secs_f32();
    let motion_easing = theme.effective_motion().easing;

    for idx in order {
        let el = &layout.elements[idx];
        if !el.visible {
            continue;
        }
        let (base_x, y, w, h) = el
            .rect
            .scaled_to(layout.base_width, layout.base_height, SCREEN_W as i32, SCREEN_H as i32);
        if w <= 0 || h <= 0 {
            continue;
        }

        let mut anim_dx = 0i32;
        let mut anim_dy = 0i32;
        let mut anim_alpha = 1.0f32;
        if anim_enabled {
            if let Some(enter) = el.enter {
                let (edx, edy, ea) = enter.sample(enter_elapsed_ms, motion_easing);
                anim_dx += edx;
                anim_dy += edy;
                anim_alpha *= ea;
            }
            if let Some(idle) = el.idle {
                let (idy, ia) = idle.sample(idle_elapsed_secs);
                anim_dy += idy;
                anim_alpha *= ia;
            }
        }
        if let Some(focus) = el.focus {
            if matches!(el.kind, ElementKind::GameList | ElementKind::MediaStage)
                && focus.kind == ElementFocusKind::Lift
            {
                anim_dy -= focus.lift_px.clamp(-24, 24);
            }
        }
        if anim_alpha <= 0.004 {
            continue;
        }
        let x = base_x + anim_dx;
        let has_transform = anim_dy != 0 || anim_alpha < 0.999;
        if has_transform {
            canvas.set_draw_transform(anim_dy, anim_alpha);
        }

        let t_el = timing.as_ref().map(|_| Instant::now());
        match el.kind {
            ElementKind::Wallpaper => {
                render_layout_wallpaper(
                    canvas,
                    state,
                    theme,
                    layout,
                    el,
                    target_accent,
                    pal,
                    x,
                    y,
                    w,
                    h,
                );
            }
            ElementKind::Rect => {
                render_layout_rect(canvas, state, theme, el, pal, &tpl_ctx, x, y, w, h);
            }
            ElementKind::Image => {
                render_layout_image(canvas, state, theme, el, pal, &tpl_ctx, x, y, w, h);
            }
            ElementKind::Text => {
                let (tx, ty, alpha_mul) = if is_page_bound_text_template(el) {
                    (x + page_fx.list_dx, y + page_fx.list_dy, page_fx.content_alpha)
                } else {
                    (x, y, 1.0)
                };
                render_layout_text(
                    canvas,
                    state,
                    theme,
                    el,
                    pal,
                    &tpl_ctx,
                    marquee_secs,
                    alpha_mul,
                    tx,
                    ty,
                    w,
                    h,
                );
            }
            ElementKind::CategoryBar => {
                render_layout_category_bar(canvas, state, theme, el, pal, is_light, x, y, w, h);
                if page_fx.active && page_fx.axis == TransitionAxis::Horizontal {
                    render_page_sweep_rail(
                        canvas,
                        (y + h).min(SCREEN_H as i32 - 2),
                        page_fx.sweep_dir,
                        page_fx.sweep_progress,
                        pal.accent,
                    );
                }
            }
            ElementKind::StatusBar => {
                render_layout_status_bar(canvas, state, theme, sys, el, pal, x, y, w, h);
            }
            ElementKind::PlatformIcon => {
                render_layout_platform_icon(
                    canvas,
                    state,
                    el,
                    &content_pal,
                    x + page_fx.list_dx,
                    y + page_fx.list_dy,
                    w,
                    h,
                );
            }
            ElementKind::KeyHints => {
                render_layout_key_hints(canvas, state, theme, &browse_items, pal, is_light, x, y, w, h);
            }
            ElementKind::SuspendedPill => {
                render_layout_suspended_pill(canvas, state, theme, pal, x, y, w, h);
            }
            ElementKind::SpecPlate => {
                render_layout_spec_plate(
                    canvas,
                    state,
                    theme,
                    el,
                    &browse_items,
                    &content_pal,
                    is_light,
                    x + page_fx.stage_dx,
                    y + page_fx.stage_dy,
                    w,
                    h,
                );
            }
            ElementKind::MediaStage => {
                render_layout_media_stage(
                    canvas,
                    state,
                    theme,
                    el,
                    &browse_items,
                    &content_pal,
                    is_light,
                    x + page_fx.stage_dx,
                    y + page_fx.stage_dy,
                    w,
                    h,
                    timing.as_deref_mut(),
                );
            }
            ElementKind::GameList => {
                let gx = x + page_fx.list_dx;
                let gy = y + page_fx.list_dy;
                match el.list_style {
                    ListStyle::Vertical => render_layout_game_list_vertical(
                        canvas,
                        state,
                        theme,
                        el,
                        &browse_items,
                        &content_pal,
                        is_light,
                        marquee_secs,
                        rapid_scrolling,
                        gx,
                        gy,
                        w,
                        h,
                    ),
                    ListStyle::Grid => render_layout_game_list_grid(
                        canvas,
                        state,
                        theme,
                        el,
                        &browse_items,
                        &content_pal,
                        is_light,
                        marquee_secs,
                        gx,
                        gy,
                        w,
                        h,
                        timing.as_deref_mut(),
                    ),
                    ListStyle::Carousel => render_layout_game_list_carousel(
                        canvas,
                        state,
                        theme,
                        el,
                        &browse_items,
                        &content_pal,
                        is_light,
                        marquee_secs,
                        gx,
                        gy,
                        w,
                        h,
                        timing.as_deref_mut(),
                    ),
                }
            }
        }
        if let Some(focus) = el.focus {
            if matches!(el.kind, ElementKind::GameList | ElementKind::MediaStage) {
                let r = el.radius.max(8);
                match focus.kind {
                    ElementFocusKind::Glow => {
                        let a = (focus.intensity.clamp(0.05, 1.0) * 140.0).round() as u8;
                        canvas.stroke_round_rect(x, y, w, h, r, with_alpha(pal.accent, a));
                    }
                    ElementFocusKind::Pulse => {
                        let wave = 0.5 + 0.5 * (idle_elapsed_secs * 3.2).sin();
                        let a = (focus.intensity.clamp(0.05, 1.0) * (70.0 + 110.0 * wave))
                            .round()
                            .clamp(16.0, 220.0) as u8;
                        canvas.stroke_round_rect(x, y, w, h, r, with_alpha(pal.accent, a));
                    }
                    ElementFocusKind::None | ElementFocusKind::Lift => {}
                }
            }
        }
        if has_transform {
            canvas.reset_draw_transform();
        }
        if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_el) {
            let ms = t0.elapsed().as_millis() as u64;
            match el.kind {
                ElementKind::Wallpaper => t.bg_ms += ms,
                ElementKind::CategoryBar | ElementKind::StatusBar => t.topbar_ms += ms,
                ElementKind::GameList => t.list_ms += ms,
                ElementKind::MediaStage | ElementKind::SpecPlate => t.stage_ms += ms,
                ElementKind::Image => {
                    t.decl_img_ms += ms;
                    t.rest_ms += ms;
                }
                ElementKind::PlatformIcon => {
                    t.decl_icon_ms += ms;
                    t.rest_ms += ms;
                }
                ElementKind::Text => {
                    t.decl_text_ms += ms;
                    t.rest_ms += ms;
                }
                ElementKind::KeyHints => {
                    t.decl_keys_ms += ms;
                    t.rest_ms += ms;
                }
                ElementKind::Rect => {
                    t.decl_rect_ms += ms;
                    t.rest_ms += ms;
                }
                ElementKind::SuspendedPill => {
                    t.decl_pill_ms += ms;
                    t.rest_ms += ms;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_layout_wallpaper(
    canvas: &mut Canvas,
    state: &mut AppState,
    theme: &ThemeScheme,
    layout: &ThemeLayout,
    el: &LayoutElement,
    target_accent: u32,
    pal: &LayoutPalette,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    let dim = el
        .dim
        .unwrap_or_else(|| state.user_prefs.effective_wallpaper_dim())
        .clamp(0.0, 0.95);
    let dim_pct = (dim * 100.0).round() as u8;
    let is_fullscreen = x == 0 && y == 0 && w == SCREEN_W as i32 && h == SCREEN_H as i32 && el.radius <= 0;

    if is_fullscreen && state.has_active_dynamic_bg_shader() {
        canvas.clear_transparent();
        return;
    }
    if is_fullscreen {
        if let Some(anim) = state.animated_bg.as_ref() {
            canvas.alpha_mode = false;
            let dyn_dim = el.dim.unwrap_or_else(|| state.effective_dynamic_bg_dim()).clamp(0.0, 0.95);
            anim.blit_cover(
                state.animated_bg_frame,
                &mut canvas.pixels,
                SCREEN_W,
                SCREEN_H,
                dyn_dim,
            );
            return;
        }
    }

    let theme_idx = state.theme_idx;
    let wp_ver = state.wallpaper_version;
    if is_fullscreen
        && state.bg_cache_get(theme_idx, target_accent, wp_ver, dim_pct, &mut canvas.pixels)
    {
        canvas.alpha_mode = false;
        return;
    }

    if let Some(wp) = state.wallpaper_image.as_ref() {
        if el.radius > 0 {
            canvas.draw_image_round_cover(wp, x, y, w, h, el.radius);
        } else {
            canvas.draw_image_cover(wp, x, y, w, h);
        }
    } else if let Some(bg) = state.bg_image.as_ref() {
        canvas.draw_image_fit(bg, x, y, w, h);
    }

    let dim_alpha = (dim * 255.0).round() as u8;
    if dim_alpha > 0 {
        let dim_col = with_alpha(0x0000_0000, dim_alpha);
        if el.radius > 0 {
            canvas.fill_round_rect(x, y, w, h, el.radius, dim_col);
        } else {
            canvas.fill_rect(x, y, w, h, dim_col);
        }
    }

    if layout.ambient_glow && theme.ambient_glow > 0.005 {
        let glow_accent = if is_fullscreen { target_accent } else { pal.accent };
        canvas.draw_radial_glow(x + (w * 4) / 5, y + h / 4, (w / 2).max(200), glow_accent, theme.ambient_glow);
        canvas.draw_radial_glow(x + w / 6, y + (h * 5) / 6, (w / 3).max(160), glow_accent, theme.ambient_glow * 0.35);
    }

    if is_fullscreen {
        state.bg_cache_put(theme_idx, target_accent, wp_ver, dim_pct, &canvas.pixels);
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn render_layout_rect(
    canvas: &mut Canvas,
    state: &mut AppState,
    theme: &ThemeScheme,
    el: &LayoutElement,
    pal: &LayoutPalette,
    ctx: &LayoutTemplateCtx,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    if el.shadow {
        canvas.draw_drop_shadow(x, y, w, h, el.radius.max(0), theme.shadow_strength);
    }
    if let Some(ns) = el.nine_slice.as_ref() {
        let rel = ns.src.replace("{platform}", &ctx.platform_id);
        if let Some(img) = state.get_theme_asset(&rel).cloned() {
            canvas.draw_nine_slice(
                &img,
                x,
                y,
                w,
                h,
                ns.slice,
                ns.alpha * el.alpha,
                ns.fill_center,
            );
            return;
        }
    }
    if let Some(fill_spec) = el.fill.as_deref() {
        if let Some(from_col) = resolve_layout_color(fill_spec, pal) {
            let from_col = apply_alpha_mul(from_col, el.alpha);
            if el.gradient_dir != GradientDir::None {
                if let Some(to_col) = el
                    .gradient_to
                    .as_deref()
                    .and_then(|s| resolve_layout_color(s, pal))
                {
                    let to_col = apply_alpha_mul(to_col, el.alpha);
                    fill_linear_gradient_rect(canvas, x, y, w, h, from_col, to_col, el.gradient_dir);
                } else if el.radius > 0 {
                    canvas.fill_round_rect(x, y, w, h, el.radius, from_col);
                } else {
                    canvas.fill_rect(x, y, w, h, from_col);
                }
            } else if el.radius > 0 {
                canvas.fill_round_rect(x, y, w, h, el.radius, from_col);
            } else {
                canvas.fill_rect(x, y, w, h, from_col);
            }
        }
    }
    if let Some(stroke_spec) = el.stroke.as_deref() {
        if let Some(scol) = resolve_layout_color(stroke_spec, pal) {
            canvas.stroke_round_rect(x, y, w, h, el.radius.max(0), apply_alpha_mul(scol, el.alpha));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_layout_image(
    canvas: &mut Canvas,
    state: &mut AppState,
    theme: &ThemeScheme,
    el: &LayoutElement,
    pal: &LayoutPalette,
    ctx: &LayoutTemplateCtx,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    let primary_rel = el.src.as_deref().map(|s| s.replace("{platform}", &ctx.platform_id));
    let fallback_rel = el
        .fallback_src
        .as_deref()
        .map(|s| s.replace("{platform}", &ctx.platform_id));

    let img_opt = primary_rel
        .as_deref()
        .and_then(|rel| state.get_theme_asset(rel))
        .cloned()
        .or_else(|| {
            fallback_rel
                .as_deref()
                .and_then(|rel| state.get_theme_asset(rel))
                .cloned()
        });

    if let Some(img) = img_opt {
        if el.shadow {
            canvas.draw_drop_shadow(x, y, w, h, el.radius.max(0), theme.shadow_strength);
        }
        match el.fit {
            ImageFit::Cover => {
                if el.radius > 0 {
                    canvas.draw_image_round_cover(&img, x, y, w, h, el.radius);
                } else {
                    canvas.draw_image_cover(&img, x, y, w, h);
                }
            }
            ImageFit::Contain => {
                canvas.draw_image_fit(&img, x, y, w, h);
            }
        }
        if let Some(stroke_spec) = el.stroke.as_deref() {
            if let Some(scol) = resolve_layout_color(stroke_spec, pal) {
                canvas.stroke_round_rect(x, y, w, h, el.radius.max(0), apply_alpha_mul(scol, el.alpha));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_layout_text(
    canvas: &mut Canvas,
    state: &mut AppState,
    theme: &ThemeScheme,
    el: &LayoutElement,
    pal: &LayoutPalette,
    ctx: &LayoutTemplateCtx,
    marquee_secs: f32,
    alpha_mul: f32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    if el.fill.is_some() || el.stroke.is_some() || el.nine_slice.is_some() {
        render_layout_rect(canvas, state, theme, el, pal, ctx, x, y, w, h);
    }
    let raw = el.text.as_deref().unwrap_or("");
    if raw.is_empty() {
        return;
    }
    let expanded = expand_layout_template(raw, ctx);
    let font_sz = theme.scaled_font(el.effective_font_size(24));
    let color = el
        .color
        .as_deref()
        .and_then(|s| resolve_layout_color(s, pal))
        .unwrap_or(pal.txt_main);
    let color = apply_alpha_mul(color, el.alpha * alpha_mul);

    if el.max_lines > 1 {
        let lines = canvas.wrap_text_lines(font_sz, w, el.max_lines, &expanded);
        let step = font_sz as i32 + 6;
        for (i, line) in lines.iter().enumerate() {
            let ly = y + i as i32 * step;
            if ly >= y + h {
                break;
            }
            match el.align {
                TextAlign::Left => canvas.draw_text_ellipsis(x, ly, font_sz, color, w, line),
                TextAlign::Center => canvas.draw_text_centered(x + w / 2, ly, font_sz, color, w, line),
                TextAlign::Right => {
                    let tw = canvas.measure_text(font_sz, line).min(w);
                    canvas.draw_text_ellipsis(x + w - tw, ly, font_sz, color, w, line);
                }
            }
        }
        return;
    }

    let ty = y + ((h - font_sz as i32) / 2).max(0);
    if el.marquee && el.align == TextAlign::Left {
        if canvas.draw_text_marquee(x, ty, font_sz, color, w, &expanded, marquee_secs) {
            state.marquee_active = true;
        }
        return;
    }
    match el.align {
        TextAlign::Left => canvas.draw_text_ellipsis(x, ty, font_sz, color, w, &expanded),
        TextAlign::Center => canvas.draw_text_centered(x + w / 2, ty, font_sz, color, w, &expanded),
        TextAlign::Right => {
            let tw = canvas.measure_text(font_sz, &expanded).min(w);
            canvas.draw_text_ellipsis(x + w - tw, ty, font_sz, color, w, &expanded);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_layout_category_bar(
    canvas: &mut Canvas,
    state: &AppState,
    theme: &ThemeScheme,
    el: &LayoutElement,
    pal: &LayoutPalette,
    is_light: bool,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    let tab_sz = theme.scaled_font(el.effective_font_size(24));
    let mut tx = x;
    let cy = y + h / 2;

    if el.show_brand {
        let brand_sz = theme.scaled_font(el.effective_font_size(24).saturating_sub(2).max(16));
        canvas.fill_circle(tx + 12, cy, 6, pal.accent);
        let bw = canvas.measure_text(brand_sz, "Flux");
        canvas.draw_text(
            tx + 26,
            cy - brand_sz as i32 / 2 - 1,
            brand_sz,
            pal.txt_main,
            bw + 8,
            "Flux",
        );
        tx += bw + 44;
    }

    let visible_tabs = state.visible_tabs();
    let pill_h = (h - 6).clamp(30, 44);
    let pill_y = cy - pill_h / 2;
    let right_limit = x + w;

    for (idx, tab) in visible_tabs.iter().enumerate() {
        let active = idx == state.cat_idx;
        let label = tab.label();
        let lw = canvas.measure_text(tab_sz, label);
        let pw = lw + 20;
        if tx + pw > right_limit {
            break;
        }
        if active {
            match el.category_highlight {
                CategoryHighlightStyle::Ribbon => {
                    fill_horizontal_fade_rect(
                        canvas,
                        tx + 4,
                        pill_y + 4,
                        (pw - 8).max(16),
                        pill_h - 10,
                        pal.accent,
                        if is_light { 24 } else { 22 },
                        0,
                    );
                    fill_horizontal_fade_rect(
                        canvas,
                        tx + 8,
                        pill_y + pill_h - 4,
                        (pw - 16).max(16),
                        3,
                        pal.accent,
                        235,
                        55,
                    );
                }
                CategoryHighlightStyle::Pill => {
                    canvas.fill_round_rect(tx, pill_y, pw, pill_h, pill_h / 2, with_alpha(pal.accent, 38));
                    canvas.stroke_round_rect(tx, pill_y, pw, pill_h, pill_h / 2, with_alpha(pal.accent, 195));
                }
                CategoryHighlightStyle::Underline => {
                    canvas.fill_round_rect(tx + 8, pill_y + pill_h - 4, (pw - 16).max(14), 3, 2, pal.accent);
                }
                CategoryHighlightStyle::Text => {}
            }
        }
        let col = if active {
            if el.category_highlight == CategoryHighlightStyle::Text {
                pal.accent
            } else {
                pal.txt_main
            }
        } else {
            pal.txt_subtle
        };
        let ty = pill_y + (pill_h - tab_sz as i32) / 2 - 1;
        canvas.draw_text(tx + 10, ty, tab_sz, col, lw + 8, label);
        tx += pw + 6;
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn render_layout_status_bar(
    canvas: &mut Canvas,
    state: &AppState,
    theme: &ThemeScheme,
    sys: &SystemStatus,
    el: &LayoutElement,
    pal: &LayoutPalette,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    let mut rx = x + w;
    let cy = y + h / 2;
    let time_sz = theme.scaled_font(el.effective_font_size(22));
    let bat_sz = theme.scaled_font(el.effective_font_size(20).saturating_sub(2).max(14));

    let tw = canvas.measure_text(time_sz, &sys.time_str);
    rx -= tw;
    canvas.draw_text(
        rx,
        cy - time_sz as i32 / 2 - 1,
        time_sz,
        pal.txt_main,
        tw + 6,
        &sys.time_str,
    );
    rx -= 14;

    if let Some(pct) = sys.battery_pct {
        let pct_s = format!("{pct}%");
        let pw = canvas.measure_text(bat_sz, &pct_s);
        rx -= pw;
        canvas.draw_text(
            rx,
            cy - bat_sz as i32 / 2 - 1,
            bat_sz,
            pal.txt_subtle,
            pw + 6,
            &pct_s,
        );
        rx -= 34;

        draw_themed_battery_icon(
            canvas,
            state,
            rx,
            cy - 8,
            pct,
            sys.charging,
            pal.txt_main,
            pal.txt_subtle,
        );
        rx -= 16;
    }

    if rx - 22 >= x {
        draw_themed_wifi_icon(
            canvas,
            state,
            rx - 11,
            cy + 8,
            pal.txt_main,
            pal.txt_subtle,
            sys.wifi_status(),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_layout_platform_icon(
    canvas: &mut Canvas,
    state: &mut AppState,
    el: &LayoutElement,
    pal: &LayoutPalette,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    let plat_opt = state
        .active_library()
        .map(|l| l.platform.clone())
        .or_else(|| state.active_selected_row().map(|r| r.platform));
    let Some(plat) = plat_opt else {
        return;
    };
    if let Some(fill_spec) = el.fill.as_deref() {
        if let Some(c) = resolve_layout_color(fill_spec, pal) {
            canvas.fill_round_rect(x, y, w, h, el.radius.max(0), apply_alpha_mul(c, el.alpha));
        }
    }
    let icon_ptr = state
        .get_platform_icon(&plat.id)
        .map(|img| img as *const DecodedImage);
    if let Some(ptr) = icon_ptr {
        let icon = unsafe { &*ptr };
        canvas.draw_image_fit(icon, x, y, w, h);
    } else {
        let side = w.min(h).max(20);
        let ox = x + (w - side) / 2;
        let oy = y + (h - side) / 2;
        render_platform_media_badge_for_platform(
            canvas,
            &plat,
            ox,
            oy,
            side,
            pal.accent,
            pal.card_bg,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_layout_key_hints(
    canvas: &mut Canvas,
    state: &AppState,
    theme: &ThemeScheme,
    browse_items: &[BrowseItem],
    pal: &LayoutPalette,
    is_light: bool,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    let key_sz = theme.scaled_font(17);
    let lbl_sz = theme.scaled_font(19);
    let cy = y + h / 2;
    let a_lbl = match browse_items.get(state.game_idx) {
        Some(BrowseItem::Folder { .. }) => "进入",
        Some(BrowseItem::Game(row)) if state.is_suspended_rom(&row.game.rom_path) => "继续",
        _ => "启动",
    };
    let b_lbl = if state.is_virtual_tab() && state.virtual_platform_filter.is_some() {
        "全部"
    } else if state.current_folder.is_some() {
        "上级"
    } else {
        "返回"
    };
    let hints: [(&str, &str, u32); 7] = [
        ("A", a_lbl, pal.accent),
        ("B", b_lbl, pal.badge_bg),
        ("X", "搜索", pal.badge_bg),
        ("Y", "平台", pal.badge_bg),
        ("SEL", "收藏", pal.badge_bg),
        ("ST", "核心/云", pal.badge_bg),
        ("BACK", "菜单", pal.badge_bg),
    ];
    let mut kx = x;
    let right_limit = x + w;
    for (k, lbl, cap_bg) in hints {
        let est = (canvas.measure_text(key_sz, k) + 14).max(28) + canvas.measure_text(lbl_sz, lbl) + 16;
        if kx + est > right_limit {
            break;
        }
        kx = draw_keycap_hint(
            canvas,
            kx,
            cy,
            key_sz,
            lbl_sz,
            k,
            lbl,
            cap_bg,
            is_light,
            pal.badge_bg,
            pal.hairline,
            pal.txt_subtle,
            state.cached_theme_key_icon(k),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_layout_suspended_pill(
    canvas: &mut Canvas,
    state: &AppState,
    theme: &ThemeScheme,
    pal: &LayoutPalette,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    let Some(susp) = state.suspended_game.as_ref() else {
        return;
    };
    let green_live = 0xFF22_C55E;
    let pill_h = h.clamp(32, 48);
    let py = y + (h - pill_h) / 2;
    let r = pill_h / 2;
    canvas.fill_round_rect(x, py, w, pill_h, r, with_alpha(pal.surface, 242));
    canvas.stroke_round_rect(x, py, w, pill_h, r, with_alpha(green_live, 215));
    canvas.fill_circle(x + 16, py + pill_h / 2, 5, green_live);

    let home_sz = theme.scaled_font(17);
    let home_txt = "HOME";
    let home_w = canvas.measure_text(home_sz, home_txt) + 14;
    let home_x = x + w - home_w - 8;
    let home_h = (pill_h - 14).max(20);
    let home_y = py + (pill_h - home_h) / 2;
    canvas.fill_round_rect(home_x, home_y, home_w, home_h, home_h / 2, with_alpha(green_live, 42));
    canvas.draw_text_centered(
        home_x + home_w / 2,
        home_y + (home_h - home_sz as i32) / 2,
        home_sz,
        green_live,
        home_w - 4,
        home_txt,
    );

    let title_sz = theme.scaled_font(20);
    let title_max_w = (home_x - (x + 28) - 8).max(48);
    canvas.draw_text_ellipsis(
        x + 28,
        py + (pill_h - title_sz as i32) / 2,
        title_sz,
        pal.txt_main,
        title_max_w,
        &susp.game_title,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_layout_spec_plate(
    canvas: &mut Canvas,
    state: &AppState,
    theme: &ThemeScheme,
    el: &LayoutElement,
    browse_items: &[BrowseItem],
    pal: &LayoutPalette,
    is_light: bool,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    let Some(BrowseItem::Game(row)) = browse_items.get(state.game_idx) else {
        return;
    };
    let game = &row.game;
    let plat = &row.platform;
    let has_wp = state.has_backdrop_visual() && el.show_backdrop;
    if has_wp {
        let tint_rgb = if is_light { 0x00F6_F4EE } else { 0x0008_0A0E };
        let max_a = if is_light { 120 } else { 110 };
        fill_linear_gradient_rect(
            canvas,
            x,
            y,
            w,
            h,
            with_alpha(tint_rgb, 0),
            with_alpha(tint_rgb, max_a),
            GradientDir::Vertical,
        );
    }

    let rom_str = game.rom_path.to_string_lossy();
    let play_meta = state.play_stats.get(&rom_str);
    let play_secs = play_meta.map(|m| m.play_seconds).unwrap_or(0);
    let play_count = play_meta.map(|m| m.play_count).unwrap_or(0);
    let dur_val = format_compact_play_time(play_secs);
    let cnt_val = format!("{play_count} 次");
    let core_val = state.active_game_core_label(plat, &game.rom_path);

    let col_w = (w / 3).max(40);
    let lbl_sz = theme.scaled_font(15);
    let val_sz = theme.scaled_font(20);
    let spec_sz = theme.scaled_font(15);
    let meta_y = if el.show_hardware_spec {
        y + 8
    } else {
        y + ((h - 50) / 2).max(4)
    };
    let sep_col = with_alpha(pal.divider, 145);
    let muted_val_col = with_alpha(pal.txt_subtle, 210);

    let metrics: [(&str, &str, u32); 3] = [
        (
            "游玩时长",
            dur_val.as_str(),
            if play_secs > 0 { pal.txt_main } else { muted_val_col },
        ),
        (
            "游玩次数",
            cnt_val.as_str(),
            if play_count > 0 { pal.txt_main } else { muted_val_col },
        ),
        ("运行核心", core_val.as_str(), pal.txt_main),
    ];

    for (i, (lbl, val, vcol)) in metrics.iter().enumerate() {
        let cx = x + col_w * i as i32 + col_w / 2;
        let cell_max_w = (col_w - 10).max(40);
        if i > 0 {
            canvas.fill_rect(x + col_w * i as i32, meta_y + 6, 1, 38, sep_col);
        }
        canvas.draw_text_centered(cx, meta_y, lbl_sz, pal.txt_subtle, cell_max_w, lbl);
        canvas.draw_text_centered(cx, meta_y + 24, val_sz, *vcol, cell_max_w, val);
    }

    if el.show_hardware_spec && h >= 92 {
        canvas.fill_rect(x + 12, meta_y + 64, (w - 24).max(32), 1, sep_col);
        let hw_spec = platform_hardware_spec(plat);
        canvas.draw_text_centered(
            x + w / 2,
            meta_y + 76,
            spec_sz,
            with_alpha(pal.txt_subtle, 185),
            (w - 12).max(60),
            &hw_spec,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_layout_media_stage(
    canvas: &mut Canvas,
    state: &mut AppState,
    theme: &ThemeScheme,
    el: &LayoutElement,
    browse_items: &[BrowseItem],
    pal: &LayoutPalette,
    is_light: bool,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    mut timing: Option<&mut super::boot_fx::FirstRenderBreakdown>,
) {
    let green_live = 0xFF22_C55E;
    match browse_items.get(state.game_idx).cloned() {
        Some(BrowseItem::Folder {
            name, game_count, ..
        }) => {
            canvas.draw_drop_shadow(x, y, w, h, theme.card_radius, theme.shadow_strength);
            canvas.fill_round_rect(x, y, w, h, theme.card_radius, pal.card_bg);
            canvas.stroke_round_rect(x, y, w, h, theme.card_radius, pal.hairline);
            canvas.fill_round_rect(x + 24, y + 24, 48, 6, 3, pal.accent);
            canvas.draw_text(x + 24, y + 48, theme.scaled_font(52), pal.accent, 84, "📁");
            canvas.draw_text_ellipsis(x + 24, y + 118, theme.scaled_font(30), pal.txt_main, w - 48, &name);
            canvas.draw_text_ellipsis(
                x + 24,
                y + 168,
                theme.scaled_font(20),
                pal.txt_subtle,
                w - 48,
                &format!("包含 {game_count} 款游戏 · 按 A 进入"),
            );
        }
        Some(BrowseItem::Game(row)) => {
            if state.hide_selected_cover_for_launch {
                return;
            }
            let game = &row.game;
            let plat = &row.platform;
            let is_susp = state.is_suspended_rom(&game.rom_path);
            let fade_dy = ((1.0 - state.cover_fade) * 14.0) as i32;
            let sy = y + fade_dy;
            let use_framed = match el.cover_mode {
                CoverMode::Framed => true,
                CoverMode::Raw => false,
                CoverMode::Auto => state.user_prefs.cover_presentation == CoverPresentation::Framed,
            };

            let cover_ptr = game.cover_path.as_ref().and_then(|p| {
                let t_cov = timing.as_ref().map(|_| Instant::now());
                let img = state.get_cover(p).map(|img| img as *const DecodedImage);
                if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_cov) {
                    t.cover_ms += t0.elapsed().as_millis() as u64;
                    t.cover_count += 1;
                }
                img
            });
            let cover_pending = cover_ptr.is_none()
                && game
                    .cover_path
                    .as_deref()
                    .is_some_and(|p| state.is_cover_pending(p));
            state.prefetch_adjacent_covers();

            if let Some(ptr) = cover_ptr {
                let img = unsafe { &*ptr };
                if use_framed {
                    render_framed_cover(
                        canvas,
                        theme,
                        plat,
                        &game.title,
                        Some(img),
                        0.0,
                        pal.accent,
                        pal.card_bg,
                        pal.surface,
                        pal.txt_main,
                        pal.txt_subtle,
                        pal.hairline,
                        theme.shadow_strength,
                        is_light,
                        x,
                        sy,
                        w,
                        h,
                    );
                } else {
                    let sw = (w - 16).max(1) as f32 / img.width.max(1) as f32;
                    let sh = (h - 16).max(1) as f32 / img.height.max(1) as f32;
                    let sc = sw.min(sh);
                    let dw = ((img.width as f32 * sc) as i32).max(1);
                    let dh = ((img.height as f32 * sc) as i32).max(1);
                    let ox = x + (w - dw) / 2;
                    let oy = sy + (h - dh) / 2;
                    canvas.draw_drop_shadow(ox, oy, dw, dh, el.radius.max(8), theme.shadow_strength);
                    let (rx, ry, rw, rh) = canvas.draw_image_fit(img, x + 8, sy + 8, w - 16, h - 16);
                    canvas.stroke_round_rect(rx, ry, rw, rh, 2, pal.hairline);
                }
            } else if !cover_pending {
                render_tactile_media(
                    canvas,
                    theme,
                    plat,
                    &game.title,
                    pal.accent,
                    pal.card_bg,
                    pal.surface,
                    pal.txt_main,
                    pal.txt_subtle,
                    pal.hairline,
                    theme.shadow_strength,
                    is_light,
                    x,
                    sy,
                    w,
                    h,
                );
            }

            let has_resume = !is_susp
                && el.show_suspended_badge
                && state.selected_has_resume_state(&plat.id, &game.rom_path);
            if (is_susp && el.show_suspended_badge) || has_resume {
                let (btxt, bcol) = if is_susp {
                    ("● HOME 秒回", green_live)
                } else {
                    ("● 续玩", pal.accent)
                };
                let bsz = theme.scaled_font(19);
                let bw = canvas.measure_text(bsz, btxt) + 22;
                let bh = 34;
                let bx = x + w - bw - 14;
                let by = sy + 14;
                canvas.fill_round_rect(bx, by, bw, bh, 17, 0xE00B_1018);
                canvas.stroke_round_rect(bx, by, bw, bh, 17, with_alpha(bcol, 220));
                canvas.draw_text_centered(bx + bw / 2, by + (bh - bsz as i32) / 2, bsz, bcol, bw - 8, btxt);
            }
        }
        None => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn render_layout_game_list_vertical(
    canvas: &mut Canvas,
    state: &mut AppState,
    theme: &ThemeScheme,
    el: &LayoutElement,
    browse_items: &[BrowseItem],
    pal: &LayoutPalette,
    is_light: bool,
    marquee_secs: f32,
    rapid_scrolling: bool,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    if browse_items.is_empty() {
        canvas.draw_text_centered(
            x + w / 2,
            y + h / 2 - 14,
            theme.scaled_font(22),
            pal.txt_subtle,
            w - 24,
            "暂无游戏 · 将 ROM 放入对应平台目录即可识别",
        );
        return;
    }

    let visible = el.visible_rows.clamp(2, 12);
    let row_h = (h / visible as i32).max(40);
    let (start, end) = visible_window(browse_items.len(), state.game_idx, visible);
    let is_virtual = state.is_virtual_tab();
    let damping = rapid_scrolling && el.rapid_scroll_damping;
    let has_wallpaper = state.has_backdrop_visual();

    let sel_y = y + (state.cursor_y_anim * row_h as f32).round() as i32;
    let pill_h = (row_h - 8).max(28);
    match el.selection_style {
        SelectionStyle::Ribbon => {
            draw_borderless_selection_row(
                canvas,
                x,
                sel_y,
                w,
                pill_h,
                pal.accent,
                is_light,
                has_wallpaper,
                el.bleed_left,
                Some(x + 24),
                (w / 2).clamp(120, 260),
                damping,
            );
        }
        SelectionStyle::Pill => {
            let r = el.radius.max(12);
            canvas.fill_round_rect(x, sel_y, w, pill_h, r, with_alpha(pal.accent, 38));
            canvas.stroke_round_rect(x, sel_y, w, pill_h, r, with_alpha(pal.accent, 210));
        }
        SelectionStyle::Outline => {
            let r = el.radius.max(10);
            canvas.stroke_round_rect(x, sel_y, w, pill_h, r, with_alpha(pal.accent, 230));
        }
        SelectionStyle::Bar => {
            let pad = (pill_h / 6).clamp(6, 12);
            canvas.fill_round_rect(x, sel_y + pad, 4, (pill_h - pad * 2).max(16), 2, pal.accent);
        }
        SelectionStyle::None => {}
    }

    let unsel_sz = theme.scaled_font(el.effective_font_size(26));
    let sel_sz = if damping {
        unsel_sz
    } else {
        theme.scaled_font(el.selected_font_size.unwrap_or_else(|| el.effective_font_size(26) + 3))
    };
    let gold_star = 0xFFFA_CC15;
    let green_live = 0xFF22_C55E;
    let cnt_sz = theme.scaled_font(19);
    let susp_badge_sz = theme.scaled_font(17);

    for (slot, idx) in (start..end).enumerate() {
        let selected = idx == state.game_idx;
        let ry = y + slot as i32 * row_h;
        let text_col = if selected { pal.txt_main } else { pal.txt_subtle };
        let font_sz = if selected { sel_sz } else { unsel_sz };
        let text_x = if selected && !damping { x + 24 } else { x + 18 };
        let ty = ry + (pill_h - font_sz as i32) / 2;

        match &browse_items[idx] {
            BrowseItem::Folder {
                name, game_count, ..
            } => {
                let label = format!("📁  {name}");
                let cnt_label = format!("{game_count} 款 ›");
                let cw = canvas.measure_text(cnt_sz, &cnt_label);
                let cy = ry + (pill_h - cnt_sz as i32) / 2;
                canvas.draw_text(
                    x + w - 16 - cw,
                    cy,
                    cnt_sz,
                    if selected { pal.accent } else { pal.txt_subtle },
                    cw + 6,
                    &cnt_label,
                );
                let max_w = (w - (text_x - x) - 22 - cw).max(48);
                if selected {
                    if canvas.draw_text_marquee(text_x, ty, font_sz, text_col, max_w, &label, marquee_secs) {
                        state.marquee_active = true;
                    }
                } else {
                    canvas.draw_text_ellipsis(text_x, ty, font_sz, text_col, max_w, &label);
                }
            }
            BrowseItem::Game(row) => {
                let game = &row.game;
                let is_fav = el.show_stars
                    && state.play_stats.is_favorite(&game.rom_path.to_string_lossy());
                let is_susp = el.show_badges && state.is_suspended_rom(&game.rom_path);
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
                    let star_sz = theme.scaled_font(21);
                    let sy = ry + (pill_h - star_sz as i32) / 2;
                    canvas.draw_text(x + w - 32, sy, star_sz, gold_star, 28, "★");
                    right_reserve += 30;
                }
                if is_susp {
                    let btxt = "挂起中";
                    let btw = canvas.measure_text(susp_badge_sz, btxt);
                    let bpw = btw + 16;
                    let bph = 26;
                    let bpx = x + w - right_reserve - bpw;
                    let bpy = ry + (pill_h - bph) / 2;
                    canvas.fill_round_rect(bpx, bpy, bpw, bph, 13, with_alpha(green_live, 45));
                    canvas.stroke_round_rect(bpx, bpy, bpw, bph, 13, with_alpha(green_live, 200));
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
                let max_w = (w - (text_x - x) - 4 - right_reserve).max(48);
                if selected {
                    if canvas.draw_text_marquee(text_x, ty, font_sz, text_col, max_w, &label, marquee_secs) {
                        state.marquee_active = true;
                    }
                } else {
                    canvas.draw_text_ellipsis(text_x, ty, font_sz, text_col, max_w, &label);
                }
            }
        }
    }
}

#[inline(always)]
fn dim_color_toward_black(color: u32, darken_alpha: u8) -> u32 {
    if darken_alpha == 0 {
        return color;
    }
    let a = (color >> 24) & 0xFF;
    let inv = 255u32 - darken_alpha as u32;
    let r = (((color >> 16) & 0xFF) * inv + 127) / 255;
    let g = (((color >> 8) & 0xFF) * inv + 127) / 255;
    let b = ((color & 0xFF) * inv + 127) / 255;
    (a << 24) | (r << 16) | (g << 8) | b
}

/// Returns `true` if `veil_alpha` was fused directly into the opaque card draw (skipping a second full-card pass).
struct CoverCardDrawResult {
    veil_fused: bool,
    floating_media: bool,
}

#[allow(clippy::too_many_arguments)]
fn draw_cover_card_content(
    canvas: &mut Canvas,
    state: &mut AppState,
    theme: &ThemeScheme,
    item: &BrowseItem,
    pal: &LayoutPalette,
    is_light: bool,
    selected: bool,
    show_stars: bool,
    show_badges: bool,
    marquee_secs: f32,
    use_framed: bool,
    cx: i32,
    cy: i32,
    cw: i32,
    ch: i32,
    radius: i32,
    title_sz: u16,
    veil_alpha: u8,
    mut timing: Option<&mut super::boot_fx::FirstRenderBreakdown>,
) -> CoverCardDrawResult {
    let gold_star = 0xFFFA_CC15;
    let green_live = 0xFF22_C55E;
    let footer_h = (title_sz as i32 + 12).clamp(28, 42);
    let art_h = (ch - footer_h).max(32);

    match item {
        BrowseItem::Folder {
            name, game_count, ..
        } => {
            canvas.fill_round_rect(cx, cy, cw, ch, radius, with_alpha(pal.card_bg, 255));
            canvas.fill_round_rect(cx + 6, cy + 6, cw - 12, art_h - 6, (radius - 4).max(4), with_alpha(pal.surface, 220));
            let icon_sz = theme.scaled_font(44);
            canvas.draw_text_centered(
                cx + cw / 2,
                cy + (art_h - icon_sz as i32) / 2 - 10,
                icon_sz,
                pal.accent,
                cw - 16,
                "📁",
            );
            let sub_sz = theme.scaled_font(16);
            canvas.draw_text_centered(
                cx + cw / 2,
                cy + art_h - 26,
                sub_sz,
                pal.txt_subtle,
                cw - 16,
                &format!("{game_count} 款"),
            );
            let ty = cy + art_h + (footer_h - title_sz as i32) / 2;
            canvas.draw_text_centered(cx + cw / 2, ty, title_sz, if selected { pal.txt_main } else { pal.txt_subtle }, cw - 16, name);
            CoverCardDrawResult {
                veil_fused: false,
                floating_media: false,
            }
        }
        BrowseItem::Game(row) => {
            let game = &row.game;
            let plat = &row.platform;
            let pcol = parse_hex_color(&plat.theme_color, pal.accent);
            let cover_ptr = game.cover_path.as_ref().and_then(|p| {
                let t_cov = timing.as_ref().map(|_| Instant::now());
                let img = state.get_cover(p).map(|img| img as *const DecodedImage);
                if let (Some(t), Some(t0)) = (timing.as_deref_mut(), t_cov) {
                    t.cover_ms += t0.elapsed().as_millis() as u64;
                    t.cover_count += 1;
                }
                img
            });
            let cover_pending = cover_ptr.is_none()
                && game
                    .cover_path
                    .as_deref()
                    .is_some_and(|p| state.is_cover_pending(p));
            if selected {
                state.prefetch_adjacent_covers();
            }

            // 决策 1：仅当 Raw 模式且有封面图时保留平铺圆角原图；
            // 其余情况（Framed 有封面、或任意模式下无封面）统一接入 `render_framed_cover()`（悬浮无外框）。
            let is_raw_with_cover = !use_framed && cover_ptr.is_some();
            let effective_veil: u8;
            let veil_fused: bool;
            let floating_media: bool;

            if is_raw_with_cover {
                let img = unsafe { &*cover_ptr.unwrap() };
                let fused_opaque_dark = img.is_opaque && (!is_light || veil_alpha == 0);
                veil_fused = fused_opaque_dark;
                effective_veil = if veil_fused { veil_alpha } else { 0 };
                floating_media = false;
                if fused_opaque_dark {
                    let foot_overlap = radius.min(art_h);
                    let footer_bg = dim_color_toward_black(with_alpha(pal.card_bg, 255), veil_alpha);
                    canvas.fill_round_rect(
                        cx,
                        cy + art_h - foot_overlap,
                        cw,
                        footer_h + foot_overlap,
                        radius,
                        footer_bg,
                    );
                    canvas.draw_image_round_cover_dimmed(img, cx, cy, cw, art_h, radius, veil_alpha);
                } else {
                    canvas.fill_round_rect(cx, cy, cw, ch, radius, with_alpha(pal.card_bg, 255));
                    canvas.draw_image_round_cover(img, cx + 4, cy + 4, cw - 8, art_h - 4, (radius - 3).max(4));
                }
            } else {
                // 悬浮实体载体：去掉大黑/灰卡片外框，仅对聚焦卡渲染投影（邻卡/小卡强制 0.0 保 60fps）。
                // 通过直接压暗实体颜色实现景深，避免矩形半透明遮罩在光盘/卡带周围留下方框暗影。
                floating_media = true;
                veil_fused = true;
                effective_veil = veil_alpha;
                let shadow = if selected {
                    theme.shadow_strength.max(0.35)
                } else {
                    0.0
                };
                let dim = |c: u32| -> u32 {
                    if veil_alpha > 0 {
                        dim_color_toward_black(c, veil_alpha)
                    } else {
                        c
                    }
                };
                let eff_accent = dim(pcol);
                let eff_card_bg = dim(pal.card_bg);
                let eff_surface = dim(pal.surface);
                let eff_txt_main = dim(pal.txt_main);
                let eff_txt_subtle = dim(pal.txt_subtle);
                let eff_hairline = with_alpha(
                    if is_light { 0x0000_0000 } else { 0x00FF_FFFF },
                    if veil_alpha > 0 {
                        ((40u32 * (255 - veil_alpha as u32)) / 255) as u8
                    } else {
                        40
                    },
                );
                let img_opt = cover_ptr.map(|ptr| unsafe { &*ptr });
                if !cover_pending {
                    render_framed_cover(
                        canvas,
                        theme,
                        plat,
                        &game.title,
                        img_opt,
                        0.0,
                        eff_accent,
                        eff_card_bg,
                        eff_surface,
                        eff_txt_main,
                        eff_txt_subtle,
                        eff_hairline,
                        shadow,
                        is_light,
                        cx,
                        cy,
                        cw,
                        art_h,
                    );
                }
            }

            if show_stars && state.play_stats.is_favorite(&game.rom_path.to_string_lossy()) {
                let ssz = theme.scaled_font(18);
                canvas.fill_round_rect(cx + 10, cy + 10, 28, 28, 14, 0xC80A_0D14);
                canvas.draw_text_centered(
                    cx + 24,
                    cy + 14,
                    ssz,
                    dim_color_toward_black(gold_star, effective_veil),
                    24,
                    "★",
                );
            }
            if show_badges && state.is_suspended_rom(&game.rom_path) {
                let bsz = theme.scaled_font(14);
                let bw = 54;
                let badge_col = dim_color_toward_black(green_live, effective_veil);
                canvas.fill_round_rect(cx + cw - bw - 10, cy + 10, bw, 24, 12, 0xDC0B_1018);
                canvas.stroke_round_rect(cx + cw - bw - 10, cy + 10, bw, 24, 12, with_alpha(badge_col, 220));
                canvas.draw_text_centered(cx + cw - bw / 2 - 10, cy + 14, bsz, badge_col, bw - 6, "挂起");
            }

            let ty = cy + art_h + (footer_h - title_sz as i32) / 2;
            let base_tcol = if selected { pal.txt_main } else { pal.txt_subtle };
            let tcol = dim_color_toward_black(base_tcol, effective_veil);
            if selected {
                if canvas.draw_text_marquee(cx + 10, ty, title_sz, tcol, (cw - 20).max(24), &game.title, marquee_secs) {
                    state.marquee_active = true;
                }
            } else {
                canvas.draw_text_centered(cx + cw / 2, ty, title_sz, tcol, (cw - 16).max(24), &game.title);
            }
            CoverCardDrawResult {
                veil_fused,
                floating_media,
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_layout_game_list_grid(
    canvas: &mut Canvas,
    state: &mut AppState,
    theme: &ThemeScheme,
    el: &LayoutElement,
    browse_items: &[BrowseItem],
    pal: &LayoutPalette,
    is_light: bool,
    marquee_secs: f32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    mut timing: Option<&mut super::boot_fx::FirstRenderBreakdown>,
) {
    if browse_items.is_empty() {
        canvas.draw_text_centered(
            x + w / 2,
            y + h / 2 - 14,
            theme.scaled_font(22),
            pal.txt_subtle,
            w - 24,
            "暂无游戏 · 将 ROM 放入对应平台目录即可识别",
        );
        return;
    }

    let cols = el.columns.clamp(2, 6);
    let rows = el.rows.clamp(1, 4);
    let gap = el.gap.clamp(6, 40);
    let per_page = cols * rows;
    let clamped_idx = state.game_idx.min(browse_items.len() - 1);
    let page_offset = (clamped_idx / per_page) * per_page;

    let cell_w = ((w - gap * (cols as i32 - 1)) / cols as i32).max(48);
    let cell_h = ((h - gap * (rows as i32 - 1)) / rows as i32).max(64);
    let radius = el.radius.max(10);
    let base_sz = theme.scaled_font(el.effective_font_size(18));
    let sel_sz = theme.scaled_font(el.selected_font_size.unwrap_or_else(|| el.effective_font_size(18) + 2));

    let use_framed = match el.cover_mode {
        CoverMode::Framed => true,
        CoverMode::Raw => false,
        CoverMode::Auto => state.user_prefs.cover_presentation == CoverPresentation::Framed,
    };

    for (slot, item) in browse_items.iter().skip(page_offset).take(per_page).enumerate() {
        let abs_idx = page_offset + slot;
        let selected = abs_idx == clamped_idx;
        if selected && state.hide_selected_cover_for_launch {
            continue;
        }
        let col = (slot % cols) as i32;
        let row = (slot / cols) as i32;
        let cx = x + col * (cell_w + gap);
        let cy = y + row * (cell_h + gap);

        let res = draw_cover_card_content(
            canvas,
            state,
            theme,
            item,
            pal,
            is_light,
            selected,
            el.show_stars,
            el.show_badges,
            marquee_secs,
            use_framed,
            cx,
            cy,
            cell_w,
            cell_h,
            radius,
            if selected { sel_sz } else { base_sz },
            0,
            timing.as_deref_mut(),
        );
        if selected && !res.floating_media {
            canvas.draw_drop_shadow(cx, cy, cell_w, cell_h, radius, theme.shadow_strength);
        }

        if selected {
            match el.selection_style {
                SelectionStyle::Outline | SelectionStyle::Ribbon | SelectionStyle::Pill => {
                    canvas.stroke_round_rect(cx, cy, cell_w, cell_h, radius, pal.accent);
                    canvas.stroke_round_rect(cx + 1, cy + 1, cell_w - 2, cell_h - 2, (radius - 1).max(0), with_alpha(pal.accent, 210));
                }
                SelectionStyle::Bar => {
                    canvas.fill_round_rect(cx + 12, cy + cell_h - 5, (cell_w - 24).max(16), 4, 2, pal.accent);
                }
                SelectionStyle::None => {}
            }
        } else {
            canvas.stroke_round_rect(cx, cy, cell_w, cell_h, radius, pal.hairline);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_layout_game_list_carousel(
    canvas: &mut Canvas,
    state: &mut AppState,
    theme: &ThemeScheme,
    el: &LayoutElement,
    browse_items: &[BrowseItem],
    pal: &LayoutPalette,
    is_light: bool,
    marquee_secs: f32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    mut timing: Option<&mut super::boot_fx::FirstRenderBreakdown>,
) {
    if browse_items.is_empty() {
        canvas.draw_text_centered(
            x + w / 2,
            y + h / 2 - 14,
            theme.scaled_font(22),
            pal.txt_subtle,
            w - 24,
            "暂无游戏 · 将 ROM 放入对应平台目录即可识别",
        );
        return;
    }

    let count = browse_items.len();
    let center_idx = state.game_idx.min(count - 1);
    let visible = el.visible_rows.clamp(3, 7);
    let half = (visible / 2) as i32;
    let gap = el.gap.clamp(8, 40) as f32;
    let radius = el.radius.max(12);

    let center_h = (h as f32) * 0.94;
    let center_w = (center_h * 0.98).min((w as f32) * 0.36);
    let step1 = center_w * 0.5 + gap + center_w * 0.76 * 0.5;
    let step2 = center_w * 0.60 + gap;
    let carousel_off = state.carousel_offset;
    let use_framed = match el.cover_mode {
        CoverMode::Framed => true,
        CoverMode::Raw => false,
        CoverMode::Auto => state.user_prefs.cover_presentation == CoverPresentation::Framed,
    };

    let unsel_sz = theme.scaled_font(el.effective_font_size(18));
    let sel_sz = theme.scaled_font(el.selected_font_size.unwrap_or_else(|| el.effective_font_size(18) + 4));

    // Collect candidate slots including one extra ring on each side for smooth slide-in/out,
    // then sort by distance from center descending so the focused card sits cleanly on top.
    let mut slots: Vec<(usize, f32, f32)> = Vec::with_capacity((half as usize * 2) + 5);
    for off in -(half + 2)..=(half + 2) {
        let target_i = center_idx as i32 + off;
        if target_i < 0 || target_i >= count as i32 {
            continue;
        }
        let f_off = off as f32 + carousel_off;
        slots.push((target_i as usize, f_off, f_off.abs()));
    }
    slots.sort_by(|a, b| b.2.total_cmp(&a.2));

    let mid_x = x as f32 + w as f32 * 0.5;
    for (target_i, f_off, abs_d) in slots {
        let item = &browse_items[target_i];
        let scale = if abs_d <= 1.0 {
            1.0 - 0.22 * abs_d
        } else if abs_d <= 2.0 {
            0.78 - 0.16 * (abs_d - 1.0)
        } else {
            (0.62 - 0.12 * (abs_d - 2.0)).max(0.46)
        };
        let cw = (center_w * scale).round() as i32;
        let ch = (center_h * scale).round() as i32;
        let horiz = if abs_d <= 1.0 {
            abs_d * step1
        } else {
            step1 + (abs_d - 1.0) * step2
        };
        let cx = (mid_x + f_off.signum() * horiz - cw as f32 * 0.5).round() as i32;
        let cy = y + (h - ch) / 2 + (abs_d.min(1.0) * 10.0).round() as i32;
        if cx + cw < x || cx > x + w {
            continue;
        }

        let focus_weight = (1.0 - abs_d).clamp(0.0, 1.0);
        let selected = abs_d < 0.5;
        if selected && state.hide_selected_cover_for_launch {
            continue;
        }

        let veil_alpha = if is_light {
            (abs_d * 34.0).clamp(0.0, 95.0).round() as u8
        } else {
            (abs_d * 52.0).clamp(0.0, 130.0).round() as u8
        };

        let res = draw_cover_card_content(
            canvas,
            state,
            theme,
            item,
            pal,
            is_light,
            selected,
            el.show_stars,
            el.show_badges,
            marquee_secs,
            use_framed,
            cx,
            cy,
            cw,
            ch,
            radius,
            if selected { sel_sz } else { unsel_sz },
            veil_alpha,
            timing.as_deref_mut(),
        );

        if !res.veil_fused && veil_alpha > 0 {
            let veil_rgb = if is_light { 0x00F6_F4EE } else { 0x0006_080D };
            canvas.fill_round_rect(cx, cy, cw, ch, radius, with_alpha(veil_rgb, veil_alpha));
        }

        if res.floating_media {
            // 悬浮实体载体不套矩形边框；聚焦态用标题下方精致强调短条提示
            if focus_weight > 0.02 && el.selection_style != SelectionStyle::None {
                let accent_a = (255.0 * focus_weight).round().clamp(0.0, 255.0) as u8;
                let bar_w = ((cw as f32 * 0.38).round() as i32).clamp(48, 136);
                canvas.fill_round_rect(
                    cx + (cw - bar_w) / 2,
                    cy + ch + 3,
                    bar_w,
                    3,
                    2,
                    with_alpha(pal.accent, accent_a),
                );
            }
        } else if focus_weight > 0.02 {
            let accent_a = (255.0 * focus_weight).round().clamp(0.0, 255.0) as u8;
            let inner_a = (210.0 * focus_weight).round().clamp(0.0, 255.0) as u8;
            match el.selection_style {
                SelectionStyle::Outline | SelectionStyle::Ribbon | SelectionStyle::Pill => {
                    canvas.stroke_round_rect(cx, cy, cw, ch, radius, with_alpha(pal.accent, accent_a));
                    canvas.stroke_round_rect(
                        cx + 1,
                        cy + 1,
                        cw - 2,
                        ch - 2,
                        (radius - 1).max(0),
                        with_alpha(pal.accent, inner_a),
                    );
                }
                SelectionStyle::Bar => {
                    canvas.fill_round_rect(
                        cx + 18,
                        cy + ch - 5,
                        (cw - 36).max(20),
                        4,
                        2,
                        with_alpha(pal.accent, accent_a),
                    );
                }
                SelectionStyle::None => {}
            }
        } else {
            canvas.stroke_round_rect(cx, cy, cw, ch, radius, pal.hairline);
        }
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
    let scrim = resolve_overlay_scrim(theme, 0xC8F0_ECE4, 0xD807_090E, is_light);
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);
    let dlg = resolve_dialog_style(theme, with_alpha(card_bg, 248), _surface, txt_main, accent, divider, hairline, 18);

    let items = sm.items();
    let total_count = items.len();
    let has_game = sm.game.is_some();
    let vis_rows = StartQuickModalState::VISIBLE_ROWS.min(total_count);
    let scroll = sm.scroll.min(total_count.saturating_sub(vis_rows));
    let end = (scroll + vis_rows).min(total_count);

    let mw = 720;
    let mh = if total_count >= StartQuickModalState::VISIBLE_ROWS {
        572
    } else {
        (80 + vis_rows as i32 * 56 + 110).clamp(380, 572)
    };
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    let dlg_frame = theme.dialog.frame.as_ref().or(theme.frames.panel.as_ref());
    draw_panel_surface(
        canvas,
        state,
        dlg_frame,
        mx,
        my,
        mw,
        mh,
        dlg.radius,
        dlg.bg,
        dlg.border,
        dlg.shadow,
    );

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

    let row_label_val = |kind: StartQuickItem| -> (&'static str, String) {
        match kind {
            StartQuickItem::Core => {
                if let Some(g) = sm.game.as_ref() {
                    (
                        "游戏运行核心",
                        format!(
                            "◀  {}  ▶",
                            state.game_core_override_label(&sm.platform, &g.rom_path)
                        ),
                    )
                } else {
                    (
                        "平台默认核心",
                        format!("◀  {}  ▶", state.active_core_label(&sm.platform)),
                    )
                }
            }
            StartQuickItem::PlatformPerf => (
                "平台性能模式",
                format!("◀  {}  ▶", state.platform_perf_override_label(&sm.platform)),
            ),
            StartQuickItem::GamePerf => {
                let v = if let Some(g) = sm.game.as_ref() {
                    format!(
                        "◀  {}  ▶",
                        state.game_perf_override_label(&sm.platform, &g.rom_path.to_string_lossy())
                    )
                } else {
                    "未选中游戏".to_string()
                };
                ("游戏性能模式", v)
            }
            StartQuickItem::PlatformRenderScale => (
                "平台渲染分辨率",
                format!(
                    "◀  {}  ▶",
                    state.platform_render_scale_override_label(&sm.platform)
                ),
            ),
            StartQuickItem::GameRenderScale => {
                let v = if let Some(g) = sm.game.as_ref() {
                    format!(
                        "◀  {}  ▶",
                        state.game_render_scale_override_label(
                            &sm.platform,
                            &g.rom_path.to_string_lossy()
                        )
                    )
                } else {
                    "未选中游戏".to_string()
                };
                ("游戏渲染分辨率", v)
            }
            StartQuickItem::PlatformFan => (
                "平台风扇模式",
                format!("◀  {}  ▶", state.platform_fan_mode_label(&sm.platform.id)),
            ),
            StartQuickItem::PlatformBezel => (
                "平台边框遮罩",
                format!("◀  {}  ▶", state.platform_bezel_label_for(&sm.platform.id)),
            ),
            StartQuickItem::PlatformBios => (
                "平台 BIOS 文件",
                format!(
                    "◀  {}  ▶",
                    state.platform_bios_file_label_for(&sm.platform.id)
                ),
            ),
            StartQuickItem::ListSortFilter => (
                "列表排序与筛选",
                format!("◀  {}  ▶", state.game_list_sort.label()),
            ),
            StartQuickItem::ManualCloudSync => {
                let v = if state.has_configured_cloud_profile() {
                    "A / Y 立即同步 ›".to_string()
                } else {
                    "未配置 · 按 A 查看 ›".to_string()
                };
                ("立即同步云存档", v)
            }
            StartQuickItem::RandomGame => ("随机游玩一款", "A 立即随机启动 ›".to_string()),
            StartQuickItem::PlayStats => ("游玩统计总览", "A 查看总时长与排行 ›".to_string()),
        }
    };

    let start_y = my + 78;
    let lbl_sz = theme.scaled_font(22);
    let val_sz = theme.scaled_font(19);
    let grp_sz = theme.scaled_font(18);
    let box_h = 46;
    let item_gap = 6;
    let mut cur_y = start_y;
    let mut last_section: Option<&'static str> = None;

    for (slot, idx) in (scroll..end).enumerate() {
        let item = items[idx];
        let sec = item.section_title(has_game);
        if last_section != Some(sec) {
            if slot > 0 {
                cur_y += 10;
            }
            canvas.fill_round_rect(mx + 34, cur_y + 2, 4, 16, 2, accent);
            canvas.draw_text(mx + 46, cur_y, grp_sz, with_alpha(accent, 235), 260, sec);
            let gw = canvas.measure_text(grp_sz, sec);
            let line_x = mx + 56 + gw;
            let line_w = (mx + mw - 36 - line_x).max(0);
            if line_w > 12 {
                canvas.fill_rect(
                    line_x,
                    cur_y + grp_sz as i32 / 2 + 1,
                    line_w,
                    1,
                    with_alpha(divider, 120),
                );
            }
            cur_y += grp_sz as i32 + 10;
            last_section = Some(sec);
        }

        let (label, val) = row_label_val(item);
        let sel = idx == sm.selected_idx;
        if sel {
            draw_borderless_selection_row(
                canvas,
                mx + 22,
                cur_y,
                mw - 44,
                box_h,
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
        let ly = cur_y + (box_h - lbl_sz as i32) / 2;
        let vy = cur_y + (box_h - val_sz as i32) / 2;
        canvas.draw_text(mx + 44, ly, lbl_sz, lcol, 240, label);
        let vw = canvas.measure_text(val_sz, &val).min(380);
        canvas.draw_text_ellipsis(mx + mw - 42 - vw, vy, val_sz, vcol, 380, &val);
        cur_y += box_h + item_gap;
    }

    if total_count > vis_rows {
        let track_x = mx + mw - 14;
        let track_y = start_y + 4;
        let track_h = (my + mh - 64 - track_y).max(80);
        canvas.fill_round_rect(track_x, track_y, 4, track_h, 2, with_alpha(txt_subtle, 55));
        let thumb_h = ((track_h * vis_rows as i32) / total_count as i32).max(40);
        let max_scroll = total_count.saturating_sub(vis_rows).max(1);
        let thumb_y = track_y + ((track_h - thumb_h) * scroll as i32) / max_scroll as i32;
        canvas.fill_round_rect(track_x, thumb_y, 4, thumb_h, 2, with_alpha(accent, 210));
    }

    canvas.fill_rect(mx + 26, my + mh - 52, mw - 52, 1, with_alpha(divider, 150));
    canvas.draw_text_centered(
        mx + mw / 2,
        my + mh - 36,
        theme.scaled_font(18),
        txt_subtle,
        mw - 52,
        "[◀▶ / A] 切换   ·   [Y] 立即云同步   ·   [B / START] 关闭",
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
        CloudSyncStage::Running(status) => {
            canvas.stroke_round_rect(mx + 28, box_y, mw - 56, box_h, 12, with_alpha(accent, 180));
            let elapsed = ov.started_at.elapsed().as_secs();
            let msg = format!("{status} ({elapsed}s)");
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
    let scrim = resolve_overlay_scrim(theme, 0xC8F0_ECE4, 0xD807_090E, is_light);
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);
    let dlg = resolve_dialog_style(theme, card_bg, surface, txt_main, accent, divider, hairline, theme.card_radius);

    let mw = 952;
    let mh = 676;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    let dlg_frame = theme.dialog.frame.as_ref().or(theme.frames.panel.as_ref());
    draw_panel_surface(
        canvas,
        state,
        dlg_frame,
        mx,
        my,
        mw,
        mh,
        dlg.radius,
        dlg.bg,
        dlg.border,
        dlg.shadow,
    );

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

        draw_themed_battery_icon(
            canvas,
            state,
            rx,
            19,
            pct,
            sys.charging,
            txt_main,
            txt_subtle,
        );
        rx -= 16;
    }

    draw_themed_wifi_icon(canvas, state, rx - 11, 35, txt_main, txt_subtle, sys.wifi_status());
    let _ = (badge_bg, accent);
}

/// Crisp anti-aliased fan-shaped Wi-Fi icon (bottom dot + 3 concentric 90° upward arcs).
/// `cx` is horizontal center; `bottom_y` is the baseline near the bottom of the dot.
/// When `connected == false`, draws a subtle diagonal slash across the muted fan.
/// Render the status bar Wi-Fi icon using the 3-state model:
/// - `WifiStatus::Off`: draw nothing.
/// - `WifiStatus::Disconnected`: draw muted Wi-Fi fan with diagonal slash.
/// - `WifiStatus::Connected`: draw neutral foreground Wi-Fi signal icon (never follows platform accent).
fn draw_status_bar_wifi_icon(
    canvas: &mut Canvas,
    cx: i32,
    bottom_y: i32,
    accent: u32,
    txt_subtle: u32,
    status: WifiStatus,
) {
    match status {
        WifiStatus::Off => {}
        WifiStatus::Disconnected => {
            draw_wifi_icon(canvas, cx, bottom_y, 1.0, with_alpha(txt_subtle, 150), false);
        }
        WifiStatus::Connected => {
            draw_wifi_icon(canvas, cx, bottom_y, 1.0, accent, true);
        }
    }
}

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

fn draw_padlock_icon(canvas: &mut Canvas, x: i32, y: i32, color: u32, bg_col: u32) {
    canvas.stroke_round_rect(x + 2, y, 9, 8, 4, color);
    canvas.stroke_round_rect(x + 3, y + 1, 7, 7, 3, color);
    canvas.fill_round_rect(x, y + 6, 13, 9, 2, color);
    canvas.fill_rect(x + 6, y + 9, 1, 3, bg_col);
}

/// Crisp vector icons for the 6 top-level settings categories.
fn category_icon_key(cat: SysCategory) -> &'static str {
    match cat {
        SysCategory::Appearance => "cat_main_ui",
        SysCategory::DisplayAudio => "cat_display",
        SysCategory::GameVideo => "cat_game",
        SysCategory::Controls => "cat_controls",
        SysCategory::Network => "cat_network",
        SysCategory::System => "cat_system",
    }
}

fn draw_themed_battery_icon(
    canvas: &mut Canvas,
    state: &AppState,
    bx: i32,
    by: i32,
    pct: u8,
    charging: bool,
    txt_main: u32,
    txt_subtle: u32,
) {
    let icon = if charging {
        state
            .cached_theme_icon("battery_charging")
            .or_else(|| state.cached_theme_icon("battery"))
    } else if pct <= 15 {
        state
            .cached_theme_icon("battery_low")
            .or_else(|| state.cached_theme_icon("battery"))
    } else if pct >= 80 {
        state
            .cached_theme_icon("battery_full")
            .or_else(|| state.cached_theme_icon("battery"))
    } else if pct >= 35 {
        state
            .cached_theme_icon("battery_mid")
            .or_else(|| state.cached_theme_icon("battery"))
    } else {
        state.cached_theme_icon("battery")
    };
    if let Some(img) = icon {
        canvas.draw_image_fit(img, bx, by - 1, 30, 19);
        return;
    }
    canvas.stroke_round_rect(bx, by, 28, 17, 3, txt_subtle);
    canvas.fill_rect(bx + 28, by + 5, 2, 7, txt_subtle);
    let fill_w = ((pct as i32 * 22) / 100).clamp(2, 22);
    let fill_col = if charging {
        0xFF22_C55E
    } else if pct <= 15 {
        0xFFEF_4444
    } else {
        txt_main
    };
    canvas.fill_round_rect(bx + 3, by + 3, fill_w, 11, 2, fill_col);
}

fn draw_themed_wifi_icon(
    canvas: &mut Canvas,
    state: &AppState,
    cx: i32,
    bottom_y: i32,
    accent: u32,
    txt_subtle: u32,
    status: WifiStatus,
) {
    let custom = match status {
        WifiStatus::Off => None,
        WifiStatus::Connected => state
            .cached_theme_icon("wifi_connected")
            .or_else(|| state.cached_theme_icon("wifi")),
        WifiStatus::Disconnected => state
            .cached_theme_icon("wifi_disconnected")
            .or_else(|| state.cached_theme_icon("wifi_off")),
    };
    if let Some(img) = custom {
        canvas.draw_image_fit(img, cx - 12, bottom_y - 20, 24, 22);
        return;
    }
    draw_status_bar_wifi_icon(canvas, cx, bottom_y, accent, txt_subtle, status);
}

#[allow(clippy::too_many_arguments)]
fn draw_panel_surface(
    canvas: &mut Canvas,
    state: &AppState,
    frame_spec: Option<&NineSliceSpec>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    radius: i32,
    bg: u32,
    border: u32,
    shadow: f32,
) {
    if let Some((spec, img)) =
        frame_spec.and_then(|s| state.cached_theme_asset(&s.src).map(|i| (s, i)))
    {
        if shadow > 0.01 {
            canvas.draw_drop_shadow(x, y, w, h, radius, shadow);
        }
        canvas.draw_nine_slice(img, x, y, w, h, spec.slice, spec.alpha, spec.fill_center);
        return;
    }
    canvas.draw_drop_shadow(x, y, w, h, radius, shadow);
    canvas.fill_round_rect(x, y, w, h, radius, bg);
    canvas.stroke_round_rect(x, y, w, h, radius, border);
}

fn draw_category_icon(
    canvas: &mut Canvas,
    cat: SysCategory,
    x: i32,
    y: i32,
    size: i32,
    color: u32,
    custom_icon: Option<&DecodedImage>,
) {
    if let Some(img) = custom_icon {
        canvas.draw_image_fit(img, x, y, size, size);
        return;
    }
    canvas.fill_round_rect(x, y, size, size, 10, with_alpha(color, 30));
    canvas.stroke_round_rect(x, y, size, size, 10, with_alpha(color, 115));
    let cx = x + size / 2;
    let cy = y + size / 2;
    match cat {
        SysCategory::Appearance => {
            // 2x2 editorial layout tiles
            canvas.fill_round_rect(cx - 9, cy - 9, 8, 8, 2, color);
            canvas.fill_round_rect(cx + 1, cy - 9, 8, 8, 2, with_alpha(color, 150));
            canvas.fill_round_rect(cx - 9, cy + 1, 8, 8, 2, with_alpha(color, 150));
            canvas.stroke_round_rect(cx + 1, cy + 1, 8, 8, 2, color);
        }
        SysCategory::DisplayAudio => {
            // Monitor bezel + stand
            canvas.stroke_round_rect(cx - 10, cy - 8, 20, 13, 3, color);
            canvas.fill_rect(cx - 7, cy - 5, 14, 7, with_alpha(color, 75));
            canvas.fill_rect(cx - 2, cy + 5, 4, 3, color);
            canvas.fill_rect(cx - 6, cy + 8, 12, 2, color);
        }
        SysCategory::GameVideo => {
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
            draw_wifi_icon(canvas, cx, cy + 8, 0.95, color, true);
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
        SysMenuItem::Brightness | SysMenuItem::BlueLight | SysMenuItem::AutoRefreshRate => {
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
        SysMenuItem::ShaderFilter | SysMenuItem::FrameBlend | SysMenuItem::HandheldColor | SysMenuItem::GbPalette => {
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
        SysMenuItem::FontScale
        | SysMenuItem::ListLayout
        | SysMenuItem::ShowRecentTab
        | SysMenuItem::AnimationSpeed => {
            canvas.fill_rect(cx - 7, cy - 5, 14, 2, color);
            canvas.fill_rect(cx - 7, cy - 1, 10, 2, with_alpha(color, 190));
            canvas.fill_rect(cx - 7, cy + 3, 12, 2, with_alpha(color, 150));
        }
        SysMenuItem::SystemVolume | SysMenuItem::UiSfx | SysMenuItem::BgmToggle => {
            canvas.fill_round_rect(cx - 7, cy - 3, 4, 6, 1, color);
            canvas.fill_round_rect(cx - 4, cy - 5, 4, 10, 1, color);
            canvas.fill_rect(cx + 2, cy - 3, 2, 6, color);
            canvas.fill_rect(cx + 5, cy - 5, 2, 10, with_alpha(color, 150));
        }
        SysMenuItem::FastForwardRate
        | SysMenuItem::ShowFps
        | SysMenuItem::RewindMode
        | SysMenuItem::AutoSaveLoad
        | SysMenuItem::BiosBootAnim
        | SysMenuItem::ControlsGuide
        | SysMenuItem::HotkeyRemap
        | SysMenuItem::DpadDebounce
        | SysMenuItem::TriggerMode
        | SysMenuItem::TriggerTest => {
            canvas.fill_rect(cx - 7, cy - 1, 8, 2, color);
            canvas.fill_rect(cx - 4, cy - 4, 2, 8, color);
            canvas.fill_circle(cx + 4, cy - 2, 2, color);
            canvas.fill_circle(cx + 6, cy + 2, 2, color);
        }
        SysMenuItem::WifiManager | SysMenuItem::NetworkServices => {
            draw_wifi_icon(canvas, cx, cy + 6, 0.72, color, true);
        }
        SysMenuItem::CloudSyncProfile | SysMenuItem::CloudSyncContent => {
            // Minimal cloud silhouette
            canvas.fill_circle(cx - 3, cy, 4, with_alpha(color, 180));
            canvas.fill_circle(cx + 2, cy - 2, 5, color);
            canvas.fill_round_rect(cx - 7, cy, 14, 5, 2, color);
        }
        SysMenuItem::PowerProfile
        | SysMenuItem::FanMode
        | SysMenuItem::AutoSleep
        | SysMenuItem::SleepToPoweroff
        | SysMenuItem::UsbOtgMode => {
            canvas.stroke_circle(cx, cy, 6, color);
            canvas.fill_rect(cx - 1, cy - 8, 2, 6, color);
        }
        SysMenuItem::LedSubmenu
        | SysMenuItem::LedControl
        | SysMenuItem::LedBgmMode
        | SysMenuItem::LedEffect
        | SysMenuItem::LedColorSource
        | SysMenuItem::LedCustomColor
        | SysMenuItem::LedOffInGame => {
            canvas.stroke_circle(cx, cy, 6, color);
            canvas.fill_circle(cx, cy, 3, color);
        }
        SysMenuItem::ModsManager | SysMenuItem::RescanLibrary | SysMenuItem::EmmcRomsHook => {
            canvas.fill_round_rect(cx - 7, cy - 5, 6, 3, 1, color);
            canvas.stroke_round_rect(cx - 7, cy - 3, 14, 10, 2, color);
        }
        SysMenuItem::DateTime => {
            canvas.stroke_circle(cx, cy, 7, color);
            canvas.fill_rect(cx - 1, cy - 4, 2, 5, color);
            canvas.fill_rect(cx, cy, 4, 2, color);
        }
        SysMenuItem::Screenshots => {
            canvas.stroke_round_rect(cx - 8, cy - 6, 16, 12, 3, color);
            canvas.fill_circle(cx - 3, cy - 2, 2, color);
            canvas.fill_rect(cx - 5, cy + 2, 10, 2, color);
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
    key_img: Option<&DecodedImage>,
) -> i32 {
    let kh = 32;
    let kw = if let Some(img) = key_img {
        let aspect = if img.height > 0 {
            img.width as f32 / img.height as f32
        } else {
            1.0
        };
        let w = ((kh as f32 * aspect).round() as i32).clamp(24, 56);
        canvas.draw_image_fit(img, x, cy - kh / 2, w, kh);
        w
    } else {
        let is_accent = cap_bg != neutral_bg;
        let kw = if key.len() <= 1 {
            28
        } else {
            (canvas.measure_text(key_sz, key) + 10).max(36)
        };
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
        kw
    };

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
    draw_panel_surface(
        canvas,
        state,
        theme.dialog.frame.as_ref().or(theme.frames.panel.as_ref()),
        mx,
        my,
        mw,
        mh,
        card_radius,
        card_bg,
        hairline,
        shadow_strength,
    );

    let title_sz = theme.scaled_font(32);
    let hint_sz = theme.scaled_font(21);
    let grid_title = match state.current_category() {
        CategoryTab::All => "选择平台".to_string(),
        CategoryTab::Favorite => "筛选平台 · 收藏".to_string(),
        CategoryTab::Recent => "筛选平台 · 最近".to_string(),
        cat => format!("选择平台 · {}", cat.label()),
    };
    canvas.draw_text(mx + 32, my + 22, title_sz, txt_main, 340, &grid_title);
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

        let (sel_title, sel_sub, sel_bar) = if color_luminance(pcol) < 165 {
            (0xFFFF_FFFF, 0xFFE2_E8F0, 0xFFFF_FFFF)
        } else {
            (0xFF0A_0D12, 0xFF1A_202C, 0xFF0A_0D12)
        };
        if selected {
            canvas.draw_drop_shadow(cx, cy, card_w, card_h, 12, shadow_strength * 0.55);
            canvas.fill_round_rect(cx, cy, card_w, card_h, 12, pcol);
            canvas.fill_round_rect(cx + 8, cy + 18, 4, card_h - 36, 2, sel_bar);
        } else {
            draw_panel_surface(
                canvas,
                state,
                theme.frames.card.as_ref(),
                cx,
                cy,
                card_w,
                card_h,
                12,
                surface,
                hairline,
                0.0,
            );
            canvas.fill_round_rect(cx + 8, cy + 18, 4, card_h - 36, 2, pcol);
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
            render_platform_media_badge_for_platform(
                canvas,
                plat,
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

/// Measured Pocket AIS UART1 LED MCU breath cycle period per brightness level (`1..=4`).
fn led_breath_period_label(brightness: u8) -> &'static str {
    match brightness {
        1 => "~1.3s",
        2 => "~2.5s",
        3 => "~4.3s",
        _ => "~5.7s",
    }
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
        SysMenuItem::AutoRefreshRate => {
            if state.user_prefs.auto_refresh_rate {
                if super::hwctrl::panel_supports_50hz() {
                    "◀  开启 (50/59.7/60.1 Hz)  ▶".into()
                } else {
                    "◀  开启 (59.7/60.1 Hz)  ▶".into()
                }
            } else {
                "◀  关闭 (出厂 59.85 Hz)  ▶".into()
            }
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
        SysMenuItem::FrameBlend => {
            let fb = state.user_prefs.effective_frame_blend(active_plat_id);
            format!("◀  {}  ▶", fb.label())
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
            let dim = if state.has_active_dynamic_bg_shader() {
                state.effective_dynamic_bg_dim()
            } else {
                state.user_prefs.effective_wallpaper_dim()
            };
            let pct = (dim * 100.0).round() as u8;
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
        SysMenuItem::AnimationSpeed => format!("◀  {}  ▶", state.effective_anim_speed().label()),
        SysMenuItem::SystemVolume => format!(
            "◀  {} · {}%  ▶",
            state.active_audio_output.label(),
            state.system_volume
        ),
        SysMenuItem::UiSfx => {
            if state.effective_ui_sfx() {
                "◀  开启  ▶".into()
            } else {
                "◀  关闭  ▶".into()
            }
        }
        SysMenuItem::BgmToggle => {
            if state.user_prefs.bgm_enabled {
                "◀  开 (跟随系统音量)  ▶".into()
            } else {
                "◀  已关闭  ▶".into()
            }
        }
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
        SysMenuItem::RewindMode => format!("◀  {}  ▶", state.rewind_mode_label()),
        SysMenuItem::AutoSaveLoad => {
            let on = state.user_prefs.auto_save_state && state.user_prefs.auto_load_state;
            if on {
                "◀  开启  ▶".into()
            } else {
                "◀  关闭  ▶".into()
            }
        }
        SysMenuItem::BiosBootAnim => {
            if state.user_prefs.bios_boot_anim {
                "◀  开启  ▶".into()
            } else {
                "◀  关闭  ▶".into()
            }
        }
        SysMenuItem::ControlsGuide => "A 查看 ›".into(),
        SysMenuItem::HotkeyRemap => "Web 端 / 游戏内设置 ›".into(),
        SysMenuItem::DpadDebounce => format!("◀  {}  ▶", state.user_prefs.dpad_debounce.label()),
        SysMenuItem::TriggerMode => {
            if state.user_prefs.trigger_digital {
                "◀  数字扳机 (25% 瞬发)  ▶".into()
            } else {
                "◀  线性模拟 (霍尔全行程)  ▶".into()
            }
        }
        SysMenuItem::TriggerTest => "A 实时轴值测试 ›".into(),
        SysMenuItem::WifiManager => {
            if let Some(ssid) = net.and_then(|n| n.wifi_ssid.as_deref()) {
                format!("{ssid} ›")
            } else {
                "A 进入管理 ›".into()
            }
        }
        SysMenuItem::CloudSyncProfile => {
            if state.has_configured_cloud_profile() {
                format!("◀  {}  ▶", state.cloud_profile_label())
            } else {
                "未配置 · 按 A 查看 ›".to_string()
            }
        }
        SysMenuItem::CloudSyncContent => format!("◀  {}  ▶", state.cloud_sync_content_label()),
        SysMenuItem::NetworkServices => {
            if let Some(addr) = state.web_listen_addr.as_deref() {
                format!("http://{addr} ›")
            } else {
                "未联网 ›".into()
            }
        }
        SysMenuItem::PowerProfile => format!("◀  {}  ▶", state.global_perf_display_label()),
        SysMenuItem::FanMode => format!("◀  {}  ▶", state.global_fan_mode_label()),
        SysMenuItem::AutoSleep => format!("◀  {}  ▶", state.sleep_timeout_label()),
        SysMenuItem::SleepToPoweroff => format!("◀  {}  ▶", state.sleep_to_poweroff_label()),
        SysMenuItem::UsbOtgMode => format!("◀  {}  ▶", state.usb_otg_mode.label()),
        SysMenuItem::LedSubmenu => {
            if state.user_prefs.led_enabled {
                format!(
                    "已开启 · 亮度 {}/4 ›",
                    state.user_prefs.effective_led_brightness()
                )
            } else {
                "已关闭 ›".into()
            }
        }
        SysMenuItem::LedControl => {
            if state.user_prefs.led_enabled {
                let bri = state.user_prefs.effective_led_brightness();
                if !state.is_led_effect_disabled()
                    && matches!(
                        state.user_prefs.led_effect,
                        LedEffect::Breath | LedEffect::RainbowBreath
                    )
                {
                    format!(
                        "◀  开 · 亮度 {}/4 (呼吸 {})  ▶",
                        bri,
                        led_breath_period_label(bri)
                    )
                } else {
                    format!("◀  开 · 亮度 {}/4  ▶", bri)
                }
            } else {
                "◀  已关闭  ▶".into()
            }
        }
        SysMenuItem::LedBgmMode => {
            format!("◀  {}  ▶", state.user_prefs.led_bgm_mode.label())
        }
        SysMenuItem::LedEffect => {
            if state.is_led_effect_disabled() {
                format!("已由 {} 接管", state.user_prefs.led_bgm_mode.label())
            } else if matches!(
                state.user_prefs.led_effect,
                LedEffect::Breath | LedEffect::RainbowBreath
            ) {
                let bri = state.user_prefs.effective_led_brightness();
                format!(
                    "◀  {} ({} · 随亮度调节)  ▶",
                    state.user_prefs.led_effect.label(),
                    led_breath_period_label(bri)
                )
            } else {
                format!("◀  {}  ▶", state.user_prefs.led_effect.label())
            }
        }
        SysMenuItem::LedColorSource => {
            if state.is_led_color_source_disabled() {
                "当前模式自动变色".into()
            } else {
                format!("◀  {}  ▶", state.user_prefs.led_color_source.label())
            }
        }
        SysMenuItem::LedCustomColor => {
            let lbl = flux_mod::led_custom_color_label(&state.user_prefs.led_custom_color);
            if state.is_led_custom_color_disabled() {
                format!("{lbl} (仅固定颜色生效)")
            } else {
                format!("◀  {lbl}  ▶")
            }
        }
        SysMenuItem::LedOffInGame => {
            if state.user_prefs.led_off_in_game {
                "◀  进游戏自动关闭  ▶".into()
            } else {
                "◀  保持开启  ▶".into()
            }
        }
        SysMenuItem::ModsManager => format!("{} 个核心 Mod · A 查看 ›", state.core_mods.len()),
        SysMenuItem::RescanLibrary => "A 立即扫描 ›".into(),
        SysMenuItem::EmmcRomsHook => format!("{} ›", state.emmc_hook_status.label()),
        SysMenuItem::DateTime => "A 查看系统时间 ›".into(),
        SysMenuItem::Screenshots => "A 浏览 / 管理截图 ›".into(),
        SysMenuItem::About => format!("v{} ›", env!("CARGO_PKG_VERSION")),
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_sys_menu_chrome(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    state: &AppState,
    card_bg: u32,
    divider: u32,
    hairline: u32,
    is_light: bool,
) {
    // Opaque dark top status bar (y = 0..56) so underlying main UI bar never bleeds through.
    let top_bar_bg = if is_light {
        with_alpha(card_bg, 244)
    } else {
        0xFF0B_0E14
    };
    canvas.fill_rect(0, 0, SCREEN_W as i32, 56, top_bar_bg);
    canvas.fill_rect(0, 56, SCREEN_W as i32, 1, with_alpha(divider, 180));

    // Scrim below top status bar
    let scrim = if is_light { 0xC8F0_ECE4 } else { 0xD807_090E };
    canvas.fill_rect(0, 57, SCREEN_W as i32, SCREEN_H as i32 - 57, scrim);

    // Main settings panel: 952 x 676 at y = 60..736
    let dlg_frame = theme.dialog.frame.as_ref().or(theme.frames.panel.as_ref());
    draw_panel_surface(
        canvas,
        state,
        dlg_frame,
        36,
        60,
        952,
        676,
        theme.card_radius,
        with_alpha(card_bg, 238),
        hairline,
        theme.shadow_strength,
    );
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
    chrome_cached: bool,
) {
    if !chrome_cached {
        draw_sys_menu_chrome(canvas, theme, state, card_bg, divider, hairline, is_light);
    }

    let hdr_sz = theme.scaled_font(26);
    canvas.fill_circle(34, 28, 6, accent);
    let top_title = if let Some(sp) = state.sys_menu.sub_page {
        format!("设置  ›  {}  ›  {}", sp.parent_category().title(), sp.title())
    } else if let Some(cat) = state.sys_menu.active_category {
        format!("‹ {}/{}  {} ›", cat.index() + 1, SysCategory::ALL.len(), cat.title())
    } else {
        "系统设置".to_string()
    };
    canvas.draw_text(50, 15, hdr_sz, txt_main, 520, &top_title);
    render_status_cluster(canvas, theme, state, sys, badge_bg, txt_main, txt_subtle, accent);

    // Main settings panel: 952 x 676 at y = 60..736
    let mx = 36;
    let my = 60;
    let mw = 952;
    let mh = 676;

    let hint_sz = theme.scaled_font(19);
    let vis = state.sys_menu_visibility();

    if state.sys_menu.active_category.is_some() || state.sys_menu.sub_page.is_some() {
        // Level 2 / Level 3: Item list with harmonized section headers and dynamic vertical spacing
        let items = state.sys_menu.visible_items(vis);
        let vis_rows = 7usize;
        let start_y = my + 24;
        let box_h = 52;
        let item_gap = 8;
        let lbl_sz = theme.scaled_font(25);
        let val_sz = theme.scaled_font(21);
        let grp_sz = theme.scaled_font(22);
        let scroll = state
            .sys_menu
            .item_scroll
            .min(items.len().saturating_sub(vis_rows));
        let end = (scroll + vis_rows).min(items.len());

        let mut cur_y = start_y;
        for (slot, idx) in (scroll..end).enumerate() {
            let item = items[idx];
            if state.sys_menu.sub_page.is_none() {
                if let Some(grp) = item.group_header() {
                    if slot > 0 {
                        cur_y += 16;
                    }
                    canvas.fill_round_rect(mx + 44, cur_y + 2, 4, 20, 2, accent);
                    canvas.draw_text(mx + 56, cur_y, grp_sz, with_alpha(accent, 235), 360, grp);
                    let gw = canvas.measure_text(grp_sz, grp);
                    let line_x = mx + 68 + gw;
                    let line_w = (mx + mw - 44 - line_x).max(0);
                    if line_w > 12 {
                        canvas.fill_rect(
                            line_x,
                            cur_y + grp_sz as i32 / 2 + 1,
                            line_w,
                            1,
                            with_alpha(divider, 130),
                        );
                    }
                    cur_y += grp_sz as i32 + 14;
                }
            }
            let selected = idx == state.sys_menu.item_idx;
            let box_y = cur_y;
            if selected {
                draw_borderless_selection_row(
                    canvas,
                    mx + 24,
                    box_y,
                    mw - 48,
                    box_h,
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
            draw_item_icon(canvas, item, mx + 44, box_y + (box_h - 28) / 2, 28, icon_col);

            let val = sys_item_value_label(state, theme, net, item);
            let ty = box_y + (box_h - lbl_sz as i32) / 2;
            canvas.draw_text_ellipsis(mx + 84, ty, lbl_sz, lcol, 390, item.label());
            let vw = canvas.measure_text(val_sz, &val).min(380);
            let vy = box_y + (box_h - val_sz as i32) / 2;
            canvas.draw_text_ellipsis(mx + mw - 44 - vw, vy, val_sz, vcol, 380, &val);
            cur_y += box_h + item_gap;
        }

        if items.len() > vis_rows {
            let track_x = mx + mw - 16;
            let track_y = start_y + 4;
            let track_h = (my + mh - 72 - track_y).max(120);
            canvas.fill_round_rect(track_x, track_y, 4, track_h, 2, with_alpha(txt_subtle, 55));
            let thumb_h = ((track_h * vis_rows as i32) / items.len() as i32).max(48);
            let max_scroll = items.len().saturating_sub(vis_rows).max(1);
            let thumb_y = track_y + ((track_h - thumb_h) * scroll as i32) / max_scroll as i32;
            canvas.fill_round_rect(track_x, thumb_y, 4, thumb_h, 2, with_alpha(accent, 210));
        }

        canvas.fill_rect(mx + 24, my + mh - 60, mw - 48, 1, with_alpha(divider, 150));
        let hint = if let Some(sp) = state.sys_menu.sub_page {
            format!(
                "[◀▶ / A] 调整   ·   [B] 返回{}   ·   [BACK] 关闭",
                sp.parent_category().title()
            )
        } else {
            "[◀▶ / A] 调整  ·  [L1/R1] 切分类  ·  [B] 返回  ·  [BACK] 关闭".to_string()
        };
        canvas.draw_text(mx + 28, my + mh - 42, hint_sz, txt_subtle, mw - 56, &hint);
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
            draw_category_icon(
                canvas,
                *cat,
                mx + 46,
                ry + (row_h - 10 - 38) / 2,
                38,
                scol,
                state.cached_theme_icon(category_icon_key(*cat)),
            );
            canvas.draw_text(mx + 98, ry + 14, cat_sz, lcol, 360, cat.title());
            canvas.draw_text_ellipsis(mx + 98, ry + 48, sub_sz, txt_subtle, mw - 230, cat.subtitle());
            let count = SysMenuItem::items_for_category(*cat, vis).len();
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
    let scrim = resolve_overlay_scrim(theme, 0xC8F0_ECE4, 0xD807_090E, is_light);
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);
    let dlg = resolve_dialog_style(theme, card_bg, surface, txt_main, accent, divider, hairline, theme.card_radius);

    let mw = 780;
    let mh = 540;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, dlg.radius, dlg.shadow);
    canvas.fill_round_rect(mx, my, mw, mh, dlg.radius, dlg.bg);
    canvas.stroke_round_rect(mx, my, mw, mh, dlg.radius, dlg.border);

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

struct AboutSysInfo {
    os_version: String,
    kernel: String,
    slot: String,
}

fn read_about_sys_info() -> &'static AboutSysInfo {
    static CACHE: std::sync::OnceLock<AboutSysInfo> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        let mut ver = String::new();
        let mut build = String::new();
        let rel = std::fs::read_to_string("/etc/fluxos-release")
            .unwrap_or_default();
        for line in rel.lines() {
            let line = line.trim();
            if let Some(v) = line
                .strip_prefix("FLUXOS_VERSION=")
            {
                if ver.is_empty() {
                    ver = v.trim_matches('"').to_string();
                }
            } else if let Some(b) = line
                .strip_prefix("FLUXOS_BUILD=")
            {
                if build.is_empty() {
                    build = b.trim_matches('"').to_string();
                }
            }
        }
        let os_version = match (ver.is_empty(), build.is_empty()) {
            (false, false) => format!("v{ver} ({build})"),
            (false, true) => format!("v{ver}"),
            _ => format!("v{}", env!("CARGO_PKG_VERSION")),
        };

        let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Linux 5.10".to_string());

        let cmdline = std::fs::read_to_string("/proc/cmdline").unwrap_or_default();
        let slot = if cmdline.contains("mmcblk1p2") || cmdline.contains("rootfs_a") {
            "Slot A (mmcblk1p2)".to_string()
        } else if cmdline.contains("mmcblk1p5") || cmdline.contains("rootfs_b") {
            "Slot B (mmcblk1p5)".to_string()
        } else {
            "A/B 双槽 · aarch64".to_string()
        };

        AboutSysInfo {
            os_version,
            kernel,
            slot,
        }
    })
}

pub(crate) const ABOUT_MODAL_TOTAL_SECTIONS: usize = 4;
pub(crate) const ABOUT_MODAL_VISIBLE_SECTIONS: usize = 2;
pub(crate) const ABOUT_MODAL_MAX_SCROLL: usize =
    ABOUT_MODAL_TOTAL_SECTIONS.saturating_sub(ABOUT_MODAL_VISIBLE_SECTIONS);

#[allow(clippy::too_many_arguments)]
fn render_about_modal(
    canvas: &mut Canvas,
    state: &AppState,
    theme: &ThemeScheme,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    divider: u32,
    hairline: u32,
    is_light: bool,
) {
    let scrim = resolve_overlay_scrim(theme, 0xC8F0_ECE4, 0xD807_090E, is_light);
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);
    let dlg = resolve_dialog_style(
        theme,
        card_bg,
        surface,
        txt_main,
        accent,
        divider,
        hairline,
        theme.card_radius,
    );

    let mw = 840;
    let mh = 600;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, dlg.radius, dlg.shadow);
    canvas.fill_round_rect(mx, my, mw, mh, dlg.radius, dlg.bg);
    canvas.stroke_round_rect(mx, my, mw, mh, dlg.radius, dlg.border);

    // Brand signature color matching FluxOS bootlogo & Web UI accent.
    let logo_blue: u32 = if is_light { 0xFF02_84C7 } else { 0xFF38_BDF8 };

    // Top Hero: Clean centered FluxOS two-tone wordmark + accent bar + subtitle (no pill capsule).
    let logo_sz = theme.scaled_font(46);
    let w_flux = canvas.measure_text(logo_sz, "Flux");
    let w_os = canvas.measure_text(logo_sz, "OS");
    let logo_total_w = w_flux + w_os + 2;
    let logo_x = mx + (mw - logo_total_w) / 2;
    let logo_y = my + 22;
    canvas.draw_text(logo_x, logo_y, logo_sz, txt_main, w_flux + 12, "Flux");
    canvas.draw_text(logo_x + w_flux + 2, logo_y, logo_sz, logo_blue, w_os + 12, "OS");

    canvas.fill_round_rect(mx + mw / 2 - 28, my + 76, 56, 3, 2, with_alpha(logo_blue, 210));

    let sub_sz = theme.scaled_font(18);
    canvas.draw_text_centered(
        mx + mw / 2,
        my + 88,
        sub_sz,
        txt_subtle,
        mw - 80,
        "AISLPC Pocket AIS 轻量级复古掌机操作系统",
    );

    canvas.fill_rect(mx + 32, my + 122, mw - 64, 1, with_alpha(divider, 160));

    let info = read_about_sys_info();
    let total_games: usize = state.libraries.iter().map(|l| l.games.len()).sum();
    let plat_str = format!("{} 个（支持 46 平台）", state.libraries.len());
    let games_str = format!("{total_games} 款");
    let ui_ver_str = format!("FluxUI v{}", env!("CARGO_PKG_VERSION"));
    let web_str = state
        .web_listen_addr
        .as_deref()
        .map(|a| format!("http://{a}"))
        .unwrap_or_else(|| "未联网（连 Wi-Fi 后可用）".to_string());

    let sections: [(&str, [(&str, &str); 4]); ABOUT_MODAL_TOTAL_SECTIONS] = [
        (
            "系统与内核",
            [
                ("系统版本", info.os_version.as_str()),
                ("前端版本", ui_ver_str.as_str()),
                ("Linux 内核", info.kernel.as_str()),
                ("启动槽位", info.slot.as_str()),
            ],
        ),
        (
            "硬件平台",
            [
                ("设备型号", "AISLPC Pocket AIS"),
                ("处理器", "Rockchip RK3562 · 4×A53"),
                ("图形核心", "Mali-G52 Bifrost · GLES2"),
                ("显示屏幕", "1024×768 4:3 · 自动刷新率"),
            ],
        ),
        (
            "游戏库与服务",
            [
                ("已识别平台", plat_str.as_str()),
                ("游戏总数", games_str.as_str()),
                ("当前主题", theme.name.as_str()),
                ("Web 管理台", web_str.as_str()),
            ],
        ),
        (
            "开源仓库与技术栈",
            [
                ("系统仓库", "github.com/dengzhan007/FluxOS"),
                ("前端仓库", "github.com/dengzhan007/FluxUI"),
                ("核心技术", "Rust · SDL2/GLES2 · BusyBox"),
                ("运行生态", "Libretro · PortMaster · Ruffle"),
            ],
        ),
    ];

    let scroll = state.about_scroll.min(ABOUT_MODAL_MAX_SCROLL);
    let body_top = my + 134;
    let card_x = mx + 36;
    let card_w = mw - 86;
    let card_h = 196;
    let card_gap = 14;
    let sec_sz = theme.scaled_font(22);
    let kv_sz = theme.scaled_font(20);
    let card_fill = with_alpha(surface, if is_light { 215 } else { 170 });
    let card_border = with_alpha(hairline, 165);
    let row_sep = with_alpha(divider, 70);

    for (vis_idx, (sec_title, kv_rows)) in sections
        .iter()
        .skip(scroll)
        .take(ABOUT_MODAL_VISIBLE_SECTIONS)
        .enumerate()
    {
        let cy = body_top + vis_idx as i32 * (card_h + card_gap);
        canvas.fill_round_rect(card_x, cy, card_w, card_h, 14, card_fill);
        canvas.stroke_round_rect(card_x, cy, card_w, card_h, 14, card_border);

        // Card header: left accent bar + section title + divider.
        canvas.fill_round_rect(card_x + 18, cy + 14, 4, 20, 2, logo_blue);
        canvas.draw_text_ellipsis(
            card_x + 32,
            cy + 12,
            sec_sz,
            logo_blue,
            card_w - 52,
            sec_title,
        );
        canvas.fill_rect(
            card_x + 18,
            cy + 44,
            card_w - 36,
            1,
            with_alpha(divider, 130),
        );

        let row_h = 36;
        let rows_top = cy + 48;
        for (r_idx, (k, v)) in kv_rows.iter().enumerate() {
            let ry = rows_top + r_idx as i32 * row_h;
            let ty = ry + (row_h - kv_sz as i32) / 2;
            canvas.draw_text_ellipsis(card_x + 22, ty, kv_sz, txt_subtle, 152, k);
            canvas.draw_text_ellipsis(card_x + 184, ty, kv_sz, txt_main, card_w - 206, v);
            if r_idx + 1 < kv_rows.len() {
                canvas.fill_rect(card_x + 22, ry + row_h - 1, card_w - 44, 1, row_sep);
            }
        }
    }

    // Vertical scrollbar on the right edge of the scrollable viewport.
    let sb_x = mx + mw - 30;
    let sb_y = body_top + 4;
    let sb_h = ABOUT_MODAL_VISIBLE_SECTIONS as i32 * card_h
        + (ABOUT_MODAL_VISIBLE_SECTIONS as i32 - 1) * card_gap
        - 8;
    canvas.fill_round_rect(sb_x, sb_y, 6, sb_h, 3, with_alpha(divider, 95));
    if ABOUT_MODAL_MAX_SCROLL > 0 {
        let thumb_h = ((sb_h * ABOUT_MODAL_VISIBLE_SECTIONS as i32)
            / ABOUT_MODAL_TOTAL_SECTIONS as i32)
            .max(48);
        let thumb_y = sb_y
            + ((sb_h - thumb_h) * scroll as i32) / ABOUT_MODAL_MAX_SCROLL as i32;
        canvas.fill_round_rect(sb_x, thumb_y, 6, thumb_h, 3, with_alpha(logo_blue, 200));
    }

    canvas.fill_rect(mx + 32, my + mh - 52, mw - 64, 1, with_alpha(divider, 150));
    canvas.draw_text_centered(
        mx + mw / 2,
        my + mh - 36,
        theme.scaled_font(18),
        accent,
        mw - 64,
        "[▲/▼] 滚动  ·  [A / B / BACK] 关闭",
    );
}

#[allow(clippy::too_many_arguments)]
fn render_emmc_hook_modal(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    modal: &EmmcHookModalState,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    divider: u32,
    hairline: u32,
    is_light: bool,
) {
    let scrim = resolve_overlay_scrim(theme, 0xC8F0_ECE4, 0xDC07_090E, is_light);
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);
    let dlg = resolve_dialog_style(theme, card_bg, surface, txt_main, accent, divider, hairline, theme.card_radius);

    let mw = 740;
    let mh = 430;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, dlg.radius, dlg.shadow);
    canvas.fill_round_rect(mx, my, mw, mh, dlg.radius, dlg.bg);
    canvas.stroke_round_rect(mx, my, mw, mh, dlg.radius, dlg.border);

    let title_sz = theme.scaled_font(28);
    let body_sz = theme.scaled_font(20);
    let btn_sz = theme.scaled_font(22);
    let hint_sz = theme.scaled_font(18);

    let title = if modal.first_boot {
        "首次启动 · 原厂 eMMC 游戏库兼容"
    } else {
        "原厂 eMMC 游戏库兼容"
    };
    canvas.draw_text_ellipsis(mx + 30, my + 24, title_sz, txt_main, mw - 180, title);
    let status_lbl = modal.status.label();
    let sw = (canvas.measure_text(hint_sz, status_lbl) + 22).max(88);
    let s_col = if modal.status == EmmcHookStatus::Installed {
        0xFF22_C55E
    } else {
        accent
    };
    canvas.fill_round_rect(mx + mw - 30 - sw, my + 24, sw, 30, 8, with_alpha(s_col, 40));
    canvas.stroke_round_rect(mx + mw - 30 - sw, my + 24, sw, 30, 8, with_alpha(s_col, 140));
    canvas.draw_text_centered(
        mx + mw - 30 - sw / 2,
        my + 29,
        hint_sz,
        s_col,
        sw - 8,
        status_lbl,
    );
    canvas.fill_rect(mx + 28, my + 68, mw - 56, 1, with_alpha(divider, 160));

    let emmc_ro_bridge = std::path::Path::new("/run/emmc-sys/usr").exists();
    let bridge_line = if emmc_ro_bridge {
        "• eMMC 只读桥接状态：已挂载 (/run/emmc-sys · 只读零写入保护)"
    } else {
        "• eMMC 只读桥接状态：未挂载（保持对内置 eMMC 零写入）"
    };
    let notes = [
        bridge_line,
        "• 仅在原厂 eMMC STORAGE 写入 .config/autostart 挂载脚本，",
        "  使拔出 TF 卡切回原厂系统或双系统切换时可读取 FluxOS TF 卡游戏库。",
        "• 绝不修改原厂系统分区，随时可在本菜单一键卸载。",
    ];
    let mut ny = my + 84;
    for line in notes {
        canvas.draw_text_ellipsis(mx + 34, ny, body_sz, txt_subtle, mw - 68, line);
        ny += 32;
    }

    if let Some(msg) = modal.message.as_deref() {
        canvas.fill_round_rect(mx + 32, my + 206, mw - 64, 42, 8, with_alpha(surface, 180));
        canvas.draw_text_ellipsis(mx + 46, my + 216, body_sz, txt_main, mw - 92, msg);
    }

    let (primary_lbl, primary_enabled) = match modal.status {
        EmmcHookStatus::NotInstalled => ("立即安装", true),
        EmmcHookStatus::Installed => ("一键卸载", true),
        _ => ("当前不可操作", false),
    };
    let secondary_lbl = if modal.first_boot { "暂不安装" } else { "关闭" };

    let bw = 220;
    let bh = 52;
    let by = my + mh - 120;
    let gap = 28;
    let bx0 = mx + (mw - (bw * 2 + gap)) / 2;
    let bx1 = bx0 + bw + gap;

    for (idx, (bx, lbl, enabled)) in [
        (bx0, primary_lbl, primary_enabled),
        (bx1, secondary_lbl, true),
    ]
    .iter()
    .enumerate()
    {
        let selected = modal.selected_idx == idx;
        let bg = if selected {
            if idx == 0 && modal.status == EmmcHookStatus::Installed {
                0xFFEF_4444
            } else if *enabled {
                accent
            } else {
                with_alpha(surface, 180)
            }
        } else {
            with_alpha(surface, 175)
        };
        let fg = if selected && *enabled {
            0xFF0A_0D12
        } else if *enabled {
            txt_main
        } else {
            txt_subtle
        };
        canvas.fill_round_rect(*bx, by, bw, bh, 12, bg);
        canvas.stroke_round_rect(
            *bx,
            by,
            bw,
            bh,
            12,
            if selected { accent } else { hairline },
        );
        canvas.draw_text_centered(*bx + bw / 2, by + 13, btn_sz, fg, bw - 16, lbl);
    }

    canvas.fill_rect(mx + 28, my + mh - 52, mw - 56, 1, with_alpha(divider, 150));
    canvas.draw_text_centered(
        mx + mw / 2,
        my + mh - 36,
        hint_sz,
        accent,
        mw - 56,
        "[← / →] 切换选项   [A] 确认   [B / BACK] 关闭",
    );
}

#[allow(clippy::too_many_arguments)]
fn render_trigger_test_modal(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    tm: crate::sdl2::evdev::TriggerTelemetry,
    digital_mode: bool,
    stick_deadzone_pct: u8,
    stick_cal: (i16, i16, i16, i16),
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    divider: u32,
    hairline: u32,
) {
    let mw: i32 = 780;
    let mh: i32 = 570;
    let mx: i32 = (SCREEN_W as i32 - mw) / 2;
    let my: i32 = (SCREEN_H as i32 - mh) / 2;

    let scrim = resolve_overlay_scrim(theme, 0xB800_0000, 0xB800_0000, false);
    let dlg = resolve_dialog_style(theme, card_bg, surface, txt_main, accent, divider, with_alpha(accent, 150), 18);
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);
    canvas.draw_drop_shadow(mx, my, mw, mh, dlg.radius, dlg.shadow);
    canvas.fill_round_rect(mx, my, mw, mh, dlg.radius, dlg.bg);
    canvas.stroke_round_rect(mx, my, mw, mh, dlg.radius, dlg.border);

    let title_sz = theme.scaled_font(22);
    let body_sz = theme.scaled_font(16);
    let hint_sz = theme.scaled_font(14);

    canvas.draw_text(mx + 30, my + 22, title_sz, txt_main, mw - 240, "摇杆与霍尔扳机实时校准");

    let mode_lbl = if digital_mode { "数字扳机 · 25% 触发" } else { "线性模拟 · 55% 触发" };
    let mode_col = if digital_mode { 0xFF38_BDF8 } else { 0xFF8B_5CF6 };
    let sw = 186;
    canvas.fill_round_rect(mx + mw - 30 - sw, my + 20, sw, 30, 8, with_alpha(mode_col, 42));
    canvas.stroke_round_rect(mx + mw - 30 - sw, my + 20, sw, 30, 8, with_alpha(mode_col, 150));
    canvas.draw_text_centered(mx + mw - 30 - sw / 2, my + 25, hint_sz, mode_col, sw - 10, mode_lbl);
    canvas.fill_rect(mx + 28, my + 62, mw - 56, 1, with_alpha(divider, 160));

    // Top section: Dual Analog Stick live visualizers + deadzone bar (P1-4)
    let stick_y = my + 78;
    let stick_card_h = 204;
    let stick_card_w = (mw - 84) / 2;
    let sticks = [
        ("左摇杆 (L-Stick)", tm.lx, tm.ly, stick_cal.0, stick_cal.1, mx + 34),
        ("右摇杆 (R-Stick)", tm.rx, tm.ry, stick_cal.2, stick_cal.3, mx + 50 + stick_card_w),
    ];
    let dz_pct = stick_deadzone_pct.min(25) as i32;
    for (label, ax, ay, off_x, off_y, sx) in sticks {
        canvas.fill_round_rect(sx, stick_y, stick_card_w, stick_card_h, 12, with_alpha(surface, 200));
        canvas.stroke_round_rect(sx, stick_y, stick_card_w, stick_card_h, 12, hairline);
        canvas.draw_text(sx + 16, stick_y + 12, body_sz, txt_main, stick_card_w - 32, label);

        let box_sz = 126;
        let bx = sx + 18;
        let by = stick_y + 48;
        canvas.fill_round_rect(bx, by, box_sz, box_sz, 10, with_alpha(divider, 55));
        canvas.stroke_round_rect(bx, by, box_sz, box_sz, 10, with_alpha(divider, 140));
        let cx = bx + box_sz / 2;
        let cy = by + box_sz / 2;
        canvas.fill_rect(bx + 6, cy, box_sz - 12, 1, with_alpha(divider, 120));
        canvas.fill_rect(cx, by + 6, 1, box_sz - 12, with_alpha(divider, 120));

        // Deadzone box indicator
        let dz_half = ((box_sz / 2) * dz_pct) / 100;
        if dz_half > 0 {
            canvas.stroke_round_rect(
                cx - dz_half,
                cy - dz_half,
                dz_half * 2,
                dz_half * 2,
                4,
                with_alpha(0xFFF5_9E0B, 190),
            );
        }

        // Live calibrated dot
        let dx = ((ax as i32) * (box_sz / 2 - 6)) / 32_767;
        let dy = ((ay as i32) * (box_sz / 2 - 6)) / 32_767;
        let dot_col = if ax == 0 && ay == 0 { 0xFF22_C55E } else { accent };
        canvas.fill_round_rect(cx + dx - 5, cy + dy - 5, 10, 10, 5, dot_col);

        // Numeric readouts
        let rx_txt = bx + box_sz + 16;
        let pct_x = (ax as i32 * 100) / 32_767;
        let pct_y = (ay as i32 * 100) / 32_767;
        canvas.draw_text(rx_txt, by + 6, hint_sz, txt_main, 160, &format!("X: {pct_x:+}%"));
        canvas.draw_text(rx_txt, by + 30, hint_sz, txt_main, 160, &format!("Y: {pct_y:+}%"));
        canvas.draw_text(rx_txt, by + 64, hint_sz, txt_subtle, 170, &format!("中心偏移: {off_x}, {off_y}"));
        canvas.draw_text(rx_txt, by + 90, hint_sz, 0xFFF5_9E0B, 170, &format!("死区阈值: {dz_pct}%"));
    }

    // Bottom section: L2 / R2 Hall triggers
    let thresh_pct: i32 = if digital_mode { 25 } else { 55 };
    let rows = [
        ("L2 左扳机", tm.l2_present, tm.l2_pct, tm.l2_raw, tm.l2_min, tm.l2_max, tm.l2_pressed, my + 300),
        ("R2 右扳机", tm.r2_present, tm.r2_pct, tm.r2_raw, tm.r2_min, tm.r2_max, tm.r2_pressed, my + 400),
    ];

    for (label, present, pct, raw, min_v, max_v, pressed, ry) in rows {
        let bx = mx + 34;
        let bw = mw - 68;
        canvas.fill_round_rect(bx, ry, bw, 86, 12, with_alpha(surface, 200));
        canvas.stroke_round_rect(
            bx,
            ry,
            bw,
            86,
            12,
            if pressed { accent } else { hairline },
        );

        let badge = if !present {
            "未检测到线性轴"
        } else if pressed {
            "已触发 ●"
        } else {
            "释放中 ○"
        };
        let badge_col = if pressed { 0xFF22_C55E } else { txt_subtle };
        canvas.draw_text(bx + 18, ry + 12, body_sz, txt_main, 220, label);
        let detail = if present {
            format!("{pct:3}%   raw={raw}  ({min_v}..{max_v})")
        } else {
            "请按压 L2 / R2 或检查手柄连接".to_string()
        };
        canvas.draw_text(bx + 150, ry + 13, hint_sz, txt_subtle, 360, &detail);
        canvas.draw_text(bx + bw - 128, ry + 13, hint_sz, badge_col, 114, badge);

        let bar_x = bx + 18;
        let bar_y = ry + 48;
        let bar_w = bw - 36;
        let bar_h = 20;
        canvas.fill_round_rect(bar_x, bar_y, bar_w, bar_h, 8, with_alpha(divider, 90));
        let fill_w = ((bar_w as i32 * pct as i32) / 100).clamp(0, bar_w);
        if fill_w > 0 {
            let fill_col = if pressed { 0xFF22_C55E } else { accent };
            canvas.fill_round_rect(bar_x, bar_y, fill_w.max(10).min(bar_w), bar_h, 8, fill_col);
        }
        let tx = bar_x + (bar_w * thresh_pct) / 100;
        canvas.fill_rect(tx, bar_y - 4, 2, bar_h + 8, 0xFFF5_9E0B);
    }

    canvas.fill_rect(mx + 28, my + mh - 52, mw - 56, 1, with_alpha(divider, 150));
    canvas.draw_text_centered(
        mx + mw / 2,
        my + mh - 34,
        hint_sz,
        accent,
        mw - 56,
        "[←/→] 死区(0-25%)   [A] 校准中心点   [X] 扳机模式   [Y] 恢复默认   [B] 关闭",
    );
}

#[allow(clippy::too_many_arguments)]
fn render_bios_alert_modal(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    modal: &BiosAlertModalState,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    divider: u32,
    hairline: u32,
    is_light: bool,
) {
    let scrim = resolve_overlay_scrim(theme, 0xC8F0_ECE4, 0xDC07_090E, is_light);
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);
    let dlg = resolve_dialog_style(theme, card_bg, surface, txt_main, accent, divider, hairline, theme.card_radius);

    let mw = 760;
    let mh = 476;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, dlg.radius, dlg.shadow);
    canvas.fill_round_rect(mx, my, mw, mh, dlg.radius, dlg.bg);
    canvas.stroke_round_rect(mx, my, mw, mh, dlg.radius, dlg.border);

    let title_sz = theme.scaled_font(26);
    let body_sz = theme.scaled_font(19);
    let btn_sz = theme.scaled_font(21);
    let hint_sz = theme.scaled_font(17);

    let title = if modal.report.status == "missing" {
        "缺少必需 BIOS 文件"
    } else {
        "BIOS 文件校验异常"
    };
    canvas.draw_text_ellipsis(mx + 30, my + 22, title_sz, txt_main, mw - 240, title);

    let badge_lbl = format!(
        "{} · {}",
        modal.platform.name,
        modal.platform.id.to_uppercase()
    );
    let sw = (canvas.measure_text(hint_sz, &badge_lbl) + 24).max(110);
    let warn_col = if modal.report.status == "missing" {
        0xFFEF_4444
    } else {
        0xFFF5_9E0B
    };
    canvas.fill_round_rect(mx + mw - 30 - sw, my + 22, sw, 30, 8, with_alpha(warn_col, 42));
    canvas.stroke_round_rect(
        mx + mw - 30 - sw,
        my + 22,
        sw,
        30,
        8,
        with_alpha(warn_col, 150),
    );
    canvas.draw_text_centered(
        mx + mw - 30 - sw / 2,
        my + 27,
        hint_sz,
        warn_col,
        sw - 10,
        &badge_lbl,
    );
    canvas.fill_rect(mx + 28, my + 64, mw - 56, 1, with_alpha(divider, 160));

    let game_line = format!("即将启动：{}", modal.game.title);
    canvas.draw_text_ellipsis(mx + 34, my + 78, body_sz, txt_main, mw - 68, &game_line);

    let problems = modal.report.problem_lines();
    let mut ny = my + 114;
    for line in problems.iter().take(4) {
        let bullet = format!("• {line}");
        canvas.draw_text_ellipsis(mx + 34, ny, body_sz, warn_col, mw - 68, &bullet);
        ny += 30;
    }
    if problems.len() > 4 {
        let more = format!("• 另有 {} 项 BIOS 问题，请在 Web 管理页查看详情", problems.len() - 4);
        canvas.draw_text_ellipsis(mx + 34, ny, hint_sz, txt_subtle, mw - 68, &more);
    }

    let box_y = my + 250;
    canvas.fill_round_rect(mx + 32, box_y, mw - 64, 78, 10, with_alpha(surface, 185));
    canvas.stroke_round_rect(mx + 32, box_y, mw - 64, 78, 10, with_alpha(divider, 140));
    let dir_line = format!("BIOS 目录：{}", modal.bios_dir.display());
    canvas.draw_text_ellipsis(mx + 46, box_y + 12, hint_sz, txt_main, mw - 92, &dir_line);
    let web_line = match modal.web_url.as_deref() {
        Some(url) => format!("Web 上传：{url} → 游戏库 → BIOS 与开机动画"),
        None => "请连接 Wi-Fi 后通过 Web 管理页「游戏库 → BIOS 与开机动画」上传".to_string(),
    };
    canvas.draw_text_ellipsis(mx + 46, box_y + 44, hint_sz, txt_subtle, mw - 92, &web_line);

    let bw = 230;
    let bh = 50;
    let by = my + mh - 116;
    let gap = 28;
    let bx0 = mx + (mw - (bw * 2 + gap)) / 2;
    let bx1 = bx0 + bw + gap;

    for (idx, (bx, lbl)) in [(bx0, "返回"), (bx1, "仍要尝试启动")].iter().enumerate() {
        let selected = modal.selected_idx == idx;
        let bg = if selected {
            if idx == 1 { warn_col } else { accent }
        } else {
            with_alpha(surface, 175)
        };
        let fg = if selected { 0xFF0A_0D12 } else { txt_main };
        canvas.fill_round_rect(*bx, by, bw, bh, 12, bg);
        canvas.stroke_round_rect(
            *bx,
            by,
            bw,
            bh,
            12,
            if selected {
                if idx == 1 { warn_col } else { accent }
            } else {
                hairline
            },
        );
        canvas.draw_text_centered(*bx + bw / 2, by + 13, btn_sz, fg, bw - 16, lbl);
    }

    canvas.fill_rect(mx + 28, my + mh - 50, mw - 56, 1, with_alpha(divider, 150));
    canvas.draw_text_centered(
        mx + mw / 2,
        my + mh - 34,
        hint_sz,
        accent,
        mw - 56,
        "[← / →] 切换选项   [A] 确认   [B / BACK] 返回",
    );
}

/// Shared 4-item Long-Press Power Menu modal (used by both main UI and in-game).
/// 4 items: `重启`, `关机` (default index 1, red bar), `休眠`, `USB 存储模式`.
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

    let scrim = resolve_overlay_scrim(theme, 0xC8F0_ECE4, 0xDC07_090E, is_light);
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);
    let dlg = resolve_dialog_style(theme, with_alpha(card_bg, 248), card_bg, txt_main, accent, divider, hairline, 18);

    let mw = 480;
    let row_h = 78;
    let mh = 76 + PowerAction::ALL.len() as i32 * row_h + 58;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, dlg.radius, dlg.shadow);
    canvas.fill_round_rect(mx, my, mw, mh, dlg.radius, dlg.bg);
    canvas.stroke_round_rect(mx, my, mw, mh, dlg.radius, dlg.border);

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
    let scrim = resolve_overlay_scrim(theme, 0xC8F0_ECE4, 0xD407_090E, is_light);
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);
    let dlg = resolve_dialog_style(theme, card_bg, surface, txt_main, accent, divider, hairline, theme.card_radius);

    let mw = 800;
    let mh = 610;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, dlg.radius, dlg.shadow);
    canvas.fill_round_rect(mx, my, mw, mh, dlg.radius, dlg.bg);
    canvas.stroke_round_rect(mx, my, mw, mh, dlg.radius, dlg.border);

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

        let total = 3 + snap.wifi_networks.len();
        let wifi_idx = state.wifi_idx.min(total.saturating_sub(1));
        let (ws, we) = visible_window(total, wifi_idx, 7);
        let row_h = 52;
        let start_y = my + 74;
        for (vis_i, idx) in (ws..we).enumerate() {
            let ry = start_y + vis_i as i32 * row_h;
            let sel = idx == wifi_idx;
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
                2 => (
                    false,
                    format!("已保存的网络 ({})", snap.saved_networks.len()),
                    "A 管理".to_string(),
                ),
                _ => {
                    let net_item = &snap.wifi_networks[idx - 3];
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
    } else if state.network_page == NetworkPage::WifiSaved {
        canvas.draw_text(mx + 28, my + 20, title_sz, txt_main, 280, "已保存的 Wi-Fi");
        let status_txt = if let Some(busy) = &snap.busy_msg {
            busy.clone()
        } else if let Some(ssid) = &snap.wifi_ssid {
            match &snap.wifi_ip {
                Some(ip) => format!("已连 {ssid} ({ip})"),
                None => format!("已连 {ssid}"),
            }
        } else if !snap.wifi_enabled {
            format!("Wi-Fi 已关闭 · 共 {} 个", snap.saved_networks.len())
        } else {
            format!("共 {} 个已保存网络", snap.saved_networks.len())
        };
        let sw = canvas.measure_text(hint_sz, &status_txt).min(420);
        canvas.draw_text_ellipsis(mx + mw - 28 - sw, my + 24, hint_sz, accent, 420, &status_txt);
        canvas.fill_rect(mx + 28, my + 62, mw - 56, 1, with_alpha(divider, 160));

        if snap.saved_networks.is_empty() {
            let empty_msg = "暂无已保存的 Wi-Fi 网络";
            let sub_msg = "在上一页连接 Wi-Fi 后会自动保存并支持开启自动连接";
            let ew = canvas.measure_text(lbl_sz, empty_msg);
            let sw2 = canvas.measure_text(hint_sz, sub_msg);
            canvas.draw_text(mx + (mw - ew) / 2, my + 210, lbl_sz, txt_main, mw - 64, empty_msg);
            canvas.draw_text(
                mx + (mw - sw2) / 2,
                my + 252,
                hint_sz,
                txt_subtle,
                mw - 64,
                sub_msg,
            );
        } else {
            let total = snap.saved_networks.len();
            let saved_idx = state.wifi_saved_idx.min(total.saturating_sub(1));
            let (ws, we) = visible_window(total, saved_idx, 8);
            let row_h = 52;
            let start_y = my + 74;
            for (vis_i, idx) in (ws..we).enumerate() {
                let ry = start_y + vis_i as i32 * row_h;
                let sel = idx == saved_idx;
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
                let item = &snap.saved_networks[idx];
                let right = if item.connected {
                    if item.signal > 0 {
                        format!("✓ 已连接 · {}% (A/Y 断开)", item.signal)
                    } else {
                        "✓ 已连接 (A/Y 断开)".to_string()
                    }
                } else if !snap.wifi_enabled {
                    "Wi-Fi 已关闭 (A 开启并连接)".to_string()
                } else if item.in_range {
                    format!("附近可用 · {}% (A 连接)", item.signal)
                } else {
                    "不在附近 (X 忘记)".to_string()
                };
                let lcol = if sel { txt_main } else { txt_subtle };
                let rcol = if sel { accent } else { txt_subtle };
                let text_x = if item.secured {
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
                let max_left_w = if item.secured { 330 } else { 350 };
                canvas.draw_text_ellipsis(text_x, ry + 11, lbl_sz, lcol, max_left_w, &item.ssid);
                let rw = canvas.measure_text(val_sz, &right).min(320);
                canvas.draw_text_ellipsis(mx + mw - 42 - rw, ry + 13, val_sz, rcol, 320, &right);
            }
        }

        let foot = snap
            .last_result
            .as_deref()
            .unwrap_or("A 连接/断开 · X 忘记网络 · Y 断开 · B 返回");
        canvas.draw_text_ellipsis(mx + 28, my + mh - 38, hint_sz, txt_subtle, mw - 56, foot);
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_overlay_color(
    spec: Option<&str>,
    fallback: u32,
    accent: u32,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    divider: u32,
    hairline: u32,
) -> u32 {
    let Some(raw) = spec.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback;
    };
    match raw.to_ascii_lowercase().as_str() {
        "accent" | "platform" => accent,
        "card" | "bg" => card_bg,
        "surface" => surface,
        "text" => txt_main,
        "divider" => divider,
        "hairline" => hairline,
        "transparent" | "none" => 0x0000_0000,
        _ => parse_hex_color(raw, fallback),
    }
}

fn resolve_overlay_scrim(
    theme: &ThemeScheme,
    default_light: u32,
    default_dark: u32,
    is_light: bool,
) -> u32 {
    let base = if is_light { default_light } else { default_dark };
    let ov = &theme.overlay;
    let mut color = match ov.scrim_color.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(hex) => parse_hex_color(hex, base),
        None => base,
    };
    if let Some(a) = ov.scrim_alpha {
        let alpha_u8 = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
        color = with_alpha(color, alpha_u8);
    }
    color
}

struct ResolvedDialogStyle {
    bg: u32,
    border: u32,
    radius: i32,
    shadow: f32,
}

#[allow(clippy::too_many_arguments)]
fn resolve_dialog_style(
    theme: &ThemeScheme,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    accent: u32,
    divider: u32,
    hairline: u32,
    default_radius: i32,
) -> ResolvedDialogStyle {
    let dlg = &theme.dialog;
    let bg = resolve_overlay_color(
        dlg.bg.as_deref(),
        card_bg,
        accent,
        card_bg,
        surface,
        txt_main,
        divider,
        hairline,
    );
    let border = resolve_overlay_color(
        dlg.border.as_deref(),
        hairline,
        accent,
        card_bg,
        surface,
        txt_main,
        divider,
        hairline,
    );
    let radius = dlg.radius.unwrap_or(default_radius).clamp(0, 32);
    let shadow = dlg.shadow.unwrap_or(theme.shadow_strength).clamp(0.0, 1.0);
    ResolvedDialogStyle {
        bg,
        border,
        radius,
        shadow,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_osd_bar(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    label: &str,
    display_val: f32,
    target_val: u8,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
) {
    render_osd_bar_with_frame(
        canvas,
        theme,
        label,
        display_val,
        target_val,
        card_bg,
        surface,
        txt_main,
        txt_subtle,
        accent,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_osd_bar_with_frame(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    label: &str,
    display_val: f32,
    target_val: u8,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    frame: Option<(&NineSliceSpec, &DecodedImage)>,
) {
    let osd = &theme.osd;
    let bw = osd.width.unwrap_or(340).clamp(220, 640);
    let bh = osd.height.unwrap_or(46).clamp(32, 72);
    let radius = osd.radius.unwrap_or(bh / 2).clamp(0, bh / 2);
    let (bx, by) = match osd.position {
        OsdPosition::Top => ((SCREEN_W as i32 - bw) / 2, 14),
        OsdPosition::Bottom => ((SCREEN_W as i32 - bw) / 2, SCREEN_H as i32 - bh - 18),
        OsdPosition::TopLeft => (18, 14),
        OsdPosition::TopRight => (SCREEN_W as i32 - bw - 18, 14),
    };
    let o_bg = resolve_overlay_color(
        osd.bg.as_deref(),
        card_bg,
        accent,
        card_bg,
        surface,
        txt_main,
        surface,
        with_alpha(accent, 190),
    );
    let o_border = resolve_overlay_color(
        osd.border.as_deref(),
        with_alpha(accent, 190),
        accent,
        card_bg,
        surface,
        txt_main,
        surface,
        with_alpha(accent, 190),
    );
    let o_track = resolve_overlay_color(
        osd.track.as_deref(),
        surface,
        accent,
        card_bg,
        surface,
        txt_main,
        surface,
        with_alpha(accent, 190),
    );
    let o_fill = resolve_overlay_color(
        osd.fill.as_deref(),
        accent,
        accent,
        card_bg,
        surface,
        txt_main,
        surface,
        with_alpha(accent, 190),
    );
    let o_text = resolve_overlay_color(
        osd.text.as_deref(),
        txt_main,
        accent,
        card_bg,
        surface,
        txt_main,
        surface,
        with_alpha(accent, 190),
    );
    if let Some((spec, img)) = frame {
        canvas.draw_drop_shadow(bx, by, bw, bh, radius, theme.shadow_strength);
        canvas.draw_nine_slice(img, bx, by, bw, bh, spec.slice, spec.alpha, spec.fill_center);
    } else {
        canvas.draw_drop_shadow(bx, by, bw, bh, radius, theme.shadow_strength);
        canvas.fill_round_rect(bx, by, bw, bh, radius, o_bg);
        canvas.stroke_round_rect(bx, by, bw, bh, radius, o_border);
    }

    let lbl_sz = theme.scaled_font(19);
    let ty = by + (bh - lbl_sz as i32) / 2;
    let lbl_w = canvas.measure_text(lbl_sz, label).clamp(44, 130);
    canvas.draw_text_ellipsis(bx + 20, ty, lbl_sz, txt_subtle, lbl_w + 4, label);

    let pct_s = format!("{target_val}%");
    let pw = canvas.measure_text(lbl_sz, &pct_s);
    canvas.draw_text(bx + bw - 20 - pw, ty, lbl_sz, o_text, pw + 6, &pct_s);

    let bar_x = bx + 20 + lbl_w + 12;
    let bar_w = (bx + bw - 20 - pw - 12 - bar_x).max(80);
    let bar_h = 8;
    let bar_y = by + (bh - bar_h) / 2;
    canvas.fill_round_rect(bar_x, bar_y, bar_w, bar_h, 4, o_track);
    let clamped = display_val.clamp(0.0, 100.0);
    let fill_w = ((bar_w as f32 * clamped) / 100.0).round() as i32;
    let fill_w = fill_w.max(if clamped > 0.5 { 6 } else { 0 });
    if fill_w > 0 {
        canvas.fill_round_rect(bar_x, bar_y, fill_w, bar_h, 4, o_fill);
    }
}

impl super::sysinfo::AudioOutputRoute {
    pub fn osd_label(self) -> &'static str {
        match self {
            Self::Speaker => "扬声器音量",
            Self::Headphone => "耳机音量",
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_volume_osd(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    label: &str,
    vol: u8,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
) {
    render_osd_bar(
        canvas,
        theme,
        label,
        vol as f32,
        vol,
        card_bg,
        surface,
        txt_main,
        txt_subtle,
        accent,
    );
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
    let scrim = resolve_overlay_scrim(theme, with_alpha(0x0000_0000, 165), with_alpha(0x0000_0000, 165), false);
    let dlg = resolve_dialog_style(theme, card_bg, _surface, txt_main, accent, divider, hairline, 18);
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);
    let row_h = 56;
    let visible = ds.options.len().clamp(1, 6);
    let mw = 620;
    let mh = 114 + visible as i32 * row_h;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;

    canvas.draw_drop_shadow(mx, my, mw, mh, dlg.radius, dlg.shadow);
    canvas.fill_round_rect(mx, my, mw, mh, dlg.radius, dlg.bg);
    canvas.stroke_round_rect(mx, my, mw, mh, dlg.radius, dlg.border);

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

#[inline(always)]
fn div255_fast(v: u32) -> u32 {
    (v + 1 + (v >> 8)) >> 8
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
    let sr = (color >> 16) & 0xFF;
    let sg = (color >> 8) & 0xFF;
    let sb = color & 0xFF;
    let opaque_src = 0xFF00_0000 | (sr << 16) | (sg << 8) | sb;
    let denom = (w - 1).max(1) as f32;
    let sa = start_alpha as f32;
    let ea = end_alpha as f32;
    let mut col_alpha = [0u8; SCREEN_W];
    for (px, slot) in col_alpha.iter_mut().enumerate().take(x1).skip(x0) {
        let t = ((px as i32 - x) as f32 / denom).clamp(0.0, 1.0);
        let a_f = if sa >= ea {
            let inv = 1.0 - t;
            ea + (sa - ea) * inv * inv
        } else {
            sa + (ea - sa) * t
        };
        *slot = a_f.round().clamp(0.0, 255.0) as u8;
    }
    if !canvas.alpha_mode {
        for py in y0..y1 {
            let row = py * SCREEN_W;
            let dst_row = &mut canvas.pixels[row + x0..row + x1];
            for (dst, &a8) in dst_row.iter_mut().zip(col_alpha[x0..x1].iter()) {
                if a8 == 0 {
                    continue;
                }
                if a8 == 255 {
                    *dst = opaque_src;
                } else {
                    let a = a8 as u32;
                    let inv = 255 - a;
                    let d = *dst;
                    let r = div255_fast(sr * a + ((d >> 16) & 0xFF) * inv);
                    let g = div255_fast(sg * a + ((d >> 8) & 0xFF) * inv);
                    let b = div255_fast(sb * a + (d & 0xFF) * inv);
                    *dst = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                }
            }
        }
    } else {
        let rgb = (sr << 16) | (sg << 8) | sb;
        for py in y0..y1 {
            let row = py * SCREEN_W;
            let dst_row = &mut canvas.pixels[row + x0..row + x1];
            for (dst, &a8) in dst_row.iter_mut().zip(col_alpha[x0..x1].iter()) {
                if a8 == 0 {
                    continue;
                }
                if a8 == 255 {
                    *dst = opaque_src;
                } else {
                    *dst = blend_pixel(*dst, ((a8 as u32) << 24) | rgb);
                }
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

#[allow(clippy::too_many_arguments)]
fn render_game_switcher_modal(
    canvas: &mut Canvas,
    state: &mut AppState,
    theme: &ThemeScheme,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    divider: u32,
    hairline: u32,
    is_light: bool,
) {
    let Some(sw) = state.game_switcher.clone() else {
        return;
    };
    if sw.cards.is_empty() {
        return;
    }
    let total = sw.cards.len();
    let sel = sw.selected_idx.min(total - 1);

    let veil = if is_light { 0xD4F1_F5F9 } else { 0xDC06_0911 };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, veil);

    // Header
    let title_sz = theme.scaled_font(30);
    let sub_sz = theme.scaled_font(18);
    canvas.draw_text(52, 34, title_sz, txt_main, 460, "游戏快切器");
    let badge_txt = format!("{} / {}", sel + 1, total);
    let bw = 96;
    canvas.fill_round_rect(SCREEN_W as i32 - 52 - bw, 36, bw, 34, 17, with_alpha(surface, 235));
    canvas.stroke_round_rect(SCREEN_W as i32 - 52 - bw, 36, bw, 34, 17, hairline);
    canvas.draw_text_centered(
        SCREEN_W as i32 - 52 - bw / 2,
        43,
        sub_sz,
        accent,
        bw - 12,
        &badge_txt,
    );

    // Draw up to 3 cards: prev (-1), center (0), next (+1)
    let center_x = SCREEN_W as i32 / 2;
    let offsets: [isize; 3] = [-1, 1, 0]; // draw neighbors first, focused center last
    for offset in offsets {
        let idx_i = sel as isize + offset;
        if idx_i < 0 || idx_i >= total as isize {
            continue;
        }
        let card = &sw.cards[idx_i as usize];
        let is_focus = offset == 0;
        let cw = if is_focus { 540 } else { 320 };
        let ch = if is_focus { 460 } else { 330 };
        let cx = if is_focus {
            center_x - cw / 2
        } else if offset < 0 {
            center_x - 270 - 34 - cw
        } else {
            center_x + 270 + 34
        };
        let cy = if is_focus { 114 } else { 184 };
        let radius = if is_focus { 22 } else { 16 };

        if is_focus {
            canvas.draw_drop_shadow(cx, cy, cw, ch, radius, theme.shadow_strength);
        }
        let bg = with_alpha(card_bg, if is_focus { 248 } else { 196 });
        canvas.fill_round_rect(cx, cy, cw, ch, radius, bg);

        let art_pad = if is_focus { 14 } else { 10 };
        let art_x = cx + art_pad;
        let art_y = cy + art_pad;
        let art_w = cw - art_pad * 2;
        let art_h = if is_focus { 324 } else { 220 };
        canvas.fill_round_rect(art_x, art_y, art_w, art_h, (radius - 6).max(8), with_alpha(surface, 235));

        let img_ptr = card
            .thumb_path
            .as_deref()
            .and_then(|p| state.get_cover(p).map(|img| img as *const DecodedImage));
        if let Some(ptr) = img_ptr {
            let img = unsafe { &*ptr };
            canvas.draw_image_round_cover(img, art_x, art_y, art_w, art_h, (radius - 6).max(8));
        } else {
            let ph_sz = theme.scaled_font(if is_focus { 32 } else { 22 });
            canvas.draw_text_centered(
                art_x + art_w / 2,
                art_y + (art_h - ph_sz as i32) / 2,
                ph_sz,
                txt_subtle,
                art_w - 24,
                &card.row.platform.name,
            );
        }

        // Top-left platform pill
        let pcol = parse_hex_color(&card.row.platform.theme_color, accent);
        let plat_pill_w = 104;
        canvas.fill_round_rect(art_x + 12, art_y + 12, plat_pill_w, 28, 14, with_alpha(pcol, 225));
        canvas.draw_text_centered(
            art_x + 12 + plat_pill_w / 2,
            art_y + 17,
            theme.scaled_font(15),
            0xFFFF_FFFF,
            plat_pill_w - 10,
            &card.row.platform.name,
        );

        // Top-right instant-resume badge
        if card.has_resume_state {
            let rw = 102;
            canvas.fill_round_rect(
                art_x + art_w - rw - 12,
                art_y + 12,
                rw,
                28,
                14,
                with_alpha(0xFF16_A34A, 232),
            );
            canvas.draw_text_centered(
                art_x + art_w - rw / 2 - 12,
                art_y + 17,
                theme.scaled_font(15),
                0xFFFF_FFFF,
                rw - 10,
                "● 可秒续",
            );
        }

        // Footer metadata
        let name_y = art_y + art_h + if is_focus { 18 } else { 14 };
        let name_sz = theme.scaled_font(if is_focus { 26 } else { 18 });
        canvas.draw_text_centered(
            cx + cw / 2,
            name_y,
            name_sz,
            if is_focus { txt_main } else { txt_subtle },
            cw - 32,
            &card.row.game.title,
        );

        if is_focus {
            let dur = flux_core::format_play_duration(card.play_seconds);
            let meta_line = if dur.is_empty() {
                format!("启动 {} 次  ·  {}", card.play_count.max(1), if card.has_resume_state { "按 A 立即秒续" } else { "按 A 启动游戏" })
            } else {
                format!("{dur}  ·  启动 {} 次  ·  {}", card.play_count.max(1), if card.has_resume_state { "按 A 立即秒续" } else { "按 A 启动游戏" })
            };
            canvas.draw_text_centered(
                cx + cw / 2,
                name_y + 42,
                theme.scaled_font(17),
                txt_subtle,
                cw - 32,
                &meta_line,
            );
        }

        let border_col = if is_focus { with_alpha(accent, 235) } else { divider };
        canvas.stroke_round_rect(cx, cy, cw, ch, radius, border_col);
        if is_focus {
            canvas.stroke_round_rect(cx + 1, cy + 1, cw - 2, ch - 2, (radius - 1).max(4), with_alpha(accent, 140));
        }
    }

    // Bottom hint bar
    let foot_y = SCREEN_H as i32 - 58;
    canvas.fill_round_rect(220, foot_y, SCREEN_W as i32 - 440, 38, 19, with_alpha(surface, 228));
    canvas.stroke_round_rect(220, foot_y, SCREEN_W as i32 - 440, 38, 19, hairline);
    canvas.draw_text_centered(
        center_x,
        foot_y + 10,
        theme.scaled_font(17),
        txt_subtle,
        SCREEN_W as i32 - 460,
        "◀/▶ 切换卡片   ·   A 秒续/启动   ·   Y 移出快切   ·   B / R2 关闭",
    );
}

#[allow(clippy::too_many_arguments)]
fn render_screenshot_gallery_modal(
    canvas: &mut Canvas,
    state: &mut AppState,
    theme: &ThemeScheme,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_subtle: u32,
    accent: u32,
    hairline: u32,
    is_light: bool,
) {
    let Some(gal) = state.screenshot_gallery.clone() else {
        return;
    };
    if gal.items.is_empty() {
        return;
    }
    let total = gal.items.len();
    let sel = gal.selected_idx.min(total - 1);
    let item = &gal.items[sel];

    let veil = if is_light { 0xDCF1_F5F9 } else { 0xE605_080F };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, veil);

    // Header
    canvas.draw_text(52, 28, theme.scaled_font(28), txt_main, 420, "游戏截图相册");
    let plat_pill = item.platform_id.to_uppercase();
    let pw = 96;
    canvas.fill_round_rect(260, 32, pw, 30, 15, with_alpha(accent, 225));
    canvas.draw_text_centered(260 + pw / 2, 38, theme.scaled_font(15), 0xFFFF_FFFF, pw - 10, &plat_pill);

    let count_txt = format!("{} / {}", sel + 1, total);
    let bw = 104;
    canvas.fill_round_rect(SCREEN_W as i32 - 52 - bw, 30, bw, 34, 17, with_alpha(surface, 235));
    canvas.stroke_round_rect(SCREEN_W as i32 - 52 - bw, 30, bw, 34, 17, hairline);
    canvas.draw_text_centered(
        SCREEN_W as i32 - 52 - bw / 2,
        37,
        theme.scaled_font(18),
        accent,
        bw - 12,
        &count_txt,
    );

    // Main preview card
    let cx = 120;
    let cy = 84;
    let cw = SCREEN_W as i32 - 240;
    let ch = SCREEN_H as i32 - 196;
    canvas.draw_drop_shadow(cx, cy, cw, ch, 20, theme.shadow_strength);
    canvas.fill_round_rect(cx, cy, cw, ch, 20, with_alpha(card_bg, 248));
    canvas.stroke_round_rect(cx, cy, cw, ch, 20, with_alpha(accent, 190));

    let img_ptr = state
        .get_cover(&item.path)
        .map(|img| img as *const DecodedImage);
    let pad = 14;
    let ix = cx + pad;
    let iy = cy + pad;
    let iw = cw - pad * 2;
    let ih = ch - pad * 2;
    if let Some(ptr) = img_ptr {
        let img = unsafe { &*ptr };
        canvas.draw_image_round_cover(img, ix, iy, iw, ih, 12);
    } else {
        canvas.draw_text_centered(
            ix + iw / 2,
            iy + ih / 2 - 14,
            theme.scaled_font(24),
            txt_subtle,
            iw - 32,
            "正在加载截图...",
        );
    }

    // Filename & footer hint bar
    let center_x = SCREEN_W as i32 / 2;
    canvas.draw_text_centered(
        center_x,
        cy + ch + 14,
        theme.scaled_font(19),
        txt_main,
        SCREEN_W as i32 - 120,
        &item.filename,
    );
    let foot_y = SCREEN_H as i32 - 54;
    canvas.fill_round_rect(260, foot_y, SCREEN_W as i32 - 520, 36, 18, with_alpha(surface, 228));
    canvas.stroke_round_rect(260, foot_y, SCREEN_W as i32 - 520, 36, 18, hairline);
    canvas.draw_text_centered(
        center_x,
        foot_y + 9,
        theme.scaled_font(17),
        txt_subtle,
        SCREEN_W as i32 - 540,
        "◀/▶ / L1/R1 切换截图   ·   Y 删除当前截图   ·   B 关闭",
    );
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
    use super::super::page_fx::PageTransitionState;
    use flux_core::{PlatformCatalog, PlatformCategory, RunnerKind};
    use flux_mod::LayoutRect;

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

    #[test]
    fn layout_color_tokens_and_template_variables_resolve_cleanly() {
        let pal = LayoutPalette {
            bg_top: 0xFF0D_1016,
            bg_bot: 0xFF08_0A0E,
            surface: 0xFF1B_212E,
            card_bg: 0xFF13_1720,
            txt_main: 0xFFF4_F6FA,
            txt_subtle: 0xFF9B_A5B7,
            badge_bg: 0xFF23_2A39,
            divider: 0xFF26_2E3F,
            accent: 0xFF38_BDF8,
            platform_color: 0xFF22_C55E,
            hairline: 0x1AFF_FFFF,
        };
        assert_eq!(resolve_layout_color("accent", &pal), Some(0xFF38_BDF8));
        assert_eq!(resolve_layout_color("platform", &pal), Some(0xFF22_C55E));
        assert_eq!(resolve_layout_color("#FF6B9D", &pal), Some(0xFFFF_6B9D));
        assert_eq!(resolve_layout_color("#80123456", &pal), Some(0x8012_3456));
        assert_eq!(apply_alpha_mul(0xFF38_BDF8, 0.5), 0x8038_BDF8);

        let catalog = PlatformCatalog::from_toml_str(include_str!("../../../../config/platforms.toml"))
            .expect("valid platforms.toml");
        let state = AppState::new_for_snapshot(catalog);
        let mut sys = SystemStatus::snapshot_mock();
        sys.time_str = "14:30".into();
        sys.battery_pct = Some(88);
        sys.charging = false;
        sys.wifi_up = true;
        let items = state.active_browse_items();
        let ctx = build_layout_template_ctx(&state, state.theme(), &sys, &items);
        let rendered = expand_layout_template(
            "{platform_upper} · {game_title} ({game_index}/{game_count}) {time} {battery}",
            &ctx,
        );
        assert!(rendered.starts_with("GBA · "));
        assert!(rendered.contains("(1/5)"));
        assert!(rendered.ends_with("14:30 88%"));
    }

    #[test]
    fn declarative_cover_gallery_and_grid_layouts_render_cleanly() {
        let catalog = PlatformCatalog::from_toml_str(include_str!("../../../../config/platforms.toml"))
            .expect("valid platforms.toml");
        let mut state = AppState::new_for_snapshot(catalog);
        let mut canvas = Canvas::new();
        let sys = SystemStatus::snapshot_mock();

        // Switch to built-in Cover Gallery declarative theme (index 2)
        state.theme_idx = 2;
        assert_eq!(state.theme().id, "cover-gallery");
        assert!(state.theme().layout.is_some());
        render_frame(&mut canvas, &mut state, &sys);
        // Frame buffer should have non-uniform pixels rendered
        assert!(canvas.pixels.iter().any(|&p| p != canvas.pixels[0]));

        // Verify mid-flight continuous carousel glide renders cleanly in both directions
        for offset in [0.45f32, -0.6f32] {
            state.carousel_offset = offset;
            render_frame(&mut canvas, &mut state, &sys);
            assert!(canvas.pixels.iter().any(|&p| p != canvas.pixels[0]));
        }
        state.carousel_offset = 0.0;

        // Also test a custom Grid cover-wall layout
        state.themes[2].scheme.layout = Some(ThemeLayout {
            background: None,
            version: 1,
            base_width: 1024,
            base_height: 768,
            ambient_glow: false,
            motion: None,
            elements: vec![
                LayoutElement {
                    kind: ElementKind::GameList,
                    rect: LayoutRect::new(24, 80, 976, 600),
                    list_style: ListStyle::Grid,
                    columns: 3,
                    rows: 2,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    kind: ElementKind::Text,
                    rect: LayoutRect::new(24, 16, 600, 44),
                    text: Some("{platform_name} · {game_count} 款".into()),
                    ..LayoutElement::default()
                },
            ],
        });
        render_frame(&mut canvas, &mut state, &sys);
        assert!(canvas.pixels.iter().any(|&p| p != canvas.pixels[0]));
    }

    #[test]
    fn page_transition_renders_classic_and_declarative_mid_frame_safely() {
        let catalog = PlatformCatalog::from_toml_str(include_str!("../../../../config/platforms.toml"))
            .expect("valid platforms.toml");
        let mut state = AppState::new_for_snapshot(catalog);
        state.user_prefs.dynamic_bg_shader = Some(flux_mod::BgShaderPreset::None);
        let mut canvas = Canvas::new();
        let sys = SystemStatus::snapshot_mock();
        let target_accent = parse_hex_color(&state.resolved_accent_hex(), 0xFF38_BDF8);
        let from_accent = 0xFFEF_4444;

        // Classic Editorial Dark (dir = +1 and dir = -1 mid-flight)
        state.theme_idx = 0;
        for dir in [1i8, -1i8] {
            state.page_transition = PageTransitionState::new_at(
                dir,
                from_accent,
                AnimationSpeed::Full,
                Instant::now() - Duration::from_millis(120),
            );
            render_frame(&mut canvas, &mut state, &sys);
            assert!(canvas.pixels.iter().any(|&p| p != canvas.pixels[0]));
            // bg_cache must remain keyed on target_accent so it never rebuilds mid-animation
            let cache = state.bg_cache.last().expect("bg_cache populated");
            assert_eq!(cache.accent_argb, target_accent);
        }

        // Declarative Cover Gallery (dir = +1 and dir = -1 mid-flight)
        state.theme_idx = 2;
        for dir in [1i8, -1i8] {
            state.page_transition = PageTransitionState::new_at(
                dir,
                from_accent,
                AnimationSpeed::Full,
                Instant::now() - Duration::from_millis(120),
            );
            render_frame(&mut canvas, &mut state, &sys);
            assert!(canvas.pixels.iter().any(|&p| p != canvas.pixels[0]));
            let cache = state.bg_cache.last().expect("declarative bg_cache populated");
            assert_eq!(cache.theme_idx, 2);
            assert_eq!(cache.accent_argb, target_accent);
        }
    }

    #[test]
    fn bg_cache_lru_caps_at_six_slots_and_promotes_hits() {
        let catalog = PlatformCatalog::from_toml_str(include_str!("../../../../config/platforms.toml"))
            .expect("valid platforms.toml");
        let mut state = AppState::new_for_snapshot(catalog);
        let mut buf = vec![0u32; SCREEN_W * SCREEN_H];
        let fill_frame = |v: u32| vec![v; SCREEN_W * SCREEN_H];

        for i in 1..=6u32 {
            state.bg_cache_put(0, i, 0, 0, &fill_frame(i));
        }
        assert_eq!(state.bg_cache.len(), 6);

        // Hit slot 1 to promote it to MRU before inserting slot 7
        assert!(state.bg_cache_get(0, 1, 0, 0, &mut buf));
        assert_eq!(buf[0], 1);

        state.bg_cache_put(0, 7, 0, 0, &fill_frame(7));
        assert_eq!(state.bg_cache.len(), 6);
        // Slot 2 (LRU) should be evicted; slot 1 and slot 7 should remain
        assert!(!state.bg_cache_get(0, 2, 0, 0, &mut buf));
        assert!(state.bg_cache_get(0, 1, 0, 0, &mut buf));
        assert!(state.bg_cache_get(0, 7, 0, 0, &mut buf));
    }

    #[test]
    fn status_bar_wifi_icon_hides_when_off_slashes_when_disconnected_and_lights_when_connected() {
        let catalog = PlatformCatalog::from_toml_str(include_str!("../../../../config/platforms.toml"))
            .expect("valid platforms.toml");
        let state = AppState::new_for_snapshot(catalog);
        let theme = state.theme().clone();
        let pal = LayoutPalette {
            bg_top: 0xFF0D_1016,
            bg_bot: 0xFF08_0A0E,
            surface: 0xFF1B_212E,
            card_bg: 0xFF13_1720,
            txt_main: 0xFFF4_F6FA,
            txt_subtle: 0xFF9B_A5B7,
            badge_bg: 0xFF23_2A39,
            divider: 0xFF26_2E3F,
            accent: 0xFF38_BDF8,
            platform_color: 0xFF22_C55E,
            hairline: 0x1AFF_FFFF,
        };
        let status_el = LayoutElement {
            kind: ElementKind::StatusBar,
            rect: LayoutRect::new(720, 8, 280, 40),
            ..LayoutElement::default()
        };

        let make_sys = |enabled: bool, up: bool| {
            let mut s = SystemStatus::snapshot_mock();
            s.time_str.clear();
            s.battery_pct = None;
            s.wifi_enabled = enabled;
            s.wifi_up = up;
            s
        };

        // Classic status cluster
        let mut c_off = Canvas::new();
        c_off.pixels.fill(0xFF00_0000);
        render_status_cluster(
            &mut c_off,
            &theme,
            &state,
            &make_sys(false, false),
            pal.badge_bg,
            pal.txt_main,
            pal.txt_subtle,
            pal.accent,
        );
        assert!(
            c_off.pixels.iter().all(|&p| p == 0xFF00_0000),
            "classic status bar must draw nothing when Wi-Fi is Off"
        );

        let mut c_disc = Canvas::new();
        c_disc.pixels.fill(0xFF00_0000);
        render_status_cluster(
            &mut c_disc,
            &theme,
            &state,
            &make_sys(true, false),
            pal.badge_bg,
            pal.txt_main,
            pal.txt_subtle,
            pal.accent,
        );
        assert!(
            c_disc.pixels.iter().any(|&p| p != 0xFF00_0000),
            "classic status bar must draw slashed Wi-Fi icon when enabled but disconnected"
        );

        let mut c_conn = Canvas::new();
        c_conn.pixels.fill(0xFF00_0000);
        render_status_cluster(
            &mut c_conn,
            &theme,
            &state,
            &make_sys(true, true),
            pal.badge_bg,
            pal.txt_main,
            pal.txt_subtle,
            pal.accent,
        );
        assert!(
            c_conn.pixels.iter().any(|&p| p != 0xFF00_0000),
            "classic status bar must draw signal Wi-Fi icon when connected"
        );
        assert_ne!(
            c_disc.pixels, c_conn.pixels,
            "disconnected and connected status bar Wi-Fi icons must differ"
        );

        // Declarative layout status bar
        let mut l_off = Canvas::new();
        l_off.pixels.fill(0xFF00_0000);
        render_layout_status_bar(
            &mut l_off,
            &state,
            &theme,
            &make_sys(false, false),
            &status_el,
            &pal,
            720,
            8,
            280,
            40,
        );
        assert!(
            l_off.pixels.iter().all(|&p| p == 0xFF00_0000),
            "declarative status bar must draw nothing when Wi-Fi is Off"
        );

        let mut l_disc = Canvas::new();
        l_disc.pixels.fill(0xFF00_0000);
        render_layout_status_bar(
            &mut l_disc,
            &state,
            &theme,
            &make_sys(true, false),
            &status_el,
            &pal,
            720,
            8,
            280,
            40,
        );
        let mut l_conn = Canvas::new();
        l_conn.pixels.fill(0xFF00_0000);
        render_layout_status_bar(
            &mut l_conn,
            &state,
            &theme,
            &make_sys(true, true),
            &status_el,
            &pal,
            720,
            8,
            280,
            40,
        );
        assert!(l_disc.pixels.iter().any(|&p| p != 0xFF00_0000));
        assert!(l_conn.pixels.iter().any(|&p| p != 0xFF00_0000));
        assert_ne!(l_disc.pixels, l_conn.pixels);
    }

    #[test]
    fn wifi_icon_renders_fan_arcs_connected_and_disconnected() {
        let mut connected = Canvas::new();
        connected.pixels.fill(0xFF00_0000);
        draw_wifi_icon(&mut connected, 100, 100, 1.0, 0xFF38_BDF8, true);

        let mut disconnected = Canvas::new();
        disconnected.pixels.fill(0xFF00_0000);
        draw_wifi_icon(&mut disconnected, 100, 100, 1.0, 0x8094_A3B8, false);

        // Both states must draw pixels for the bottom dot and the upper concentric arcs.
        let dot_lit = connected.pixels[98 * SCREEN_W + 100] != 0xFF00_0000;
        let arc_row_lit = (84..=94).all(|y| {
            (86..=114).any(|x| connected.pixels[y * SCREEN_W + x] != 0xFF00_0000)
        });
        assert!(dot_lit, "connected Wi-Fi dot should be rendered");
        assert!(arc_row_lit, "connected Wi-Fi fan arcs should span above dot");
        assert_ne!(
            connected.pixels, disconnected.pixels,
            "disconnected Wi-Fi icon should include slash and muted styling"
        );
        // Diagonal slash writes pixels along the lower-right side outside the vertical dot center.
        let slash_lit = (1..=6).any(|i| disconnected.pixels[(92 + i) * SCREEN_W + (100 + i)] != 0xFF00_0000);
        assert!(slash_lit, "disconnected Wi-Fi icon should render diagonal slash");
    }

    #[test]
    fn led_breath_period_label_maps_brightness_levels() {
        assert_eq!(led_breath_period_label(1), "~1.3s");
        assert_eq!(led_breath_period_label(2), "~2.5s");
        assert_eq!(led_breath_period_label(3), "~4.3s");
        assert_eq!(led_breath_period_label(4), "~5.7s");
    }

}
