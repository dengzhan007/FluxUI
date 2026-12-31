//! Lightweight system status reader (clock, battery, Wi-Fi, live LAN IP).

use std::fs;
use std::net::{IpAddr, UdpSocket};
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub const RK817_AUDIO_BIN: &str = "/usr/sbin/baseos-rk817-audio";
pub const BASEOS_REBOOT_BIN: &str = "/usr/sbin/baseos-reboot";
pub const BASEOS_POWEROFF_BIN: &str = "/usr/sbin/baseos-poweroff";
pub const BASEOS_USB_NEXT_BOOT_FLAG: &str = "/data/usb-storage-next-boot";

/// Three-state Wi-Fi status for the status bar:
/// - `Off`: radio disabled, rfkill-blocked, or no `wlan*` interface brought up (`IFF_UP` == 0).
/// - `Disconnected`: Wi-Fi radio is enabled and interface is up, but not connected to an AP.
/// - `Connected`: Wi-Fi radio is enabled and link is up (`operstate == "up"` or `carrier == "1"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiStatus {
    Off,
    Disconnected,
    Connected,
}

pub struct SystemStatus {
    pub time_str: String,
    pub battery_pct: Option<u8>,
    pub charging: bool,
    pub wifi_enabled: bool,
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
            wifi_enabled: false,
            wifi_up: false,
            lan_ip: None,
            last_refresh: Instant::now() - Duration::from_secs(10),
        };
        s.refresh_now();
        s
    }

    /// Deterministic status cluster for headless `--dump-frame` snapshots.
    pub fn snapshot_mock() -> Self {
        Self {
            time_str: "09:41".to_string(),
            battery_pct: Some(86),
            charging: false,
            wifi_enabled: true,
            wifi_up: true,
            lan_ip: Some("192.168.1.88".to_string()),
            last_refresh: Instant::now(),
        }
    }

    pub fn wifi_status(&self) -> WifiStatus {
        if self.wifi_up {
            WifiStatus::Connected
        } else if self.wifi_enabled {
            WifiStatus::Disconnected
        } else {
            WifiStatus::Off
        }
    }

    #[allow(dead_code)]
    pub fn refresh_if_needed(&mut self) -> bool {
        if self.last_refresh.elapsed() < Duration::from_secs(2) {
            return false;
        }
        self.refresh_now()
    }

    /// Immediately refresh status fields from sysfs, bypassing the 2-second throttle.
    pub fn refresh_now(&mut self) -> bool {
        self.last_refresh = Instant::now();
        let prev_time = self.time_str.clone();
        let prev_bat = self.battery_pct;
        let prev_chg = self.charging;
        let prev_wifi_enabled = self.wifi_enabled;
        let prev_wifi = self.wifi_up;
        let prev_lan_ip = self.lan_ip.clone();

        self.time_str = read_local_hhmm();
        let (pct, chg) = read_battery();
        self.battery_pct = pct;
        self.charging = chg;
        let (wifi_enabled, wifi_up) = read_wifi_state();
        self.wifi_enabled = wifi_enabled;
        self.wifi_up = wifi_up;
        self.lan_ip = read_live_lan_ip(self.wifi_up);

        prev_time != self.time_str
            || prev_bat != self.battery_pct
            || prev_chg != self.charging
            || prev_wifi_enabled != self.wifi_enabled
            || prev_wifi != self.wifi_up
            || prev_lan_ip != self.lan_ip
    }
}

struct SystemStatusSnapshot {
    time_str: String,
    battery_pct: Option<u8>,
    charging: bool,
    wifi_enabled: bool,
    wifi_up: bool,
    lan_ip: Option<String>,
}

/// Non-blocking background poller for `SystemStatus` so periodic `/sys/class/power_supply`
/// (RK817 I2C), `/sys/class/net`, and `/sys/class/rfkill` reads never stall the UI main thread.
pub struct SystemStatusPoller {
    wake_tx: mpsc::SyncSender<()>,
    snap_rx: mpsc::Receiver<SystemStatusSnapshot>,
}

