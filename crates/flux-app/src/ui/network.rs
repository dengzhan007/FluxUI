//! Asynchronous Wi-Fi (`nmcli` with BusyBox BaseOS `rfkill`/`ip`/`iw`/`wpa_cli`/`udhcpc` fallback)
//! and Bluetooth (`bluetoothctl`) management backend for Pocket AIS. All subprocess calls run on a
//! dedicated background worker thread so the 60 FPS UI loop is never blocked.
//!
//! Supports unlimited persistent saved Wi-Fi networks in `/data/wpa_supplicant.conf`, smartphone-like
//! auto-connect on radio enable, and RAII auto-Wi-Fi bring-up/tear-down for manual cloud save sync.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

const BASEOS_WIFI_LOAD_BIN: &str = "/usr/sbin/baseos-wifi-load";
const BASEOS_WPA_DATA_CONF_PATH: &str = "/data/wpa_supplicant.conf";
const BASEOS_WPA_RUN_CONF_PATH: &str = "/run/wpa_supplicant.conf";
const BASEOS_WPA_CTRL_DIR: &str = "/run/wpa_supplicant";
const FLUXUI_WPA_FALLBACK_CONF_PATH: &str = "/tmp/fluxui_wpa.conf";
const UDHCPC_DEFAULT_SCRIPT: &str = "/usr/share/udhcpc/default.script";
const WPA_DEFAULT_HEADER: &str = "ctrl_interface=/run/wpa_supplicant\nupdate_config=1\n";
const BT_UNSUPPORTED_MSG: &str = "当前固件未安装蓝牙驱动/BlueZ，暂不支持蓝牙";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    pub ssid: String,
    pub signal: u8,
    pub security: String,
    pub connected: bool,
    pub saved: bool,
}

impl WifiNetwork {
    pub fn is_secured(&self) -> bool {
        let s = self.security.trim();
        !s.is_empty() && s != "--" && !s.eq_ignore_ascii_case("none")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtDevice {
    pub mac: String,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
    pub trusted: bool,
}

#[derive(Debug, Clone, Default)]
pub struct NetworkSnapshot {
    pub wifi_available: bool,
    pub wifi_enabled: bool,
    pub wifi_ssid: Option<String>,
    pub wifi_ip: Option<String>,
    pub wifi_networks: Vec<WifiNetwork>,
    pub bt_available: bool,
    pub bt_powered: bool,
    pub bt_devices: Vec<BtDevice>,
    pub busy_msg: Option<String>,
    pub last_result: Option<String>,
}

#[derive(Debug, Clone)]
pub enum NetworkCommand {
    RefreshWifi,
    ToggleWifi(bool),
    ConnectWifi {
        ssid: String,
        password: Option<String>,
    },
    DisconnectWifi,
    ForgetWifi(String),
    RefreshBt,
    ToggleBt(bool),
    ConnectBt(String),
    DisconnectBt(String),
    RemoveBt(String),
}

enum WorkerEvent {
    WifiState(WifiStateUpdate),
    BtState(BtStateUpdate),
    Status(Option<String>, Option<String>),
}

struct WifiStateUpdate {
    available: bool,
    enabled: bool,
    ssid: Option<String>,
    ip: Option<String>,
    networks: Vec<WifiNetwork>,
}

struct BtStateUpdate {
    available: bool,
    powered: bool,
    devices: Vec<BtDevice>,
}

/// RAII session guard for temporary Wi-Fi activation during manual cloud save sync.
/// If cloud sync turned Wi-Fi on from an OFF state, calling `finish()` or dropping the guard
/// automatically turns Wi-Fi back off to save power.
pub struct AutoWifiGuard {
    turned_on_by_us: bool,
    connected_ssid: Option<String>,
    restored: bool,
}

impl AutoWifiGuard {
    pub fn turned_on_by_us(&self) -> bool {
        self.turned_on_by_us
    }

    pub fn connected_ssid(&self) -> Option<&str> {
        self.connected_ssid.as_deref()
    }

    /// Restore Wi-Fi radio state if cloud sync turned it on. Returns `true` if Wi-Fi was turned off.
    pub fn finish(mut self) -> bool {
        if self.turned_on_by_us && !self.restored {
            let _ = toggle_wifi_radio(false);
            self.restored = true;
            return true;
        }
        false
    }
}

impl Drop for AutoWifiGuard {
    fn drop(&mut self) {
        if self.turned_on_by_us && !self.restored {
            let _ = toggle_wifi_radio(false);
            self.restored = true;
        }
    }
}

pub struct NetworkManager {
    tx: Sender<NetworkCommand>,
    rx: Receiver<WorkerEvent>,
    pub snapshot: NetworkSnapshot,
}

impl NetworkManager {
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<NetworkCommand>();
        let (ev_tx, ev_rx) = mpsc::channel::<WorkerEvent>();

        thread::spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    NetworkCommand::RefreshWifi => {
                        let _ = ev_tx.send(WorkerEvent::Status(
                            Some("正在扫描 Wi-Fi...".to_string()),
                            None,
                        ));
                        let upd = query_wifi_state();
                        let _ = ev_tx.send(WorkerEvent::WifiState(upd));
                        let _ = ev_tx.send(WorkerEvent::Status(None, None));
                    }
                    NetworkCommand::ToggleWifi(on) => {
                        let _ = ev_tx.send(WorkerEvent::Status(
                            Some(
                                if on {
                                    "正在开启 Wi-Fi 并自动连接..."
                                } else {
                                    "正在关闭 Wi-Fi..."
                                }
                                .to_string(),
                            ),
                            None,
                        ));
                        let msg = toggle_wifi_radio(on);
                        let upd = query_wifi_state();
                        let _ = ev_tx.send(WorkerEvent::WifiState(upd));
                        let _ = ev_tx.send(WorkerEvent::Status(None, Some(msg)));
                    }
                    NetworkCommand::ConnectWifi { ssid, password } => {
                        let _ = ev_tx.send(WorkerEvent::Status(
                            Some(format!("正在连接 {ssid}...")),
                            None,
                        ));
                        let msg = connect_wifi(&ssid, password.as_deref());
                        let upd = query_wifi_state();
                        let _ = ev_tx.send(WorkerEvent::WifiState(upd));
                        let _ = ev_tx.send(WorkerEvent::Status(None, Some(msg)));
                    }
                    NetworkCommand::DisconnectWifi => {
                        let _ = ev_tx.send(WorkerEvent::Status(
                            Some("正在断开 Wi-Fi...".to_string()),
                            None,
                        ));
                        let msg = disconnect_wifi();
                        let upd = query_wifi_state();
                        let _ = ev_tx.send(WorkerEvent::WifiState(upd));
                        let _ = ev_tx.send(WorkerEvent::Status(None, Some(msg)));
                    }
                    NetworkCommand::ForgetWifi(ssid) => {
                        let _ = ev_tx.send(WorkerEvent::Status(
                            Some(format!("正在忘记 {ssid}...")),
                            None,
                        ));
                        let msg = forget_wifi(&ssid);
                        let upd = query_wifi_state();
                        let _ = ev_tx.send(WorkerEvent::WifiState(upd));
                        let _ = ev_tx.send(WorkerEvent::Status(None, Some(msg)));
                    }
                    NetworkCommand::RefreshBt => {
                        let _ = ev_tx.send(WorkerEvent::Status(
                            Some("正在扫描蓝牙设备...".to_string()),
                            None,
                        ));
                        let upd = query_bt_state(true);
                        let _ = ev_tx.send(WorkerEvent::BtState(upd));
                        let _ = ev_tx.send(WorkerEvent::Status(None, None));
                    }
                    NetworkCommand::ToggleBt(on) => {
                        let _ = ev_tx.send(WorkerEvent::Status(
                            Some(if on { "正在开启蓝牙..." } else { "正在关闭蓝牙..." }.to_string()),
                            None,
                        ));
                        let msg = toggle_bt_power(on);
                        let upd = query_bt_state(false);
                        let _ = ev_tx.send(WorkerEvent::BtState(upd));
                        let _ = ev_tx.send(WorkerEvent::Status(None, Some(msg)));
                    }
                    NetworkCommand::ConnectBt(mac) => {
                        let _ = ev_tx.send(WorkerEvent::Status(
                            Some(format!("正在连接 {mac}...")),
                            None,
                        ));
                        let msg = connect_bt_device(&mac);
                        let upd = query_bt_state(false);
                        let _ = ev_tx.send(WorkerEvent::BtState(upd));
                        let _ = ev_tx.send(WorkerEvent::Status(None, Some(msg)));
                    }
                    NetworkCommand::DisconnectBt(mac) => {
                        let _ = ev_tx.send(WorkerEvent::Status(
                            Some(format!("正在断开 {mac}...")),
                            None,
                        ));
                        let msg = disconnect_bt_device(&mac);
                        let upd = query_bt_state(false);
                        let _ = ev_tx.send(WorkerEvent::BtState(upd));
                        let _ = ev_tx.send(WorkerEvent::Status(None, Some(msg)));
                    }
                    NetworkCommand::RemoveBt(mac) => {
                        let _ = ev_tx.send(WorkerEvent::Status(
                            Some(format!("正在移除 {mac}...")),
                            None,
                        ));
                        let msg = remove_bt_device(&mac);
                        let upd = query_bt_state(false);
                        let _ = ev_tx.send(WorkerEvent::BtState(upd));
                        let _ = ev_tx.send(WorkerEvent::Status(None, Some(msg)));
                    }
                }
            }
        });

        Self {
            tx: cmd_tx,
            rx: ev_rx,
            snapshot: NetworkSnapshot::default(),
        }
    }

    pub fn send(&self, cmd: NetworkCommand) {
        let _ = self.tx.send(cmd);
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(ev) = self.rx.try_recv() {
            changed = true;
            match ev {
                WorkerEvent::WifiState(w) => {
                    self.snapshot.wifi_available = w.available;
                    self.snapshot.wifi_enabled = w.enabled;
                    self.snapshot.wifi_ssid = w.ssid;
                    self.snapshot.wifi_ip = w.ip;
                    self.snapshot.wifi_networks = w.networks;
                }
                WorkerEvent::BtState(b) => {
                    self.snapshot.bt_available = b.available;
                    self.snapshot.bt_powered = b.powered;
                    self.snapshot.bt_devices = b.devices;
                }
                WorkerEvent::Status(busy, res) => {
                    self.snapshot.busy_msg = busy;
                    if res.is_some() {
                        self.snapshot.last_result = res;
                    }
                }
            }
        }
        changed
    }
}

