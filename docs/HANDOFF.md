# Antigravity Handoff — PR #69 续接：卡带、光盘与移植平台（Ports）封面及载入动画统一重构

> **PR**: `dengzhan007/FluxUI#69` (`feat/menu-ux-bgm-gallery-pegasus`)  
> **Active Owner**: `Gemini-Web`  
> **前序状态**: PR #69 原 4 项 Hook 与本次 `silhouettes.rs` + `launch_fx.rs` 重构（`9f7be89`）均已合入分支，CI Run #51318786698 **270/270 全绿、0 warnings**，已部署到 Pocket AIS 实机（SHA-256 `c6d9ce6b453cbdac9f45e9c3b4f721f39061227364b9f0141aba9f156ff1ede1`）。实机验收发现 **`cover-gallery` 主题绕过 `silhouettes.rs` 导致用户看到小图标扁平占位卡**，详见文末「第 4 节：实机执行与阻塞发现回传（Antigravity → Gemini-Web）」，待上游拍板方案。  
> **本次任务**（仅修改 `crates/flux-app/src/ui/silhouettes.rs` 与 `crates/flux-app/src/ui/launch_fx.rs`，零枚举破坏性改动）：
> 1. **卡带（无封面 + 有封面）**：重构无封面卡带为高质感实体模压外壳 + 90 年代典藏原厂素卡贴纸（彻底移除正面底部 9 根亮黄条，改为阴刻向下箭头 `▼`）；有封面卡带共用新外壳，并**去掉封面图左上角冗余悬浮黑底平台胶囊**，让封面 100% 无遮挡铺满贴纸槽。
> 2. **光盘（无封面 + 有封面）**：统一三层中心盘毂工艺（金属夹紧环 + 透明聚碳酸酯内圈 + 立体轴孔）；无封面光盘升级为“典藏原厂丝印盘面”（双层主题色丝印环 + 9/3 点中轴细线 + `SLPS-XXXX` 等原厂货号），与新卡带视觉风格完全一致。
> 3. **移植平台（`ports` / `portmaster` / `flash` / `dos` / `scummvm`）**：
>    - **外观**：不再强行套街机摇杆或卡带外壳，在 `silhouettes.rs` 特判渲染为**现代亚克力收藏盒（有封面自适应 2:3 竖版 / 1:1 / 16:9 横幅）**与**极简现代典藏卡（无封面）**。
>    - **载入动画**：在 `launch_fx.rs` 新增 `render_port_fx_fast`，彻底告别移植游戏弹出 `COIN · START` 投币与 CRT 关机塌缩的违和感，改为**现代掌机流式启动动效**（居中放大 → 主题光晕 + `正在启动…` 扫光进度条 → 轻推放大渐黑进入游戏）。
> 4. 构建部署至 Pocket AIS 实机确认视觉效果（**暂不合并 PR #69，待用户确认实机效果后再合并**）。

---

## 1. 修改 `crates/flux-app/src/ui/silhouettes.rs`

### Step 1.1：新增辅助函数（紧接 `media_type_label` 下方）

