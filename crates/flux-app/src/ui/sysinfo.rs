//! Lightweight system status reader (clock, battery, Wi-Fi).

use std::fs;
use std::time::{Duration, Instant};

pub struct SystemStatus {
    pub time_str: String,
    pub battery_pct: Option<u8>,
    pub charging: bool,
    pub wifi_up: bool,
    last_refresh: Instant,
}

impl SystemStatus {
    pub fn new() -> Self {
        let mut s = Self {
            time_str: String::new(),
            battery_pct: None,
            charging: false,
            wifi_up: false,
            last_refresh: Instant::now() - Duration::from_secs(10),
        };
        s.refresh_if_needed();
        s
    }

    /// Deterministic status cluster for headless `--dump-frame` snapshots.
    pub fn snapshot_mock() -> Self {
        Self {
            time_str: "09:41".to_string(),
            battery_pct: Some(86),
            charging: false,
            wifi_up: true,
            last_refresh: Instant::now(),
        }
    }

    pub fn refresh_if_needed(&mut self) -> bool {
        if self.last_refresh.elapsed() < Duration::from_secs(2) {
            return false;
        }
        self.last_refresh = Instant::now();
        let prev_time = self.time_str.clone();
        let prev_bat = self.battery_pct;
        let prev_wifi = self.wifi_up;

        self.time_str = read_local_hhmm();
        let (pct, chg) = read_battery();
        self.battery_pct = pct;
        self.charging = chg;
        self.wifi_up = read_wifi_up();

        prev_time != self.time_str || prev_bat != self.battery_pct || prev_wifi != self.wifi_up
    }
}

#[cfg(unix)]
fn read_local_hhmm() -> String {
    unsafe {
        let mut now: libc::time_t = 0;
        libc::time(&mut now);
        let mut tm: libc::tm = std::mem::zeroed();
        if !libc::localtime_r(&now, &mut tm).is_null() {
            return format!("{:02}:{:02}", tm.tm_hour, tm.tm_min);
        }
    }
    "--:--".to_string()
}

#[cfg(not(unix))]
fn read_local_hhmm() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    if let Ok(dur) = SystemTime::now().duration_since(UNIX_EPOCH) {
        let secs = dur.as_secs() % 86400;
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        return format!("{:02}:{:02}", h, m);
    }
    "--:--".to_string()
}

fn read_battery() -> (Option<u8>, bool) {
    let Ok(entries) = fs::read_dir("/sys/class/power_supply") else {
        return (None, false);
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let cap_path = dir.join("capacity");
        if let Ok(raw) = fs::read_to_string(&cap_path) {
            if let Ok(pct) = raw.trim().parse::<u8>() {
                let status = fs::read_to_string(dir.join("status")).unwrap_or_default();
                let charging = status.trim().eq_ignore_ascii_case("Charging");
                return (Some(pct.min(100)), charging);
            }
        }
    }
    (None, false)
}

fn read_wifi_up() -> bool {
    for iface in ["wlan0", "wlan1", "wlp1s0"] {
        let state = format!("/sys/class/net/{iface}/operstate");
        if let Ok(raw) = fs::read_to_string(&state) {
            if raw.trim() == "up" {
                return true;
            }
        }
        let carrier = format!("/sys/class/net/{iface}/carrier");
        if let Ok(raw) = fs::read_to_string(&carrier) {
            if raw.trim() == "1" {
                return true;
            }
        }
    }
    false
}
