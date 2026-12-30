//! Directional platform / category page-turn & per-platform game launch transition animations.
//!
//! Designed for solid 60 FPS on RK3562 (`1024×768` software `Canvas`):
//! - Time-based blended quad/cubic ease-out slide along either horizontal (`Left`/`Right`/`L1`/`R1`)
//!   or vertical (`Up`/`Down` in `ListStyle::Carousel` cover-gallery themes) axis with subtle parallax.
//! - Smooth quadratic ease-out content opacity ramp and ARGB accent-color interpolation
//!   (leaving `bg_cache` keyed on the target accent to avoid per-frame radial-glow rebuilds).
//! - Per-platform game launch/exit transitions: CRT power-off/on beam collapse for home consoles,
//!   arcade, and ports; LCD backlight fade with edge vignette for handheld platforms.
//! - Interruptible on rapid directional presses with continuous accent hue handoff.
//! - Honors `AnimationSpeed::{Full, Fast, Off}`.

use crate::canvas::{Canvas, SCREEN_H, SCREEN_W, blend_pixel};
use flux_core::PlatformCategory;
use flux_mod::{
    AnimationSpeed, EasingCurve, LaunchTransitionPref, PageTransitionKind, ThemeMotion,
};
use std::time::Instant;

/// Axis along which a page-turn transition slides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransitionAxis {
    /// Horizontal slide (`Left`/`Right` platform turns in list/grid themes, `L1`/`R1` category tabs).
    #[default]
    Horizontal,
    /// Vertical slide (`Up`/`Down` platform turns in `ListStyle::Carousel` cover-gallery themes).
    Vertical,
}

/// Active directional page-turn transition state stored on `AppState`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageTransitionState {
    /// `+1` = next platform/category (slides in from right/bottom), `-1` = previous (from left/top).
    pub dir: i8,
    pub axis: TransitionAxis,
    pub kind: PageTransitionKind,
    pub easing: EasingCurve,
    pub started_at: Instant,
    pub duration_ms: u32,
    /// ARGB accent color captured at the moment the transition started (supports mid-flight interruption).
    pub from_accent: u32,
}

/// Per-frame evaluated transition parameters consumed by `render.rs`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageTransitionFrame {
    pub active: bool,
    pub axis: TransitionAxis,
    pub display_accent: u32,
    pub list_dx: i32,
    pub stage_dx: i32,
    pub list_dy: i32,
    pub stage_dy: i32,
    pub content_alpha: f32,
    pub sweep_dir: i8,
    pub sweep_progress: f32,
}

impl PageTransitionFrame {
    pub fn resting(target_accent: u32) -> Self {
        Self {
            active: false,
            axis: TransitionAxis::Horizontal,
            display_accent: target_accent,
            list_dx: 0,
            stage_dx: 0,
            list_dy: 0,
            stage_dy: 0,
            content_alpha: 1.0,
            sweep_dir: 0,
            sweep_progress: 1.0,
        }
    }
}

/// Linearly interpolate two ARGB8888 colors channel-by-channel (`t` clamped to `0.0..=1.0`).
#[inline]
pub fn lerp_argb(from: u32, to: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0005 {
        return from;
    }
    if t >= 0.9995 {
        return to;
    }
    let lerp_ch = |shift: u32| -> u32 {
        let a = ((from >> shift) & 0xFF) as f32;
        let b = ((to >> shift) & 0xFF) as f32;
        (a + (b - a) * t).round().clamp(0.0, 255.0) as u32
    };
    (lerp_ch(24) << 24) | (lerp_ch(16) << 16) | (lerp_ch(8) << 8) | lerp_ch(0)
}

impl PageTransitionState {
    /// Horizontal slide distances (tuned so `STAGE_SLIDE_PX - LIST_SLIDE_PX = 20px < 28px` column
    /// gutter, guaranteeing zero left/right column overlap even at `t = 0`).
    pub const LIST_SLIDE_PX: f32 = 64.0;
    pub const STAGE_SLIDE_PX: f32 = 84.0;

    /// Vertical slide distances for `ListStyle::Carousel` (`Up`/`Down` platform switching):
    /// subtle `24px` header/detail travel and `48px` cover-stage travel with zero vertical clipping.
    pub const VERTICAL_LIST_SLIDE_PX: f32 = 24.0;
    pub const VERTICAL_STAGE_SLIDE_PX: f32 = 48.0;

    pub fn duration_for(speed: AnimationSpeed) -> u32 {
        match speed {
            AnimationSpeed::Full => 360,
            AnimationSpeed::Fast => 200,
            AnimationSpeed::Off => 0,
        }
    }

    pub fn new(dir: i8, from_accent: u32, speed: AnimationSpeed) -> Option<Self> {
        Self::new_with_axis(dir, TransitionAxis::Horizontal, from_accent, speed)
    }

    pub fn new_with_axis(
        dir: i8,
        axis: TransitionAxis,
        from_accent: u32,
        speed: AnimationSpeed,
    ) -> Option<Self> {
        Self::new_at_with_axis(dir, axis, from_accent, speed, Instant::now())
    }