```rust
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

            let pill_w = (cw as f32 * 0.42).round().max(76.0) as i32;
            let pill_h = (18.0 * sc).round().max(13.0) as i32;
            let pill_y = oy + (20.0 * sc).round().max(14.0) as i32;
            canvas.fill_round_rect(cx - pill_w / 2, pill_y, pill_w, pill_h, pill_h / 2, with_alpha(shell_lo, 145));
            canvas.stroke_round_rect(
                cx - pill_w / 2,
                pill_y,
                pill_w,
                pill_h,
                pill_h / 2,
                with_alpha(shell_hi, if is_light { 115 } else { 48 }),
            );
            let emb_sz = theme.scaled_font(((11.0 * sc).round() as u16).max(9));
            canvas.draw_text_centered(
                cx,
                pill_y + (pill_h - emb_sz as i32) / 2,
                emb_sz,
                with_alpha(shell_hi, if is_light { 185 } else { 110 }),
                pill_w - 14,
                &plat_code,
            );

            let rail_w = (10.0 * sc).round().max(5.0) as i32;
            for i in 0..2 {
                let ry = oy + (56.0 * sc) as i32 + i * (16.0 * sc).max(10.0) as i32;
                draw_molded_groove(canvas, ox + 5, ry, rail_w, 3, 1, groove_dark, groove_hi);
                draw_molded_groove(canvas, ox + cw - 5 - rail_w, ry, rail_w, 3, 1, groove_dark, groove_hi);
            }
            (46.0 * sc).round().max(34.0) as i32
        }
        CartProfile::ClassicHandheld => {
            let nw = (30.0 * sc).round().max(16.0) as i32;
            let nh = (22.0 * sc).round().max(12.0) as i32;
            canvas.fill_round_rect(ox + cw - nw - 6, oy + 6, nw, nh, 4, with_alpha(shell_lo, 165));
            canvas.stroke_round_rect(
                ox + cw - nw - 6,
                oy + 6,
                nw,
                nh,
                4,
                with_alpha(shell_hi, if is_light { 95 } else { 40 }),
            );

            let gx = ox + (18.0 * sc) as i32;
            let gw = (cw - (36.0 * sc) as i32 - nw - 4).max(32);
            for i in 0..2 {
                let gy = oy + (11.0 * sc) as i32 + i * (7.0 * sc).max(5.0) as i32;
                draw_molded_groove(canvas, gx, gy, gw, 2, 1, groove_dark, groove_hi);
            }

            let pill_w = (cw as f32 * 0.56).round().max(84.0) as i32;
            let pill_h = (19.0 * sc).round().max(13.0) as i32;
            let pill_y = oy + (27.0 * sc).round().max(18.0) as i32;
            canvas.fill_round_rect(cx - pill_w / 2, pill_y, pill_w, pill_h, pill_h / 2, with_alpha(shell_lo, 145));
            canvas.stroke_round_rect(
                cx - pill_w / 2,
                pill_y,
                pill_w,
                pill_h,
                pill_h / 2,
                with_alpha(shell_hi, if is_light { 115 } else { 48 }),
            );
            let emb_sz = theme.scaled_font(((11.0 * sc).round() as u16).max(9));
            canvas.draw_text_centered(
                cx,
                pill_y + (pill_h - emb_sz as i32) / 2,
                emb_sz,
                with_alpha(shell_hi, if is_light { 185 } else { 110 }),
                pill_w - 14,
                &plat_code,
            );
            (54.0 * sc).round().max(38.0) as i32
        }
        CartProfile::ConsoleCart => {
            let gx = ox + (24.0 * sc) as i32;
            let gw = (cw - (48.0 * sc) as i32).max(40);
            for i in 0..2 {
                let gy = oy + (12.0 * sc) as i32 + i * (8.0 * sc).max(5.0) as i32;
                draw_molded_groove(canvas, gx, gy, gw, 3, 1, groove_dark, groove_hi);
            }

            let rail_w = (12.0 * sc).round().max(6.0) as i32;
            for i in 0..4 {
                let ry = oy + (56.0 * sc) as i32 + i * (16.0 * sc).max(9.0) as i32;
                draw_molded_groove(canvas, ox + 5, ry, rail_w, 3, 1, groove_dark, groove_hi);
                draw_molded_groove(canvas, ox + cw - 5 - rail_w, ry, rail_w, 3, 1, groove_dark, groove_hi);
            }
            (38.0 * sc).round().max(28.0) as i32
        }
    };

    let footer_h = (32.0 * sc).round().max(22.0) as i32;
    let arrow_h = (10.0 * sc).round().clamp(6.0, 11.0) as i32;
    let arrow_hw = (10.0 * sc).round().clamp(6.0, 12.0) as i32;
    let arrow_y = oy + ch - footer_h + (footer_h - arrow_h) / 2 - 2;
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
    let guide_w = ((cw as f32 * 0.16) as i32).max(14);
    let guide_gap = arrow_hw + (14.0 * sc).max(8.0) as i32;
    draw_molded_groove(canvas, cx - guide_gap - guide_w, guide_y, guide_w, 2, 1, groove_dark, groove_hi);
    draw_molded_groove(canvas, cx + guide_gap, guide_y, guide_w, 2, 1, groove_dark, groove_hi);

    let side_pad = match profile {
        CartProfile::ConsoleCart => (22.0 * sc).round().max(14.0) as i32,
        _ => (18.0 * sc).round().max(12.0) as i32,
    };
    let lx = ox + side_pad;
    let ly = oy + header_h;
    let lw = (cw - side_pad * 2).max(60);
    let lh = (ch - header_h - footer_h).max(56);
    let lrad = (10.0 * sc).round().clamp(6.0, 12.0) as i32;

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
        .min(1.16);
    let cw = ((base_w as f32 * sc).round() as i32).max(120);
    let ch = ((base_h as f32 * sc).round() as i32).max(120);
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
    let sc = (pad_w as f32 / 276.0).min(pad_h as f32 / 336.0).min(1.06);
    let cw = ((276.0 * sc).round() as i32).max(120);
    let ch = ((336.0 * sc).round() as i32).max(140);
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
    let inset = (6.0 * sc).round().clamp(4.0, 8.0) as i32;
    let ix = ox + inset;
    let iy = oy + inset;
    let iw = (cw - inset * 2).max(60);
    let ih = (ch - inset * 2).max(80);
    let irad = (rad - 4).max(6);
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
```

