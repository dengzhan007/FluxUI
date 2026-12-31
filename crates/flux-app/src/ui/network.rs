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

const BASEOS_WIFI_LOAD_BIN: &str = "/usr/sbin/fluxos-wifi-load";
const BASEOS_WIFI_DISABLED_FLAG_PATH: &str = "/data/wifi-disabled";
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
pub struct SavedWifiNetwork {
    pub ssid: String,
    pub secured: bool,
    pub connected: bool,
    pub in_range: bool,
    pub signal: u8,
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
    pub saved_networks: Vec<SavedWifiNetwork>,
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
    saved_networks: Vec<SavedWifiNetwork>,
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
                        persist_wifi_disabled_state(!on);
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
                        persist_wifi_disabled_state(false);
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
                    self.snapshot.saved_networks = w.saved_networks;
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

/// Persist user's explicit Wi-Fi OFF state in `/data/wifi-disabled` so BaseOS boot scripts
/// (`baseos-wifi-load` / `baseos-wifi-connect`) keep Wi-Fi off across reboots.
pub fn set_wifi_disabled_flag_at(path: &Path, disabled: bool) -> bool {
    if disabled {
        if let Some(parent) = path.parent() {
            if !parent.is_dir() {
                return false;
            }
        }
        fs::write(path, "1\n").is_ok()
    } else {
        match fs::remove_file(path) {
            Ok(()) => true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
            Err(_) => false,
        }
    }
}

fn persist_wifi_disabled_state(disabled: bool) {
    let _ = set_wifi_disabled_flag_at(Path::new(BASEOS_WIFI_DISABLED_FLAG_PATH), disabled);
}

fn ensure_wlan_interface_loaded() {
    if !Path::new("/sys/class/net/wlan0").exists() && Path::new(BASEOS_WIFI_LOAD_BIN).exists() {
        let _ = run_cmd(BASEOS_WIFI_LOAD_BIN, &["--driver-only"]);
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

/// Decode `wpa_cli` / `wpa_supplicant` escaped SSID bytes (e.g. `\xe5\xae\xa2\xe5\x8e\x85`, `\"`, `\\`).
pub fn decode_wpa_escaped_bytes(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'x' | b'X' if i + 3 < bytes.len() => {
                    if let (Some(hi), Some(lo)) = (
                        (bytes[i + 2] as char).to_digit(16),
                        (bytes[i + 3] as char).to_digit(16),
                    ) {
                        out.push(((hi << 4) | lo) as u8);
                        i += 4;
                        continue;
                    }
                }
                b'\\' => {
                    out.push(b'\\');
                    i += 2;
                    continue;
                }
                b'"' => {
                    out.push(b'"');
                    i += 2;
                    continue;
                }
                b'n' => {
                    out.push(b'\n');
                    i += 2;
                    continue;
                }
                b'r' => {
                    out.push(b'\r');
                    i += 2;
                    continue;
                }
                b't' => {
                    out.push(b'\t');
                    i += 2;
                    continue;
                }
                b'e' => {
                    out.push(0x1b);
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Decode an `ssid=...` value from `wpa_supplicant.conf` (supports quoted strings with escapes
/// and unquoted even-length hex UTF-8 strings written by `wpa_supplicant save_config`).
pub fn decode_wpa_conf_ssid(val: &str) -> Option<String> {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let decoded = decode_wpa_escaped_bytes(&trimmed[1..trimmed.len() - 1]);
        return (!decoded.is_empty()).then_some(decoded);
    }
    if trimmed.len() >= 2
        && trimmed.len() % 2 == 0
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let mut bytes = Vec::with_capacity(trimmed.len() / 2);
        let raw = trimmed.as_bytes();
        let mut i = 0;
        while i < raw.len() {
            let hi = (raw[i] as char).to_digit(16)?;
            let lo = (raw[i + 1] as char).to_digit(16)?;
            bytes.push(((hi << 4) | lo) as u8);
            i += 2;
        }
        let decoded = String::from_utf8_lossy(&bytes).into_owned();
        return (!decoded.is_empty()).then_some(decoded);
    }
    Some(trimmed.to_string())
}

fn strip_wpa_conf_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_quotes {
            escaped = true;
        } else if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch == '#' && !in_quotes {
            return &line[..idx];
        }
    }
    line
}

fn is_wpa_network_block_start(trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix("network") else {
        return false;
    };
    let rest = rest.trim_start();
    let Some(rest) = rest.strip_prefix('=') else {
        return false;
    };
    rest.trim_start().starts_with('{')
}

/// Parse saved `(ssid, secured)` entries directly from a `wpa_supplicant.conf` payload.
pub fn parse_wpa_conf_saved_networks(raw: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut in_block = false;
    let mut cur_ssid: Option<String> = None;
    let mut cur_secured = false;

    for line in raw.lines() {
        let code = strip_wpa_conf_comment(line).trim();
        if code.is_empty() {
            continue;
        }
        if !in_block {
            if is_wpa_network_block_start(code) {
                in_block = true;
                cur_ssid = None;
                cur_secured = false;
                if code.ends_with('}') {
                    in_block = false;
                }
            }
            continue;
        }

        if code == "}" || code.starts_with('}') {
            if let Some(ssid) = cur_ssid.take() {
                if let Some(existing) = out.iter_mut().find(|(s, _)| s == &ssid) {
                    existing.1 |= cur_secured;
                } else {
                    out.push((ssid, cur_secured));
                }
            }
            in_block = false;
            continue;
        }

        if let Some((k, v)) = code.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            match key {
                "ssid" => {
                    cur_ssid = decode_wpa_conf_ssid(val);
                }
                "psk" | "sae_password" | "wep_key0" | "wep_key1" | "wep_key2" | "wep_key3" => {
                    if !val.is_empty() {
                        cur_secured = true;
                    }
                }
                "key_mgmt" => {
                    if !val.eq_ignore_ascii_case("NONE") {
                        cur_secured = true;
                    }
                }
                _ => {}
            }
        }
    }

    out
}

/// Remove every `network={ ... }` block matching `target_ssid` from a `wpa_supplicant.conf` string.
pub fn remove_ssid_from_wpa_conf(raw: &str, target_ssid: &str) -> (String, bool) {
    let mut kept_lines: Vec<String> = Vec::new();
    let mut in_block = false;
    let mut block_lines: Vec<String> = Vec::new();
    let mut block_ssid: Option<String> = None;
    let mut removed = false;

    for line in raw.lines() {
        let code = strip_wpa_conf_comment(line).trim();
        if !in_block {
            if is_wpa_network_block_start(code) {
                in_block = true;
                block_lines.clear();
                block_ssid = None;
                block_lines.push(line.to_string());
                if code.ends_with('}') {
                    kept_lines.extend(block_lines.drain(..));
                    in_block = false;
                }
            } else {
                kept_lines.push(line.to_string());
            }
            continue;
        }

        block_lines.push(line.to_string());
        if let Some((k, v)) = code.split_once('=') {
            if k.trim() == "ssid" {
                block_ssid = decode_wpa_conf_ssid(v.trim());
            }
        }
        if code == "}" || code.starts_with('}') {
            if block_ssid.as_deref() == Some(target_ssid) {
                removed = true;
            } else {
                kept_lines.extend(block_lines.drain(..));
            }
            block_lines.clear();
            block_ssid = None;
            in_block = false;
        }
    }
    if in_block {
        kept_lines.extend(block_lines);
    }

    let joined = kept_lines.join("\n");
    (sanitize_wpa_conf_for_autoconnect(&joined), removed)
}

fn remove_ssid_from_wpa_conf_file(path: &Path, target_ssid: &str, restrict_mode: bool) -> bool {
    let Ok(raw) = fs::read_to_string(path) else {
        return false;
    };
    let (updated, removed) = remove_ssid_from_wpa_conf(&raw, target_ssid);
    if !removed {
        return false;
    }
    if fs::write(path, &updated).is_ok() {
        #[cfg(unix)]
        if restrict_mode {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
        return true;
    }
    false
}

/// Ensure runtime `wpa_supplicant.conf` is synchronized from persistent `/data/wpa_supplicant.conf`
/// (with `disabled=1` stripped) before starting or reconfiguring `wpa_supplicant`.
pub fn sync_wpa_conf_for_runtime(data_conf: &Path, run_conf: &Path) -> bool {
    if let Ok(data_raw) = fs::read_to_string(data_conf) {
        let clean = sanitize_wpa_conf_for_autoconnect(&data_raw);
        if let Some(parent) = run_conf.parent() {
            if parent.is_dir() && fs::write(run_conf, &clean).is_ok() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(run_conf, fs::Permissions::from_mode(0o600));
                }
                return true;
            }
        }
        return false;
    }
    if run_conf.exists() {
        return persist_wpa_conf_from(run_conf, data_conf);
    }
    if let Some(parent) = run_conf.parent() {
        if parent.is_dir() && fs::write(run_conf, WPA_DEFAULT_HEADER).is_ok() {
            return true;
        }
    }
    false
}