    pub fn new_at(dir: i8, from_accent: u32, speed: AnimationSpeed, now: Instant) -> Option<Self> {
        Self::new_at_with_axis(dir, TransitionAxis::Horizontal, from_accent, speed, now)
    }

    pub fn new_at_with_axis(
        dir: i8,
        axis: TransitionAxis,
        from_accent: u32,
        speed: AnimationSpeed,
        now: Instant,
    ) -> Option<Self> {
        Self::new_at_with_motion(dir, axis, from_accent, speed, &ThemeMotion::default(), now)
    }

    pub fn new_with_motion(
        dir: i8,
        axis: TransitionAxis,
        from_accent: u32,
        speed: AnimationSpeed,
        motion: &ThemeMotion,
    ) -> Option<Self> {
        Self::new_at_with_motion(dir, axis, from_accent, speed, motion, Instant::now())
    }

    pub fn new_at_with_motion(
        dir: i8,
        axis: TransitionAxis,
        from_accent: u32,
        speed: AnimationSpeed,
        motion: &ThemeMotion,
        now: Instant,
    ) -> Option<Self> {
        if motion.page_transition == PageTransitionKind::None {
            return None;
        }
        let duration_ms = match (speed, motion.duration_ms) {
            (AnimationSpeed::Off, _) => 0,
            (AnimationSpeed::Full, Some(ms)) => ms.clamp(40, 1200),
            (AnimationSpeed::Fast, Some(ms)) => {
                ((ms.clamp(40, 1200) as f32) * 0.56).round().max(40.0) as u32
            }
            (s, None) => Self::duration_for(s),
        };
        if duration_ms == 0 {
            return None;
        }
        Some(Self {
            dir: if dir < 0 { -1 } else { 1 },
            axis,
            kind: motion.page_transition,
            easing: motion.easing,
            started_at: now,
            duration_ms,
            from_accent,
        })
    }

    pub fn progress_at(&self, now: Instant) -> f32 {
        if self.duration_ms == 0 {
            return 1.0;
        }
        let elapsed_ms = now.saturating_duration_since(self.started_at).as_secs_f32() * 1000.0;
        (elapsed_ms / self.duration_ms as f32).clamp(0.0, 1.0)
    }

    pub fn is_finished_at(&self, now: Instant) -> bool {
        self.progress_at(now) >= 1.0
    }

    /// Smooth blended quad/cubic ease-out remaining offset (`dir * max_px` at `t=0` -> `0` at `t=1`).
    /// Keeps mid-flight motion visibly legible across the full 360 ms window with a gentle zero-velocity landing.
    pub fn slide_offset_px(&self, progress: f32, max_px: f32) -> i32 {
        let p = progress.clamp(0.0, 1.0);
        let rem = match self.easing {
            EasingCurve::EaseOut => {
                let inv = 1.0 - p;
                let inv2 = inv * inv;
                0.4 * inv2 + 0.6 * inv2 * inv
            }
            curve => 1.0 - curve.eval(p),
        };
        (self.dir as f32 * max_px * rem).round() as i32
    }

    /// Smooth quadratic ease-out content opacity (`0.15` at `t=0` -> `1.0` at `t=1`).
    pub fn content_alpha(progress: f32) -> f32 {
        let p = progress.clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - p) * (1.0 - p);
        0.15 + 0.85 * ease
    }

    /// Quadratic ease-out factor (`0.0` -> `1.0`) for smooth accent color transition.
    pub fn color_ease(progress: f32) -> f32 {
        let p = progress.clamp(0.0, 1.0);
        1.0 - (1.0 - p) * (1.0 - p)
    }

    pub fn sample_at(&self, now: Instant, target_accent: u32) -> PageTransitionFrame {
        let p = self.progress_at(now);
        if p >= 1.0 || self.kind == PageTransitionKind::None {
            return PageTransitionFrame::resting(target_accent);
        }
        let (list_dx, stage_dx, list_dy, stage_dy, sweep_dir) = match self.kind {
            PageTransitionKind::None => return PageTransitionFrame::resting(target_accent),
            PageTransitionKind::Fade => (0, 0, 0, 0, 0),
            PageTransitionKind::Zoom => {
                let rem = (1.0 - self.easing.eval(p)).clamp(-0.15, 1.0);
                (
                    0,
                    0,
                    (14.0 * rem).round() as i32,
                    (26.0 * rem).round() as i32,
                    self.dir,
                )
            }
            PageTransitionKind::Slide => match self.axis {
                TransitionAxis::Horizontal => (
                    self.slide_offset_px(p, Self::LIST_SLIDE_PX),
                    self.slide_offset_px(p, Self::STAGE_SLIDE_PX),
                    0,
                    0,
                    self.dir,
                ),
                TransitionAxis::Vertical => (
                    0,
                    0,
                    self.slide_offset_px(p, Self::VERTICAL_LIST_SLIDE_PX),
                    self.slide_offset_px(p, Self::VERTICAL_STAGE_SLIDE_PX),
                    self.dir,
                ),
            },
        };
        PageTransitionFrame {
            active: true,
            axis: self.axis,
            display_accent: lerp_argb(self.from_accent, target_accent, Self::color_ease(p)),
            list_dx,
            stage_dx,
            list_dy,
            stage_dy,
            content_alpha: Self::content_alpha(p),
            sweep_dir,
            sweep_progress: p,
        }
    }
}

