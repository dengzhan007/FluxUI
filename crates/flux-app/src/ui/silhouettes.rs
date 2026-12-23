//! Procedural tactile media silhouettes (cart / disc / arcade), framed cover mapping,
//! and platform grid mini-badges.
//!
//! Supports Mod theme customization via `ThemeScheme`:
//! - `silhouette_style`: `tactile` | `minimal` | `retro_neon` | `paper_print`
//! - `silhouette_shell_color` / `silhouette_label_color` / `silhouette_accent_color`
//! - `[silhouette_palette]` per-platform accent overrides (`gba = "#..."`, etc.)
//!
//! All silhouettes scale proportionally to fit cleanly inside any `(x, y, w, h)` stage box
//! (main showcase, Game Detail modal, and launch FX).

use crate::canvas::{Canvas, DecodedImage, parse_hex_color, with_alpha};
use flux_core::{MediaType, PlatformDef};
use flux_mod::{SilhouetteStyle, ThemeScheme};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CartProfile {
    /// Wide compact handheld cartridge (GBA / WonderSwan / Neo Geo Pocket / Lynx / Game Gear).
    WideHandheld,
    /// Classic vertical handheld cartridge with top-right thumb notch (GB / GBC / VB / PICO-8).
    ClassicHandheld,
    /// Classic home console cartridge with side molding rails (FC / SFC / MD / N64 / PCE / Atari).
    ConsoleCart,
}

fn cart_profile(platform_id: &str) -> CartProfile {
    match platform_id.trim().to_ascii_lowercase().as_str() {
        "gba" | "ws" | "wsc" | "ngp" | "ngpc" | "gg" | "lynx" | "pokemini" => {
            CartProfile::WideHandheld
        }
        "gb" | "gbc" | "vb" | "pico8" | "tic80" | "nds" | "3ds" => CartProfile::ClassicHandheld,
        _ => CartProfile::ConsoleCart,
    }
}

#[inline]
fn lerp_channel(a: u32, b: u32, t: u32) -> u32 {
    (a * (255 - t) + b * t) / 255
}

/// Linearly blend two opaque ARGB8888 colors (`t = 0` -> `a`, `t = 255` -> `b`).
fn lerp_color(a: u32, b: u32, t: u8) -> u32 {
    let t = t as u32;
    let r = lerp_channel((a >> 16) & 0xFF, (b >> 16) & 0xFF, t);
    let g = lerp_channel((a >> 8) & 0xFF, (b >> 8) & 0xFF, t);
    let bl = lerp_channel(a & 0xFF, b & 0xFF, t);
    0xFF00_0000 | (r << 16) | (g << 8) | bl
}

/// Pick dark or light text color for crisp legibility on top of `bg`.
fn contrast_text(bg: u32) -> u32 {
    let r = (bg >> 16) & 0xFF;
    let g = (bg >> 8) & 0xFF;
    let b = bg & 0xFF;
    let lum = (r * 299 + g * 587 + b * 114) / 1000;
    if lum < 155 { 0xFFF8_FAFC } else { 0xFF0A_0D12 }
}

fn media_type_label(mt: MediaType) -> &'static str {
    match mt {
        MediaType::Cart => "CARTRIDGE",
        MediaType::Disc => "OPTICAL DISC",
        MediaType::Arcade => "ARCADE CABINET",
    }
}