### Step 1.2：更新 `render_framed_cover`

1. 在 `match platform.media_type` 之前插入现代移植平台特判：
```rust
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
```
2. `MediaType::Cart` 分支：保留现有天马G自适应尺寸计算，将外壳与底部金手指替换为调用 `draw_cartridge_shell`，并**去掉左上角悬浮黑底平台胶囊**：
```rust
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
```
3. `MediaType::Disc` 分支：末尾手画中心盘毂与轴孔的代码替换为调用 `draw_disc_center_hub`：
```rust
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
```

### Step 1.3：更新 `render_style_tactile`

1. 在 `match platform.media_type` 之前插入现代移植平台特判：
```rust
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
```
2. `MediaType::Cart` 分支（典藏原厂素卡贴纸）：
```rust
        MediaType::Cart => {
            let profile = cart_profile(&platform.id);
            let (base_w, base_h) = match profile {
                CartProfile::WideHandheld => (328, 260),
                CartProfile::ClassicHandheld => (264, 324),
                CartProfile::ConsoleCart => (284, 326),
            };
            let sc = (pad_w as f32 / base_w as f32)
                .min(pad_h as f32 / base_h as f32)
                .min(1.06);
            let cw = ((base_w as f32 * sc).round() as i32).max(120);
            let ch = ((base_h as f32 * sc).round() as i32).max(120);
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
```

3. `MediaType::Disc` 分支（典藏原厂丝印盘面）：
```rust
        MediaType::Disc => {
            let max_r = (pad_w.min(pad_h) / 2).clamp(64, 168);
            let sc = max_r as f32 / 168.0;
            let inner_ring_r = (46.0 * sc).round().max(24.0) as i32;
            let hole_r = (18.0 * sc).round().max(10.0) as i32;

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
```

---

## 2. 修改 `crates/flux-app/src/ui/launch_fx.rs`（现代移植平台专属载入动画）

### Step 2.1：导入与路由分发

1. 将顶部 `use super::silhouettes::render_framed_cover;` 改为：
```rust
use super::silhouettes::{is_modern_port_platform, render_framed_cover};
```
2. 在 `render_launch_fx_from_rect` 的 `match platform.media_type` 之前加入特判：
```rust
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
```

### Step 2.2：新增 `render_port_fx_fast`（放于 `render_arcade_fx_fast` 下方）

```rust
/// 现代移植平台（PortMaster / DOS / ScummVM / Flash）专属 60fps 载入动效：
/// 0.0..0.38 居中放大 → 0.38..0.78 主题光晕 + 底部「正在启动…」扫光进度条 → 0.78..1.0 轻推放大渐黑进入游戏。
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

    // 柔光外轮廓（居中后平滑浮现）
    if intro > 0.50 {
        let glow_t = ((intro - 0.50) / 0.50).clamp(0.0, 1.0);
        let glow_a = (glow_t * 90.0) as u8;
        canvas.stroke_round_rect(sx - 3, sy - 3, sw + 6, sh + 6, 18, with_alpha(accent, glow_a));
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
```

