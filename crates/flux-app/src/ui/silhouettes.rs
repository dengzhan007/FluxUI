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

/// 判定是否为现代/PC 移植类平台（走现代收藏盒外观与现代启动动效，不套卡带或街机摇杆）。
/// 注：PICO-8 与 MSX 原生属于卡带介质，仍保留 `MediaType::Cart`。
pub(crate) fn is_modern_port_platform(platform: &PlatformDef) -> bool {
    matches!(
        platform.id.trim().to_ascii_lowercase().as_str(),
        "ports" | "portmaster" | "flash" | "dos" | "scummvm"
    )
}

/// 轻量确定性哈希（FNV-1a），用于生成专属原厂货号与几何印刷底纹变体。
fn fnv1a_hash(s: &str) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for b in s.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// 平台对应的经典原厂货号前缀（如 GBA -> AGB、PS1 -> SLPS、PortMaster -> PM）。
fn media_serial_prefix(platform_id: &str) -> &'static str {
    match platform_id.trim().to_ascii_lowercase().as_str() {
        "gba" => "AGB",
        "gb" => "DMG",
        "gbc" => "CGB",
        "nds" => "NTR",
        "3ds" => "CTR",
        "fc" | "nes" => "HVC",
        "sfc" | "snes" => "SHVC",
        "n64" => "NUS",
        "md" | "genesis" => "MK",
        "pce" => "HE",
        "ws" | "wsc" => "SWJ",
        "ngp" | "ngpc" => "NEOP",
        "gg" => "GG",
        "pico8" => "P8",
        "tic80" => "T80",
        "ps1" | "psx" => "SLPS",
        "ps2" => "SLPM",
        "psp" => "ULJS",
        "dc" | "dreamcast" => "HDR",
        "ss" | "saturn" => "GS",
        "gc" | "ngc" => "DOL",
        "segacd" | "mcd" => "T",
        "pcecd" => "HCD",
        "neogeocd" | "ngcd" => "NGCD",
        "ports" | "portmaster" => "PM",
        "flash" => "SWF",
        "dos" => "DOS",
        "scummvm" => "SVM",
        _ => "FLUX",
    }
}

/// 绘制 2-tone 立体模压凹槽（上暗下亮，模拟注塑阴刻）。
fn draw_molded_groove(
    canvas: &mut Canvas,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    r: i32,
    shadow_col: u32,
    highlight_col: u32,
) {
    if w <= 2 || h <= 0 {
        return;
    }
    canvas.fill_round_rect(x, y, w, h, r, shadow_col);
    canvas.fill_rect(x + 1, y + h, (w - 2).max(1), 1, highlight_col);
}

/// 绘制卡带正面底部居中阴刻的向下插入指示箭头 `▼`（带斜边反光）。
fn draw_embossed_down_arrow(
    canvas: &mut Canvas,
    cx: i32,
    top_y: i32,
    half_w: i32,
    height: i32,
    recess_col: u32,
    rim_hi_col: u32,
) {
    let hw = half_w.max(4);
    let h = height.max(4);
    for row in 0..h {
        let span = ((hw * (h - row)) / h).max(1);
        canvas.fill_rect(cx - span, top_y + row, span * 2, 1, recess_col);
        if row + 1 < h {
            canvas.fill_rect(cx - span, top_y + row + 1, 1, 1, rim_hi_col);
            canvas.fill_rect(cx + span - 1, top_y + row + 1, 1, 1, rim_hi_col);
        }
    }
}