impl SystemStatusPoller {
    pub fn spawn() -> Self {
        let (wake_tx, wake_rx) = mpsc::sync_channel::<()>(1);
        let (snap_tx, snap_rx) = mpsc::channel::<SystemStatusSnapshot>();
        let _ = thread::Builder::new()
            .name("fluxui-sysinfo".into())
            .spawn(move || loop {
                match wake_rx.recv_timeout(Duration::from_secs(2)) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                let (battery_pct, charging) = read_battery();
                let (wifi_enabled, wifi_up) = read_wifi_state();
                let snap = SystemStatusSnapshot {
                    time_str: read_local_hhmm(),
                    battery_pct,
                    charging,
                    wifi_enabled,
                    wifi_up,
                    lan_ip: read_live_lan_ip(wifi_up),
                };
                if snap_tx.send(snap).is_err() {
                    break;
                }
            });
        Self { wake_tx, snap_rx }
    }

    pub fn trigger(&self) {
        let _ = self.wake_tx.try_send(());
    }

    pub fn apply_pending(&self, sys: &mut SystemStatus) -> bool {
        let mut latest = None;
        while let Ok(snap) = self.snap_rx.try_recv() {
            latest = Some(snap);
        }
        let Some(snap) = latest else {
            return false;
        };
        sys.last_refresh = Instant::now();
        let changed = sys.time_str != snap.time_str
            || sys.battery_pct != snap.battery_pct
            || sys.charging != snap.charging
            || sys.wifi_enabled != snap.wifi_enabled
            || sys.wifi_up != snap.wifi_up
            || sys.lan_ip != snap.lan_ip;
        sys.time_str = snap.time_str;
        sys.battery_pct = snap.battery_pct;
        sys.charging = snap.charging;
        sys.wifi_enabled = snap.wifi_enabled;
        sys.wifi_up = snap.wifi_up;
        sys.lan_ip = snap.lan_ip;
        changed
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

pub const LOW_BATTERY_WARN_PCT: u8 = 10;
pub const LOW_BATTERY_WARN_RESET_PCT: u8 = 15;
pub const LOW_BATTERY_CRITICAL_PCT: u8 = 5;
pub const LOW_BATTERY_CRITICAL_SAMPLES: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LowBatteryAction {
    None,
    Warn(u8),
    CriticalPoweroff(u8),
}

/// Low-battery protection state machine (P0-1):
/// - `<= 10%` non-charging: fires one-shot `Warn(pct)` (re-arms once `>= 15%` or charging)
/// - `<= 5%` non-charging for 2 consecutive samples: fires one-shot `CriticalPoweroff(pct)`
#[derive(Debug, Default, Clone)]
pub struct LowBatteryGuard {
    warned: bool,
    critical_consecutive: u8,
    poweroff_triggered: bool,
}

impl LowBatteryGuard {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn update(&mut self, battery_pct: Option<u8>, charging: bool) -> LowBatteryAction {
        if charging {
            self.warned = false;
            self.critical_consecutive = 0;
            return LowBatteryAction::None;
        }
        let Some(pct) = battery_pct else {
            self.critical_consecutive = 0;
            return LowBatteryAction::None;
        };
        if pct >= LOW_BATTERY_WARN_RESET_PCT {
            self.warned = false;
        }
        if pct <= LOW_BATTERY_CRITICAL_PCT {
            self.critical_consecutive = self.critical_consecutive.saturating_add(1);
            if self.critical_consecutive >= LOW_BATTERY_CRITICAL_SAMPLES && !self.poweroff_triggered
            {
                self.poweroff_triggered = true;
                return LowBatteryAction::CriticalPoweroff(pct);
            }
        } else {
            self.critical_consecutive = 0;
        }
        if pct <= LOW_BATTERY_WARN_PCT && !self.warned {
            self.warned = true;
            return LowBatteryAction::Warn(pct);
        }
        LowBatteryAction::None
    }
}

pub fn read_battery() -> (Option<u8>, bool) {
    super::hwctrl::read_battery_status()
}

fn is_net_iface_up_in(net_root: &Path, iface: &str) -> bool {
    let dir = net_root.join(iface);
    if let Ok(raw) = fs::read_to_string(dir.join("operstate")) {
        if raw.trim() == "up" {
            return true;
        }
    }
    if let Ok(raw) = fs::read_to_string(dir.join("carrier")) {
        if raw.trim() == "1" {
            return true;
        }
    }
    false
}

fn is_net_iface_up(iface: &str) -> bool {
    is_net_iface_up_in(Path::new("/sys/class/net"), iface)
}

fn is_wlan_rfkill_blocked_in(rfkill_root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(rfkill_root) else {
        return false;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(kind) = fs::read_to_string(dir.join("type")) else {
            continue;
        };
        if kind.trim() != "wlan" {
            continue;
        }
        let soft = fs::read_to_string(dir.join("soft"))
            .ok()
            .is_some_and(|v| v.trim() == "1");
        let hard = fs::read_to_string(dir.join("hard"))
            .ok()
            .is_some_and(|v| v.trim() == "1");
        if soft || hard {
            return true;
        }
    }
    false
}

fn is_wireless_iface_name(name: &str) -> bool {
    name.starts_with("wlan") || name.starts_with("wlp")
}

/// Probe `(wifi_enabled, wifi_up)` purely from sysfs (`net_root` + `rfkill_root`).
pub(crate) fn probe_wifi_state_in(net_root: &Path, rfkill_root: &Path) -> (bool, bool) {
    if is_wlan_rfkill_blocked_in(rfkill_root) {
        return (false, false);
    }

    let mut ifaces: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(net_root) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                if is_wireless_iface_name(name) {
                    ifaces.push(name.to_string());
                }
            }
        }
    } else {
        ifaces.extend(["wlan0", "wlan1", "wlp1s0"].into_iter().map(str::to_string));
    }

    let mut any_enabled = false;
    for iface in &ifaces {
        if is_net_iface_up_in(net_root, iface) {
            return (true, true);
        }
        let flags_path = net_root.join(iface).join("flags");
        if let Ok(raw) = fs::read_to_string(&flags_path) {
            if super::network::parse_iface_flags_up(&raw) {
                any_enabled = true;
            }
        }
    }

    (any_enabled, false)
}