fn run_cmd(bin: &str, args: &[&str]) -> Option<(bool, String)> {
    let out = Command::new(bin).args(args).output().ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let combined = if stdout.trim().is_empty() { stderr } else { stdout };
    Some((out.status.success(), combined))
}

/// Parse `/sys/class/net/<iface>/flags` hex value and check `IFF_UP` (bit 0).
pub fn parse_iface_flags_up(raw: &str) -> bool {
    let s = raw.trim();
    let hex = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u32::from_str_radix(hex, 16)
        .map(|flags| (flags & 0x1) != 0)
        .unwrap_or(false)
}

fn is_iface_up(iface: &str) -> bool {
    let path = format!("/sys/class/net/{iface}/flags");
    fs::read_to_string(path)
        .map(|raw| parse_iface_flags_up(&raw))
        .unwrap_or(false)
}

fn is_wlan_rfkill_blocked() -> bool {
    let Ok(entries) = fs::read_dir("/sys/class/rfkill") else {
        return false;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let kind = fs::read_to_string(dir.join("type")).unwrap_or_default();
        if kind.trim().eq_ignore_ascii_case("wlan") {
            let soft = fs::read_to_string(dir.join("soft")).unwrap_or_default();
            let hard = fs::read_to_string(dir.join("hard")).unwrap_or_default();
            if soft.trim() == "1" || hard.trim() == "1" {
                return true;
            }
        }
    }
    false
}

fn set_wlan_rfkill_blocked(blocked: bool) {
    let Ok(entries) = fs::read_dir("/sys/class/rfkill") else {
        return;
    };
    let val = if blocked { "1\n" } else { "0\n" };
    for entry in entries.flatten() {
        let dir = entry.path();
        let kind = fs::read_to_string(dir.join("type")).unwrap_or_default();
        if kind.trim().eq_ignore_ascii_case("wlan") {
            let _ = fs::write(dir.join("soft"), val);
        }
    }
}

fn ensure_wlan_interface_loaded() {
    if !Path::new("/sys/class/net/wlan0").exists() && Path::new(BASEOS_WIFI_LOAD_BIN).exists() {
        let _ = run_cmd(BASEOS_WIFI_LOAD_BIN, &[]);
        thread::sleep(Duration::from_millis(300));
    }
}