/// 统一绘制高质感模压卡带外壳（供有封面与无封面卡带共用），返回内陷贴纸槽矩形 `(lx, ly, lw, lh, lrad)`。
#[allow(clippy::too_many_arguments)]
fn draw_cartridge_shell(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    platform: &PlatformDef,
    profile: CartProfile,
    accent: u32,
    eff_shell: u32,
    hairline: u32,
    shadow_strength: f32,
    is_light: bool,
    ox: i32,
    oy: i32,
    cw: i32,
    ch: i32,
    sc: f32,
) -> (i32, i32, i32, i32, i32) {
    let cx = ox + cw / 2;
    let rad = (16.0 * sc).round().clamp(10.0, 20.0) as i32;

    let shell_base = if is_light {
        lerp_color(eff_shell, accent, 10)
    } else {
        lerp_color(eff_shell, accent, 16)
    };
    let shell_top = lerp_color(shell_base, 0xFFFF_FFFF, if is_light { 34 } else { 18 });
    let shell_bot = lerp_color(shell_base, 0xFF00_0000, if is_light { 16 } else { 30 });
    let shell_hi = lerp_color(shell_base, 0xFFFF_FFFF, if is_light { 70 } else { 42 });
    let shell_lo = lerp_color(shell_base, 0xFF00_0000, if is_light { 38 } else { 58 });
    let groove_dark = with_alpha(shell_lo, if is_light { 175 } else { 215 });
    let groove_hi = with_alpha(shell_hi, if is_light { 125 } else { 62 });

    if shadow_strength > 0.01 {
        canvas.draw_drop_shadow(ox, oy, cw, ch, rad, shadow_strength);
    }

    canvas.fill_round_rect(ox, oy, cw, ch, rad, shell_base);
    let top_band_h = ((ch as f32 * 0.24) as i32).max(20);
    canvas.fill_round_rect(ox + 1, oy + 1, cw - 2, top_band_h, (rad - 1).max(6), with_alpha(shell_top, 110));
    let bot_band_h = ((ch as f32 * 0.14) as i32).max(14);
    canvas.fill_round_rect(
        ox + 1,
        oy + ch - bot_band_h - 1,
        cw - 2,
        bot_band_h,
        (rad - 1).max(6),
        with_alpha(shell_bot, 125),
    );

    canvas.fill_round_rect(ox + rad / 2, oy + 2, (cw - rad).max(8), 2, 1, with_alpha(shell_hi, 165));
    canvas.fill_round_rect(ox + 6, oy + ch - 6, cw - 12, 4, 2, with_alpha(shell_lo, 175));
    canvas.stroke_round_rect(ox, oy, cw, ch, rad, hairline);
    canvas.stroke_round_rect(
        ox + 1,
        oy + 1,
        cw - 2,
        ch - 2,
        (rad - 1).max(6),
        with_alpha(shell_hi, if is_light { 85 } else { 32 }),
    );

    let plat_code = platform.id.to_uppercase();
    let header_h = match profile {
        CartProfile::WideHandheld => {
            let lip_w = (cw as f32 * 0.50) as i32;
            let lip_h = (10.0 * sc).round().max(6.0) as i32;
            canvas.fill_round_rect(cx - lip_w / 2, oy + 4, lip_w, lip_h, lip_h / 2, with_alpha(shell_hi, 95));
            draw_molded_groove(
                canvas,
                cx - lip_w / 2 + 4,
                oy + 4 + lip_h,
                (lip_w - 8).max(16),
                2,
                1,
                groove_dark,
                groove_hi,
            );

            let pill_w = ((cw as f32 * 0.42).round() as i32).clamp(24, (cw - 14).max(24));
            let pill_h = (18.0 * sc).round().clamp(10.0, 18.0) as i32;
            let pill_y = oy + (20.0 * sc).round().clamp(8.0, (ch / 4).max(8) as f32) as i32;
            canvas.fill_round_rect(cx - pill_w / 2, pill_y, pill_w, pill_h, pill_h / 2, with_alpha(shell_lo, 145));
            canvas.stroke_round_rect(
                cx - pill_w / 2,
                pill_y,
                pill_w,
                pill_h,
                pill_h / 2,
                with_alpha(shell_hi, if is_light { 115 } else { 48 }),
            );
            let emb_sz = theme.scaled_font(((11.0 * sc).round() as u16).max(8));
            canvas.draw_text_centered(
                cx,
                pill_y + (pill_h - emb_sz as i32) / 2,
                emb_sz,
                with_alpha(shell_hi, if is_light { 185 } else { 110 }),
                (pill_w - 8).max(8),
                &plat_code,
            );

            let rail_w = (10.0 * sc).round().max(3.0) as i32;
            for i in 0..2 {
                let ry = oy + (56.0 * sc) as i32 + i * (16.0 * sc).max(8.0) as i32;
                if ry + 4 < oy + ch - 16 {
                    draw_molded_groove(canvas, ox + 4, ry, rail_w, 3, 1, groove_dark, groove_hi);
                    draw_molded_groove(canvas, ox + cw - 4 - rail_w, ry, rail_w, 3, 1, groove_dark, groove_hi);
                }
            }
            ((46.0 * sc).round() as i32).clamp(16, (ch / 3).max(16))
        }
        CartProfile::ClassicHandheld => {
            let nw = (30.0 * sc).round().clamp(10.0, 30.0) as i32;
            let nh = (22.0 * sc).round().clamp(8.0, 22.0) as i32;
            canvas.fill_round_rect(ox + cw - nw - 6, oy + 6, nw, nh, 4, with_alpha(shell_lo, 165));
            canvas.stroke_round_rect(
                ox + cw - nw - 6,
                oy + 6,
                nw,
                nh,
                4,
                with_alpha(shell_hi, if is_light { 95 } else { 40 }),
            );

            let gx = ox + (18.0 * sc).round().max(6.0) as i32;
            let gw = (cw - (36.0 * sc) as i32 - nw - 4).clamp(12, (cw - nw - 12).max(12));
            for i in 0..2 {
                let gy = oy + (11.0 * sc) as i32 + i * (7.0 * sc).max(4.0) as i32;
                draw_molded_groove(canvas, gx, gy, gw, 2, 1, groove_dark, groove_hi);
            }

            let pill_w = ((cw as f32 * 0.56).round() as i32).clamp(24, (cw - 14).max(24));
            let pill_h = (19.0 * sc).round().clamp(10.0, 19.0) as i32;
            let pill_y = oy + (27.0 * sc).round().clamp(10.0, (ch / 3).max(10) as f32) as i32;
            canvas.fill_round_rect(cx - pill_w / 2, pill_y, pill_w, pill_h, pill_h / 2, with_alpha(shell_lo, 145));
            canvas.stroke_round_rect(
                cx - pill_w / 2,
                pill_y,
                pill_w,
                pill_h,
                pill_h / 2,
                with_alpha(shell_hi, if is_light { 115 } else { 48 }),
            );
            let emb_sz = theme.scaled_font(((11.0 * sc).round() as u16).max(8));
            canvas.draw_text_centered(
                cx,
                pill_y + (pill_h - emb_sz as i32) / 2,
                emb_sz,
                with_alpha(shell_hi, if is_light { 185 } else { 110 }),
                (pill_w - 8).max(8),
                &plat_code,
            );
            ((54.0 * sc).round() as i32).clamp(18, (ch / 3).max(18))
        }
        CartProfile::ConsoleCart => {
            let gx = ox + (24.0 * sc).round().max(8.0) as i32;
            let gw = (cw - (48.0 * sc) as i32).clamp(16, (cw - 16).max(16));
            for i in 0..2 {
                let gy = oy + (12.0 * sc) as i32 + i * (8.0 * sc).max(4.0) as i32;
                draw_molded_groove(canvas, gx, gy, gw, 3, 1, groove_dark, groove_hi);
            }

            let rail_w = (12.0 * sc).round().max(3.0) as i32;
            for i in 0..4 {
                let ry = oy + (56.0 * sc) as i32 + i * (16.0 * sc).max(8.0) as i32;
                if ry + 4 < oy + ch - 16 {
                    draw_molded_groove(canvas, ox + 4, ry, rail_w, 3, 1, groove_dark, groove_hi);
                    draw_molded_groove(canvas, ox + cw - 4 - rail_w, ry, rail_w, 3, 1, groove_dark, groove_hi);
                }
            }
            ((38.0 * sc).round() as i32).clamp(14, (ch / 3).max(14))
        }
    };

    let footer_h = ((32.0 * sc).round() as i32).clamp(12, (ch / 4).max(12));
    let arrow_h = (10.0 * sc).round().clamp(4.0, 11.0) as i32;
    let arrow_hw = (10.0 * sc).round().clamp(4.0, 12.0) as i32;
    let arrow_y = oy + ch - footer_h + (footer_h - arrow_h) / 2 - 1;
    draw_embossed_down_arrow(
        canvas,
        cx,
        arrow_y,
        arrow_hw,
        arrow_h,
        with_alpha(shell_lo, if is_light { 165 } else { 210 }),
        with_alpha(shell_hi, if is_light { 110 } else { 52 }),
    );
    let guide_y = arrow_y + arrow_h / 2;
    let guide_w = ((cw as f32 * 0.16) as i32).max(6);
    let guide_gap = arrow_hw + (14.0 * sc).max(5.0) as i32;
    if cx - guide_gap - guide_w > ox + 4 {
        draw_molded_groove(canvas, cx - guide_gap - guide_w, guide_y, guide_w, 2, 1, groove_dark, groove_hi);
        draw_molded_groove(canvas, cx + guide_gap, guide_y, guide_w, 2, 1, groove_dark, groove_hi);
    }

    let side_pad = match profile {
        CartProfile::ConsoleCart => ((22.0 * sc).round() as i32).clamp(6, 22),
        _ => ((18.0 * sc).round() as i32).clamp(6, 18),
    };
    let lx = ox + side_pad;
    let ly = oy + header_h;
    let lw = (cw - side_pad * 2).max(24);
    let lh = (ch - header_h - footer_h).max(24);
    let lrad = (10.0 * sc).round().clamp(4.0, 12.0) as i32;

    canvas.fill_round_rect(
        lx - 2,
        ly - 2,
        lw + 4,
        lh + 4,
        lrad + 2,
        with_alpha(shell_lo, if is_light { 185 } else { 225 }),
    );
    canvas.fill_rect(
        lx + lrad,
        ly + lh + 2,
        (lw - lrad * 2).max(1),
        1,
        with_alpha(shell_hi, if is_light { 135 } else { 58 }),
    );

    (lx, ly, lw, lh, lrad)
}