fn read_wifi_state() -> (bool, bool) {
    probe_wifi_state_in(Path::new("/sys/class/net"), Path::new("/sys/class/rfkill"))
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

/// Active hardware audio output route (P1-5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioOutputRoute {
    #[default]
    Speaker,
    Headphone,
    Bluetooth,
}

impl AudioOutputRoute {
    pub fn label(self) -> &'static str {
        match self {
            Self::Speaker => "扬声器",
            Self::Headphone => "有线耳机",
            Self::Bluetooth => "蓝牙音频",
        }
    }

    pub fn cli_arg(self) -> &'static str {
        match self {
            Self::Speaker => "spk",
            Self::Headphone => "hp",
            Self::Bluetooth => "bt",
        }
    }
}

/// First-time headphone volume cap for ear protection (P1-5).
pub const HEADPHONE_FIRST_INSERT_MAX_VOL: u8 = 40;
/// First-time Bluetooth audio volume cap.
pub const BLUETOOTH_FIRST_CONNECT_MAX_VOL: u8 = 60;

/// Resolve target volume when switching to `route`, applying per-output memory or safe first-time caps.
pub fn resolve_output_volume_on_switch(
    route: AudioOutputRoute,
    current_vol: u8,
    vol_speaker: Option<u8>,
    vol_headphone: Option<u8>,
    vol_bt: Option<u8>,
) -> u8 {
    match route {
        AudioOutputRoute::Speaker => vol_speaker.unwrap_or(current_vol).min(100),
        AudioOutputRoute::Headphone => vol_headphone
            .unwrap_or_else(|| current_vol.min(HEADPHONE_FIRST_INSERT_MAX_VOL))
            .min(100),
        AudioOutputRoute::Bluetooth => vol_bt
            .unwrap_or_else(|| current_vol.min(BLUETOOTH_FIRST_CONNECT_MAX_VOL))
            .min(100),
    }
}

