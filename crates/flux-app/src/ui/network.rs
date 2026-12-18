//! Asynchronous Wi-Fi (`nmcli` / `wpa_cli` fallback) and Bluetooth (`bluetoothctl`)
//! management backend for Pocket AIS. All subprocess calls run on a dedicated
//! background worker thread so the 60 FPS UI loop is never blocked.

use std::collections::BTreeMap;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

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
                            Some(if on { "正在开启 Wi-Fi..." } else { "正在关闭 Wi-Fi..." }.to_string()),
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
    let mut list: Vec<WifiNetwork> = by_ssid.into_values().collect();
    list.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.signal.cmp(&a.signal))
            .then_with(|| a.ssid.cmp(&b.ssid))
    });
    list
}

/// Parse `ip -4 -o addr show` or `nmcli -t -f IP4.ADDRESS dev show` output for IPv4 address.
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
                run_cmd("ip", &["-4", "-o", "addr", "show", "wlan0"])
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

    // Fallback: wpa_cli + ip
    if let Some((ok, status)) = run_cmd("wpa_cli", &["-i", "wlan0", "status"]) {
        if ok {
            let mut ssid = None;
            let mut ip = None;
            for line in status.lines() {
                if let Some(v) = line.strip_prefix("ssid=") {
                    if !v.trim().is_empty() {
                        ssid = Some(v.trim().to_string());
                    }
                } else if let Some(v) = line.strip_prefix("ip_address=") {
                    if !v.trim().is_empty() {
                        ip = Some(v.trim().to_string());
                    }
                }
            }
            let _ = run_cmd("wpa_cli", &["-i", "wlan0", "scan"]);
            let scan_raw = run_cmd("wpa_cli", &["-i", "wlan0", "scan_results"])
                .map(|(_, s)| s)
                .unwrap_or_default();
            let mut networks = Vec::new();
            for line in scan_raw.lines().skip(1) {
                let cols: Vec<&str> = line.split('\t').collect();
                if cols.len() >= 5 {
                    let s = cols[4].trim();
                    if s.is_empty() {
                        continue;
                    }
                    let dbm = cols[2].trim().parse::<i32>().unwrap_or(-90);
                    let signal = ((dbm + 100) * 2).clamp(0, 100) as u8;
                    let connected = ssid.as_deref() == Some(s);
                    networks.push(WifiNetwork {
                        ssid: s.to_string(),
                        signal,
                        security: cols[3].trim().to_string(),
                        connected,
                        saved: connected,
                    });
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
    match run_cmd("nmcli", &["radio", "wifi", arg]) {
        Some((true, _)) => if on { "Wi-Fi 已开启" } else { "Wi-Fi 已关闭" }.to_string(),
        _ => "Wi-Fi 开关操作失败".to_string(),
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
    match res {
        Some((true, _)) => format!("已连接 {ssid}"),
        Some((false, _)) => format!("连接 {ssid} 失败"),
        None => "未找到 nmcli".to_string(),
    }
}

fn disconnect_wifi() -> String {
    match run_cmd("nmcli", &["dev", "disconnect", "wlan0"]) {
        Some((true, _)) => "已断开 Wi-Fi".to_string(),
        _ => "断开 Wi-Fi 失败".to_string(),
    }
}

fn forget_wifi(ssid: &str) -> String {
    match run_cmd("nmcli", &["connection", "delete", "id", ssid]) {
        Some((true, _)) => format!("已忘记网络 {ssid}"),
        _ => format!("无法删除网络 {ssid}"),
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
        _ => "蓝牙开关操作失败".to_string(),
    }
}

fn connect_bt_device(mac: &str) -> String {
    let _ = run_cmd("bluetoothctl", &["pair", mac]);
    let _ = run_cmd("bluetoothctl", &["trust", mac]);
    match run_cmd("bluetoothctl", &["connect", mac]) {
        Some((true, _)) => "蓝牙设备已连接".to_string(),
        _ => "蓝牙连接失败".to_string(),
    }
}

fn disconnect_bt_device(mac: &str) -> String {
    match run_cmd("bluetoothctl", &["disconnect", mac]) {
        Some((true, _)) => "蓝牙设备已断开".to_string(),
        _ => "蓝牙断开失败".to_string(),
    }
}

fn remove_bt_device(mac: &str) -> String {
    match run_cmd("bluetoothctl", &["remove", mac]) {
        Some((true, _)) => "已移除蓝牙设备".to_string(),
        _ => "移除蓝牙设备失败".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(parse_bluetoothctl_show_powered("No default controller available"), (false, false));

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
