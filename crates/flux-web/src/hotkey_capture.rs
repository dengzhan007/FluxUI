//! Real-device Linux `/dev/input/event*` button capture for the Web Hotkey Studio.
//!
//! Uses Pocket AIS verified `EV_KEY` / `EV_ABS` codes (matching `flux-app/src/sdl2/evdev.rs`)
//! via `libc` with zero extra crate dependencies, and degrades gracefully when no input
//! devices are accessible (e.g., desktop/CI).

use flux_mod::HotkeyButton;
use serde::Serialize;
use std::time::Duration;

pub const DEFAULT_CAPTURE_TIMEOUT_MS: u64 = 5_000;
pub const MIN_CAPTURE_TIMEOUT_MS: u64 = 500;
pub const MAX_CAPTURE_TIMEOUT_MS: u64 = 10_000;

// Verified Pocket AIS Linux evdev codes (see crates/flux-app/src/sdl2/evdev.rs).
pub const EV_KEY: u16 = 0x01;
pub const EV_ABS: u16 = 0x03;

pub const KEY_UP: u16 = 103;
pub const KEY_LEFT: u16 = 105;
pub const KEY_RIGHT: u16 = 106;
pub const KEY_DOWN: u16 = 108;
pub const KEY_BACK: u16 = 158;

pub const BTN_SOUTH: u16 = 0x130; // B
pub const BTN_EAST: u16 = 0x131; // A
pub const BTN_NORTH: u16 = 0x133; // X
pub const BTN_WEST: u16 = 0x134; // Y
pub const BTN_TL: u16 = 0x136; // L1
pub const BTN_TR: u16 = 0x137; // R1
pub const BTN_TL2: u16 = 0x138; // L2
pub const BTN_TR2: u16 = 0x139; // R2
pub const BTN_SELECT: u16 = 0x13a;
pub const BTN_START: u16 = 0x13b;
pub const BTN_MODE: u16 = 0x13c; // HOME
pub const BTN_THUMBL: u16 = 0x13d; // L3
pub const BTN_THUMBR: u16 = 0x13e; // R3
pub const BTN_DPAD_UP: u16 = 0x220;
pub const BTN_DPAD_DOWN: u16 = 0x221;
pub const BTN_DPAD_LEFT: u16 = 0x222;
pub const BTN_DPAD_RIGHT: u16 = 0x223;
pub const BTN_TRIGGER_HAPPY1: u16 = 0x2c0; // Pocket AIS FN/BACK

pub const ABS_Z: u16 = 0x02; // Hall L2
pub const ABS_RZ: u16 = 0x05; // Hall R2
pub const ABS_HAT0X: u16 = 0x10;
pub const ABS_HAT0Y: u16 = 0x11;

/// JSON payload returned by `POST /api/prefs/hotkeys/capture`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaptureOutcome {
    pub ok: bool,
    /// `"captured"`, `"timeout"`, or `"unavailable"`.
    pub status: &'static str,
    pub button: Option<HotkeyButton>,
    pub modifier: Option<HotkeyButton>,
    /// `"modifier_combo"` when a configured modifier was held while pressing `button`,
    /// or `"short_press"` for a single button press.
    pub suggested_kind: Option<&'static str>,
    pub devices_scanned: usize,
    pub elapsed_ms: u64,
    pub message: String,
}

impl CaptureOutcome {
    pub fn captured(
        button: HotkeyButton,
        modifier: Option<HotkeyButton>,
        devices_scanned: usize,
        elapsed_ms: u64,
    ) -> Self {
        let suggested_kind = if modifier.is_some() {
            "modifier_combo"
        } else {
            "short_press"
        };
        let message = match modifier {
            Some(m) => format!(
                "已录入组合键：{} + {}",
                m.label(),
                button.label()
            ),
            None => format!("已录入按键：{}", button.label()),
        };
        Self {
            ok: true,
            status: "captured",
            button: Some(button),
            modifier,
            suggested_kind: Some(suggested_kind),
            devices_scanned,
            elapsed_ms,
            message,
        }
    }

