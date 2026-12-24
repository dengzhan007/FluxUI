//! High-FPS parametric launch animations (`cart`, `disc`, `arcade`).
//!
//! - Uses a pre-captured snapshot of the main UI (`base_pixels`) dimmed in a single pass
//!   instead of calling `render_frame()` or expensive per-frame glows/drop shadows, keeping
//!   frame times well under 16ms on RK3562 for smooth 60fps playback.
//! - Supports theme-aware origin rectangles: split-column themes glide smoothly from
//!   `RIGHT_STAGE_RECT` to screen center, while centered cover-gallery themes (`ListStyle::Carousel`)
//!   zoom cleanly in-place from `GALLERY_CENTER_RECT` without jarring horizontal flight.
//! - Cartridge insertion adopts `linkslot`'s two-stage tactile catch curve (initial slide,
//!   slight pin-catch creep, decisive snap home).
//! - Optical disc exposes `render_disc_spin_frame` / `render_disc_spin_frame_from_rect` for
//!   continuous spinning until background core loading completes (no artificial fixed duration).

use super::silhouettes::{is_modern_port_platform, render_framed_cover};
use crate::canvas::{
    Canvas, DecodedImage, SCREEN_H, SCREEN_W, blend_pixel, parse_hex_color, with_alpha,
};
use flux_core::{MediaType, PlatformDef};
use flux_mod::{AnimationSpeed, CoverPresentation, ThemeScheme, ThemeVariant};

/// Matches the right-side showcase rect in split-column themes (`render::render_main_screen`).
pub const RIGHT_STAGE_RECT: (i32, i32, i32, i32) = (566, 74, 426, 376);

/// Centered hero cover rect for `ListStyle::Carousel` (cover-gallery) themes so launch
/// animations zoom smoothly outward from screen center instead of flying in from the right.
pub const GALLERY_CENTER_RECT: (i32, i32, i32, i32) = (342, 198, 340, 352);

const CART_CATCH_IN: f32 = 0.42;
const CART_CATCH_OUT: f32 = 0.62;
const CART_CREEP: f32 = 0.03;

/// Delay before fading in the loading status pill so fast ROM loads (< 450ms) stay text-free.
pub const LOADING_STATUS_DELAY_MS: u64 = 450;

pub fn launch_duration_ms(speed: AnimationSpeed) -> u64 {
    match speed {
        AnimationSpeed::Full => 540,
        AnimationSpeed::Fast => 260,
        AnimationSpeed::Off => 0,
    }
}

/// Progressive status copy displayed only after `LOADING_STATUS_DELAY_MS`.
pub fn loading_status_text(media_type: MediaType) -> &'static str {
    match media_type {
        MediaType::Arcade => "正在读取并解密街机 ROM…",
        MediaType::Disc => "正在载入光盘镜像…",
        MediaType::Cart => "正在载入游戏…",
    }
}

/// Smooth alpha ramp for the loading status pill (returns `0` up to 450ms).
pub fn loading_status_alpha(elapsed_ms: u64) -> u8 {
    if elapsed_ms <= LOADING_STATUS_DELAY_MS {
        return 0;
    }
    let fade_ms = (elapsed_ms - LOADING_STATUS_DELAY_MS) as f32;
    let t = (fade_ms / 320.0).clamp(0.0, 1.0);
    (t * 224.0).round() as u8
}

fn draw_loading_status_pill(
    canvas: &mut Canvas,
    cx: i32,
    pill_y: i32,
    theme: &ThemeScheme,
    accent: u32,
    media_type: MediaType,
    elapsed_ms: u64,
) {
    let pill_a = loading_status_alpha(elapsed_ms);
    if pill_a == 0 {
        return;
    }
    let text = loading_status_text(media_type);
    let lbl_sz = theme.scaled_font(18);
    let pill_w = (canvas.measure_text(lbl_sz, text) + 48).max(220);
    let pill_h = 38;
    let pill_x = cx - pill_w / 2;
    canvas.fill_round_rect(pill_x, pill_y, pill_w, pill_h, 19, with_alpha(0x0010_1522, pill_a));
    canvas.stroke_round_rect(pill_x, pill_y, pill_w, pill_h, 19, with_alpha(accent, pill_a));
    canvas.draw_text_centered(
        cx,
        pill_y + (pill_h - lbl_sz as i32) / 2,
        lbl_sz,
        with_alpha(0x00F4_F6FA, pill_a),
        pill_w - 20,
        text,
    );
}

fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn ease_in_quad(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t
}

fn quintic_ease(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    u * u * u * (u * (u * 6.0 - 15.0) + 10.0)
}

/// Two-stage tactile cartridge insertion curve inspired by `linkslot`:
/// glides smoothly to the connector catch (`0..0.42`), pauses with subtle resistance creep
/// (`0.42..0.62`), then snaps decisively home (`0.62..1.0`).
pub fn cart_insert_curve(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < CART_CATCH_IN {
        quintic_ease(t / CART_CATCH_IN) * 0.46
    } else if t < CART_CATCH_OUT {
        let u = (t - CART_CATCH_IN) / (CART_CATCH_OUT - CART_CATCH_IN);
        0.46 + u * CART_CREEP
    } else {
        let u = (t - CART_CATCH_OUT) / (1.0 - CART_CATCH_OUT);
        0.46 + CART_CREEP + quintic_ease(u) * (1.0 - 0.46 - CART_CREEP)
    }
}

fn lerp_i32(a: i32, b: i32, t: f32) -> i32 {
    (a as f32 + (b - a) as f32 * t).round() as i32
}

fn lerp_rect(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32), t: f32) -> (i32, i32, i32, i32) {
    (
        lerp_i32(a.0, b.0, t),
        lerp_i32(a.1, b.1, t),
        lerp_i32(a.2, b.2, t),
        lerp_i32(a.3, b.3, t),
    )
}

/// Render a single 60fps launch frame starting from an explicit `origin_rect` (use
/// `GALLERY_CENTER_RECT` for `ListStyle::Carousel` and `RIGHT_STAGE_RECT` for split themes).
#[allow(clippy::too_many_arguments)]
pub fn render_launch_fx_from_rect(
    canvas: &mut Canvas,
    base_pixels: &[u32],
    theme: &ThemeScheme,
    platform: &PlatformDef,
    game_title: &str,
    cover: Option<&DecodedImage>,
    cover_pres: CoverPresentation,
    origin_rect: (i32, i32, i32, i32),
    p: f32,
) {
    let p = p.clamp(0.0, 1.0);
    let is_light = theme.variant == ThemeVariant::Light;
    let accent = parse_hex_color(&platform.theme_color, 0xFF38_BDF8);
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_muted = parse_hex_color(&theme.text_muted, 0xFF8B_96AC);
    let hairline = with_alpha(if is_light { 0x0000_0000 } else { 0x00FF_FFFF }, 40);

    if is_modern_port_platform(platform) {
        render_port_fx_fast(
            canvas,
            base_pixels,
            theme,
            platform,
            game_title,
            cover,
            cover_pres,
            origin_rect,
            accent,
            card_bg,
            surface,
            txt_main,
            txt_muted,
            hairline,
            is_light,
            p,
        );
        return;
    }

    match platform.media_type {
        MediaType::Cart => render_cart_fx_fast(
            canvas,
            base_pixels,
            theme,
            platform,
            game_title,
            cover,
            cover_pres,
            origin_rect,
            accent,
            card_bg,
            surface,
            txt_main,
            txt_muted,
            hairline,
            is_light,
            p,
        ),
        MediaType::Disc => {
            let intro_p = (p / 0.30).clamp(0.0, 1.0);
            let angle = p * 12.0;
            render_disc_spin_frame_from_rect(
                canvas,
                base_pixels,
                theme,
                platform,
                game_title,
                cover,
                origin_rect,
                intro_p,
                angle,
            );
            if p > 0.82 {
                let fade = ease_in_quad((p - 0.82) / 0.18);
                canvas.fill_rect(
                    0,
                    0,
                    SCREEN_W as i32,
                    SCREEN_H as i32,
                    with_alpha(0x0000_0000, (fade * 255.0) as u8),
                );
            }
        }
        MediaType::Arcade => render_arcade_fx_fast(
            canvas,
            base_pixels,
            theme,
            platform,
            game_title,
            cover,
            cover_pres,
            origin_rect,
            accent,
            card_bg,
            surface,
            txt_main,
            txt_muted,
            hairline,
            is_light,
            p,
        ),
    }
}