/// Draw a sleek 2px directional accent light-streak along the top divider (`y`) during a page turn.
pub fn render_page_sweep_rail(canvas: &mut Canvas, y: i32, dir: i8, progress: f32, accent: u32) {
    let p = progress.clamp(0.0, 1.0);
    if dir == 0 || p >= 1.0 || y < 0 || y + 1 >= SCREEN_H as i32 {
        return;
    }
    let inv = 1.0 - p;
    let ease = 1.0 - (0.4 * inv * inv + 0.6 * inv * inv * inv);
    // Fade in fast and dissolve smoothly as the page settles.
    let env = ((p / 0.14).min(1.0) * (1.0 - p)).clamp(0.0, 1.0);
    let peak_alpha = (env * 235.0).round() as u32;
    if peak_alpha == 0 {
        return;
    }

    let track_x0 = 28i32;
    let track_w = (SCREEN_W as i32) - 56;
    let seg_w = 260i32;
    let head_t = if dir > 0 { 1.0 - ease } else { ease };
    let center_x = track_x0 + (head_t * track_w as f32).round() as i32;
    let x0 = (center_x - seg_w / 2).max(track_x0);
    let x1 = (center_x + seg_w / 2).min(track_x0 + track_w);
    if x0 >= x1 {
        return;
    }

    let rgb = accent & 0x00FF_FFFF;
    let half = (seg_w as f32) * 0.5;
    for py in y..=(y + 1) {
        let row = py as usize * SCREEN_W;
        for px in x0..x1 {
            let dist = ((px - center_x).abs() as f32 / half).clamp(0.0, 1.0);
            let falloff = (1.0 - dist) * (1.0 - dist);
            let a = ((peak_alpha as f32) * falloff).round().clamp(0.0, 255.0) as u32;
            if a > 0 {
                let src = (a << 24) | rgb;
                canvas.pixels[row + px as usize] =
                    blend_pixel(canvas.pixels[row + px as usize], src);
            }
        }
    }
}

/// Visual style of the per-platform game launch / exit transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchTransitionStyle {
    /// Classic CRT TV power-off / power-on deflection collapse & phosphor dot (home consoles, arcade, ports).
    Crt,
    /// Smooth handheld LCD backlight dim-off / warm-up fade with subtle edge vignette (handhelds).
    HandheldLcd,
}

impl LaunchTransitionStyle {
    pub fn for_platform_category(category: PlatformCategory) -> Self {
        match category {
            PlatformCategory::Handheld => Self::HandheldLcd,
            PlatformCategory::CartConsole
            | PlatformCategory::DiscConsole
            | PlatformCategory::Arcade
            | PlatformCategory::Ports => Self::Crt,
        }
    }

    pub fn resolve_with_pref(
        category: PlatformCategory,
        pref: LaunchTransitionPref,
    ) -> Option<Self> {
        match pref {
            LaunchTransitionPref::Auto => Some(Self::for_platform_category(category)),
            LaunchTransitionPref::Crt => Some(Self::Crt),
            LaunchTransitionPref::Lcd | LaunchTransitionPref::Fade => Some(Self::HandheldLcd),
            LaunchTransitionPref::None => None,
        }
    }
}

/// Direction of a game launch / exit transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchTransitionDir {
    /// UI -> game:
    /// - `Crt`: powers ON (`progress 0.0` = pure black, `1.0` = full frame — 开屏展开).
    /// - `HandheldLcd`: dims OUT (`progress 0.0` = full frame, `1.0` = pure black — 渐暗).
    EnterGame,
    /// Game -> UI:
    /// - `Crt`: powers OFF (`progress 0.0` = full frame, `1.0` = pure black — 息屏收束).
    /// - `HandheldLcd`: warms UP (`progress 0.0` = pure black, `1.0` = full frame — 渐亮).
    ExitGame,
}

/// Total duration in milliseconds for a game launch / exit transition.
pub fn launch_transition_duration_ms(speed: AnimationSpeed) -> u32 {
    match speed {
        AnimationSpeed::Full => 300,
        AnimationSpeed::Fast => 170,
        AnimationSpeed::Off => 0,
    }
}

/// Slightly tighter duration for the pre-game dim-out window that overlaps `.resume.state`
/// deserialization and silent first-frame prewarm (keeping open-screen & exit at 300/170ms).
pub fn launch_dim_out_duration_ms(speed: AnimationSpeed) -> u32 {
    match speed {
        AnimationSpeed::Full => 200,
        AnimationSpeed::Fast => 140,
        AnimationSpeed::Off => 0,
    }
}

/// Render a single frame of a per-platform game launch / exit transition onto `canvas`.
///
/// `snapshot` must contain the full `SCREEN_W * SCREEN_H` ARGB8888 UI frame captured before
/// launching (for `EnterGame`) or freshly rendered upon returning (for `ExitGame`).
/// Zero heap allocations per frame; designed to stay well under 2 ms/frame on RK3562.
pub fn render_launch_transition_frame(
    canvas: &mut Canvas,
    snapshot: &[u32],
    style: LaunchTransitionStyle,
    dir: LaunchTransitionDir,
    progress: f32,
    accent: u32,
) {
    render_launch_transition_frame_rotated(canvas, snapshot, style, dir, progress, accent, false);
}