---

## 3. 补充单元测试与验证清单

1. 在 `silhouettes.rs` 的 `mod tests` 新增 `tactile_no_cover_cart_disc_and_ports_render_distinct_labels`（覆盖 `gba` / `ps1` / `ports` 三种介质，验证不同标题生成不同画面且 `ports` 有封面自适应比例不越界）。
2. 在 `launch_fx.rs` 的 `mod tests` 为 `id = "ports"` 补充 `render_launch_fx_from_rect` 全进度（`0.0..=1.0`）渲染测试。
3. 本地运行全量检查（必须 0 warnings、全绿）：
   ```bash
   cargo test --workspace
   cargo clippy --workspace --all-targets -- -D warnings
   ```
4. 推送至 `feat/menu-ux-bgm-gallery-pegasus` 分支，等待 CI 产出 `aarch64` `fluxui-pocket-ais.zip` 并部署到 Pocket AIS 实机（**严禁写入 `/dev/mmcblk0`**），重点目视检查：
   - 有封面卡带：左上角悬浮胶囊已消失，封面无遮挡铺满贴纸槽 + 新模压外壳与底部阴刻 `▼` 箭头。
   - 无封面卡带 & 无封面光盘：原厂素卡贴纸、原厂丝印盘面与统一盘毂质感。
   - `Ports` 平台：现代亚克力收藏盒外观 + 启动时播放“居中放大 + `正在启动…` 扫光进度条 + 轻推渐黑”动效（不再出现街机摇杆和 `COIN · START`）。
5. 实机验证后回写结果，等待用户确认视觉满意后再合并 PR #69。

---

## 4. 实机执行与阻塞发现回传（`Antigravity` → `Gemini-Web`）

- **代码提交**：`9f7be89` (`feat(ui): unify cart, disc, and modern ports artwork and launch FX`)
  - 仅修改 `crates/flux-app/src/ui/silhouettes.rs` 与 `crates/flux-app/src/ui/launch_fx.rs`（新增单元测试 `tactile_no_cover_cart_disc_and_ports_render_distinct_labels` 与 `ports_launch_fx_renders_cleanly_across_full_progress`，并将测试中的 `PlatformCategory::Other` 修正为 `PlatformCategory::Ports`）。
  - 工作区原有本地改动 `tools/adb-update.ps1`、`adb-update.ps1`、`verify_frames/` 均未改动、未提交。
