//! In-game full 16-button remapping & frame-accurate Turbo rapid-fire engine,
//! plus native Pause Menu remap submenu renderer.

use super::state::visible_window;
use crate::canvas::{Canvas, SCREEN_H, SCREEN_W, parse_hex_color, with_alpha};
use crate::sdl2::InputAction;
use flux_libretro::JoypadState;
use flux_mod::{ControlProfile, GameButton, ThemeScheme, ThemeVariant, UserPrefs};

#[inline]
pub fn read_joy_button(joy: &JoypadState, btn: GameButton) -> bool {
    match btn {
        GameButton::Up => joy.up,
        GameButton::Down => joy.down,
        GameButton::Left => joy.left,
        GameButton::Right => joy.right,
        GameButton::A => joy.a,
        GameButton::B => joy.b,
        GameButton::X => joy.x,
        GameButton::Y => joy.y,
        GameButton::L1 => joy.l,
        GameButton::R1 => joy.r,
        GameButton::L2 => joy.l2,
        GameButton::R2 => joy.r2,
        GameButton::L3 => joy.l3,
        GameButton::R3 => joy.r3,
        GameButton::Start => joy.start,
        GameButton::Select => joy.select,
    }
}

#[inline]
pub fn write_joy_button(joy: &mut JoypadState, btn: GameButton, pressed: bool) {
    if !pressed {
        return;
    }
    match btn {
        GameButton::Up => joy.up = true,
        GameButton::Down => joy.down = true,
        GameButton::Left => joy.left = true,
        GameButton::Right => joy.right = true,
        GameButton::A => joy.a = true,
        GameButton::B => joy.b = true,
        GameButton::X => joy.x = true,
        GameButton::Y => joy.y = true,
        GameButton::L1 => joy.l = true,
        GameButton::R1 => joy.r = true,
        GameButton::L2 => joy.l2 = true,
        GameButton::R2 => joy.r2 = true,
        GameButton::L3 => joy.l3 = true,
        GameButton::R3 => joy.r3 = true,
        GameButton::Start => joy.start = true,
        GameButton::Select => joy.select = true,
    }
}

/// Apply full 16-button remapping and frame-accurate Turbo duty-cycle pulsing.
///
/// Analog stick axes (`lx`, `ly`, `rx`, `ry`) are preserved verbatim.
/// Multiple physical buttons mapped to the same target button are logically ORed.
/// A button mapped to `RemapTarget::Disabled` emits no input.
pub fn apply_controls(
    raw: JoypadState,
    profile: &ControlProfile,
    frame_counter: u64,
    core_fps: f64,
) -> JoypadState {
    if profile.remap.is_empty() && profile.turbo_buttons.is_empty() {
        return raw;
    }

    let mut out = JoypadState {
        lx: raw.lx,
        ly: raw.ly,
        rx: raw.rx,
        ry: raw.ry,
        ..JoypadState::default()
    };

    let fps = if core_fps.is_finite() && core_fps >= 10.0 {
        core_fps
    } else {
        60.0
    };
    let hz = profile.effective_turbo_hz() as f64;
    let period = (fps / hz).round().max(2.0) as u64;
    let half = (period / 2).max(1);
    let turbo_high = (frame_counter % period) < half;

    for phys in GameButton::ALL {
        if !read_joy_button(&raw, phys) {
            continue;
        }
        if profile.is_turbo(phys) && !turbo_high {
            continue;
        }
        if let Some(target) = profile.effective_target(phys).as_button() {
            write_joy_button(&mut out, target, true);
        }
    }

    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemapScope {
    Game,
    Global,
}

impl RemapScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Game => "单游戏专属",
            Self::Global => "全局默认",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Game => Self::Global,
            Self::Global => Self::Game,
        }
    }
}

/// Total rows in the Remap & Turbo submenu:
/// - `0..16`: all 16 `GameButton::ALL` buttons
/// - `16`: Turbo frequency (Hz)
/// - `17`: Reset current scope to defaults
pub const REMAP_MENU_COUNT: usize = 18;

#[derive(Debug, Clone)]
pub struct RemapMenuState {
    pub scope: RemapScope,
    pub selected_idx: usize,
    pub rom_key: String,
}

impl RemapMenuState {
    pub fn new(rom_key: String, has_game_override: bool) -> Self {
        Self {
            scope: if has_game_override {
                RemapScope::Game
            } else {
                RemapScope::Game
            },
            selected_idx: 0,
            rom_key,
        }
    }