pub fn render_launch_transition_frame_rotated(
    canvas: &mut Canvas,
    snapshot: &[u32],
    style: LaunchTransitionStyle,
    dir: LaunchTransitionDir,
    progress: f32,
    accent: u32,
    tate_ccw90: bool,
) {
    let p = progress.clamp(0.0, 1.0);
    // `collapse` is 0.0 at full frame, 1.0 at pure black.
    // - Crt: EnterGame powers ON (1.0 -> 0.0 开屏展开); ExitGame powers OFF (0.0 -> 1.0 息屏收束).
    // - HandheldLcd: EnterGame dims OUT (0.0 -> 1.0 渐暗); ExitGame warms UP (1.0 -> 0.0 渐亮).
    let collapse = match (style, dir) {
        (LaunchTransitionStyle::Crt, LaunchTransitionDir::EnterGame) => 1.0 - p,
        (LaunchTransitionStyle::Crt, LaunchTransitionDir::ExitGame) => p,
        (LaunchTransitionStyle::HandheldLcd, LaunchTransitionDir::EnterGame) => p,
        (LaunchTransitionStyle::HandheldLcd, LaunchTransitionDir::ExitGame) => 1.0 - p,
    };

    if snapshot.len() != canvas.pixels.len() {
        canvas.pixels.fill(0xFF00_0000);
        return;
    }
    if collapse <= 0.001 {
        canvas.pixels.copy_from_slice(snapshot);
        return;
    }
    if collapse >= 0.999 {
        canvas.pixels.fill(0xFF00_0000);
        return;
    }

    match style {
        LaunchTransitionStyle::Crt => {
            render_crt_transition_frame(canvas, snapshot, collapse, accent, tate_ccw90)
        }
        LaunchTransitionStyle::HandheldLcd => {
            render_handheld_lcd_transition_frame(canvas, snapshot, collapse)
        }
    }
}

