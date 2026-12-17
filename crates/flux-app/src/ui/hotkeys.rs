//! Data-driven in-game hotkey state machine (`HotkeyConfig`).
//!
//! Supports `ShortPress`, `LongPress`, and `Combo` triggers without hardcoded button pairs,
//! including `BACK` combo suppression and `START` Tap-Hold buffering.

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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyUpdate {
    pub commands: Vec<HotkeyCommand>,
    pub masked_joy: JoypadState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartTapHold {
    Idle,
    Pending(Instant),
    Consumed,
    Passthrough,
}

const BUTTON_COUNT: usize = 16;

fn button_index(btn: HotkeyButton) -> usize {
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
        HotkeyButton::Up => 12,
        HotkeyButton::Down => 13,
        HotkeyButton::Left => 14,
        HotkeyButton::Right => 15,
    }
}

fn is_button_pressed(btn: HotkeyButton, joy: &JoypadState, sys: SystemButtons) -> bool {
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
        HotkeyButton::Up => joy.up,
        HotkeyButton::Down => joy.down,
        HotkeyButton::Left => joy.left,
        HotkeyButton::Right => joy.right,
    }
}

fn mask_joy_button(btn: HotkeyButton, joy: &mut JoypadState) {
    match btn {
        HotkeyButton::Back | HotkeyButton::Home => {}
        HotkeyButton::Start => joy.start = false,
        HotkeyButton::Select => joy.select = false,
        HotkeyButton::A => joy.a = false,
        HotkeyButton::B => joy.b = false,
        HotkeyButton::X => joy.x = false,
        HotkeyButton::Y => joy.y = false,
        HotkeyButton::L1 => joy.l = false,
        HotkeyButton::R1 => joy.r = false,
        HotkeyButton::L2 => joy.l2 = false,
        HotkeyButton::R2 => joy.r2 = false,
        HotkeyButton::Up => joy.up = false,
        HotkeyButton::Down => joy.down = false,
        HotkeyButton::Left => joy.left = false,
        HotkeyButton::Right => joy.right = false,
    }
}

pub struct HotkeyStateMachine {
    config: HotkeyConfig,
    prev_pressed: [bool; BUTTON_COUNT],
    press_start: [Option<Instant>; BUTTON_COUNT],
    combo_consumed: [bool; BUTTON_COUNT],
    long_fired: [bool; BUTTON_COUNT],
    start_state: StartTapHold,
    start_pulse_frames: u8,
    masked_until_release: [bool; BUTTON_COUNT],
}

impl HotkeyStateMachine {
    pub fn new(config: HotkeyConfig) -> Self {
        Self {
            config,
            prev_pressed: [false; BUTTON_COUNT],
            press_start: [None; BUTTON_COUNT],
            combo_consumed: [false; BUTTON_COUNT],
            long_fired: [false; BUTTON_COUNT],
            start_state: StartTapHold::Idle,
            start_pulse_frames: 0,
            masked_until_release: [false; BUTTON_COUNT],
        }
    }

    pub fn reset(&mut self) {
        self.prev_pressed = [false; BUTTON_COUNT];
        self.press_start = [None; BUTTON_COUNT];
        self.combo_consumed = [false; BUTTON_COUNT];
        self.long_fired = [false; BUTTON_COUNT];
        self.start_state = StartTapHold::Idle;
        self.start_pulse_frames = 0;
        self.masked_until_release = [false; BUTTON_COUNT];
    }

    fn triggers(&self) -> [(HotkeyCommand, &HotkeyTrigger); 9] {
        [
            (HotkeyCommand::PauseMenu, &self.config.pause_menu),
            (HotkeyCommand::ExitGame, &self.config.exit_game),
            (HotkeyCommand::SuspendHome, &self.config.suspend_home),
            (HotkeyCommand::QuickSave, &self.config.quick_save),
            (HotkeyCommand::QuickLoad, &self.config.quick_load),
            (HotkeyCommand::SlotPrev, &self.config.slot_prev),
            (HotkeyCommand::SlotNext, &self.config.slot_next),
            (HotkeyCommand::AspectCycle, &self.config.aspect_cycle),
            (HotkeyCommand::FastForward, &self.config.fast_forward),
        ]
    }

    fn has_start_combo(&self) -> bool {
        self.triggers().iter().any(|(_, trig)| {
            matches!(
                trig,
                HotkeyTrigger::Combo {
                    modifier: HotkeyButton::Start,
                    ..
                }
            )
        })
    }

