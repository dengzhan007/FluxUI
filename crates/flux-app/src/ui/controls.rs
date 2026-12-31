//! In-game full 16-button remapping, frame-accurate Turbo rapid-fire engine,
//! and two-tab Remap & Game Hotkeys submenu with Press-A 5-second countdown
//! physical button capture.

use super::hotkeys::{
    ALL_HOTKEY_BUTTONS, HOTKEY_BUTTON_COUNT, hotkey_button_index, snapshot_physical_buttons,
};
use super::state::visible_window;
use crate::canvas::{Canvas, SCREEN_H, SCREEN_W, parse_hex_color, with_alpha};
use crate::sdl2::{InputAction, SystemButtons};
use flux_libretro::JoypadState;
use flux_mod::{
    ControlProfile, GameButton, HotkeyButton, HotkeyConfig, HotkeyTrigger, RemapTarget,
    ThemeScheme, ThemeVariant, UserPrefs,
};
use std::time::{Duration, Instant};

pub const CAPTURE_TIMEOUT_SECS: u64 = 5;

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

const TATE_RSTICK_DEADZONE: i16 = 12_000;

/// Rotate controls for TATE mode where the game image is rotated 90° counter-clockwise
/// and the user holds Pocket AIS rotated 90° clockwise:
/// - D-pad + right analog stick (digital) -> rotated 90° CCW into logical D-pad:
///   physical Left -> logical Up, Right -> Down, Up -> Right, Down -> Left.
/// - Face buttons ABXY (Nintendo layout: Top=X, Right=A, Bottom=B, Left=Y) rotated 90° CCW:
///   physical Y -> logical X, X -> A, A -> B, B -> Y.
/// - Both analog sticks' axes also rotate 90° CCW.
pub fn rotate_joypad_ccw90(joy: JoypadState) -> JoypadState {
    JoypadState {
        up: joy.left || joy.rx < -TATE_RSTICK_DEADZONE,
        down: joy.right || joy.rx > TATE_RSTICK_DEADZONE,
        left: joy.down || joy.ry > TATE_RSTICK_DEADZONE,
        right: joy.up || joy.ry < -TATE_RSTICK_DEADZONE,
        x: joy.y,
        a: joy.x,
        b: joy.a,
        y: joy.b,
        lx: joy.ly.saturating_neg(),
        ly: joy.lx,
        rx: joy.ry.saturating_neg(),
        ry: joy.rx,
        ..joy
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
        l2_analog: raw.l2_analog,
        r2_analog: raw.r2_analog,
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
pub enum RemapTab {
    GameButtons,
    Hotkeys,
}

impl RemapTab {
    pub fn toggle(self) -> Self {
        match self {
            Self::GameButtons => Self::Hotkeys,
            Self::Hotkeys => Self::GameButtons,
        }
    }

    pub fn row_count(self) -> usize {
        match self {
            Self::GameButtons => GAME_BUTTON_ROWS,
            Self::Hotkeys => HOTKEY_ROWS,
        }
    }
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

/// Tab 1 rows: `0..16` = all 16 `GameButton::ALL`, `16` = Turbo Hz, `17` = Reset.
pub const GAME_BUTTON_ROWS: usize = 18;

/// Tab 2 rows:
/// - `0`: 引导键 1 (default HOME)
/// - `1`: 引导键 2 (default SELECT)
/// - `2`: 按住快进 (default Hold R2)
/// - `3`: 锁定快进 (default DoubleTap R2)
/// - `4`: 按住回溯 (default Hold L2)
/// - `5`: 即时存档 (default Modifier + R1)
/// - `6`: 即时读档 (default Modifier + L1)
/// - `7`: 上一存档槽 (default Modifier + Left)
/// - `8`: 下一存档槽 (default Modifier + Right)
/// - `9`: 切换画面比例 (default Modifier + Up)
/// - `10`: 打开游戏攻略 (default Modifier + X)
/// - `11`: 切换 FPS 显示 (default Modifier + Y)
/// - `12`: 一键恢复默认快捷键
pub const HOTKEY_ROWS: usize = 15;

fn hotkey_row_label(idx: usize) -> &'static str {
    match idx {
        0 => "组合热键引导键 1",
        1 => "组合热键引导键 2",
        2 => "按住快进 (Hold)",
        3 => "锁定快进 (Toggle)",
        4 => "按住回溯 / 倒带",
        5 => "即时存档",
        6 => "即时读档",
        7 => "上一存档槽",
        8 => "下一存档槽",
        9 => "切换画面比例",
        10 => "打开游戏攻略",
        11 => "切换 FPS 显示",
        12 => "实时画面预览",
        13 => "游戏内截图",
        _ => "恢复默认快捷键",
    }
}

fn hotkey_trigger_ref(cfg: &HotkeyConfig, idx: usize) -> Option<&HotkeyTrigger> {
    match idx {
        2 => Some(&cfg.fast_forward_hold),
        3 => Some(&cfg.fast_forward),
        4 => Some(&cfg.rewind),
        5 => Some(&cfg.quick_save),
        6 => Some(&cfg.quick_load),
        7 => Some(&cfg.slot_prev),
        8 => Some(&cfg.slot_next),
        9 => Some(&cfg.aspect_cycle),
        10 => Some(&cfg.open_guide),
        11 => Some(&cfg.toggle_fps),
        12 => Some(&cfg.shader_panel),
        13 => Some(&cfg.screenshot),
        _ => None,
    }
}

fn hotkey_trigger_mut(cfg: &mut HotkeyConfig, idx: usize) -> Option<&mut HotkeyTrigger> {
    match idx {
        2 => Some(&mut cfg.fast_forward_hold),
        3 => Some(&mut cfg.fast_forward),
        4 => Some(&mut cfg.rewind),
        5 => Some(&mut cfg.quick_save),
        6 => Some(&mut cfg.quick_load),
        7 => Some(&mut cfg.slot_prev),
        8 => Some(&mut cfg.slot_next),
        9 => Some(&mut cfg.aspect_cycle),
        10 => Some(&mut cfg.open_guide),
        11 => Some(&mut cfg.toggle_fps),
        12 => Some(&mut cfg.shader_panel),
        13 => Some(&mut cfg.screenshot),
        _ => None,
    }
}

fn default_trigger_for_button(row_idx: usize, btn: HotkeyButton, current: &HotkeyTrigger) -> HotkeyTrigger {
    match current {
        HotkeyTrigger::Hold { .. } => HotkeyTrigger::Hold { button: btn },
        HotkeyTrigger::DoubleTap { window_ms, .. } => HotkeyTrigger::DoubleTap {
            button: btn,
            window_ms: *window_ms,
        },
        HotkeyTrigger::ShortPress { .. } => HotkeyTrigger::ShortPress { button: btn },
        HotkeyTrigger::LongPress { hold_ms, .. } => HotkeyTrigger::LongPress {
            button: btn,
            hold_ms: *hold_ms,
        },
        HotkeyTrigger::ModifierCombo { .. }
        | HotkeyTrigger::Combo { .. }
        | HotkeyTrigger::Disabled => match row_idx {
            2 | 4 => HotkeyTrigger::Hold { button: btn },
            3 => HotkeyTrigger::DoubleTap {
                button: btn,
                window_ms: 320,
            },
            _ => HotkeyTrigger::ModifierCombo { key: btn },
        },
    }
}

#[derive(Debug, Clone)]
pub struct CaptureState {
    pub tab: RemapTab,
    pub row_idx: usize,
    pub prompt_label: String,
    pub started_at: Instant,
    pub initial_held: [bool; HOTKEY_BUTTON_COUNT],
    pub prev_held: [bool; HOTKEY_BUTTON_COUNT],
}

impl CaptureState {
    pub fn remaining_secs(&self, now: Instant) -> u8 {
        let elapsed = now.duration_since(self.started_at);
        let timeout = Duration::from_secs(CAPTURE_TIMEOUT_SECS);
        if elapsed >= timeout {
            0
        } else {
            let rem_ms = (timeout - elapsed).as_millis() as u64;
            ((rem_ms + 999) / 1000).clamp(1, CAPTURE_TIMEOUT_SECS) as u8
        }
    }

    pub fn progress_ratio(&self, now: Instant) -> f32 {
        let elapsed = now.duration_since(self.started_at).as_secs_f32();
        (1.0 - elapsed / CAPTURE_TIMEOUT_SECS as f32).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapturePollResult {
    Idle,
    Pending { remaining_secs: u8 },
    Bound {
        hotkeys_changed: bool,
        toast: String,
    },
    TimedOut,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemapActionOutcome {
    pub closed: bool,
    pub modified: bool,
    pub hotkeys_changed: bool,
    pub toast: Option<String>,
}

impl RemapActionOutcome {
    fn none() -> Self {
        Self {
            closed: false,
            modified: false,
            hotkeys_changed: false,
            toast: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RemapMenuState {
    pub tab: RemapTab,
    pub scope: RemapScope,
    pub selected_idx: usize,
    pub rom_key: String,
    pub capture: Option<CaptureState>,
}

impl RemapMenuState {
    pub fn new(rom_key: String, _has_game_override: bool) -> Self {
        Self {
            tab: RemapTab::GameButtons,
            scope: RemapScope::Game,
            selected_idx: 0,
            rom_key,
            capture: None,
        }
    }

    pub fn is_capturing(&self) -> bool {
        self.capture.is_some()
    }

    /// Resolve a mutable reference to the active scope's `ControlProfile`.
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

    pub fn start_capture(
        &mut self,
        joy: JoypadState,
        sys: SystemButtons,
        now: Instant,
    ) -> bool {
        let prompt_label = match self.tab {
            RemapTab::GameButtons => match GameButton::ALL.get(self.selected_idx) {
                Some(&btn) => format!("重映射: {}", btn.label()),
                None => return false,
            },
            RemapTab::Hotkeys => {
                if self.selected_idx >= HOTKEY_ROWS - 1 {
                    return false;
                }
                format!("绑定快捷键: {}", hotkey_row_label(self.selected_idx))
            }
        };
        let snap = snapshot_physical_buttons(&joy, sys);
        self.capture = Some(CaptureState {
            tab: self.tab,
            row_idx: self.selected_idx,
            prompt_label,
            started_at: now,
            initial_held: snap,
            prev_held: snap,
        });
        true
    }

    /// Poll physical buttons while in Press-A 5-second countdown capture mode.
    pub fn poll_capture(
        &mut self,
        joy: JoypadState,
        sys: SystemButtons,
        now: Instant,
        prefs: &mut UserPrefs,
    ) -> CapturePollResult {
        let Some(mut cap) = self.capture.take() else {
            return CapturePollResult::Idle;
        };

        let rem = cap.remaining_secs(now);
        if rem == 0 {
            return CapturePollResult::TimedOut;
        }

        let curr = snapshot_physical_buttons(&joy, sys);
        let mut newly_pressed: Option<HotkeyButton> = None;

        for &btn in &ALL_HOTKEY_BUTTONS {
            let idx = hotkey_button_index(btn);
            if !curr[idx] {
                cap.initial_held[idx] = false;
            }
            if curr[idx] && !cap.prev_held[idx] && !cap.initial_held[idx] {
                // When capturing a game function hotkey (rows 2..12), holding a configured
                // modifier key first should not immediately complete capture so the user can
                // press `Modifier + Key` smoothly.
                let is_mod_hold_prefix = cap.tab == RemapTab::Hotkeys
                    && cap.row_idx >= 2
                    && prefs.hotkeys.modifiers.contains(&btn);
                if !is_mod_hold_prefix {
                    newly_pressed = Some(btn);
                    break;
                }
            }
        }
        cap.prev_held = curr;

        if let Some(btn) = newly_pressed {
            match cap.tab {
                RemapTab::GameButtons => {
                    if btn == HotkeyButton::Back {
                        return CapturePollResult::Cancelled;
                    }
                    if let Some(target_btn) = btn.as_game_button() {
                        if let Some(&phys) = GameButton::ALL.get(cap.row_idx) {
                            let prof = self.active_profile_mut(prefs);
                            prof.set_remap(phys, RemapTarget::from_button(target_btn));
                            return CapturePollResult::Bound {
                                hotkeys_changed: false,
                                toast: format!(
                                    "{} → {}",
                                    phys.short_label(),
                                    target_btn.short_label()
                                ),
                            };
                        }
                    }
                    // HOME pressed on game button capture: ignore and keep waiting
                    self.capture = Some(cap);
                    return CapturePollResult::Pending { remaining_secs: rem };
                }
                RemapTab::Hotkeys => {
                    if cap.row_idx <= 1 {
                        prefs.hotkeys.set_modifier_slot(cap.row_idx, Some(btn));
                        return CapturePollResult::Bound {
                            hotkeys_changed: true,
                            toast: format!(
                                "{} → {}",
                                hotkey_row_label(cap.row_idx),
                                btn.label()
                            ),
                        };
                    }
                    let mod_held = prefs
                        .hotkeys
                        .modifiers
                        .iter()
                        .any(|&m| m != btn && curr[hotkey_button_index(m)]);
                    if let Some(slot) = hotkey_trigger_mut(&mut prefs.hotkeys, cap.row_idx) {
                        let new_trig = if mod_held {
                            HotkeyTrigger::ModifierCombo { key: btn }
                        } else {
                            default_trigger_for_button(cap.row_idx, btn, slot)
                        };
                        let label = new_trig.display_label();
                        *slot = new_trig;
                        return CapturePollResult::Bound {
                            hotkeys_changed: true,
                            toast: format!("{} → {}", hotkey_row_label(cap.row_idx), label),
                        };
                    }
                }
            }
        }

        self.capture = Some(cap);
        CapturePollResult::Pending { remaining_secs: rem }
    }

    /// Handle one UI `InputAction` when NOT in capture mode.
    pub fn handle_action(
        &mut self,
        action: InputAction,
        joy: JoypadState,
        sys: SystemButtons,
        now: Instant,
        prefs: &mut UserPrefs,
    ) -> RemapActionOutcome {
        let total = self.tab.row_count();
        match action {
            InputAction::Back => RemapActionOutcome {
                closed: true,
                ..RemapActionOutcome::none()
            },
            InputAction::PrevCat | InputAction::NextCat => {
                // L1 / R1: switch between Game Buttons tab and Game Hotkeys tab
                self.tab = self.tab.toggle();
                self.selected_idx = 0;
                RemapActionOutcome::none()
            }
            InputAction::Up => {
                self.selected_idx = if self.selected_idx == 0 {
                    total - 1
                } else {
                    self.selected_idx - 1
                };
                RemapActionOutcome::none()
            }
            InputAction::Down => {
                self.selected_idx = (self.selected_idx + 1) % total;
                RemapActionOutcome::none()
            }
            InputAction::JumpPrev | InputAction::JumpNext => {
                // L2 / R2: switch Single-Game / Global scope on Tab 1
                if self.tab == RemapTab::GameButtons {
                    self.scope = self.scope.toggle();
                    RemapActionOutcome {
                        toast: Some(format!("作用域已切换: {}", self.scope.label())),
                        ..RemapActionOutcome::none()
                    }
                } else {
                    RemapActionOutcome::none()
                }
            }
            InputAction::ToggleTheme => {
                // X: toggle Turbo on selected GameButton (Tab 1)
                if self.tab == RemapTab::GameButtons {
                    if let Some(&btn) = GameButton::ALL.get(self.selected_idx) {
                        let prof = self.active_profile_mut(prefs);
                        let on = prof.toggle_turbo(btn);
                        let msg = if on {
                            format!(
                                "{} 连发: 开启 ({}Hz)",
                                btn.short_label(),
                                prof.effective_turbo_hz()
                            )
                        } else {
                            format!("{} 连发: 关闭", btn.short_label())
                        };
                        return RemapActionOutcome {
                            modified: true,
                            toast: Some(msg),
                            ..RemapActionOutcome::none()
                        };
                    }
                }
                RemapActionOutcome::none()
            }
            InputAction::PlatformMenu => {
                // Y: clear/disable selected binding
                match self.tab {
                    RemapTab::GameButtons => {
                        if let Some(&phys) = GameButton::ALL.get(self.selected_idx) {
                            let prof = self.active_profile_mut(prefs);
                            prof.set_remap(phys, RemapTarget::Disabled);
                            return RemapActionOutcome {
                                modified: true,
                                toast: Some(format!("{} 已设为禁用", phys.short_label())),
                                ..RemapActionOutcome::none()
                            };
                        }
                    }
                    RemapTab::Hotkeys => {
                        if self.selected_idx <= 1 {
                            prefs.hotkeys.set_modifier_slot(self.selected_idx, None);
                            return RemapActionOutcome {
                                modified: true,
                                hotkeys_changed: true,
                                toast: Some(format!(
                                    "{} 已清空",
                                    hotkey_row_label(self.selected_idx)
                                )),
                                ..RemapActionOutcome::none()
                            };
                        }
                        if let Some(slot) = hotkey_trigger_mut(&mut prefs.hotkeys, self.selected_idx)
                        {
                            *slot = HotkeyTrigger::Disabled;
                            return RemapActionOutcome {
                                modified: true,
                                hotkeys_changed: true,
                                toast: Some(format!(
                                    "{} 已清空",
                                    hotkey_row_label(self.selected_idx)
                                )),
                                ..RemapActionOutcome::none()
                            };
                        }
                    }
                }
                RemapActionOutcome::none()
            }
            InputAction::Confirm => match self.tab {
                RemapTab::GameButtons => match self.selected_idx {
                    idx if idx < GameButton::ALL.len() => {
                        self.start_capture(joy, sys, now);
                        RemapActionOutcome::none()
                    }
                    16 => {
                        let prof = self.active_profile_mut(prefs);
                        let hz = prof.cycle_turbo_hz(1);
                        RemapActionOutcome {
                            modified: true,
                            toast: Some(format!("连发频率: {hz} Hz")),
                            ..RemapActionOutcome::none()
                        }
                    }
                    17 => match self.scope {
                        RemapScope::Game => {
                            prefs.game_controls.remove(&self.rom_key);
                            RemapActionOutcome {
                                modified: true,
                                toast: Some("已重置单游戏按键映射（恢复跟随全局）".into()),
                                ..RemapActionOutcome::none()
                            }
                        }
                        RemapScope::Global => {
                            prefs.global_controls.reset();
                            RemapActionOutcome {
                                modified: true,
                                toast: Some("已恢复全局默认按键映射".into()),
                                ..RemapActionOutcome::none()
                            }
                        }
                    },
                    _ => RemapActionOutcome::none(),
                },
                RemapTab::Hotkeys => {
                    if self.selected_idx == HOTKEY_ROWS - 1 {
                        prefs.hotkeys = HotkeyConfig::default();
                        RemapActionOutcome {
                            modified: true,
                            hotkeys_changed: true,
                            toast: Some("已恢复默认快捷键方案".into()),
                            ..RemapActionOutcome::none()
                        }
                    } else {
                        self.start_capture(joy, sys, now);
                        RemapActionOutcome::none()
                    }
                }
            },
            InputAction::Left | InputAction::Right => {
                let dir: i8 = if action == InputAction::Left { -1 } else { 1 };
                match self.tab {
                    RemapTab::GameButtons => {
                        if self.selected_idx == 16 {
                            let prof = self.active_profile_mut(prefs);
                            let hz = prof.cycle_turbo_hz(dir);
                            return RemapActionOutcome {
                                modified: true,
                                toast: Some(format!("连发频率: {hz} Hz")),
                                ..RemapActionOutcome::none()
                            };
                        }
                        RemapActionOutcome::none()
                    }
                    RemapTab::Hotkeys => {
                        // Left/Right on a bound function row cycles trigger mode (Hold / DoubleTap / Combo / ShortPress)
                        // while strictly keeping the captured button unchanged.
                        if let Some(slot) = hotkey_trigger_mut(&mut prefs.hotkeys, self.selected_idx)
                        {
                            if matches!(slot, HotkeyTrigger::Disabled) {
                                return RemapActionOutcome {
                                    toast: Some("请先按 A 指定按键".into()),
                                    ..RemapActionOutcome::none()
                                };
                            }
                            *slot = slot.cycle_mode(dir);
                            let lbl = slot.display_label();
                            return RemapActionOutcome {
                                modified: true,
                                hotkeys_changed: true,
                                toast: Some(format!(
                                    "{} → {}",
                                    hotkey_row_label(self.selected_idx),
                                    lbl
                                )),
                                ..RemapActionOutcome::none()
                            };
                        }
                        RemapActionOutcome::none()
                    }
                }
            }
            _ => RemapActionOutcome::none(),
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
    now: Instant,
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

    let mw = 860;
    let mh = 640;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, with_alpha(card_bg, 248));
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(24);
    let sub_sz = theme.scaled_font(16);
    let title = format!("改键与快捷键 · {game_title}");
    canvas.draw_text_ellipsis(mx + 28, my + 16, title_sz, txt_main, mw - 240, &title);

    // Top-right scope/preset badge
    let badge_txt = match menu.tab {
        RemapTab::GameButtons => match menu.scope {
            RemapScope::Game if menu.has_per_game_override(prefs) => "单游戏专属 · 已自定义",
            RemapScope::Game => "单游戏专属 · 跟随全局",
            RemapScope::Global => "全局默认配置",
        },
        RemapTab::Hotkeys => "全局快捷键配置",
    };
    let bw = canvas.measure_text(sub_sz, badge_txt) + 20;
    let bx = mx + mw - 28 - bw;
    canvas.fill_round_rect(bx, my + 16, bw, 30, 8, with_alpha(accent, 42));
    canvas.stroke_round_rect(bx, my + 16, bw, 30, 8, with_alpha(accent, 175));
    canvas.draw_text_centered(
        bx + bw / 2,
        my + 16 + (30 - sub_sz as i32) / 2,
        sub_sz,
        accent,
        bw - 8,
        badge_txt,
    );

    // Two-tab bar (L1 / R1)
    let tab_y = my + 54;
    let tab_h = 34;
    let tab_w = 240;
    let tabs = [
        (RemapTab::GameButtons, "L1  游戏按键 (16键+连发)"),
        (RemapTab::Hotkeys, "游戏功能快捷键  R1"),
    ];
    for (i, (tab, lbl)) in tabs.iter().enumerate() {
        let tx = mx + 28 + i as i32 * (tab_w + 12);
        let active = *tab == menu.tab;
        let bg = if active { with_alpha(accent, 52) } else { badge_bg };
        let fg = if active { accent } else { txt_subtle };
        let bd = if active { with_alpha(accent, 195) } else { hairline };
        canvas.fill_round_rect(tx, tab_y, tab_w, tab_h, 9, bg);
        canvas.stroke_round_rect(tx, tab_y, tab_w, tab_h, 9, bd);
        canvas.draw_text_centered(
            tx + tab_w / 2,
            tab_y + (tab_h - sub_sz as i32) / 2,
            sub_sz,
            fg,
            tab_w - 10,
            lbl,
        );
    }

    let hint = match menu.tab {
        RemapTab::GameButtons => "A 按键捕获(5s) · X 开关连发 · Y 禁用 · L2/R2 切单游戏/全局 · L1/R1 切页 · B 返回",
        RemapTab::Hotkeys => "A 按键捕获(5s) · ◀▶ 切触发方式(按住/双击/组合) · Y 清空 · L1/R1 切页 · B 返回",
    };
    canvas.draw_text_ellipsis(mx + 28, my + 96, sub_sz, txt_subtle, mw - 56, hint);
    canvas.fill_rect(mx + 28, my + 122, mw - 56, 1, with_alpha(divider, 160));

    let total_rows = menu.tab.row_count();
    let vis_rows = 10usize;
    let (ws, we) = visible_window(total_rows, menu.selected_idx, vis_rows);
    let row_h = 44;
    let start_y = my + 132;
    let lbl_sz = theme.scaled_font(19);
    let val_sz = theme.scaled_font(17);

    match menu.tab {
        RemapTab::GameButtons => {
            let profile = menu.active_profile(prefs);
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
                    let is_remapped = target != RemapTarget::from_button(phys);
                    let is_turbo = profile.is_turbo(phys);

                    canvas.draw_text(mx + 46, ty, lbl_sz, lcol, 240, phys.label());

                    let target_str = if is_remapped {
                        format!("→  {}  [A 改键]", target.label())
                    } else {
                        format!("{} (默认)  [A 改键]", target.label())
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
                        RemapScope::Game => "重置单游戏按键映射",
                        RemapScope::Global => "重置全局默认按键映射",
                    };
                    canvas.draw_text(mx + 46, ty, lbl_sz, lcol, 280, lbl);
                    let val = "A 一键恢复默认";
                    let vw = canvas.measure_text(val_sz, val);
                    let vcol = if selected { 0xFFEF_4444 } else { txt_subtle };
                    canvas.draw_text(mx + mw - 42 - vw, vy, val_sz, vcol, vw + 8, val);
                }
            }
        }
        RemapTab::Hotkeys => {
            for (slot, idx) in (ws..we).enumerate() {
                let ry = start_y + slot as i32 * row_h;
                let selected = idx == menu.selected_idx;
                let is_reset = idx == HOTKEY_ROWS - 1;
                if selected {
                    canvas.fill_round_rect(mx + 24, ry, mw - 48, row_h - 4, 10, surface);
                    canvas.stroke_round_rect(mx + 24, ry, mw - 48, row_h - 4, 10, hairline);
                    let bar_col = if is_reset { 0xFFEF_4444 } else { accent };
                    canvas.fill_round_rect(mx + 30, ry + 8, 4, row_h - 20, 2, bar_col);
                }

                let ty = ry + (row_h - 4 - lbl_sz as i32) / 2;
                let vy = ry + (row_h - 4 - val_sz as i32) / 2;
                let lcol = if selected { txt_main } else { txt_subtle };
                canvas.draw_text(mx + 46, ty, lbl_sz, lcol, 300, hotkey_row_label(idx));

                let val = if idx <= 1 {
                    match prefs.hotkeys.modifier_slot(idx) {
                        Some(b) => format!("{}  [A 捕获 · 同时生效]", b.label()),
                        None => "未设置  [A 捕获]".to_string(),
                    }
                } else if is_reset {
                    "A 恢复默认 (R2快进/双击锁 · L2回溯)".to_string()
                } else if let Some(trig) = hotkey_trigger_ref(&prefs.hotkeys, idx) {
                    format!("◀  {}  ▶", trig.display_label())
                } else {
                    String::new()
                };
                let vcol = if is_reset {
                    if selected { 0xFFEF_4444 } else { txt_subtle }
                } else if selected {
                    accent
                } else {
                    txt_main
                };
                let vw = canvas.measure_text(val_sz, &val);
                canvas.draw_text(mx + mw - 42 - vw, vy, val_sz, vcol, vw + 8, &val);
            }
        }
    }

    // Scrollbar
    let track_x = mx + mw - 14;
    let track_y = start_y + 2;
    let track_h = vis_rows as i32 * row_h - 8;
    canvas.fill_round_rect(track_x, track_y, 4, track_h, 2, with_alpha(txt_subtle, 50));
    let thumb_h = ((track_h * vis_rows as i32) / total_rows as i32).max(36);
    let max_start = total_rows.saturating_sub(vis_rows).max(1);
    let thumb_y = track_y + ((track_h - thumb_h) * ws as i32) / max_start as i32;
    canvas.fill_round_rect(track_x, thumb_y, 4, thumb_h, 2, with_alpha(accent, 210));

    let foot = match menu.tab {
        RemapTab::GameButtons => {
            let p = menu.active_profile(prefs);
            format!(
                "已改键 {} 项 · 连发 {} 项 · 第 {}/{} 项",
                p.remap.len(),
                p.turbo_buttons.len(),
                menu.selected_idx + 1,
                total_rows
            )
        }
        RemapTab::Hotkeys => {
            let mods: Vec<&str> = prefs.hotkeys.modifiers.iter().map(|b| b.label()).collect();
            let mods_str = if mods.is_empty() {
                "无".to_string()
            } else {
                mods.join(" + ")
            };
            format!(
                "当前引导键(同时生效): {} · 第 {}/{} 项",
                mods_str,
                menu.selected_idx + 1,
                total_rows
            )
        }
    };
    canvas.draw_text_ellipsis(mx + 28, my + mh - 32, sub_sz, txt_subtle, mw - 56, &foot);

    // Press-A 5-second countdown capture modal overlay
    if let Some(cap) = &menu.capture {
        canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, 0xA805_070C);
        let cw = 540;
        let ch = 220;
        let cx = (SCREEN_W as i32 - cw) / 2;
        let cy = (SCREEN_H as i32 - ch) / 2;
        canvas.draw_drop_shadow(cx, cy, cw, ch, 16, theme.shadow_strength);
        canvas.fill_round_rect(cx, cy, cw, ch, 16, card_bg);
        canvas.stroke_round_rect(cx, cy, cw, ch, 16, with_alpha(accent, 220));

        canvas.draw_text_centered(
            cx + cw / 2,
            cy + 26,
            theme.scaled_font(23),
            txt_main,
            cw - 40,
            &cap.prompt_label,
        );

        let rem = cap.remaining_secs(now);
        let prompt = format!("请按下新的实体按键...  ({rem}s)");
        canvas.draw_text_centered(
            cx + cw / 2,
            cy + 76,
            theme.scaled_font(26),
            accent,
            cw - 40,
            &prompt,
        );

        // Countdown progress bar
        let bar_x = cx + 44;
        let bar_y = cy + 128;
        let bar_w = cw - 88;
        let bar_h = 10;
        canvas.fill_round_rect(bar_x, bar_y, bar_w, bar_h, 5, surface);
        let fill_w = ((bar_w as f32) * cap.progress_ratio(now)).round() as i32;
        if fill_w > 0 {
            canvas.fill_round_rect(bar_x, bar_y, fill_w.max(8).min(bar_w), bar_h, 5, accent);
        }

        let sub = if cap.tab == RemapTab::Hotkeys && cap.row_idx >= 2 {
            "支持按住引导键再按键绑定组合热键 · 倒计时结束自动退出"
        } else {
            "倒计时结束未按键将自动退出并保留原设置"
        };
        canvas.draw_text_centered(
            cx + cw / 2,
            cy + 160,
            theme.scaled_font(16),
            txt_subtle,
            cw - 40,
            sub,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn press_a_capture_binds_button_and_auto_exits_on_timeout() {
        let mut prefs = UserPrefs::default();
        let mut menu = RemapMenuState::new("/roms/gba/aria.gba".into(), false);
        let t0 = Instant::now();

        // 1. Press A on GameButton::A (idx 4) -> enters capture mode with A initially held
        menu.selected_idx = 4;
        let a_held = JoypadState {
            a: true,
            ..JoypadState::default()
        };
        let out = menu.handle_action(InputAction::Confirm, a_held, SystemButtons::default(), t0, &mut prefs);
        assert!(!out.closed);
        assert!(menu.is_capturing());

        // While A is still held, capture stays pending
        let p1 = menu.poll_capture(a_held, SystemButtons::default(), t0 + Duration::from_secs(1), &mut prefs);
        assert_eq!(p1, CapturePollResult::Pending { remaining_secs: 4 });

        // Press B -> binds A -> B immediately
        let b_pressed = JoypadState {
            b: true,
            ..JoypadState::default()
        };
        let p2 = menu.poll_capture(b_pressed, SystemButtons::default(), t0 + Duration::from_secs(2), &mut prefs);
        assert!(matches!(p2, CapturePollResult::Bound { hotkeys_changed: false, .. }));
        assert!(!menu.is_capturing());
        assert_eq!(
            prefs
                .effective_control_profile("/roms/gba/aria.gba")
                .effective_target(GameButton::A),
            RemapTarget::B
        );

        // 2. Timeout auto-exit without changing mapping
        menu.selected_idx = 5; // B
        menu.start_capture(JoypadState::default(), SystemButtons::default(), t0);
        assert!(menu.is_capturing());
        let p3 = menu.poll_capture(
            JoypadState::default(),
            SystemButtons::default(),
            t0 + Duration::from_secs(CAPTURE_TIMEOUT_SECS + 1),
            &mut prefs,
        );
        assert_eq!(p3, CapturePollResult::TimedOut);
        assert!(!menu.is_capturing());
        assert_eq!(
            prefs
                .effective_control_profile("/roms/gba/aria.gba")
                .effective_target(GameButton::B),
            RemapTarget::B
        );
    }

    #[test]
    fn hotkeys_tab_supports_dual_modifiers_capture_and_rendering() {
        let mut prefs = UserPrefs::default();
        let mut menu = RemapMenuState::new("/roms/gba/aria.gba".into(), false);
        let t0 = Instant::now();

        // Switch to Hotkeys tab via R1 (NextCat)
        menu.handle_action(
            InputAction::NextCat,
            JoypadState::default(),
            SystemButtons::default(),
            t0,
            &mut prefs,
        );
        assert_eq!(menu.tab, RemapTab::Hotkeys);

        // Row 1 = Hotkey Enable 2 (SELECT -> L3 via capture)
        menu.selected_idx = 1;
        menu.start_capture(JoypadState::default(), SystemButtons::default(), t0);
        let bound = menu.poll_capture(
            JoypadState {
                l3: true,
                ..JoypadState::default()
            },
            SystemButtons::default(),
            t0 + Duration::from_millis(500),
            &mut prefs,
        );
        assert!(matches!(bound, CapturePollResult::Bound { hotkeys_changed: true, .. }));
        assert_eq!(prefs.hotkeys.modifiers, vec![HotkeyButton::Home, HotkeyButton::L3]);

        // Row 2 = Hold Fast-Forward -> hold HOME + press R1 -> binds ModifierCombo { R1 }
        menu.selected_idx = 2;
        menu.start_capture(JoypadState::default(), SystemButtons::default(), t0);
        let home_only = SystemButtons { back: false, home: true };
        let p_mod = menu.poll_capture(
            JoypadState::default(),
            home_only,
            t0 + Duration::from_millis(100),
            &mut prefs,
        );
        assert!(matches!(p_mod, CapturePollResult::Pending { .. }));
        let p_combo = menu.poll_capture(
            JoypadState {
                r: true,
                ..JoypadState::default()
            },
            home_only,
            t0 + Duration::from_millis(200),
            &mut prefs,
        );
        assert!(matches!(p_combo, CapturePollResult::Bound { hotkeys_changed: true, .. }));
        assert_eq!(
            prefs.hotkeys.fast_forward_hold,
            HotkeyTrigger::ModifierCombo {
                key: HotkeyButton::R1
            }
        );

        let mut canvas = Canvas::new();
        let theme = ThemeScheme::editorial_dark();
        menu.start_capture(JoypadState::default(), SystemButtons::default(), t0);
        render_remap_submenu(&mut canvas, &theme, "恶魔城", &menu, &prefs, t0, 0xFF38_BDF8);
        assert_eq!(canvas.pixels.len(), SCREEN_W * SCREEN_H);
    }

    #[test]
    fn rewind_l2_capture_binds_hold_and_left_right_preserves_l2() {
        let mut prefs = UserPrefs::default();
        // Simulate legacy user.toml where rewind was ModifierCombo { key: L1 }
        prefs.hotkeys.rewind = HotkeyTrigger::ModifierCombo {
            key: HotkeyButton::L1,
        };
        let mut menu = RemapMenuState::new("/roms/gba/aria.gba".into(), false);
        menu.tab = RemapTab::Hotkeys;
        menu.selected_idx = 4; // 按住回溯 / 倒带
        let t0 = Instant::now();

        // Press A then bare L2 -> must bind Hold { button: L2 }
        menu.start_capture(JoypadState::default(), SystemButtons::default(), t0);
        let bound = menu.poll_capture(
            JoypadState {
                l2: true,
                ..JoypadState::default()
            },
            SystemButtons::default(),
            t0 + Duration::from_millis(100),
            &mut prefs,
        );
        assert!(matches!(bound, CapturePollResult::Bound { hotkeys_changed: true, .. }));
        assert_eq!(
            prefs.hotkeys.rewind,
            HotkeyTrigger::Hold {
                button: HotkeyButton::L2
            }
        );

        // Press Right 5 times and Left 5 times: bound button must ALWAYS remain L2 (never revert to R1/L1)
        for _ in 0..5 {
            menu.handle_action(
                InputAction::Right,
                JoypadState::default(),
                SystemButtons::default(),
                t0,
                &mut prefs,
            );
            assert_eq!(prefs.hotkeys.rewind.primary_button(), Some(HotkeyButton::L2));
        }
        for _ in 0..5 {
            menu.handle_action(
                InputAction::Left,
                JoypadState::default(),
                SystemButtons::default(),
                t0,
                &mut prefs,
            );
            assert_eq!(prefs.hotkeys.rewind.primary_button(), Some(HotkeyButton::L2));
        }

        // Press Y to clear -> Disabled; Left/Right on Disabled prompts to press A first and stays Disabled
        menu.handle_action(
            InputAction::PlatformMenu,
            JoypadState::default(),
            SystemButtons::default(),
            t0,
            &mut prefs,
        );
        assert_eq!(prefs.hotkeys.rewind, HotkeyTrigger::Disabled);
        let out = menu.handle_action(
            InputAction::Right,
            JoypadState::default(),
            SystemButtons::default(),
            t0,
            &mut prefs,
        );
        assert_eq!(prefs.hotkeys.rewind, HotkeyTrigger::Disabled);
        assert_eq!(out.toast.as_deref(), Some("请先按 A 指定按键"));
    }

    #[test]
    fn rotate_joypad_ccw90_maps_dpad_rstick_abxy_and_analog_axes_safely() {
        let raw = JoypadState {
            left: true,
            a: true,
            lx: -20000,
            ly: i16::MIN,
            rx: 12000,
            ry: -8000,
            ..JoypadState::default()
        };
        let rot = rotate_joypad_ccw90(raw);
        assert!(rot.up);
        assert!(!rot.left && !rot.right && !rot.down);
        // Physical A (bottom when held 90° CW) -> logical B
        assert!(rot.b && !rot.a && !rot.x && !rot.y);
        assert_eq!(rot.lx, i16::MAX);
        assert_eq!(rot.ly, -20000);
        assert_eq!(rot.rx, 8000);
        assert_eq!(rot.ry, 12000);

        // Right stick digital mapping + remaining ABXY rotation
        let rstick_raw = JoypadState {
            rx: -18000, // physical left -> logical up
            ry: 18000,  // physical down -> logical left
            x: true,    // physical X -> logical A
            y: true,    // physical Y -> logical X
            b: true,    // physical B -> logical Y
            ..JoypadState::default()
        };
        let rrot = rotate_joypad_ccw90(rstick_raw);
        assert!(rrot.up && rrot.left && !rrot.down && !rrot.right);
        assert!(rrot.a && rrot.x && rrot.y && !rrot.b);
    }
}
