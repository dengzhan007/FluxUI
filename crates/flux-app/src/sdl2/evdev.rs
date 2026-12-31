//! Linux `/dev/input/event*` direct evdev reader for Pocket AIS.
//! Preserves 64-bit Linux `ioctl` constants, `EVIOCGABS` dynamic stick calibration,
//! and verified Pocket AIS D-pad / dual-stick / face-button / FN mappings.

use super::{InputAction, SystemButtons};
use flux_mod::{DpadDebounceTier, HotkeyButton};
use std::time::{Duration, Instant};

/// Live Hall-effect linear trigger telemetry snapshot for the Controls test modal.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TriggerTelemetry {
    pub l2_present: bool,
    pub l2_raw: i32,
    pub l2_min: i32,
    pub l2_max: i32,
    pub l2_pct: u8,
    pub l2_pressed: bool,
    pub r2_present: bool,
    pub r2_raw: i32,
    pub r2_min: i32,
    pub r2_max: i32,
    pub r2_pct: u8,
    pub r2_pressed: bool,
    pub lx_raw: i16,
    pub ly_raw: i16,
    pub rx_raw: i16,
    pub ry_raw: i16,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}

/// Analog stick deadzone & center offset calibration (P1-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StickCalibration {
    pub deadzone_pct: u8,
    pub center_lx: i16,
    pub center_ly: i16,
    pub center_rx: i16,
    pub center_ry: i16,
}

impl Default for StickCalibration {
    fn default() -> Self {
        Self {
            deadzone_pct: 8,
            center_lx: 0,
            center_ly: 0,
            center_rx: 0,
            center_ry: 0,
        }
    }
}

/// Apply center-offset subtraction and linear-rescaled deadzone (`0..=25%`) to a normalized axis.
pub fn apply_stick_calibration(raw: i16, center_offset: i16, deadzone_pct: u8) -> i16 {
    let shifted = (raw as i32 - center_offset as i32).clamp(-32_767, 32_767);
    let dz = (32_767i32 * deadzone_pct.min(25) as i32) / 100;
    let abs = shifted.abs();
    if abs <= dz {
        return 0;
    }
    let span = (32_767 - dz).max(1);
    let rescaled = ((abs - dz) * 32_767) / span;
    if shifted < 0 {
        -(rescaled.clamp(0, 32_767) as i16)
    } else {
        rescaled.clamp(0, 32_767) as i16
    }
}

/// Tracks physical `KEY_POWER` hold duration to distinguish:
/// - Short press (`< 900ms` on release) -> `InputAction::PowerButton` (S3 deep sleep)
/// - Long press (`>= 900ms` while held) -> `InputAction::PowerLongPress` (Power Menu)
#[derive(Debug, Clone, Default)]
pub struct PowerButtonTracker {
    down_at: Option<Instant>,
    long_fired: bool,
}

impl PowerButtonTracker {
    pub const LONG_PRESS_MS: u64 = 900;

    pub fn on_press(&mut self, now: Instant) {
        if self.down_at.is_none() {
            self.down_at = Some(now);
            self.long_fired = false;
        }
    }

    /// Call on key release. Emits `InputAction::PowerButton` only if long-press has not fired.
    pub fn on_release(&mut self, now: Instant) -> Option<InputAction> {
        let t0 = self.down_at.take()?;
        let was_long = self.long_fired;
        self.long_fired = false;
        if !was_long && now.duration_since(t0) < Duration::from_millis(Self::LONG_PRESS_MS) {
            Some(InputAction::PowerButton)
        } else {
            None
        }
    }

    /// Poll each frame while held; fires `InputAction::PowerLongPress` once at `>= 900ms`.
    pub fn poll(&mut self, now: Instant) -> Option<InputAction> {
        let t0 = self.down_at?;
        if !self.long_fired && now.duration_since(t0) >= Duration::from_millis(Self::LONG_PRESS_MS)
        {
            self.long_fired = true;
            return Some(InputAction::PowerLongPress);
        }
        None
    }

    /// Returns `true` while `KEY_POWER` is actively being tracked (press down, not cancelled).
    pub fn is_active(&self) -> bool {
        self.down_at.is_some()
    }

    /// Cancel the active `KEY_POWER` press (e.g. when another key is pressed concurrently
    /// as a combo such as `POWER + Vol-`), suppressing both short-press sleep and long-press menu.
    pub fn cancel(&mut self) {
        self.down_at = None;
        self.long_fired = false;
    }
}

/// Tracks physical `Y` (`BTN_WEST`) hold duration with three distinct zones:
/// - Short press (`< 300ms` on release) -> `InputAction::PlatformMenu` (46-platform grid / modal Y)
/// - Cancel zone (`300ms..1500ms`): progress bar ramps `0.0 -> 1.0`; releasing cancels silently (`None`)
/// - Long press (`>= 1500ms` while held) -> `InputAction::CloudSync` (manual cloud save sync)
#[derive(Debug, Clone, Default)]
pub struct YButtonTracker {
    down_at: Option<Instant>,
    long_fired: bool,
}

impl YButtonTracker {
    pub const SHORT_PRESS_MAX_MS: u64 = 300;
    pub const LONG_PRESS_MS: u64 = 1500;

    pub fn on_press(&mut self, now: Instant) {
        if self.down_at.is_none() {
            self.down_at = Some(now);
            self.long_fired = false;
        }
    }

    /// Call on `BTN_WEST` release. Emits `InputAction::PlatformMenu` only for short presses
    /// before the cloud-sync hold indicator appears; releasing during the progress ramp cancels.
    pub fn on_release(&mut self, now: Instant) -> Option<InputAction> {
        let t0 = self.down_at.take()?;
        let was_long = self.long_fired;
        self.long_fired = false;
        if !was_long && now.duration_since(t0) < Duration::from_millis(Self::SHORT_PRESS_MAX_MS) {
            Some(InputAction::PlatformMenu)
        } else {
            None
        }
    }

    /// Poll each frame while held; fires `InputAction::CloudSync` once at `>= 1500ms`.
    pub fn poll(&mut self, now: Instant) -> Option<InputAction> {
        let t0 = self.down_at?;
        if !self.long_fired && now.duration_since(t0) >= Duration::from_millis(Self::LONG_PRESS_MS)
        {
            self.long_fired = true;
            return Some(InputAction::CloudSync);
        }
        None
    }

    /// Normalized `[0.0, 1.0]` hold progress while `Y` is held in the cancel/sync ramp zone.
    /// Returns `0.0` during the short-press window so quick taps never flash the progress bar.
    pub fn hold_progress(&self, now: Instant) -> f32 {
        if self.long_fired {
            return 0.0;
        }
        let Some(t0) = self.down_at else {
            return 0.0;
        };
        let elapsed_ms = now.duration_since(t0).as_millis() as f32;
        let start_ms = Self::SHORT_PRESS_MAX_MS as f32;
        if elapsed_ms < start_ms {
            return 0.0;
        }
        let span_ms = (Self::LONG_PRESS_MS - Self::SHORT_PRESS_MAX_MS) as f32;
        ((elapsed_ms - start_ms) / span_ms).clamp(0.0, 1.0)
    }

    /// Returns `true` while `Y` is actively being tracked (press down, not cancelled).
    pub fn is_active(&self) -> bool {
        self.down_at.is_some()
    }

    /// Cancel the active `Y` press (e.g. when used as a modifier or pressed concurrently with
    /// another key), clearing the progress ramp and suppressing both short-press and long-press.
    pub fn cancel(&mut self) {
        self.down_at = None;
        self.long_fired = false;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpadDir {
    Up = 0,
    Down = 1,
    Left = 2,
    Right = 3,
}

impl DpadDir {
    pub fn to_action(self) -> InputAction {
        match self {
            DpadDir::Up => InputAction::Up,
            DpadDir::Down => InputAction::Down,
            DpadDir::Left => InputAction::Left,
            DpadDir::Right => InputAction::Right,
        }
    }
}

/// Software hold-to-repeat state machine for gamepad D-pad and analog sticks.
/// Linux gamepad drivers (`BTN_DPAD_*`, `ABS_HAT0*`, `ABS_X/Y`) do not emit
/// kernel `EV_KEY value == 2` auto-repeat events, so this tracker synthesizes
/// crisp directional repeat after an initial delay while suppressing repeat
/// whenever any modifier/hotkey button is held.
#[derive(Debug, Clone)]
pub struct NavRepeatTracker {
    active: Option<DpadDir>,
    pressed_at: Instant,
    last_fired_at: Instant,
    repeated: bool,
}

impl Default for NavRepeatTracker {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            active: None,
            pressed_at: now,
            last_fired_at: now,
            repeated: false,
        }
    }
}