    pub fn update(&mut self, joy: JoypadState, sys: SystemButtons, now: Instant) -> HotkeyUpdate {
        let mut commands = Vec::new();
        let mut masked_joy = joy;

        const ALL_BUTTONS: [HotkeyButton; BUTTON_COUNT] = [
            HotkeyButton::Back,
            HotkeyButton::Home,
            HotkeyButton::Start,
            HotkeyButton::Select,
            HotkeyButton::A,
            HotkeyButton::B,
            HotkeyButton::X,
            HotkeyButton::Y,
            HotkeyButton::L1,
            HotkeyButton::R1,
            HotkeyButton::L2,
            HotkeyButton::R2,
            HotkeyButton::Up,
            HotkeyButton::Down,
            HotkeyButton::Left,
            HotkeyButton::Right,
        ];

        let mut curr = [false; BUTTON_COUNT];
        let mut rising = [false; BUTTON_COUNT];
        let mut falling = [false; BUTTON_COUNT];

        for &btn in &ALL_BUTTONS {
            let idx = button_index(btn);
            let p = is_button_pressed(btn, &joy, sys);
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

        // 1. Update START Tap-Hold state machine if any Start-modified combo is configured.
        let start_idx = button_index(HotkeyButton::Start);
        let use_start_tap_hold = self.has_start_combo();
        if use_start_tap_hold {
            if rising[start_idx] {
                self.start_state = StartTapHold::Pending(now);
            } else if curr[start_idx] {
                if let StartTapHold::Pending(t0) = self.start_state {
                    if now.duration_since(t0) >= Duration::from_millis(self.config.start_tap_hold_ms)
                    {
                        self.start_state = StartTapHold::Passthrough;
                    }
                }
            }
        } else {
            self.start_state = StartTapHold::Idle;
        }

        // 2. Evaluate Combo triggers (modifier held + key rising edge).
        let mut combo_pairs = Vec::new();
        for (cmd, trig) in self.triggers() {
            if let HotkeyTrigger::Combo { modifier, key } = trig {
                let mod_idx = button_index(*modifier);
                let key_idx = button_index(*key);
                if curr[mod_idx] && rising[key_idx] {
                    // If modifier is Start with Tap-Hold enabled, only intercept while Pending/Consumed
                    if *modifier == HotkeyButton::Start
                        && use_start_tap_hold
                        && self.start_state == StartTapHold::Passthrough
                    {
                        continue;
                    }
                    combo_pairs.push((cmd, *modifier, *key));
                }
            }
        }

        for (cmd, modifier, key) in combo_pairs {
            commands.push(cmd);
            let mod_idx = button_index(modifier);
            let key_idx = button_index(key);
            self.combo_consumed[mod_idx] = true;
            self.masked_until_release[mod_idx] = true;
            self.masked_until_release[key_idx] = true;
            if modifier == HotkeyButton::Start && use_start_tap_hold {
                self.start_state = StartTapHold::Consumed;
            }
        }

        // 3. Evaluate LongPress triggers while held.
        let mut long_cmds = Vec::new();
        for (cmd, trig) in self.triggers() {
            if let HotkeyTrigger::LongPress { button, hold_ms } = trig {
                let idx = button_index(*button);
                if curr[idx] && !self.combo_consumed[idx] && !self.long_fired[idx] {
                    if let Some(t0) = self.press_start[idx] {
                        if now.duration_since(t0) >= Duration::from_millis(*hold_ms) {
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
                let idx = button_index(*button);
                if falling[idx] && !self.combo_consumed[idx] && !self.long_fired[idx] {
                    let within_short = match self.press_start[idx] {
                        Some(t0) if *button == HotkeyButton::Back => {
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

        // 5. Handle START release & 2-frame tap pulse, and mask consumed buttons.
        if use_start_tap_hold && falling[start_idx] {
            if matches!(self.start_state, StartTapHold::Pending(_))
                && !self.combo_consumed[start_idx]
            {
                self.start_pulse_frames = 2;
            }
            self.start_state = StartTapHold::Idle;
        }

        for &btn in &ALL_BUTTONS {
            let idx = button_index(btn);
            if self.masked_until_release[idx] {
                mask_joy_button(btn, &mut masked_joy);
            }
            if falling[idx] {
                self.press_start[idx] = None;
                self.combo_consumed[idx] = false;
                self.long_fired[idx] = false;
            }
            self.prev_pressed[idx] = curr[idx];
        }

        if use_start_tap_hold {
            match self.start_state {
                StartTapHold::Pending(_) | StartTapHold::Consumed => {
                    masked_joy.start = false;
                }
                StartTapHold::Passthrough => {
                    masked_joy.start = joy.start;
                }
                StartTapHold::Idle => {
                    if self.start_pulse_frames > 0 {
                        masked_joy.start = true;
                        self.start_pulse_frames -= 1;
                    }
                }
            }
        }

        HotkeyUpdate {
            commands,
            masked_joy,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_short_press_opens_pause_and_long_press_exits_immediately() {
        let mut sm = HotkeyStateMachine::new(HotkeyConfig::default());
        let t0 = Instant::now();

        // Short press (<600ms) -> PauseMenu on release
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
            t0 + Duration::from_millis(250),
        );
        assert_eq!(u2.commands, vec![HotkeyCommand::PauseMenu]);

        // Long press (>=700ms) -> ExitGame immediately while still held
        let t1 = t0 + Duration::from_secs(1);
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
            t1 + Duration::from_millis(700),
        );
        assert_eq!(u3.commands, vec![HotkeyCommand::ExitGame]);

        // Releasing after long press must NOT also fire PauseMenu
        let u4 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t1 + Duration::from_millis(800),
        );
        assert!(u4.commands.is_empty());
    }

    #[test]
    fn back_combo_suppresses_short_and_long_press() {
        let mut sm = HotkeyStateMachine::new(HotkeyConfig::default());
        let t0 = Instant::now();

        let _ = sm.update(
            JoypadState::default(),
            SystemButtons {
                back: true,
                home: false,
            },
            t0,
        );
        let joy_r1 = JoypadState {
            r: true,
            ..JoypadState::default()
        };
        let u_combo = sm.update(
            joy_r1,
            SystemButtons {
                back: true,
                home: false,
            },
            t0 + Duration::from_millis(40),
        );
        assert_eq!(u_combo.commands, vec![HotkeyCommand::QuickSave]);
        assert!(!u_combo.masked_joy.r);

        // Even if held past 700ms and then released, neither ExitGame nor PauseMenu fires
        let u_hold = sm.update(
            JoypadState::default(),
            SystemButtons {
                back: true,
                home: false,
            },
            t0 + Duration::from_millis(800),
        );
        assert!(u_hold.commands.is_empty());

        let u_rel = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t0 + Duration::from_millis(850),
        );
        assert!(u_rel.commands.is_empty());
    }

    #[test]
    fn start_tap_hold_buffers_and_pulses_on_short_tap() {
        let mut sm = HotkeyStateMachine::new(HotkeyConfig::default());
        let t0 = Instant::now();
        let joy_start = JoypadState {
            start: true,
            ..JoypadState::default()
        };

        // Press START -> held back during Pending
        let u1 = sm.update(joy_start, SystemButtons::default(), t0);
        assert!(!u1.masked_joy.start);

        // Release <150ms -> 2-frame pulse
        let u2 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t0 + Duration::from_millis(80),
        );
        assert!(u2.masked_joy.start);

        let u3 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t0 + Duration::from_millis(96),
        );
        assert!(u3.masked_joy.start);

        let u4 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t0 + Duration::from_millis(112),
        );
        assert!(!u4.masked_joy.start);
    }

    #[test]
    fn start_combo_masks_start_and_key_without_pulse() {
        let mut sm = HotkeyStateMachine::new(HotkeyConfig::default());
        let t0 = Instant::now();
        let joy_start = JoypadState {
            start: true,
            ..JoypadState::default()
        };

        let _ = sm.update(joy_start, SystemButtons::default(), t0);
        let joy_combo = JoypadState {
            start: true,
            l: true,
            ..JoypadState::default()
        };
        let u2 = sm.update(
            joy_combo,
            SystemButtons::default(),
            t0 + Duration::from_millis(50),
        );
        assert_eq!(u2.commands, vec![HotkeyCommand::QuickLoad]);
        assert!(!u2.masked_joy.start);
        assert!(!u2.masked_joy.l);

        // Release START -> no pulse because it was consumed
        let u3 = sm.update(
            JoypadState::default(),
            SystemButtons::default(),
            t0 + Duration::from_millis(90),
        );
        assert!(!u3.masked_joy.start);
    }

    #[test]
    fn start_hold_over_150ms_passes_through_to_core() {
        let mut sm = HotkeyStateMachine::new(HotkeyConfig::default());
        let t0 = Instant::now();
        let joy_start = JoypadState {
            start: true,
            ..JoypadState::default()
        };

        let u1 = sm.update(joy_start, SystemButtons::default(), t0);
        assert!(!u1.masked_joy.start);

        let u2 = sm.update(
            joy_start,
            SystemButtons::default(),
            t0 + Duration::from_millis(160),
        );
        assert!(u2.masked_joy.start);
    }
}
