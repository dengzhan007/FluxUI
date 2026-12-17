//! Linux `/dev/input/event*` direct evdev reader for Pocket AIS.
//! Preserves 64-bit Linux `ioctl` constants, `EVIOCGABS` dynamic stick calibration,
//! and verified Pocket AIS D-pad / dual-stick / face-button / FN mappings.

use super::InputAction;

#[cfg(target_os = "linux")]
mod linux_impl {
    use super::InputAction;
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
    const KEY_BACK: u16 = 158;

    const BTN_SOUTH: u16 = 0x130; // B
    const BTN_EAST: u16 = 0x131;  // A
    const BTN_NORTH: u16 = 0x133; // X
    const BTN_WEST: u16 = 0x134;  // Y
    const BTN_TL: u16 = 0x136;    // L1
    const BTN_TR: u16 = 0x137;    // R1
    const BTN_SELECT: u16 = 0x13a;
    const BTN_START: u16 = 0x13b;
    const BTN_MODE: u16 = 0x13c;  // HOME
    const BTN_DPAD_UP: u16 = 0x220;
    const BTN_DPAD_DOWN: u16 = 0x221;
    const BTN_DPAD_LEFT: u16 = 0x222;
    const BTN_DPAD_RIGHT: u16 = 0x223;
    const BTN_TRIGGER_HAPPY1: u16 = 0x2c0; // Pocket AIS FN/BACK

    const ABS_X: u16 = 0x00;
    const ABS_Y: u16 = 0x01;
    const ABS_RX: u16 = 0x03;
    const ABS_RY: u16 = 0x04;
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

    pub struct EvdevDevice {
        fd: c_int,
        abs_lx: Option<InputAbsInfo>,
        abs_ly: Option<InputAbsInfo>,
        abs_rx: Option<InputAbsInfo>,
        abs_ry: Option<InputAbsInfo>,
        lx_dir: i8,
        ly_dir: i8,
        rx_dir: i8,
        ry_dir: i8,
        hat_x: i8,
        hat_y: i8,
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
                        BTN_SELECT,
                        BTN_START,
                        BTN_MODE,
                        BTN_DPAD_UP,
                        BTN_DPAD_DOWN,
                        BTN_DPAD_LEFT,
                        BTN_DPAD_RIGHT,
                        BTN_TRIGGER_HAPPY1,
                        KEY_UP,
                        KEY_DOWN,
                        KEY_LEFT,
                        KEY_RIGHT,
                        KEY_VOLUMEDOWN,
                        KEY_VOLUMEUP,
                    ]
                    .iter()
                    .any(|&k| bit_is_set(&keybits, k as usize));