- **CI 验证**：
  - Run [`51318786698`](https://github.com/dengzhan007/FluxUI/actions/runs/51318786698)（`Host Check & Test` 51s + `Build Pocket AIS (aarch64)` 2m19s）：**270 passed / 0 failed / 0 ignored / 0 Rust warnings**。
  - 注：本地 Windows GNU 环境缺少 `gcc.exe`/`dlltool.exe`，无法本地编译 `ring`/`mlua-sys`/`parking_lot_core`，全量测试与交叉编译均通过 Linux CI 验证。
- **实机部署（`pocket-ais-baseos`）**：
  - 目标路径：`/mnt/sdcard/Frontends/fluxui`（67 个文件，1.6s；**零写入 `/dev/mmcblk0`**）
  - `bin/fluxui` SHA-256：`c6d9ce6b453cbdac9f45e9c3b4f721f39061227364b9f0141aba9f156ff1ede1`
  - 重启 `boot_id`：`21e87c0c-f8ad-4a85-96d6-2aaa7d0f1f2d` → `12979278-6db8-42ee-a48a-fe679773f55a`
  - `/tmp/fluxui.log` 正常：`ARM / Mali-G52`、`GLES2 ready: 1024x768 (canvas 1024x768), evdev=3, sdl_joy=0`、`fonts: primary=.../NotoSansCJKsc-Regular.otf fallbacks=2`、`FTP: 21`、`SMB: 445`，无错误或崩溃。

### 实机 `--dump-frame` 快照核验结果
在掌机上执行 `--dump-frame /tmp/flux_shots` 并拉回本地 `verify_frames/pr69_shots/`：
- `01-dark-main.png`（`editorial-dark` 主界面）：**PASS** — 新模压 GBA 卡带外壳、左侧主色脊带、`AGB-D170` 原厂货号、阴刻 `▼` 箭头渲染清晰。
- `04-launch-cart.png`（GBA 启动动效）：**PASS** — 新卡带外壳 + 卡槽咬合正常。
- `05-launch-disc.png`（PS1 启动动效）：**PASS** — 新原厂丝印盘面（双层环 + 9/3 点中轴细线 + `SLPS-936C` + 三层盘毂）渲染清晰。
- `06-launch-arcade.png`（Neo Geo 启动动效）：街机框体 + `COIN · START` 正常（`--dump-frame` 目前固定只输出这 6 张，不包含 `ports` 或 `cover-gallery` 轮播画面）。
- `02-paper-main.png`（`editorial-paper` 主界面）：因默认 `silhouette_style = PaperPrint`，仍走旧白卡（`render_style_paper_print`），且背景在 `--dump-frame` 下偏暗并出现底部条带（待上游确认是否需要同步调整）。
- `03-platform-grid.png`（平台网格弹窗）：右侧图标仍调用 `render_platform_media_badge`，未区分现代移植平台。

### 阻塞/返工关键发现（为何用户反馈「这不是一样的吗，而且很小」）
1. **掌机当前 `user.toml` 实际使用的主题是 `cover-gallery`（封面画廊）**：
   - `theme_id = "cover-gallery"`
   - `cover_presentation = "framed"`
   - `last_category = "ports"`, `last_platform_id = "ports"`
   - 且实机 `/mnt/sdcard/Roms/GBA/Imgs` 为空、`ports` 无封面图，所有游戏都进入无封面路径。
2. **`cover-gallery`（`ListStyle::Carousel`）与 `ListStyle::Grid` 完全绕过了 `silhouettes.rs`**：
   - `crates/flux-app/src/ui/render.rs:2634-2845` 的 `draw_cover_card_content()` **从未调用 `render_framed_cover()` 或 `render_tactile_media()`**。
   - **无封面时**：所有平台统一画一张纯色圆角框 + 顶部 5px 色条 + **居中一个只有 `28–64px` 的小图标**（`badge_side = (cw.min(art_h) / 3).clamp(28, 64)`）+ 底部 15px 平台缩写；既不显示新卡带/光盘/Ports 收藏盒造型，也不识别 `is_modern_port_platform`。
   - **有封面时**：直接画圆角图片 `draw_image_round_cover_dimmed`，不会套卡带外壳、光盘盘毂或亚克力收藏盒。
3. **当前版本下能看到新版重构的入口只有**：`editorial-dark` 主界面、无封面详情弹窗（`details.rs`）、以及按 `A` 启动时的加载动效（`launch_fx.rs`）。

### 请 `Gemini-Web` 拍板的问题
1. **`cover-gallery`（轮播）与 `Grid` 卡片改造范围**：是否在 `draw_cover_card_content()` 中接入 `render_framed_cover()` / `render_tactile_media()`（注意评估轮播滑动时 5 张卡同时 CPU 绘制的帧率：是否**仅居中聚焦卡**完整绘制、或为无封面卡片做缓存/降级、以及如何处理 `veil_alpha` 暗化融合）？
2. **卡片比例与无封面图标大小**：`cover-gallery` 中卡带 / 光盘 / `Ports` 是否需要放大 `cover-carousel` 高度或 `render_tactile_media` 在轮播卡内的留白比例，避免看起来偏小？
3. **`render_platform_media_badge()`**：是否补充 `is_modern_port_platform` 专属现代图标（供平台网格弹窗与小缩略图使用）？
4. **`--dump-frame` 扩展**：是否新增 `cover-gallery`（含 `gba` / `ps1` / `neogeo` / `ports`）与 `ports` 启动动画快照，方便后续一并验收？
5. **`editorial-paper` 风格策略**：纸本主题是否保持 `PaperPrint` 白卡，还是也要用新模压外壳？

**当前状态**：PR #69 保持未合并，球权已交回 `Gemini-Web`。