fn read_saved_networks_from_conf_files() -> Vec<(String, bool)> {
    let mut entries: Vec<(String, bool)> = Vec::new();
    for path in [
        BASEOS_WPA_DATA_CONF_PATH,
        BASEOS_WPA_RUN_CONF_PATH,
        FLUXUI_WPA_FALLBACK_CONF_PATH,
    ] {
        if let Ok(raw) = fs::read_to_string(path) {
            for (ssid, secured) in parse_wpa_conf_saved_networks(&raw) {
                if let Some(existing) = entries.iter_mut().find(|(s, _)| s == &ssid) {
                    existing.1 |= secured;
                } else {
                    entries.push((ssid, secured));
                }
            }
        }
    }
    entries
}

/// Merge saved Wi-Fi entries with live scan results and active connection status.
pub fn build_saved_wifi_list(
    saved_entries: &[(String, bool)],
    scanned: &[WifiNetwork],
    connected_ssid: Option<&str>,
) -> Vec<SavedWifiNetwork> {
    let mut by_ssid: BTreeMap<String, SavedWifiNetwork> = BTreeMap::new();
    for (ssid, secured) in saved_entries {
        if ssid.trim().is_empty() {
            continue;
        }
        let scan_match = scanned.iter().find(|n| n.ssid == *ssid);
        let connected =
            connected_ssid == Some(ssid.as_str()) || scan_match.is_some_and(|n| n.connected);
        let in_range = connected || scan_match.is_some();
        let signal = scan_match.map(|n| n.signal).unwrap_or(0);
        let is_secured = scan_match.map(|n| n.is_secured()).unwrap_or(*secured);

        by_ssid
            .entry(ssid.clone())
            .and_modify(|e| {
                e.secured |= is_secured;
                e.connected |= connected;
                e.in_range |= in_range;
                e.signal = e.signal.max(signal);
            })
            .or_insert(SavedWifiNetwork {
                ssid: ssid.clone(),
                secured: is_secured,
                connected,
                in_range,
                signal,
            });
    }

    let mut list: Vec<SavedWifiNetwork> = by_ssid.into_values().collect();
    list.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.in_range.cmp(&a.in_range))
            .then_with(|| b.signal.cmp(&a.signal))
            .then_with(|| a.ssid.cmp(&b.ssid))
    });
    list
}