/// Normalize a `wpa_supplicant.conf` payload so all saved networks remain enabled for
/// automatic reconnection and `ctrl_interface` / `update_config` headers are present.
pub fn sanitize_wpa_conf_for_autoconnect(raw: &str) -> String {
    let mut has_ctrl = false;
    let mut has_update = false;
    let mut kept_lines: Vec<String> = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("ctrl_interface=") {
            has_ctrl = true;
            kept_lines.push(line.to_string());
            continue;
        }
        if trimmed.starts_with("update_config=") {
            has_update = true;
            kept_lines.push(line.to_string());
            continue;
        }
        // `wpa_cli select_network` marks all other saved blocks with `disabled=1`.
        // Stripping `disabled=1` keeps every saved network eligible for auto-connect.
        let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
        if compact.eq_ignore_ascii_case("disabled=1") {
            continue;
        }
        kept_lines.push(line.to_string());
    }

    let mut out = String::new();
    if !has_ctrl {
        out.push_str("ctrl_interface=/run/wpa_supplicant\n");
    }
    if !has_update {
        out.push_str("update_config=1\n");
    }
    for line in kept_lines {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// Persist the live runtime `wpa_supplicant.conf` back to persistent storage (`/data/wpa_supplicant.conf`),
/// stripping `disabled=1` so all saved networks auto-connect on next boot or Wi-Fi toggle.
pub fn persist_wpa_conf_from(run_conf: &Path, data_conf: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(run_conf) else {
        return false;
    };
    let clean = sanitize_wpa_conf_for_autoconnect(&raw);
    let _ = fs::write(run_conf, &clean);
    if let Some(parent) = data_conf.parent() {
        if parent.is_dir() && fs::write(data_conf, &clean).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(data_conf, fs::Permissions::from_mode(0o600));
            }
            return true;
        }
    }
    false
}

fn active_wpa_conf_path() -> &'static str {
    let run_path = Path::new(BASEOS_WPA_RUN_CONF_PATH);
    let data_path = Path::new(BASEOS_WPA_DATA_CONF_PATH);
    if run_path.exists() {
        return BASEOS_WPA_RUN_CONF_PATH;
    }
    if Path::new("/run").is_dir() {
        let initial = fs::read_to_string(data_path)
            .map(|s| sanitize_wpa_conf_for_autoconnect(&s))
            .unwrap_or_else(|_| WPA_DEFAULT_HEADER.to_string());
        if fs::write(run_path, initial).is_ok() {
            return BASEOS_WPA_RUN_CONF_PATH;
        }
    }
    if !Path::new(FLUXUI_WPA_FALLBACK_CONF_PATH).exists() {
        let _ = fs::write(FLUXUI_WPA_FALLBACK_CONF_PATH, WPA_DEFAULT_HEADER);
    }
    FLUXUI_WPA_FALLBACK_CONF_PATH
}

fn save_and_persist_wpa_config() {
    let _ = run_cmd("wpa_cli", &["-i", "wlan0", "enable_network", "all"]);
    let _ = run_cmd("wpa_cli", &["-i", "wlan0", "save_config"]);
    let active = active_wpa_conf_path();
    let _ = persist_wpa_conf_from(Path::new(active), Path::new(BASEOS_WPA_DATA_CONF_PATH));
}

fn run_udhcpc_lease() {
    if Path::new(UDHCPC_DEFAULT_SCRIPT).exists() {
        let _ = run_cmd(
            "udhcpc",
            &[
                "-i",
                "wlan0",
                "-n",
                "-q",
                "-t",
                "5",
                "-s",
                UDHCPC_DEFAULT_SCRIPT,
            ],
        );
    } else {
        let _ = run_cmd("udhcpc", &["-i", "wlan0", "-n", "-q", "-t", "5"]);
    }
}

fn query_wlan_ipv4() -> Option<String> {
    run_cmd("ip", &["-4", "addr", "show", "wlan0"])
        .and_then(|(_, raw)| parse_ipv4_addr(&raw))
        .filter(|ip| super::sysinfo::is_usable_lan_ip(ip))
}

fn query_any_usable_ipv4() -> Option<String> {
    if let Some(ip) = query_wlan_ipv4() {
        return Some(ip);
    }
    for iface in ["eth0", "usb0", "enp0s1"] {
        if let Some(ip) = run_cmd("ip", &["-4", "addr", "show", iface])
            .and_then(|(_, raw)| parse_ipv4_addr(&raw))
            .filter(|ip| super::sysinfo::is_usable_lan_ip(ip))
        {
            return Some(ip);
        }
    }
    None
}

fn query_wpa_connected_status() -> (bool, Option<String>, Option<String>) {
    let Some((true, status)) = run_cmd("wpa_cli", &["-i", "wlan0", "status"]) else {
        return (false, None, None);
    };
    let mut completed = false;
    let mut ssid = None;
    let mut ip = None;
    for line in status.lines() {
        let trimmed = line.trim();
        if trimmed == "wpa_state=COMPLETED" {
            completed = true;
        } else if let Some(v) = trimmed.strip_prefix("ssid=") {
            if !v.trim().is_empty() {
                ssid = Some(v.trim().to_string());
            }
        } else if let Some(v) = trimmed.strip_prefix("ip_address=") {
            if super::sysinfo::is_usable_lan_ip(v.trim()) {
                ip = Some(v.trim().to_string());
            }
        }
    }
    (completed, ssid, ip)
}

fn wait_for_wpa_autoconnect(max_wait: Duration) -> Option<(String, Option<String>)> {
    let deadline = Instant::now() + max_wait;
    while Instant::now() < deadline {
        let (completed, ssid_opt, wpa_ip) = query_wpa_connected_status();
        if completed {
            if let Some(ssid) = ssid_opt {
                let mut ip = wpa_ip.or_else(query_wlan_ipv4);
                if ip.is_none() {
                    run_udhcpc_lease();
                    ip = query_wlan_ipv4();
                }
                return Some((ssid, ip));
            }
        }
        thread::sleep(Duration::from_millis(400));
    }
    None
}

fn ensure_wpa_supplicant_running() -> bool {
    if let Some((true, out)) = run_cmd("wpa_cli", &["-i", "wlan0", "ping"]) {
        if out.trim().eq_ignore_ascii_case("PONG") {
            return true;
        }
    }
    let _ = fs::create_dir_all(BASEOS_WPA_CTRL_DIR);
    let conf_path = active_wpa_conf_path();
    let _ = run_cmd("wpa_supplicant", &["-B", "-i", "wlan0", "-c", conf_path]);
    for _ in 0..8 {
        thread::sleep(Duration::from_millis(250));
        if let Some((true, out)) = run_cmd("wpa_cli", &["-i", "wlan0", "ping"]) {
            if out.trim().eq_ignore_ascii_case("PONG") {
                return true;
            }
        }
    }
    false
}

fn is_wifi_radio_enabled() -> bool {
    if let Some((true, radio)) = run_cmd("nmcli", &["radio", "wifi"]) {
        return radio.trim().eq_ignore_ascii_case("enabled");
    }
    Path::new("/sys/class/net/wlan0").exists()
        && !is_wlan_rfkill_blocked()
        && is_iface_up("wlan0")
}