                let interested_abs = has_abs
                    && [ABS_X, ABS_Y, ABS_RX, ABS_RY, ABS_HAT0X, ABS_HAT0Y]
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
                    lx_dir: 0,
                    ly_dir: 0,
                    rx_dir: 0,
                    ry_dir: 0,
                    hat_x: 0,
                    hat_y: 0,
                });
            }
            devs
        }

        pub fn poll(&mut self, out: &mut Vec<InputAction>) {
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
                    EV_KEY if ev.value == 1 || ev.value == 2 => match ev.code {
                        KEY_UP | BTN_DPAD_UP => out.push(InputAction::Up),
                        KEY_DOWN | BTN_DPAD_DOWN => out.push(InputAction::Down),
                        KEY_LEFT | BTN_DPAD_LEFT => out.push(InputAction::Left),
                        KEY_RIGHT | BTN_DPAD_RIGHT => out.push(InputAction::Right),
                        BTN_EAST if ev.value == 1 => out.push(InputAction::Confirm),
                        BTN_SOUTH | BTN_TRIGGER_HAPPY1 | KEY_BACK if ev.value == 1 => {
                            out.push(InputAction::Back)
                        }
                        BTN_NORTH if ev.value == 1 => out.push(InputAction::ToggleTheme),
                        BTN_WEST | BTN_SELECT if ev.value == 1 => {
                            out.push(InputAction::PlatformMenu)
                        }
                        BTN_TL if ev.value == 1 => out.push(InputAction::PrevCat),
                        BTN_TR if ev.value == 1 => out.push(InputAction::NextCat),
                        BTN_START if ev.value == 1 => out.push(InputAction::Exit),
                        KEY_VOLUMEDOWN => out.push(InputAction::VolumeDown),
                        KEY_VOLUMEUP => out.push(InputAction::VolumeUp),
                        _ => {}
                    },
                    EV_ABS => match ev.code {
                        ABS_HAT0X => {
                            let dir = ev.value.signum() as i8;
                            if dir != 0 && dir != self.hat_x {
                                out.push(if dir < 0 {
                                    InputAction::Left
                                } else {
                                    InputAction::Right
                                });
                            }
                            self.hat_x = dir;
                        }
                        ABS_HAT0Y => {
                            let dir = ev.value.signum() as i8;
                            if dir != 0 && dir != self.hat_y {
                                out.push(if dir < 0 {
                                    InputAction::Up
                                } else {
                                    InputAction::Down
                                });
                            }
                            self.hat_y = dir;
                        }
                        ABS_X => {
                            if let Some(info) = self.abs_lx {
                                let dir = axis_dir(ev.value, info);
                                if dir != 0 && dir != self.lx_dir {
                                    out.push(if dir < 0 {
                                        InputAction::Left
                                    } else {
                                        InputAction::Right
                                    });
                                }
                                self.lx_dir = dir;
                            }
                        }
                        ABS_Y => {
                            if let Some(info) = self.abs_ly {
                                let dir = axis_dir(ev.value, info);
                                if dir != 0 && dir != self.ly_dir {
                                    out.push(if dir < 0 {
                                        InputAction::Up
                                    } else {
                                        InputAction::Down
                                    });
                                }
                                self.ly_dir = dir;
                            }
                        }
                        ABS_RX => {
                            if let Some(info) = self.abs_rx {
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
                        _ => {}
                    },
                    _ => {}
                }
            }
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
}

/// Background volume-key listener (`/dev/input/event*` `adc-keys`) active while an external
/// emulator owns the display and joystick, so hardware Vol+/Vol- keep working in-game.
pub struct InGameVolumeWatcher {
    #[cfg(target_os = "linux")]
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    volume: std::sync::Arc<std::sync::atomic::AtomicU8>,
    #[cfg(target_os = "linux")]
    handle: Option<std::thread::JoinHandle<()>>,
}

impl InGameVolumeWatcher {
    #[cfg(target_os = "linux")]
    pub fn start(initial_ui_vol: u8) -> Self {
        use std::ffi::CString;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
        use std::time::Duration;

        const EV_KEY: u16 = 0x01;
        const KEY_VOLUMEDOWN: u16 = 114;
        const KEY_VOLUMEUP: u16 = 115;
        const BTN_SOUTH: u16 = 0x130;
        const EVIOCGBIT_KEY_96: libc::c_ulong = 0x8060_4521;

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
        let stop_bg = Arc::clone(&stop);
        let vol_bg = Arc::clone(&volume);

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
                    if has_vol && !is_gamepad {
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

            while !stop_bg.load(Ordering::Relaxed) {
                for &fd in &fds {
                    loop {
                        let n = unsafe { libc::read(fd, &mut ev as *mut _ as *mut libc::c_void, sz) };
                        if n != sz as isize {
                            break;
                        }
                        if ev.ev_type == EV_KEY && (ev.value == 1 || ev.value == 2) {
                            let delta: i16 = match ev.code {
                                KEY_VOLUMEUP => 5,
                                KEY_VOLUMEDOWN => -5,
                                _ => 0,
                            };
                            if delta != 0 {
                                let cur = vol_bg.load(Ordering::Relaxed) as i16;
                                let next = (cur + delta).clamp(0, 100) as u8;
                                vol_bg.store(next, Ordering::Relaxed);
                                crate::ui::sysinfo::apply_rk817_volume_async(next);
                            }
                        }
                    }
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
            handle: Some(handle),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn start(initial_ui_vol: u8) -> Self {
        Self {
            volume: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(initial_ui_vol.min(100))),
        }
    }

    pub fn stop(mut self) -> u8 {
        #[cfg(target_os = "linux")]
        {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
        self.volume.load(std::sync::atomic::Ordering::Relaxed)
    }
}