fn active_wpa_conf_path() -> &'static str {
    let run_path = Path::new(BASEOS_WPA_RUN_CONF_PATH);
    let data_path = Path::new(BASEOS_WPA_DATA_CONF_PATH);
    if Path::new("/run").is_dir() {
        if run_path.exists() || sync_wpa_conf_for_runtime(data_path, run_path) {
            return BASEOS_WPA_RUN_CONF_PATH;
        }
    }
    if !Path::new(FLUXUI_WPA_FALLBACK_CONF_PATH).exists() {
        let initial = fs::read_to_string(data_path)
            .map(|s| sanitize_wpa_conf_for_autoconnect(&s))
            .unwrap_or_else(|_| WPA_DEFAULT_HEADER.to_string());
        let _ = fs::write(FLUXUI_WPA_FALLBACK_CONF_PATH, initial);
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
            let decoded = decode_wpa_escaped_bytes(v.trim());
            if !decoded.is_empty() {
                ssid = Some(decoded);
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
    let start = Instant::now();
    let deadline = start + max_wait;
    let mut retried_scan = false;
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
        // `aic8800_fdrv` occasionally misses the initial scan right after rfkill unblock;
        // issue a single mid-wait scan + reconnect retry.
        if !retried_scan && start.elapsed() >= Duration::from_secs(4) {
            let _ = run_cmd("wpa_cli", &["-i", "wlan0", "enable_network", "all"]);
            let _ = run_cmd("wpa_cli", &["-i", "wlan0", "scan"]);
            let _ = run_cmd("wpa_cli", &["-i", "wlan0", "reconnect"]);
            retried_scan = true;
        }
        thread::sleep(Duration::from_millis(400));
    }
    None
}

