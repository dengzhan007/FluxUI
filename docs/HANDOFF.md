# Antigravity Handoff — PR #69 续接：无封面卡带视觉重构（实体模压外壳 + 典藏原厂素卡贴纸）

> **PR**: `dengzhan007/FluxUI#69` (`feat/menu-ux-bgm-gallery-pegasus`)  
> **前序状态**: PR #69 原 4 项 Hook 已全部合入分支，CI Run #427 (`1e1051c`) **268/268 全绿、0 warnings**，Pocket AIS 实机验证 **ALL PASS**。  
> **本次任务**: 用户反馈当前**无封面卡带（`render_style_tactile` → `MediaType::Cart`）太丑**，需在不破坏天马G自适应封面（`render_framed_cover`）与现有 268 项单测的前提下，将卡带外壳与无封面贴纸重构为高质感实体硬件风格，并构建部署至 Pocket AIS 实机确认视觉效果（**暂不合并 PR #69，待用户确认实机效果后再合并**）。

---

## 1. 现状诊断与重构设计

旧版 `silhouettes.rs` 无封面卡带的 5 个核心丑点与对应改法：

1. **扁平塑料块** → 改为**分层哑光 ABS 外壳**：增加顶部受光微提亮、底部底座阴影、清晰外倒角与内陷贴纸槽台阶，让卡带具备真实注塑厚度。
2. **顶部 3 条灰色汉堡杠** → 改为**上暗下亮 2-tone 阴刻模压凹槽**（2px 深色凹痕 + 1px 底部反光亮线），并按平台分型精细还原：
   - `WideHandheld`（GBA/WS/NGP/GG）：顶部人体工学宽翼唇边 + 居中椭圆形内凹品牌铭牌槽 + 左右双侧握持刻槽。
   - `ClassicHandheld`（GB/GBC/NDS/PICO-8）：标志性右上角防呆缺口 + 顶部双道通长凹槽 + 居中椭圆形内凹槽。
   - `ConsoleCart`（FC/SFC/MD/N64/PCE）：顶部双道宽幅凹槽 + 左右对称 4 道立体握肋。
3. **正面底部 9 根刺眼亮黄条** → **彻底移除！** 真实卡带金手指隐藏在底部插槽内部，正面底部改为**模压插槽台阶 + 居中阴刻向下插入箭头 `▼`**（带底边反光高光）。
4. **顶部 36px 弹窗式大色块横幅** → 改为**复古典藏原厂素卡贴纸**（Nintendo / Sega 经典平面装帧）：
   - 物理内陷贴纸槽（顶部 2px 槽口阴影 + 底部 1px 塑料亮边）。
   - 贴纸左侧保留 **经典垂直主色脊带**（平台主题色 + 2px 精致分隔细线）。
   - 顶栏左侧为紧凑平台徽标胶囊（如 `GBA`），右侧为确定性生成的**原厂卡带货号**（如 `AGB-7F2A` / `DMG-4C91` / `SHVC-3E0B`）。
   - 中部大留白展示 2–3 行游戏标题；底部细分隔线 + 完整平台名称。
5. **无封面游戏千篇一律** → 引入轻量 FNV-1a 标题哈希，在贴纸右侧绘制极克制、低透明度的**3 种复古印刷几何底纹**（同心弧环 / 斜向速度线 / 精密点阵），既不抢字，又让画廊里并排的无封面卡带各有辨识度。

> **外壳共用增益**：将 `draw_cartridge_shell(...)` 抽成私有复用函数后，**有封面卡带（`render_framed_cover`）和无封面卡带（`render_style_tactile`）**将共享同一套高质感模压外壳与底部阴刻 `▼` 箭头，两者在列表/画廊里混排时风格完全统一，且有封面卡带的天马G自适应比例计算（`0.65..=1.60`）100% 保持不变。

---

## 2. 精确改动指令（仅修改 `crates/flux-app/src/ui/silhouettes.rs`）

### Step 1：在 `silhouettes.rs` 中新增私有辅助函数（建议紧接 `media_type_label` 下方）