/// Ensure network connectivity for manual cloud save sync.
/// - If a usable LAN/Wi-Fi IPv4 address is already active, returns immediately with `turned_on_by_us = false`.
/// - If Wi-Fi is off, automatically turns Wi-Fi on, scans/connects to any saved in-range network,
///   acquires an IP via DHCP, and returns an `AutoWifiGuard` that turns Wi-Fi back off on `finish()` / `Drop`.
pub fn ensure_wifi_for_cloud_sync<F>(mut on_status: F) -> Result<AutoWifiGuard, String>
where
    F: FnMut(&str),
{
    if query_any_usable_ipv4().is_some() {
        let (_, ssid, _) = query_wpa_connected_status();
        return Ok(AutoWifiGuard {
            turned_on_by_us: false,
            connected_ssid: ssid,
            restored: false,
        });
    }

    let was_off = !is_wifi_radio_enabled();
    if was_off {
        on_status("正在自动开启 Wi-Fi 并连接已保存网络...");
    } else {
        on_status("正在自动连接已保存的 Wi-Fi 网络...");
    }

    // NetworkManager path
    if let Some((ok, _)) = run_cmd("nmcli", &["radio", "wifi"]) {
        if ok {
            if was_off {
                let _ = run_cmd("nmcli", &["radio", "wifi", "on"]);
            }
            let mut guard = AutoWifiGuard {
                turned_on_by_us: was_off,
                connected_ssid: None,
                restored: false,
            };
            let deadline = Instant::now() + Duration::from_secs(12);
            let mut rescanned = false;
            while Instant::now() < deadline {
                if let Some(ip) = query_any_usable_ipv4() {
                    let _ = ip;
                    let ssid = run_cmd(
                        "nmcli",
                        &["-t", "-f", "ACTIVE,SSID", "dev", "wifi"],
                    )
                    .and_then(|(_, raw)| {
                        raw.lines().find_map(|l| {
                            let p = split_nmcli_escaped(l.trim());
                            if p.len() >= 2 && p[0] == "yes" && !p[1].is_empty() {
                                Some(p[1].clone())
                            } else {
                                None
                            }
                        })
                    });
                    guard.connected_ssid = ssid;
                    return Ok(guard);
                }
                if !rescanned && deadline.saturating_duration_since(Instant::now()) < Duration::from_secs(9) {
                    let _ = run_cmd("nmcli", &["dev", "wifi", "rescan"]);
                    rescanned = true;
                }
                thread::sleep(Duration::from_millis(450));
            }
            let suffix = if was_off { "（已自动关闭 Wi-Fi）" } else { "" };
            return Err(format!("自动连接 Wi-Fi 超时，范围内未找到可用的已保存网络{suffix}"));
        }
    }

    // BusyBox BaseOS fallback
    let has_wlan =
        Path::new("/sys/class/net/wlan0").exists() || Path::new(BASEOS_WIFI_LOAD_BIN).exists();
    if !has_wlan {
        return Err("未检测到 Wi-Fi 硬件或网络接口，无法连接云端".to_string());
    }

    if was_off {
        ensure_wlan_interface_loaded();
        set_wlan_rfkill_blocked(false);
        let _ = run_cmd("ip", &["link", "set", "wlan0", "up"]);
    }
    let mut guard = AutoWifiGuard {
        turned_on_by_us: was_off,
        connected_ssid: None,
        restored: false,
    };

    let suffix = if was_off { "（已自动关闭 Wi-Fi）" } else { "" };
    if !is_iface_up("wlan0") || is_wlan_rfkill_blocked() {
        return Err(format!("自动开启 Wi-Fi 失败{suffix}"));
    }
    if !ensure_wpa_supplicant_running() {
        return Err(format!("无法启动 Wi-Fi 服务 (wpa_supplicant){suffix}"));
    }
    if query_wpa_networks().is_empty() {
        return Err(format!(
            "尚未保存任何 Wi-Fi 网络，请先在系统设置中连接一次 Wi-Fi{suffix}"
        ));
    }

    let _ = run_cmd("wpa_cli", &["-i", "wlan0", "enable_network", "all"]);
    let _ = run_cmd("wpa_cli", &["-i", "wlan0", "scan"]);
    let _ = run_cmd("wpa_cli", &["-i", "wlan0", "reconnect"]);

    match wait_for_wpa_autoconnect(Duration::from_secs(12)) {
        Some((ssid, Some(_ip))) => {
            guard.connected_ssid = Some(ssid);
            Ok(guard)
        }
        Some((ssid, None)) => Err(format!("已连接 {ssid} 但未获取到 IP 地址{suffix}")),
        None => Err(format!(
            "范围内未找到可用的已保存 Wi-Fi 网络{suffix}"
        )),
    }
}

fn wpa_quote(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn dbm_to_signal_pct(dbm: f32) -> u8 {
    (((dbm + 100.0) * 2.0).round() as i32).clamp(0, 100) as u8
}

fn normalize_wpa_security(flags: &str) -> String {
    let upper = flags.to_ascii_uppercase();
    if upper.contains("SAE") || upper.contains("WPA3") {
        "WPA3".to_string()
    } else if upper.contains("WPA2") || upper.contains("RSN") {
        "WPA2".to_string()
    } else if upper.contains("WPA") {
        "WPA".to_string()
    } else if upper.contains("WEP") {
        "WEP".to_string()
    } else {
        "--".to_string()
    }
}

fn finalize_wifi_list(by_ssid: BTreeMap<String, WifiNetwork>) -> Vec<WifiNetwork> {
    let mut list: Vec<WifiNetwork> = by_ssid.into_values().collect();
    list.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.signal.cmp(&a.signal))
            .then_with(|| a.ssid.cmp(&b.ssid))
    });
    list
}

