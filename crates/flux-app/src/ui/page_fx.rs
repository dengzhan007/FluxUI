//! Directional platform / category page-turn transition animation.
//!
//! Designed for solid 60 FPS on RK3562 (`1024×768` software `Canvas`):
//! - Time-based blended quad/cubic ease-out slide along either horizontal (`Left`/`Right`/`L1`/`R1`)
//!   or vertical (`Up`/`Down` in `ListStyle::Carousel` cover-gallery themes) axis with subtle parallax.
//! - Smooth quadratic ease-out content opacity ramp and ARGB accent-color interpolation
//!   (leaving `bg_cache` keyed on the target accent to avoid per-frame radial-glow rebuilds).
//! - Interruptible on rapid directional presses with continuous accent hue handoff.
//! - Honors `AnimationSpeed::{Full, Fast, Off}`.

use crate::canvas::{Canvas, SCREEN_H, SCREEN_W, blend_pixel};
use flux_mod::AnimationSpeed;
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
        let duration_ms = Self::duration_for(speed);
        if duration_ms == 0 {
            return None;
        }
        Some(Self {
            dir: if dir < 0 { -1 } else { 1 },
            axis,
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
        let inv = 1.0 - progress.clamp(0.0, 1.0);
        let inv2 = inv * inv;
        let rem = 0.4 * inv2 + 0.6 * inv2 * inv;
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
        if p >= 1.0 {
            return PageTransitionFrame::resting(target_accent);
        }
        let (list_dx, stage_dx, list_dy, stage_dy) = match self.axis {
            TransitionAxis::Horizontal => (
                self.slide_offset_px(p, Self::LIST_SLIDE_PX),
                self.slide_offset_px(p, Self::STAGE_SLIDE_PX),
                0,
                0,
            ),
            TransitionAxis::Vertical => (
                0,
                0,
                self.slide_offset_px(p, Self::VERTICAL_LIST_SLIDE_PX),
                self.slide_offset_px(p, Self::VERTICAL_STAGE_SLIDE_PX),
            ),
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
            sweep_dir: self.dir,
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
}