/// Render a single 60fps launch frame using a pre-captured `base_pixels` UI snapshot
/// starting from the default split-column `RIGHT_STAGE_RECT`.
#[allow(clippy::too_many_arguments)]
pub fn render_launch_fx_fast(
    canvas: &mut Canvas,
    base_pixels: &[u32],
    theme: &ThemeScheme,
    platform: &PlatformDef,
    game_title: &str,
    cover: Option<&DecodedImage>,
    cover_pres: CoverPresentation,
    p: f32,
) {
    render_launch_fx_from_rect(
        canvas,
        base_pixels,
        theme,
        platform,
        game_title,
        cover,
        cover_pres,
        RIGHT_STAGE_RECT,
        p,
    );
}

/// Backward-compatible wrapper used by headless `--dump-frame` and unit tests.
pub fn render_launch_fx(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    platform: &PlatformDef,
    game_title: &str,
    cover: Option<&DecodedImage>,
    p: f32,
) {
    let base = canvas.pixels.clone();
    render_launch_fx_fast(
        canvas,
        &base,
        theme,
        platform,
        game_title,
        cover,
        CoverPresentation::Framed,
        p,
    );
}

/// Continuous 60fps optical disc spin renderer starting from `origin_rect`, fading in the
/// loading status pill only after `LOADING_STATUS_DELAY_MS`.
#[allow(clippy::too_many_arguments)]
pub fn render_disc_spin_frame_with_status_from_rect(
    canvas: &mut Canvas,
    base_pixels: &[u32],
    theme: &ThemeScheme,
    platform: &PlatformDef,
    game_title: &str,
    cover: Option<&DecodedImage>,
    origin_rect: (i32, i32, i32, i32),
    intro_p: f32,
    angle_rad: f32,
    loading_elapsed_ms: u64,
) {
    let intro = ease_out_cubic(intro_p.clamp(0.0, 1.0));
    let is_light = theme.variant == ThemeVariant::Light;
    let accent = parse_hex_color(&platform.theme_color, 0xFF38_BDF8);
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_muted = parse_hex_color(&theme.text_muted, 0xFF8B_96AC);
    let hairline = with_alpha(if is_light { 0x0000_0000 } else { 0x00FF_FFFF }, 42);

    let dim_alpha = (intro * 226.0) as u8;
    canvas.dim_pixels_into(base_pixels, dim_alpha);

    let cx = SCREEN_W as i32 / 2;
    let cy = SCREEN_H as i32 / 2 - 14;
    let target_rect = (cx - 202, cy - 202, 404, 404);
    let (sx, sy, sw, sh) = lerp_rect(origin_rect, target_rect, intro);
    let cur_cx = sx + sw / 2;
    let cur_cy = sy + sh / 2;

    render_framed_cover(
        canvas,
        theme,
        platform,
        game_title,
        cover,
        angle_rad,
        accent,
        card_bg,
        surface,
        txt_main,
        txt_muted,
        hairline,
        0.0,
        is_light,
        sx,
        sy,
        sw,
        sh,
    );

    // Outer translucent data-track rings + rotating specular markers
    let ring_r = ((sw.min(sh) / 2) - 4).max(72);
    let outer_a = (intro * 150.0) as u8;
    if outer_a > 8 {
        canvas.stroke_circle(cur_cx, cur_cy, ring_r + 6, with_alpha(accent, outer_a));
        canvas.stroke_circle(cur_cx, cur_cy, ring_r + 14, with_alpha(accent, outer_a / 2));

        let orbit_r = (ring_r + 10) as f32;
        for k in 0..3 {
            let base_a = angle_rad + (k as f32) * 2.094_395;
            for (trail, rad, alpha) in [(0.0f32, 4, 235u8), (0.11, 3, 145), (0.22, 2, 80)] {
                let a = base_a - trail;
                let rx = cur_cx + (a.cos() * orbit_r) as i32;
                let ry = cur_cy + (a.sin() * orbit_r) as i32;
                let eff_a = ((alpha as f32) * intro) as u8;
                canvas.fill_circle(rx, ry, rad + 2, with_alpha(accent, eff_a / 2));
                canvas.fill_circle(rx, ry, rad, with_alpha(0x00FF_FFFF, eff_a));
            }
        }
    }

    if intro > 0.35 {
        draw_loading_status_pill(
            canvas,
            cx,
            cy + 224,
            theme,
            accent,
            MediaType::Disc,
            loading_elapsed_ms,
        );
    }
}

/// Continuous 60fps optical disc spin renderer starting from `origin_rect`.
#[allow(clippy::too_many_arguments)]
pub fn render_disc_spin_frame_from_rect(
    canvas: &mut Canvas,
    base_pixels: &[u32],
    theme: &ThemeScheme,
    platform: &PlatformDef,
    game_title: &str,
    cover: Option<&DecodedImage>,
    origin_rect: (i32, i32, i32, i32),
    intro_p: f32,
    angle_rad: f32,
) {
    render_disc_spin_frame_with_status_from_rect(
        canvas,
        base_pixels,
        theme,
        platform,
        game_title,
        cover,
        origin_rect,
        intro_p,
        angle_rad,
        LOADING_STATUS_DELAY_MS + 320,
    );
}