fn split_nmcli_escaped(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut escaped = false;
    for ch in line.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == ':' {
            fields.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    fields.push(cur);
    fields
}

/// Parse `nmcli -t -f IN-USE,SSID,SIGNAL,SECURITY dev wifi list` output.
/// Deduplicates by SSID keeping highest signal and preserves connected state.
pub fn parse_nmcli_wifi_list(raw: &str, saved_ssids: &[String]) -> Vec<WifiNetwork> {
    let mut by_ssid: BTreeMap<String, WifiNetwork> = BTreeMap::new();
    for line in raw.lines() {
        let line = line.trim_end_matches(&['\r', '\n'][..]);
        if line.is_empty() {
            continue;
        }
        let parts = split_nmcli_escaped(line);
        if parts.len() < 4 {
            continue;
        }
        let connected = parts[0].trim() == "*";
        let ssid = parts[1].trim().to_string();
        if ssid.is_empty() || ssid == "--" {
            continue;
        }
        let signal = parts[2].trim().parse::<u8>().unwrap_or(0).min(100);
        let security = parts[3].trim().to_string();
        let saved = connected || saved_ssids.iter().any(|s| s == &ssid);

        by_ssid
            .entry(ssid.clone())
            .and_modify(|e| {
                if connected {
                    e.connected = true;
                }
                if signal > e.signal {
                    e.signal = signal;
                    e.security = security.clone();
                }
                e.saved |= saved;
            })
            .or_insert(WifiNetwork {
                ssid,
                signal,
                security,
                connected,
                saved,
            });
    }
    finalize_wifi_list(by_ssid)
}

/// Parse `wpa_cli -i wlan0 scan_results` tab-separated output.
pub fn parse_wpa_cli_scan_results(
    raw: &str,
    connected_ssid: Option<&str>,
    saved_ssids: &[String],
) -> Vec<WifiNetwork> {
    let mut by_ssid: BTreeMap<String, WifiNetwork> = BTreeMap::new();
    for line in raw.lines() {
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() || trimmed.starts_with("bssid") {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        if cols.len() < 5 {
            continue;
        }
        let ssid = cols[4].trim().to_string();
        if ssid.is_empty() || ssid.starts_with("\\x00") {
            continue;
        }
        let dbm = cols[2].trim().parse::<f32>().unwrap_or(-90.0);
        let signal = dbm_to_signal_pct(dbm);
        let security = normalize_wpa_security(cols[3].trim());
        let connected = connected_ssid == Some(ssid.as_str());
        let saved = connected || saved_ssids.iter().any(|s| s == &ssid);

        by_ssid
            .entry(ssid.clone())
            .and_modify(|e| {
                if connected {
                    e.connected = true;
                }
                if signal > e.signal {
                    e.signal = signal;
                    e.security = security.clone();
                }
                e.saved |= saved;
            })
            .or_insert(WifiNetwork {
                ssid,
                signal,
                security,
                connected,
                saved,
            });
    }
    finalize_wifi_list(by_ssid)
}

/// Parse `iw dev wlan0 scan` multi-line BSS output.
pub fn parse_iw_scan(
    raw: &str,
    connected_ssid: Option<&str>,
    saved_ssids: &[String],
) -> Vec<WifiNetwork> {
    let mut by_ssid: BTreeMap<String, WifiNetwork> = BTreeMap::new();
    let mut cur_ssid: Option<String> = None;
    let mut cur_signal: u8 = 0;
    let mut cur_sec = "--".to_string();

    let flush = |by_ssid: &mut BTreeMap<String, WifiNetwork>,
                 cur_ssid: &mut Option<String>,
                 cur_signal: &mut u8,
                 cur_sec: &mut String| {
        if let Some(ssid) = cur_ssid.take() {
            if !ssid.is_empty() && !ssid.starts_with("\\x00") {
                let connected = connected_ssid == Some(ssid.as_str());
                let saved = connected || saved_ssids.iter().any(|s| s == &ssid);
                let signal = *cur_signal;
                let security = cur_sec.clone();
                by_ssid
                    .entry(ssid.clone())
                    .and_modify(|e| {
                        if connected {
                            e.connected = true;
                        }
                        if signal > e.signal {
                            e.signal = signal;
                            e.security = security.clone();
                        }
                        e.saved |= saved;
                    })
                    .or_insert(WifiNetwork {
                        ssid,
                        signal,
                        security,
                        connected,
                        saved,
                    });
            }
        }
        *cur_signal = 0;
        *cur_sec = "--".to_string();
    };

    for line in raw.lines() {
        if line.starts_with("BSS ") {
            flush(&mut by_ssid, &mut cur_ssid, &mut cur_signal, &mut cur_sec);
            continue;
        }
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("SSID:") {
            let s = rest.trim();
            if !s.is_empty() {
                cur_ssid = Some(s.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("signal:") {
            let dbm_tok = rest.split_whitespace().next().unwrap_or("-90");
            if let Ok(dbm) = dbm_tok.parse::<f32>() {
                cur_signal = dbm_to_signal_pct(dbm);
            }
        } else if trimmed.starts_with("RSN:") {
            cur_sec = "WPA2".to_string();
        } else if trimmed.starts_with("WPA:") && cur_sec == "--" {
            cur_sec = "WPA".to_string();
        } else if trimmed.contains("SAE") {
            cur_sec = "WPA3".to_string();
        } else if trimmed.starts_with("capability:") && trimmed.contains("Privacy") && cur_sec == "--" {
            cur_sec = "WEP".to_string();
        }
    }
    flush(&mut by_ssid, &mut cur_ssid, &mut cur_signal, &mut cur_sec);
    finalize_wifi_list(by_ssid)
}

fn parse_iw_link_ssid(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("SSID:") {
            let ssid = rest.trim();
            if !ssid.is_empty() {
                return Some(ssid.to_string());
            }
        }
    }
    None
}

/// Parse `ip -4 addr show` or `nmcli -t -f IP4.ADDRESS dev show` output for IPv4 address.
pub fn parse_ipv4_addr(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("IP4.ADDRESS[") {
            if let Some((_, val)) = rest.split_once(':') {
                let ip = val.trim().split('/').next().unwrap_or("").trim();
                if !ip.is_empty() && ip != "127.0.0.1" {
                    return Some(ip.to_string());
                }
            }
        }
        for tok in trimmed.split_whitespace() {
            if let Some((ip, prefix)) = tok.split_once('/') {
                if prefix.parse::<u8>().is_ok()
                    && ip.split('.').count() == 4
                    && ip != "127.0.0.1"
                {
                    return Some(ip.to_string());
                }
            }
        }
    }
    None
}

fn is_mac_only_name(name: &str) -> bool {
    let t = name.trim();
    if t.is_empty() {
        return true;
    }
    let sep_count = t.chars().filter(|&c| c == ':' || c == '-').count();
    sep_count == 5
        && t.len() == 17
        && t.chars()
            .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '-')
}

pub fn parse_bluetoothctl_show_powered(raw: &str) -> (bool, bool) {
    let has_ctrl = raw.contains("Controller ");
    let powered = raw
        .lines()
        .any(|l| l.trim().eq_ignore_ascii_case("Powered: yes"));
    (has_ctrl, powered)
}

/// Parse `bluetoothctl devices` output, filtering nameless/MAC-only noise.
pub fn parse_bluetoothctl_devices(raw: &str) -> Vec<BtDevice> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("Device ") else {
            continue;
        };
        let mut parts = rest.splitn(2, ' ');
        let mac = parts.next().unwrap_or("").trim();
        let name = parts.next().unwrap_or("").trim();
        if mac.is_empty() || is_mac_only_name(name) {
            continue;
        }
        if !out.iter().any(|d: &BtDevice| d.mac == mac) {
            out.push(BtDevice {
                mac: mac.to_string(),
                name: name.to_string(),
                paired: false,
                connected: false,
                trusted: false,
            });
        }
    }
    out
}