fn render_crt_transition_frame(
    canvas: &mut Canvas,
    snapshot: &[u32],
    collapse: f32,
    accent: u32,
    tate_ccw90: bool,
) {
    const BLACK: u32 = 0xFF00_0000;
    canvas.pixels.fill(BLACK);

    let cy = (SCREEN_H / 2) as i32;
    let cx = (SCREEN_W / 2) as i32;
    let phosphor_tint = lerp_argb(0xFFFF_FFFF, accent | 0xFF00_0000, 0.28);

    if collapse < 0.65 {
        let t1 = (collapse / 0.65).clamp(0.0, 1.0);
        let smooth = t1 * t1 * (3.0 - 2.0 * t1);
        let (scale_x, scale_y) = if tate_ccw90 {
            ((1.0 - smooth).max(0.006), 1.0 - 0.08 * t1 * t1)
        } else {
            (1.0 - 0.08 * t1 * t1, (1.0 - smooth).max(0.006))
        };

        let half_h = ((SCREEN_H as f32 * 0.5) * scale_y).round().max(1.0) as i32;
        let half_w = ((SCREEN_W as f32 * 0.5) * scale_x).round().max(1.0) as i32;
        let y0 = (cy - half_h).max(0);
        let y1 = (cy + half_h).min(SCREEN_H as i32 - 1);
        let x0 = (cx - half_w).max(0);
        let x1 = (cx + half_w).min(SCREEN_W as i32 - 1);
        let dst_h = (y1 - y0 + 1).max(1) as usize;
        let dst_w = (x1 - x0 + 1).max(1) as usize;

        let bt = ((t1 - 0.25) / 0.75).clamp(0.0, 1.0);
        let boost = (bt * bt * 85.0).round() as u32;

        for dy in 0..dst_h {
            let py = (y0 as usize) + dy;
            let sy = ((dy * SCREEN_H) / dst_h).min(SCREEN_H - 1);
            let src_row = sy * SCREEN_W;
            let dst_row = py * SCREEN_W;
            for dx in 0..dst_w {
                let px = (x0 as usize) + dx;
                let sx = ((dx * SCREEN_W) / dst_w).min(SCREEN_W - 1);
                let c = snapshot[src_row + sx];
                let r = (((c >> 16) & 0xFF) + boost).min(255);
                let g = (((c >> 8) & 0xFF) + boost).min(255);
                let b = ((c & 0xFF) + boost).min(255);
                canvas.pixels[dst_row + px] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            }
        }

        let edge_a = ((t1 * 190.0).round() as u32).clamp(0, 220);
        if edge_a > 0 {
            let edge_col = (edge_a << 24) | (phosphor_tint & 0x00FF_FFFF);
            if tate_ccw90 {
                for py in (y0 as usize)..=(y1 as usize) {
                    let row = py * SCREEN_W;
                    for &ex in &[x0 as usize, x1 as usize] {
                        canvas.pixels[row + ex] = blend_pixel(canvas.pixels[row + ex], edge_col);
                    }
                }
            } else {
                for &ey in &[y0, y1] {
                    let row = ey as usize * SCREEN_W;
                    for px in (x0 as usize)..=(x1 as usize) {
                        canvas.pixels[row + px] = blend_pixel(canvas.pixels[row + px], edge_col);
                    }
                }
            }
        }
    } else {
        let t2 = ((collapse - 0.65) / 0.35).clamp(0.0, 1.0);
        let env = (1.0 - t2 * t2).clamp(0.0, 1.0);
        if env <= 0.01 {
            return;
        }

        let inv = 1.0 - t2;
        let rgb = phosphor_tint & 0x00FF_FFFF;

        if tate_ccw90 {
            let half_h = ((SCREEN_H as f32 * 0.46) * inv * inv).round() as i32;
            if half_h > 0 {
                let ly0 = (cy - half_h).max(0);
                let ly1 = (cy + half_h).min(SCREEN_H as i32 - 1);
                let half_f = (half_h as f32).max(1.0);
                for py in ly0..=ly1 {
                    let v_dist = ((py - cy).abs() as f32 / half_f).clamp(0.0, 1.0);
                    let v_falloff = 1.0 - 0.65 * v_dist * v_dist;
                    let row = py as usize * SCREEN_W;
                    for ox in -2i32..=2 {
                        let px = cx + ox;
                        if px < 0 || px >= SCREEN_W as i32 {
                            continue;
                        }
                        let h_falloff = match ox.abs() {
                            0 => 1.0f32,
                            1 => 0.65,
                            _ => 0.25,
                        };
                        let a = (255.0 * env * h_falloff * v_falloff)
                            .round()
                            .clamp(0.0, 255.0) as u32;
                        if a > 0 {
                            let src = (a << 24) | rgb;
                            canvas.pixels[row + px as usize] =
                                blend_pixel(canvas.pixels[row + px as usize], src);
                        }
                    }
                }
            }
        } else {
            let half_w = ((SCREEN_W as f32 * 0.46) * inv * inv).round() as i32;
            if half_w > 0 {
                let lx0 = (cx - half_w).max(0);
                let lx1 = (cx + half_w).min(SCREEN_W as i32 - 1);
                let half_f = (half_w as f32).max(1.0);
                for oy in -2i32..=2 {
                    let py = cy + oy;
                    if py < 0 || py >= SCREEN_H as i32 {
                        continue;
                    }
                    let v_falloff = match oy.abs() {
                        0 => 1.0f32,
                        1 => 0.65,
                        _ => 0.25,
                    };
                    let row = py as usize * SCREEN_W;
                    for px in lx0..=lx1 {
                        let h_dist = ((px - cx).abs() as f32 / half_f).clamp(0.0, 1.0);
                        let h_falloff = 1.0 - 0.65 * h_dist * h_dist;
                        let a = (255.0 * env * v_falloff * h_falloff)
                            .round()
                            .clamp(0.0, 255.0) as u32;
                        if a > 0 {
                            let src = (a << 24) | rgb;
                            canvas.pixels[row + px as usize] =
                                blend_pixel(canvas.pixels[row + px as usize], src);
                        }
                    }
                }
            }
        }

        // Center phosphor bloom dot
        let dot_r = (3.5 + 8.5 * env).ceil() as i32;
        let dot_rf = dot_r as f32;
        for oy in -dot_r..=dot_r {
            let py = cy + oy;
            if py < 0 || py >= SCREEN_H as i32 {
                continue;
            }
            let row = py as usize * SCREEN_W;
            for ox in -dot_r..=dot_r {
                let px = cx + ox;
                if px < 0 || px >= SCREEN_W as i32 {
                    continue;
                }
                let d = (((ox * ox + oy * oy) as f32).sqrt() / dot_rf).clamp(0.0, 1.0);
                let falloff = (1.0 - d) * (1.0 - d);
                let a = (255.0 * env * falloff).round().clamp(0.0, 255.0) as u32;
                if a > 0 {
                    // Pure white hot core fading to accent-tinted outer halo
                    let col = if d < 0.35 {
                        (a << 24) | 0x00FF_FFFF
                    } else {
                        (a << 24) | rgb
                    };
                    canvas.pixels[row + px as usize] =
                        blend_pixel(canvas.pixels[row + px as usize], col);
                }
            }
        }
    }
}