/// Lightweight 60fps breathing/pulse keep-alive frame displayed when a background `try_direct`
/// load takes longer than the intro animation (`total_ms`), preventing black-screen freezes for
/// `Arcade`, `Cart`, and modern port ROMs.
#[allow(clippy::too_many_arguments)]
pub fn render_load_keepalive_frame_from_rect(
    canvas: &mut Canvas,
    base_pixels: &[u32],
    theme: &ThemeScheme,
    platform: &PlatformDef,
    game_title: &str,
    cover: Option<&DecodedImage>,
    cover_pres: CoverPresentation,
    origin_rect: (i32, i32, i32, i32),
    pulse_phase_rad: f32,
    loading_elapsed_ms: u64,
) {
    if platform.media_type == MediaType::Disc {
        render_disc_spin_frame_with_status_from_rect(
            canvas,
            base_pixels,
            theme,
            platform,
            game_title,
            cover,
            origin_rect,
            1.0,
            pulse_phase_rad,
            loading_elapsed_ms,
        );
        return;
    }

    let is_light = theme.variant == ThemeVariant::Light;
    let accent = parse_hex_color(&platform.theme_color, 0xFF38_BDF8);
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_muted = parse_hex_color(&theme.text_muted, 0xFF8B_96AC);
    let hairline = with_alpha(if is_light { 0x0000_0000 } else { 0x00FF_FFFF }, 40);

    canvas.dim_pixels_into(base_pixels, 228);

    let cx = SCREEN_W as i32 / 2;
    let cy = SCREEN_H as i32 / 2;
    let wave = 0.5 - 0.5 * pulse_phase_rad.cos(); // 0.0 -> 1.0 smooth breathing
    let float_dy = (-2.5 * wave).round() as i32;
    let glow_a = (68.0 + wave * 110.0).round() as u8;
    let outer_glow_a = (glow_a / 3).max(16);

    if is_modern_port_platform(platform) {
        let (sx, sy, sw, sh) = (cx - 190, cy - 220 + float_dy, 380, 404);
        let (gx, gy, gw, gh, grad) = port_box_bounds(sx, sy, sw, sh, cover, cover_pres);
        canvas.stroke_round_rect(
            gx - 3,
            gy - 3,
            gw + 6,
            gh + 6,
            grad + 2,
            with_alpha(accent, glow_a),
        );
        canvas.stroke_round_rect(
            gx - 8,
            gy - 8,
            gw + 16,
            gh + 16,
            grad + 6,
            with_alpha(accent, outer_glow_a),
        );
        if cover_pres == CoverPresentation::Raw {
            if let Some(img) = cover {
                canvas.draw_image_fit(img, sx + 12, sy + 12, sw - 24, sh - 24);
            } else {
                render_framed_cover(
                    canvas, theme, platform, game_title, None, 0.0, accent, card_bg, surface,
                    txt_main, txt_muted, hairline, 0.0, is_light, sx, sy, sw, sh,
                );
            }
        } else {
            render_framed_cover(
                canvas, theme, platform, game_title, cover, 0.0, accent, card_bg, surface,
                txt_main, txt_muted, hairline, 0.0, is_light, sx, sy, sw, sh,
            );
        }
        draw_loading_status_pill(
            canvas,
            cx,
            cy + 206,
            theme,
            accent,
            platform.media_type,
            loading_elapsed_ms,
        );
        return;
    }

    match platform.media_type {
        MediaType::Cart => {
            // Hover at the connector catch position so the cover stays readable above the slot.
            let drop_px = (cart_insert_curve(0.50) * 142.0).round() as i32;
            let (sx, sy, sw, sh) = (cx - 196, cy - 224 + drop_px + float_dy, 392, 412);
            canvas.stroke_round_rect(
                sx - 4,
                sy - 4,
                sw + 8,
                sh + 8,
                16,
                with_alpha(accent, glow_a / 2),
            );
            canvas.stroke_round_rect(
                sx - 9,
                sy - 9,
                sw + 18,
                sh + 18,
                20,
                with_alpha(accent, outer_glow_a),
            );
            if cover_pres == CoverPresentation::Raw {
                if let Some(img) = cover {
                    canvas.draw_image_fit(img, sx + 16, sy + 14, sw - 32, sh - 28);
                } else {
                    render_framed_cover(
                        canvas, theme, platform, game_title, None, 0.0, accent, card_bg, surface,
                        txt_main, txt_muted, hairline, 0.0, is_light, sx, sy, sw, sh,
                    );
                }
            } else {
                render_framed_cover(
                    canvas, theme, platform, game_title, cover, 0.0, accent, card_bg, surface,
                    txt_main, txt_muted, hairline, 0.0, is_light, sx, sy, sw, sh,
                );
            }

            let slot_y = cy + 164;
            canvas.fill_round_rect(cx - 224, slot_y, 448, 160, 16, 0xFF0A_0D14);
            canvas.stroke_round_rect(
                cx - 224,
                slot_y,
                448,
                160,
                16,
                with_alpha(0x00FF_FFFF, 38),
            );
            canvas.fill_rect(cx - 214, slot_y, 428, 7, 0xFF03_0407);
            canvas.fill_rect(cx - 220, slot_y, 440, 1, with_alpha(0x00FF_FFFF, 90));
            let seam_w = (120.0 + 280.0 * wave).round() as i32;
            canvas.fill_round_rect(
                cx - seam_w / 2,
                slot_y,
                seam_w,
                3,
                2,
                with_alpha(accent, (145.0 + wave * 100.0).round() as u8),
            );
            draw_loading_status_pill(
                canvas,
                cx,
                slot_y + 52,
                theme,
                accent,
                MediaType::Cart,
                loading_elapsed_ms,
            );
        }
        MediaType::Arcade => {
            let (sx, sy, sw, sh) = (cx - 224, cy - 196 + float_dy, 448, 362);
            canvas.stroke_round_rect(
                sx - 4,
                sy - 4,
                sw + 8,
                sh + 8,
                16,
                with_alpha(accent, glow_a),
            );
            canvas.stroke_round_rect(
                sx - 10,
                sy - 10,
                sw + 20,
                sh + 20,
                21,
                with_alpha(accent, outer_glow_a),
            );
            if cover_pres == CoverPresentation::Raw {
                if let Some(img) = cover {
                    canvas.draw_image_fit(img, sx + 16, sy + 14, sw - 32, sh - 28);
                } else {
                    render_framed_cover(
                        canvas, theme, platform, game_title, None, 0.0, accent, card_bg, surface,
                        txt_main, txt_muted, hairline, 0.0, is_light, sx, sy, sw, sh,
                    );
                }
            } else {
                render_framed_cover(
                    canvas, theme, platform, game_title, cover, 0.0, accent, card_bg, surface,
                    txt_main, txt_muted, hairline, 0.0, is_light, sx, sy, sw, sh,
                );
            }
            draw_loading_status_pill(
                canvas,
                cx,
                cy + 190,
                theme,
                accent,
                MediaType::Arcade,
                loading_elapsed_ms,
            );
        }
        MediaType::Disc => unreachable!(),
    }
}