impl NavRepeatTracker {
    pub const INITIAL_DELAY_MS: u64 = 320;
    pub const INTERVAL_VERTICAL_MS: u64 = 75;
    pub const INTERVAL_HORIZONTAL_MS: u64 = 140;

    pub fn active_dir(&self) -> Option<DpadDir> {
        self.active
    }

    pub fn reset(&mut self) {
        self.active = None;
        self.repeated = false;
    }

    pub fn note_press(&mut self, dir: DpadDir, now: Instant) {
        self.active = Some(dir);
        self.pressed_at = now;
        self.last_fired_at = now;
        self.repeated = false;
    }

    pub fn note_external_repeat(&mut self, dir: DpadDir, now: Instant) {
        if self.active == Some(dir) {
            self.last_fired_at = now;
            self.repeated = true;
        }
    }

    pub fn poll(
        &mut self,
        held_dir: Option<DpadDir>,
        suppressed: bool,
        now: Instant,
    ) -> Option<InputAction> {
        if suppressed {
            self.reset();
            return None;
        }
        let Some(dir) = held_dir else {
            self.reset();
            return None;
        };
        if self.active != Some(dir) {
            self.note_press(dir, now);
            return None;
        }
        let interval_ms = match dir {
            DpadDir::Up | DpadDir::Down => Self::INTERVAL_VERTICAL_MS,
            DpadDir::Left | DpadDir::Right => Self::INTERVAL_HORIZONTAL_MS,
        };
        if !self.repeated {
            if now.duration_since(self.pressed_at)
                >= Duration::from_millis(Self::INITIAL_DELAY_MS)
            {
                self.repeated = true;
                self.last_fired_at = now;
                return Some(dir.to_action());
            }
        } else if now.duration_since(self.last_fired_at) >= Duration::from_millis(interval_ms) {
            self.last_fired_at = now;
            return Some(dir.to_action());
        }
        None
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct DirDebounceState {
    stable: bool,
    last_raw: bool,
    pending_release_since: Option<Instant>,
}

/// Release-debounce filter for split D-pad switches.
/// `DpadDebounceTier::Off` is zero-overhead pass-through.
#[derive(Debug, Clone)]
pub struct DpadDebounceFilter {
    tier: DpadDebounceTier,
    dirs: [DirDebounceState; 4],
}

impl Default for DpadDebounceFilter {
    fn default() -> Self {
        Self::new(DpadDebounceTier::Off)
    }
}

impl DpadDebounceFilter {
    pub fn new(tier: DpadDebounceTier) -> Self {
        Self {
            tier,
            dirs: [DirDebounceState::default(); 4],
        }
    }

    pub fn set_tier(&mut self, tier: DpadDebounceTier) {
        self.tier = tier;
        if tier == DpadDebounceTier::Off {
            for d in &mut self.dirs {
                d.pending_release_since = None;
                d.stable = d.last_raw;
            }
        }
    }

    /// Update raw state for a D-pad direction. Returns `true` if the debounced
    /// output transitioned from `false` to `true` (newly pressed).
    pub fn set_raw(&mut self, dir: DpadDir, raw: bool, now: Instant) -> bool {
        let idx = dir as usize;
        let state = &mut self.dirs[idx];
        state.last_raw = raw;
        let window_ms = self.tier.window_ms();
        if window_ms == 0 {
            let became_pressed = raw && !state.stable;
            state.stable = raw;
            state.pending_release_since = None;
            return became_pressed;
        }
        if raw {
            state.pending_release_since = None;
            if !state.stable {
                state.stable = true;
                return true;
            }
            false
        } else {
            if state.stable && state.pending_release_since.is_none() {
                state.pending_release_since = Some(now);
            }
            false
        }
    }

    /// Flush expired release-debounce timers.
    pub fn flush(&mut self, now: Instant) {
        let window_ms = self.tier.window_ms();
        if window_ms == 0 {
            return;
        }
        let window = Duration::from_millis(window_ms);
        for state in &mut self.dirs {
            if state.stable && !state.last_raw {
                if let Some(since) = state.pending_release_since {
                    if now.duration_since(since) >= window {
                        state.stable = false;
                        state.pending_release_since = None;
                    }
                }
            }
        }
    }

    pub fn is_pressed(&self, dir: DpadDir) -> bool {
        self.dirs[dir as usize].stable
    }
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use super::{InputAction, SystemButtons};
    use libc::{c_int, c_long, c_void};
    use std::ffi::CString;

    const EV_KEY: u16 = 0x01;
    const EV_ABS: u16 = 0x03;

    const KEY_UP: u16 = 103;
    const KEY_LEFT: u16 = 105;
    const KEY_RIGHT: u16 = 106;
    const KEY_DOWN: u16 = 108;
    const KEY_VOLUMEDOWN: u16 = 114;
    const KEY_VOLUMEUP: u16 = 115;
    const KEY_POWER: u16 = 116;
    const KEY_BACK: u16 = 158;

    const BTN_SOUTH: u16 = 0x130; // B
    const BTN_EAST: u16 = 0x131;  // A
    const BTN_NORTH: u16 = 0x133; // X
    const BTN_WEST: u16 = 0x134;  // Y
    const BTN_TL: u16 = 0x136;    // L1
    const BTN_TR: u16 = 0x137;    // R1
    const BTN_TL2: u16 = 0x138;   // L2
    const BTN_TR2: u16 = 0x139;   // R2
    const BTN_SELECT: u16 = 0x13a;
    const BTN_START: u16 = 0x13b;
    const BTN_MODE: u16 = 0x13c;  // HOME
    const BTN_THUMBL: u16 = 0x13d; // L3
    const BTN_THUMBR: u16 = 0x13e; // R3
    const BTN_DPAD_UP: u16 = 0x220;
    const BTN_DPAD_DOWN: u16 = 0x221;
    const BTN_DPAD_LEFT: u16 = 0x222;
    const BTN_DPAD_RIGHT: u16 = 0x223;
    const BTN_TRIGGER_HAPPY1: u16 = 0x2c0; // Pocket AIS FN/BACK

    const LEFT_STICK_DPAD_DEADZONE: i16 = 8000;

    const ABS_X: u16 = 0x00;
    const ABS_Y: u16 = 0x01;
    const ABS_Z: u16 = 0x02;
    const ABS_RX: u16 = 0x03;
    const ABS_RY: u16 = 0x04;
    const ABS_RZ: u16 = 0x05;
    const ABS_HAT0X: u16 = 0x10;
    const ABS_HAT0Y: u16 = 0x11;

    // 64-bit Linux ioctl constants (verified on RK3562 Pocket AIS)
    const EVIOCGBIT_KEY_96: libc::c_ulong = 0x8060_4521;
    const EVIOCGBIT_ABS_16: libc::c_ulong = 0x8010_4523;
    const EVIOCGABS_BASE: libc::c_ulong = 0x8018_4540;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct LinuxInputEvent {
        tv_sec: c_long,
        tv_usec: c_long,
        ev_type: u16,
        code: u16,
        value: i32,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct InputAbsInfo {
        value: i32,
        minimum: i32,
        maximum: i32,
        fuzz: i32,
        flat: i32,
        resolution: i32,
    }

    #[derive(Default, Clone, Copy)]
    struct HeldButtons {
        b: bool,
        a: bool,
        x: bool,
        y: bool,
        l: bool,
        r: bool,
        l2: bool,
        r2: bool,
        select: bool,
        start: bool,
        l3: bool,
        r3: bool,
        back: bool,
        home: bool,
        dpad_up: bool,
        dpad_down: bool,
        dpad_left: bool,
        dpad_right: bool,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        l2_analog: i16,
        r2_analog: i16,
    }

    pub struct EvdevDevice {
        fd: c_int,
        abs_lx: Option<InputAbsInfo>,
        abs_ly: Option<InputAbsInfo>,
        abs_rx: Option<InputAbsInfo>,
        abs_ry: Option<InputAbsInfo>,
        abs_z: Option<InputAbsInfo>,
        abs_rz: Option<InputAbsInfo>,
        lx_dir: i8,
        ly_dir: i8,
        rx_dir: i8,
        ry_dir: i8,
        l2_active: bool,
        r2_active: bool,
        l2_raw: i32,
        r2_raw: i32,
        trigger_digital: bool,
        stick_cal: super::StickCalibration,
        lx_raw: i16,
        ly_raw: i16,
        rx_raw: i16,
        ry_raw: i16,
        hat_x: i8,
        hat_y: i8,
        held: HeldButtons,
        dpad_filter: super::DpadDebounceFilter,
        nav_repeat: super::NavRepeatTracker,
        power_tracker: super::PowerButtonTracker,
        y_tracker: super::YButtonTracker,
        deferred_modifiers: Vec<super::HotkeyButton>,
    }

    impl EvdevDevice {
        pub fn open_all() -> Vec<Self> {
            let mut devs = Vec::new();
            let Ok(entries) = std::fs::read_dir("/dev/input") else {
                return devs;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    continue;
                };
                if !name_str.starts_with("event") {
                    continue;
                }
                let path = format!("/dev/input/{name_str}");
                let Ok(c_path) = CString::new(path) else {
                    continue;
                };
                let fd = unsafe {
                    libc::open(
                        c_path.as_ptr(),
                        libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
                    )
                };
                if fd < 0 {
                    continue;
                }

                let mut keybits = [0u8; 96];
                let mut absbits = [0u8; 16];
                let has_keys = unsafe {
                    libc::ioctl(fd, EVIOCGBIT_KEY_96 as _, keybits.as_mut_ptr()) >= 0
                };
                let has_abs = unsafe {
                    libc::ioctl(fd, EVIOCGBIT_ABS_16 as _, absbits.as_mut_ptr()) >= 0
                };

                let interested_key = has_keys
                    && [
                        BTN_SOUTH,
                        BTN_EAST,
                        BTN_NORTH,
                        BTN_WEST,
                        BTN_TL,
                        BTN_TR,
                        BTN_TL2,
                        BTN_TR2,
                        BTN_SELECT,
                        BTN_START,
                        BTN_MODE,
                        BTN_DPAD_UP,
                        BTN_DPAD_DOWN,
                        BTN_DPAD_LEFT,
                        BTN_DPAD_RIGHT,
                        BTN_TRIGGER_HAPPY1,
                        KEY_BACK,
                        KEY_UP,
                        KEY_DOWN,
                        KEY_LEFT,
                        KEY_RIGHT,
                        KEY_VOLUMEDOWN,
                        KEY_VOLUMEUP,
                        KEY_POWER,
                    ]
                    .iter()
                    .any(|&k| bit_is_set(&keybits, k as usize));

                let interested_abs = has_abs
                    && [ABS_X, ABS_Y, ABS_Z, ABS_RX, ABS_RY, ABS_RZ, ABS_HAT0X, ABS_HAT0Y]
                        .iter()
                        .any(|&a| bit_is_set(&absbits, a as usize));

                if !interested_key && !interested_abs {
                    unsafe {
                        libc::close(fd);
                    }
                    continue;
                }

                let get_abs = |code: u16| -> Option<InputAbsInfo> {
                    if !has_abs || !bit_is_set(&absbits, code as usize) {
                        return None;
                    }
                    let mut info = InputAbsInfo::default();
                    let rc = unsafe {
                        libc::ioctl(
                            fd,
                            (EVIOCGABS_BASE + code as libc::c_ulong) as _,
                            &mut info as *mut InputAbsInfo,
                        )
                    };
                    if rc == 0 {
                        Some(info)
                    } else {
                        None
                    }
                };

                devs.push(Self {
                    fd,
                    abs_lx: get_abs(ABS_X),
                    abs_ly: get_abs(ABS_Y),
                    abs_rx: get_abs(ABS_RX),
                    abs_ry: get_abs(ABS_RY),
                    abs_z: get_abs(ABS_Z),
                    abs_rz: get_abs(ABS_RZ),
                    lx_dir: 0,
                    ly_dir: 0,
                    rx_dir: 0,
                    ry_dir: 0,
                    l2_active: false,
                    r2_active: false,
                    l2_raw: 0,
                    r2_raw: 0,
                    trigger_digital: false,
                    stick_cal: super::StickCalibration::default(),
                    lx_raw: 0,
                    ly_raw: 0,
                    rx_raw: 0,
                    ry_raw: 0,
                    hat_x: 0,
                    hat_y: 0,
                    held: HeldButtons::default(),
                    dpad_filter: super::DpadDebounceFilter::default(),
                    nav_repeat: super::NavRepeatTracker::default(),
                    power_tracker: super::PowerButtonTracker::default(),
                    y_tracker: super::YButtonTracker::default(),
                    deferred_modifiers: flux_mod::HotkeyConfig::default().modifiers,
                });
            }
            devs
        }

        pub fn set_dpad_debounce(&mut self, tier: super::DpadDebounceTier) {
            self.dpad_filter.set_tier(tier);
        }

        pub fn set_trigger_digital(&mut self, digital: bool) {
            self.trigger_digital = digital;
        }

        pub fn set_stick_calibration(&mut self, cal: super::StickCalibration) {
            self.stick_cal = cal;
            self.held.lx = super::apply_stick_calibration(self.lx_raw, cal.center_lx, cal.deadzone_pct);
            self.held.ly = super::apply_stick_calibration(self.ly_raw, cal.center_ly, cal.deadzone_pct);
            self.held.rx = super::apply_stick_calibration(self.rx_raw, cal.center_rx, cal.deadzone_pct);
            self.held.ry = super::apply_stick_calibration(self.ry_raw, cal.center_ry, cal.deadzone_pct);
        }

        pub fn merge_trigger_telemetry(&self, out: &mut super::TriggerTelemetry) {
            if let Some(info) = self.abs_z {
                out.l2_present = true;
                out.l2_raw = self.l2_raw;
                out.l2_min = info.minimum;
                out.l2_max = info.maximum;
                out.l2_pct = trigger_pct(self.l2_raw, info);
                out.l2_pressed = self.l2_active;
            }
            if let Some(info) = self.abs_rz {
                out.r2_present = true;
                out.r2_raw = self.r2_raw;
                out.r2_min = info.minimum;
                out.r2_max = info.maximum;
                out.r2_pct = trigger_pct(self.r2_raw, info);
                out.r2_pressed = self.r2_active;
            }
            if self.abs_lx.is_some() {
                out.lx_raw = self.lx_raw;
                out.lx = self.held.lx;
            }
            if self.abs_ly.is_some() {
                out.ly_raw = self.ly_raw;
                out.ly = self.held.ly;
            }
            if self.abs_rx.is_some() {
                out.rx_raw = self.rx_raw;
                out.rx = self.held.rx;
            }
            if self.abs_ry.is_some() {
                out.ry_raw = self.ry_raw;
                out.ry = self.held.ry;
            }
        }

        pub fn a_held(&self) -> bool {
            self.held.a
        }

        pub fn hotkey_button_held(&self, btn: super::HotkeyButton) -> bool {
            match btn {
                super::HotkeyButton::Home => self.held.home,
                super::HotkeyButton::Back => self.held.back,
                super::HotkeyButton::Select => self.held.select,
                super::HotkeyButton::Start => self.held.start,
                super::HotkeyButton::L1 => self.held.l,
                super::HotkeyButton::R1 => self.held.r,
                super::HotkeyButton::L2 => self.held.l2,
                super::HotkeyButton::R2 => self.held.r2,
                super::HotkeyButton::L3 => self.held.l3,
                super::HotkeyButton::R3 => self.held.r3,
                super::HotkeyButton::A => self.held.a,
                super::HotkeyButton::B => self.held.b,
                super::HotkeyButton::X => self.held.x,
                super::HotkeyButton::Y => self.held.y,
                super::HotkeyButton::Up => self.held.dpad_up,
                super::HotkeyButton::Down => self.held.dpad_down,
                super::HotkeyButton::Left => self.held.dpad_left,
                super::HotkeyButton::Right => self.held.dpad_right,
            }
        }

        pub fn set_deferred_modifiers(&mut self, modifiers: &[super::HotkeyButton]) {
            self.deferred_modifiers = modifiers.to_vec();
        }

        pub fn power_held(&self) -> bool {
            self.power_tracker.is_active()
        }

        pub fn cancel_power_tracker(&mut self) {
            self.power_tracker.cancel();
        }

        pub fn cancel_y_tracker(&mut self) {
            self.y_tracker.cancel();
        }

        fn is_deferred_code(&self, code: u16) -> bool {
            let btn = match code {
                BTN_MODE => super::HotkeyButton::Home,
                BTN_SELECT => super::HotkeyButton::Select,
                BTN_TRIGGER_HAPPY1 | KEY_BACK => super::HotkeyButton::Back,
                BTN_START => super::HotkeyButton::Start,
                BTN_EAST => super::HotkeyButton::A,
                BTN_SOUTH => super::HotkeyButton::B,
                BTN_NORTH => super::HotkeyButton::X,
                BTN_WEST => super::HotkeyButton::Y,
                BTN_TL => super::HotkeyButton::L1,
                BTN_TR => super::HotkeyButton::R1,
                BTN_TL2 => super::HotkeyButton::L2,
                BTN_TR2 => super::HotkeyButton::R2,
                _ => return false,
            };
            btn == super::HotkeyButton::Home || self.deferred_modifiers.contains(&btn)
        }

        pub fn y_hold_progress(&self) -> f32 {
            self.y_tracker.hold_progress(std::time::Instant::now())
        }

        pub fn poll(&mut self, out: &mut Vec<InputAction>) {
            let now = std::time::Instant::now();
            self.dpad_filter.flush(now);
            let mut ev = LinuxInputEvent {
                tv_sec: 0,
                tv_usec: 0,
                ev_type: 0,
                code: 0,
                value: 0,
            };
            let sz = std::mem::size_of::<LinuxInputEvent>();
            loop {
                let n = unsafe { libc::read(self.fd, &mut ev as *mut _ as *mut c_void, sz) };
                if n != sz as isize {
                    break;
                }
                match ev.ev_type {
                    EV_KEY => {
                        let down = ev.value != 0;
                        match ev.code {
                            KEY_UP | BTN_DPAD_UP => {
                                self.held.dpad_up = down;
                                let raw = self.held.dpad_up || self.hat_y < 0;
                                if self.dpad_filter.set_raw(super::DpadDir::Up, raw, now) {
                                    self.nav_repeat.note_press(super::DpadDir::Up, now);
                                    out.push(InputAction::Up);
                                } else if ev.value == 2 {
                                    self.nav_repeat.note_external_repeat(super::DpadDir::Up, now);
                                    out.push(InputAction::Up);
                                }
                            }
                            KEY_DOWN | BTN_DPAD_DOWN => {
                                self.held.dpad_down = down;
                                let raw = self.held.dpad_down || self.hat_y > 0;
                                if self.dpad_filter.set_raw(super::DpadDir::Down, raw, now) {
                                    self.nav_repeat.note_press(super::DpadDir::Down, now);
                                    out.push(InputAction::Down);
                                } else if ev.value == 2 {
                                    self.nav_repeat
                                        .note_external_repeat(super::DpadDir::Down, now);
                                    out.push(InputAction::Down);
                                }
                            }
                            KEY_LEFT | BTN_DPAD_LEFT => {
                                self.held.dpad_left = down;
                                let raw = self.held.dpad_left || self.hat_x < 0;
                                if self.dpad_filter.set_raw(super::DpadDir::Left, raw, now) {
                                    self.nav_repeat.note_press(super::DpadDir::Left, now);
                                    out.push(InputAction::Left);
                                } else if ev.value == 2 {
                                    self.nav_repeat
                                        .note_external_repeat(super::DpadDir::Left, now);
                                    out.push(InputAction::Left);
                                }
                            }
                            KEY_RIGHT | BTN_DPAD_RIGHT => {
                                self.held.dpad_right = down;
                                let raw = self.held.dpad_right || self.hat_x > 0;
                                if self.dpad_filter.set_raw(super::DpadDir::Right, raw, now) {
                                    self.nav_repeat.note_press(super::DpadDir::Right, now);
                                    out.push(InputAction::Right);
                                } else if ev.value == 2 {
                                    self.nav_repeat
                                        .note_external_repeat(super::DpadDir::Right, now);
                                    out.push(InputAction::Right);
                                }
                            }
                            BTN_SOUTH => self.held.b = down,
                            BTN_EAST => self.held.a = down,
                            BTN_NORTH => self.held.x = down,
                            BTN_WEST => {
                                self.held.y = down;
                                if ev.value == 1 {
                                    self.y_tracker.on_press(now);
                                } else if ev.value == 0 {
                                    if let Some(act) = self.y_tracker.on_release(now) {
                                        out.push(act);
                                    }
                                }
                            }
                            BTN_TL => self.held.l = down,
                            BTN_TR => self.held.r = down,
                            BTN_TL2 => self.held.l2 = down,
                            BTN_TR2 => self.held.r2 = down,
                            BTN_SELECT => self.held.select = down,
                            BTN_START => self.held.start = down,
                            BTN_MODE => self.held.home = down,
                            BTN_TRIGGER_HAPPY1 | KEY_BACK => self.held.back = down,
                            BTN_THUMBL => self.held.l3 = down,
                            BTN_THUMBR => self.held.r3 = down,
                            KEY_POWER => {
                                if ev.value == 1 {
                                    self.power_tracker.on_press(now);
                                } else if ev.value == 0 {
                                    if let Some(act) = self.power_tracker.on_release(now) {
                                        out.push(act);
                                    }
                                }
                            }
                            _ => {}
                        }
                        if ev.value == 1 {
                            if ev.code != KEY_POWER && self.power_tracker.is_active() {
                                self.power_tracker.cancel();
                            }
                            if ev.code != BTN_WEST && self.y_tracker.is_active() {
                                self.y_tracker.cancel();
                            }
                        }
                        if ev.value == 1 || ev.value == 2 {
                            let deferred = self.is_deferred_code(ev.code);
                            match ev.code {
                                BTN_EAST if ev.value == 1 && !deferred => {
                                    out.push(InputAction::Confirm)
                                }
                                BTN_SOUTH if ev.value == 1 && !deferred => {
                                    out.push(InputAction::Back)
                                }
                                BTN_TRIGGER_HAPPY1 | KEY_BACK if ev.value == 1 && !deferred => {
                                    out.push(InputAction::Menu)
                                }
                                // BTN_MODE (HOME) and any configured hotkey modifier emit their
                                // tap action on release in SdlVideo::poll_actions unless consumed
                                // by a combo.
                                BTN_NORTH if ev.value == 1 && !deferred => {
                                    out.push(InputAction::ToggleTheme)
                                }
                                BTN_TL if ev.value == 1 && !deferred => {
                                    out.push(InputAction::PrevCat)
                                }
                                BTN_TR if ev.value == 1 && !deferred => {
                                    out.push(InputAction::NextCat)
                                }
                                BTN_TL2 if ev.value == 1 && !deferred => {
                                    out.push(InputAction::JumpPrev)
                                }
                                BTN_TR2 if ev.value == 1 && !deferred => {
                                    out.push(InputAction::JumpNext)
                                }
                                BTN_START if ev.value == 1 && !deferred => {
                                    out.push(InputAction::Exit)
                                }
                                KEY_VOLUMEDOWN => out.push(InputAction::VolumeDown),
                                KEY_VOLUMEUP => out.push(InputAction::VolumeUp),
                                _ => {}
                            }
                        }
                    }
                    EV_ABS => match ev.code {
                        ABS_HAT0X => {
                            let dir = ev.value.signum() as i8;
                            self.hat_x = dir;
                            if self.dpad_filter.set_raw(
                                super::DpadDir::Left,
                                self.held.dpad_left || dir < 0,
                                now,
                            ) {
                                self.nav_repeat.note_press(super::DpadDir::Left, now);
                                out.push(InputAction::Left);
                            }
                            if self.dpad_filter.set_raw(
                                super::DpadDir::Right,
                                self.held.dpad_right || dir > 0,
                                now,
                            ) {
                                self.nav_repeat.note_press(super::DpadDir::Right, now);
                                out.push(InputAction::Right);
                            }
                        }
                        ABS_HAT0Y => {
                            let dir = ev.value.signum() as i8;
                            self.hat_y = dir;
                            if self.dpad_filter.set_raw(
                                super::DpadDir::Up,
                                self.held.dpad_up || dir < 0,
                                now,
                            ) {
                                self.nav_repeat.note_press(super::DpadDir::Up, now);
                                out.push(InputAction::Up);
                            }
                            if self.dpad_filter.set_raw(
                                super::DpadDir::Down,
                                self.held.dpad_down || dir > 0,
                                now,
                            ) {
                                self.nav_repeat.note_press(super::DpadDir::Down, now);
                                out.push(InputAction::Down);
                            }
                        }
                        ABS_X => {
                            if let Some(info) = self.abs_lx {
                                self.lx_raw = axis_norm(ev.value, info);
                                self.held.lx = super::apply_stick_calibration(
                                    self.lx_raw,
                                    self.stick_cal.center_lx,
                                    self.stick_cal.deadzone_pct,
                                );
                                let dir = axis_dir(ev.value, info);
                                if dir != 0 && dir != self.lx_dir {
                                    let d = if dir < 0 {
                                        super::DpadDir::Left
                                    } else {
                                        super::DpadDir::Right
                                    };
                                    self.nav_repeat.note_press(d, now);
                                    out.push(d.to_action());
                                }
                                self.lx_dir = dir;
                            }
                        }
                        ABS_Y => {
                            if let Some(info) = self.abs_ly {
                                self.ly_raw = axis_norm(ev.value, info);
                                self.held.ly = super::apply_stick_calibration(
                                    self.ly_raw,
                                    self.stick_cal.center_ly,
                                    self.stick_cal.deadzone_pct,
                                );
                                let dir = axis_dir(ev.value, info);
                                if dir != 0 && dir != self.ly_dir {
                                    let d = if dir < 0 {
                                        super::DpadDir::Up
                                    } else {
                                        super::DpadDir::Down
                                    };
                                    self.nav_repeat.note_press(d, now);
                                    out.push(d.to_action());
                                }
                                self.ly_dir = dir;
                            }
                        }
                        ABS_RX => {
                            if let Some(info) = self.abs_rx {
                                self.rx_raw = axis_norm(ev.value, info);
                                self.held.rx = super::apply_stick_calibration(
                                    self.rx_raw,
                                    self.stick_cal.center_rx,
                                    self.stick_cal.deadzone_pct,
                                );
                                let dir = axis_dir(ev.value, info);
                                if dir != 0 && dir != self.rx_dir {
                                    out.push(if dir < 0 {
                                        InputAction::Left
                                    } else {
                                        InputAction::Right
                                    });
                                }
                                self.rx_dir = dir;
                            }
                        }
                        ABS_RY => {
                            if let Some(info) = self.abs_ry {
                                self.ry_raw = axis_norm(ev.value, info);
                                self.held.ry = super::apply_stick_calibration(
                                    self.ry_raw,
                                    self.stick_cal.center_ry,
                                    self.stick_cal.deadzone_pct,
                                );
                                let dir = axis_dir(ev.value, info);
                                if dir != 0 && dir != self.ry_dir {
                                    out.push(if dir < 0 {
                                        InputAction::Up
                                    } else {
                                        InputAction::Down
                                    });
                                }
                                self.ry_dir = dir;
                            }
                        }
                        ABS_Z => {
                            if let Some(info) = self.abs_z {
                                self.l2_raw = ev.value;
                                let pressed = trigger_pressed(
                                    ev.value,
                                    info,
                                    self.l2_active,
                                    self.trigger_digital,
                                );
                                if pressed
                                    && !self.l2_active
                                    && !self.deferred_modifiers.contains(&super::HotkeyButton::L2)
                                {
                                    out.push(InputAction::JumpPrev);
                                }
                                self.l2_active = pressed;
                                self.held.l2 = pressed;
                                self.held.l2_analog = if self.trigger_digital {
                                    if pressed { 32_767 } else { 0 }
                                } else {
                                    trigger_analog(ev.value, info)
                                };
                            }
                        }
                        ABS_RZ => {
                            if let Some(info) = self.abs_rz {
                                self.r2_raw = ev.value;
                                let pressed = trigger_pressed(
                                    ev.value,
                                    info,
                                    self.r2_active,
                                    self.trigger_digital,
                                );
                                if pressed
                                    && !self.r2_active
                                    && !self.deferred_modifiers.contains(&super::HotkeyButton::R2)
                                {
                                    out.push(InputAction::JumpNext);
                                }
                                self.r2_active = pressed;
                                self.held.r2 = pressed;
                                self.held.r2_analog = if self.trigger_digital {
                                    if pressed { 32_767 } else { 0 }
                                } else {
                                    trigger_analog(ev.value, info)
                                };
                            }
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
            let up_held =
                self.dpad_filter.is_pressed(super::DpadDir::Up) || self.ly_dir < 0;
            let down_held =
                self.dpad_filter.is_pressed(super::DpadDir::Down) || self.ly_dir > 0;
            let left_held =
                self.dpad_filter.is_pressed(super::DpadDir::Left) || self.lx_dir < 0;
            let right_held =
                self.dpad_filter.is_pressed(super::DpadDir::Right) || self.lx_dir > 0;
            let is_dir_held = |d: super::DpadDir| match d {
                super::DpadDir::Up => up_held,
                super::DpadDir::Down => down_held,
                super::DpadDir::Left => left_held,
                super::DpadDir::Right => right_held,
            };
            let held_nav_dir = self
                .nav_repeat
                .active_dir()
                .filter(|&d| is_dir_held(d))
                .or_else(|| {
                    if up_held {
                        Some(super::DpadDir::Up)
                    } else if down_held {
                        Some(super::DpadDir::Down)
                    } else if left_held {
                        Some(super::DpadDir::Left)
                    } else if right_held {
                        Some(super::DpadDir::Right)
                    } else {
                        None
                    }
                });
            let repeat_suppressed = self.held.home
                || self.held.back
                || self.held.start
                || self.held.select
                || self.held.l
                || self.held.r
                || self.held.l2
                || self.held.r2;
            if let Some(act) = self.nav_repeat.poll(held_nav_dir, repeat_suppressed, now) {
                out.push(act);
            }
            if let Some(act) = self.power_tracker.poll(now) {
                out.push(act);
            }
            if let Some(act) = self.y_tracker.poll(now) {
                out.push(act);
            }
        }

        /// Merge this evdev device's continuous held button & stick state into `out`.
        pub fn merge_joypad_state(&self, out: &mut flux_libretro::JoypadState) {
            out.b |= self.held.b;
            out.a |= self.held.a;
            out.x |= self.held.x;
            out.y |= self.held.y;
            out.l |= self.held.l;
            out.r |= self.held.r;
            out.l2 |= self.held.l2;
            out.r2 |= self.held.r2;
            out.select |= self.held.select;
            out.start |= self.held.start;
            out.l3 |= self.held.l3;
            out.r3 |= self.held.r3;
            out.up |= self.dpad_filter.is_pressed(super::DpadDir::Up)
                || self.held.ly < -LEFT_STICK_DPAD_DEADZONE;
            out.down |= self.dpad_filter.is_pressed(super::DpadDir::Down)
                || self.held.ly > LEFT_STICK_DPAD_DEADZONE;
            out.left |= self.dpad_filter.is_pressed(super::DpadDir::Left)
                || self.held.lx < -LEFT_STICK_DPAD_DEADZONE;
            out.right |= self.dpad_filter.is_pressed(super::DpadDir::Right)
                || self.held.lx > LEFT_STICK_DPAD_DEADZONE;
            if self.held.lx.unsigned_abs() > out.lx.unsigned_abs() {
                out.lx = self.held.lx;
            }
            if self.held.ly.unsigned_abs() > out.ly.unsigned_abs() {
                out.ly = self.held.ly;
            }
            if self.held.rx.unsigned_abs() > out.rx.unsigned_abs() {
                out.rx = self.held.rx;
            }
            if self.held.ry.unsigned_abs() > out.ry.unsigned_abs() {
                out.ry = self.held.ry;
            }
            if self.held.l2_analog > out.l2_analog {
                out.l2_analog = self.held.l2_analog;
            }
            if self.held.r2_analog > out.r2_analog {
                out.r2_analog = self.held.r2_analog;
            }
        }

        pub fn merge_system_buttons(&self, out: &mut SystemButtons) {
            out.back |= self.held.back;
            out.home |= self.held.home;
        }
    }

    impl Drop for EvdevDevice {
        fn drop(&mut self) {
            if self.fd >= 0 {
                unsafe {
                    libc::close(self.fd);
                }
            }
        }
    }

    fn bit_is_set(bits: &[u8], idx: usize) -> bool {
        let byte = idx / 8;
        let bit = idx % 8;
        byte < bits.len() && (bits[byte] & (1u8 << bit)) != 0
    }

    fn trigger_pct(value: i32, info: InputAbsInfo) -> u8 {
        let span = (info.maximum as i64 - info.minimum as i64).max(1);
        let pct = ((value as i64 - info.minimum as i64) * 100) / span;
        pct.clamp(0, 100) as u8
    }

    fn trigger_analog(value: i32, info: InputAbsInfo) -> i16 {
        let span = (info.maximum as i64 - info.minimum as i64).max(1);
        let scaled = ((value as i64 - info.minimum as i64) * 32_767) / span;
        scaled.clamp(0, 32_767) as i16
    }

    fn trigger_pressed(value: i32, info: InputAbsInfo, was_active: bool, digital: bool) -> bool {
        let pct = trigger_pct(value, info);
        let (enter, exit) = if digital { (25, 15) } else { (55, 35) };
        if was_active {
            pct >= exit
        } else {
            pct >= enter
        }
    }

    fn axis_norm(value: i32, info: InputAbsInfo) -> i16 {
        let half = ((info.maximum as i64 - info.minimum as i64) / 2).max(1);
        let center = (info.minimum as i64 + info.maximum as i64) / 2;
        let scaled = ((value as i64 - center) * 32_767) / half;
        scaled.clamp(-32_767, 32_767) as i16
    }

    fn axis_dir(value: i32, info: InputAbsInfo) -> i8 {
        let span = (info.maximum as i64 - info.minimum as i64).max(2);
        let center = (info.minimum as i64 + info.maximum as i64) / 2;
        let deadzone = (span * 22) / 100; // ~44% of half-range deflection
        let delta = value as i64 - center;
        if delta < -deadzone {
            -1
        } else if delta > deadzone {
            1
        } else {
            0
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux_impl::EvdevDevice;

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub struct EvdevDevice;

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
impl EvdevDevice {
    pub fn open_all() -> Vec<Self> {
        Vec::new()
    }

    pub fn poll(&mut self, _out: &mut Vec<InputAction>) {}

    pub fn merge_joypad_state(&self, _out: &mut flux_libretro::JoypadState) {}

    pub fn merge_system_buttons(&self, _out: &mut SystemButtons) {}

    pub fn set_dpad_debounce(&mut self, _tier: DpadDebounceTier) {}

    pub fn set_trigger_digital(&mut self, _digital: bool) {}

    pub fn set_stick_calibration(&mut self, _cal: StickCalibration) {}

    pub fn merge_trigger_telemetry(&self, _out: &mut TriggerTelemetry) {}

    pub fn a_held(&self) -> bool {
        false
    }

    pub fn home_held(&self) -> bool {
        false
    }

    pub fn select_held(&self) -> bool {
        false
    }

    pub fn hotkey_button_held(&self, _btn: HotkeyButton) -> bool {
        false
    }

    pub fn y_hold_progress(&self) -> f32 {
        0.0
    }
}

/// Background volume & brightness key listener (`/dev/input/event*` `adc-keys` + gamepad)
/// active while an external emulator owns the display and joystick, so hardware Vol+/Vol-
/// (volume) and HOME + Vol+/Vol- (screen brightness) keep working in-game.
pub struct InGameVolumeWatcher {
    #[cfg(target_os = "linux")]
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    volume: std::sync::Arc<std::sync::atomic::AtomicU8>,
    brightness: std::sync::Arc<std::sync::atomic::AtomicU8>,
    force_exit: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(target_os = "linux")]
    handle: Option<std::thread::JoinHandle<()>>,
}

impl InGameVolumeWatcher {
    pub fn force_exit_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        std::sync::Arc::clone(&self.force_exit)
    }

    #[cfg(target_os = "linux")]
    pub fn start(
        initial_ui_vol: u8,
        initial_brightness_pct: u8,
        modifiers: &[HotkeyButton],
    ) -> Self {
        use std::ffi::CString;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
        use std::time::{Duration, Instant};

        const EV_KEY: u16 = 0x01;
        const KEY_UP: u16 = 103;
        const KEY_LEFT: u16 = 105;
        const KEY_RIGHT: u16 = 106;
        const KEY_DOWN: u16 = 108;
        const KEY_VOLUMEDOWN: u16 = 114;
        const KEY_VOLUMEUP: u16 = 115;
        const KEY_BACK: u16 = 158;
        const BTN_SOUTH: u16 = 0x130;
        const BTN_EAST: u16 = 0x131;
        const BTN_NORTH: u16 = 0x133;
        const BTN_WEST: u16 = 0x134;
        const BTN_TL: u16 = 0x136;
        const BTN_TR: u16 = 0x137;
        const BTN_TL2: u16 = 0x138;
        const BTN_TR2: u16 = 0x139;
        const BTN_SELECT: u16 = 0x13a;
        const BTN_START: u16 = 0x13b;
        const BTN_MODE: u16 = 0x13c;
        const BTN_THUMBL: u16 = 0x13d;
        const BTN_THUMBR: u16 = 0x13e;
        const BTN_DPAD_UP: u16 = 0x220;
        const BTN_DPAD_DOWN: u16 = 0x221;
        const BTN_DPAD_LEFT: u16 = 0x222;
        const BTN_DPAD_RIGHT: u16 = 0x223;
        const BTN_TRIGGER_HAPPY1: u16 = 0x2c0;
        const EVIOCGBIT_KEY_96: libc::c_ulong = 0x8060_4521;

        fn evdev_key_matches_hotkey(code: u16, btn: HotkeyButton) -> bool {
            match btn {
                HotkeyButton::Home => code == BTN_MODE,
                HotkeyButton::Back => code == BTN_TRIGGER_HAPPY1 || code == KEY_BACK,
                HotkeyButton::Select => code == BTN_SELECT,
                HotkeyButton::Start => code == BTN_START,
                HotkeyButton::A => code == BTN_EAST,
                HotkeyButton::B => code == BTN_SOUTH,
                HotkeyButton::X => code == BTN_NORTH,
                HotkeyButton::Y => code == BTN_WEST,
                HotkeyButton::L1 => code == BTN_TL,
                HotkeyButton::R1 => code == BTN_TR,
                HotkeyButton::L2 => code == BTN_TL2,
                HotkeyButton::R2 => code == BTN_TR2,
                HotkeyButton::L3 => code == BTN_THUMBL,
                HotkeyButton::R3 => code == BTN_THUMBR,
                HotkeyButton::Up => code == BTN_DPAD_UP || code == KEY_UP,
                HotkeyButton::Down => code == BTN_DPAD_DOWN || code == KEY_DOWN,
                HotkeyButton::Left => code == BTN_DPAD_LEFT || code == KEY_LEFT,
                HotkeyButton::Right => code == BTN_DPAD_RIGHT || code == KEY_RIGHT,
            }
        }

        let mods: Vec<HotkeyButton> = if modifiers.is_empty() {
            vec![HotkeyButton::Home]
        } else {
            modifiers.to_vec()
        };

        #[repr(C)]
        #[derive(Clone, Copy)]
        struct LinuxInputEvent {
            tv_sec: libc::c_long,
            tv_usec: libc::c_long,
            ev_type: u16,
            code: u16,
            value: i32,
        }

        let stop = Arc::new(AtomicBool::new(false));
        let volume = Arc::new(AtomicU8::new(initial_ui_vol.min(100)));
        let brightness = Arc::new(AtomicU8::new(initial_brightness_pct.clamp(5, 100)));
        let force_exit = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let vol_bg = Arc::clone(&volume);
        let bri_bg = Arc::clone(&brightness);
        let force_bg = Arc::clone(&force_exit);

        let handle = std::thread::spawn(move || {
            let mut fds = Vec::new();
            if let Ok(entries) = std::fs::read_dir("/dev/input") {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    let Some(name_str) = name.to_str() else { continue };
                    if !name_str.starts_with("event") {
                        continue;
                    }
                    let Ok(c_path) = CString::new(format!("/dev/input/{name_str}")) else {
                        continue;
                    };
                    let fd = unsafe {
                        libc::open(
                            c_path.as_ptr(),
                            libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
                        )
                    };
                    if fd < 0 {
                        continue;
                    }
                    let mut keybits = [0u8; 96];
                    let has_keys = unsafe {
                        libc::ioctl(fd, EVIOCGBIT_KEY_96 as _, keybits.as_mut_ptr()) >= 0
                    };
                    let bit = |b: usize| (b / 8) < keybits.len() && (keybits[b / 8] & (1 << (b % 8))) != 0;
                    let has_vol = has_keys && (bit(KEY_VOLUMEDOWN as usize) || bit(KEY_VOLUMEUP as usize));
                    let is_gamepad = has_keys && bit(BTN_SOUTH as usize);
                    if has_vol || is_gamepad {
                        fds.push(fd);
                    } else {
                        unsafe { libc::close(fd); }
                    }
                }
            }

            let sz = std::mem::size_of::<LinuxInputEvent>();
            let mut ev = LinuxInputEvent {
                tv_sec: 0,
                tv_usec: 0,
                ev_type: 0,
                code: 0,
                value: 0,
            };
            let mut back_held = false;
            let mut home_held = false;
            let mut home_combo_used = false;
            let mut select_held = false;
            let mut start_held = false;
            let mut mod_states: Vec<(HotkeyButton, bool)> =
                mods.iter().copied().map(|m| (m, false)).collect();
            let mut exit_tracker = ExternalExitTracker::default();

            while !stop_bg.load(Ordering::Relaxed) {
                for &fd in &fds {
                    loop {
                        let n = unsafe { libc::read(fd, &mut ev as *mut _ as *mut libc::c_void, sz) };
                        if n != sz as isize {
                            break;
                        }
                        if ev.ev_type == EV_KEY {
                            for (btn, held) in &mut mod_states {
                                if evdev_key_matches_hotkey(ev.code, *btn) {
                                    *held = ev.value != 0;
                                }
                            }
                            match ev.code {
                                BTN_TRIGGER_HAPPY1 | KEY_BACK => back_held = ev.value != 0,
                                BTN_MODE => {
                                    let next = ev.value != 0;
                                    if next != home_held {
                                        home_combo_used = false;
                                    }
                                    home_held = next;
                                }
                                BTN_SELECT => select_held = ev.value != 0,
                                BTN_START => start_held = ev.value != 0,
                                KEY_VOLUMEUP | KEY_VOLUMEDOWN if ev.value == 1 || ev.value == 2 => {
                                    let delta: i16 = if ev.code == KEY_VOLUMEUP { 5 } else { -5 };
                                    if mod_states.iter().any(|&(_, held)| held) {
                                        if home_held {
                                            home_combo_used = true;
                                        }
                                        let cur = bri_bg.load(Ordering::Relaxed) as i16;
                                        let next = (cur + delta).clamp(5, 100) as u8;
                                        bri_bg.store(next, Ordering::Relaxed);
                                        crate::ui::hwctrl::apply_backlight_pct(next);
                                    } else {
                                        let cur = vol_bg.load(Ordering::Relaxed) as i16;
                                        let next = (cur + delta).clamp(0, 100) as u8;
                                        vol_bg.store(next, Ordering::Relaxed);
                                        crate::ui::sysinfo::apply_rk817_volume_async(next);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                if exit_tracker.update(
                    back_held,
                    home_held,
                    home_combo_used,
                    select_held,
                    start_held,
                    Instant::now(),
                ) {
                    force_bg.store(true, Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(25));
            }

            for fd in fds {
                unsafe { libc::close(fd); }
            }
        });

        Self {
            stop,
            volume,
            brightness,
            force_exit,
            handle: Some(handle),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn start(
        initial_ui_vol: u8,
        initial_brightness_pct: u8,
        _modifiers: &[HotkeyButton],
    ) -> Self {
        Self {
            volume: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(initial_ui_vol.min(100))),
            brightness: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
                initial_brightness_pct.clamp(5, 100),
            )),
            force_exit: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    pub fn stop(mut self) -> (u8, u8) {
        #[cfg(target_os = "linux")]
        {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
        (
            self.volume.load(std::sync::atomic::Ordering::Relaxed),
            self.brightness.load(std::sync::atomic::Ordering::Relaxed),
        )
    }
}

/// Tracks physical exit chords for external emulators / Ruffle Flash:
/// - Long-press `BACK` (1.3s)
/// - `SELECT + START` (350ms)
/// - `HOME + START` (600ms)
/// - Long-press `HOME` alone (1.3s, suppressed if `HOME` was used with `Vol+/-` brightness)
#[derive(Default)]
struct ExternalExitTracker {
    back_since: Option<Instant>,
    home_since: Option<Instant>,
    home_start_since: Option<Instant>,
    select_start_since: Option<Instant>,
}

impl ExternalExitTracker {
    const BACK_EXIT_MS: u64 = 1300;
    const HOME_EXIT_MS: u64 = 1300;
    const HOME_START_EXIT_MS: u64 = 600;
    const SELECT_START_EXIT_MS: u64 = 350;

    fn update(
        &mut self,
        back_held: bool,
        home_held: bool,
        home_combo_used: bool,
        select_held: bool,
        start_held: bool,
        now: Instant,
    ) -> bool {
        let mut trigger = false;
        if back_held {
            let t0 = self.back_since.get_or_insert(now);
            if now.duration_since(*t0) >= Duration::from_millis(Self::BACK_EXIT_MS) {
                trigger = true;
            }
        } else {
            self.back_since = None;
        }
        if select_held && start_held {
            let t0 = self.select_start_since.get_or_insert(now);
            if now.duration_since(*t0) >= Duration::from_millis(Self::SELECT_START_EXIT_MS) {
                trigger = true;
            }
        } else {
            self.select_start_since = None;
        }
        if home_held && start_held {
            let t0 = self.home_start_since.get_or_insert(now);
            if now.duration_since(*t0) >= Duration::from_millis(Self::HOME_START_EXIT_MS) {
                trigger = true;
            }
        } else {
            self.home_start_since = None;
        }
        if home_held && !start_held && !select_held && !home_combo_used {
            let t0 = self.home_since.get_or_insert(now);
            if now.duration_since(*t0) >= Duration::from_millis(Self::HOME_EXIT_MS) {
                trigger = true;
            }
        } else {
            self.home_since = None;
        }
        trigger
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_button_short_press_emits_sleep_and_long_press_emits_menu_once() {
        let mut tr = PowerButtonTracker::default();
        let t0 = Instant::now();

        // Short press (< 900ms) -> PowerButton on release
        tr.on_press(t0);
        assert_eq!(tr.poll(t0 + Duration::from_millis(400)), None);
        assert_eq!(
            tr.on_release(t0 + Duration::from_millis(450)),
            Some(InputAction::PowerButton)
        );

        // Long press (>= 900ms) -> PowerLongPress once while held, None on release
        let t1 = t0 + Duration::from_millis(1000);
        tr.on_press(t1);
        assert_eq!(tr.poll(t1 + Duration::from_millis(899)), None);
        assert_eq!(
            tr.poll(t1 + Duration::from_millis(900)),
            Some(InputAction::PowerLongPress)
        );
        assert_eq!(tr.poll(t1 + Duration::from_millis(1200)), None);
        assert_eq!(tr.on_release(t1 + Duration::from_millis(1300)), None);
    }

    #[test]
    fn y_button_short_press_emits_platform_menu_and_long_press_emits_cloud_sync_once() {
        let mut tr = YButtonTracker::default();
        let t0 = Instant::now();

        // Short press (< 300ms) -> no progress bar, PlatformMenu on release
        tr.on_press(t0);
        assert_eq!(tr.hold_progress(t0 + Duration::from_millis(150)), 0.0);
        assert_eq!(tr.hold_progress(t0 + Duration::from_millis(299)), 0.0);
        assert_eq!(tr.poll(t0 + Duration::from_millis(250)), None);
        assert_eq!(
            tr.on_release(t0 + Duration::from_millis(250)),
            Some(InputAction::PlatformMenu)
        );
        assert_eq!(tr.hold_progress(t0 + Duration::from_millis(350)), 0.0);

        // Cancel zone (300ms..1500ms) -> progress ramps 0.0..1.0, releasing cancels silently
        let t_cancel = t0 + Duration::from_millis(600);
        tr.on_press(t_cancel);
        assert_eq!(tr.hold_progress(t_cancel + Duration::from_millis(300)), 0.0);
        assert!((tr.hold_progress(t_cancel + Duration::from_millis(900)) - 0.5).abs() < 0.01);
        assert_eq!(tr.poll(t_cancel + Duration::from_millis(900)), None);
        assert_eq!(tr.on_release(t_cancel + Duration::from_millis(900)), None);
        assert_eq!(tr.hold_progress(t_cancel + Duration::from_millis(950)), 0.0);

        // Long press (>= 1500ms) -> CloudSync once while held, None on release
        let t1 = t0 + Duration::from_millis(2000);
        tr.on_press(t1);
        assert_eq!(tr.poll(t1 + Duration::from_millis(1499)), None);
        assert_eq!(
            tr.poll(t1 + Duration::from_millis(1500)),
            Some(InputAction::CloudSync)
        );
        assert_eq!(tr.hold_progress(t1 + Duration::from_millis(1550)), 0.0);
        assert_eq!(tr.poll(t1 + Duration::from_millis(1750)), None);
        assert_eq!(tr.on_release(t1 + Duration::from_millis(1850)), None);
    }

    #[test]
    fn dpad_debounce_off_is_passthrough() {
        let mut f = DpadDebounceFilter::new(DpadDebounceTier::Off);
        let t0 = Instant::now();
        assert!(f.set_raw(DpadDir::Up, true, t0));
        assert!(f.is_pressed(DpadDir::Up));
        assert!(!f.set_raw(DpadDir::Up, false, t0 + Duration::from_millis(1)));
        assert!(!f.is_pressed(DpadDir::Up));
    }

    #[test]
    fn dpad_debounce_filters_short_bounce_and_preserves_long_hold() {
        let mut f = DpadDebounceFilter::new(DpadDebounceTier::Medium); // 20ms
        let t0 = Instant::now();
        assert!(f.set_raw(DpadDir::Left, true, t0));
        assert!(f.is_pressed(DpadDir::Left));

        // 5ms mechanical release bounce -> must stay pressed and NOT emit second press
        assert!(!f.set_raw(DpadDir::Left, false, t0 + Duration::from_millis(5)));
        f.flush(t0 + Duration::from_millis(10));
        assert!(f.is_pressed(DpadDir::Left));

        // Re-contact within 20ms -> still held, no duplicate press
        assert!(!f.set_raw(DpadDir::Left, true, t0 + Duration::from_millis(12)));
        assert!(f.is_pressed(DpadDir::Left));

        // Real release for >= 20ms -> released cleanly
        assert!(!f.set_raw(DpadDir::Left, false, t0 + Duration::from_millis(50)));
        f.flush(t0 + Duration::from_millis(65)); // 15ms < 20ms
        assert!(f.is_pressed(DpadDir::Left));
        f.flush(t0 + Duration::from_millis(71)); // 21ms >= 20ms
        assert!(!f.is_pressed(DpadDir::Left));
    }

    #[test]
    fn external_exit_tracker_supports_back_select_start_home_start_and_home_long_press() {
        let mut tr = ExternalExitTracker::default();
        let t0 = Instant::now();

        // Short press BACK (< 1.3s) never triggers exit
        assert!(!tr.update(true, false, false, false, false, t0));
        assert!(!tr.update(true, false, false, false, false, t0 + Duration::from_millis(900)));
        assert!(!tr.update(false, false, false, false, false, t0 + Duration::from_millis(950)));

        // Re-press BACK and hold >= 1.3s -> triggers exit
        let t1 = t0 + Duration::from_millis(1000);
        assert!(!tr.update(true, false, false, false, false, t1));
        assert!(!tr.update(true, false, false, false, false, t1 + Duration::from_millis(1299)));
        assert!(tr.update(true, false, false, false, false, t1 + Duration::from_millis(1300)));

        // SELECT + START (>= 350ms) -> triggers exit
        assert!(!tr.update(false, false, false, false, false, t1 + Duration::from_millis(1400)));
        let t2 = t1 + Duration::from_millis(1500);
        assert!(!tr.update(false, false, false, true, true, t2));
        assert!(!tr.update(false, false, false, true, true, t2 + Duration::from_millis(349)));
        assert!(tr.update(false, false, false, true, true, t2 + Duration::from_millis(350)));

        // HOME + START (>= 600ms) -> triggers exit
        assert!(!tr.update(false, false, false, false, false, t2 + Duration::from_millis(400)));
        let t3 = t2 + Duration::from_millis(500);
        assert!(!tr.update(false, true, false, false, true, t3));
        assert!(!tr.update(false, true, false, false, true, t3 + Duration::from_millis(599)));
        assert!(tr.update(false, true, false, false, true, t3 + Duration::from_millis(600)));

        // Long-press HOME alone (>= 1.3s) -> triggers exit, unless used for brightness combo
        assert!(!tr.update(false, false, false, false, false, t3 + Duration::from_millis(700)));
        let t4 = t3 + Duration::from_millis(800);
        assert!(!tr.update(false, true, true, false, false, t4));
        assert!(!tr.update(false, true, true, false, false, t4 + Duration::from_millis(2000)));
        assert!(!tr.update(false, false, false, false, false, t4 + Duration::from_millis(2100)));
        let t5 = t4 + Duration::from_millis(2200);
        assert!(!tr.update(false, true, false, false, false, t5));
        assert!(!tr.update(false, true, false, false, false, t5 + Duration::from_millis(1299)));
        assert!(tr.update(false, true, false, false, false, t5 + Duration::from_millis(1300)));
    }

    #[test]
    fn nav_repeat_tracker_emits_after_delay_respects_axis_cadence_and_suppresses_on_modifier() {
        let mut tr = NavRepeatTracker::default();
        let t0 = Instant::now();

        // Initial press at t0 does not fire immediately or before INITIAL_DELAY_MS
        tr.note_press(DpadDir::Down, t0);
        assert_eq!(tr.poll(Some(DpadDir::Down), false, t0), None);
        assert_eq!(
            tr.poll(Some(DpadDir::Down), false, t0 + Duration::from_millis(319)),
            None
        );

        // First repeat fires at 320ms
        assert_eq!(
            tr.poll(Some(DpadDir::Down), false, t0 + Duration::from_millis(320)),
            Some(InputAction::Down)
        );
        // Next vertical repeat fires after 75ms (at 395ms), not before
        assert_eq!(
            tr.poll(Some(DpadDir::Down), false, t0 + Duration::from_millis(394)),
            None
        );
        assert_eq!(
            tr.poll(Some(DpadDir::Down), false, t0 + Duration::from_millis(395)),
            Some(InputAction::Down)
        );

        // Modifier held suppresses and resets repeat
        assert_eq!(
            tr.poll(Some(DpadDir::Down), true, t0 + Duration::from_millis(500)),
            None
        );
        assert_eq!(tr.active_dir(), None);

        // Horizontal repeat uses slower 140ms cadence
        let t1 = t0 + Duration::from_millis(600);
        tr.note_press(DpadDir::Right, t1);
        assert_eq!(
            tr.poll(Some(DpadDir::Right), false, t1 + Duration::from_millis(320)),
            Some(InputAction::Right)
        );
        assert_eq!(
            tr.poll(Some(DpadDir::Right), false, t1 + Duration::from_millis(459)),
            None
        );
        assert_eq!(
            tr.poll(Some(DpadDir::Right), false, t1 + Duration::from_millis(460)),
            Some(InputAction::Right)
        );

        // Release resets cleanly
        assert_eq!(
            tr.poll(None, false, t1 + Duration::from_millis(500)),
            None
        );
        assert_eq!(tr.active_dir(), None);
    }

    #[test]
    fn power_and_y_trackers_cancel_cleanly_on_combo() {
        let t0 = Instant::now();
        let mut p = PowerButtonTracker::default();
        p.on_press(t0);
        assert!(p.is_active());
        p.cancel();
        assert!(!p.is_active());
        assert_eq!(p.poll(t0 + Duration::from_millis(1000)), None);
        assert_eq!(p.on_release(t0 + Duration::from_millis(100)), None);

        let mut y = YButtonTracker::default();
        y.on_press(t0);
        assert!(y.is_active());
        assert!(y.hold_progress(t0 + Duration::from_millis(900)) > 0.4);
        y.cancel();
        assert!(!y.is_active());
        assert_eq!(y.hold_progress(t0 + Duration::from_millis(900)), 0.0);
        assert_eq!(y.poll(t0 + Duration::from_millis(1600)), None);
        assert_eq!(y.on_release(t0 + Duration::from_millis(100)), None);
    }
}