    pub fn timeout(devices_scanned: usize, elapsed_ms: u64) -> Self {
        Self {
            ok: false,
            status: "timeout",
            button: None,
            modifier: None,
            suggested_kind: None,
            devices_scanned,
            elapsed_ms,
            message: "等待超时：未检测到掌机按键输入".to_string(),
        }
    }

    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            ok: false,
            status: "unavailable",
            button: None,
            modifier: None,
            suggested_kind: None,
            devices_scanned: 0,
            elapsed_ms: 0,
            message: reason.into(),
        }
    }
}

/// Map a Linux `EV_KEY` code to a canonical Pocket AIS `HotkeyButton`.
pub fn map_evdev_key_code(code: u16) -> Option<HotkeyButton> {
    match code {
        BTN_EAST => Some(HotkeyButton::A),
        BTN_SOUTH => Some(HotkeyButton::B),
        BTN_NORTH => Some(HotkeyButton::X),
        BTN_WEST => Some(HotkeyButton::Y),
        BTN_TL => Some(HotkeyButton::L1),
        BTN_TR => Some(HotkeyButton::R1),
        BTN_TL2 => Some(HotkeyButton::L2),
        BTN_TR2 => Some(HotkeyButton::R2),
        BTN_THUMBL => Some(HotkeyButton::L3),
        BTN_THUMBR => Some(HotkeyButton::R3),
        BTN_SELECT => Some(HotkeyButton::Select),
        BTN_START => Some(HotkeyButton::Start),
        BTN_MODE => Some(HotkeyButton::Home),
        BTN_TRIGGER_HAPPY1 | KEY_BACK => Some(HotkeyButton::Back),
        BTN_DPAD_UP | KEY_UP => Some(HotkeyButton::Up),
        BTN_DPAD_DOWN | KEY_DOWN => Some(HotkeyButton::Down),
        BTN_DPAD_LEFT | KEY_LEFT => Some(HotkeyButton::Left),
        BTN_DPAD_RIGHT | KEY_RIGHT => Some(HotkeyButton::Right),
        _ => None,
    }
}

/// Map an `ABS_HAT0X` / `ABS_HAT0Y` non-zero value to a D-pad `HotkeyButton`.
pub fn map_evdev_hat_event(code: u16, value: i32) -> Option<HotkeyButton> {
    match (code, value.signum()) {
        (ABS_HAT0X, -1) => Some(HotkeyButton::Left),
        (ABS_HAT0X, 1) => Some(HotkeyButton::Right),
        (ABS_HAT0Y, -1) => Some(HotkeyButton::Up),
        (ABS_HAT0Y, 1) => Some(HotkeyButton::Down),
        _ => None,
    }
}

/// Pure capture state machine supporting both single-key presses (including tapping a
/// modifier key alone) and `modifier + key` combos.
#[derive(Debug, Clone)]
pub struct CaptureState {
    modifiers: Vec<HotkeyButton>,
    held_modifier: Option<HotkeyButton>,
}

impl CaptureState {
    pub fn new(modifiers: &[HotkeyButton]) -> Self {
        Self {
            modifiers: modifiers.to_vec(),
            held_modifier: None,
        }
    }

    /// Feed a button press (`pressed == true`) or release (`pressed == false`).
    /// Returns `Some((button, optional_modifier))` once an input gesture is resolved.
    pub fn on_button_event(
        &mut self,
        btn: HotkeyButton,
        pressed: bool,
    ) -> Option<(HotkeyButton, Option<HotkeyButton>)> {
        if pressed {
            if let Some(m) = self.held_modifier {
                if btn != m {
                    self.held_modifier = None;
                    return Some((btn, Some(m)));
                }
                return None;
            }
            if self.modifiers.contains(&btn) {
                self.held_modifier = Some(btn);
                return None;
            }
            return Some((btn, None));
        } else if self.held_modifier == Some(btn) {
            self.held_modifier = None;
            return Some((btn, None));
        }
        None
    }
}

/// Clamp a requested timeout in milliseconds into `[500, 10000]`.
pub fn clamp_timeout(timeout_ms: Option<u64>) -> Duration {
    let ms = timeout_ms
        .unwrap_or(DEFAULT_CAPTURE_TIMEOUT_MS)
        .clamp(MIN_CAPTURE_TIMEOUT_MS, MAX_CAPTURE_TIMEOUT_MS);
    Duration::from_millis(ms)
}