/// Render a game cover mapped directly onto a cartridge label, rotating optical disc,
/// or arcade cabinet CRT screen. Falls back to the themed procedural silhouette when
/// `cover` is `None`.
#[allow(clippy::too_many_arguments)]
pub fn render_framed_cover(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    platform: &PlatformDef,
    title: &str,
    cover: Option<&DecodedImage>,
    disc_angle_rad: f32,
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
    if w <= 24 || h <= 24 {
        return;
    }
    let Some(img) = cover else {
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
            shadow_strength,
            is_light,
            x,
            y,
            w,
            h,
        );
        return;
    };

    let eff_accent = parse_hex_color(
        theme.resolve_silhouette_accent(&platform.id, &platform.theme_color),
        accent,
    );
    let eff_shell = theme
        .silhouette_shell_color
        .as_deref()
        .map(|s| parse_hex_color(s, card_bg))
        .unwrap_or(card_bg);
    let eff_label = theme
        .silhouette_label_color
        .as_deref()
        .map(|s| parse_hex_color(s, surface))
        .unwrap_or(surface);

    let cx = x + w / 2;
    let cy = y + h / 2;
    let pad_w = (w - 16).max(80);
    let pad_h = (h - 14).max(80);
    let plat_code = platform.id.to_uppercase();
    let badge_fg = contrast_text(eff_accent);

    match platform.media_type {
        MediaType::Cart => {
            let img_ar = (img.width as f32 / img.height.max(1) as f32).clamp(0.65, 1.60);
            let profile = cart_profile(&platform.id);
            // 自适应贴纸槽尺寸：以基准面积为锚点，使竖版(2:3)、方版(1:1)、横版(3:2)天马G盒封均完整铺满贴纸槽
            let base_lh = if img_ar < 0.88 {
                268.0f32
            } else if img_ar > 1.22 {
                214.0f32
            } else {
                254.0f32
            };
            let base_lw = (base_lh * img_ar).clamp(182.0, 316.0);
            let base_w = (base_lw + 40.0).round() as i32;
            let base_h = (base_lh + 80.0).round() as i32;
            let sc = (pad_w as f32 / base_w as f32)
                .min(pad_h as f32 / base_h as f32)
                .min(1.18);
            let cw = ((base_w as f32 * sc).round() as i32).max(120);
            let ch = ((base_h as f32 * sc).round() as i32).max(120);
            let ox = cx - cw / 2;
            let oy = cy - ch / 2;
            let rad = (18.0 * sc).round().clamp(10.0, 22.0) as i32;

            let shell = lerp_color(eff_shell, eff_accent, if is_light { 16 } else { 22 });
            let shell_hi = lerp_color(shell, 0xFFFF_FFFF, if is_light { 55 } else { 30 });
            let shell_lo = lerp_color(shell, 0xFF00_0000, if is_light { 24 } else { 44 });

            if shadow_strength > 0.01 {
                canvas.draw_drop_shadow(ox, oy, cw, ch, rad, shadow_strength);
            }
            canvas.fill_round_rect(ox, oy, cw, ch, rad, shell);
            canvas.fill_round_rect(ox + 3, oy + 2, cw - 6, 4, 2, with_alpha(shell_hi, 155));
            canvas.fill_round_rect(ox + 4, oy + ch - 8, cw - 8, 6, 3, with_alpha(shell_lo, 175));
            canvas.stroke_round_rect(ox, oy, cw, ch, rad, hairline);

            // Molded profile hardware cues (grip rails / GB corner notch / GBA finger lip)
            match profile {
                CartProfile::ConsoleCart => {
                    let rail_w = (12.0 * sc).round().max(6.0) as i32;
                    let rail_col = with_alpha(shell_lo, 150);
                    for i in 0..4 {
                        let ry = oy + (56.0 * sc) as i32 + i * (16.0 * sc).max(8.0) as i32;
                        canvas.fill_round_rect(ox + 5, ry, rail_w, 4, 2, rail_col);
                        canvas.fill_round_rect(ox + cw - 5 - rail_w, ry, rail_w, 4, 2, rail_col);
                    }
                }
                CartProfile::ClassicHandheld => {
                    let nw = (32.0 * sc).round().max(18.0) as i32;
                    let nh = (24.0 * sc).round().max(14.0) as i32;
                    canvas.fill_round_rect(
                        ox + cw - nw - 6,
                        oy + 6,
                        nw,
                        nh,
                        4,
                        with_alpha(shell_lo, 165),
                    );
                }
                CartProfile::WideHandheld => {
                    let lip_w = (cw as f32 * 0.42) as i32;
                    canvas.fill_round_rect(
                        cx - lip_w / 2,
                        oy + 7,
                        lip_w,
                        (10.0 * sc).round().max(5.0) as i32,
                        5,
                        with_alpha(shell_hi, 125),
                    );
                }
            }

            // Molded top grip ridges
            let ridge_x = ox + (28.0 * sc) as i32;
            let ridge_w = cw - (56.0 * sc) as i32
                - if profile == CartProfile::ClassicHandheld {
                    (34.0 * sc) as i32
                } else {
                    0
                };
            let ridge_top = oy
                + if profile == CartProfile::WideHandheld {
                    (22.0 * sc) as i32
                } else {
                    (14.0 * sc) as i32
                };
            for i in 0..3 {
                canvas.fill_round_rect(
                    ridge_x,
                    ridge_top + i * (8.0 * sc).max(5.0) as i32,
                    ridge_w.max(30),
                    3,
                    1,
                    with_alpha(txt_muted, 65),
                );
            }

            // Recessed artwork label pocket (linkslot-inspired inner shadow lip + cover art)
            let lx = ox + (20.0 * sc) as i32;
            let ly = oy + (44.0 * sc) as i32;
            let lw = cw - (40.0 * sc) as i32;
            let lh = ch - (80.0 * sc) as i32;
            let lrad = (11.0 * sc).round().clamp(7.0, 14.0) as i32;

            // Outer recessed pocket bevel
            canvas.fill_round_rect(
                lx - 2,
                ly - 2,
                lw + 4,
                lh + 4,
                lrad + 2,
                with_alpha(shell_lo, 210),
            );
            canvas.draw_image_round_cover(img, lx, ly, lw, lh, lrad);
            // Subtle top inner shadow + hairline rim so cover looks physically inset
            canvas.fill_rect(lx + lrad, ly, (lw - lrad * 2).max(1), 2, with_alpha(0x0000_0000, 95));
            canvas.stroke_round_rect(lx, ly, lw, lh, lrad, with_alpha(0x00FF_FFFF, 46));

            // Compact top-left platform code tag pill on label
            let code_sz = theme.scaled_font(((14.0 * sc).round() as u16).max(11));
            let pill_w = (canvas.measure_text(code_sz, &plat_code) + 20).min(lw - 16);
            let pill_h = (22.0 * sc).round().max(18.0) as i32;
            canvas.fill_round_rect(lx + 8, ly + 8, pill_w, pill_h, pill_h / 2, with_alpha(0x0009_0C14, 195));
            canvas.stroke_round_rect(lx + 8, ly + 8, pill_w, pill_h, pill_h / 2, with_alpha(eff_accent, 180));
            canvas.draw_text_centered(
                lx + 8 + pill_w / 2,
                ly + 8 + (pill_h - code_sz as i32) / 2,
                code_sz,
                0xFFF8_FAFC,
                pill_w - 8,
                &plat_code,
            );

            // Bottom gold/brass edge-connector pins
            let pin_y = oy + ch - (25.0 * sc).max(17.0) as i32;
            let pin_h = (11.0 * sc).round().max(7.0) as i32;
            let pin_area_w = (cw as f32 * 0.54) as i32;
            let pin_x0 = cx - pin_area_w / 2;
            canvas.fill_round_rect(
                pin_x0 - 6,
                pin_y - 2,
                pin_area_w + 12,
                pin_h + 4,
                4,
                with_alpha(shell_lo, 205),
            );
            let pin_count = 9;
            let pin_step = (pin_area_w / pin_count).max(6);
            let pin_w = (pin_step - 4).max(3);
            let brass = if is_light { 0xFFB8_860B } else { 0xFFEAB308 };
            for i in 0..pin_count {
                let px = pin_x0 + i * pin_step + 2;
                canvas.fill_round_rect(px, pin_y, pin_w, pin_h, 1, with_alpha(brass, 180));
            }
        }
        MediaType::Disc => {
            let max_r = (pad_w.min(pad_h) / 2).clamp(64, 190);
            let sc = max_r as f32 / 168.0;
            let shell = lerp_color(eff_shell, eff_accent, if is_light { 14 } else { 20 });
            let inner_ring_r = (48.0 * sc).round().max(24.0) as i32;
            let hole_r = (19.0 * sc).round().max(10.0) as i32;

            if shadow_strength > 0.01 {
                canvas.draw_drop_shadow(
                    cx - max_r,
                    cy - max_r,
                    max_r * 2,
                    max_r * 2,
                    max_r,
                    shadow_strength,
                );
            }
            // Outer polycarbonate rim
            canvas.fill_circle(cx, cy, max_r, shell);
            // Printed circular cover art rotating at `disc_angle_rad`
            canvas.draw_image_circle_rotated(
                img,
                cx,
                cy,
                (max_r - 7).max(inner_ring_r + 4),
                (inner_ring_r - 2).max(hole_r + 2),
                disc_angle_rad,
            );
            // Outer iridescent rim & protective clear edge
            canvas.stroke_circle(cx, cy, max_r, hairline);
            canvas.stroke_circle(cx, cy, max_r - 3, with_alpha(eff_accent, 175));
            canvas.stroke_circle(
                cx,
                cy,
                max_r - 7,
                with_alpha(0x00FF_FFFF, if is_light { 110 } else { 64 }),
            );

            // Metallic clamping ring + transparent polycarbonate inner hub + spindle hole
            canvas.fill_circle(cx, cy, inner_ring_r + 4, with_alpha(0x0000_0000, 95));
            canvas.fill_circle(cx, cy, inner_ring_r, eff_label);
            canvas.stroke_circle(cx, cy, inner_ring_r + 4, with_alpha(0x00FF_FFFF, 72));
            canvas.stroke_circle(cx, cy, inner_ring_r, with_alpha(eff_accent, 160));
            canvas.stroke_circle(cx, cy, (inner_ring_r - 7).max(hole_r + 2), hairline);
            canvas.fill_circle(
                cx,
                cy,
                hole_r,
                if is_light { 0xFFE6_E1D6 } else { 0xFF0A_0C11 },
            );
            canvas.stroke_circle(cx, cy, hole_r, with_alpha(0x00FF_FFFF, 68));
        }
        MediaType::Arcade => {
            let img_ar = (img.width as f32 / img.height.max(1) as f32).clamp(0.68, 1.65);
            // 竖版海报/传单自动呈现经典纵版(TATE)街机框体，横版截图呈现横屏街机框体
            let screen_h = if img_ar < 0.90 { 248.0f32 } else { 208.0f32 };
            let screen_w = (screen_h * img_ar).clamp(184.0, 344.0);
            let base_w = (screen_w + 40.0).round() as i32;
            let base_h = (screen_h + 98.0).round() as i32;
            let sc = (pad_w as f32 / base_w as f32)
                .min(pad_h as f32 / base_h as f32)
                .min(1.16);
            let cw = ((base_w as f32 * sc).round() as i32).max(160);
            let ch = ((base_h as f32 * sc).round() as i32).max(140);
            let ox = cx - cw / 2;
            let oy = cy - ch / 2;
            let rad = (18.0 * sc).round().clamp(10.0, 20.0) as i32;
            let shell = lerp_color(eff_shell, eff_accent, if is_light { 12 } else { 18 });
            let shell_lo = lerp_color(shell, 0xFF00_0000, 48);

            if shadow_strength > 0.01 {
                canvas.draw_drop_shadow(ox, oy, cw, ch, rad, shadow_strength);
            }
            canvas.fill_round_rect(ox, oy, cw, ch, rad, shell);
            canvas.stroke_round_rect(ox, oy, cw, ch, rad, hairline);

            // Illuminated top marquee lightbox with side bolts
            let mx = ox + (18.0 * sc) as i32;
            let my = oy + (14.0 * sc) as i32;
            let mw = cw - (36.0 * sc) as i32;
            let mh = (32.0 * sc).round().max(22.0) as i32;
            canvas.fill_round_rect(mx, my, mw, mh, 8, with_alpha(eff_accent, 232));
            canvas.fill_circle(mx + 12, my + mh / 2, 3, with_alpha(badge_fg, 140));
            canvas.fill_circle(mx + mw - 12, my + mh / 2, 3, with_alpha(badge_fg, 140));
            let marq_sz = theme.scaled_font(((15.0 * sc).round() as u16).max(11));
            canvas.draw_text_centered(
                cx,
                my + (mh - marq_sz as i32) / 2,
                marq_sz,
                badge_fg,
                mw - 36,
                &platform.name,
            );

            // Recessed CRT screen bezel with game cover + subtle scanlines
            let sx = ox + (20.0 * sc) as i32;
            let sy = my + mh + (10.0 * sc) as i32;
            let sw = cw - (40.0 * sc) as i32;
            let sh = ch - mh - (66.0 * sc) as i32;
            canvas.fill_round_rect(sx - 2, sy - 2, sw + 4, sh + 4, 12, 0xFF06_090F);
            canvas.draw_image_round_cover(img, sx, sy, sw, sh, 10);
            for sl_y in ((sy + 4)..(sy + sh - 4)).step_by(5) {
                canvas.fill_rect(sx + 4, sl_y, sw - 8, 1, with_alpha(0x0000_0000, 28));
            }
            // Subtle glass sheen strip at top of CRT
            canvas.fill_round_rect(sx + 8, sy + 4, sw - 16, 4, 2, with_alpha(0x00FF_FFFF, 34));
            canvas.stroke_round_rect(sx, sy, sw, sh, 10, with_alpha(eff_accent, 140));

            // Bottom arcade control deck strip: miniature joystick + 3 colored action buttons
            let deck_y = sy + sh + (8.0 * sc) as i32;
            let deck_h = (oy + ch - deck_y - (10.0 * sc) as i32).max(18);
            canvas.fill_round_rect(sx, deck_y, sw, deck_h, 8, with_alpha(shell_lo, 175));
            let stick_x = sx + (28.0 * sc) as i32;
            let stick_y = deck_y + deck_h / 2;
            let br = (6.0 * sc).round().max(4.0) as i32;
            canvas.fill_circle(stick_x, stick_y, br + 2, with_alpha(0x0000_0000, 120));
            canvas.fill_circle(stick_x, stick_y, br, eff_accent);
            let btn_colors = [0xFFEF_4444, 0xFFF5_9E0B, 0xFF22_C55E];
            for (i, &bc) in btn_colors.iter().enumerate() {
                let bx = sx + sw - (22.0 * sc) as i32 - (2 - i as i32) * (18.0 * sc).max(12.0) as i32;
                canvas.fill_circle(bx, stick_y, (br - 1).max(3), with_alpha(bc, 225));
            }
            let tag_sz = theme.scaled_font(((13.0 * sc).round() as u16).max(10));
            canvas.draw_text_centered(
                cx,
                deck_y + (deck_h - tag_sz as i32) / 2,
                tag_sz,
                txt_muted,
                sw / 2,
                &plat_code,
            );
        }
    }
}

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
    if w <= 24 || h <= 24 {
        return;
    }
    let eff_accent = parse_hex_color(
        theme.resolve_silhouette_accent(&platform.id, &platform.theme_color),
        accent,
    );
    let eff_shell = theme
        .silhouette_shell_color
        .as_deref()
        .map(|s| parse_hex_color(s, card_bg))
        .unwrap_or(card_bg);
    let eff_label = theme
        .silhouette_label_color
        .as_deref()
        .map(|s| parse_hex_color(s, surface))
        .unwrap_or(surface);

    match theme.silhouette_style {
        SilhouetteStyle::Tactile => render_style_tactile(
            canvas,
            theme,
            platform,
            title,
            eff_accent,
            eff_shell,
            eff_label,
            txt_main,
            txt_muted,
            hairline,
            shadow_strength,
            is_light,
            x,
            y,
            w,
            h,
        ),
        SilhouetteStyle::Minimal => render_style_minimal(
            canvas,
            theme,
            platform,
            title,
            eff_accent,
            eff_shell,
            eff_label,
            txt_main,
            txt_muted,
            hairline,
            shadow_strength,
            is_light,
            x,
            y,
            w,
            h,
        ),
        SilhouetteStyle::RetroNeon => render_style_retro_neon(
            canvas,
            theme,
            platform,
            title,
            eff_accent,
            eff_shell,
            eff_label,
            txt_main,
            txt_muted,
            shadow_strength,
            x,
            y,
            w,
            h,
        ),
        SilhouetteStyle::PaperPrint => render_style_paper_print(
            canvas,
            theme,
            platform,
            title,
            eff_accent,
            eff_shell,
            eff_label,
            txt_main,
            txt_muted,
            hairline,
            shadow_strength,
            is_light,
            x,
            y,
            w,
            h,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_style_tactile(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    platform: &PlatformDef,
    title: &str,
    accent: u32,
    shell_bg: u32,
    label_bg: u32,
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
    let pad_w = (w - 20).max(80);
    let pad_h = (h - 16).max(80);
    let plat_code = platform.id.to_uppercase();
    let badge_fg = contrast_text(accent);

    match platform.media_type {
        MediaType::Cart => {
            let profile = cart_profile(&platform.id);
            let (base_w, base_h) = match profile {
                CartProfile::WideHandheld => (316, 268),
                CartProfile::ClassicHandheld => (264, 326),
                CartProfile::ConsoleCart => (280, 328),
            };
            let sc = (pad_w as f32 / base_w as f32)
                .min(pad_h as f32 / base_h as f32)
                .min(1.0);
            let cw = ((base_w as f32 * sc).round() as i32).max(120);
            let ch = ((base_h as f32 * sc).round() as i32).max(120);
            let ox = cx - cw / 2;
            let oy = cy - ch / 2;
            let rad = (18.0 * sc).round().clamp(10.0, 20.0) as i32;

            // Shell body with subtle accent tint & tactile top bevel
            let shell = lerp_color(shell_bg, accent, if is_light { 16 } else { 22 });
            let shell_hi = lerp_color(shell, 0xFFFF_FFFF, if is_light { 55 } else { 28 });
            let shell_lo = lerp_color(shell, 0xFF00_0000, if is_light { 24 } else { 42 });

            if shadow_strength > 0.01 {
                canvas.draw_drop_shadow(ox, oy, cw, ch, rad, shadow_strength);
            }
            canvas.fill_round_rect(ox, oy, cw, ch, rad, shell);
            // Top bevel sheen + bottom recessed shadow band
            canvas.fill_round_rect(ox + 3, oy + 2, cw - 6, 4, 2, with_alpha(shell_hi, 150));
            canvas.fill_round_rect(ox + 4, oy + ch - 8, cw - 8, 6, 3, with_alpha(shell_lo, 170));
            canvas.stroke_round_rect(ox, oy, cw, ch, rad, hairline);

            // Molded side grip rails for console cartridges or top-right notch for classic GB
            match profile {
                CartProfile::ConsoleCart => {
                    let rail_w = (12.0 * sc).round().max(6.0) as i32;
                    let rail_col = with_alpha(shell_lo, 145);
                    for i in 0..4 {
                        let ry = oy + (56.0 * sc) as i32 + i * (16.0 * sc).max(8.0) as i32;
                        canvas.fill_round_rect(ox + 5, ry, rail_w, 4, 2, rail_col);
                        canvas.fill_round_rect(ox + cw - 5 - rail_w, ry, rail_w, 4, 2, rail_col);
                    }
                }
                CartProfile::ClassicHandheld => {
                    // Iconic top-right molded corner notch
                    let nw = (32.0 * sc).round().max(18.0) as i32;
                    let nh = (24.0 * sc).round().max(14.0) as i32;
                    canvas.fill_round_rect(
                        ox + cw - nw - 6,
                        oy + 6,
                        nw,
                        nh,
                        4,
                        with_alpha(shell_lo, 160),
                    );
                }
                CartProfile::WideHandheld => {
                    // Wide curved top finger-lip
                    let lip_w = (cw as f32 * 0.42) as i32;
                    canvas.fill_round_rect(
                        cx - lip_w / 2,
                        oy + 7,
                        lip_w,
                        (10.0 * sc).round().max(5.0) as i32,
                        5,
                        with_alpha(shell_hi, 120),
                    );
                }
            }

            // Molded top grip ridges
            let ridge_x = ox + (28.0 * sc) as i32;
            let ridge_w = cw - (56.0 * sc) as i32
                - if profile == CartProfile::ClassicHandheld {
                    (34.0 * sc) as i32
                } else {
                    0
                };
            let ridge_top = oy
                + if profile == CartProfile::WideHandheld {
                    (22.0 * sc) as i32
                } else {
                    (14.0 * sc) as i32
                };
            for i in 0..3 {
                canvas.fill_round_rect(
                    ridge_x,
                    ridge_top + i * (8.0 * sc).max(5.0) as i32,
                    ridge_w.max(30),
                    3,
                    1,
                    with_alpha(txt_muted, 65),
                );
            }

            // Recessed artwork label
            let lx = ox + (22.0 * sc) as i32;
            let ly = oy + (48.0 * sc) as i32;
            let lw = cw - (44.0 * sc) as i32;
            let lh = ch - (90.0 * sc) as i32;
            let lrad = (12.0 * sc).round().clamp(8.0, 14.0) as i32;
            let label_tint = lerp_color(label_bg, accent, if is_light { 12 } else { 18 });
            canvas.fill_round_rect(lx, ly, lw, lh, lrad, label_tint);

            // Label accent header banner with subtle geometric stripe
            let banner_h = (36.0 * sc).round().clamp(24.0, 38.0) as i32;
            canvas.fill_round_rect(lx, ly, lw, banner_h, lrad, with_alpha(accent, 228));
            canvas.fill_rect(lx, ly + banner_h / 2, lw, banner_h - banner_h / 2, with_alpha(accent, 228));
            // Subtle decorative micro-bars on right of banner
            for k in 0..3 {
                canvas.fill_round_rect(
                    lx + lw - 14 - k * 9,
                    ly + banner_h / 2 - 4,
                    4,
                    8,
                    2,
                    with_alpha(badge_fg, 120),
                );
            }
            let code_sz = theme.scaled_font(((16.0 * sc).round() as u16).max(12));
            canvas.draw_text(
                lx + 12,
                ly + (banner_h - code_sz as i32) / 2,
                code_sz,
                badge_fg,
                lw - 48,
                &plat_code,
            );
            canvas.stroke_round_rect(lx, ly, lw, lh, lrad, hairline);

            // Game title & platform subtitle inside recessed label
            let title_sz = theme.scaled_font(((22.0 * sc).round() as u16).max(14));
            let sub_sz = theme.scaled_font(((15.0 * sc).round() as u16).max(11));
            let title_y = ly + banner_h + ((lh - banner_h) as f32 * 0.22) as i32;
            canvas.draw_text_centered_wrapped(
                cx,
                title_y,
                title_sz,
                (6.0 * sc).max(3.0) as i32,
                txt_main,
                lw - 24,
                2,
                title,
            );
            canvas.draw_text_centered(
                cx,
                ly + lh - (28.0 * sc).max(20.0) as i32,
                sub_sz,
                txt_muted,
                lw - 24,
                &platform.name,
            );

            // Bottom gold/brass edge-connector pins + alignment notch
            let pin_y = oy + ch - (26.0 * sc).max(18.0) as i32;
            let pin_h = (12.0 * sc).round().max(7.0) as i32;
            let pin_area_w = (cw as f32 * 0.54) as i32;
            let pin_x0 = cx - pin_area_w / 2;
            canvas.fill_round_rect(
                pin_x0 - 6,
                pin_y - 2,
                pin_area_w + 12,
                pin_h + 4,
                4,
                with_alpha(shell_lo, 200),
            );
            let pin_count = 9;
            let pin_step = (pin_area_w / pin_count).max(6);
            let pin_w = (pin_step - 4).max(3);
            let brass = if is_light { 0xFFB8_860B } else { 0xFFEAB308 };
            for i in 0..pin_count {
                let px = pin_x0 + i * pin_step + 2;
                canvas.fill_round_rect(px, pin_y, pin_w, pin_h, 1, with_alpha(brass, 175));
            }
        }
        MediaType::Disc => {
            let max_r = (pad_w.min(pad_h) / 2).clamp(64, 164);
            let sc = max_r as f32 / 164.0;
            let shell = lerp_color(shell_bg, accent, if is_light { 14 } else { 20 });
            let inner_ring_r = (50.0 * sc).round().max(26.0) as i32;
            let hole_r = (20.0 * sc).round().max(11.0) as i32;

            if shadow_strength > 0.01 {
                canvas.draw_drop_shadow(cx - max_r, cy - max_r, max_r * 2, max_r * 2, max_r, shadow_strength);
            }
            canvas.fill_circle(cx, cy, max_r, shell);
            // Iridescent outer optical track rings
            canvas.stroke_circle(cx, cy, max_r, hairline);
            canvas.stroke_circle(cx, cy, max_r - 5, with_alpha(accent, 175));
            canvas.stroke_circle(cx, cy, max_r - 12, with_alpha(0x00FF_FFFF, if is_light { 80 } else { 42 }));
            canvas.stroke_circle(cx, cy, max_r - 20, with_alpha(accent, 75));

            // Metallic clamping ring + polycarbonate inner hub + center spindle hole
            canvas.fill_circle(cx, cy, inner_ring_r + 6, with_alpha(accent, 48));
            canvas.fill_circle(cx, cy, inner_ring_r, label_bg);
            canvas.stroke_circle(cx, cy, inner_ring_r, with_alpha(accent, 130));
            canvas.stroke_circle(cx, cy, inner_ring_r - 8, hairline);
            canvas.fill_circle(
                cx,
                cy,
                hole_r,
                if is_light { 0xFFE6_E1D6 } else { 0xFF0A_0C11 },
            );
            canvas.stroke_circle(cx, cy, hole_r, hairline);

            // Top platform pill
            let code_sz = theme.scaled_font(((15.0 * sc).round() as u16).max(11));
            let pill_w = (canvas.measure_text(code_sz, &plat_code) + 22).min(max_r);
            let pill_h = (26.0 * sc).round().max(20.0) as i32;
            let pill_y = cy - (max_r as f32 * 0.68) as i32;
            canvas.fill_round_rect(cx - pill_w / 2, pill_y, pill_w, pill_h, pill_h / 2, with_alpha(accent, 225));
            canvas.draw_text_centered(
                cx,
                pill_y + (pill_h - code_sz as i32) / 2,
                code_sz,
                badge_fg,
                pill_w - 8,
                &plat_code,
            );

            // Lower wrapped title
            let title_sz = theme.scaled_font(((21.0 * sc).round() as u16).max(13));
            canvas.draw_text_centered_wrapped(
                cx,
                cy + inner_ring_r + (14.0 * sc).max(8.0) as i32,
                title_sz,
                (5.0 * sc).max(2.0) as i32,
                txt_main,
                (max_r as f32 * 1.48) as i32,
                2,
                title,
            );
        }
        MediaType::Arcade => {
            let sc = (pad_w as f32 / 364.0).min(pad_h as f32 / 292.0).min(1.0);
            let cw = ((364.0 * sc).round() as i32).max(160);
            let ch = ((292.0 * sc).round() as i32).max(140);
            let ox = cx - cw / 2;
            let oy = cy - ch / 2;
            let rad = (18.0 * sc).round().clamp(10.0, 18.0) as i32;
            let shell = lerp_color(shell_bg, accent, if is_light { 12 } else { 18 });
            let shell_lo = lerp_color(shell, 0xFF00_0000, 48);

            if shadow_strength > 0.01 {
                canvas.draw_drop_shadow(ox, oy, cw, ch, rad, shadow_strength);
            }
            canvas.fill_round_rect(ox, oy, cw, ch, rad, shell);
            canvas.stroke_round_rect(ox, oy, cw, ch, rad, hairline);

            // Illuminated top marquee lightbox with side bolts
            let mx = ox + (18.0 * sc) as i32;
            let my = oy + (16.0 * sc) as i32;
            let mw = cw - (36.0 * sc) as i32;
            let mh = (34.0 * sc).round().max(24.0) as i32;
            canvas.fill_round_rect(mx, my, mw, mh, 8, with_alpha(accent, 232));
            canvas.fill_circle(mx + 12, my + mh / 2, 3, with_alpha(badge_fg, 140));
            canvas.fill_circle(mx + mw - 12, my + mh / 2, 3, with_alpha(badge_fg, 140));
            let marq_sz = theme.scaled_font(((16.0 * sc).round() as u16).max(12));
            canvas.draw_text_centered(
                cx,
                my + (mh - marq_sz as i32) / 2,
                marq_sz,
                badge_fg,
                mw - 36,
                &platform.name,
            );

            // Recessed CRT screen bezel with subtle horizontal scanlines
            let sx = ox + (22.0 * sc) as i32;
            let sy = my + mh + (12.0 * sc) as i32;
            let sw = cw - (44.0 * sc) as i32;
            let sh = ch - mh - (74.0 * sc) as i32;
            let crt_bg = if is_light {
                lerp_color(label_bg, 0xFF10_1622, 30)
            } else {
                lerp_color(label_bg, 0xFF06_090F, 90)
            };
            canvas.fill_round_rect(sx, sy, sw, sh, 12, crt_bg);
            // Subtle CRT scanlines
            for sl_y in ((sy + 6)..(sy + sh - 6)).step_by(6) {
                canvas.fill_rect(sx + 6, sl_y, sw - 12, 1, with_alpha(0x0000_0000, 36));
            }
            canvas.stroke_round_rect(sx, sy, sw, sh, 12, with_alpha(accent, 110));

            let title_sz = theme.scaled_font(((24.0 * sc).round() as u16).max(14));
            canvas.draw_text_centered_wrapped(
                cx,
                sy + (sh as f32 * 0.30) as i32,
                title_sz,
                (6.0 * sc).max(3.0) as i32,
                txt_main,
                sw - 28,
                2,
                title,
            );

            // Bottom arcade control deck strip: miniature joystick + 3 colored action buttons
            let deck_y = sy + sh + (10.0 * sc) as i32;
            let deck_h = (oy + ch - deck_y - (10.0 * sc) as i32).max(18);
            canvas.fill_round_rect(sx, deck_y, sw, deck_h, 8, with_alpha(shell_lo, 165));
            let stick_x = sx + (28.0 * sc) as i32;
            let stick_y = deck_y + deck_h / 2;
            let br = (6.0 * sc).round().max(4.0) as i32;
            canvas.fill_circle(stick_x, stick_y, br + 2, with_alpha(0x0000_0000, 120));
            canvas.fill_circle(stick_x, stick_y, br, accent);
            let btn_colors = [0xFFEF_4444, 0xFFF5_9E0B, 0xFF22_C55E];
            for (i, &bc) in btn_colors.iter().enumerate() {
                let bx = sx + sw - (22.0 * sc) as i32 - (2 - i as i32) * (18.0 * sc).max(12.0) as i32;
                canvas.fill_circle(bx, stick_y, (br - 1).max(3), with_alpha(bc, 220));
            }
            let tag_sz = theme.scaled_font(((13.0 * sc).round() as u16).max(10));
            canvas.draw_text_centered(
                cx,
                deck_y + (deck_h - tag_sz as i32) / 2,
                tag_sz,
                txt_muted,
                sw / 2,
                &plat_code,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_style_minimal(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    platform: &PlatformDef,
    title: &str,
    accent: u32,
    shell_bg: u32,
    label_bg: u32,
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
    let pad_w = (w - 24).max(100);
    let pad_h = (h - 16).max(100);
    let sc = (pad_w as f32 / 296.0).min(pad_h as f32 / 326.0).min(1.0);
    let cw = ((296.0 * sc).round() as i32).max(120);
    let ch = ((326.0 * sc).round() as i32).max(120);
    let ox = cx - cw / 2;
    let oy = cy - ch / 2;
    let rad = (16.0 * sc).round().clamp(10.0, 18.0) as i32;

    if shadow_strength > 0.01 {
        canvas.draw_drop_shadow(ox, oy, cw, ch, rad, shadow_strength);
    }
    canvas.fill_round_rect(ox, oy, cw, ch, rad, shell_bg);
    canvas.stroke_round_rect(ox, oy, cw, ch, rad, hairline);

    // Bold top accent rule
    canvas.fill_round_rect(ox + 20, oy + 20, cw - 40, 6, 3, accent);

    // Subtle platform monogram card
    let code = platform.id.to_uppercase();
    let badge_sz = theme.scaled_font(((15.0 * sc).round() as u16).max(11));
    let bw = (canvas.measure_text(badge_sz, &code) + 22).min(cw - 40);
    let bh = (28.0 * sc).round().max(20.0) as i32;
    let pill_bg = lerp_color(label_bg, accent, if is_light { 28 } else { 42 });
    canvas.fill_round_rect(ox + 20, oy + 42, bw, bh, 8, pill_bg);
    canvas.draw_text_centered(
        ox + 20 + bw / 2,
        oy + 42 + (bh - badge_sz as i32) / 2,
        badge_sz,
        accent,
        bw - 8,
        &code,
    );

    // Mini media icon at top-right
    render_platform_media_badge(
        canvas,
        platform.media_type,
        ox + cw - 46,
        oy + 42,
        26,
        accent,
        with_alpha(txt_muted, 90),
    );

    // Centered editorial title
    let title_sz = theme.scaled_font(((25.0 * sc).round() as u16).max(15));
    canvas.draw_text_centered_wrapped(
        cx,
        oy + (ch as f32 * 0.36) as i32,
        title_sz,
        (8.0 * sc).max(4.0) as i32,
        txt_main,
        cw - 44,
        3,
        title,
    );

    // Footer divider & platform + media metadata
    let fy = oy + ch - (54.0 * sc).max(38.0) as i32;
    canvas.fill_rect(ox + 22, fy, cw - 44, 1, hairline);
    let sub_sz = theme.scaled_font(((14.0 * sc).round() as u16).max(10));
    canvas.draw_text_centered(
        cx,
        fy + (12.0 * sc).max(6.0) as i32,
        sub_sz,
        txt_muted,
        cw - 40,
        &format!("{} · {}", platform.name, media_type_label(platform.media_type)),
    );
}

#[allow(clippy::too_many_arguments)]
fn render_style_retro_neon(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    platform: &PlatformDef,
    title: &str,
    accent: u32,
    _shell_bg: u32,
    _label_bg: u32,
    _txt_main: u32,
    _txt_muted: u32,
    shadow_strength: f32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    let cx = x + w / 2;
    let cy = y + h / 2;
    let pad_w = (w - 22).max(100);
    let pad_h = (h - 16).max(100);
    let sc = (pad_w as f32 / 310.0).min(pad_h as f32 / 322.0).min(1.0);
    let cw = ((310.0 * sc).round() as i32).max(120);
    let ch = ((322.0 * sc).round() as i32).max(120);
    let ox = cx - cw / 2;
    let oy = cy - ch / 2;
    let rad = (14.0 * sc).round().clamp(8.0, 16.0) as i32;

    let obsidian = 0xFF09_0C14;
    let panel = 0xFF10_1626;
    if shadow_strength > 0.01 {
        canvas.draw_drop_shadow(ox, oy, cw, ch, rad, shadow_strength.max(0.45));
    }
    canvas.fill_round_rect(ox, oy, cw, ch, rad, obsidian);
    // Double neon frame
    canvas.stroke_round_rect(ox, oy, cw, ch, rad, with_alpha(accent, 220));
    canvas.stroke_round_rect(ox + 6, oy + 6, cw - 12, ch - 12, (rad - 4).max(4), with_alpha(accent, 95));

    // Corner luminous ticks
    let tk = (14.0 * sc).round().max(8.0) as i32;
    canvas.fill_rect(ox + 12, oy + 12, tk, 2, accent);
    canvas.fill_rect(ox + 12, oy + 12, 2, tk, accent);
    canvas.fill_rect(ox + cw - 12 - tk, oy + 12, tk, 2, accent);
    canvas.fill_rect(ox + cw - 14, oy + 12, 2, tk, accent);
    canvas.fill_rect(ox + 12, oy + ch - 14, tk, 2, accent);
    canvas.fill_rect(ox + 12, oy + ch - 12 - tk, 2, tk, accent);
    canvas.fill_rect(ox + cw - 12 - tk, oy + ch - 14, tk, 2, accent);
    canvas.fill_rect(ox + cw - 14, oy + ch - 12 - tk, 2, tk, accent);

    // Scanline inner screen panel
    let px = ox + 18;
    let py = oy + 22;
    let pw = cw - 36;
    let ph = ch - 76;
    canvas.fill_round_rect(px, py, pw, ph, 10, panel);
    for sy in ((py + 4)..(py + ph - 4)).step_by(5) {
        canvas.fill_rect(px + 4, sy, pw - 8, 1, with_alpha(accent, 20));
    }
    canvas.stroke_round_rect(px, py, pw, ph, 10, with_alpha(accent, 145));

    // Luminous platform pill
    let code = platform.id.to_uppercase();
    let code_sz = theme.scaled_font(((15.0 * sc).round() as u16).max(11));
    let bw = (canvas.measure_text(code_sz, &code) + 24).min(pw - 24);
    let bh = (26.0 * sc).round().max(20.0) as i32;
    canvas.fill_round_rect(cx - bw / 2, py + 16, bw, bh, bh / 2, with_alpha(accent, 235));
    canvas.draw_text_centered(
        cx,
        py + 16 + (bh - code_sz as i32) / 2,
        code_sz,
        contrast_text(accent),
        bw - 8,
        &code,
    );

    let title_sz = theme.scaled_font(((24.0 * sc).round() as u16).max(14));
    canvas.draw_text_centered_wrapped(
        cx,
        py + bh + (26.0 * sc) as i32,
        title_sz,
        (7.0 * sc).max(3.0) as i32,
        0xFFF8_FAFC,
        pw - 24,
        2,
        title,
    );

    let sub_sz = theme.scaled_font(((14.0 * sc).round() as u16).max(10));
    canvas.draw_text_centered(
        cx,
        oy + ch - (38.0 * sc).max(26.0) as i32,
        sub_sz,
        accent,
        cw - 36,
        &format!("{}  //  {}", platform.name, media_type_label(platform.media_type)),
    );
}

#[allow(clippy::too_many_arguments)]
fn render_style_paper_print(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    platform: &PlatformDef,
    title: &str,
    accent: u32,
    shell_bg: u32,
    label_bg: u32,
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
    let pad_w = (w - 22).max(100);
    let pad_h = (h - 16).max(100);
    let sc = (pad_w as f32 / 292.0).min(pad_h as f32 / 330.0).min(1.0);
    let cw = ((292.0 * sc).round() as i32).max(120);
    let ch = ((330.0 * sc).round() as i32).max(120);
    let ox = cx - cw / 2;
    let oy = cy - ch / 2;
    let rad = (14.0 * sc).round().clamp(8.0, 16.0) as i32;

    // Archival sleeve outer card
    if shadow_strength > 0.01 {
        canvas.draw_drop_shadow(ox, oy, cw, ch, rad, shadow_strength);
    }
    canvas.fill_round_rect(ox, oy, cw, ch, rad, shell_bg);
    canvas.stroke_round_rect(ox, oy, cw, ch, rad, hairline);

    // Double archival inset frame
    let inset = (12.0 * sc).round().max(8.0) as i32;
    let inner_bg = lerp_color(label_bg, accent, if is_light { 8 } else { 14 });
    canvas.fill_round_rect(ox + inset, oy + inset, cw - inset * 2, ch - inset * 2, (rad - 4).max(4), inner_bg);
    canvas.stroke_round_rect(
        ox + inset,
        oy + inset,
        cw - inset * 2,
        ch - inset * 2,
        (rad - 4).max(4),
        with_alpha(accent, 140),
    );

    // Editorial top-left media caption + top-right circular platform seal
    let cap_sz = theme.scaled_font(((12.0 * sc).round() as u16).max(10));
    canvas.draw_text(
        ox + inset + 12,
        oy + inset + 14,
        cap_sz,
        txt_muted,
        cw - 96,
        media_type_label(platform.media_type),
    );
    let seal_r = (22.0 * sc).round().max(15.0) as i32;
    let seal_cx = ox + cw - inset - seal_r - 10;
    let seal_cy = oy + inset + seal_r + 10;
    canvas.fill_circle(seal_cx, seal_cy, seal_r, with_alpha(accent, 225));
    canvas.stroke_circle(seal_cx, seal_cy, seal_r - 3, with_alpha(contrast_text(accent), 140));
    let seal_sz = theme.scaled_font(((12.0 * sc).round() as u16).max(10));
    let code = platform.id.to_uppercase();
    canvas.draw_text_centered(
        seal_cx,
        seal_cy - seal_sz as i32 / 2,
        seal_sz,
        contrast_text(accent),
        seal_r * 2 - 4,
        &code,
    );

    // Hairline divider under header
    let rule_y = oy + inset + seal_r * 2 + 18;
    canvas.fill_rect(ox + inset + 12, rule_y, cw - inset * 2 - 24, 1, with_alpha(accent, 95));

    // Generous editorial title
    let title_sz = theme.scaled_font(((24.0 * sc).round() as u16).max(14));
    canvas.draw_text_centered_wrapped(
        cx,
        rule_y + (24.0 * sc).max(12.0) as i32,
        title_sz,
        (8.0 * sc).max(4.0) as i32,
        txt_main,
        cw - inset * 2 - 28,
        3,
        title,
    );

    // Bottom spine strip with platform name
    let spine_h = (32.0 * sc).round().max(22.0) as i32;
    let spine_y = oy + ch - inset - spine_h - 8;
    canvas.fill_round_rect(
        ox + inset + 12,
        spine_y,
        cw - inset * 2 - 24,
        spine_h,
        6,
        with_alpha(accent, if is_light { 28 } else { 42 }),
    );
    let sub_sz = theme.scaled_font(((15.0 * sc).round() as u16).max(11));
    canvas.draw_text_centered(
        cx,
        spine_y + (spine_h - sub_sz as i32) / 2,
        sub_sz,
        txt_main,
        cw - inset * 2 - 36,
        &platform.name,
    );
}

/// Crisp compact vector silhouette icon (Cart / Disc / Arcade) for platform grid cards
/// and minimal cover badges. Draws inside the square `[x, x + size) x [y, y + size)`.
pub fn render_platform_media_badge(
    canvas: &mut Canvas,
    media_type: MediaType,
    x: i32,
    y: i32,
    size: i32,
    primary: u32,
    secondary: u32,
) {
    if size < 14 {
        return;
    }
    let cx = x + size / 2;
    let cy = y + size / 2;
    match media_type {
        MediaType::Cart => {
            let cw = (size as f32 * 0.76) as i32;
            let ch = (size as f32 * 0.88) as i32;
            let ox = cx - cw / 2;
            let oy = cy - ch / 2;
            canvas.fill_round_rect(ox, oy, cw, ch, 4, with_alpha(primary, 38));
            canvas.stroke_round_rect(ox, oy, cw, ch, 4, with_alpha(primary, 185));
            // Top grip bar
            canvas.fill_rect(ox + 4, oy + 4, cw - 8, 2, with_alpha(primary, 160));
            // Inner label rectangle
            canvas.fill_round_rect(ox + 4, oy + 9, cw - 8, ch - 16, 2, secondary);
            // Bottom connector notch
            canvas.fill_rect(cx - cw / 4, oy + ch - 4, (cw / 2).max(4), 2, with_alpha(primary, 200));
        }
        MediaType::Disc => {
            let r = (size / 2 - 2).max(6);
            canvas.fill_circle(cx, cy, r, with_alpha(primary, 38));
            canvas.stroke_circle(cx, cy, r, with_alpha(primary, 185));
            canvas.stroke_circle(cx, cy, (r * 2 / 3).max(4), with_alpha(primary, 95));
            canvas.fill_circle(cx, cy, (r / 3).max(3), secondary);
            canvas.stroke_circle(cx, cy, (r / 3).max(3), with_alpha(primary, 175));
        }
        MediaType::Arcade => {
            let cw = (size as f32 * 0.88) as i32;
            let ch = (size as f32 * 0.78) as i32;
            let ox = cx - cw / 2;
            let oy = cy - ch / 2;
            canvas.fill_round_rect(ox, oy, cw, ch, 4, with_alpha(primary, 38));
            canvas.stroke_round_rect(ox, oy, cw, ch, 4, with_alpha(primary, 185));
            // Marquee header
            canvas.fill_rect(ox + 3, oy + 3, cw - 6, 4, with_alpha(primary, 205));
            // Screen
            canvas.fill_round_rect(ox + 4, oy + 9, cw - 8, ch - 16, 2, secondary);
            // Joystick + button dots
            canvas.fill_circle(ox + 7, oy + ch - 4, 2, with_alpha(primary, 220));
            canvas.fill_circle(ox + cw - 7, oy + ch - 4, 1, with_alpha(primary, 200));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flux_core::{PlatformCategory, RunnerKind};
    use std::collections::BTreeMap;

    fn mock_platform(id: &str, name: &str, media_type: MediaType, color: &str) -> PlatformDef {
        PlatformDef {
            id: id.into(),
            name: name.into(),
            rom_dir: id.to_uppercase(),
            category: PlatformCategory::Handheld,
            media_type,
            theme_color: color.into(),
            led_color: "cyan".into(),
            runner: RunnerKind::Retroarch,
            core: "test_libretro.so".into(),
            extensions: vec!["bin".into()],
            args: Vec::new(),
            env: BTreeMap::new(),
            wayland: false,
            save_rule: None,
            perf_profile: None,
        }
    }

    #[test]
    fn renders_all_silhouette_styles_and_media_types_cleanly_at_multiple_sizes() {
        let mut canvas = Canvas::new();
        let platforms = [
            mock_platform("gba", "Game Boy Advance", MediaType::Cart, "#6366F1"),
            mock_platform("gb", "Game Boy", MediaType::Cart, "#22C55E"),
            mock_platform("sfc", "Super Famicom", MediaType::Cart, "#A855F7"),
            mock_platform("ps1", "PlayStation", MediaType::Disc, "#38BDF8"),
            mock_platform("neogeo", "Neo Geo", MediaType::Arcade, "#F59E0B"),
        ];
        let boxes = [(560, 86, 420, 344), (68, 128, 384, 288), (342, 180, 340, 370)];

        for style in SilhouetteStyle::ALL {
            let mut theme = ThemeScheme::editorial_dark();
            theme.silhouette_style = style;
            theme.silhouette_palette.insert("gba".into(), "#EC4899".into());
            for plat in &platforms {
                for &(x, y, w, h) in &boxes {
                    canvas.pixels.fill(0xFF0D_1016);
                    render_tactile_media(
                        &mut canvas,
                        &theme,
                        plat,
                        "恶魔城：晓月圆舞曲 (中文典藏版)",
                        0xFF38_BDF8,
                        0xFF13_1720,
                        0xFF1B_212E,
                        0xFFF4_F6FA,
                        0xFF8B_96AC,
                        0x24FF_FFFF,
                        0.45,
                        false,
                        x,
                        y,
                        w,
                        h,
                    );
                    let cx = (x + w / 2) as usize;
                    let cy = (y + h / 2) as usize;
                    assert_ne!(
                        canvas.pixels[cy * crate::canvas::SCREEN_W + cx],
                        0xFF0D_1016,
                        "style={style:?} plat={} size={w}x{h} should draw center content",
                        plat.id
                    );
                }
            }
        }
    }

    #[test]
    fn renders_framed_cover_for_cart_disc_and_arcade() {
        let mut canvas = Canvas::new();
        let theme = ThemeScheme::editorial_dark();
        let cover = DecodedImage {
            width: 128,
            height: 128,
            pixels: vec![0xFF22_C55E; 128 * 128],
            is_opaque: true,
        };
        let platforms = [
            mock_platform("gba", "Game Boy Advance", MediaType::Cart, "#6366F1"),
            mock_platform("ps1", "PlayStation", MediaType::Disc, "#38BDF8"),
            mock_platform("neogeo", "Neo Geo", MediaType::Arcade, "#F59E0B"),
        ];
        for plat in &platforms {
            canvas.pixels.fill(0xFF0D_1016);
            render_framed_cover(
                &mut canvas,
                &theme,
                plat,
                "Test Game",
                Some(&cover),
                0.85,
                0xFF38_BDF8,
                0xFF13_1720,
                0xFF1B_212E,
                0xFFF4_F6FA,
                0xFF8B_96AC,
                0x24FF_FFFF,
                0.0,
                false,
                566,
                74,
                426,
                376,
            );
            let green_px = canvas.pixels.iter().filter(|&&p| p == 0xFF22_C55E).count();
            assert!(
                green_px > 4000,
                "framed cover for {} should render cover artwork pixels (got {green_px})",
                plat.id
            );
        }
    }

    #[test]
    fn adaptive_framed_cover_matches_pegasus_aspect_ratios_without_overflow() {
        let mut canvas = Canvas::new();
        let theme = ThemeScheme::editorial_dark();
        let marker = 0xFF10_B981u32;
        let bg = 0xFF0D_1016u32;
        let stage = (566, 74, 426, 376);
        let ratios = [(200usize, 300usize), (256, 256), (320, 200)];

        for plat in [
            mock_platform("gba", "Game Boy Advance", MediaType::Cart, "#6366F1"),
            mock_platform("neogeo", "Neo Geo", MediaType::Arcade, "#F59E0B"),
        ] {
            let mut spans = Vec::new();
            for &(cw, ch) in &ratios {
                let cover = DecodedImage {
                    width: cw,
                    height: ch,
                    pixels: vec![marker; cw * ch],
                    is_opaque: true,
                };
                canvas.pixels.fill(bg);
                render_framed_cover(
                    &mut canvas,
                    &theme,
                    &plat,
                    "Aspect Test",
                    Some(&cover),
                    0.0,
                    0xFF38_BDF8,
                    0xFF13_1720,
                    0xFF1B_212E,
                    0xFFF4_F6FA,
                    0xFF8B_96AC,
                    0x24FF_FFFF,
                    0.0,
                    false,
                    stage.0,
                    stage.1,
                    stage.2,
                    stage.3,
                );
                let (mut min_x, mut max_x, mut min_y, mut max_y) = (usize::MAX, 0usize, usize::MAX, 0usize);
                let mut count = 0usize;
                for y in 0..crate::canvas::SCREEN_H {
                    for x in 0..crate::canvas::SCREEN_W {
                        if canvas.pixels[y * crate::canvas::SCREEN_W + x] == marker {
                            min_x = min_x.min(x);
                            max_x = max_x.max(x);
                            min_y = min_y.min(y);
                            max_y = max_y.max(y);
                            count += 1;
                        }
                    }
                }
                assert!(count > 4000, "cover pixels missing for {} {cw}x{ch}", plat.id);
                assert!(
                    min_x >= stage.0 as usize
                        && max_x < (stage.0 + stage.2) as usize
                        && min_y >= stage.1 as usize
                        && max_y < (stage.1 + stage.3) as usize,
                    "cover pixels out of stage bounds for {} {cw}x{ch}: ({min_x}..={max_x}, {min_y}..={max_y})",
                    plat.id
                );
                let rendered_w = (max_x - min_x + 1) as f32;
                let rendered_h = (max_y - min_y + 1) as f32;
                spans.push(rendered_w / rendered_h);
            }
            assert!(
                spans[0] < spans[1] && spans[1] < spans[2],
                "expected adaptive aspect ratio to grow portrait < square < landscape for {}, got {:?}",
                plat.id,
                spans
            );
        }
    }

    #[test]
    fn renders_platform_media_badges_for_all_media_types() {
        let mut canvas = Canvas::new();
        for mt in [MediaType::Cart, MediaType::Disc, MediaType::Arcade] {
            canvas.pixels.fill(0xFF10_141C);
            render_platform_media_badge(&mut canvas, mt, 100, 100, 34, 0xFF38_BDF8, 0xFF1B_212E);
            let changed = canvas.pixels.iter().filter(|&&p| p != 0xFF10_141C).count();
            assert!(changed > 80, "badge for {mt:?} should draw visible pixels");
        }
    }
}