fn render_handheld_lcd_transition_frame(canvas: &mut Canvas, snapshot: &[u32], collapse: f32) {
    // Smooth cubic ease-in-out backlight dimming (`1.0` -> `0.0`), with subtle top/bottom edge
    // vignette simulating handheld LCD backlight ramp-down / warm-up using integer math.
    let smooth = collapse * collapse * (3.0 - 2.0 * collapse);
    let base_keep = (1.0 - smooth).clamp(0.0, 1.0);
    let half_h = (SCREEN_H as f32) * 0.5;
    let vignette_strength = 0.28 * collapse;

    for y in 0..SCREEN_H {
        let ny = ((y as f32 - half_h).abs() / half_h).clamp(0.0, 1.0);
        let row_keep = (base_keep * (1.0 - vignette_strength * ny * ny)).clamp(0.0, 1.0);
        let mul = (row_keep * 256.0).round() as u32;
        let row = y * SCREEN_W;
        if mul == 0 {
            canvas.pixels[row..row + SCREEN_W].fill(0xFF00_0000);
            continue;
        }
        for x in 0..SCREEN_W {
            let c = snapshot[row + x];
            let r = (((c >> 16) & 0xFF) * mul) >> 8;
            let g = (((c >> 8) & 0xFF) * mul) >> 8;
            let b = ((c & 0xFF) * mul) >> 8;
            canvas.pixels[row + x] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn lerp_argb_interpolates_endpoints_and_midpoint() {
        let a = 0xFF00_0000;
        let b = 0xFFFF_8040;
        assert_eq!(lerp_argb(a, b, 0.0), a);
        assert_eq!(lerp_argb(a, b, 1.0), b);
        let mid = lerp_argb(a, b, 0.5);
        assert_eq!((mid >> 24) & 0xFF, 0xFF);
        assert_eq!((mid >> 16) & 0xFF, 0x80);
        assert_eq!((mid >> 8) & 0xFF, 0x40);
        assert_eq!(mid & 0xFF, 0x20);
    }

    #[test]
    fn page_transition_respects_animation_speed_and_easing() {
        let t0 = Instant::now();
        assert!(PageTransitionState::new_at(1, 0xFF38_BDF8, AnimationSpeed::Off, t0).is_none());

        let fast = PageTransitionState::new_at(-1, 0xFF38_BDF8, AnimationSpeed::Fast, t0).unwrap();
        assert_eq!(fast.duration_ms, 200);
        assert_eq!(fast.dir, -1);
        assert_eq!(fast.axis, TransitionAxis::Horizontal);

        let full = PageTransitionState::new_at(1, 0xFFFF_0000, AnimationSpeed::Full, t0).unwrap();
        assert_eq!(full.duration_ms, 360);

        let f0 = full.sample_at(t0, 0xFF00_00FF);
        assert!(f0.active);
        assert_eq!(f0.axis, TransitionAxis::Horizontal);
        assert_eq!(f0.list_dx, 64);
        assert_eq!(f0.stage_dx, 84);
        assert_eq!(f0.list_dy, 0);
        assert_eq!(f0.stage_dy, 0);
        assert!(f0.stage_dx > f0.list_dx);
        assert!((f0.content_alpha - 0.15).abs() < 0.01);
        assert_eq!(f0.display_accent, 0xFFFF_0000);

        let f_mid = full.sample_at(t0 + Duration::from_millis(180), 0xFF00_00FF);
        assert!(f_mid.active);
        assert!(f_mid.list_dx > 0 && f_mid.list_dx < 64);
        assert!(f_mid.stage_dx > f_mid.list_dx);
        assert_eq!(f_mid.list_dy, 0);
        assert_eq!(f_mid.stage_dy, 0);
        assert!(f_mid.content_alpha > 0.7 && f_mid.content_alpha < 1.0);

        let f_end = full.sample_at(t0 + Duration::from_millis(380), 0xFF00_00FF);
        assert!(!f_end.active);
        assert_eq!(f_end.list_dx, 0);
        assert_eq!(f_end.stage_dx, 0);
        assert_eq!(f_end.list_dy, 0);
        assert_eq!(f_end.stage_dy, 0);
        assert_eq!(f_end.content_alpha, 1.0);
        assert_eq!(f_end.display_accent, 0xFF00_00FF);
    }

    #[test]
    fn page_transition_vertical_axis_slides_y_only() {
        let t0 = Instant::now();
        let down = PageTransitionState::new_at_with_axis(
            1,
            TransitionAxis::Vertical,
            0xFFFF_0000,
            AnimationSpeed::Full,
            t0,
        )
        .unwrap();
        let f0 = down.sample_at(t0, 0xFF00_00FF);
        assert!(f0.active);
        assert_eq!(f0.axis, TransitionAxis::Vertical);
        assert_eq!(f0.list_dx, 0);
        assert_eq!(f0.stage_dx, 0);
        assert_eq!(f0.list_dy, 24);
        assert_eq!(f0.stage_dy, 48);
        assert!(f0.stage_dy > f0.list_dy);

        let up = PageTransitionState::new_at_with_axis(
            -1,
            TransitionAxis::Vertical,
            0xFFFF_0000,
            AnimationSpeed::Fast,
            t0,
        )
        .unwrap();
        let u0 = up.sample_at(t0, 0xFF00_00FF);
        assert_eq!(u0.list_dx, 0);
        assert_eq!(u0.stage_dx, 0);
        assert_eq!(u0.list_dy, -24);
        assert_eq!(u0.stage_dy, -48);

        let u_end = up.sample_at(t0 + Duration::from_millis(220), 0xFF00_00FF);
        assert!(!u_end.active);
        assert_eq!(u_end.list_dy, 0);
        assert_eq!(u_end.stage_dy, 0);
    }

    #[test]
    fn page_transition_interruption_preserves_mid_flight_accent() {
        let t0 = Instant::now();
        let red = 0xFFFF_0000;
        let blue = 0xFF00_00FF;
        let green = 0xFF00_FF00;

        let first = PageTransitionState::new_at(1, red, AnimationSpeed::Full, t0).unwrap();
        let mid_time = t0 + Duration::from_millis(180);
        let mid_accent = first.sample_at(mid_time, blue).display_accent;
        assert_ne!(mid_accent, red);
        assert_ne!(mid_accent, blue);

        // Rapid second press starts from the in-flight blended accent rather than snapping
        let second =
            PageTransitionState::new_at(1, mid_accent, AnimationSpeed::Full, mid_time).unwrap();
        let s0 = second.sample_at(mid_time, green);
        assert_eq!(s0.display_accent, mid_accent);
        let s_end = second.sample_at(mid_time + Duration::from_millis(380), green);
        assert_eq!(s_end.display_accent, green);
    }

    #[test]
    fn page_sweep_rail_renders_safely_in_both_directions() {
        let mut canvas = Canvas::new();
        canvas.pixels.fill(0xFF00_0000);
        render_page_sweep_rail(&mut canvas, 55, 1, 0.35, 0xFF38_BDF8);
        assert!(canvas.pixels[55 * SCREEN_W..57 * SCREEN_W]
            .iter()
            .any(|&p| p != 0xFF00_0000));

        canvas.pixels.fill(0xFF00_0000);
        render_page_sweep_rail(&mut canvas, 55, -1, 0.5, 0xFF22_C55E);
        assert!(canvas.pixels[55 * SCREEN_W..57 * SCREEN_W]
            .iter()
            .any(|&p| p != 0xFF00_0000));

        // Finished progress draws nothing
        canvas.pixels.fill(0xFF00_0000);
        render_page_sweep_rail(&mut canvas, 55, 1, 1.0, 0xFF38_BDF8);
        assert!(canvas.pixels[55 * SCREEN_W..57 * SCREEN_W]
            .iter()
            .all(|&p| p == 0xFF00_0000));
    }

    #[test]
    fn launch_transition_style_maps_handheld_vs_crt() {
        assert_eq!(
            LaunchTransitionStyle::for_platform_category(PlatformCategory::Handheld),
            LaunchTransitionStyle::HandheldLcd
        );
        for cat in [
            PlatformCategory::CartConsole,
            PlatformCategory::DiscConsole,
            PlatformCategory::Arcade,
            PlatformCategory::Ports,
        ] {
            assert_eq!(
                LaunchTransitionStyle::for_platform_category(cat),
                LaunchTransitionStyle::Crt
            );
        }
        assert_eq!(launch_transition_duration_ms(AnimationSpeed::Full), 300);
        assert_eq!(launch_transition_duration_ms(AnimationSpeed::Fast), 170);
        assert_eq!(launch_transition_duration_ms(AnimationSpeed::Off), 0);
        assert_eq!(launch_dim_out_duration_ms(AnimationSpeed::Full), 200);
        assert_eq!(launch_dim_out_duration_ms(AnimationSpeed::Fast), 140);
        assert_eq!(launch_dim_out_duration_ms(AnimationSpeed::Off), 0);
    }

    #[test]
    fn crt_launch_transition_collapses_and_expands_cleanly() {
        let snapshot = vec![0xFF40_80C0; SCREEN_W * SCREEN_H];
        let mut canvas = Canvas::new();
        let center_idx = (SCREEN_H / 2) * SCREEN_W + (SCREEN_W / 2);

        // EnterGame = CRT power-ON (开屏展开): pure black -> phosphor line/dot -> expanding band -> full frame
        render_launch_transition_frame(
            &mut canvas,
            &snapshot,
            LaunchTransitionStyle::Crt,
            LaunchTransitionDir::EnterGame,
            0.0,
            0xFF38_BDF8,
        );
        assert!(canvas.pixels.iter().all(|&p| p == 0xFF00_0000));

        render_launch_transition_frame(
            &mut canvas,
            &snapshot,
            LaunchTransitionStyle::Crt,
            LaunchTransitionDir::EnterGame,
            0.22,
            0xFF38_BDF8,
        );
        assert_eq!(canvas.pixels[0], 0xFF00_0000);
        assert_ne!(canvas.pixels[center_idx], 0xFF00_0000);

        render_launch_transition_frame(
            &mut canvas,
            &snapshot,
            LaunchTransitionStyle::Crt,
            LaunchTransitionDir::EnterGame,
            0.6,
            0xFF38_BDF8,
        );
        assert_eq!(canvas.pixels[0], 0xFF00_0000);
        assert_ne!(canvas.pixels[center_idx], 0xFF00_0000);

        render_launch_transition_frame(
            &mut canvas,
            &snapshot,
            LaunchTransitionStyle::Crt,
            LaunchTransitionDir::EnterGame,
            1.0,
            0xFF38_BDF8,
        );
        assert_eq!(canvas.pixels[0], 0xFF40_80C0);

        // ExitGame = CRT power-OFF (息屏收束): full frame -> collapsing band -> phosphor line/dot -> pure black
        render_launch_transition_frame(
            &mut canvas,
            &snapshot,
            LaunchTransitionStyle::Crt,
            LaunchTransitionDir::ExitGame,
            0.0,
            0xFF38_BDF8,
        );
        assert_eq!(canvas.pixels[0], 0xFF40_80C0);

        render_launch_transition_frame(
            &mut canvas,
            &snapshot,
            LaunchTransitionStyle::Crt,
            LaunchTransitionDir::ExitGame,
            0.4,
            0xFF38_BDF8,
        );
        assert_eq!(canvas.pixels[0], 0xFF00_0000);
        assert_ne!(canvas.pixels[center_idx], 0xFF00_0000);

        render_launch_transition_frame(
            &mut canvas,
            &snapshot,
            LaunchTransitionStyle::Crt,
            LaunchTransitionDir::ExitGame,
            0.78,
            0xFF38_BDF8,
        );
        assert_eq!(canvas.pixels[0], 0xFF00_0000);
        assert_ne!(canvas.pixels[center_idx], 0xFF00_0000);

        render_launch_transition_frame(
            &mut canvas,
            &snapshot,
            LaunchTransitionStyle::Crt,
            LaunchTransitionDir::ExitGame,
            1.0,
            0xFF38_BDF8,
        );
        assert!(canvas.pixels.iter().all(|&p| p == 0xFF00_0000));
    }

    #[test]
    fn handheld_lcd_transition_dims_smoothly_with_vignette() {
        let snapshot = vec![0xFF80_8080; SCREEN_W * SCREEN_H];
        let mut canvas = Canvas::new();

        render_launch_transition_frame(
            &mut canvas,
            &snapshot,
            LaunchTransitionStyle::HandheldLcd,
            LaunchTransitionDir::EnterGame,
            0.5,
            0xFF38_BDF8,
        );
        let top_r = (canvas.pixels[SCREEN_W / 2] >> 16) & 0xFF;
        let mid_r = (canvas.pixels[(SCREEN_H / 2) * SCREEN_W + SCREEN_W / 2] >> 16) & 0xFF;
        assert!(mid_r > 0 && mid_r < 0x80);
        assert!(top_r < mid_r, "edge should dim slightly faster than center");

        render_launch_transition_frame(
            &mut canvas,
            &snapshot,
            LaunchTransitionStyle::HandheldLcd,
            LaunchTransitionDir::EnterGame,
            1.0,
            0xFF38_BDF8,
        );
        assert!(canvas.pixels.iter().all(|&p| p == 0xFF00_0000));

        render_launch_transition_frame(
            &mut canvas,
            &snapshot,
            LaunchTransitionStyle::HandheldLcd,
            LaunchTransitionDir::ExitGame,
            1.0,
            0xFF38_BDF8,
        );
        assert_eq!(canvas.pixels[0], 0xFF80_8080);
    }

    #[test]
    fn crt_tate_ccw90_collapses_into_vertical_beam() {
        let mut canvas = Canvas::new();
        let snapshot = vec![0xFF40_6080; SCREEN_W * SCREEN_H];
        render_launch_transition_frame_rotated(
            &mut canvas,
            &snapshot,
            LaunchTransitionStyle::Crt,
            LaunchTransitionDir::ExitGame,
            0.75,
            0xFF38_BDF8,
            true,
        );
        let cx = SCREEN_W / 2;
        let cy = SCREEN_H / 2;
        assert_ne!(canvas.pixels[(cy - 80) * SCREEN_W + cx], 0xFF00_0000);
        assert_eq!(canvas.pixels[cy * SCREEN_W + (cx - 120)], 0xFF00_0000);
    }

    #[test]
    fn motion_config_controls_page_transition_and_launch_pref() {
        let t0 = Instant::now();
        let none_motion = ThemeMotion {
            page_transition: PageTransitionKind::None,
            ..ThemeMotion::default()
        };
        assert!(
            PageTransitionState::new_at_with_motion(
                1,
                TransitionAxis::Horizontal,
                0xFF11_2233,
                AnimationSpeed::Full,
                &none_motion,
                t0,
            )
            .is_none()
        );

        let fade_motion = ThemeMotion {
            page_transition: PageTransitionKind::Fade,
            easing: EasingCurve::Linear,
            duration_ms: Some(240),
            ..ThemeMotion::default()
        };
        let st = PageTransitionState::new_at_with_motion(
            1,
            TransitionAxis::Horizontal,
            0xFF11_2233,
            AnimationSpeed::Full,
            &fade_motion,
            t0,
        )
        .expect("fade transition should start");
        assert_eq!(st.duration_ms, 240);
        let mid = st.sample_at(t0 + std::time::Duration::from_millis(120), 0xFFAA_BBCC);
        assert!(mid.active);
        assert_eq!(mid.list_dx, 0);
        assert_eq!(mid.stage_dx, 0);
        assert_eq!(mid.sweep_dir, 0);

        assert_eq!(
            LaunchTransitionStyle::resolve_with_pref(
                PlatformCategory::Handheld,
                LaunchTransitionPref::Crt
            ),
            Some(LaunchTransitionStyle::Crt)
        );
        assert_eq!(
            LaunchTransitionStyle::resolve_with_pref(
                PlatformCategory::CartConsole,
                LaunchTransitionPref::None
            ),
            None
        );
    }
}
