//! Three parametric launch animations (`cart`, `disc`, `arcade`) ~550ms total.
//! Shared identically between live playback and headless `--dump-frame` snapshots.

use super::silhouettes::render_tactile_media;
use crate::canvas::{Canvas, DecodedImage, SCREEN_H, SCREEN_W, parse_hex_color, with_alpha};
use flux_core::{MediaType, PlatformDef};
use flux_mod::{AnimationSpeed, ThemeScheme, ThemeVariant};

pub fn launch_duration_ms(speed: AnimationSpeed) -> u64 {
    match speed {
        AnimationSpeed::Full => 550,
        AnimationSpeed::Fast => 260,
        AnimationSpeed::Off => 0,
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn ease_in_quad(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t
}

fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let c1 = 1.70158;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

/// Render a single frame of the launch transition at normalized progress `p` in `0.0..=1.0`.
pub fn render_launch_fx(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    platform: &PlatformDef,
    game_title: &str,
    cover: Option<&DecodedImage>,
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

    match platform.media_type {
        MediaType::Cart => render_cart_fx(
            canvas, theme, platform, game_title, cover, accent, card_bg, surface, txt_main,
            txt_muted, hairline, is_light, p,
        ),
        MediaType::Disc => render_disc_fx(
            canvas, theme, platform, game_title, cover, accent, card_bg, surface, txt_main,
            txt_muted, hairline, is_light, p,
        ),
        MediaType::Arcade => render_arcade_fx(
            canvas, theme, platform, game_title, accent, card_bg, surface, txt_main, txt_muted,
            hairline, p,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_cart_fx(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    platform: &PlatformDef,
    title: &str,
    cover: Option<&DecodedImage>,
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

    // Phase 1 (0..0.33): dim background & gather radial accent glow
    let dim_alpha = if p < 0.33 {
        (ease_out_cubic(p / 0.33) * 236.0) as u8
    } else {
        236
    };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, with_alpha(0x0006_080D, dim_alpha));
    let glow_r = if p < 0.33 {
        (220.0 + 180.0 * ease_out_cubic(p / 0.33)) as i32
    } else {
        400
    };
    canvas.draw_radial_glow(cx, cy + 20, glow_r, accent, 0.32);

    // Phase 2 (0.33..0.76): downward slot-insertion with eased bounce + slot seam gleam
    let insert_y = if p < 0.33 {
        let t = ease_out_cubic(p / 0.33);
        (-28.0 * (1.0 - t)) as i32
    } else if p < 0.76 {
        let t = (p - 0.33) / 0.43;
        (ease_out_back(t) * 92.0) as i32
    } else {
        92
    };

    let stage_w = 340;
    let stage_h = 370;
    let stage_x = cx - stage_w / 2;
    let stage_y = cy - stage_h / 2 - 20 + insert_y;
    let shadow_str = if p < 0.33 { 0.55 } else { 0.25 };

    if let Some(img) = cover {
        canvas.draw_drop_shadow(stage_x + 20, stage_y + 16, stage_w - 40, stage_h - 32, 12, shadow_str);
        canvas.draw_image_fit(img, stage_x + 20, stage_y + 16, stage_w - 40, stage_h - 32);
    } else {
        render_tactile_media(
            canvas,
            theme,
            platform,
            title,
            accent,
            card_bg,
            surface,
            txt_main,
            txt_muted,
            hairline,
            shadow_str,
            is_light,
            stage_x,
            stage_y,
            stage_w,
            stage_h,
        );
    }

    // Cartridge slot housing with metallic bevel lip so the lower edge of the cart disappears into the slot
    let slot_y = cy + 168;
    canvas.fill_round_rect(cx - 216, slot_y, 432, 124, 14, 0xFF0B_0E15);
    canvas.stroke_round_rect(cx - 216, slot_y, 432, 124, 14, with_alpha(0x00FF_FFFF, 36));
    canvas.fill_rect(cx - 208, slot_y, 416, 6, 0xFF04_0508);
    canvas.fill_rect(cx - 214, slot_y, 428, 1, with_alpha(0x00FF_FFFF, 85));
    canvas.fill_rect(cx - 210, slot_y + 1, 420, 2, with_alpha(accent, 150));
    if (0.33..=0.78).contains(&p) {
        let seam_t = ((p - 0.33) / 0.45).clamp(0.0, 1.0);
        let seam_w = (40.0 + 360.0 * (1.0 - (seam_t * 2.0 - 1.0).abs())) as i32;
        canvas.fill_round_rect(cx - seam_w / 2, slot_y, seam_w, 3, 2, with_alpha(accent, 240));
    }

    // Phase 3 (0.76..1.0): clean fade to black
    if p > 0.76 {
        let fade = ease_in_quad((p - 0.76) / 0.24);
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
fn render_disc_fx(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    platform: &PlatformDef,
    title: &str,
    cover: Option<&DecodedImage>,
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

    let dim_alpha = if p < 0.33 {
        (ease_out_cubic(p / 0.33) * 232.0) as u8
    } else {
        232
    };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, with_alpha(0x0006_080D, dim_alpha));

    // Expanding soft radial halo during spin-up (0.33..0.76)
    let halo_r = if p < 0.33 {
        240
    } else {
        240 + (ease_out_cubic((p - 0.33) / 0.43) * 240.0) as i32
    };
    canvas.draw_radial_glow(cx, cy, halo_r, accent, 0.36);

    if let Some(img) = cover {
        canvas.draw_drop_shadow(cx - 170, cy - 170, 340, 340, 20, 0.45);
        canvas.draw_image_fit(img, cx - 170, cy - 170, 340, 340);
    } else {
        render_tactile_media(
            canvas,
            theme,
            platform,
            title,
            accent,
            card_bg,
            surface,
            txt_main,
            txt_muted,
            hairline,
            0.45,
            is_light,
            cx - 190,
            cy - 190,
            380,
            380,
        );
    }

    // Subtle inner label ring separating printed label area from outer data track
    canvas.stroke_circle(cx, cy, 146, with_alpha(accent, 75));
    // Outer translucent data-track band
    canvas.stroke_circle(cx, cy, 174, with_alpha(accent, 130));
    canvas.stroke_circle(cx, cy, 184, with_alpha(accent, 55));

    // Specular sweep / accelerating spin markers strictly on outer track band (r = 179)
    let angle = if p < 0.33 {
        (p / 0.33) * 0.9
    } else {
        0.9 + ease_in_quad((p - 0.33) / 0.67) * 14.0
    };
    for k in 0..3 {
        let base_a = angle + (k as f32) * 2.094;
        for (trail, rad, alpha) in [(0.0f32, 4, 235u8), (0.09, 3, 150), (0.18, 2, 85)] {
            let a = base_a - trail;
            let rx = cx + (a.cos() * 179.0) as i32;
            let ry = cy + (a.sin() * 179.0) as i32;
            canvas.fill_circle(rx, ry, rad + 3, with_alpha(accent, alpha / 2));
            canvas.fill_circle(rx, ry, rad, with_alpha(0x00FF_FFFF, alpha));
        }
    }

    if p > 0.76 {
        let fade = ease_in_quad((p - 0.76) / 0.24);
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
fn render_arcade_fx(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    platform: &PlatformDef,
    title: &str,
    accent: u32,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_muted: u32,
    hairline: u32,
    p: f32,
) {
    let cx = SCREEN_W as i32 / 2;
    let cy = SCREEN_H as i32 / 2;

    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, 0xEB06_080D);

    // Subtle CRT horizontal scanlines
    for y in (0..SCREEN_H as i32).step_by(6) {
        canvas.fill_rect(0, y, SCREEN_W as i32, 2, with_alpha(0x0000_0000, 75));
    }

    // Phase 3 (0.73..1.0): CRT vertical collapse to horizontal bright line then black
    if p > 0.73 {
        let t = ((p - 0.73) / 0.27).clamp(0.0, 1.0);
        let collapse_h = ((1.0 - ease_out_cubic(t)) * 320.0).max(3.0) as i32;
        let collapse_w = if t < 0.7 {
            540
        } else {
            (540.0 * (1.0 - (t - 0.7) / 0.3)) as i32
        };
        canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, 0xFF00_0000);
        if collapse_w > 4 {
            canvas.draw_radial_glow(cx, cy, 180, accent, 0.28 * (1.0 - t));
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
                with_alpha(0x00FF_FFFF, (240.0 * (1.0 - t)) as u8),
            );
        }
        return;
    }

    // Phase 1 & 2: CRT marquee frame + restrained 2-pulse "COIN / START"
    let fw = 520;
    let fh = 290;
    let fx = cx - fw / 2;
    let fy = cy - fh / 2;
    canvas.draw_radial_glow(cx, cy, 340, accent, 0.24);
    canvas.draw_drop_shadow(fx, fy, fw, fh, 18, 0.55);
    canvas.fill_round_rect(fx, fy, fw, fh, 18, card_bg);
    canvas.stroke_round_rect(fx, fy, fw, fh, 18, with_alpha(accent, 190));

    canvas.fill_round_rect(fx + 24, fy + 22, fw - 48, 36, 8, with_alpha(accent, 210));
    canvas.draw_text_centered(
        cx,
        fy + 29,
        theme.scaled_font(19),
        0xFF0A_0D12,
        fw - 64,
        &platform.name,
    );

    canvas.fill_round_rect(fx + 24, fy + 74, fw - 48, 130, 12, surface);
    canvas.stroke_round_rect(fx + 24, fy + 74, fw - 48, 130, 12, hairline);
    canvas.draw_text_centered(
        cx,
        fy + 122,
        theme.scaled_font(29),
        txt_main,
        fw - 64,
        title,
    );

    // Two gentle geometric pulses between p = 0.29 and 0.73
    let pulse_on = if p < 0.29 {
        true
    } else {
        let phase = ((p - 0.29) / 0.44) * 4.0;
        (phase.floor() as i32) % 2 == 0
    };
    let pill_col = if pulse_on {
        with_alpha(accent, 235)
    } else {
        with_alpha(txt_muted, 80)
    };
    let pill_txt = if pulse_on { 0xFF0A_0D12 } else { txt_muted };
    canvas.fill_round_rect(cx - 120, fy + 222, 240, 42, 21, pill_col);
    canvas.draw_text_centered(cx, fy + 232, theme.scaled_font(19), pill_txt, 220, "COIN  ·  START");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_duration_scales_with_speed() {
        assert_eq!(launch_duration_ms(AnimationSpeed::Full), 550);
        assert_eq!(launch_duration_ms(AnimationSpeed::Fast), 260);
        assert_eq!(launch_duration_ms(AnimationSpeed::Off), 0);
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
}