/// 统一绘制真实光盘的三层中心盘毂（金属夹紧环 + 透明聚碳酸酯内圈 + 立体轴孔）。
#[allow(clippy::too_many_arguments)]
fn draw_disc_center_hub(
    canvas: &mut Canvas,
    cx: i32,
    cy: i32,
    inner_ring_r: i32,
    hole_r: i32,
    accent: u32,
    hub_bg: u32,
    hairline: u32,
    is_light: bool,
) {
    let clamp_r = inner_ring_r + 6;
    canvas.fill_circle(cx, cy, clamp_r, with_alpha(0x0000_0000, if is_light { 52 } else { 110 }));
    canvas.stroke_circle(
        cx,
        cy,
        clamp_r,
        with_alpha(0x00FF_FFFF, if is_light { 145 } else { 78 }),
    );
    canvas.stroke_circle(cx, cy, inner_ring_r + 3, with_alpha(accent, 145));

    let poly_bg = if is_light {
        lerp_color(hub_bg, 0xFFE8_ECEF, 72)
    } else {
        lerp_color(hub_bg, 0xFF1A_202C, 65)
    };
    canvas.fill_circle(cx, cy, inner_ring_r, poly_bg);
    canvas.stroke_circle(
        cx,
        cy,
        inner_ring_r,
        with_alpha(0x00FF_FFFF, if is_light { 120 } else { 58 }),
    );
    let stacking_r = (inner_ring_r - 7).max(hole_r + 3);
    canvas.stroke_circle(cx, cy, stacking_r, hairline);
    canvas.stroke_circle(
        cx,
        cy,
        (stacking_r - 2).max(hole_r + 2),
        with_alpha(0x0000_0000, if is_light { 42 } else { 95 }),
    );

    canvas.fill_circle(
        cx,
        cy,
        hole_r,
        if is_light { 0xFFE6_E1D6 } else { 0xFF0A_0C11 },
    );
    canvas.stroke_circle(cx, cy, hole_r, with_alpha(0x00FF_FFFF, if is_light { 130 } else { 76 }));
    canvas.stroke_circle(cx, cy, (hole_r + 1).min(stacking_r), with_alpha(0x0000_0000, 95));
}

/// 现代移植平台（PortMaster / DOS / ScummVM / Flash）有封面时的极简亚克力收藏盒渲染。
#[allow(clippy::too_many_arguments)]
fn render_modern_port_cover(
    canvas: &mut Canvas,
    img: &DecodedImage,
    accent: u32,
    eff_shell: u32,
    hairline: u32,
    shadow_strength: f32,
    is_light: bool,
    cx: i32,
    cy: i32,
    pad_w: i32,
    pad_h: i32,
) {
    // 支持 2:3 竖版 Steam 封面、1:1 方图与 16:9 横幅自适应铺满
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
    let ox = cx - cw / 2;
    let oy = cy - ch / 2;
    let rad = (14.0 * sc).round().clamp(8.0, 16.0) as i32;
    let bezel = (7.0 * sc).round().clamp(5.0, 9.0) as i32;

    let frame_bg = lerp_color(eff_shell, accent, if is_light { 12 } else { 18 });
    let frame_hi = lerp_color(frame_bg, 0xFFFF_FFFF, if is_light { 60 } else { 42 });

    if shadow_strength > 0.01 {
        canvas.draw_drop_shadow(ox, oy, cw, ch, rad, shadow_strength);
    }
    // 亚克力薄边框外壳
    canvas.fill_round_rect(ox, oy, cw, ch, rad, frame_bg);
    canvas.stroke_round_rect(ox, oy, cw, ch, rad, hairline);
    canvas.stroke_round_rect(
        ox + 1,
        oy + 1,
        cw - 2,
        ch - 2,
        (rad - 1).max(6),
        with_alpha(frame_hi, if is_light { 110 } else { 44 }),
    );

    // 完整无遮挡的圆角封面画布 + 顶部微弱玻璃反光条
    let ix = ox + bezel;
    let iy = oy + bezel;
    let iw = (cw - bezel * 2).max(40);
    let ih = (ch - bezel * 2).max(40);
    let irad = (rad - 4).max(5);
    canvas.draw_image_round_cover(img, ix, iy, iw, ih, irad);
    canvas.fill_round_rect(
        ix + 10,
        iy + 3,
        (iw - 20).max(8),
        3,
        1,
        with_alpha(0x00FF_FFFF, if is_light { 70 } else { 42 }),
    );
    canvas.stroke_round_rect(ix, iy, iw, ih, irad, with_alpha(accent, 115));
}