fn query_wpa_state_name() -> Option<String> {
    let (_, status) = run_cmd("wpa_cli", &["-i", "wlan0", "status"])?;
    for line in status.lines() {
        if let Some(v) = line.trim().strip_prefix("wpa_state=") {
            let state = v.trim();
            if !state.is_empty() {
                return Some(state.to_string());
            }
        }
    }
    None
}

fn wpa_supplicant_is_alive() -> bool {
    run_cmd("wpa_cli", &["-i", "wlan0", "ping"])
        .is_some_and(|(ok, out)| ok && out.trim().eq_ignore_ascii_case("PONG"))
}

fn stop_wpa_supplicant_cleanly() {
    let _ = run_cmd("wpa_cli", &["-i", "wlan0", "terminate"]);
    for _ in 0..10 {
        thread::sleep(Duration::from_millis(100));
        if !wpa_supplicant_is_alive() {
            break;
        }
    }
}

fn ensure_wpa_supplicant_running() -> bool {
    if wpa_supplicant_is_alive() {
        return true;
    }
    let _ = fs::create_dir_all(BASEOS_WPA_CTRL_DIR);
    let conf_path = active_wpa_conf_path();
    let _ = run_cmd("wpa_supplicant", &["-B", "-i", "wlan0", "-c", conf_path]);
    for _ in 0..12 {
        thread::sleep(Duration::from_millis(200));
        if wpa_supplicant_is_alive() {
            return true;
        }
    }
    false
}

/// Bring up `wlan0`, settle the `aic8800_fdrv` radio, sync `/data/wpa_supplicant.conf` into
/// `/run/wpa_supplicant.conf`, and make sure `wpa_supplicant` has cleanly loaded all saved
/// networks without getting stuck in a stale `INTERFACE_DISABLED` state.
/// Returns `Ok(has_saved_networks)` on success.
fn bring_up_wifi_and_sync_wpa() -> Result<bool, String> {
    let was_off = !is_wifi_radio_enabled();
    ensure_wlan_interface_loaded();
    set_wlan_rfkill_blocked(false);
    let _ = run_cmd("ip", &["link", "set", "wlan0", "up"]);
    thread::sleep(Duration::from_millis(350));

    let mut ready = is_iface_up("wlan0") && !is_wlan_rfkill_blocked();
    if !ready {
        for _ in 0..6 {
            thread::sleep(Duration::from_millis(150));
            if is_iface_up("wlan0") && !is_wlan_rfkill_blocked() {
                ready = true;
                break;
            }
        }
    }
    if !ready {
        return Err("Wi-Fi 开启失败".to_string());
    }

    // Match `baseos-wifi-connect`: when waking from an OFF state, cleanly restart any stale
    // `wpa_supplicant` daemon so `aic8800_fdrv` does not miss the first `select_network` / scan
    // while transitioning out of `INTERFACE_DISABLED`.
    if was_off && wpa_supplicant_is_alive() {
        stop_wpa_supplicant_cleanly();
    }

    let _ = sync_wpa_conf_for_runtime(
        Path::new(BASEOS_WPA_DATA_CONF_PATH),
        Path::new(BASEOS_WPA_RUN_CONF_PATH),
    );

    if !ensure_wpa_supplicant_running() {
        return Err("无法启动 Wi-Fi 服务 (wpa_supplicant)".to_string());
    }

    if !was_off {
        let _ = run_cmd("wpa_cli", &["-i", "wlan0", "reconfigure"]);
    }

    for _ in 0..10 {
        if query_wpa_state_name().as_deref() != Some("INTERFACE_DISABLED") {
            break;
        }
        thread::sleep(Duration::from_millis(150));
    }

    let mut live_saved = query_wpa_networks();
    if live_saved.is_empty() && !read_saved_networks_from_conf_files().is_empty() {
        stop_wpa_supplicant_cleanly();
        let _ = sync_wpa_conf_for_runtime(
            Path::new(BASEOS_WPA_DATA_CONF_PATH),
            Path::new(BASEOS_WPA_RUN_CONF_PATH),
        );
        if !ensure_wpa_supplicant_running() {
            return Err("无法重启 Wi-Fi 服务 (wpa_supplicant)".to_string());
        }
        live_saved = query_wpa_networks();
    }

    Ok(!live_saved.is_empty())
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

    let mut guard = AutoWifiGuard {
        turned_on_by_us: was_off,
        connected_ssid: None,
        restored: false,
    };

    let suffix = if was_off { "（已自动关闭 Wi-Fi）" } else { "" };
    let has_saved = match bring_up_wifi_and_sync_wpa() {
        Ok(v) => v,
        Err(e) => return Err(format!("{e}{suffix}")),
    };
    if !has_saved {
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
            .then_with(|| b.saved.cmp(&a.saved))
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
        let raw_ssid = cols[4].trim();
        if raw_ssid.is_empty() || raw_ssid.starts_with("\\x00") {
            continue;
        }
        let ssid = decode_wpa_escaped_bytes(raw_ssid);
        if ssid.is_empty() {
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
                let ssid = decode_wpa_escaped_bytes(cols[1].trim());
                if !id.is_empty() && !ssid.is_empty() {
                    return Some((id.to_string(), ssid));
                }
            }
            None
        })
        .collect()
}