/// Detect active audio route from sysfs/run markers without spawning external processes.
pub fn detect_audio_output_route_in(
    bt_marker: &Path,
    asound_cards: &Path,
    extcon_dir: &Path,
    h2w_state: &Path,
) -> AudioOutputRoute {
    if bt_marker.is_file() {
        return AudioOutputRoute::Bluetooth;
    }
    if let Ok(cards) = fs::read_to_string(asound_cards) {
        let lower = cards.to_ascii_lowercase();
        if lower.contains("bluealsa") || lower.contains("bluetooth") {
            return AudioOutputRoute::Bluetooth;
        }
    }
    if let Ok(raw) = fs::read_to_string(h2w_state) {
        let v = raw.trim();
        if v == "1" || v == "2" {
            return AudioOutputRoute::Headphone;
        }
    }
    if let Ok(entries) = fs::read_dir(extcon_dir) {
        for entry in entries.flatten() {
            let state_path = entry.path().join("state");
            if let Ok(state) = fs::read_to_string(&state_path) {
                for line in state.lines() {
                    let t = line.trim();
                    if t == "HEADPHONE=1" || t == "MICROPHONE=1" || t == "LINE-OUT=1" {
                        return AudioOutputRoute::Headphone;
                    }
                }
            }
        }
    }
    AudioOutputRoute::Speaker
}

pub fn detect_audio_output_route() -> AudioOutputRoute {
    detect_audio_output_route_in(
        Path::new("/run/baseos-bt-audio-active"),
        Path::new("/proc/asound/cards"),
        Path::new("/sys/class/extcon"),
        Path::new("/sys/class/switch/h2w/state"),
    )
}

/// Non-blocking call to `/usr/sbin/baseos-rk817-audio route <spk|hp|bt>` with legacy fallback.
#[allow(dead_code)]
pub fn apply_audio_output_route_async(route: AudioOutputRoute) {
    if !Path::new(RK817_AUDIO_BIN).exists() {
        return;
    }
    let arg = route.cli_arg();
    std::thread::spawn(move || {
        let ok = Command::new(RK817_AUDIO_BIN)
            .args(["route", arg])
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            let legacy = match route {
                AudioOutputRoute::Speaker => "spk",
                AudioOutputRoute::Headphone => "hp",
                AudioOutputRoute::Bluetooth => "off",
            };
            let _ = Command::new(RK817_AUDIO_BIN).arg(legacy).status();
        }
    });
}