    /// Resolve a mutable reference to the active scope's `ControlProfile`.
    /// Editing in `RemapScope::Game` materializes a per-game entry cloned from `global_controls` if absent.
    pub fn active_profile_mut<'a>(&self, prefs: &'a mut UserPrefs) -> &'a mut ControlProfile {
        match self.scope {
            RemapScope::Global => &mut prefs.global_controls,
            RemapScope::Game => {
                let fallback = prefs.global_controls.clone();
                prefs
                    .game_controls
                    .entry(self.rom_key.clone())
                    .or_insert(fallback)
            }
        }
    }

    pub fn active_profile<'a>(&self, prefs: &'a UserPrefs) -> &'a ControlProfile {
        match self.scope {
            RemapScope::Global => &prefs.global_controls,
            RemapScope::Game => prefs.effective_control_profile(&self.rom_key),
        }
    }

    pub fn has_per_game_override(&self, prefs: &UserPrefs) -> bool {
        prefs.game_controls.contains_key(&self.rom_key)
    }

    /// Handle one UI `InputAction`. Returns `(closed, modified, optional_toast)`.
    pub fn handle_action(
        &mut self,
        action: InputAction,
        prefs: &mut UserPrefs,
    ) -> (bool, bool, Option<String>) {
        match action {
            InputAction::Back => (true, false, None),
            InputAction::Up => {
                self.selected_idx = if self.selected_idx == 0 {
                    REMAP_MENU_COUNT - 1
                } else {
                    self.selected_idx - 1
                };
                (false, false, None)
            }
            InputAction::Down => {
                self.selected_idx = (self.selected_idx + 1) % REMAP_MENU_COUNT;
                (false, false, None)
            }
            InputAction::PlatformMenu => {
                // Y: toggle between per-game and global profile scope
                self.scope = self.scope.toggle();
                (
                    false,
                    false,
                    Some(format!("作用域已切换: {}", self.scope.label())),
                )
            }
            InputAction::ToggleTheme => {
                // X: toggle Turbo on the selected button
                if let Some(&btn) = GameButton::ALL.get(self.selected_idx) {
                    let prof = self.active_profile_mut(prefs);
                    let on = prof.toggle_turbo(btn);
                    let msg = if on {
                        format!("{} 连发: 开启 ({}Hz)", btn.short_label(), prof.effective_turbo_hz())
                    } else {
                        format!("{} 连发: 关闭", btn.short_label())
                    };
                    (false, true, Some(msg))
                } else {
                    (false, false, None)
                }
            }
            InputAction::Left | InputAction::Right | InputAction::Confirm => {
                let dir: i8 = if action == InputAction::Left { -1 } else { 1 };
                match self.selected_idx {
                    idx if idx < GameButton::ALL.len() => {
                        let phys = GameButton::ALL[idx];
                        let prof = self.active_profile_mut(prefs);
                        let next = prof.effective_target(phys).cycle(dir);
                        prof.set_remap(phys, next);
                        (false, true, None)
                    }
                    16 => {
                        let prof = self.active_profile_mut(prefs);
                        let hz = prof.cycle_turbo_hz(dir);
                        (false, true, Some(format!("连发频率: {hz} Hz")))
                    }
                    17 if action == InputAction::Confirm => {
                        match self.scope {
                            RemapScope::Game => {
                                prefs.game_controls.remove(&self.rom_key);
                                (
                                    false,
                                    true,
                                    Some("已重置单游戏按键映射（恢复跟随全局）".to_string()),
                                )
                            }
                            RemapScope::Global => {
                                prefs.global_controls.reset();
                                (false, true, Some("已恢复全局默认按键映射".to_string()))
                            }
                        }
                    }
                    _ => (false, false, None),
                }
            }
            _ => (false, false, None),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_remap_submenu(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    game_title: &str,
    menu: &RemapMenuState,
    prefs: &UserPrefs,
    accent: u32,
) {
    let is_light = theme.variant == ThemeVariant::Light;
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let badge_bg = parse_hex_color(&theme.badge_bg, 0xFF23_2A39);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_subtle = if is_light { 0xFF4B_5563 } else { 0xFF9B_A5B7 };
    let divider = parse_hex_color(&theme.divider_color, 0xFF26_2E3F);
    let hairline = with_alpha(
        if is_light { 0x0000_0000 } else { 0x00FF_FFFF },
        (theme.hairline_alpha.clamp(0.0, 1.0) * 255.0) as u8,
    );

    let scrim = if is_light { 0xB8F0_ECE4 } else { 0xC407_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mw = 820;
    let mh = 620;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, with_alpha(card_bg, 248));
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(25);
    let sub_sz = theme.scaled_font(16);
    let title = format!("按键改键与连发 (16 键全可改) · {game_title}");
    canvas.draw_text_ellipsis(mx + 28, my + 18, title_sz, txt_main, mw - 220, &title);

    // Scope badge on top-right
    let scope_txt = match menu.scope {
        RemapScope::Game if menu.has_per_game_override(prefs) => "单游戏专属 · 已自定义",
        RemapScope::Game => "单游戏专属 · 跟随全局",
        RemapScope::Global => "全局默认配置",
    };
    let sw = canvas.measure_text(sub_sz, scope_txt) + 20;
    let sx = mx + mw - 28 - sw;
    canvas.fill_round_rect(sx, my + 18, sw, 30, 8, with_alpha(accent, 42));
    canvas.stroke_round_rect(sx, my + 18, sw, 30, 8, with_alpha(accent, 175));
    canvas.draw_text_centered(
        sx + sw / 2,
        my + 18 + (30 - sub_sz as i32) / 2,
        sub_sz,
        accent,
        sw - 8,
        scope_txt,
    );

    let hint = "◀▶/A 修改映射  ·  X 开关连发  ·  Y 切单游戏/全局  ·  BACK/B 返回";
    canvas.draw_text_ellipsis(mx + 28, my + 54, sub_sz, txt_subtle, mw - 56, hint);
    canvas.fill_rect(mx + 28, my + 82, mw - 56, 1, with_alpha(divider, 160));

    let profile = menu.active_profile(prefs);
    let vis_rows = 11usize;
    let (ws, we) = visible_window(REMAP_MENU_COUNT, menu.selected_idx, vis_rows);
    let row_h = 44;
    let start_y = my + 94;
    let lbl_sz = theme.scaled_font(19);
    let val_sz = theme.scaled_font(17);

    for (slot, idx) in (ws..we).enumerate() {
        let ry = start_y + slot as i32 * row_h;
        let selected = idx == menu.selected_idx;
        if selected {
            canvas.fill_round_rect(mx + 24, ry, mw - 48, row_h - 4, 10, surface);
            canvas.stroke_round_rect(mx + 24, ry, mw - 48, row_h - 4, 10, hairline);
            let bar_col = if idx == 17 { 0xFFEF_4444 } else { accent };
            canvas.fill_round_rect(mx + 30, ry + 8, 4, row_h - 20, 2, bar_col);
        }

        let ty = ry + (row_h - 4 - lbl_sz as i32) / 2;
        let vy = ry + (row_h - 4 - val_sz as i32) / 2;
        let lcol = if selected { txt_main } else { txt_subtle };

        if idx < GameButton::ALL.len() {
            let phys = GameButton::ALL[idx];
            let target = profile.effective_target(phys);
            let is_remapped = target != flux_mod::RemapTarget::from_button(phys);
            let is_turbo = profile.is_turbo(phys);

            canvas.draw_text(mx + 46, ty, lbl_sz, lcol, 240, phys.label());

            let target_str = if is_remapped {
                format!("◀  {}  ▶", target.label())
            } else {
                format!("◀  {} (默认)  ▶", target.label())
            };
            let tcol = if is_remapped {
                accent
            } else if selected {
                txt_main
            } else {
                txt_subtle
            };
            let tw = canvas.measure_text(val_sz, &target_str);
            let target_right = mx + mw - 148;
            canvas.draw_text(target_right - tw, vy, val_sz, tcol, tw + 8, &target_str);

            // Turbo pill on right
            let turbo_lbl = if is_turbo { "TURBO 开" } else { "连发 关" };
            let pill_w = 96;
            let pill_x = mx + mw - 38 - pill_w;
            let pill_y = ry + 6;
            let pill_h = row_h - 16;
            let pbg = if is_turbo {
                with_alpha(0xFF22_C55E, 48)
            } else {
                badge_bg
            };
            let pfg = if is_turbo { 0xFF22_C55E } else { txt_subtle };
            let pbd = if is_turbo {
                with_alpha(0xFF22_C55E, 180)
            } else {
                hairline
            };
            canvas.fill_round_rect(pill_x, pill_y, pill_w, pill_h, 7, pbg);
            canvas.stroke_round_rect(pill_x, pill_y, pill_w, pill_h, 7, pbd);
            canvas.draw_text_centered(
                pill_x + pill_w / 2,
                pill_y + (pill_h - sub_sz as i32) / 2,
                sub_sz,
                pfg,
                pill_w - 6,
                turbo_lbl,
            );
        } else if idx == 16 {
            canvas.draw_text(mx + 46, ty, lbl_sz, lcol, 240, "连发频率 (Turbo)");
            let val = format!("◀  {} Hz  ▶", profile.effective_turbo_hz());
            let vw = canvas.measure_text(val_sz, &val);
            let vcol = if selected { accent } else { txt_subtle };
            canvas.draw_text(mx + mw - 42 - vw, vy, val_sz, vcol, vw + 8, &val);
        } else {
            let lbl = match menu.scope {
                RemapScope::Game => "重置单游戏映射",
                RemapScope::Global => "重置全局默认映射",
            };
            canvas.draw_text(mx + 46, ty, lbl_sz, lcol, 280, lbl);
            let val = "A 一键恢复默认";
            let vw = canvas.measure_text(val_sz, val);
            let vcol = if selected { 0xFFEF_4444 } else { txt_subtle };
            canvas.draw_text(mx + mw - 42 - vw, vy, val_sz, vcol, vw + 8, val);
        }
    }

    // Subtle scroll bar + footer summary
    let track_x = mx + mw - 14;
    let track_y = start_y + 2;
    let track_h = vis_rows as i32 * row_h - 8;
    canvas.fill_round_rect(track_x, track_y, 4, track_h, 2, with_alpha(txt_subtle, 50));
    let thumb_h = ((track_h * vis_rows as i32) / REMAP_MENU_COUNT as i32).max(36);
    let max_start = REMAP_MENU_COUNT.saturating_sub(vis_rows).max(1);
    let thumb_y = track_y + ((track_h - thumb_h) * ws as i32) / max_start as i32;
    canvas.fill_round_rect(track_x, thumb_y, 4, thumb_h, 2, with_alpha(accent, 210));

    let foot = format!(
        "当前已改键 {} 项 · 连发 {} 项 · {} / {}",
        profile.remap.len(),
        profile.turbo_buttons.len(),
        menu.selected_idx + 1,
        REMAP_MENU_COUNT
    );
    canvas.draw_text_ellipsis(mx + 28, my + mh - 32, sub_sz, txt_subtle, mw - 56, &foot);
}

#[cfg(test)]
mod tests {
    use super::*;
    use flux_mod::RemapTarget;

    #[test]
    fn every_single_one_of_16_buttons_can_be_remapped_and_disabled() {
        for (i, &phys) in GameButton::ALL.iter().enumerate() {
            let target = GameButton::ALL[(i + 3) % GameButton::ALL.len()];
            let mut profile = ControlProfile::default();
            profile.set_remap(phys, RemapTarget::from_button(target));

            let mut raw = JoypadState::default();
            write_joy_button(&mut raw, phys, true);
            raw.lx = 1234;
            raw.ry = -4321;

            let mapped = apply_controls(raw, &profile, 0, 60.0);
            assert!(
                read_joy_button(&mapped, target),
                "expected {phys:?} -> {target:?} to be pressed"
            );
            assert!(
                !read_joy_button(&mapped, phys),
                "expected original {phys:?} not pressed when remapped to {target:?}"
            );
            assert_eq!((mapped.lx, mapped.ry), (1234, -4321));

            // Disable the button completely
            profile.set_remap(phys, RemapTarget::Disabled);
            let disabled = apply_controls(raw, &profile, 0, 60.0);
            for b in GameButton::ALL {
                assert!(
                    !read_joy_button(&disabled, b),
                    "disabled {phys:?} should not emit {b:?}"
                );
            }
        }
    }

    #[test]
    fn turbo_pulses_at_configured_rate_and_combines_with_remap() {
        let mut profile = ControlProfile::default();
        profile.set_remap(GameButton::Y, RemapTarget::A);
        profile.toggle_turbo(GameButton::Y);
        profile.turbo_hz = 15; // 60 / 15 = 4 frames period => 2 high, 2 low

        let mut raw = JoypadState::default();
        raw.y = true;

        let seq: Vec<bool> = (0..8)
            .map(|f| apply_controls(raw, &profile, f, 60.0).a)
            .collect();
        assert_eq!(seq, vec![true, true, false, false, true, true, false, false]);
    }

    #[test]
    fn remap_menu_renders_and_handles_edits_cleanly() {
        let mut prefs = UserPrefs::default();
        let mut menu = RemapMenuState::new("/roms/gba/aria.gba".into(), false);
        // Move to A (index 4) and remap + enable turbo
        menu.selected_idx = 4;
        let (closed, modified, _) = menu.handle_action(InputAction::Right, &mut prefs);
        assert!(!closed && modified);
        let (_, modified_t, toast) = menu.handle_action(InputAction::ToggleTheme, &mut prefs);
        assert!(modified_t && toast.is_some());
        assert!(prefs.game_controls.contains_key("/roms/gba/aria.gba"));

        let mut canvas = Canvas::new();
        let theme = ThemeScheme::editorial_dark();
        render_remap_submenu(&mut canvas, &theme, "恶魔城", &menu, &prefs, 0xFF38_BDF8);
        assert_eq!(canvas.pixels.len(), SCREEN_W * SCREEN_H);
    }
}
