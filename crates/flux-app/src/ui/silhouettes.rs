//! Procedural linkSlot-inspired tactile media silhouettes (cart / disc / arcade).

use crate::canvas::{Canvas, with_alpha};
use flux_core::{MediaType, PlatformDef};
use flux_mod::ThemeScheme;

#[allow(clippy::too_many_arguments)]
pub fn render_tactile_media(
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
    shadow_strength: f32,
    is_light: bool,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    let cx = x + w / 2;
    let cy = y + h / 2;

    match platform.media_type {
        MediaType::Cart => {
            let cw = 276;
            let ch = 336;
            let ox = cx - cw / 2;
            let oy = cy - ch / 2;
            canvas.draw_drop_shadow(ox, oy, cw, ch, 18, shadow_strength);
            canvas.fill_round_rect(ox, oy, cw, ch, 18, card_bg);
            canvas.stroke_round_rect(ox, oy, cw, ch, 18, hairline);

            // Molded top grip ridges (linkSlot tactile cue)
            for i in 0..3 {
                canvas.fill_round_rect(
                    ox + 26,
                    oy + 16 + i * 9,
                    cw - 52,
                    3,
                    1,
                    with_alpha(txt_muted, 55),
                );
            }
            // Recessed artwork label
            let lx = ox + 22;
            let ly = oy + 52;
            let lw = cw - 44;
            let lh = 204;
            canvas.fill_round_rect(lx, ly, lw, lh, 12, surface);
            canvas.fill_round_rect(lx, ly, lw, 6, 3, accent);
            canvas.stroke_round_rect(lx, ly, lw, lh, 12, hairline);
            canvas.draw_text_centered_wrapped(
                cx,
                ly + 50,
                theme.scaled_font(23),
                8,
                txt_main,
                lw - 32,
                2,
                title,
            );
            canvas.draw_text_centered(
                cx,
                ly + 136,
                theme.scaled_font(17),
                txt_muted,
                lw - 32,
                &platform.name,
            );

            // Bottom subtle alignment notch
            canvas.fill_round_rect(cx - 26, oy + ch - 26, 52, 8, 4, with_alpha(accent, 170));
        }
        MediaType::Disc => {
            let r = 166;
            canvas.draw_drop_shadow(cx - r, cy - r, r * 2, r * 2, r, shadow_strength);
            canvas.fill_circle(cx, cy, r, card_bg);
            canvas.stroke_circle(cx, cy, r, hairline);
            canvas.stroke_circle(cx, cy, r - 8, with_alpha(accent, 140));
            canvas.fill_circle(cx, cy, 48, surface);
            canvas.stroke_circle(cx, cy, 48, hairline);
            canvas.fill_circle(
                cx,
                cy,
                22,
                if is_light { 0xFFE6_E1D6 } else { 0xFF0A_0C11 },
            );
            canvas.stroke_circle(cx, cy, 22, hairline);

            canvas.draw_text_centered(cx, cy - 110, theme.scaled_font(20), accent, 224, &platform.name);
            canvas.draw_text_centered(cx, cy + 78, theme.scaled_font(23), txt_main, 236, title);
        }
        MediaType::Arcade => {
            let cw = 368;
            let ch = 286;
            let ox = cx - cw / 2;
            let oy = cy - ch / 2;
            canvas.draw_drop_shadow(ox, oy, cw, ch, 18, shadow_strength);
            canvas.fill_round_rect(ox, oy, cw, ch, 18, card_bg);
            canvas.stroke_round_rect(ox, oy, cw, ch, 18, hairline);

            // Top marquee stripe
            canvas.fill_round_rect(ox + 20, oy + 18, cw - 40, 30, 8, with_alpha(accent, 210));
            canvas.draw_text_centered(
                cx,
                oy + 23,
                theme.scaled_font(17),
                0xFF0A_0D12,
                cw - 60,
                &platform.name,
            );

            // Recessed CRT screen frame
            let sx = ox + 24;
            let sy = oy + 62;
            let sw = cw - 48;
            let sh = 194;
            canvas.fill_round_rect(sx, sy, sw, sh, 12, surface);
            canvas.stroke_round_rect(sx, sy, sw, sh, 12, hairline);
            canvas.draw_text_centered_wrapped(
                cx,
                sy + 68,
                theme.scaled_font(25),
                8,
                txt_main,
                sw - 32,
                2,
                title,
            );
        }
    }
}
