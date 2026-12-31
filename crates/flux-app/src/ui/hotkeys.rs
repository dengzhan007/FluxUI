//! Data-driven in-game hotkey state machine (`HotkeyConfig`).
//!
//! Supports `ShortPress`, `LongPress`, `Hold` (e.g. Hold R2 = Fast-Forward, Hold L2 = Rewind),
//! `DoubleTap` (e.g. Double-Tap R2 = Lock Fast-Forward), `ModifierCombo` (shared across all
//! simultaneous modifier keys in `HotkeyConfig.modifiers`, default `[Home, Select]`), and
//! explicit `Combo` triggers, with automatic Tap-Hold buffering for any game button used as
//! a hotkey modifier.

use crate::sdl2::SystemButtons;
use flux_libretro::JoypadState;
use flux_mod::{HotkeyButton, HotkeyConfig, HotkeyTrigger};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyCommand {
    PauseMenu,
    ExitGame,
    SuspendHome,
    QuickSave,
    QuickLoad,
    SlotPrev,
    SlotNext,
    AspectCycle,
    FastForward,
    Rewind,
    OpenGuide,
    ToggleFps,
    ShaderPanel,
    Screenshot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyUpdate {
    pub commands: Vec<HotkeyCommand>,
    pub masked_joy: JoypadState,
    pub rewind_held: bool,
    pub fast_forward_held: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TapHoldState {
    Idle,
    Pending(Instant),
    Consumed,
    Passthrough,
}

pub const HOTKEY_BUTTON_COUNT: usize = 18;

pub const ALL_HOTKEY_BUTTONS: [HotkeyButton; HOTKEY_BUTTON_COUNT] = HotkeyButton::ALL;

pub fn hotkey_button_index(btn: HotkeyButton) -> usize {
    match btn {
        HotkeyButton::Back => 0,
        HotkeyButton::Home => 1,
        HotkeyButton::Start => 2,
        HotkeyButton::Select => 3,
        HotkeyButton::A => 4,
        HotkeyButton::B => 5,
        HotkeyButton::X => 6,
        HotkeyButton::Y => 7,
        HotkeyButton::L1 => 8,
        HotkeyButton::R1 => 9,
        HotkeyButton::L2 => 10,
        HotkeyButton::R2 => 11,
        HotkeyButton::L3 => 12,
        HotkeyButton::R3 => 13,
        HotkeyButton::Up => 14,
        HotkeyButton::Down => 15,
        HotkeyButton::Left => 16,
        HotkeyButton::Right => 17,
    }
}

fn is_game_button(btn: HotkeyButton) -> bool {
    !matches!(btn, HotkeyButton::Back | HotkeyButton::Home)
}

pub fn is_hotkey_button_pressed(btn: HotkeyButton, joy: &JoypadState, sys: SystemButtons) -> bool {
    match btn {
        HotkeyButton::Back => sys.back,
        HotkeyButton::Home => sys.home,
        HotkeyButton::Start => joy.start,
        HotkeyButton::Select => joy.select,
        HotkeyButton::A => joy.a,
        HotkeyButton::B => joy.b,
        HotkeyButton::X => joy.x,
        HotkeyButton::Y => joy.y,
        HotkeyButton::L1 => joy.l,
        HotkeyButton::R1 => joy.r,
        HotkeyButton::L2 => joy.l2,
        HotkeyButton::R2 => joy.r2,
        HotkeyButton::L3 => joy.l3,
        HotkeyButton::R3 => joy.r3,
        HotkeyButton::Up => joy.up,
        HotkeyButton::Down => joy.down,
        HotkeyButton::Left => joy.left,
        HotkeyButton::Right => joy.right,
    }
}

/// Snapshot all 18 physical buttons (16 joypad + HOME/BACK) into a flat bool array.
pub fn snapshot_physical_buttons(joy: &JoypadState, sys: SystemButtons) -> [bool; HOTKEY_BUTTON_COUNT] {
    let mut out = [false; HOTKEY_BUTTON_COUNT];
    for &btn in &ALL_HOTKEY_BUTTONS {
        out[hotkey_button_index(btn)] = is_hotkey_button_pressed(btn, joy, sys);
    }
    out
}

fn set_joy_button(btn: HotkeyButton, joy: &mut JoypadState, val: bool) {
    match btn {
        HotkeyButton::Back | HotkeyButton::Home => {}
        HotkeyButton::Start => joy.start = val,
        HotkeyButton::Select => joy.select = val,
        HotkeyButton::A => joy.a = val,
        HotkeyButton::B => joy.b = val,
        HotkeyButton::X => joy.x = val,
        HotkeyButton::Y => joy.y = val,
        HotkeyButton::L1 => joy.l = val,
        HotkeyButton::R1 => joy.r = val,
        HotkeyButton::L2 => joy.l2 = val,
        HotkeyButton::R2 => joy.r2 = val,
        HotkeyButton::L3 => joy.l3 = val,
        HotkeyButton::R3 => joy.r3 = val,
        HotkeyButton::Up => joy.up = val,
        HotkeyButton::Down => joy.down = val,
        HotkeyButton::Left => joy.left = val,
        HotkeyButton::Right => joy.right = val,
    }
}

pub struct HotkeyStateMachine {
    config: HotkeyConfig,
    triggers_passthrough: bool,
    prev_pressed: [bool; HOTKEY_BUTTON_COUNT],
    press_start: [Option<Instant>; HOTKEY_BUTTON_COUNT],
    last_tap_at: [Option<Instant>; HOTKEY_BUTTON_COUNT],
    combo_consumed: [bool; HOTKEY_BUTTON_COUNT],
    long_fired: [bool; HOTKEY_BUTTON_COUNT],
    tap_hold: [TapHoldState; HOTKEY_BUTTON_COUNT],
    pulse_frames: [u8; HOTKEY_BUTTON_COUNT],
    masked_until_release: [bool; HOTKEY_BUTTON_COUNT],
}

impl HotkeyStateMachine {
    pub fn new(config: HotkeyConfig) -> Self {
        Self {
            config,
            triggers_passthrough: false,
            prev_pressed: [false; HOTKEY_BUTTON_COUNT],
            press_start: [None; HOTKEY_BUTTON_COUNT],
            last_tap_at: [None; HOTKEY_BUTTON_COUNT],
            combo_consumed: [false; HOTKEY_BUTTON_COUNT],
            long_fired: [false; HOTKEY_BUTTON_COUNT],
            tap_hold: [TapHoldState::Idle; HOTKEY_BUTTON_COUNT],
            pulse_frames: [0; HOTKEY_BUTTON_COUNT],
            masked_until_release: [false; HOTKEY_BUTTON_COUNT],
        }
    }

    pub fn set_config(&mut self, config: HotkeyConfig) {
        self.config = config;
    }

    /// When enabled (e.g. Dreamcast / PS1 / Saturn / N64 / PSP), bare `L2`/`R2` triggers pass
    /// directly through to the core instead of firing single-button Hold/DoubleTap hotkeys
    /// (such as Rewind on L2 or Fast-Forward on R2).
    pub fn set_triggers_passthrough(&mut self, enabled: bool) {
        self.triggers_passthrough = enabled;
    }

    #[inline]
    fn is_blocked_trigger(&self, btn: HotkeyButton) -> bool {
        self.triggers_passthrough && matches!(btn, HotkeyButton::L2 | HotkeyButton::R2)
    }

    pub fn reset(&mut self) {
        self.prev_pressed = [false; HOTKEY_BUTTON_COUNT];
        self.press_start = [None; HOTKEY_BUTTON_COUNT];
        self.last_tap_at = [None; HOTKEY_BUTTON_COUNT];
        self.combo_consumed = [false; HOTKEY_BUTTON_COUNT];
        self.long_fired = [false; HOTKEY_BUTTON_COUNT];
        self.tap_hold = [TapHoldState::Idle; HOTKEY_BUTTON_COUNT];
        self.pulse_frames = [0; HOTKEY_BUTTON_COUNT];
        self.masked_until_release = [false; HOTKEY_BUTTON_COUNT];
    }

    /// Reset state while masking any buttons already held at entry/resume
    /// (e.g. physical HOME when resuming from UI, or BACK when closing pause menu)
    /// so releasing those buttons never fires a spurious ShortPress or LongPress.
    pub fn reset_with_held(&mut self, joy: JoypadState, sys: SystemButtons) {
        self.reset();
        let mut initially_held = Vec::new();
        for &btn in &ALL_HOTKEY_BUTTONS {
            if is_hotkey_button_pressed(btn, &joy, sys) {
                let idx = hotkey_button_index(btn);
                self.prev_pressed[idx] = true;
                self.combo_consumed[idx] = true;
                self.long_fired[idx] = true;
                self.masked_until_release[idx] = true;
                initially_held.push(btn);
            }
        }
        if !initially_held.is_empty() {
            eprintln!(
                "FluxUI hotkeys: reset_with_held held={initially_held:?} lx={} ly={}",
                joy.lx, joy.ly
            );
        }
    }

    /// Mark physical `HOME` as consumed by a hardware-level combo (e.g. `HOME + Vol+/Vol-`
    /// screen brightness adjustment) so releasing `HOME` does not fire `SuspendHome`.
    pub fn consume_home_combo(&mut self) {
        let idx = hotkey_button_index(HotkeyButton::Home);
        self.combo_consumed[idx] = true;
        self.long_fired[idx] = true;
        self.masked_until_release[idx] = true;
    }

    /// Mark any currently held configured hotkey modifier (e.g. `HOME` or `SELECT`) as consumed
    /// by a hardware-level combo (`Modifier + Vol+/Vol-` brightness), preventing `SuspendHome`
    /// on `HOME` release and preventing a spurious 2-frame `SELECT` tap pulse to the core.
    pub fn consume_active_modifier_combo(&mut self, joy: JoypadState, sys: SystemButtons) {
        let mut any = false;
        for &m in &self.config.modifiers {
            let idx = hotkey_button_index(m);
            if is_hotkey_button_pressed(m, &joy, sys) || self.prev_pressed[idx] {
                self.combo_consumed[idx] = true;
                self.long_fired[idx] = true;
                self.masked_until_release[idx] = true;
                if matches!(self.tap_hold[idx], TapHoldState::Pending(_)) {
                    self.tap_hold[idx] = TapHoldState::Consumed;
                }
                any = true;
            }
        }
        if !any {
            self.consume_home_combo();
        }
    }

    fn triggers(&self) -> [(HotkeyCommand, HotkeyTrigger); 14] {
        [
            (HotkeyCommand::PauseMenu, self.config.pause_menu.clone()),
            (HotkeyCommand::ExitGame, self.config.exit_game.clone()),
            (HotkeyCommand::SuspendHome, self.config.suspend_home.clone()),
            (HotkeyCommand::QuickSave, self.config.quick_save.clone()),
            (HotkeyCommand::QuickLoad, self.config.quick_load.clone()),
            (HotkeyCommand::SlotPrev, self.config.slot_prev.clone()),
            (HotkeyCommand::SlotNext, self.config.slot_next.clone()),
            (HotkeyCommand::AspectCycle, self.config.aspect_cycle.clone()),
            (HotkeyCommand::FastForward, self.config.fast_forward.clone()),
            (HotkeyCommand::Rewind, self.config.rewind.clone()),
            (HotkeyCommand::OpenGuide, self.config.open_guide.clone()),
            (HotkeyCommand::ToggleFps, self.config.toggle_fps.clone()),
            (HotkeyCommand::ShaderPanel, self.config.shader_panel.clone()),
            (HotkeyCommand::Screenshot, self.config.screenshot.clone()),
        ]
    }

    fn is_trigger_currently_held(
        &self,
        trig: &HotkeyTrigger,
        curr: &[bool; HOTKEY_BUTTON_COUNT],
    ) -> bool {
        match trig {
            HotkeyTrigger::ModifierCombo { key } => {
                let kidx = hotkey_button_index(*key);
                curr[kidx]
                    && self
                        .config
                        .modifiers
                        .iter()
                        .any(|&m| m != *key && curr[hotkey_button_index(m)])
            }
            HotkeyTrigger::Combo { modifier, key } => {
                curr[hotkey_button_index(*modifier)] && curr[hotkey_button_index(*key)]
            }
            HotkeyTrigger::Hold { button }
            | HotkeyTrigger::ShortPress { button }
            | HotkeyTrigger::LongPress { button, .. } => {
                let idx = hotkey_button_index(*button);
                curr[idx] && !self.masked_until_release[idx]
            }
            HotkeyTrigger::DoubleTap { .. } | HotkeyTrigger::Disabled => false,
        }
    }

    fn active_game_modifiers(&self) -> [bool; HOTKEY_BUTTON_COUNT] {
        let mut active = [false; HOTKEY_BUTTON_COUNT];
        let mut has_shared_combo = false;
        for (_, trig) in self.triggers() {
            match trig {
                HotkeyTrigger::ModifierCombo { .. } => has_shared_combo = true,
                HotkeyTrigger::Combo { modifier, .. } => {
                    if is_game_button(modifier) {
                        active[hotkey_button_index(modifier)] = true;
                    }
                }
                _ => {}
            }
        }
        if matches!(self.config.fast_forward_hold, HotkeyTrigger::ModifierCombo { .. }) {
            has_shared_combo = true;
        } else if let HotkeyTrigger::Combo { modifier, .. } = self.config.fast_forward_hold {
            if is_game_button(modifier) {
                active[hotkey_button_index(modifier)] = true;
            }
        }
        if has_shared_combo {
            for &m in &self.config.modifiers {
                if is_game_button(m) {
                    active[hotkey_button_index(m)] = true;
                }
            }
        }
        active
    }

    pub fn update(&mut self, joy: JoypadState, sys: SystemButtons, now: Instant) -> HotkeyUpdate {
        let mut commands = Vec::new();
        let mut masked_joy = joy;

        let mut curr = [false; HOTKEY_BUTTON_COUNT];
        let mut rising = [false; HOTKEY_BUTTON_COUNT];
        let mut falling = [false; HOTKEY_BUTTON_COUNT];

        for &btn in &ALL_HOTKEY_BUTTONS {
            let idx = hotkey_button_index(btn);
            let p = is_hotkey_button_pressed(btn, &joy, sys);
            curr[idx] = p;
            rising[idx] = p && !self.prev_pressed[idx];
            falling[idx] = !p && self.prev_pressed[idx];

            if !p {
                self.masked_until_release[idx] = false;
            }
            if rising[idx] {
                self.press_start[idx] = Some(now);
                self.combo_consumed[idx] = false;
                self.long_fired[idx] = false;
            }
        }

        // 1. Update Tap-Hold state machine for any game button actively used as a modifier
        //    (e.g. SELECT by default; START stays 0ms direct passthrough unless configured).
        let active_game_mods = self.active_game_modifiers();
        let tap_hold_dur = Duration::from_millis(self.config.modifier_tap_hold_ms);
        for &btn in &ALL_HOTKEY_BUTTONS {
            let idx = hotkey_button_index(btn);
            if active_game_mods[idx] {
                if rising[idx] {
                    self.tap_hold[idx] = TapHoldState::Pending(now);
                } else if curr[idx] {
                    if let TapHoldState::Pending(t0) = self.tap_hold[idx] {
                        if now.duration_since(t0) >= tap_hold_dur {
                            self.tap_hold[idx] = TapHoldState::Passthrough;
                        }
                    }
                }
            } else {
                self.tap_hold[idx] = TapHoldState::Idle;
                self.pulse_frames[idx] = 0;
            }
        }

        // 2. Evaluate ModifierCombo (shared across config.modifiers) & explicit Combo triggers.
        let mut combo_pairs = Vec::new();
        for (cmd, trig) in self.triggers() {
            match trig {
                HotkeyTrigger::ModifierCombo { key } => {
                    let key_idx = hotkey_button_index(key);
                    if rising[key_idx] {
                        let mods: &[HotkeyButton] = if self.config.modifiers.is_empty() {
                            &[HotkeyButton::Home]
                        } else {
                            &self.config.modifiers
                        };
                        for &modifier in mods {
                            if modifier == key {
                                continue;
                            }
                            let mod_idx = hotkey_button_index(modifier);
                            if curr[mod_idx] {
                                combo_pairs.push((cmd, modifier, key));
                                break;
                            }
                        }
                    }
                }
                HotkeyTrigger::Combo { modifier, key } => {
                    let mod_idx = hotkey_button_index(modifier);
                    let key_idx = hotkey_button_index(key);
                    if curr[mod_idx] && rising[key_idx] {
                        combo_pairs.push((cmd, modifier, key));
                    }
                }
                _ => {}
            }
        }

        for (cmd, modifier, key) in combo_pairs {
            commands.push(cmd);
            let mod_idx = hotkey_button_index(modifier);
            let key_idx = hotkey_button_index(key);
            self.combo_consumed[mod_idx] = true;
            self.masked_until_release[mod_idx] = true;
            self.masked_until_release[key_idx] = true;
            if active_game_mods[mod_idx] {
                self.tap_hold[mod_idx] = TapHoldState::Consumed;
            }
        }

        // 2.5. Evaluate DoubleTap triggers on rising edge (e.g. Double-Tap R2 -> Lock Fast-Forward).
        let mut dt_cmds = Vec::new();
        for (cmd, trig) in self.triggers() {
            if let HotkeyTrigger::DoubleTap { button, window_ms } = trig {
                if self.is_blocked_trigger(button) {
                    continue;
                }
                let idx = hotkey_button_index(button);
                if rising[idx] && !self.masked_until_release[idx] {
                    if let Some(prev_tap) = self.last_tap_at[idx] {
                        if now.duration_since(prev_tap) <= Duration::from_millis(window_ms) {
                            dt_cmds.push((cmd, idx));
                            self.last_tap_at[idx] = None;
                            continue;
                        }
                    }
                    self.last_tap_at[idx] = Some(now);
                }
            }
        }
        for (cmd, idx) in dt_cmds {
            commands.push(cmd);
            self.combo_consumed[idx] = true;
            self.masked_until_release[idx] = true;
        }

        // 3. Evaluate LongPress triggers while held.
        let mut long_cmds = Vec::new();
        for (cmd, trig) in self.triggers() {
            if let HotkeyTrigger::LongPress { button, hold_ms } = trig {
                if self.is_blocked_trigger(button) {
                    continue;
                }
                let idx = hotkey_button_index(button);
                if curr[idx] && !self.combo_consumed[idx] && !self.long_fired[idx] {
                    if let Some(t0) = self.press_start[idx] {
                        if now.duration_since(t0) >= Duration::from_millis(hold_ms) {
                            long_cmds.push((cmd, idx));
                        }
                    }
                }
            }
        }
        for (cmd, idx) in long_cmds {
            commands.push(cmd);
            self.long_fired[idx] = true;
        }

        // 4. Evaluate ShortPress triggers on falling edge.
        let mut short_cmds = Vec::new();
        for (cmd, trig) in self.triggers() {
            if let HotkeyTrigger::ShortPress { button } = trig {
                if self.is_blocked_trigger(button) {
                    continue;
                }
                let idx = hotkey_button_index(button);
                if falling[idx] && !self.combo_consumed[idx] && !self.long_fired[idx] {
                    let within_short = match self.press_start[idx] {
                        Some(t0) if button == HotkeyButton::Back => {
                            now.duration_since(t0)
                                < Duration::from_millis(self.config.back_short_max_ms)
                        }
                        _ => true,
                    };
                    if within_short {
                        short_cmds.push(cmd);
                    }
                }
            }
        }
        commands.extend(short_cmds);

        // 5. Handle game-modifier release & 2-frame tap pulse, and mask consumed buttons.
        for &btn in &ALL_HOTKEY_BUTTONS {
            let idx = hotkey_button_index(btn);
            if active_game_mods[idx] && falling[idx] {
                if matches!(self.tap_hold[idx], TapHoldState::Pending(_))
                    && !self.combo_consumed[idx]
                {
                    self.pulse_frames[idx] = 2;
                }
                self.tap_hold[idx] = TapHoldState::Idle;
            }

            if self.masked_until_release[idx] {
                set_joy_button(btn, &mut masked_joy, false);
            }
            if falling[idx] {
                self.press_start[idx] = None;
                self.combo_consumed[idx] = false;
                self.long_fired[idx] = false;
            }
            self.prev_pressed[idx] = curr[idx];
        }

        for &btn in &ALL_HOTKEY_BUTTONS {
            let idx = hotkey_button_index(btn);
            if active_game_mods[idx] {
                match self.tap_hold[idx] {
                    TapHoldState::Pending(_) | TapHoldState::Consumed => {
                        set_joy_button(btn, &mut masked_joy, false);
                    }
                    TapHoldState::Passthrough => {
                        if !self.masked_until_release[idx] {
                            set_joy_button(
                                btn,
                                &mut masked_joy,
                                is_hotkey_button_pressed(btn, &joy, sys),
                            );
                        }
                    }
                    TapHoldState::Idle => {
                        if self.pulse_frames[idx] > 0 {
                            set_joy_button(btn, &mut masked_joy, true);
                            self.pulse_frames[idx] -= 1;
                        }
                    }
                }
            }
        }

        // 6. Continuous hold triggers (Rewind & Fast-Forward Hold)
        let rewind_blocked = matches!(
            self.config.rewind,
            HotkeyTrigger::Hold { button } if self.is_blocked_trigger(button)
        );
        let rewind_held =
            !rewind_blocked && self.is_trigger_currently_held(&self.config.rewind, &curr);
        if rewind_held {
            if let Some(btn) = self.config.rewind.primary_button() {
                set_joy_button(btn, &mut masked_joy, false);
            }
        }
        let ff_blocked = matches!(
            self.config.fast_forward_hold,
            HotkeyTrigger::Hold { button } if self.is_blocked_trigger(button)
        );
        let fast_forward_held = !ff_blocked
            && self.is_trigger_currently_held(&self.config.fast_forward_hold, &curr);
        if fast_forward_held {
            if let Some(btn) = self.config.fast_forward_hold.primary_button() {
                set_joy_button(btn, &mut masked_joy, false);
            }
        }

        let diag_mods: &[HotkeyButton] = if self.config.modifiers.is_empty() {
            &[HotkeyButton::Home]
        } else {
            &self.config.modifiers
        };
        let mod_rising = diag_mods.iter().any(|&m| rising[hotkey_button_index(m)]);
        let mod_held = diag_mods.iter().any(|&m| curr[hotkey_button_index(m)]);
        let any_other_rising = ALL_HOTKEY_BUTTONS
            .iter()
            .any(|&b| !diag_mods.contains(&b) && rising[hotkey_button_index(b)]);
        if mod_rising || (mod_held && (any_other_rising || !commands.is_empty())) {
            let pressed_btns: Vec<HotkeyButton> = ALL_HOTKEY_BUTTONS
                .iter()
                .copied()
                .filter(|&b| curr[hotkey_button_index(b)])
                .collect();
            let rising_btns: Vec<HotkeyButton> = ALL_HOTKEY_BUTTONS
                .iter()
                .copied()
                .filter(|&b| rising[hotkey_button_index(b)])
                .collect();
            eprintln!(
                "FluxUI hotkeys: pressed={pressed_btns:?} rising={rising_btns:?} lx={} ly={} cmds={commands:?}",
                joy.lx, joy.ly
            );
        }

        HotkeyUpdate {
            commands,
            masked_joy,
            rewind_held,
            fast_forward_held,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triggers_passthrough_forwards_l2_r2_without_firing_rewind_or_fast_forward() {
        let mut sm = HotkeyStateMachine::new(HotkeyConfig::default());
        sm.set_triggers_passthrough(true);
        let t0 = Instant::now();
        let gas = JoypadState {
            r2: true,
            l2: true,
            ..JoypadState::default()
        };
        let u1 = sm.update(gas, SystemButtons::default(), t0);
        assert!(u1.masked_joy.r2, "R2 must pass through to core");
        assert!(u1.masked_joy.l2, "L2 must pass through to core");
        assert!(!u1.fast_forward_held);
        assert!(!u1.rewind_held);
        assert!(u1.commands.is_empty());

        // Double-tap R2 must not toggle Fast-Forward either.
        let _ = sm.update(JoypadState::default(), SystemButtons::default(), t0 + Duration::from_millis(80));
        let u3 = sm.update(gas, SystemButtons::default(), t0 + Duration::from_millis(160));
        assert!(u3.masked_joy.r2);
        assert!(!u3.commands.contains(&HotkeyCommand::FastForward));
    }

    #[test]
    fn back_short_press_opens_pause_and_long_press_exits_immediately() {
        let mut sm = HotkeyStateMachine::new(HotkeyConfig::default());
        let t0 = Instant::now();

        let u1 = sm.update(
            JoypadState::default(),
            SystemButtons {
                back: true,
                home: false,
            },
            t0,
        );
        assert!(u1.commands.is_empty());

        let u2 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t0 + Duration::from_millis(200),
        );
        assert_eq!(u2.commands, vec![HotkeyCommand::PauseMenu]);

        let t1 = t0 + Duration::from_millis(500);
        let _ = sm.update(
            JoypadState::default(),
            SystemButtons {
                back: true,
                home: false,
            },
            t1,
        );
        let u3 = sm.update(
            JoypadState::default(),
            SystemButtons {
                back: true,
                home: false,
            },
            t1 + Duration::from_millis(710),
        );
        assert_eq!(u3.commands, vec![HotkeyCommand::ExitGame]);

        let u4 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t1 + Duration::from_millis(800),
        );
        assert!(u4.commands.is_empty());
    }

    #[test]
    fn linkslot_default_r2_hold_double_tap_and_l2_rewind() {
        let mut sm = HotkeyStateMachine::new(HotkeyConfig::default());
        let t0 = Instant::now();

        // Hold R2 -> fast_forward_held = true, masks R2 from game
        let u1 = sm.update(
            JoypadState {
                r2: true,
                ..JoypadState::default()
            },
            SystemButtons::default(),
            t0,
        );
        assert!(u1.fast_forward_held);
        assert!(!u1.masked_joy.r2);
        assert!(u1.commands.is_empty());

        // Release R2 -> fast_forward_held = false
        let u2 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t0 + Duration::from_millis(90),
        );
        assert!(!u2.fast_forward_held);

        // Second tap of R2 within 320ms -> emits FastForward toggle (lock FF!)
        let u3 = sm.update(
            JoypadState {
                r2: true,
                ..JoypadState::default()
            },
            SystemButtons::default(),
            t0 + Duration::from_millis(180),
        );
        assert_eq!(u3.commands, vec![HotkeyCommand::FastForward]);
        assert!(!u3.masked_joy.r2);

        // Hold L2 -> rewind_held = true
        let u4 = sm.update(
            JoypadState {
                l2: true,
                ..JoypadState::default()
            },
            SystemButtons::default(),
            t0 + Duration::from_millis(500),
        );
        assert!(u4.rewind_held);
        assert!(!u4.masked_joy.l2);
    }

    #[test]
    fn home_and_select_share_identical_modifier_combos() {
        let mut sm = HotkeyStateMachine::new(HotkeyConfig::default());
        let t0 = Instant::now();
        let home_held = SystemButtons {
            back: false,
            home: true,
        };

        // HOME + L1 -> QuickLoad, and releasing HOME must NOT suspend to UI
        let _ = sm.update(JoypadState::default(), home_held, t0);
        let u1 = sm.update(
            JoypadState {
                l: true,
                ..JoypadState::default()
            },
            home_held,
            t0 + Duration::from_millis(60),
        );
        assert_eq!(u1.commands, vec![HotkeyCommand::QuickLoad]);
        assert!(!u1.masked_joy.l);
        let u2 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t0 + Duration::from_millis(120),
        );
        assert!(u2.commands.is_empty());

        // SELECT + L1 -> identical QuickLoad, masking both SELECT and L1
        let t1 = t0 + Duration::from_millis(200);
        let _ = sm.update(
            JoypadState {
                select: true,
                ..JoypadState::default()
            },
            SystemButtons::default(),
            t1,
        );
        let u3 = sm.update(
            JoypadState {
                select: true,
                l: true,
                ..JoypadState::default()
            },
            SystemButtons::default(),
            t1 + Duration::from_millis(50),
        );
        assert_eq!(u3.commands, vec![HotkeyCommand::QuickLoad]);
        assert!(!u3.masked_joy.select);
        assert!(!u3.masked_joy.l);

        // Releasing SELECT after combo emits no tap pulse
        let u4 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t1 + Duration::from_millis(100),
        );
        assert!(!u4.masked_joy.select);
    }

    #[test]
    fn select_tap_hold_buffers_and_pulses_on_short_tap_while_start_is_instant() {
        let mut sm = HotkeyStateMachine::new(HotkeyConfig::default());
        let t0 = Instant::now();

        // START is not a modifier by default -> 0ms instant passthrough
        let u0 = sm.update(
            JoypadState {
                start: true,
                ..JoypadState::default()
            },
            SystemButtons::default(),
            t0,
        );
        assert!(u0.masked_joy.start);

        // SELECT tap (<150ms) is buffered then pulsed for 2 frames on release
        let t1 = t0 + Duration::from_millis(50);
        let u1 = sm.update(
            JoypadState {
                select: true,
                ..JoypadState::default()
            },
            SystemButtons::default(),
            t1,
        );
        assert!(!u1.masked_joy.select);

        let u2 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t1 + Duration::from_millis(80),
        );
        assert!(u2.masked_joy.select);

        let u3 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t1 + Duration::from_millis(96),
        );
        assert!(u3.masked_joy.select);

        let u4 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t1 + Duration::from_millis(112),
        );
        assert!(!u4.masked_joy.select);
    }

    #[test]
    fn select_hold_over_150ms_passes_through_to_core() {
        let mut sm = HotkeyStateMachine::new(HotkeyConfig::default());
        let t0 = Instant::now();
        let joy_select = JoypadState {
            select: true,
            ..JoypadState::default()
        };

        let u1 = sm.update(joy_select, SystemButtons::default(), t0);
        assert!(!u1.masked_joy.select);

        let u2 = sm.update(
            joy_select,
            SystemButtons::default(),
            t0 + Duration::from_millis(160),
        );
        assert!(u2.masked_joy.select);
    }

    #[test]
    fn initially_held_home_release_does_not_fire_suspend() {
        let mut sm = HotkeyStateMachine::new(HotkeyConfig::default());
        let t0 = Instant::now();
        let home_held = SystemButtons {
            back: false,
            home: true,
        };
        sm.reset_with_held(JoypadState::default(), home_held);

        let u1 = sm.update(JoypadState::default(), home_held, t0);
        assert!(u1.commands.is_empty());

        let u2 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t0 + Duration::from_millis(80),
        );
        assert!(u2.commands.is_empty());

        let u3 = sm.update(
            JoypadState::default(),
            home_held,
            t0 + Duration::from_millis(200),
        );
        assert!(u3.commands.is_empty());
        let u4 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t0 + Duration::from_millis(280),
        );
        assert_eq!(u4.commands, vec![HotkeyCommand::SuspendHome]);
    }

    #[test]
    fn consume_home_combo_suppresses_suspend_on_release() {
        let mut sm = HotkeyStateMachine::new(HotkeyConfig::default());
        let t0 = Instant::now();
        let home_held = SystemButtons {
            back: false,
            home: true,
        };
        let u1 = sm.update(JoypadState::default(), home_held, t0);
        assert!(u1.commands.is_empty());
        // Simulate HOME + Vol+ brightness combo handled at InputAction layer.
        sm.consume_home_combo();
        let u2 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t0 + Duration::from_millis(80),
        );
        assert!(u2.commands.is_empty());

        // Subsequent plain HOME short-press still works normally.
        let _ = sm.update(JoypadState::default(), home_held, t0 + Duration::from_millis(160));
        let u4 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t0 + Duration::from_millis(240),
        );
        assert_eq!(u4.commands, vec![HotkeyCommand::SuspendHome]);
    }

    #[test]
    fn default_screenshot_modifier_combo_fires_for_home_and_select_without_suspend() {
        let mut sm = HotkeyStateMachine::new(HotkeyConfig::default());
        let t0 = Instant::now();
        let home_held = SystemButtons {
            back: false,
            home: true,
        };

        // HOME held, then DOWN pressed 80ms later -> Screenshot, and releasing HOME must NOT suspend.
        let _ = sm.update(JoypadState::default(), home_held, t0);
        let u1 = sm.update(
            JoypadState {
                down: true,
                ..JoypadState::default()
            },
            home_held,
            t0 + Duration::from_millis(80),
        );
        assert_eq!(u1.commands, vec![HotkeyCommand::Screenshot]);
        assert!(!u1.masked_joy.down);
        let u2 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t0 + Duration::from_millis(200),
        );
        assert!(
            u2.commands.is_empty(),
            "HOME release after HOME+DOWN screenshot must not fire SuspendHome: {:?}",
            u2.commands
        );

        // SELECT held, then DOWN pressed -> Screenshot, and releasing SELECT emits no tap pulse.
        let t1 = t0 + Duration::from_millis(300);
        let _ = sm.update(
            JoypadState {
                select: true,
                ..JoypadState::default()
            },
            SystemButtons::default(),
            t1,
        );
        let u3 = sm.update(
            JoypadState {
                select: true,
                down: true,
                ..JoypadState::default()
            },
            SystemButtons::default(),
            t1 + Duration::from_millis(80),
        );
        assert_eq!(u3.commands, vec![HotkeyCommand::Screenshot]);
        assert!(!u3.masked_joy.select);
        assert!(!u3.masked_joy.down);
        let u4 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t1 + Duration::from_millis(160),
        );
        assert!(!u4.masked_joy.select);

        // Hot-reloading screenshot to ModifierCombo { key: B } with empty modifiers falls back to HOME.
        let mut cfg = HotkeyConfig::default();
        cfg.modifiers.clear();
        cfg.screenshot = HotkeyTrigger::ModifierCombo {
            key: HotkeyButton::B,
        };
        sm.set_config(cfg);
        let t2 = t0 + Duration::from_millis(500);
        let _ = sm.update(JoypadState::default(), home_held, t2);
        let u5 = sm.update(
            JoypadState {
                b: true,
                ..JoypadState::default()
            },
            home_held,
            t2 + Duration::from_millis(60),
        );
        assert_eq!(u5.commands, vec![HotkeyCommand::Screenshot]);
        let u6 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t2 + Duration::from_millis(120),
        );
        assert!(u6.commands.is_empty());
    }
}