```rust
/// 轻量确定性哈希（FNV-1a），用于为无封面卡带生成专属原厂货号与几何印刷底纹变体。
fn fnv1a_hash(s: &str) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for b in s.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// 平台对应的经典原厂卡带货号前缀（如 GBA -> AGB、GB -> DMG、SFC -> SHVC）。
fn cart_serial_prefix(platform_id: &str) -> &'static str {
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
        _ => "CART",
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

/// 绘制卡带正面底部居中阴刻的向下插入指示箭头 `▼`（带边缘反光）。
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
        // 左右斜边下沿补 1px 微弱反光，增强阴刻立体感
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

    // 哑光 ABS 塑料基色：暗色模式沉稳石墨灰微融平台色，浅色模式经典复刻浅灰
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

    // 主体外壳 + 分段哑光受光渐变（上亮、中润、下沉）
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

    // 顶部倒角高光细线 + 底部厚边阴影 + 外轮廓描边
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

    // 按卡带物理分型绘制顶部凹槽、侧边握肋与标志性缺口
    let plat_code = platform.id.to_uppercase();
    let header_h = match profile {
        CartProfile::WideHandheld => {
            // GBA 风格顶部弧形人体工学宽翼唇边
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

            // 居中椭圆形内凹品牌铭牌槽（像 GBA 卡带正面的内陷铭牌）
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

            // 左右双侧精致防滑凹槽
            let rail_w = (10.0 * sc).round().max(5.0) as i32;
            for i in 0..2 {
                let ry = oy + (56.0 * sc) as i32 + i * (16.0 * sc).max(10.0) as i32;
                draw_molded_groove(canvas, ox + 5, ry, rail_w, 3, 1, groove_dark, groove_hi);
                draw_molded_groove(canvas, ox + cw - 5 - rail_w, ry, rail_w, 3, 1, groove_dark, groove_hi);
            }
            (46.0 * sc).round().max(34.0) as i32
        }
        CartProfile::ClassicHandheld => {
            // Game Boy 经典右上角防呆缺口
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

            // 顶部两道通长立体凹槽（避开右上角缺口）
            let gx = ox + (18.0 * sc) as i32;
            let gw = (cw - (36.0 * sc) as i32 - nw - 4).max(32);
            for i in 0..2 {
                let gy = oy + (11.0 * sc) as i32 + i * (7.0 * sc).max(5.0) as i32;
                draw_molded_groove(canvas, gx, gy, gw, 2, 1, groove_dark, groove_hi);
            }

            // 经典椭圆形内凹品牌槽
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
            // 家用机卡带顶部双道宽幅模压握持槽
            let gx = ox + (24.0 * sc) as i32;
            let gw = (cw - (48.0 * sc) as i32).max(40);
            for i in 0..2 {
                let gy = oy + (12.0 * sc) as i32 + i * (8.0 * sc).max(5.0) as i32;
                draw_molded_groove(canvas, gx, gy, gw, 3, 1, groove_dark, groove_hi);
            }

            // 左右对称 4 道立体模压握肋
            let rail_w = (12.0 * sc).round().max(6.0) as i32;
            for i in 0..4 {
                let ry = oy + (56.0 * sc) as i32 + i * (16.0 * sc).max(9.0) as i32;
                draw_molded_groove(canvas, ox + 5, ry, rail_w, 3, 1, groove_dark, groove_hi);
                draw_molded_groove(canvas, ox + cw - 5 - rail_w, ry, rail_w, 3, 1, groove_dark, groove_hi);
            }
            (38.0 * sc).round().max(28.0) as i32
        }
    };

    // 底部模压插槽导轨线 + 居中阴刻向下插入箭头 `▼`（彻底替代旧版 9 根亮黄条）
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
    // 箭头两侧极克制的模压导轨线
    let guide_y = arrow_y + arrow_h / 2;
    let guide_w = ((cw as f32 * 0.16) as i32).max(14);
    let guide_gap = arrow_hw + (14.0 * sc).max(8.0) as i32;
    draw_molded_groove(canvas, cx - guide_gap - guide_w, guide_y, guide_w, 2, 1, groove_dark, groove_hi);
    draw_molded_groove(canvas, cx + guide_gap, guide_y, guide_w, 2, 1, groove_dark, groove_hi);

    // 计算内陷贴纸槽区域并绘制物理凹槽边缘（顶部深影 + 底部亮边）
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
    // 凹槽下沿 1px 柔和受光亮边
    canvas.fill_rect(
        lx + lrad,
        ly + lh + 2,
        (lw - lrad * 2).max(1),
        1,
        with_alpha(shell_hi, if is_light { 135 } else { 58 }),
    );

    (lx, ly, lw, lh, lrad)
}
```

### Step 2：用共用外壳简化 `render_framed_cover` → `MediaType::Cart`

在 `render_framed_cover` 的 `MediaType::Cart => { ... }` 中，保留现有的天马G自适应宽高计算（`img_ar` / `base_lh` / `base_lw` / `base_w` / `base_h` / `sc` / `cw` / `ch` / `ox` / `oy`），将原先手画外壳、3 条灰杠、和底部 9 根黄条的代码替换为调用 `draw_cartridge_shell`：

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
// 顶部内陷投射阴影 + 细微高光描边，让封面图真实贴合在凹槽内
canvas.fill_rect(lx + lrad, ly, (lw - lrad * 2).max(1), 2, with_alpha(0x0000_0000, 95));
canvas.stroke_round_rect(lx, ly, lw, lh, lrad, with_alpha(0x00FF_FFFF, 46));