/// 现代移植平台（PortMaster / DOS / ScummVM / Flash）无封面时的极简现代典藏盒渲染。
#[allow(clippy::too_many_arguments)]
fn render_modern_port_tactile(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    platform: &PlatformDef,
    title: &str,
    accent: u32,
    shell_bg: u32,
    label_bg: u32,
    hairline: u32,
    shadow_strength: f32,
    is_light: bool,
    cx: i32,
    cy: i32,
    pad_w: i32,
    pad_h: i32,
) {
    let sc = (pad_w as f32 / 276.0).min(pad_h as f32 / 336.0).min(1.26);
    let cw = ((276.0 * sc).round() as i32).clamp(84.min(pad_w), pad_w.max(84));
    let ch = ((336.0 * sc).round() as i32).clamp(84.min(pad_h), pad_h.max(84));
    let ox = cx - cw / 2;
    let oy = cy - ch / 2;
    let rad = (16.0 * sc).round().clamp(10.0, 18.0) as i32;

    let card_bg = if is_light {
        lerp_color(0xFFF6_F3EC, accent, 8)
    } else {
        lerp_color(lerp_color(label_bg, 0xFF0C_101A, 54), accent, 14)
    };
    let card_deep = if is_light {
        lerp_color(card_bg, accent, 14)
    } else {
        lerp_color(card_bg, 0xFF05_070C, 44)
    };
    let outer_rim = lerp_color(shell_bg, accent, if is_light { 16 } else { 22 });
    let txt_col = contrast_text(card_bg);
    let muted_col = lerp_color(txt_col, card_bg, if is_light { 112 } else { 104 });
    let badge_fg = contrast_text(accent);

    if shadow_strength > 0.01 {
        canvas.draw_drop_shadow(ox, oy, cw, ch, rad, shadow_strength);
    }

    // 薄亚克力外框 + 内层磨砂收藏卡面
    canvas.fill_round_rect(ox, oy, cw, ch, rad, outer_rim);
    let inset = (6.0 * sc).round().clamp(3.0, 8.0) as i32;
    let ix = ox + inset;
    let iy = oy + inset;
    let iw = (cw - inset * 2).max(24);
    let ih = (ch - inset * 2).max(24);
    let irad = (rad - 4).max(4);
    canvas.fill_round_rect(ix, iy, iw, ih, irad, card_bg);
    let bot_h = (ih as f32 * 0.34) as i32;
    canvas.fill_round_rect(ix, iy + ih - bot_h, iw, bot_h, irad, with_alpha(card_deep, 130));
    canvas.fill_rect(ix, iy + ih - bot_h, iw, irad.min(bot_h), with_alpha(card_deep, 130));

    // 顶部精致主题色细条（取代旧版厚横幅与街机灯箱）
    let bar_h = (5.0 * sc).round().max(3.0) as i32;
    canvas.fill_round_rect(ix + 14, iy + 10, iw - 28, bar_h, bar_h / 2, accent);

    // 确定性点阵/圆弧微底纹
    let h_val = fnv1a_hash(title);
    let motif = with_alpha(accent, if is_light { 24 } else { 22 });
    let step = (10.0 * sc).round().max(6.0) as i32;
    let gx0 = ix + iw - (56.0 * sc) as i32;
    let gy0 = iy + (48.0 * sc) as i32;
    for r in 0..3 {
        for c in 0..4 {
            if ((r + c + (h_val as i32)) & 1) == 0 {
                canvas.fill_circle(gx0 + c * step, gy0 + r * step, 1, motif);
            }
        }
    }

    // 顶部信息栏：平台胶囊 + 专属编号（如 PM-7F2A）
    let top_y = iy + 10 + bar_h + (12.0 * sc).max(8.0) as i32;
    let plat_code = platform.id.to_uppercase();
    let code_sz = theme.scaled_font(((12.0 * sc).round() as u16).max(10));
    let pill_h = (21.0 * sc).round().max(16.0) as i32;
    let pill_w = (canvas.measure_text(code_sz, &plat_code) + 18).min(iw / 2);
    canvas.fill_round_rect(ix + 14, top_y, pill_w, pill_h, 6, with_alpha(accent, 232));
    canvas.draw_text_centered(
        ix + 14 + pill_w / 2,
        top_y + (pill_h - code_sz as i32) / 2,
        code_sz,
        badge_fg,
        pill_w - 6,
        &plat_code,
    );

    let serial = format!("{}-{:04X}", media_serial_prefix(&platform.id), h_val & 0xFFFF);
    let ser_sz = theme.scaled_font(((11.0 * sc).round() as u16).max(9));
    let ser_w = canvas.measure_text(ser_sz, &serial);
    if iw - 28 > pill_w + ser_w + 10 {
        canvas.draw_text(
            ix + iw - 14 - ser_w,
            top_y + (pill_h - ser_sz as i32) / 2,
            ser_sz,
            muted_col,
            ser_w + 4,
            &serial,
        );
    }

    // 中部大留白主标题（最多 3 行）
    let footer_h = (36.0 * sc).round().max(24.0) as i32;
    let title_top = top_y + pill_h + (14.0 * sc).max(8.0) as i32;
    let title_h = (iy + ih - footer_h - title_top).max(32);
    let title_sz = theme.scaled_font(((22.0 * sc).round() as u16).max(14));
    canvas.draw_text_centered_wrapped(
        cx,
        title_top + (title_h as f32 * 0.22) as i32,
        title_sz,
        (7.0 * sc).max(3.0) as i32,
        txt_col,
        iw - 28,
        3,
        title,
    );

    // 底部极简尾栏
    let rule_y = iy + ih - footer_h;
    canvas.fill_rect(ix + 14, rule_y, iw - 28, 1, with_alpha(accent, 72));
    let sub_sz = theme.scaled_font(((13.0 * sc).round() as u16).max(10));
    canvas.draw_text_centered(
        cx,
        rule_y + (footer_h - sub_sz as i32) / 2,
        sub_sz,
        muted_col,
        iw - 28,
        &platform.name,
    );

    canvas.stroke_round_rect(ox, oy, cw, ch, rad, hairline);
    canvas.stroke_round_rect(ix, iy, iw, ih, irad, with_alpha(0x00FF_FFFF, if is_light { 95 } else { 36 }));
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
    let pad_w = (w - 8).max(72);
    let pad_h = (h - 8).max(72);
    let plat_code = platform.id.to_uppercase();
    let badge_fg = contrast_text(eff_accent);

    if is_modern_port_platform(platform) {
        render_modern_port_cover(
            canvas,
            img,
            eff_accent,
            eff_shell,
            hairline,
            shadow_strength,
            is_light,
            cx,
            cy,
            pad_w,
            pad_h,
        );
        return;
    }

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
                .min(1.26);
            let cw = ((base_w as f32 * sc).round() as i32).clamp(84.min(pad_w), pad_w.max(84));
            let ch = ((base_h as f32 * sc).round() as i32).clamp(84.min(pad_h), pad_h.max(84));
            let ox = cx - cw / 2;
            let oy = cy - ch / 2;

            let (lx, ly, lw, lh, lrad) = draw_cartridge_shell(
                canvas,
                theme,
                platform,
                profile,
                eff_accent,
                eff_shell,
                hairline,
                shadow_strength,
                is_light,
                ox,
                oy,
                cw,
                ch,
                sc,
            );
            canvas.draw_image_round_cover(img, lx, ly, lw, lh, lrad);
            canvas.fill_rect(lx + lrad, ly, (lw - lrad * 2).max(1), 2, with_alpha(0x0000_0000, 95));
            canvas.stroke_round_rect(lx, ly, lw, lh, lrad, with_alpha(0x00FF_FFFF, 46));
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

            draw_disc_center_hub(
                canvas,
                cx,
                cy,
                inner_ring_r,
                hole_r,
                eff_accent,
                eff_label,
                hairline,
                is_light,
            );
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
    let pad_w = (w - 8).max(72);
    let pad_h = (h - 8).max(72);
    let plat_code = platform.id.to_uppercase();
    let badge_fg = contrast_text(accent);

    if is_modern_port_platform(platform) {
        render_modern_port_tactile(
            canvas,
            theme,
            platform,
            title,
            accent,
            shell_bg,
            label_bg,
            hairline,
            shadow_strength,
            is_light,
            cx,
            cy,
            pad_w,
            pad_h,
        );
        return;
    }

    match platform.media_type {
        MediaType::Cart => {
            let profile = cart_profile(&platform.id);
            let (base_w, base_h) = match profile {
                CartProfile::WideHandheld => (328, 260),
                CartProfile::ClassicHandheld => (264, 324),
                CartProfile::ConsoleCart => (284, 326),
            };
            let sc = (pad_w as f32 / base_w as f32)
                .min(pad_h as f32 / base_h as f32)
                .min(1.26);
            let cw = ((base_w as f32 * sc).round() as i32).clamp(84.min(pad_w), pad_w.max(84));
            let ch = ((base_h as f32 * sc).round() as i32).clamp(84.min(pad_h), pad_h.max(84));
            let ox = cx - cw / 2;
            let oy = cy - ch / 2;

            let (lx, ly, lw, lh, lrad) = draw_cartridge_shell(
                canvas,
                theme,
                platform,
                profile,
                accent,
                shell_bg,
                hairline,
                shadow_strength,
                is_light,
                ox,
                oy,
                cw,
                ch,
                sc,
            );

            let sticker_bg = if is_light {
                lerp_color(0xFFF6_F3EC, accent, 8)
            } else {
                lerp_color(lerp_color(label_bg, 0xFF0C_101A, 56), accent, 14)
            };
            let sticker_bg_deep = if is_light {
                lerp_color(sticker_bg, accent, 14)
            } else {
                lerp_color(sticker_bg, 0xFF05_070C, 42)
            };
            let sticker_txt = contrast_text(sticker_bg);
            let sticker_muted = lerp_color(sticker_txt, sticker_bg, if is_light { 115 } else { 105 });

            canvas.fill_round_rect(lx, ly, lw, lh, lrad, sticker_bg);
            let lower_h = (lh as f32 * 0.36) as i32;
            canvas.fill_round_rect(
                lx,
                ly + lh - lower_h,
                lw,
                lower_h,
                lrad,
                with_alpha(sticker_bg_deep, 130),
            );
            canvas.fill_rect(lx, ly + lh - lower_h, lw, lrad.min(lower_h), with_alpha(sticker_bg_deep, 130));

            // 经典左侧垂直主色装帧脊带
            let spine_w = (16.0 * sc).round().clamp(10.0, 20.0) as i32;
            canvas.fill_round_rect(lx, ly, spine_w + lrad, lh, lrad, accent);
            canvas.fill_rect(lx + spine_w, ly, lrad + 2, lh, sticker_bg);
            let trim_col = with_alpha(accent, if is_light { 115 } else { 150 });
            canvas.fill_rect(lx + spine_w + 3, ly + 8, 2, (lh - 16).max(8), trim_col);
            let dot_r = (3.0 * sc).round().max(2.0) as i32;
            canvas.fill_circle(lx + spine_w / 2, ly + (18.0 * sc).max(12.0) as i32, dot_r, with_alpha(badge_fg, 200));

            // 确定性复古印刷几何底纹（3 种克制变体）
            let h_val = fnv1a_hash(title);
            let content_x = lx + spine_w + (10.0 * sc).round().max(6.0) as i32;
            let content_w = (lx + lw - content_x - (10.0 * sc).round().max(6.0) as i32).max(40);
            let content_cx = content_x + content_w / 2;
            let motif_col = with_alpha(accent, if is_light { 26 } else { 22 });
            let motif_col_soft = with_alpha(sticker_txt, if is_light { 16 } else { 14 });
            match h_val % 3 {
                0 => {
                    let mcx = lx + lw - (22.0 * sc) as i32;
                    let mcy = ly + (36.0 * sc) as i32;
                    for k in 0..3 {
                        let rr = ((18 + k * 14) as f32 * sc).round().max(10.0) as i32;
                        if mcx - rr > content_x && mcy + rr < ly + lh - 16 {
                            canvas.stroke_circle(mcx, mcy, rr, if k == 0 { motif_col } else { motif_col_soft });
                        }
                    }
                }
                1 => {
                    let bar_y0 = ly + (36.0 * sc) as i32;
                    for k in 0..3 {
                        let bw = ((54 - k * 12) as f32 * sc).round().max(16.0) as i32;
                        let by = bar_y0 + k * (6.0 * sc).max(4.0) as i32;
                        canvas.fill_round_rect(
                            lx + lw - 12 - bw,
                            by,
                            bw,
                            2,
                            1,
                            if k == 0 { motif_col } else { motif_col_soft },
                        );
                    }
                }
                _ => {
                    let gx0 = lx + lw - (46.0 * sc) as i32;
                    let gy0 = ly + lh - (46.0 * sc) as i32;
                    let step = (8.0 * sc).round().max(5.0) as i32;
                    for r in 0..2 {
                        for c in 0..4 {
                            canvas.fill_circle(gx0 + c * step, gy0 + r * step, 1, motif_col);
                        }
                    }
                }
            }

            // 顶部信息栏：紧凑平台徽标胶囊 + 右侧原厂货号
            let top_y = ly + (11.0 * sc).round().max(8.0) as i32;
            let code_sz = theme.scaled_font(((12.0 * sc).round() as u16).max(10));
            let pill_h = (20.0 * sc).round().max(16.0) as i32;
            let pill_w = (canvas.measure_text(code_sz, &plat_code) + 16).min(content_w / 2);
            canvas.fill_round_rect(content_x, top_y, pill_w, pill_h, 5, with_alpha(accent, 232));
            canvas.draw_text_centered(
                content_x + pill_w / 2,
                top_y + (pill_h - code_sz as i32) / 2,
                code_sz,
                badge_fg,
                pill_w - 6,
                &plat_code,
            );

            let serial = format!("{}-{:04X}", media_serial_prefix(&platform.id), h_val & 0xFFFF);
            let ser_sz = theme.scaled_font(((11.0 * sc).round() as u16).max(9));
            let ser_w = canvas.measure_text(ser_sz, &serial);
            if content_w > pill_w + ser_w + 10 {
                canvas.draw_text(
                    content_x + content_w - ser_w,
                    top_y + (pill_h - ser_sz as i32) / 2,
                    ser_sz,
                    sticker_muted,
                    ser_w + 4,
                    &serial,
                );
            }

            // 中部主标题
            let footer_band_h = (32.0 * sc).round().max(22.0) as i32;
            let title_area_top = top_y + pill_h + (8.0 * sc).max(5.0) as i32;
            let title_area_bot = ly + lh - footer_band_h;
            let title_area_h = (title_area_bot - title_area_top).max(28);
            let title_sz = theme.scaled_font(((21.0 * sc).round() as u16).max(13));
            let line_gap = (6.0 * sc).max(3.0) as i32;
            let max_lines = if title_area_h >= (title_sz as i32 + line_gap) * 3 { 3 } else { 2 };
            let title_y = title_area_top + (title_area_h as f32 * 0.22) as i32;
            canvas.draw_text_centered_wrapped(
                content_cx,
                title_y,
                title_sz,
                line_gap,
                sticker_txt,
                content_w - 6,
                max_lines,
                title,
            );

            // 底部装帧尾栏
            let rule_y = ly + lh - footer_band_h;
            canvas.fill_rect(
                content_x,
                rule_y,
                content_w,
                1,
                with_alpha(accent, if is_light { 75 } else { 65 }),
            );
            let sub_sz = theme.scaled_font(((13.0 * sc).round() as u16).max(10));
            canvas.draw_text_centered(
                content_cx,
                rule_y + (footer_band_h - sub_sz as i32) / 2,
                sub_sz,
                sticker_muted,
                content_w - 4,
                &platform.name,
            );

            canvas.fill_rect(lx + lrad, ly, (lw - lrad * 2).max(1), 2, with_alpha(0x0000_0000, if is_light { 38 } else { 95 }));
            canvas.stroke_round_rect(
                lx,
                ly,
                lw,
                lh,
                lrad,
                with_alpha(0x00FF_FFFF, if is_light { 90 } else { 36 }),
            );
        }
        MediaType::Disc => {
            let max_r = (pad_w.min(pad_h) / 2).clamp(32, 188);
            let sc = max_r as f32 / 168.0;
            let inner_ring_r = ((46.0 * sc).round() as i32).clamp(10, (max_r / 2).max(10));
            let hole_r = ((18.0 * sc).round() as i32).clamp(4, (inner_ring_r / 2).max(4));

            let rim_col = if is_light {
                lerp_color(shell_bg, 0xFFD6_DCE4, 65)
            } else {
                lerp_color(shell_bg, 0xFF28_3040, 48)
            };
            let print_bg = if is_light {
                lerp_color(0xFFF3_F1EB, accent, 10)
            } else {
                lerp_color(lerp_color(label_bg, 0xFF0D_111B, 52), accent, 16)
            };
            let print_txt = contrast_text(print_bg);
            let print_muted = lerp_color(print_txt, print_bg, if is_light { 112 } else { 102 });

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

            canvas.fill_circle(cx, cy, max_r, rim_col);
            let print_r = (max_r - 6).max(inner_ring_r + 12);
            canvas.fill_circle(cx, cy, print_r, print_bg);

            // 双层主题色丝印环 + 精密轨道环
            canvas.stroke_circle(cx, cy, max_r, hairline);
            canvas.stroke_circle(
                cx,
                cy,
                max_r - 2,
                with_alpha(0x00FF_FFFF, if is_light { 130 } else { 52 }),
            );
            canvas.stroke_circle(cx, cy, print_r, with_alpha(accent, 215));
            canvas.stroke_circle(cx, cy, (print_r - 2).max(inner_ring_r + 8), with_alpha(accent, 110));
            canvas.stroke_circle(
                cx,
                cy,
                (print_r - 9).max(inner_ring_r + 6),
                with_alpha(print_txt, if is_light { 24 } else { 22 }),
            );
            let mid_r = (print_r + inner_ring_r) / 2;
            canvas.stroke_circle(cx, cy, mid_r, with_alpha(accent, if is_light { 34 } else { 30 }));

            // 9 点 / 3 点钟方向中轴丝印细线
            let axis_x_left = cx - print_r + (14.0 * sc) as i32;
            let axis_w = (print_r - inner_ring_r - (24.0 * sc) as i32).max(12);
            let axis_col = with_alpha(accent, if is_light { 95 } else { 110 });
            canvas.fill_rect(axis_x_left, cy, axis_w, 2, axis_col);
            canvas.fill_rect(cx + inner_ring_r + (10.0 * sc) as i32, cy, axis_w, 2, axis_col);

            draw_disc_center_hub(
                canvas,
                cx,
                cy,
                inner_ring_r,
                hole_r,
                accent,
                label_bg,
                hairline,
                is_light,
            );

            // 顶部平台徽标胶囊 + 原厂光盘货号
            let h_val = fnv1a_hash(title);
            let serial = format!("{}-{:04X}", media_serial_prefix(&platform.id), h_val & 0xFFFF);
            let code_sz = theme.scaled_font(((14.0 * sc).round() as u16).max(10));
            let pill_w = (canvas.measure_text(code_sz, &plat_code) + 22).min(print_r);
            let pill_h = (23.0 * sc).round().max(18.0) as i32;
            let pill_y = cy - (print_r as f32 * 0.72) as i32;
            canvas.fill_round_rect(
                cx - pill_w / 2,
                pill_y,
                pill_w,
                pill_h,
                pill_h / 2,
                with_alpha(accent, 232),
            );
            canvas.draw_text_centered(
                cx,
                pill_y + (pill_h - code_sz as i32) / 2,
                code_sz,
                badge_fg,
                pill_w - 8,
                &plat_code,
            );

            let ser_sz = theme.scaled_font(((11.0 * sc).round() as u16).max(9));
            let ser_y = pill_y + pill_h + (6.0 * sc).max(3.0) as i32;
            if ser_y + ser_sz as i32 <= cy - inner_ring_r - 8 {
                canvas.draw_text_centered(cx, ser_y, ser_sz, print_muted, print_r, &serial);
            }

            // 下半盘面：2 行主标题 + 平台全称
            let title_sz = theme.scaled_font(((19.0 * sc).round() as u16).max(12));
            let title_y = cy + inner_ring_r + (12.0 * sc).max(7.0) as i32;
            canvas.draw_text_centered_wrapped(
                cx,
                title_y,
                title_sz,
                (5.0 * sc).max(2.0) as i32,
                print_txt,
                (print_r as f32 * 1.38) as i32,
                2,
                title,
            );

            let sub_sz = theme.scaled_font(((11.0 * sc).round() as u16).max(9));
            let sub_y = cy + print_r - (26.0 * sc).max(18.0) as i32;
            if sub_y > title_y + title_sz as i32 + 4 {
                canvas.draw_text_centered(
                    cx,
                    sub_y,
                    sub_sz,
                    print_muted,
                    (print_r as f32 * 1.05) as i32,
                    &platform.name,
                );
            }
        }
        MediaType::Arcade => {
            let sc = (pad_w as f32 / 364.0).min(pad_h as f32 / 292.0).min(1.22);
            let cw = ((364.0 * sc).round() as i32).clamp(84.min(pad_w), pad_w.max(84));
            let ch = ((292.0 * sc).round() as i32).clamp(72.min(pad_h), pad_h.max(72));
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

/// 根据完整 `PlatformDef` 绘制平台介质图标；对 `ports`/`portmaster`/`flash`/`dos`/`scummvm`
/// 渲染极简现代收藏盒图标（圆角外框 + 顶部色条 + 居中三角/菱形点），其余平台委托 `render_platform_media_badge`。
pub fn render_platform_media_badge_for_platform(
    canvas: &mut Canvas,
    platform: &PlatformDef,
    x: i32,
    y: i32,
    size: i32,
    primary: u32,
    secondary: u32,
) {
    if size < 14 {
        return;
    }
    if is_modern_port_platform(platform) {
        let cx = x + size / 2;
        let cy = y + size / 2;
        let cw = (size as f32 * 0.78).round() as i32;
        let ch = (size as f32 * 0.90).round() as i32;
        let ox = cx - cw / 2;
        let oy = cy - ch / 2;
        let r = (size / 7).clamp(3, 6);
        canvas.fill_round_rect(ox, oy, cw, ch, r, secondary);
        canvas.fill_round_rect(ox, oy, cw, ch, r, with_alpha(primary, 36));
        canvas.stroke_round_rect(ox, oy, cw, ch, r, with_alpha(primary, 195));
        // 顶部 2px 主题色条
        let bar_w = (cw - 8).max(8);
        canvas.fill_round_rect(cx - bar_w / 2, oy + 4, bar_w, 2, 1, primary);
        // 居中极简播放三角（现代应用/移植启动感）
        let tri_h = (size / 4).clamp(6, 12);
        let tri_y0 = cy - tri_h / 2 + 1;
        let tri_x0 = cx - tri_h / 3;
        for row in 0..tri_h {
            let dist = (row - tri_h / 2).abs();
            let span = (tri_h / 2 - dist + 1).max(1);
            canvas.fill_rect(tri_x0, tri_y0 + row, span + 1, 1, primary);
        }
        return;
    }
    render_platform_media_badge(canvas, platform.media_type, x, y, size, primary, secondary);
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
    fn tactile_no_cover_cart_disc_and_ports_render_distinct_labels() {
        let mut canvas = Canvas::new();
        let theme = ThemeScheme::editorial_dark();
        let stage = (566, 74, 426, 376);
        let bg = 0xFF0D_1016u32;

        // Different titles produce distinct artwork / serial rendering for gba, ps1, ports
        for plat in [
            mock_platform("gba", "Game Boy Advance", MediaType::Cart, "#6366F1"),
            mock_platform("ps1", "PlayStation", MediaType::Disc, "#38BDF8"),
            mock_platform("ports", "PortMaster", MediaType::Arcade, "#22C55E"),
        ] {
            canvas.pixels.fill(bg);
            render_tactile_media(
                &mut canvas,
                &theme,
                &plat,
                "星露谷物语",
                0xFF38_BDF8,
                0xFF13_1720,
                0xFF1B_212E,
                0xFFF4_F6FA,
                0xFF8B_96AC,
                0x24FF_FFFF,
                0.35,
                false,
                stage.0,
                stage.1,
                stage.2,
                stage.3,
            );
            let first = canvas.pixels.clone();

            canvas.pixels.fill(bg);
            render_tactile_media(
                &mut canvas,
                &theme,
                &plat,
                "小丑牌 Balatro",
                0xFF38_BDF8,
                0xFF13_1720,
                0xFF1B_212E,
                0xFFF4_F6FA,
                0xFF8B_96AC,
                0x24FF_FFFF,
                0.35,
                false,
                stage.0,
                stage.1,
                stage.2,
                stage.3,
            );
            let diff = first
                .iter()
                .zip(canvas.pixels.iter())
                .filter(|(a, b)| a != b)
                .count();
            assert!(
                diff > 100,
                "expected distinct rendered pixels for different titles on {} (diff={diff})",
                plat.id
            );
        }

        // Modern ports cover adapts to portrait / square / landscape within stage bounds
        let ports = mock_platform("ports", "PortMaster", MediaType::Arcade, "#22C55E");
        let marker = 0xFF10_B981u32;
        let mut spans = Vec::new();
        for &(cw, ch) in &[(200usize, 300usize), (256, 256), (320, 180)] {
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
                &ports,
                "Port Test",
                Some(&cover),
                0.0,
                0xFF22_C55E,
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
            let (mut min_x, mut max_x, mut min_y, mut max_y) =
                (usize::MAX, 0usize, usize::MAX, 0usize);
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
            assert!(count > 4000, "ports cover pixels missing for {cw}x{ch}");
            assert!(
                min_x >= stage.0 as usize
                    && max_x < (stage.0 + stage.2) as usize
                    && min_y >= stage.1 as usize
                    && max_y < (stage.1 + stage.3) as usize,
                "ports cover out of bounds for {cw}x{ch}: ({min_x}..={max_x}, {min_y}..={max_y})"
            );
            spans.push((max_x - min_x + 1) as f32 / (max_y - min_y + 1) as f32);
        }
        assert!(
            spans[0] < spans[1] && spans[1] < spans[2],
            "expected adaptive aspect ratio portrait < square < landscape for ports, got {:?}",
            spans
        );
    }

    #[test]
    fn badge_for_platform_and_small_grid_cell_render_cleanly() {
        let mut canvas = Canvas::new();
        let theme = ThemeScheme::editorial_dark();
        let ports = mock_platform("ports", "PortMaster", MediaType::Arcade, "#22C55E");
        let gba = mock_platform("gba", "Game Boy Advance", MediaType::Cart, "#6366F1");
        let ps1 = mock_platform("ps1", "PlayStation", MediaType::Disc, "#38BDF8");
        let neogeo = mock_platform("neogeo", "Neo Geo", MediaType::Arcade, "#F59E0B");

        // Modern ports badge differs from arcade badge
        canvas.pixels.fill(0xFF10_141C);
        render_platform_media_badge_for_platform(&mut canvas, &ports, 100, 100, 38, 0xFF22_C55E, 0xFF1B_212E);
        let ports_buf = canvas.pixels.clone();
        assert!(ports_buf.iter().filter(|&&p| p != 0xFF10_141C).count() > 80);

        canvas.pixels.fill(0xFF10_141C);
        render_platform_media_badge_for_platform(&mut canvas, &neogeo, 100, 100, 38, 0xFF22_C55E, 0xFF1B_212E);
        assert_ne!(ports_buf, canvas.pixels, "ports badge should differ from arcade badge");

        // Small Grid card size (96x112) must not panic or overflow stage bounds
        let (gx, gy, gw, gh) = (120i32, 120i32, 96i32, 112i32);
        let bg = 0xFF0D_1016u32;
        for plat in [&gba, &ps1, &neogeo, &ports] {
            canvas.pixels.fill(bg);
            render_tactile_media(
                &mut canvas,
                &theme,
                plat,
                "小卡测试",
                0xFF38_BDF8,
                0xFF13_1720,
                0xFF1B_212E,
                0xFFF4_F6FA,
                0xFF8B_96AC,
                0x24FF_FFFF,
                0.0,
                false,
                gx,
                gy,
                gw,
                gh,
            );
            let mut changed = 0usize;
            for y in 0..crate::canvas::SCREEN_H {
                for x in 0..crate::canvas::SCREEN_W {
                    if canvas.pixels[y * crate::canvas::SCREEN_W + x] != bg {
                        changed += 1;
                        assert!(
                            x >= (gx - 4) as usize
                                && x < (gx + gw + 4) as usize
                                && y >= (gy - 4) as usize
                                && y < (gy + gh + 4) as usize,
                            "small grid render overflowed for {} at ({x},{y}) for rect ({gx},{gy},{gw},{gh})",
                            plat.id
                        );
                    }
                }
            }
            assert!(changed > 500, "small grid render drew too few pixels for {}", plat.id);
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