/// Atomically switch audio output route and apply RK817 DAC volume in a single serialized
/// worker thread, preventing route/volume thread races and RK817 path-switch DAC resets.
pub fn apply_audio_route_and_volume_async(route: AudioOutputRoute, ui_pct: u8) {
    if !Path::new(RK817_AUDIO_BIN).exists() {
        return;
    }
    let arg = route.cli_arg();
    let raw = ui_vol_to_rk817_raw(ui_pct).to_string();
    std::thread::spawn(move || {
        let ok = Command::new(RK817_AUDIO_BIN)
            .args(["route", arg, &raw])
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            let legacy = match route {
                AudioOutputRoute::Speaker => "spk",
                AudioOutputRoute::Headphone => "hp",
                AudioOutputRoute::Bluetooth => "off",
            };
            let _ = Command::new(RK817_AUDIO_BIN).arg(legacy).status();
            let _ = Command::new(RK817_AUDIO_BIN).args(["vol", &raw]).status();
        }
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
    fn probe_wifi_state_distinguishes_off_disconnected_and_connected() {
        let base = std::env::temp_dir().join(format!(
            "fluxui-wifi-state-test-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let net_root = base.join("net");
        let rfkill_root = base.join("rfkill");
        fs::create_dir_all(&net_root).unwrap();
        fs::create_dir_all(&rfkill_root).unwrap();

        // 1. No wireless interface -> Off
        assert_eq!(probe_wifi_state_in(&net_root, &rfkill_root), (false, false));

        // 2. wlan0 exists but administratively down (IFF_UP == 0) -> Off
        let wlan0 = net_root.join("wlan0");
        fs::create_dir_all(&wlan0).unwrap();
        fs::write(wlan0.join("flags"), "0x1002\n").unwrap();
        fs::write(wlan0.join("operstate"), "down\n").unwrap();
        fs::write(wlan0.join("carrier"), "0\n").unwrap();
        assert_eq!(probe_wifi_state_in(&net_root, &rfkill_root), (false, false));

        // 3. wlan0 IFF_UP == 1, unblocked, not associated -> Disconnected
        fs::write(wlan0.join("flags"), "0x1003\n").unwrap();
        fs::write(wlan0.join("operstate"), "dormant\n").unwrap();
        let rf0 = rfkill_root.join("rfkill0");
        fs::create_dir_all(&rf0).unwrap();
        fs::write(rf0.join("type"), "wlan\n").unwrap();
        fs::write(rf0.join("soft"), "0\n").unwrap();
        fs::write(rf0.join("hard"), "0\n").unwrap();
        assert_eq!(probe_wifi_state_in(&net_root, &rfkill_root), (true, false));

        // 4. wlan0 connected (operstate == "up") -> Connected
        fs::write(wlan0.join("operstate"), "up\n").unwrap();
        assert_eq!(probe_wifi_state_in(&net_root, &rfkill_root), (true, true));

        // 5. rfkill soft-blocked overrides everything -> Off
        fs::write(rf0.join("soft"), "1\n").unwrap();
        assert_eq!(probe_wifi_state_in(&net_root, &rfkill_root), (false, false));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn system_status_wifi_status_maps_all_three_states() {
        let mut sys = SystemStatus::snapshot_mock();
        assert_eq!(sys.wifi_status(), WifiStatus::Connected);

        sys.wifi_up = false;
        sys.wifi_enabled = true;
        assert_eq!(sys.wifi_status(), WifiStatus::Disconnected);

        sys.wifi_enabled = false;
        assert_eq!(sys.wifi_status(), WifiStatus::Off);
    }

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

    #[test]
    fn low_battery_guard_warns_at_10_resets_at_15_and_powers_off_after_two_5pct_samples() {
        let mut guard = LowBatteryGuard::default();

        // Above 10% -> None
        assert_eq!(guard.update(Some(20), false), LowBatteryAction::None);
        // 10% non-charging -> one-shot Warn
        assert_eq!(guard.update(Some(10), false), LowBatteryAction::Warn(10));
        assert_eq!(guard.update(Some(9), false), LowBatteryAction::None);
        // Re-arm once >= 15%
        assert_eq!(guard.update(Some(15), false), LowBatteryAction::None);
        assert_eq!(guard.update(Some(10), false), LowBatteryAction::Warn(10));

        // Charging resets warning and critical counter
        assert_eq!(guard.update(Some(4), true), LowBatteryAction::None);
        assert_eq!(guard.update(Some(8), false), LowBatteryAction::Warn(8));

        // Single 5% sample does NOT trigger immediate poweroff (debounce noise)
        assert_eq!(guard.update(Some(5), false), LowBatteryAction::None);
        // Bounce back to 6% resets consecutive critical counter
        assert_eq!(guard.update(Some(6), false), LowBatteryAction::None);
        assert_eq!(guard.update(Some(5), false), LowBatteryAction::None);
        // Second consecutive <= 5% sample triggers CriticalPoweroff once
        assert_eq!(
            guard.update(Some(4), false),
            LowBatteryAction::CriticalPoweroff(4)
        );
        // Subsequent samples do not re-trigger poweroff
        assert_eq!(guard.update(Some(3), false), LowBatteryAction::None);
    }

    #[test]
    fn resolve_output_volume_on_switch_remembers_speaker_and_headphone_across_cycles() {
        // Initial speaker volume 70%, no saved headphone volume yet
        let mut vol_spk: Option<u8> = Some(70);
        let mut vol_hp: Option<u8> = None;

        // 1st headphone insert -> capped at 40%
        let hp1 = resolve_output_volume_on_switch(AudioOutputRoute::Headphone, 70, vol_spk, vol_hp, None);
        assert_eq!(hp1, HEADPHONE_FIRST_INSERT_MAX_VOL);
        vol_hp = Some(hp1);

        // 1st headphone unplug -> restores speaker 70%
        let spk1 = resolve_output_volume_on_switch(AudioOutputRoute::Speaker, hp1, vol_spk, vol_hp, None);
        assert_eq!(spk1, 70);
        vol_spk = Some(spk1);

        // 2nd headphone insert -> restores remembered headphone 40%
        let hp2 = resolve_output_volume_on_switch(AudioOutputRoute::Headphone, spk1, vol_spk, vol_hp, None);
        assert_eq!(hp2, 40);

        // User raises headphone to 55%, unplugs -> 70%, re-inserts -> 55%
        vol_hp = Some(55);
        let spk2 = resolve_output_volume_on_switch(AudioOutputRoute::Speaker, 55, vol_spk, vol_hp, None);
        assert_eq!(spk2, 70);
        let hp3 = resolve_output_volume_on_switch(AudioOutputRoute::Headphone, spk2, vol_spk, vol_hp, None);
        assert_eq!(hp3, 55);
    }
}