/// Listen on Pocket AIS `/dev/input/event*` devices until a button (or modifier combo)
/// is pressed, or until `timeout` expires.
#[cfg(target_os = "linux")]
pub fn capture_handheld_button(modifiers: &[HotkeyButton], timeout: Duration) -> CaptureOutcome {
    use libc::{c_int, c_long, c_void};
    use std::ffi::CString;
    use std::time::Instant;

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

    struct CaptureDevice {
        fd: c_int,
        abs_z: Option<InputAbsInfo>,
        abs_rz: Option<InputAbsInfo>,
        l2_active: bool,
        r2_active: bool,
        hat_x: Option<HotkeyButton>,
        hat_y: Option<HotkeyButton>,
    }

    impl Drop for CaptureDevice {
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

    let Ok(entries) = std::fs::read_dir("/dev/input") else {
        return CaptureOutcome::unavailable("当前环境未检测到 /dev/input 设备，仅掌机真机支持按键录入");
    };

    let mut devices = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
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
        let mut absbits = [0u8; 16];
        let has_keys =
            unsafe { libc::ioctl(fd, EVIOCGBIT_KEY_96 as _, keybits.as_mut_ptr()) >= 0 };
        let has_abs =
            unsafe { libc::ioctl(fd, EVIOCGBIT_ABS_16 as _, absbits.as_mut_ptr()) >= 0 };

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
                BTN_THUMBL,
                BTN_THUMBR,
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
            ]
            .iter()
            .any(|&k| bit_is_set(&keybits, k as usize));

        let interested_abs = has_abs
            && [ABS_Z, ABS_RZ, ABS_HAT0X, ABS_HAT0Y]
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
            if rc == 0 { Some(info) } else { None }
        };

        let abs_z = get_abs(ABS_Z);
        let abs_rz = get_abs(ABS_RZ);
        let l2_active = abs_z.is_some_and(|info| trigger_pct(info.value, info) >= 55);
        let r2_active = abs_rz.is_some_and(|info| trigger_pct(info.value, info) >= 55);

        devices.push(CaptureDevice {
            fd,
            abs_z,
            abs_rz,
            l2_active,
            r2_active,
            hat_x: None,
            hat_y: None,
        });
    }

    if devices.is_empty() {
        return CaptureOutcome::unavailable("未检测到可用的掌机手柄输入设备（请在掌机端运行或手动点选按键）");
    }

    let sz = std::mem::size_of::<LinuxInputEvent>();
    let mut ev = LinuxInputEvent {
        tv_sec: 0,
        tv_usec: 0,
        ev_type: 0,
        code: 0,
        value: 0,
    };

    // Drain any stale queued events before starting the capture window.
    for dev in &devices {
        loop {
            let n = unsafe { libc::read(dev.fd, &mut ev as *mut _ as *mut c_void, sz) };
            if n != sz as isize {
                break;
            }
        }
    }

    let devices_scanned = devices.len();
    let started = Instant::now();
    let mut state = CaptureState::new(modifiers);

    while started.elapsed() < timeout {
        let remaining_ms = timeout
            .saturating_sub(started.elapsed())
            .as_millis()
            .clamp(1, 30) as c_int;

        let mut pollfds: Vec<libc::pollfd> = devices
            .iter()
            .map(|d| libc::pollfd {
                fd: d.fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();

        let rc = unsafe {
            libc::poll(
                pollfds.as_mut_ptr(),
                pollfds.len() as libc::nfds_t,
                remaining_ms,
            )
        };
        if rc <= 0 {
            continue;
        }

        for (idx, pfd) in pollfds.iter().enumerate() {
            if (pfd.revents & libc::POLLIN) == 0 {
                continue;
            }
            let dev = &mut devices[idx];
            loop {
                let n = unsafe { libc::read(dev.fd, &mut ev as *mut _ as *mut c_void, sz) };
                if n != sz as isize {
                    break;
                }
                match ev.ev_type {
                    EV_KEY if ev.value == 0 || ev.value == 1 => {
                        if let Some(btn) = map_evdev_key_code(ev.code) {
                            if let Some((captured, modifier)) =
                                state.on_button_event(btn, ev.value == 1)
                            {
                                return CaptureOutcome::captured(
                                    captured,
                                    modifier,
                                    devices_scanned,
                                    started.elapsed().as_millis() as u64,
                                );
                            }
                        }
                    }
                    EV_ABS => match ev.code {
                        ABS_HAT0X => {
                            let next = map_evdev_hat_event(ev.code, ev.value);
                            if next != dev.hat_x {
                                if let Some(prev) = dev.hat_x.take() {
                                    if let Some((captured, modifier)) =
                                        state.on_button_event(prev, false)
                                    {
                                        return CaptureOutcome::captured(
                                            captured,
                                            modifier,
                                            devices_scanned,
                                            started.elapsed().as_millis() as u64,
                                        );
                                    }
                                }
                                dev.hat_x = next;
                                if let Some(btn) = next {
                                    if let Some((captured, modifier)) =
                                        state.on_button_event(btn, true)
                                    {
                                        return CaptureOutcome::captured(
                                            captured,
                                            modifier,
                                            devices_scanned,
                                            started.elapsed().as_millis() as u64,
                                        );
                                    }
                                }
                            }
                        }
                        ABS_HAT0Y => {
                            let next = map_evdev_hat_event(ev.code, ev.value);
                            if next != dev.hat_y {
                                if let Some(prev) = dev.hat_y.take() {
                                    if let Some((captured, modifier)) =
                                        state.on_button_event(prev, false)
                                    {
                                        return CaptureOutcome::captured(
                                            captured,
                                            modifier,
                                            devices_scanned,
                                            started.elapsed().as_millis() as u64,
                                        );
                                    }
                                }
                                dev.hat_y = next;
                                if let Some(btn) = next {
                                    if let Some((captured, modifier)) =
                                        state.on_button_event(btn, true)
                                    {
                                        return CaptureOutcome::captured(
                                            captured,
                                            modifier,
                                            devices_scanned,
                                            started.elapsed().as_millis() as u64,
                                        );
                                    }
                                }
                            }
                        }
                        ABS_Z => {
                            if let Some(info) = dev.abs_z {
                                let pct = trigger_pct(ev.value, info);
                                let next = if dev.l2_active { pct >= 35 } else { pct >= 55 };
                                if next != dev.l2_active {
                                    dev.l2_active = next;
                                    if let Some((captured, modifier)) =
                                        state.on_button_event(HotkeyButton::L2, next)
                                    {
                                        return CaptureOutcome::captured(
                                            captured,
                                            modifier,
                                            devices_scanned,
                                            started.elapsed().as_millis() as u64,
                                        );
                                    }
                                }
                            }
                        }
                        ABS_RZ => {
                            if let Some(info) = dev.abs_rz {
                                let pct = trigger_pct(ev.value, info);
                                let next = if dev.r2_active { pct >= 35 } else { pct >= 55 };
                                if next != dev.r2_active {
                                    dev.r2_active = next;
                                    if let Some((captured, modifier)) =
                                        state.on_button_event(HotkeyButton::R2, next)
                                    {
                                        return CaptureOutcome::captured(
                                            captured,
                                            modifier,
                                            devices_scanned,
                                            started.elapsed().as_millis() as u64,
                                        );
                                    }
                                }
                            }
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
        }
    }

    CaptureOutcome::timeout(devices_scanned, started.elapsed().as_millis() as u64)
}

#[cfg(not(target_os = "linux"))]
pub fn capture_handheld_button(_modifiers: &[HotkeyButton], _timeout: Duration) -> CaptureOutcome {
    CaptureOutcome::unavailable("当前平台不支持 Linux evdev 按键录入，请点击手柄示意图或按键列表选择")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_all_pocket_ais_evdev_key_codes() {
        assert_eq!(map_evdev_key_code(BTN_EAST), Some(HotkeyButton::A));
        assert_eq!(map_evdev_key_code(BTN_SOUTH), Some(HotkeyButton::B));
        assert_eq!(map_evdev_key_code(BTN_NORTH), Some(HotkeyButton::X));
        assert_eq!(map_evdev_key_code(BTN_WEST), Some(HotkeyButton::Y));
        assert_eq!(map_evdev_key_code(BTN_TL), Some(HotkeyButton::L1));
        assert_eq!(map_evdev_key_code(BTN_TR), Some(HotkeyButton::R1));
        assert_eq!(map_evdev_key_code(BTN_TL2), Some(HotkeyButton::L2));
        assert_eq!(map_evdev_key_code(BTN_TR2), Some(HotkeyButton::R2));
        assert_eq!(map_evdev_key_code(BTN_THUMBL), Some(HotkeyButton::L3));
        assert_eq!(map_evdev_key_code(BTN_THUMBR), Some(HotkeyButton::R3));
        assert_eq!(map_evdev_key_code(BTN_SELECT), Some(HotkeyButton::Select));
        assert_eq!(map_evdev_key_code(BTN_START), Some(HotkeyButton::Start));
        assert_eq!(map_evdev_key_code(BTN_MODE), Some(HotkeyButton::Home));
        assert_eq!(map_evdev_key_code(BTN_TRIGGER_HAPPY1), Some(HotkeyButton::Back));
        assert_eq!(map_evdev_key_code(KEY_BACK), Some(HotkeyButton::Back));
        assert_eq!(map_evdev_key_code(BTN_DPAD_UP), Some(HotkeyButton::Up));
        assert_eq!(map_evdev_key_code(KEY_DOWN), Some(HotkeyButton::Down));
        assert_eq!(map_evdev_key_code(BTN_DPAD_LEFT), Some(HotkeyButton::Left));
        assert_eq!(map_evdev_key_code(KEY_RIGHT), Some(HotkeyButton::Right));
        assert_eq!(map_evdev_key_code(999), None);
    }

    #[test]
    fn maps_dpad_hat_events() {
        assert_eq!(map_evdev_hat_event(ABS_HAT0X, -1), Some(HotkeyButton::Left));
        assert_eq!(map_evdev_hat_event(ABS_HAT0X, 1), Some(HotkeyButton::Right));
        assert_eq!(map_evdev_hat_event(ABS_HAT0X, 0), None);
        assert_eq!(map_evdev_hat_event(ABS_HAT0Y, -1), Some(HotkeyButton::Up));
        assert_eq!(map_evdev_hat_event(ABS_HAT0Y, 1), Some(HotkeyButton::Down));
        assert_eq!(map_evdev_hat_event(ABS_HAT0Y, 0), None);
    }

    #[test]
    fn capture_state_handles_single_press_modifier_tap_and_combo() {
        let mods = [HotkeyButton::Home, HotkeyButton::Select];

        // 1. Direct non-modifier press captures immediately.
        let mut s = CaptureState::new(&mods);
        assert_eq!(
            s.on_button_event(HotkeyButton::R2, true),
            Some((HotkeyButton::R2, None))
        );

        // 2. Modifier press defers; releasing without another key captures modifier itself.
        let mut s = CaptureState::new(&mods);
        assert_eq!(s.on_button_event(HotkeyButton::Home, true), None);
        assert_eq!(
            s.on_button_event(HotkeyButton::Home, false),
            Some((HotkeyButton::Home, None))
        );

        // 3. Modifier held + second button captures modifier_combo immediately.
        let mut s = CaptureState::new(&mods);
        assert_eq!(s.on_button_event(HotkeyButton::Select, true), None);
        assert_eq!(
            s.on_button_event(HotkeyButton::Down, true),
            Some((HotkeyButton::Down, Some(HotkeyButton::Select)))
        );
    }

    #[test]
    fn clamp_timeout_bounds_values() {
        assert_eq!(clamp_timeout(None), Duration::from_millis(DEFAULT_CAPTURE_TIMEOUT_MS));
        assert_eq!(clamp_timeout(Some(100)), Duration::from_millis(MIN_CAPTURE_TIMEOUT_MS));
        assert_eq!(clamp_timeout(Some(60_000)), Duration::from_millis(MAX_CAPTURE_TIMEOUT_MS));
        assert_eq!(clamp_timeout(Some(3_000)), Duration::from_millis(3_000));
    }
}