fn query_saved_wifi_ssids() -> Vec<String> {
    let Some((ok, raw)) = run_cmd("nmcli", &["-t", "-f", "NAME,TYPE", "connection", "show"]) else {
        return Vec::new();
    };
    if !ok {
        return Vec::new();
    }
    raw.lines()
        .filter_map(|l| {
            let p = split_nmcli_escaped(l.trim());
            if p.len() >= 2 && p[1].contains("wireless") {
                Some(p[0].clone())
            } else {
                None
            }
        })
        .collect()
}

fn query_wpa_networks() -> Vec<(String, String)> {
    let Some((true, raw)) = run_cmd("wpa_cli", &["-i", "wlan0", "list_networks"]) else {
        return Vec::new();
    };
    raw.lines()
        .skip(1)
        .filter_map(|line| {
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() >= 2 {
                let id = cols[0].trim();
                let ssid = cols[1].trim();
                if !id.is_empty() && !ssid.is_empty() {
                    return Some((id.to_string(), ssid.to_string()));
                }
            }
            None
        })
        .collect()
}

fn query_wifi_state() -> WifiStateUpdate {
    if let Some((ok, radio)) = run_cmd("nmcli", &["radio", "wifi"]) {
        if ok {
            let enabled = radio.trim().eq_ignore_ascii_case("enabled");
            let saved = query_saved_wifi_ssids();
            let networks = if enabled {
                let (_, list_raw) = run_cmd(
                    "nmcli",
                    &["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "dev", "wifi", "list"],
                )
                .unwrap_or((false, String::new()));
                parse_nmcli_wifi_list(&list_raw, &saved)
            } else {
                Vec::new()
            };
            let ssid = networks.iter().find(|n| n.connected).map(|n| n.ssid.clone());
            let ip = if ssid.is_some() {
                run_cmd("ip", &["-4", "addr", "show", "wlan0"])
                    .and_then(|(_, raw)| parse_ipv4_addr(&raw))
                    .or_else(|| {
                        run_cmd("nmcli", &["-t", "-f", "IP4.ADDRESS", "dev", "show"])
                            .and_then(|(_, raw)| parse_ipv4_addr(&raw))
                    })
            } else {
                None
            };
            return WifiStateUpdate {
                available: true,
                enabled,
                ssid,
                ip,
                networks,
            };
        }
    }

    // BusyBox BaseOS fallback: sysfs rfkill + ip + wpa_cli / iw
    let has_wlan =
        Path::new("/sys/class/net/wlan0").exists() || Path::new(BASEOS_WIFI_LOAD_BIN).exists();
    if has_wlan {
        let enabled = Path::new("/sys/class/net/wlan0").exists()
            && !is_wlan_rfkill_blocked()
            && is_iface_up("wlan0");
        if !enabled {
            return WifiStateUpdate {
                available: true,
                enabled: false,
                ssid: None,
                ip: None,
                networks: Vec::new(),
            };
        }

        let (_, mut ssid, mut ip) = query_wpa_connected_status();
        if ssid.is_none() {
            ssid = run_cmd("iw", &["dev", "wlan0", "link"])
                .and_then(|(ok, raw)| if ok { parse_iw_link_ssid(&raw) } else { None });
        }
        if ip.is_none() {
            ip = query_wlan_ipv4();
        }

        let saved_ssids: Vec<String> = query_wpa_networks().into_iter().map(|(_, s)| s).collect();
        let mut networks = if run_cmd("wpa_cli", &["-i", "wlan0", "ping"])
            .is_some_and(|(ok, out)| ok && out.trim().eq_ignore_ascii_case("PONG"))
        {
            let _ = run_cmd("wpa_cli", &["-i", "wlan0", "scan"]);
            thread::sleep(Duration::from_millis(400));
            let scan_raw = run_cmd("wpa_cli", &["-i", "wlan0", "scan_results"])
                .map(|(_, s)| s)
                .unwrap_or_default();
            parse_wpa_cli_scan_results(&scan_raw, ssid.as_deref(), &saved_ssids)
        } else {
            Vec::new()
        };

        if networks.is_empty() {
            if let Some((true, raw)) = run_cmd("iw", &["dev", "wlan0", "scan"]) {
                networks = parse_iw_scan(&raw, ssid.as_deref(), &saved_ssids);
            }
        }

        return WifiStateUpdate {
            available: true,
            enabled: true,
            ssid,
            ip,
            networks,
        };
    }

    WifiStateUpdate {
        available: false,
        enabled: false,
        ssid: None,
        ip: None,
        networks: Vec::new(),
    }
}

fn toggle_wifi_radio(on: bool) -> String {
    let arg = if on { "on" } else { "off" };
    if let Some((ok, _)) = run_cmd("nmcli", &["radio", "wifi", arg]) {
        return if ok {
            if on { "Wi-Fi 已开启" } else { "Wi-Fi 已关闭" }.to_string()
        } else {
            "Wi-Fi 开关操作失败".to_string()
        };
    }

    // BusyBox BaseOS fallback
    if on {
        ensure_wlan_interface_loaded();
        set_wlan_rfkill_blocked(false);
        let _ = run_cmd("ip", &["link", "set", "wlan0", "up"]);
        if !is_iface_up("wlan0") || is_wlan_rfkill_blocked() {
            return "Wi-Fi 开启失败".to_string();
        }
        if ensure_wpa_supplicant_running() {
            let saved = query_wpa_networks();
            if !saved.is_empty() {
                let _ = run_cmd("wpa_cli", &["-i", "wlan0", "enable_network", "all"]);
                let _ = run_cmd("wpa_cli", &["-i", "wlan0", "scan"]);
                let _ = run_cmd("wpa_cli", &["-i", "wlan0", "reconnect"]);
                if let Some((ssid, _)) = wait_for_wpa_autoconnect(Duration::from_secs(8)) {
                    return format!("Wi-Fi 已开启 · 已自动连接 {ssid}");
                }
                return "Wi-Fi 已开启（范围内无已保存网络）".to_string();
            }
        }
        "Wi-Fi 已开启".to_string()
    } else {
        let _ = run_cmd("wpa_cli", &["-i", "wlan0", "disconnect"]);
        let _ = run_cmd("ip", &["link", "set", "wlan0", "down"]);
        set_wlan_rfkill_blocked(true);
        if !is_iface_up("wlan0") || is_wlan_rfkill_blocked() {
            "Wi-Fi 已关闭".to_string()
        } else {
            "Wi-Fi 关闭失败".to_string()
        }
    }
}

fn connect_wifi(ssid: &str, password: Option<&str>) -> String {
    // Note: password is NEVER logged or returned in status messages.
    let res = match password {
        Some(pw) if !pw.is_empty() => run_cmd(
            "nmcli",
            &["dev", "wifi", "connect", ssid, "password", pw],
        ),
        _ => run_cmd("nmcli", &["dev", "wifi", "connect", ssid]),
    };
    if let Some((ok, _)) = res {
        return if ok {
            format!("已连接 {ssid}")
        } else {
            format!("连接 {ssid} 失败")
        };
    }

    // BusyBox BaseOS fallback: wpa_supplicant + wpa_cli + udhcpc
    ensure_wlan_interface_loaded();
    set_wlan_rfkill_blocked(false);
    let _ = run_cmd("ip", &["link", "set", "wlan0", "up"]);
    if !ensure_wpa_supplicant_running() {
        return "无法启动 wpa_supplicant".to_string();
    }

    let (net_id, is_existing) = if let Some((existing_id, _)) = query_wpa_networks()
        .into_iter()
        .find(|(_, s)| s == ssid)
    {
        (existing_id, true)
    } else {
        match run_cmd("wpa_cli", &["-i", "wlan0", "add_network"]) {
            Some((true, out)) => (out.trim().to_string(), false),
            _ => return format!("创建 {ssid} 网络配置失败"),
        }
    };

    let quoted_ssid = wpa_quote(ssid);
    let _ = run_cmd(
        "wpa_cli",
        &["-i", "wlan0", "set_network", &net_id, "ssid", &quoted_ssid],
    );
    match password {
        Some(pw) if !pw.is_empty() => {
            let quoted_pw = wpa_quote(pw);
            let _ = run_cmd(
                "wpa_cli",
                &["-i", "wlan0", "set_network", &net_id, "psk", &quoted_pw],
            );
        }
        _ if !is_existing => {
            let _ = run_cmd(
                "wpa_cli",
                &["-i", "wlan0", "set_network", &net_id, "key_mgmt", "NONE"],
            );
        }
        _ => {
            // Reconnecting to an already-saved secured network: preserve stored PSK.
        }
    }
    let _ = run_cmd("wpa_cli", &["-i", "wlan0", "select_network", &net_id]);
    let _ = run_cmd("wpa_cli", &["-i", "wlan0", "enable_network", &net_id]);

    let mut completed = false;
    for _ in 0..14 {
        thread::sleep(Duration::from_millis(500));
        let (ok, _, _) = query_wpa_connected_status();
        if ok {
            completed = true;
            break;
        }
    }

    // Re-enable all saved networks before saving so other remembered Wi-Fi profiles
    // are not left `disabled=1`, and persist to `/data/wpa_supplicant.conf`.
    save_and_persist_wpa_config();

    if completed {
        run_udhcpc_lease();
        format!("已连接 {ssid}")
    } else {
        format!("连接 {ssid} 失败")
    }
}

fn disconnect_wifi() -> String {
    if let Some((ok, _)) = run_cmd("nmcli", &["dev", "disconnect", "wlan0"]) {
        return if ok {
            "已断开 Wi-Fi".to_string()
        } else {
            "断开 Wi-Fi 失败".to_string()
        };
    }
    match run_cmd("wpa_cli", &["-i", "wlan0", "disconnect"]) {
        Some((true, _)) => "已断开 Wi-Fi".to_string(),
        _ => "断开 Wi-Fi 失败".to_string(),
    }
}

fn forget_wifi(ssid: &str) -> String {
    if let Some((ok, _)) = run_cmd("nmcli", &["connection", "delete", "id", ssid]) {
        return if ok {
            format!("已忘记网络 {ssid}")
        } else {
            format!("无法删除网络 {ssid}")
        };
    }
    let mut removed = false;
    for (id, saved_ssid) in query_wpa_networks() {
        if saved_ssid == ssid
            && run_cmd("wpa_cli", &["-i", "wlan0", "remove_network", &id])
                .is_some_and(|(ok, _)| ok)
        {
            removed = true;
        }
    }
    if removed {
        save_and_persist_wpa_config();
        format!("已忘记网络 {ssid}")
    } else {
        format!("无法删除网络 {ssid}")
    }
}

fn query_bt_state(scan: bool) -> BtStateUpdate {
    let Some((ok, show_raw)) = run_cmd("bluetoothctl", &["show"]) else {
        return BtStateUpdate {
            available: false,
            powered: false,
            devices: Vec::new(),
        };
    };
    if !ok {
        return BtStateUpdate {
            available: false,
            powered: false,
            devices: Vec::new(),
        };
    }
    let (has_ctrl, powered) = parse_bluetoothctl_show_powered(&show_raw);
    if !has_ctrl {
        return BtStateUpdate {
            available: false,
            powered: false,
            devices: Vec::new(),
        };
    }
    if scan && powered {
        let _ = run_cmd("bluetoothctl", &["--timeout", "3", "scan", "on"]);
    }
    let dev_raw = run_cmd("bluetoothctl", &["devices"])
        .map(|(_, s)| s)
        .unwrap_or_default();
    let mut devices = parse_bluetoothctl_devices(&dev_raw);
    for dev in &mut devices {
        if let Some((true, info)) = run_cmd("bluetoothctl", &["info", &dev.mac]) {
            dev.paired = info.contains("Paired: yes");
            dev.connected = info.contains("Connected: yes");
            dev.trusted = info.contains("Trusted: yes");
        }
    }
    devices.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.paired.cmp(&a.paired))
            .then_with(|| a.name.cmp(&b.name))
    });
    BtStateUpdate {
        available: true,
        powered,
        devices,
    }
}

