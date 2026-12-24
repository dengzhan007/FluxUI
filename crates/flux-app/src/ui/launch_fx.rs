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
use crate::canvas::{Canvas, DecodedImage, SCREEN_H, SCREEN_W, parse_hex_color, with_alpha};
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

    // Phase 3 (0.76..1.0): CRT vertical collapse to horizontal bright line then black
    if p > 0.76 {
        let t = ((p - 0.76) / 0.24).clamp(0.0, 1.0);
        let collapse_h = ((1.0 - ease_out_cubic(t)) * 320.0).max(3.0) as i32;
        let collapse_w = if t < 0.7 {
            540
        } else {
            (540.0 * (1.0 - (t - 0.7) / 0.3)) as i32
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
                with_alpha(0x00FF_FFFF, (245.0 * (1.0 - t)) as u8),
            );
        }
        return;
    }

    let intro = if p < 0.30 {
        ease_out_cubic(p / 0.30)
    } else {
        1.0
    };
    canvas.dim_pixels_into(base_pixels, (intro * 228.0) as u8);

    let center_rect = (cx - 224, cy - 196, 448, 362);
    let (sx, sy, sw, sh) = lerp_rect(origin_rect, center_rect, intro);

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

    // Two gentle geometric COIN · START pulses once centered
    if intro > 0.55 {
        let pulse_on = if p < 0.32 {
            true
        } else {
            let phase = ((p - 0.32) / 0.44) * 4.0;
            (phase.floor() as i32) % 2 == 0
        };
        let pill_col = if pulse_on {
            with_alpha(accent, 235)
        } else {
            with_alpha(txt_muted, 85)
        };
        let pill_txt = if pulse_on { 0xFF0A_0D12 } else { txt_muted };
        let py = center_rect.1 + center_rect.3 + 22;
        canvas.fill_round_rect(cx - 126, py, 252, 42, 21, pill_col);
        canvas.draw_text_centered(
            cx,
            py + 10,
            theme.scaled_font(19),
            pill_txt,
            230,
            "COIN  ·  START",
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
}