fn collect_all_saved_wpa_entries() -> Vec<(String, bool)> {
    let mut entries = read_saved_networks_from_conf_files();
    for (_, ssid) in query_wpa_networks() {
        if !entries.iter().any(|(s, _)| s == &ssid) {
            entries.push((ssid, true));
        }
    }
    entries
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
            let saved_entries: Vec<(String, bool)> =
                saved.iter().map(|s| (s.clone(), true)).collect();
            let saved_networks =
                build_saved_wifi_list(&saved_entries, &networks, ssid.as_deref());
            return WifiStateUpdate {
                available: true,
                enabled,
                ssid,
                ip,
                networks,
                saved_networks,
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
            let saved_entries = read_saved_networks_from_conf_files();
            let saved_networks = build_saved_wifi_list(&saved_entries, &[], None);
            return WifiStateUpdate {
                available: true,
                enabled: false,
                ssid: None,
                ip: None,
                networks: Vec::new(),
                saved_networks,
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

        let saved_entries = collect_all_saved_wpa_entries();
        let saved_ssids: Vec<String> = saved_entries.iter().map(|(s, _)| s.clone()).collect();
        let mut networks = if run_cmd("wpa_cli", &["-i", "wlan0", "ping"])
            .is_some_and(|(ok, out)| ok && out.trim().eq_ignore_ascii_case("PONG"))
        {
            let _ = run_cmd("wpa_cli", &["-i", "wlan0", "scan"]);
            thread::sleep(Duration::from_millis(450));
            let scan_raw = run_cmd("wpa_cli", &["-i", "wlan0", "scan_results"])
                .map(|(_, s)| s)
                .unwrap_or_default();
            let mut parsed = parse_wpa_cli_scan_results(&scan_raw, ssid.as_deref(), &saved_ssids);
            if parsed.is_empty() {
                thread::sleep(Duration::from_millis(400));
                let retry_raw = run_cmd("wpa_cli", &["-i", "wlan0", "scan_results"])
                    .map(|(_, s)| s)
                    .unwrap_or_default();
                parsed = parse_wpa_cli_scan_results(&retry_raw, ssid.as_deref(), &saved_ssids);
            }
            parsed
        } else {
            Vec::new()
        };

        if networks.is_empty() {
            if let Some((true, raw)) = run_cmd("iw", &["dev", "wlan0", "scan"]) {
                networks = parse_iw_scan(&raw, ssid.as_deref(), &saved_ssids);
            }
        }

        let saved_networks = build_saved_wifi_list(&saved_entries, &networks, ssid.as_deref());
        return WifiStateUpdate {
            available: true,
            enabled: true,
            ssid,
            ip,
            networks,
            saved_networks,
        };
    }

    WifiStateUpdate {
        available: false,
        enabled: false,
        ssid: None,
        ip: None,
        networks: Vec::new(),
        saved_networks: Vec::new(),
    }
}

fn toggle_wifi_radio(on: bool) -> String {
    let arg = if on { "on" } else { "off" };
    if let Some((ok, _)) = run_cmd("nmcli", &["radio", "wifi", arg]) {
        if ok && on {
            let _ = run_cmd("nmcli", &["dev", "wifi", "rescan"]);
        }
        return if ok {
            if on { "Wi-Fi 已开启" } else { "Wi-Fi 已关闭" }.to_string()
        } else {
            "Wi-Fi 开关操作失败".to_string()
        };
    }

    // BusyBox BaseOS fallback
    if on {
        match bring_up_wifi_and_sync_wpa() {
            Ok(true) => {
                let _ = run_cmd("wpa_cli", &["-i", "wlan0", "enable_network", "all"]);
                let _ = run_cmd("wpa_cli", &["-i", "wlan0", "scan"]);
                let _ = run_cmd("wpa_cli", &["-i", "wlan0", "reconnect"]);
                if let Some((ssid, ip)) = wait_for_wpa_autoconnect(Duration::from_secs(12)) {
                    return match ip {
                        Some(ip) => format!("Wi-Fi 已开启 · 已自动连接 {ssid} ({ip})"),
                        None => format!("Wi-Fi 已开启 · 已自动连接 {ssid}"),
                    };
                }
                "Wi-Fi 已开启（范围内无已保存网络）".to_string()
            }
            Ok(false) => "Wi-Fi 已开启".to_string(),
            Err(e) => e,
        }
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
    if let Err(e) = bring_up_wifi_and_sync_wpa() {
        return e;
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

    if !is_existing {
        let quoted_ssid = wpa_quote(ssid);
        let _ = run_cmd(
            "wpa_cli",
            &["-i", "wlan0", "set_network", &net_id, "ssid", &quoted_ssid],
        );
    }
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
            // Reconnecting to an already-saved secured network: preserve stored SSID/PSK.
        }
    }
    let _ = run_cmd("wpa_cli", &["-i", "wlan0", "select_network", &net_id]);
    let _ = run_cmd("wpa_cli", &["-i", "wlan0", "enable_network", &net_id]);
    let _ = run_cmd("wpa_cli", &["-i", "wlan0", "scan"]);
    let _ = run_cmd("wpa_cli", &["-i", "wlan0", "reconnect"]);

    let start = Instant::now();
    let deadline = start + Duration::from_secs(12);
    let mut retried = false;
    let mut completed = false;
    let mut wpa_ip_opt = None;
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(450));
        let (ok, cur_ssid, wpa_ip) = query_wpa_connected_status();
        if ok && cur_ssid.as_deref() == Some(ssid) {
            completed = true;
            wpa_ip_opt = wpa_ip;
            break;
        }
        if !retried && start.elapsed() >= Duration::from_secs(4) {
            let st = query_wpa_state_name().unwrap_or_default();
            if !matches!(
                st.as_str(),
                "ASSOCIATING" | "ASSOCIATED" | "4WAY_HANDSHAKE" | "GROUP_HANDSHAKE"
            ) {
                let _ = run_cmd("wpa_cli", &["-i", "wlan0", "select_network", &net_id]);
                let _ = run_cmd("wpa_cli", &["-i", "wlan0", "enable_network", &net_id]);
                let _ = run_cmd("wpa_cli", &["-i", "wlan0", "scan"]);
                let _ = run_cmd("wpa_cli", &["-i", "wlan0", "reconnect"]);
            }
            retried = true;
        }
    }

    if !completed && !is_existing {
        // Avoid polluting saved Wi-Fi list with a failed new/wrong-password profile.
        let _ = run_cmd("wpa_cli", &["-i", "wlan0", "remove_network", &net_id]);
    }

    // Re-enable all saved networks before saving so other remembered Wi-Fi profiles
    // are not left `disabled=1`, and persist to `/data/wpa_supplicant.conf`.
    save_and_persist_wpa_config();

    if completed {
        let mut ip = wpa_ip_opt.or_else(query_wlan_ipv4);
        if ip.is_none() {
            run_udhcpc_lease();
            ip = query_wlan_ipv4();
        }
        match ip {
            Some(ip) => format!("已连接 {ssid} ({ip})"),
            None => format!("已连接 {ssid}"),
        }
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

    let mut removed_cli = false;
    for (id, saved_ssid) in query_wpa_networks() {
        if saved_ssid == ssid
            && run_cmd("wpa_cli", &["-i", "wlan0", "remove_network", &id])
                .is_some_and(|(ok, _)| ok)
        {
            removed_cli = true;
        }
    }
    if removed_cli {
        save_and_persist_wpa_config();
    }

    // Also remove directly from persistent & runtime conf files so forgetting works
    // reliably even when Wi-Fi is OFF or wpa_supplicant is not running.
    let removed_run =
        remove_ssid_from_wpa_conf_file(Path::new(BASEOS_WPA_RUN_CONF_PATH), ssid, false);
    let removed_data =
        remove_ssid_from_wpa_conf_file(Path::new(BASEOS_WPA_DATA_CONF_PATH), ssid, true);
    let removed_fallback =
        remove_ssid_from_wpa_conf_file(Path::new(FLUXUI_WPA_FALLBACK_CONF_PATH), ssid, false);

    if (removed_run || removed_data) && !removed_cli {
        let _ = run_cmd("wpa_cli", &["-i", "wlan0", "reconfigure"]);
    }

    if removed_cli || removed_run || removed_data || removed_fallback {
        format!("已忘记网络 {ssid}")
    } else {
        format!("未找到已保存网络 {ssid}")
    }
}