// 左上角紧凑平台徽标胶囊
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
```

### Step 3：重构 `render_style_tactile` → `MediaType::Cart`（典藏原厂素卡贴纸）

将 `render_style_tactile` 中的 `MediaType::Cart => { ... }` 完整替换为如下实现：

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

            // 1. 典藏素卡贴纸基底（暗色模式深缎面底，浅色模式温润米白印刷纸底）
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
            let sticker_muted = if is_light {
                lerp_color(sticker_txt, sticker_bg, 115)
            } else {
                lerp_color(sticker_txt, sticker_bg, 105)
            };

            canvas.fill_round_rect(lx, ly, lw, lh, lrad, sticker_bg);
            // 底部微弱色调沉淀，形成印刷海报层次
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

            // 2. 经典左侧垂直主色装帧脊带（Nintendo / Sega 90年代原厂卡带脊线美学）
            let spine_w = (16.0 * sc).round().clamp(10.0, 20.0) as i32;
            canvas.fill_round_rect(lx, ly, spine_w + lrad, lh, lrad, accent);
            // 用贴纸底色裁直脊带右边缘，确保左圆角贴合贴纸、右侧笔直利落
            canvas.fill_rect(lx + spine_w, ly, lrad + 2, lh, sticker_bg);
            // 脊带右侧 2px 金属/浅色装帧细线
            let trim_col = with_alpha(accent, if is_light { 115 } else { 150 });
            canvas.fill_rect(lx + spine_w + 3, ly + 8, 2, (lh - 16).max(8), trim_col);
            // 脊带顶部精致圆点印记
            let dot_r = (3.0 * sc).round().max(2.0) as i32;
            canvas.fill_circle(lx + spine_w / 2, ly + (18.0 * sc).max(12.0) as i32, dot_r, with_alpha(badge_fg, 200));

            // 3. 确定性复古印刷几何底纹（3 种克制变体，避免同平台无封面卡带千篇一律）
            let h_val = fnv1a_hash(title);
            let content_x = lx + spine_w + (10.0 * sc).round().max(6.0) as i32;
            let content_w = (lx + lw - content_x - (10.0 * sc).round().max(6.0) as i32).max(40);
            let content_cx = content_x + content_w / 2;
            let motif_col = with_alpha(accent, if is_light { 26 } else { 22 });
            let motif_col_soft = with_alpha(sticker_txt, if is_light { 16 } else { 14 });
            match h_val % 3 {
                0 => {
                    // 变体 A：右上角极淡同心几何环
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
                    // 变体 B：经典 90 年代横向速度条纹（位于标题上方右侧）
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
                    // 变体 C：右下角精密 4x2 点阵印纹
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

            // 4. 顶部信息栏：紧凑平台徽标胶囊 + 右侧原厂卡带货号（如 AGB-7F2A）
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

            let serial = format!("{}-{:04X}", cart_serial_prefix(&platform.id), h_val & 0xFFFF);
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

            // 5. 中部主标题（大留白、清晰可读，最多 3 行自动换行）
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

            // 6. 底部装帧尾栏：极细分隔线 + 完整平台名称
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

            // 7. 贴纸顶部槽口投射阴影 + 精致内轮廓线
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

### Step 4：补充 1 项单元测试（放进 `silhouettes.rs` 的 `mod tests`）

```rust
    #[test]
    fn tactile_no_cover_cartridge_renders_distinct_deterministic_labels() {
        let mut c1 = Canvas::new();
        let mut c2 = Canvas::new();
        let theme = ThemeScheme::editorial_dark();
        let gba = mock_platform("gba", "Game Boy Advance", MediaType::Cart, "#6366F1");
        c1.pixels.fill(0xFF0D_1016);
        c2.pixels.fill(0xFF0D_1016);
        render_tactile_media(
            &mut c1,
            &theme,
            &gba,
            "Metroid Fusion",
            0xFF63_66F1,
            0xFF13_1720,
            0xFF1B_212E,
            0xFFF4_F6FA,
            0xFF8B_96AC,
            0x24FF_FFFF,
            0.45,
            false,
            566,
            74,
            426,
            376,
        );
        render_tactile_media(
            &mut c2,
            &theme,
            &gba,
            "Castlevania Aria of Sorrow",
            0xFF63_66F1,
            0xFF13_1720,
            0xFF1B_212E,
            0xFFF4_F6FA,
            0xFF8B_96AC,
            0x24FF_FFFF,
            0.45,
            false,
            566,
            74,
            426,
            376,
        );
        assert_ne!(c1.pixels, c2.pixels, "distinct titles should render distinct cartridge labels");
    }
```

---

## 3. Antigravity 验证与实机部署清单

1. 本地编译与测试（0 warnings、全绿）：
   ```bash
   cargo test --workspace
   cargo clippy --workspace --all-targets -- -D warnings
   ```
2. 推送至 `feat/menu-ux-bgm-gallery-pegasus` 分支，确认 GitHub Actions CI 构建出最新 `aarch64` `fluxui-pocket-ais.zip` 全绿。
3. 部署到 Pocket AIS 实机（**严禁写入 `/dev/mmcblk0`**），重点目视检查：
   - 暗色主题 + 浅色主题下的 **GBA (`WideHandheld`)、GB/GBC (`ClassicHandheld`)、FC/SFC (`ConsoleCart`)** 无封面卡带：外壳立体凹槽、底部阴刻 `▼` 箭头、左侧主题色脊带、原厂货号（`AGB-XXXX` / `DMG-XXXX` / `SHVC-XXXX`）与中文长标题换行是否美观自然。
   - 列表模式 & 画廊模式中，**有封面卡带与无封面卡带并排切换**时外壳风格是否统一协调。
4. 实机验证完成后回写结果，等待用户确认视觉满意后再合并 PR #69。