fn toggle_bt_power(on: bool) -> String {
    let arg = if on { "on" } else { "off" };
    match run_cmd("bluetoothctl", &["power", arg]) {
        Some((true, _)) => if on { "蓝牙已开启" } else { "蓝牙已关闭" }.to_string(),
        Some((false, _)) => "蓝牙开关操作失败".to_string(),
        None => BT_UNSUPPORTED_MSG.to_string(),
    }
}

fn connect_bt_device(mac: &str) -> String {
    let _ = run_cmd("bluetoothctl", &["pair", mac]);
    let _ = run_cmd("bluetoothctl", &["trust", mac]);
    match run_cmd("bluetoothctl", &["connect", mac]) {
        Some((true, _)) => "蓝牙设备已连接".to_string(),
        Some((false, _)) => "蓝牙连接失败".to_string(),
        None => BT_UNSUPPORTED_MSG.to_string(),
    }
}

fn disconnect_bt_device(mac: &str) -> String {
    match run_cmd("bluetoothctl", &["disconnect", mac]) {
        Some((true, _)) => "蓝牙设备已断开".to_string(),
        Some((false, _)) => "蓝牙断开失败".to_string(),
        None => BT_UNSUPPORTED_MSG.to_string(),
    }
}

fn remove_bt_device(mac: &str) -> String {
    match run_cmd("bluetoothctl", &["remove", mac]) {
        Some((true, _)) => "已移除蓝牙设备".to_string(),
        Some((false, _)) => "移除蓝牙设备失败".to_string(),
        None => BT_UNSUPPORTED_MSG.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_wpa_conf_strips_disabled_and_ensures_headers() {
        let raw = "\
network={
\tssid=\"Home5G\"
\tpsk=\"secret1\"
\tdisabled=1
}
network={
\tssid=\"Office\"
\tpsk=\"secret2\"
\tdisabled = 1
}
";
        let clean = sanitize_wpa_conf_for_autoconnect(raw);
        assert!(clean.contains("ctrl_interface=/run/wpa_supplicant"));
        assert!(clean.contains("update_config=1"));
        assert!(clean.contains("ssid=\"Home5G\""));
        assert!(clean.contains("ssid=\"Office\""));
        assert!(!clean.contains("disabled=1"));
        assert!(!clean.contains("disabled = 1"));
    }

    #[test]
    fn persist_wpa_conf_syncs_and_sanitizes_to_data_file() {
        let dir = std::env::temp_dir().join(format!("fluxui_wpa_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let run_conf = dir.join("run_wpa.conf");
        let data_conf = dir.join("data_wpa.conf");

        fs::write(
            &run_conf,
            "ctrl_interface=/run/wpa_supplicant\nupdate_config=1\nnetwork={\n\tssid=\"A\"\n\tdisabled=1\n}\nnetwork={\n\tssid=\"B\"\n}\n",
        )
        .unwrap();

        assert!(persist_wpa_conf_from(&run_conf, &data_conf));
        let persisted = fs::read_to_string(&data_conf).unwrap();
        assert!(persisted.contains("ssid=\"A\""));
        assert!(persisted.contains("ssid=\"B\""));
        assert!(!persisted.contains("disabled=1"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn nmcli_wifi_parser_handles_cjk_dedup_and_sorting() {
        let raw = "\
 :Pocket\\:5G:45:WPA2
*:客厅Wi-Fi:78:WPA2
 :客厅Wi-Fi:62:WPA2
 :OpenNet:90:--
 :--:88:WPA2
";
        let saved = vec!["OpenNet".to_string()];
        let list = parse_nmcli_wifi_list(raw, &saved);
        assert_eq!(list.len(), 3);
        // Connected first, then sorted by signal desc
        assert_eq!(list[0].ssid, "客厅Wi-Fi");
        assert!(list[0].connected);
        assert_eq!(list[0].signal, 78);
        assert_eq!(list[1].ssid, "OpenNet");
        assert!(!list[1].is_secured());
        assert!(list[1].saved);
        assert_eq!(list[2].ssid, "Pocket:5G");
        assert!(list[2].is_secured());
    }

    #[test]
    fn parse_iface_flags_up_checks_iff_up_bit() {
        assert!(parse_iface_flags_up("0x1003\n"));
        assert!(!parse_iface_flags_up("0x1002\n"));
        assert!(parse_iface_flags_up("0x1"));
        assert!(!parse_iface_flags_up("0x0"));
        assert!(!parse_iface_flags_up("invalid"));
    }

    #[test]
    fn wpa_cli_scan_results_parser_dedups_and_normalizes() {
        let raw = "\
bssid / frequency / signal level / flags / ssid
aa:bb:cc:dd:ee:01\t5180\t-52\t[WPA2-PSK-CCMP][ESS]\tPocketHome
aa:bb:cc:dd:ee:02\t2412\t-70\t[WPA2-PSK-CCMP][ESS]\tPocketHome
aa:bb:cc:dd:ee:03\t2437\t-60\t[ESS]\tCafeFree
aa:bb:cc:dd:ee:04\t5200\t-48\t[WPA2-SAE-CCMP][ESS]\tOffice5G
";
        let saved = vec!["CafeFree".to_string()];
        let list = parse_wpa_cli_scan_results(raw, Some("PocketHome"), &saved);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].ssid, "PocketHome");
        assert!(list[0].connected);
        assert_eq!(list[0].signal, 96);
        assert_eq!(list[0].security, "WPA2");
        assert_eq!(list[1].ssid, "Office5G");
        assert_eq!(list[1].security, "WPA3");
        assert_eq!(list[2].ssid, "CafeFree");
        assert!(!list[2].is_secured());
        assert!(list[2].saved);
    }

    #[test]
    fn iw_scan_parser_handles_bss_blocks_and_security() {
        let raw = "\
BSS 11:22:33:44:55:66(on wlan0)
\tsignal: -55.00 dBm
\tcapability: ESS Privacy (0x0411)
\tSSID: Studio5G
\tRSN:\t * Version: 1
BSS aa:bb:cc:dd:ee:ff(on wlan0)
\tsignal: -42.00 dBm
\tcapability: ESS (0x0401)
\tSSID: GuestOpen
BSS 77:88:99:aa:bb:cc(on wlan0)
\tsignal: -72.00 dBm
\tSSID: Studio5G
\tRSN:\t * Version: 1
";
        let list = parse_iw_scan(raw, Some("Studio5G"), &[]);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].ssid, "Studio5G");
        assert!(list[0].connected);
        assert_eq!(list[0].signal, 90);
        assert_eq!(list[0].security, "WPA2");
        assert_eq!(list[1].ssid, "GuestOpen");
        assert!(!list[1].is_secured());
        assert_eq!(list[1].signal, 100);
    }

    #[test]
    fn ipv4_parser_handles_ip_and_nmcli_formats() {
        assert_eq!(
            parse_ipv4_addr("2: wlan0    inet 192.168.1.42/24 brd 192.168.1.255 scope global wlan0"),
            Some("192.168.1.42".to_string())
        );
        assert_eq!(
            parse_ipv4_addr("IP4.ADDRESS[1]:10.0.0.8/24"),
            Some("10.0.0.8".to_string())
        );
        assert_eq!(parse_ipv4_addr("1: lo    inet 127.0.0.1/8"), None);
    }

    #[test]
    fn bluetoothctl_parser_filters_mac_noise() {
        let show = "Controller 11:22:33:44:55:66 (public)\n\tPowered: yes\n";
        assert_eq!(parse_bluetoothctl_show_powered(show), (true, true));
        assert_eq!(
            parse_bluetoothctl_show_powered("No default controller available"),
            (false, false)
        );

        let devs = "\
Device AA:BB:CC:DD:EE:FF AA-BB-CC-DD-EE-FF
Device 12:34:56:78:9A:BC Sony WH-1000XM5
Device 12:34:56:78:9A:BC Sony WH-1000XM5
Device 98:76:54:32:10:FE 8BitDo Pro 2
";
        let parsed = parse_bluetoothctl_devices(devs);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "Sony WH-1000XM5");
        assert_eq!(parsed[1].name, "8BitDo Pro 2");
    }
}