/// Continuous 60fps optical disc spin renderer with NO fixed duration (default `RIGHT_STAGE_RECT`).
#[allow(clippy::too_many_arguments)]
pub fn render_disc_spin_frame(
    canvas: &mut Canvas,
    base_pixels: &[u32],
    theme: &ThemeScheme,
    platform: &PlatformDef,
    game_title: &str,
    cover: Option<&DecodedImage>,
    intro_p: f32,
    angle_rad: f32,
) {
    render_disc_spin_frame_from_rect(
        canvas,
        base_pixels,
        theme,
        platform,
        game_title,
        cover,
        RIGHT_STAGE_RECT,
        intro_p,
        angle_rad,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_cart_fx_fast(
    canvas: &mut Canvas,
    base_pixels: &[u32],
    theme: &ThemeScheme,
    platform: &PlatformDef,
    title: &str,
    cover: Option<&DecodedImage>,
    cover_pres: CoverPresentation,
    origin_rect: (i32, i32, i32, i32),
    accent: u32,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_muted: u32,
    hairline: u32,
    is_light: bool,
    p: f32,
) {
    let cx = SCREEN_W as i32 / 2;
    let cy = SCREEN_H as i32 / 2;

    // Phase 1 (0..0.30): glide/zoom cartridge from `origin_rect` to center while dimming UI
    let intro = if p < 0.30 {
        ease_out_cubic(p / 0.30)
    } else {
        1.0
    };
    let dim_alpha = (intro * 228.0) as u8;
    canvas.dim_pixels_into(base_pixels, dim_alpha);

    let center_rect = (cx - 196, cy - 224, 392, 412);
    let (mut sx, mut sy, sw, sh) = lerp_rect(origin_rect, center_rect, intro);

    // Phase 2 (0.30..0.82): two-stage linkslot tactile insertion downward into slot
    if p >= 0.30 {
        let ins_t = ((p - 0.30) / 0.52).clamp(0.0, 1.0);
        let drop_px = (cart_insert_curve(ins_t) * 142.0).round() as i32;
        sy += drop_px;
        sx = center_rect.0;
    }

    if cover_pres == CoverPresentation::Raw {
        if let Some(img) = cover {
            canvas.draw_image_fit(img, sx + 16, sy + 14, sw - 32, sh - 28);
        } else {
            render_framed_cover(
                canvas, theme, platform, title, None, 0.0, accent, card_bg, surface, txt_main,
                txt_muted, hairline, 0.0, is_light, sx, sy, sw, sh,
            );
        }
    } else {
        render_framed_cover(
            canvas, theme, platform, title, cover, 0.0, accent, card_bg, surface, txt_main,
            txt_muted, hairline, 0.0, is_light, sx, sy, sw, sh,
        );
    }

    // Cartridge slot housing rises smoothly from bottom during Phase 1 so the cart slides into it
    let slot_y_target = cy + 164;
    let slot_y = lerp_i32(SCREEN_H as i32 + 20, slot_y_target, intro);
    canvas.fill_round_rect(cx - 224, slot_y, 448, 160, 16, 0xFF0A_0D14);
    canvas.stroke_round_rect(cx - 224, slot_y, 448, 160, 16, with_alpha(0x00FF_FFFF, 38));
    // Dark recessed slot mouth + metallic bevel lip
    canvas.fill_rect(cx - 214, slot_y, 428, 7, 0xFF03_0407);
    canvas.fill_rect(cx - 220, slot_y, 440, 1, with_alpha(0x00FF_FFFF, 90));
    canvas.fill_rect(cx - 216, slot_y + 1, 432, 2, with_alpha(accent, 145));

    // Dynamic accent seam gleam pulsing during catch & lock-in
    if (0.30..=0.84).contains(&p) {
        let seam_t = ((p - 0.30) / 0.54).clamp(0.0, 1.0);
        let seam_w = (44.0 + 380.0 * (1.0 - (seam_t * 2.0 - 1.0).abs())) as i32;
        canvas.fill_round_rect(cx - seam_w / 2, slot_y, seam_w, 3, 2, with_alpha(accent, 245));
    }

    // Phase 3 (0.82..1.0): clean fade to black
    if p > 0.82 {
        let fade = ease_in_quad((p - 0.82) / 0.18);
        canvas.fill_rect(
            0,
            0,
            SCREEN_W as i32,
            SCREEN_H as i32,
            with_alpha(0x0000_0000, (fade * 255.0) as u8),
        );
    }
}

const ARCADE_COIN_CATCH_IN: f32 = 0.38;
const ARCADE_COIN_CATCH_OUT: f32 = 0.54;

/// 街机投币两段阻尼下落曲线：快速入槽 -> 槽口微动开关短暂停顿 -> 干脆落币触发。
pub(crate) fn arcade_coin_drop_curve(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < ARCADE_COIN_CATCH_IN {
        let u = t / ARCADE_COIN_CATCH_IN;
        0.44 * ease_out_cubic(u)
    } else if t < ARCADE_COIN_CATCH_OUT {
        let u = (t - ARCADE_COIN_CATCH_IN) / (ARCADE_COIN_CATCH_OUT - ARCADE_COIN_CATCH_IN);
        0.44 + 0.06 * u
    } else {
        let u = (t - ARCADE_COIN_CATCH_OUT) / (1.0 - ARCADE_COIN_CATCH_OUT);
        0.50 + 0.50 * ease_in_quad(u)
    }
}

/// 在 `y < clip_bottom_y` 裁切边界内绘制带金属外圈、内凹纹、浮雕星标与斜向高光的实体街机代币。
#[allow(clippy::too_many_arguments)]
fn draw_clipped_arcade_token(
    canvas: &mut Canvas,
    cx: i32,
    cy: i32,
    rx: i32,
    ry: i32,
    clip_bottom_y: i32,
    glint_phase: f32,
    alpha: u8,
) {
    if rx <= 1 || ry <= 1 || alpha == 0 {
        return;
    }
    let y0 = (cy - ry).max(0);
    let y1 = (cy + ry).min(clip_bottom_y - 1).min(SCREEN_H as i32 - 1);
    if y0 > y1 {
        return;
    }
    let x0 = (cx - rx).max(0);
    let x1 = (cx + rx).min(SCREEN_W as i32 - 1);
    if x0 > x1 {
        return;
    }

    let inv_rx = 1.0 / (rx as f32);
    let inv_ry = 1.0 / (ry as f32);
    let glint_center = -1.1 + glint_phase.clamp(0.0, 1.0) * 2.2;
    let base_a = alpha as f32;

    for y in y0..=y1 {
        let ny = (y - cy) as f32 * inv_ry;
        let ny2 = ny * ny;
        let row = (y as usize) * SCREEN_W;
        for x in x0..=x1 {
            let nx = (x - cx) as f32 * inv_rx;
            let d2 = nx * nx + ny2;
            if d2 > 1.0 {
                continue;
            }
            let edge_aa = if d2 > 0.86 {
                ((1.0 - d2) / 0.14).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let pa = (base_a * edge_aa).round() as u8;
            if pa == 0 {
                continue;
            }

            let base_rgb = if d2 > 0.78 {
                // 外缘压花金边（左上受光、右下压暗）
                if nx + ny < -0.15 {
                    0x00FD_E047
                } else if nx + ny > 0.35 {
                    0x00A1_6207
                } else {
                    0x00D9_9B26
                }
            } else if d2 > 0.64 {
                // 内圈压印凹槽
                0x0092_5B0E
            } else {
                // 币面主体 + 中心十字星浮雕
                let is_emblem = (nx.abs() < 0.14 && ny.abs() < 0.42)
                    || (ny.abs() < 0.14 && nx.abs() < 0.42);
                if is_emblem {
                    0x00FE_F08A
                } else if nx + ny < 0.0 {
                    0x00FB_BF24
                } else {
                    0x00E5_A319
                }
            };

            // 斜向金属高光扫过
            let glint = (nx + ny - glint_center).abs();
            let rgb = if glint < 0.20 && d2 < 0.88 {
                0x00FF_FBEB
            } else {
                base_rgb
            };

            let idx = row + (x as usize);
            canvas.pixels[idx] = blend_pixel(canvas.pixels[idx], with_alpha(rgb, pa));
        }
    }
}

/// 绘制实体拉丝金属街机投币门：左侧 25¢ 透光退币灯、中央竖向投币槽、右侧 CREDIT 数码管计数窗。
#[allow(clippy::too_many_arguments)]
fn draw_arcade_coin_door(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    cx: i32,
    door_y: i32,
    accent: u32,
    door_alpha: u8,
    coin_inserted: bool,
    flash: f32,
) {
    if door_alpha == 0 {
        return;
    }
    let door_w = 368;
    let door_h = 124;
    let door_x = cx - door_w / 2;

    let a_scale = door_alpha as f32 / 255.0;
    let scale_a = |v: u8| ((v as f32) * a_scale).round() as u8;

    // 外壳阴影 + 拉丝深钢底板
    canvas.fill_round_rect(
        door_x + 4,
        door_y + 6,
        door_w,
        door_h,
        16,
        with_alpha(0x0000_0000, scale_a(165)),
    );
    canvas.fill_round_rect(
        door_x,
        door_y,
        door_w,
        door_h,
        14,
        with_alpha(0x0015_1922, scale_a(246)),
    );
    canvas.stroke_round_rect(
        door_x,
        door_y,
        door_w,
        door_h,
        14,
        with_alpha(0x0047_5569, scale_a(210)),
    );
    // 顶部金属高光边线
    canvas.fill_rect(
        door_x + 14,
        door_y + 1,
        door_w - 28,
        2,
        with_alpha(0x0094_A3B8, scale_a(95)),
    );

    // 四角机箱铆钉
    for (rx, ry) in [
        (door_x + 11, door_y + 11),
        (door_x + door_w - 12, door_y + 11),
        (door_x + 11, door_y + door_h - 12),
        (door_x + door_w - 12, door_y + door_h - 12),
    ] {
        canvas.fill_circle(rx, ry, 3, with_alpha(0x0064_748B, scale_a(195)));
    }

    // 左侧：经典透光琥珀红 25¢ 退币灯按钮
    let btn_x = door_x + 22;
    let btn_y = door_y + 22;
    let btn_w = 100;
    let btn_h = 80;
    let btn_base = if coin_inserted { 0x00EA_580C } else { 0x0099_1B1B };
    let btn_core = if coin_inserted { 0x00FB_923C } else { 0x00DC_2626 };
    canvas.fill_round_rect(
        btn_x - 3,
        btn_y - 3,
        btn_w + 6,
        btn_h + 6,
        10,
        with_alpha(0x0009_0B10, scale_a(235)),
    );
    canvas.fill_round_rect(
        btn_x,
        btn_y,
        btn_w,
        btn_h,
        8,
        with_alpha(btn_base, scale_a(235)),
    );
    canvas.fill_round_rect(
        btn_x + 5,
        btn_y + 5,
        btn_w - 10,
        btn_h - 12,
        6,
        with_alpha(btn_core, scale_a((185.0 + flash * 65.0).min(250.0) as u8)),
    );
    // 亚克力顶缘反光条
    canvas.fill_rect(
        btn_x + 10,
        btn_y + 8,
        btn_w - 20,
        4,
        with_alpha(0x00FF_EDD5, scale_a(115)),
    );
    canvas.draw_text_centered(
        btn_x + btn_w / 2,
        btn_y + 18,
        theme.scaled_font(22),
        with_alpha(0x00FF_F7ED, scale_a(250)),
        btn_w - 12,
        "25¢",
    );
    canvas.draw_text_centered(
        btn_x + btn_w / 2,
        btn_y + 49,
        theme.scaled_font(11),
        with_alpha(0x00FE_D7AA, scale_a(220)),
        btn_w - 12,
        "INSERT",
    );

    // 中央：拉丝金属投币口面板 + 竖向深槽
    let plate_w = 72;
    let plate_h = 86;
    let plate_x = cx - plate_w / 2;
    let plate_y = door_y + 19;
    canvas.fill_round_rect(
        plate_x,
        plate_y,
        plate_w,
        plate_h,
        9,
        with_alpha(0x0024_2B38, scale_a(245)),
    );
    canvas.stroke_round_rect(
        plate_x,
        plate_y,
        plate_w,
        plate_h,
        9,
        with_alpha(
            if coin_inserted { accent } else { 0x0064_748B },
            scale_a(if coin_inserted { 230 } else { 170 }),
        ),
    );
    // 竖向投币槽深腔
    let slot_w = 16;
    let slot_h = 58;
    let slot_x = cx - slot_w / 2;
    let slot_y = plate_y + 14;
    canvas.fill_round_rect(
        slot_x - 3,
        slot_y - 3,
        slot_w + 6,
        slot_h + 6,
        6,
        with_alpha(0x000B_0E14, scale_a(240)),
    );
    canvas.fill_round_rect(
        slot_x,
        slot_y,
        slot_w,
        slot_h,
        4,
        with_alpha(0x0002_0305, scale_a(255)),
    );
    // 槽口两侧金属倒角
    canvas.fill_rect(
        slot_x - 2,
        slot_y + 3,
        2,
        slot_h - 6,
        with_alpha(0x0094_A3B8, scale_a(140)),
    );
    if flash > 0.02 {
        canvas.stroke_round_rect(
            slot_x - 4,
            slot_y - 4,
            slot_w + 8,
            slot_h + 8,
            7,
            with_alpha(0x00FB_BF24, scale_a((flash * 240.0) as u8)),
        );
    }

    // 右侧：熏黑玻璃 CREDIT LED 计数窗（00 -> 01 翻转）
    let led_w = 104;
    let led_h = 80;
    let led_x = door_x + door_w - 22 - led_w;
    let led_y = door_y + 22;
    canvas.fill_round_rect(
        led_x,
        led_y,
        led_w,
        led_h,
        8,
        with_alpha(0x0008_0B10, scale_a(248)),
    );
    canvas.stroke_round_rect(
        led_x,
        led_y,
        led_w,
        led_h,
        8,
        with_alpha(
            if coin_inserted { accent } else { 0x0033_4155 },
            scale_a(if coin_inserted { 215 } else { 170 }),
        ),
    );
    let led_label_col = if coin_inserted { 0x00FD_E68A } else { 0x0064_748B };
    let led_num_col = if coin_inserted { 0x00FB_BF24 } else { 0x0047_5569 };
    canvas.draw_text_centered(
        led_x + led_w / 2,
        led_y + 13,
        theme.scaled_font(11),
        with_alpha(led_label_col, scale_a(235)),
        led_w - 10,
        "CREDIT",
    );
    canvas.draw_text_centered(
        led_x + led_w / 2,
        led_y + 34,
        theme.scaled_font(28),
        with_alpha(led_num_col, scale_a(250)),
        led_w - 10,
        if coin_inserted { "01" } else { "00" },
    );
}

#[allow(clippy::too_many_arguments)]
fn render_arcade_fx_fast(
    canvas: &mut Canvas,
    base_pixels: &[u32],
    theme: &ThemeScheme,
    platform: &PlatformDef,
    title: &str,
    cover: Option<&DecodedImage>,
    cover_pres: CoverPresentation,
    origin_rect: (i32, i32, i32, i32),
    accent: u32,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_muted: u32,
    hairline: u32,
    is_light: bool,
    p: f32,
) {
    let cx = SCREEN_W as i32 / 2;
    let cy = SCREEN_H as i32 / 2;

    // Phase 4 (0.80..1.0): 经典 CRT 纵向收束成高亮水平扫描线后收黑
    if p > 0.80 {
        let t = ((p - 0.80) / 0.20).clamp(0.0, 1.0);
        let collapse_h = ((1.0 - ease_out_cubic(t)) * 340.0).max(3.0) as i32;
        let collapse_w = if t < 0.72 {
            580
        } else {
            (580.0 * (1.0 - (t - 0.72) / 0.28)) as i32
        };
        canvas.pixels.fill(0xFF00_0000);
        if collapse_w > 4 {
            canvas.fill_round_rect(
                cx - collapse_w / 2,
                cy - collapse_h / 2,
                collapse_w,
                collapse_h,
                4,
                with_alpha(accent, (220.0 * (1.0 - t)) as u8),
            );
            canvas.fill_rect(
                cx - collapse_w / 2,
                cy - 1,
                collapse_w,
                2,
                with_alpha(0x00FF_FFFF, (248.0 * (1.0 - t)) as u8),
            );
        }
        return;
    }

    // Phase 1 (0.00..0.24): 封面居中上抬 + 投币门滑入
    let intro = if p < 0.24 {
        ease_out_cubic(p / 0.24)
    } else {
        1.0
    };
    canvas.dim_pixels_into(base_pixels, (intro * 228.0) as u8);

    // Phase 2 (0.20..0.58): 实体金铜街机代币落入竖槽
    // Phase 3 (0.58..0.80): 微动开关反冲、确认闪光、CREDIT 01 · 1P START 亮灯
    let coin_inserted = p >= 0.58;
    let post_t = if coin_inserted {
        ((p - 0.58) / 0.22).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let flash = if coin_inserted {
        (1.0 - post_t).powi(2)
    } else {
        0.0
    };
    // 落币瞬间投币门 4px 机械下沉回弹
    let recoil_dy = if coin_inserted {
        ((1.0 - (post_t * 2.8).min(1.0)).powi(2) * 4.5).round() as i32
    } else {
        0
    };

    let center_rect = (cx - 216, cy - 236, 432, 344);
    let (sx, sy, sw, sh) = lerp_rect(origin_rect, center_rect, intro);

    // 落币成功时为封面叠加上框呼吸光环
    if coin_inserted {
        let glow_a = (130.0 + 95.0 * flash) as u8;
        canvas.stroke_round_rect(
            sx - 4,
            sy - 4,
            sw + 8,
            sh + 8,
            16,
            with_alpha(accent, glow_a),
        );
        canvas.stroke_round_rect(
            sx - 9,
            sy - 9,
            sw + 18,
            sh + 18,
            20,
            with_alpha(0x00FB_BF24, (85.0 * flash) as u8),
        );
    }

    if cover_pres == CoverPresentation::Raw {
        if let Some(img) = cover {
            canvas.draw_image_fit(img, sx + 16, sy + 14, sw - 32, sh - 28);
        } else {
            render_framed_cover(
                canvas, theme, platform, title, None, 0.0, accent, card_bg, surface, txt_main,
                txt_muted, hairline, 0.0, is_light, sx, sy, sw, sh,
            );
        }
    } else {
        render_framed_cover(
            canvas, theme, platform, title, cover, 0.0, accent, card_bg, surface, txt_main,
            txt_muted, hairline, 0.0, is_light, sx, sy, sw, sh,
        );
    }

    // 实体投币门定位与滑入
    let door_slide = ((1.0 - intro) * 28.0).round() as i32;
    let door_y = 516 + door_slide + recoil_dy;
    let door_alpha = (intro * 255.0).round() as u8;
    let slot_lip_y = door_y + 33;

    // 投币触发时的琥珀金/主题色放射闪光（置于投币门后方衬托）
    if flash > 0.03 {
        canvas.draw_radial_glow(cx, slot_lip_y + 24, 150, 0x00FB_BF24, 0.36 * flash);
        canvas.draw_radial_glow(cx, slot_lip_y + 24, 96, accent, 0.28 * flash);
    }

    draw_arcade_coin_door(
        canvas,
        theme,
        cx,
        door_y,
        accent,
        door_alpha,
        coin_inserted,
        flash,
    );

    // 绘制下落的实体街机代币（精确裁切在槽口顶缘，真实“吞入”投币槽）
    if (0.18..0.60).contains(&p) {
        let coin_t = ((p - 0.18) / 0.42).clamp(0.0, 1.0);
        let drop = arcade_coin_drop_curve(coin_t);
        let coin_alpha = if coin_t < 0.10 {
            ((coin_t / 0.10) * 255.0).round() as u8
        } else {
            255
        };
        let coin_ry = 26;
        // 随着对齐竖槽，代币透视宽度从 24 收束到 14，模拟立币入槽
        let coin_rx = (24.0 - 10.0 * ease_out_cubic(coin_t)).round() as i32;
        let start_cy = slot_lip_y - 96;
        let end_cy = slot_lip_y + 36;
        let coin_cy = start_cy + ((end_cy - start_cy) as f32 * drop).round() as i32;

        draw_clipped_arcade_token(
            canvas,
            cx,
            coin_cy,
            coin_rx,
            coin_ry,
            slot_lip_y + 6,
            coin_t,
            coin_alpha,
        );
        // 重绘槽口顶缘金属高光唇边，让代币像真正滑入钢槽内部
        canvas.fill_rect(
            cx - 10,
            slot_lip_y + 5,
            20,
            3,
            with_alpha(0x0064_748B, 215),
        );
    }

    // 底部 1P START 霓虹指示条（落币后亮起并轻闪）
    if coin_inserted {
        let blink_on = ((post_t * 3.0).floor() as i32) % 2 == 0;
        let pill_y = 656 + recoil_dy / 2;
        let pill_bg = if blink_on {
            with_alpha(accent, 238)
        } else {
            with_alpha(0x00FB_BF24, 215)
        };
        canvas.fill_round_rect(cx - 134, pill_y, 268, 38, 19, pill_bg);
        canvas.draw_text_centered(
            cx,
            pill_y + 9,
            theme.scaled_font(18),
            0xFF0A_0D12,
            246,
            "CREDIT 01  ·  1P START",
        );
    }
}

/// 计算现代移植平台收藏盒在 `(sx, sy, sw, sh)` 内的真实绘制外框 `(ox, oy, cw, ch, rad)`，
/// 确保启动动效的外圈柔光轮廓紧贴实体盒面（无封面 276:336 竖盒、自适应封面或原图模式均严丝合缝）。
fn port_box_bounds(
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    cover: Option<&DecodedImage>,
    cover_pres: CoverPresentation,
) -> (i32, i32, i32, i32, i32) {
    let cx = sx + sw / 2;
    let cy = sy + sh / 2;
    if cover_pres == CoverPresentation::Raw {
        if let Some(img) = cover {
            let max_w = (sw - 24).max(24);
            let max_h = (sh - 24).max(24);
            let iw = img.width.max(1) as f32;
            let ih = img.height.max(1) as f32;
            let scale = (max_w as f32 / iw).min(max_h as f32 / ih);
            let cw = (iw * scale).round().clamp(24.0, max_w as f32) as i32;
            let ch = (ih * scale).round().clamp(24.0, max_h as f32) as i32;
            return (cx - cw / 2, cy - ch / 2, cw, ch, 10);
        }
    }
    let pad_w = (sw - 8).max(72);
    let pad_h = (sh - 8).max(72);
    if let Some(img) = cover {
        let img_ar = (img.width as f32 / img.height.max(1) as f32).clamp(0.65, 1.78);
        let base_ih = if img_ar < 0.88 {
            312.0f32
        } else if img_ar > 1.25 {
            228.0f32
        } else {
            286.0f32
        };
        let base_iw = (base_ih * img_ar).clamp(204.0, 366.0);
        let base_w = (base_iw + 18.0).round() as i32;
        let base_h = (base_ih + 18.0).round() as i32;
        let sc = (pad_w as f32 / base_w as f32)
            .min(pad_h as f32 / base_h as f32)
            .min(1.26);
        let cw = ((base_w as f32 * sc).round() as i32).clamp(84.min(pad_w), pad_w.max(84));
        let ch = ((base_h as f32 * sc).round() as i32).clamp(84.min(pad_h), pad_h.max(84));
        let rad = (14.0 * sc).round().clamp(8.0, 16.0) as i32;
        (cx - cw / 2, cy - ch / 2, cw, ch, rad)
    } else {
        let sc = (pad_w as f32 / 276.0).min(pad_h as f32 / 336.0).min(1.26);
        let cw = ((276.0 * sc).round() as i32).clamp(84.min(pad_w), pad_w.max(84));
        let ch = ((336.0 * sc).round() as i32).clamp(84.min(pad_h), pad_h.max(84));
        let rad = (16.0 * sc).round().clamp(10.0, 18.0) as i32;
        (cx - cw / 2, cy - ch / 2, cw, ch, rad)
    }
}

/// 现代移植平台（PortMaster / DOS / ScummVM / Flash）专属 60fps 载入动效：
/// 0.0..0.38 居中放大 → 0.38..0.78 贴合盒面双层主题光晕 + 底部「正在启动…」扫光进度条 → 0.78..1.0 轻推放大渐黑进入游戏。
#[allow(clippy::too_many_arguments)]
fn render_port_fx_fast(
    canvas: &mut Canvas,
    base_pixels: &[u32],
    theme: &ThemeScheme,
    platform: &PlatformDef,
    title: &str,
    cover: Option<&DecodedImage>,
    cover_pres: CoverPresentation,
    origin_rect: (i32, i32, i32, i32),
    accent: u32,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_muted: u32,
    hairline: u32,
    is_light: bool,
    p: f32,
) {
    let cx = SCREEN_W as i32 / 2;
    let cy = SCREEN_H as i32 / 2;

    let intro = if p < 0.38 {
        ease_out_cubic(p / 0.38)
    } else {
        1.0
    };
    canvas.dim_pixels_into(base_pixels, (intro * 226.0) as u8);

    let center_rect = (cx - 190, cy - 220, 380, 404);
    let (mut sx, mut sy, mut sw, mut sh) = lerp_rect(origin_rect, center_rect, intro);

    // Phase 3 (0.78..1.0): 轻推放大进入游戏画面
    if p > 0.78 {
        let push = ease_in_quad((p - 0.78) / 0.22);
        let grow_w = (push * 34.0).round() as i32;
        let grow_h = (push * 36.0).round() as i32;
        sx -= grow_w / 2;
        sy -= grow_h / 2;
        sw += grow_w;
        sh += grow_h;
    }

    // 贴合实体收藏盒真实比例的双层柔光外轮廓（居中后平滑浮现）
    if intro > 0.50 {
        let glow_t = ((intro - 0.50) / 0.50).clamp(0.0, 1.0);
        let glow_a = (glow_t * 105.0) as u8;
        let (gx, gy, gw, gh, grad) = port_box_bounds(sx, sy, sw, sh, cover, cover_pres);
        canvas.stroke_round_rect(
            gx - 3,
            gy - 3,
            gw + 6,
            gh + 6,
            grad + 2,
            with_alpha(accent, glow_a),
        );
        canvas.stroke_round_rect(
            gx - 7,
            gy - 7,
            gw + 14,
            gh + 14,
            grad + 5,
            with_alpha(accent, glow_a / 3),
        );
    }

    if cover_pres == CoverPresentation::Raw {
        if let Some(img) = cover {
            canvas.draw_image_fit(img, sx + 12, sy + 12, sw - 24, sh - 24);
        } else {
            render_framed_cover(
                canvas, theme, platform, title, None, 0.0, accent, card_bg, surface, txt_main,
                txt_muted, hairline, 0.0, is_light, sx, sy, sw, sh,
            );
        }
    } else {
        render_framed_cover(
            canvas, theme, platform, title, cover, 0.0, accent, card_bg, surface, txt_main,
            txt_muted, hairline, 0.0, is_light, sx, sy, sw, sh,
        );
    }

    // 底部现代启动状态胶囊 + 动态扫光进度条（告别街机 COIN · START）
    if intro > 0.42 {
        let ui_t = ((intro - 0.42) / 0.58).clamp(0.0, 1.0);
        let pill_a = (ui_t * 224.0) as u8;
        let pill_w = 248;
        let pill_h = 44;
        let pill_x = cx - pill_w / 2;
        let pill_y = center_rect.1 + center_rect.3 + 22;
        canvas.fill_round_rect(pill_x, pill_y, pill_w, pill_h, 22, with_alpha(0x0010_1522, pill_a));
        canvas.stroke_round_rect(pill_x, pill_y, pill_w, pill_h, 22, with_alpha(accent, pill_a));
        let lbl_sz = theme.scaled_font(17);
        canvas.draw_text_centered(
            cx,
            pill_y + 8,
            lbl_sz,
            with_alpha(0x00F4_F6FA, pill_a),
            pill_w - 24,
            "正在启动…",
        );

        // 胶囊底部极细扫光进度条
        let bar_w = pill_w - 44;
        let bar_x = cx - bar_w / 2;
        let bar_y = pill_y + pill_h - 9;
        canvas.fill_round_rect(bar_x, bar_y, bar_w, 3, 1, with_alpha(0x00FF_FFFF, (ui_t * 36.0) as u8));
        let fill_p = ((p - 0.25) / 0.65).clamp(0.08, 1.0);
        let fill_w = ((bar_w as f32) * fill_p).round().max(12.0) as i32;
        canvas.fill_round_rect(bar_x, bar_y, fill_w, 3, 1, with_alpha(accent, pill_a));
    }

    // Phase 3 渐黑收尾
    if p > 0.78 {
        let fade = ease_in_quad((p - 0.78) / 0.22);
        canvas.fill_rect(
            0,
            0,
            SCREEN_W as i32,
            SCREEN_H as i32,
            with_alpha(0x0000_0000, (fade * 255.0) as u8),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_duration_scales_with_speed() {
        assert_eq!(launch_duration_ms(AnimationSpeed::Full), 540);
        assert_eq!(launch_duration_ms(AnimationSpeed::Fast), 260);
        assert_eq!(launch_duration_ms(AnimationSpeed::Off), 0);
    }

    #[test]
    fn cart_insert_curve_is_monotonic_with_catch_plateau() {
        let a = cart_insert_curve(0.0);
        let b = cart_insert_curve(0.42);
        let c = cart_insert_curve(0.62);
        let d = cart_insert_curve(1.0);
        assert!((a - 0.0).abs() < 1e-4);
        assert!((b - 0.46).abs() < 1e-4);
        assert!((c - 0.49).abs() < 1e-4);
        assert!((d - 1.0).abs() < 1e-4);
    }

    #[test]
    fn gallery_center_rect_is_horizontally_centered_and_renders_cleanly() {
        assert_eq!(GALLERY_CENTER_RECT.0 + GALLERY_CENTER_RECT.2 / 2, SCREEN_W as i32 / 2);
        let mut canvas = Canvas::new();
        let base = vec![0xFF10_141C; SCREEN_W * SCREEN_H];
        let theme = ThemeScheme::editorial_dark();
        for media_type in [MediaType::Cart, MediaType::Disc, MediaType::Arcade] {
            let plat = PlatformDef {
                id: "test".into(),
                name: "Test Platform".into(),
                rom_dir: "TEST".into(),
                category: flux_core::PlatformCategory::Handheld,
                media_type,
                theme_color: "#38BDF8".into(),
                led_color: "cyan".into(),
                runner: flux_core::RunnerKind::Retroarch,
                core: "test_libretro.so".into(),
                extensions: vec!["bin".into()],
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
                wayland: false,
                save_rule: None,
                perf_profile: None,
            };
            render_launch_fx_from_rect(
                &mut canvas,
                &base,
                &theme,
                &plat,
                "画廊测试",
                None,
                CoverPresentation::Framed,
                GALLERY_CENTER_RECT,
                0.15,
            );
        }
    }

    #[test]
    fn port_box_bounds_fits_tactile_and_cover_aspects_tightly() {
        let (sx, sy, sw, sh) = (322, 164, 380, 404);
        let (ox, oy, cw, ch, _) =
            port_box_bounds(sx, sy, sw, sh, None, CoverPresentation::Framed);
        assert!(cw < sw - 40, "portrait tactile box ({cw}) should be narrower than stage ({sw})");
        assert!(ch <= sh - 8 && ch >= sh - 20);
        assert!((ox + cw / 2 - (sx + sw / 2)).abs() <= 1);
        assert!((oy + ch / 2 - (sy + sh / 2)).abs() <= 1);

        let wide_cover = DecodedImage {
            width: 320,
            height: 180,
            pixels: vec![0xFF22_C55E; 320 * 180],
            is_opaque: true,
        };
        let (_, _, wcw, wch, _) =
            port_box_bounds(sx, sy, sw, sh, Some(&wide_cover), CoverPresentation::Framed);
        assert!(wcw > wch, "landscape cover box ({wcw}x{wch}) should stay landscape");
        assert!(wcw <= sw - 8);

        let (_, _, rcw, rch, _) =
            port_box_bounds(sx, sy, sw, sh, Some(&wide_cover), CoverPresentation::Raw);
        assert!(rcw > rch && rcw <= sw - 24 && rch <= sh - 24);
    }

    #[test]
    fn ports_launch_fx_renders_cleanly_across_full_progress() {
        let mut canvas = Canvas::new();
        let base = vec![0xFF10_141C; SCREEN_W * SCREEN_H];
        let theme = ThemeScheme::editorial_dark();
        let ports = PlatformDef {
            id: "ports".into(),
            name: "PortMaster".into(),
            rom_dir: "PORTS".into(),
            category: flux_core::PlatformCategory::Ports,
            media_type: MediaType::Arcade,
            theme_color: "#22C55E".into(),
            led_color: "green".into(),
            runner: flux_core::RunnerKind::EmmcBridge,
            core: "start_portmaster.sh".into(),
            extensions: vec!["sh".into()],
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            wayland: false,
            save_rule: None,
            perf_profile: None,
        };
        for p in [0.0, 0.20, 0.45, 0.65, 0.85, 1.0] {
            canvas.pixels.fill(0xFF00_0000);
            render_launch_fx_from_rect(
                &mut canvas,
                &base,
                &theme,
                &ports,
                "星露谷物语",
                None,
                CoverPresentation::Framed,
                RIGHT_STAGE_RECT,
                p,
            );
            if p == 1.0 {
                assert!(
                    canvas.pixels.iter().all(|&px| px == 0xFF00_0000),
                    "ports launch fx should fade cleanly to black at p=1.0"
                );
            }
        }
    }

    #[test]
    fn launch_fx_renders_cleanly_at_bounds_for_all_media_types() {
        let mut canvas = Canvas::new();
        let theme = ThemeScheme::editorial_dark();
        for media_type in [MediaType::Cart, MediaType::Disc, MediaType::Arcade] {
            let plat = PlatformDef {
                id: "test".into(),
                name: "Test Platform".into(),
                rom_dir: "TEST".into(),
                category: flux_core::PlatformCategory::Handheld,
                media_type,
                theme_color: "#38BDF8".into(),
                led_color: "cyan".into(),
                runner: flux_core::RunnerKind::Retroarch,
                core: "test_libretro.so".into(),
                extensions: vec!["bin".into()],
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
                wayland: false,
                save_rule: None,
                perf_profile: None,
            };
            for p in [-0.2, 0.0, 0.55, 1.0, 1.5] {
                render_launch_fx(&mut canvas, &theme, &plat, "测试游戏", None, p);
            }
        }
    }

    #[test]
    fn loading_status_pill_fades_in_only_after_450ms_and_keepalive_renders() {
        assert_eq!(loading_status_alpha(0), 0);
        assert_eq!(loading_status_alpha(LOADING_STATUS_DELAY_MS), 0);
        assert!(loading_status_alpha(LOADING_STATUS_DELAY_MS + 160) > 0);
        assert_eq!(loading_status_alpha(1200), 224);
        assert_eq!(loading_status_text(MediaType::Arcade), "正在读取并解密街机 ROM…");
        assert_eq!(loading_status_text(MediaType::Disc), "正在载入光盘镜像…");
        assert_eq!(loading_status_text(MediaType::Cart), "正在载入游戏…");

        let mut canvas_short = Canvas::new();
        let mut canvas_long = Canvas::new();
        let base = vec![0xFF10_141C; SCREEN_W * SCREEN_H];
        let theme = ThemeScheme::editorial_dark();
        for media_type in [MediaType::Cart, MediaType::Disc, MediaType::Arcade] {
            let plat = PlatformDef {
                id: "test".into(),
                name: "Test".into(),
                rom_dir: "TEST".into(),
                category: flux_core::PlatformCategory::Arcade,
                media_type,
                theme_color: "#38BDF8".into(),
                led_color: "cyan".into(),
                runner: flux_core::RunnerKind::Retroarch,
                core: "test_libretro.so".into(),
                extensions: vec!["zip".into()],
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
                wayland: false,
                save_rule: None,
                perf_profile: None,
            };
            render_load_keepalive_frame_from_rect(
                &mut canvas_short,
                &base,
                &theme,
                &plat,
                "合金弹头 3",
                None,
                CoverPresentation::Framed,
                RIGHT_STAGE_RECT,
                std::f32::consts::PI,
                200,
            );
            render_load_keepalive_frame_from_rect(
                &mut canvas_long,
                &base,
                &theme,
                &plat,
                "合金弹头 3",
                None,
                CoverPresentation::Framed,
                RIGHT_STAGE_RECT,
                std::f32::consts::PI,
                1200,
            );
            assert_ne!(
                canvas_short.pixels, canvas_long.pixels,
                "{media_type:?} keep-alive frame should display status pill after 450ms"
            );
        }
    }

    #[test]
    fn arcade_coin_drop_curve_is_monotonic_with_slot_catch() {
        let mut prev = -1.0_f32;
        for step in 0..=40 {
            let t = step as f32 / 40.0;
            let y = arcade_coin_drop_curve(t);
            assert!(
                y >= prev - 1e-6 && (0.0..=1.0).contains(&y),
                "drop curve out of bounds or non-monotonic at t={t}: {y} < {prev}"
            );
            prev = y;
        }
        assert!((arcade_coin_drop_curve(0.0) - 0.0).abs() < 1e-4);
        assert!((arcade_coin_drop_curve(ARCADE_COIN_CATCH_IN) - 0.44).abs() < 1e-4);
        assert!((arcade_coin_drop_curve(ARCADE_COIN_CATCH_OUT) - 0.50).abs() < 1e-4);
        assert!((arcade_coin_drop_curve(1.0) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn arcade_coin_launch_fx_renders_all_phases_and_themes_cleanly() {
        let base = vec![0xFF10_141C; SCREEN_W * SCREEN_H];
        let plat = PlatformDef {
            id: "fbneo".into(),
            name: "Arcade".into(),
            rom_dir: "FBNEO".into(),
            category: flux_core::PlatformCategory::Arcade,
            media_type: MediaType::Arcade,
            theme_color: "#F59E0B".into(),
            led_color: "amber".into(),
            runner: flux_core::RunnerKind::Retroarch,
            core: "fbneo_libretro.so".into(),
            extensions: vec!["zip".into()],
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            wayland: false,
            save_rule: None,
            perf_profile: None,
        };

        for theme in [ThemeScheme::editorial_dark(), ThemeScheme::editorial_paper()] {
            for pres in [CoverPresentation::Framed, CoverPresentation::Raw] {
                let mut prev_pixels = None;
                for p in [0.05, 0.30, 0.48, 0.65, 0.88, 1.0] {
                    let mut canvas = Canvas::new();
                    render_launch_fx_from_rect(
                        &mut canvas,
                        &base,
                        &theme,
                        &plat,
                        "合金弹头 3",
                        None,
                        pres,
                        RIGHT_STAGE_RECT,
                        p,
                    );
                    if let Some(prev) = prev_pixels.take() {
                        assert_ne!(
                            canvas.pixels, prev,
                            "arcade launch fx frame should evolve across phase p={p}"
                        );
                    }
                    prev_pixels = Some(canvas.pixels);
                }
            }
        }
    }
}
