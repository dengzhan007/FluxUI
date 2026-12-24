//! Lightweight system status reader (clock, battery, Wi-Fi, live LAN IP).

use std::fs;
use std::net::{IpAddr, UdpSocket};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

pub const RK817_AUDIO_BIN: &str = "/usr/sbin/baseos-rk817-audio";
pub const BASEOS_REBOOT_BIN: &str = "/usr/sbin/baseos-reboot";
pub const BASEOS_POWEROFF_BIN: &str = "/usr/sbin/baseos-poweroff";
pub const BASEOS_USB_NEXT_BOOT_FLAG: &str = "/data/usb-storage-next-boot";

pub struct SystemStatus {
    pub time_str: String,
    pub battery_pct: Option<u8>,
    pub charging: bool,
    pub wifi_up: bool,
    pub lan_ip: Option<String>,
    last_refresh: Instant,
}

impl SystemStatus {
    pub fn new() -> Self {
        let mut s = Self {
            time_str: String::new(),
            battery_pct: None,
            charging: false,
            wifi_up: false,
            lan_ip: None,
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
            lan_ip: Some("192.168.1.88".to_string()),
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
        let prev_lan_ip = self.lan_ip.clone();

        self.time_str = read_local_hhmm();
        let (pct, chg) = read_battery();
        self.battery_pct = pct;
        self.charging = chg;
        self.wifi_up = read_wifi_up();
        self.lan_ip = read_live_lan_ip(self.wifi_up);

        prev_time != self.time_str
            || prev_bat != self.battery_pct
            || prev_wifi != self.wifi_up
            || prev_lan_ip != self.lan_ip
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

fn is_net_iface_up(iface: &str) -> bool {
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
    false
}

fn read_wifi_up() -> bool {
    for iface in ["wlan0", "wlan1", "wlp1s0"] {
        if is_net_iface_up(iface) {
            return true;
        }
    }
    false
}

fn has_active_wired_or_usb_net() -> bool {
    let Ok(entries) = fs::read_dir("/sys/class/net") else {
        return false;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name == "lo" || name.starts_with("wlan") || name.starts_with("wlp") {
            continue;
        }
        if (name.starts_with("eth")
            || name.starts_with("usb")
            || name.starts_with("enp")
            || name.starts_with("enx")
            || name.starts_with("rndis"))
            && is_net_iface_up(&name)
        {
            return true;
        }
    }
    false
}

/// Returns true only for routable IPv4 LAN addresses (rejects loopback, unspecified, and link-local).
pub fn is_usable_lan_ip(raw: &str) -> bool {
    let Ok(addr) = raw.trim().parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    !addr.is_loopback() && !addr.is_unspecified() && !addr.is_link_local()
}

fn read_live_lan_ip(wifi_up: bool) -> Option<String> {
    if !wifi_up && !has_active_wired_or_usb_net() {
        return None;
    }
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    if sock.connect("192.168.1.1:80").is_ok() || sock.connect("8.8.8.8:80").is_ok() {
        if let Ok(addr) = sock.local_addr() {
            if let IpAddr::V4(v4) = addr.ip() {
                let ip = v4.to_string();
                if is_usable_lan_ip(&ip) {
                    return Some(ip);
                }
            }
        }
    }
    None
}

/// Map perceptual UI volume (0..=100%) to RK817 linear DAC percentage (0..=100%).
/// Gentle curve tuned on Pocket AIS speaker:
/// UI 5% -> raw 21% (quiet), UI 20% -> raw 38%, UI 35% -> raw 52%, UI 50% -> raw 64%, UI 100% -> 100%.
pub fn ui_vol_to_rk817_raw(ui_pct: u8) -> u8 {
    let p = ui_pct.min(100);
    if p == 0 {
        return 0;
    }
    let norm = p as f32 / 100.0;
    (12.0 + 88.0 * norm.powf(0.75)).round().clamp(1.0, 100.0) as u8
}

/// Inverse of `ui_vol_to_rk817_raw` for converting persisted RK817 DAC percentage back to UI %.
pub fn rk817_raw_to_ui_vol(raw_pct: u8) -> u8 {
    let r = raw_pct.min(100);
    if r == 0 {
        return 0;
    }
    if r <= 12 {
        return 1;
    }
    if r >= 100 {
        return 100;
    }
    let norm = (r as f32 - 12.0) / 88.0;
    (norm.powf(1.0 / 0.75) * 100.0).round().clamp(1.0, 100.0) as u8
}

/// Read current RK817 DAC volume and convert to perceptual UI volume percentage (0..=100%).
pub fn read_rk817_volume() -> Option<u8> {
    if !Path::new(RK817_AUDIO_BIN).exists() {
        return None;
    }
    let out = Command::new(RK817_AUDIO_BIN).arg("vol").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim()
        .trim_end_matches('%')
        .parse::<u8>()
        .ok()
        .map(rk817_raw_to_ui_vol)
}

/// Non-blocking call to `/usr/sbin/baseos-rk817-audio vol <raw_pct>` using perceptual curve.
pub fn apply_rk817_volume_async(ui_pct: u8) {
    if !Path::new(RK817_AUDIO_BIN).exists() {
        return;
    }
    let raw = ui_vol_to_rk817_raw(ui_pct);
    let arg = raw.to_string();
    std::thread::spawn(move || {
        let _ = Command::new(RK817_AUDIO_BIN).args(["vol", &arg]).status();
    });
}

/// Execute BaseOS poweroff/reboot helper, falling back to standard binary name.
pub fn exec_power_command(primary: &str, fallback: &str) -> Result<(), String> {
    let bin = if Path::new(primary).exists() {
        primary
    } else {
        fallback
    };
    let status = Command::new(bin)
        .status()
        .map_err(|e| format!("failed to run {bin}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{bin} exited with {:?}", status.code()))
    }
}

/// Write the one-shot USB Mass Storage next-boot trigger file checked by `baseos-init`.
pub fn write_usb_storage_next_boot_flag(flag_path: &Path) -> Result<(), String> {
    if let Some(parent) = flag_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
    }
    fs::write(flag_path, b"1\n")
        .map_err(|e| format!("failed to write {}: {e}", flag_path.display()))
}

/// Request `baseos-init` to enter USB Mass Storage (UMS) mode on the next boot.
/// Remounts `/data` read-write and retries once if `/data` is currently read-only.
pub fn request_usb_storage_next_boot() -> Result<(), String> {
    let flag_path = Path::new(BASEOS_USB_NEXT_BOOT_FLAG);
    if let Err(first_err) = write_usb_storage_next_boot_flag(flag_path) {
        let _ = Command::new("mount")
            .args(["-o", "remount,rw", "/data"])
            .status();
        write_usb_storage_next_boot_flag(flag_path)
            .map_err(|retry_err| format!("{first_err}; retry after remount: {retry_err}"))?;
    }
    #[cfg(unix)]
    unsafe {
        libc::sync();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rk817_perceptual_volume_curve_is_monotonic_and_audible_at_20_pct() {
        assert_eq!(ui_vol_to_rk817_raw(0), 0);
        assert_eq!(rk817_raw_to_ui_vol(0), 0);
        assert_eq!(ui_vol_to_rk817_raw(100), 100);
        assert_eq!(rk817_raw_to_ui_vol(100), 100);
        let raw_5 = ui_vol_to_rk817_raw(5);
        let raw_20 = ui_vol_to_rk817_raw(20);
        let raw_50 = ui_vol_to_rk817_raw(50);
        assert!((18..=25).contains(&raw_5), "raw_5={raw_5}");
        assert!((35..=42).contains(&raw_20), "raw_20={raw_20}");
        assert!((60..=68).contains(&raw_50), "raw_50={raw_50}");
        let mut prev = 0u8;
        for p in 1..=100 {
            let cur = ui_vol_to_rk817_raw(p);
            assert!(cur >= prev);
            prev = cur;
        }
    }

    #[test]
    fn usable_lan_ip_rejects_loopback_unspecified_and_link_local() {
        assert!(!is_usable_lan_ip("127.0.0.1"));
        assert!(!is_usable_lan_ip("0.0.0.0"));
        assert!(!is_usable_lan_ip("169.254.12.34"));
        assert!(!is_usable_lan_ip("not-an-ip"));
        assert!(is_usable_lan_ip("192.168.1.42"));
        assert!(is_usable_lan_ip("10.0.0.8"));
        assert!(is_usable_lan_ip("172.16.5.9"));
    }

    #[test]
    fn write_usb_storage_next_boot_flag_creates_flag_file() {
        let dir = std::env::temp_dir().join(format!(
            "fluxui-ums-flag-test-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let flag = dir.join("nested").join("usb-storage-next-boot");
        write_usb_storage_next_boot_flag(&flag).expect("should write next-boot flag");
        assert_eq!(fs::read_to_string(&flag).unwrap(), "1\n");
        let _ = fs::remove_dir_all(&dir);
    }
}