fn query_bt_state(scan: bool) -> BtStateUpdate {
    let has_fluxos_bt = Path::new("/usr/sbin/fluxos-bt-load").exists();
    let mut show_res = run_cmd("bluetoothctl", &["show"]);
    let needs_start = match &show_res {
        Some((true, raw)) => !parse_bluetoothctl_show_powered(raw).0,
        _ => true,
    };
    if needs_start && has_fluxos_bt {
        let _ = run_cmd("/usr/sbin/fluxos-bt-load", &[]);
        show_res = run_cmd("bluetoothctl", &["show"]);
    }
    let Some((ok, show_raw)) = show_res else {
        return BtStateUpdate {
            available: has_fluxos_bt,
            powered: false,
            devices: Vec::new(),
        };
    };
    if !ok {
        return BtStateUpdate {
            available: has_fluxos_bt,
            powered: false,
            devices: Vec::new(),
        };
    }
    let (has_ctrl, powered) = parse_bluetoothctl_show_powered(&show_raw);
    if !has_ctrl {
        return BtStateUpdate {
            available: has_fluxos_bt,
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
        // Saved networks sort ahead of unsaved neighbor networks
        assert_eq!(list[1].ssid, "CafeFree");
        assert!(!list[1].is_secured());
        assert!(list[1].saved);
        assert_eq!(list[2].ssid, "Office5G");
        assert_eq!(list[2].security, "WPA3");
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

    #[test]
    fn decode_wpa_ssid_handles_quoted_escaped_and_hex_cjk() {
        assert_eq!(
            decode_wpa_conf_ssid("\"Home5G\""),
            Some("Home5G".to_string())
        );
        // UTF-8 hex for "客厅Wi-Fi"
        assert_eq!(
            decode_wpa_conf_ssid("e5aea2e58e8557692d4669"),
            Some("客厅Wi-Fi".to_string())
        );
        // wpa_cli \xHH escaped UTF-8 for "客厅"
        assert_eq!(
            decode_wpa_escaped_bytes("\\xe5\\xae\\xa2\\xe5\\x8e\\x855G"),
            "客厅5G"
        );
    }

    #[test]
    fn parse_and_remove_wpa_conf_saved_networks_works_offline() {
        let raw = "\
ctrl_interface=/run/wpa_supplicant
update_config=1

network={
\tssid=\"Home5G\"
\tpsk=\"secret123\"
\tdisabled=1
}

network={
\tssid=e5aea2e58e8557692d4669
\tpsk=\"cjkpass\"
}

network={
\tssid=\"CafeOpen\"
\tkey_mgmt=NONE
}
";
        let parsed = parse_wpa_conf_saved_networks(raw);
        assert_eq!(
            parsed,
            vec![
                ("Home5G".to_string(), true),
                ("客厅Wi-Fi".to_string(), true),
                ("CafeOpen".to_string(), false),
            ]
        );

        let (after, removed) = remove_ssid_from_wpa_conf(raw, "客厅Wi-Fi");
        assert!(removed);
        assert!(!after.contains("e5aea2e58e8557692d4669"));
        assert!(!after.contains("disabled=1"));
        assert_eq!(
            parse_wpa_conf_saved_networks(&after),
            vec![
                ("Home5G".to_string(), true),
                ("CafeOpen".to_string(), false),
            ]
        );

        let (_, removed_again) = remove_ssid_from_wpa_conf(&after, "客厅Wi-Fi");
        assert!(!removed_again);
    }

    #[test]
    fn build_saved_wifi_list_merges_in_range_and_out_of_range_and_sorts() {
        let saved_entries = vec![
            ("FarAway".to_string(), true),
            ("NearbySaved".to_string(), true),
            ("ActiveNet".to_string(), false),
        ];
        let scanned = vec![
            WifiNetwork {
                ssid: "ActiveNet".to_string(),
                signal: 72,
                security: "--".to_string(),
                connected: true,
                saved: true,
            },
            WifiNetwork {
                ssid: "NearbySaved".to_string(),
                signal: 88,
                security: "WPA2".to_string(),
                connected: false,
                saved: true,
            },
        ];

        // Wi-Fi ON: connected -> in_range -> out_of_range
        let list_on = build_saved_wifi_list(&saved_entries, &scanned, Some("ActiveNet"));
        assert_eq!(list_on.len(), 3);
        assert_eq!(list_on[0].ssid, "ActiveNet");
        assert!(list_on[0].connected && list_on[0].in_range && !list_on[0].secured);
        assert_eq!(list_on[1].ssid, "NearbySaved");
        assert!(!list_on[1].connected && list_on[1].in_range && list_on[1].signal == 88);
        assert_eq!(list_on[2].ssid, "FarAway");
        assert!(!list_on[2].connected && !list_on[2].in_range && list_on[2].secured);

        // Wi-Fi OFF: all saved networks remain visible & manageable
        let list_off = build_saved_wifi_list(&saved_entries, &[], None);
        assert_eq!(list_off.len(), 3);
        assert!(list_off.iter().all(|n| !n.connected && !n.in_range));
    }

    #[test]
    fn sync_wpa_conf_for_runtime_copies_data_and_strips_disabled() {
        let dir = std::env::temp_dir().join(format!("fluxui_wpa_sync_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let data_conf = dir.join("data_wpa.conf");
        let run_conf = dir.join("run_wpa.conf");

        fs::write(
            &data_conf,
            "network={\n\tssid=\"Home5G\"\n\tpsk=\"abc\"\n\tdisabled=1\n}\n",
        )
        .unwrap();
        fs::write(&run_conf, "ctrl_interface=/run/wpa_supplicant\n").unwrap();

        assert!(sync_wpa_conf_for_runtime(&data_conf, &run_conf));
        let synced = fs::read_to_string(&run_conf).unwrap();
        assert!(synced.contains("ssid=\"Home5G\""));
        assert!(!synced.contains("disabled=1"));
        assert!(synced.contains("update_config=1"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wifi_disabled_flag_persists_and_clears() {
        let dir = std::env::temp_dir().join(format!("fluxui_wifi_flag_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let flag = dir.join("wifi-disabled");

        assert!(set_wifi_disabled_flag_at(&flag, false));
        assert!(!flag.exists());

        assert!(set_wifi_disabled_flag_at(&flag, true));
        assert!(flag.is_file());

        assert!(set_wifi_disabled_flag_at(&flag, false));
        assert!(!flag.exists());

        let missing_parent = dir.join("no_such_dir").join("wifi-disabled");
        assert!(!set_wifi_disabled_flag_at(&missing_parent, true));

        let _ = fs::remove_dir_all(&dir);
    }
}
