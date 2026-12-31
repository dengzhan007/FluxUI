//! Unified manager for Pocket AIS LAN services:
//! - **SMB** (`445`, default **ON**): reuses eMMC `/run/emmc-sys/usr/sbin/smbd` via `baseos-emmc-bridge`.
//! - **FTP** (`21` or fallback `2121`, default **ON**): pure-Rust server embedded in `flux-web`.
//! - **SSH** (`22`, default **OFF**): reuses BaseOS `/usr/sbin/dropbear` with persistent Ed25519 hostkey
//!   stored on the TF card and memory-backed `/etc/shadow` password hash for `root`/`root`.
//!
//! Zero writes are ever made to `/dev/mmcblk0`.

use crate::ftp::{DEFAULT_FTP_PASS, DEFAULT_FTP_PORT, DEFAULT_FTP_USER, FALLBACK_FTP_PORT, FtpServerHandle, spawn_ftp_server};
use flux_mod::UserPrefs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const DEFAULT_SERVICE_USER: &str = "root";
pub const DEFAULT_SERVICE_PASS: &str = "root";
pub const SMB_PORT: u16 = 445;
pub const SSH_PORT: u16 = 22;

/// Pre-computed SHA-512 crypt hash for password `"root"` (salt `"fluxui"`), verified on Pocket AIS.
pub const ROOT_PASSWORD_SHA512_HASH: &str =
    "$6$fluxui$2RJmfHKcEpBPOxzSUtukGdJnrBqQ8asdiAqnU5GsD6Ftn9ftdpWHHaSMkdR0lAGriSej94qXloOslwq8f6dMB0";

const EMMC_BRIDGE_BIN: &str = "/usr/sbin/fluxos-emmc-bridge";
const HOST_SMB_RUN_DIR: &str = "/run/emmc-sys/tmp/fluxui-smb";
const CHROOT_SMB_RUN_DIR: &str = "/tmp/fluxui-smb";
const DROPBEAR_BIN: &str = "/usr/sbin/dropbear";
const DROPBEARKEY_BIN: &str = "/usr/sbin/dropbearkey";
const DROPBEAR_PID_PATH: &str = "/tmp/fluxui-dropbear.pid";
const DROPBEAR_HOSTKEY_NAME: &str = "dropbear_ed25519_host_key";
const SMB_SNAPSHOT_RETRY_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceStatus {
    pub enabled: bool,
    pub running: bool,
    pub port: u16,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServicesSnapshot {
    pub ip: String,
    pub username: String,
    pub password: String,
    pub smb: ServiceStatus,
    pub ftp: ServiceStatus,
    pub ssh: ServiceStatus,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ServicesUpdate {
    pub smb_enabled: Option<bool>,
    pub ftp_enabled: Option<bool>,
    pub ssh_enabled: Option<bool>,
}

struct InnerState {
    smb_enabled: bool,
    smb_running: bool,
    smb_child: Option<Child>,
    smb_error: Option<String>,
    smb_last_attempt: Option<Instant>,

    ftp_enabled: bool,
    ftp_handle: Option<FtpServerHandle>,
    ftp_port: u16,
    ftp_error: Option<String>,

    ssh_enabled: bool,
    ssh_running: bool,
    ssh_child: Option<Child>,
    ssh_error: Option<String>,
}

impl Default for InnerState {
    fn default() -> Self {
        Self {
            smb_enabled: true,
            smb_running: false,
            smb_child: None,
            smb_error: None,
            smb_last_attempt: None,
            ftp_enabled: true,
            ftp_handle: None,
            ftp_port: DEFAULT_FTP_PORT,
            ftp_error: None,
            ssh_enabled: false,
            ssh_running: false,
            ssh_child: None,
            ssh_error: None,
        }
    }
}

pub struct NetServicesManager {
    ftp_root: PathBuf,
    config_dir: PathBuf,
    inner: Mutex<InnerState>,
}

impl Drop for NetServicesManager {
    fn drop(&mut self) {
        if let Ok(mut st) = self.inner.lock() {
            stop_ftp(&mut st);
            stop_smb(&mut st);
            stop_ssh(&mut st);
        }
    }
}

impl NetServicesManager {
    pub fn new(ftp_root: PathBuf, config_dir: PathBuf) -> Self {
        Self {
            ftp_root,
            config_dir,
            inner: Mutex::new(InnerState::default()),
        }
    }

    /// Apply persisted toggles from `UserPrefs` (safe to call from a background startup thread).
    pub fn apply_prefs(&self, prefs: &UserPrefs, lan_ip: &str) {
        let mut st = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        st.smb_enabled = prefs.smb_enabled;
        st.ftp_enabled = prefs.ftp_enabled;
        st.ssh_enabled = prefs.ssh_enabled;

        reconcile_ftp(&mut st, &self.ftp_root, lan_ip);
        reconcile_smb(&mut st);
        reconcile_ssh(&mut st, &self.config_dir);
    }

    /// Returns true if the target host provides `baseos-emmc-bridge` for SMB chrooting.
    pub fn has_emmc_bridge() -> bool {
        Path::new(EMMC_BRIDGE_BIN).exists()
    }

    /// Returns true if SMB is currently running (reaping any exited child first).
    pub fn is_smb_running(&self) -> bool {
        self.inner
            .lock()
            .map(|mut st| {
                refresh_child_status(&mut st);
                st.smb_running
            })
            .unwrap_or(false)
    }

    /// Retry starting SMB if it is enabled but not currently running.
    /// Returns true if SMB is running after the attempt.
    pub fn retry_smb_if_needed(&self) -> bool {
        let mut st = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        refresh_child_status(&mut st);
        if st.smb_enabled && !st.smb_running {
            reconcile_smb(&mut st);
        }
        st.smb_running
    }

    /// Update one or more service switches, persist to `user.toml`, and immediately start/stop them.
    pub fn apply_update(
        &self,
        prefs_path: &Path,
        upd: ServicesUpdate,
        lan_ip: &str,
    ) -> Result<ServicesSnapshot, String> {
        let mut prefs = UserPrefs::load(prefs_path);
        if let Some(v) = upd.smb_enabled {
            prefs.smb_enabled = v;
        }
        if let Some(v) = upd.ftp_enabled {
            prefs.ftp_enabled = v;
        }
        if let Some(v) = upd.ssh_enabled {
            prefs.ssh_enabled = v;
        }
        prefs.save(prefs_path)?;

        self.apply_prefs(&prefs, lan_ip);
        Ok(self.snapshot(lan_ip))
    }

    /// Build a live status snapshot (reaps exited children so `running` is accurate).
    pub fn snapshot(&self, lan_ip: &str) -> ServicesSnapshot {
        let mut st = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => {
                return ServicesSnapshot {
                    ip: lan_ip.to_string(),
                    username: DEFAULT_SERVICE_USER.to_string(),
                    password: DEFAULT_SERVICE_PASS.to_string(),
                    smb: ServiceStatus {
                        enabled: false,
                        running: false,
                        port: SMB_PORT,
                        url: format!(r"\\{lan_ip}\FluxOS"),
                        error: Some("mutex poisoned".to_string()),
                    },
                    ftp: ServiceStatus {
                        enabled: false,
                        running: false,
                        port: DEFAULT_FTP_PORT,
                        url: format!("ftp://{DEFAULT_FTP_USER}:{DEFAULT_FTP_PASS}@{lan_ip}:{DEFAULT_FTP_PORT}"),
                        error: Some("mutex poisoned".to_string()),
                    },
                    ssh: ServiceStatus {
                        enabled: false,
                        running: false,
                        port: SSH_PORT,
                        url: format!("ssh {DEFAULT_SERVICE_USER}@{lan_ip}"),
                        error: Some("mutex poisoned".to_string()),
                    },
                };
            }
        };

        refresh_child_status(&mut st);
        if st.smb_enabled
            && !st.smb_running
            && Path::new(EMMC_BRIDGE_BIN).exists()
            && st
                .smb_last_attempt
                .map_or(true, |t| t.elapsed() >= SMB_SNAPSHOT_RETRY_INTERVAL)
        {
            reconcile_smb(&mut st);
        }

        let ftp_running = st.ftp_handle.is_some();
        let ftp_port = st.ftp_port;
        ServicesSnapshot {
            ip: lan_ip.to_string(),
            username: DEFAULT_SERVICE_USER.to_string(),
            password: DEFAULT_SERVICE_PASS.to_string(),
            smb: ServiceStatus {
                enabled: st.smb_enabled,
                running: st.smb_running,
                port: SMB_PORT,
                url: format!(r"\\{lan_ip}\FluxOS"),
                error: st.smb_error.clone(),
            },
            ftp: ServiceStatus {
                enabled: st.ftp_enabled,
                running: ftp_running,
                port: ftp_port,
                url: format!("ftp://{DEFAULT_FTP_USER}:{DEFAULT_FTP_PASS}@{lan_ip}:{ftp_port}"),
                error: st.ftp_error.clone(),
            },
            ssh: ServiceStatus {
                enabled: st.ssh_enabled,
                running: st.ssh_running,
                port: SSH_PORT,
                url: format!("ssh {DEFAULT_SERVICE_USER}@{lan_ip}"),
                error: st.ssh_error.clone(),
            },
        }
    }
}

fn refresh_child_status(st: &mut InnerState) {
    if let Some(ref mut child) = st.smb_child {
        if let Ok(Some(status)) = child.try_wait() {
            st.smb_child = None;
            st.smb_running = false;
            if st.smb_enabled {
                st.smb_error = Some(format!("smbd exited ({status})"));
            }
        }
    }
    if let Some(ref mut child) = st.ssh_child {
        if let Ok(Some(status)) = child.try_wait() {
            st.ssh_child = None;
            st.ssh_running = false;
            if st.ssh_enabled {
                st.ssh_error = Some(format!("dropbear exited ({status})"));
            }
        }
    }
}

fn stop_ftp(st: &mut InnerState) {
    if let Some(mut handle) = st.ftp_handle.take() {
        handle.stop();
    }
    st.ftp_error = None;
}

fn reconcile_ftp(st: &mut InnerState, root_dir: &Path, lan_ip: &str) {
    if !st.ftp_enabled {
        stop_ftp(st);
        return;
    }
    if st.ftp_handle.is_some() {
        return;
    }
    let effective_root = if root_dir.is_dir() {
        root_dir.to_path_buf()
    } else {
        std::env::temp_dir()
    };
    match spawn_ftp_server(
        effective_root,
        DEFAULT_FTP_PORT,
        Some(FALLBACK_FTP_PORT),
        DEFAULT_FTP_USER.to_string(),
        DEFAULT_FTP_PASS.to_string(),
        lan_ip.to_string(),
    ) {
        Ok(handle) => {
            st.ftp_port = handle.port;
            st.ftp_handle = Some(handle);
            st.ftp_error = None;
            eprintln!("FluxUI FTP: listening on port {}", st.ftp_port);
        }
        Err(err) => {
            st.ftp_error = Some(err.clone());
            eprintln!("FluxUI FTP: start failed: {err}");
        }
    }
}

pub fn build_smb_conf() -> String {
    format!(
        "\
[global]
    workgroup = WORKGROUP
    server string = FluxOS Pocket AIS
    security = user
    map to guest = never
    server min protocol = SMB2
    server max protocol = SMB3
    load printers = no
    printing = bsd
    printcap name = /dev/null
    disable spoolss = yes
    log file = {CHROOT_SMB_RUN_DIR}/smbd.log
    max log size = 256
    pid directory = {CHROOT_SMB_RUN_DIR}
    lock directory = {CHROOT_SMB_RUN_DIR}
    state directory = {CHROOT_SMB_RUN_DIR}
    cache directory = {CHROOT_SMB_RUN_DIR}
    ncalrpc dir = {CHROOT_SMB_RUN_DIR}/ncalrpc
    private dir = {CHROOT_SMB_RUN_DIR}/private
    smb passwd file = {CHROOT_SMB_RUN_DIR}/private/smbpasswd
    passdb backend = tdbsam:{CHROOT_SMB_RUN_DIR}/private/passdb.tdb
    interfaces = lo wlan0 eth0 usb0
    bind interfaces only = no

[FluxOS]
    comment = FluxOS ROMs
    path = /storage/roms
    browseable = yes
    read only = no
    valid users = root
    guest ok = no
    create mask = 0664
    directory mask = 0775

[Saves]
    comment = FluxOS Saves
    path = /storage/saves
    browseable = yes
    read only = no
    valid users = root
    guest ok = no
    create mask = 0664
    directory mask = 0775
"
    )
}

fn stop_smb(st: &mut InnerState) {
    if let Some(mut child) = st.smb_child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let pid_file = Path::new(HOST_SMB_RUN_DIR).join("smbd.pid");
    if let Ok(raw) = fs::read_to_string(&pid_file) {
        if let Ok(pid) = raw.trim().parse::<i32>() {
            if pid > 0 {
                #[cfg(unix)]
                unsafe {
                    let _ = libc::kill(pid, libc::SIGTERM);
                }
            }
            let _ = pid;
        }
    }
    #[cfg(unix)]
    let _ = Command::new("pkill").args(["-f", "smbd.*fluxui-smb"]).status();
    let _ = fs::remove_file(pid_file);
    st.smb_running = false;
    st.smb_error = None;
    st.smb_last_attempt = None;
}

fn reconcile_smb(st: &mut InnerState) {
    refresh_child_status(st);
    if !st.smb_enabled {
        stop_smb(st);
        return;
    }
    if st.smb_running {
        return;
    }
    st.smb_last_attempt = Some(Instant::now());
    if !Path::new(EMMC_BRIDGE_BIN).exists() {
        st.smb_error = Some("baseos-emmc-bridge unavailable on host".to_string());
        return;
    }

    let _ = Command::new(EMMC_BRIDGE_BIN).arg("mount").status();
    if !Path::new("/run/emmc-sys/usr/sbin/smbd").exists() {
        st.smb_error = Some("eMMC smbd not found".to_string());
        return;
    }

    let run_dir = Path::new(HOST_SMB_RUN_DIR);
    let private_dir = run_dir.join("private");
    let ncalrpc_dir = run_dir.join("ncalrpc");
    if let Err(e) = fs::create_dir_all(&private_dir)
        .and_then(|_| fs::create_dir_all(&ncalrpc_dir))
    {
        st.smb_error = Some(format!("failed to create smb dir: {e}"));
        return;
    }
    let conf_path = run_dir.join("smb.conf");
    if let Err(e) = fs::write(&conf_path, build_smb_conf()) {
        st.smb_error = Some(format!("failed to write smb.conf: {e}"));
        return;
    }

    // Set Samba root password to `root` without touching eMMC.
    let chroot_conf = format!("{CHROOT_SMB_RUN_DIR}/smb.conf");
    if let Ok(mut pw_child) = Command::new(EMMC_BRIDGE_BIN)
        .args(["exec", "/usr/bin/smbpasswd", "-c", &chroot_conf, "-s", "-a", "root"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = pw_child.stdin.take() {
            let _ = stdin.write_all(format!("{DEFAULT_SERVICE_PASS}\n{DEFAULT_SERVICE_PASS}\n").as_bytes());
        }
        let _ = pw_child.wait();
    }

    match Command::new(EMMC_BRIDGE_BIN)
        .args([
            "exec",
            "/usr/sbin/smbd",
            "-F",
            "--no-process-group",
            "-s",
            &chroot_conf,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => {
            st.smb_child = Some(child);
            st.smb_running = true;
            st.smb_error = None;
            eprintln!("FluxUI SMB: smbd started on port {SMB_PORT}");
        }
        Err(e) => {
            st.smb_error = Some(format!("failed to start smbd: {e}"));
            eprintln!("FluxUI SMB: start failed: {e}");
        }
    }
}

/// Update `/etc/shadow` (memory-backed tmpfs on BaseOS) so `root` accepts password `root`.
/// Returns `Ok(true)` if updated, `Ok(false)` if already set or skipped.
pub fn patch_shadow_root_password(shadow_content: &str, hash: &str) -> String {
    let mut out = String::with_capacity(shadow_content.len() + 64);
    let mut found = false;
    for line in shadow_content.lines() {
        if let Some(rest) = line.strip_prefix("root:") {
            found = true;
            let tail = rest
                .split_once(':')
                .map(|(_, after_hash)| after_hash)
                .unwrap_or("19000:0:99999:7:::");
            out.push_str(&format!("root:{hash}:{tail}\n"));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if !found {
        out.push_str(&format!("root:{hash}:19000:0:99999:7:::\n"));
    }
    out
}

fn ensure_ram_root_password() -> Result<(), String> {
    let shadow_path = Path::new("/etc/shadow");
    if !shadow_path.exists() {
        return Ok(());
    }
    let raw = fs::read_to_string(shadow_path)
        .map_err(|e| format!("failed to read /etc/shadow: {e}"))?;
    let patched = patch_shadow_root_password(&raw, ROOT_PASSWORD_SHA512_HASH);
    if patched != raw {
        fs::write(shadow_path, patched)
            .map_err(|e| format!("failed to update /etc/shadow: {e}"))?;
    }
    Ok(())
}

fn stop_ssh(st: &mut InnerState) {
    if let Some(mut child) = st.ssh_child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    if let Ok(raw) = fs::read_to_string(DROPBEAR_PID_PATH) {
        if let Ok(pid) = raw.trim().parse::<i32>() {
            #[cfg(unix)]
            unsafe {
                let _ = libc::kill(pid, libc::SIGTERM);
            }
            let _ = pid;
        }
    }
    let _ = fs::remove_file(DROPBEAR_PID_PATH);
    st.ssh_running = false;
    st.ssh_error = None;
}

fn reconcile_ssh(st: &mut InnerState, config_dir: &Path) {
    refresh_child_status(st);
    if !st.ssh_enabled {
        stop_ssh(st);
        return;
    }
    if st.ssh_running {
        return;
    }
    if !Path::new(DROPBEAR_BIN).exists() {
        st.ssh_error = Some("dropbear not found on host".to_string());
        return;
    }

    if let Err(e) = ensure_ram_root_password() {
        st.ssh_error = Some(e);
        return;
    }

    // If BaseOS already has dropbear listening on port 22, treat SSH as active with root/root set.
    if std::net::TcpStream::connect(("127.0.0.1", SSH_PORT)).is_ok() {
        st.ssh_running = true;
        st.ssh_error = None;
        eprintln!("FluxUI SSH: port {SSH_PORT} already active (BaseOS dropbear); root/root ensured");
        return;
    }

    let _ = fs::create_dir_all(config_dir);
    let hostkey_path = config_dir.join(DROPBEAR_HOSTKEY_NAME);
    if !hostkey_path.exists() {
        let st_gen = Command::new(DROPBEARKEY_BIN)
            .args(["-t", "ed25519", "-f"])
            .arg(&hostkey_path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !matches!(st_gen, Ok(s) if s.success()) {
            st.ssh_error = Some("dropbearkey failed to generate hostkey".to_string());
            return;
        }
    }

    match Command::new(DROPBEAR_BIN)
        .args(["-F", "-E", "-r"])
        .arg(&hostkey_path)
        .args(["-p", &SSH_PORT.to_string(), "-P", DROPBEAR_PID_PATH])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => {
            st.ssh_child = Some(child);
            st.ssh_running = true;
            st.ssh_error = None;
            eprintln!("FluxUI SSH: dropbear started on port {SSH_PORT}");
        }
        Err(e) => {
            st.ssh_error = Some(format!("failed to start dropbear: {e}"));
            eprintln!("FluxUI SSH: start failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_shadow_replaces_root_hash_preserving_other_users() {
        let raw = "root:*:19000:0:99999:7:::\nnobody:*:19000:0:99999:7:::\n";
        let out = patch_shadow_root_password(raw, ROOT_PASSWORD_SHA512_HASH);
        assert!(out.contains(&format!("root:{ROOT_PASSWORD_SHA512_HASH}:19000:0:99999:7:::")));
        assert!(out.contains("nobody:*:19000:0:99999:7:::"));
    }

    #[test]
    fn smb_conf_exposes_fluxui_and_requires_root() {
        let conf = build_smb_conf();
        assert!(conf.contains("[FluxOS]"));
        assert!(conf.contains("[Saves]"));
        assert!(conf.contains("valid users = root"));
        assert!(conf.contains("guest ok = no"));
        assert!(conf.contains("server min protocol = SMB2"));
        assert!(conf.contains(CHROOT_SMB_RUN_DIR));
    }

    #[test]
    fn services_snapshot_serialization_has_expected_fields() {
        let mgr = NetServicesManager::new(std::env::temp_dir(), std::env::temp_dir());
        let snap = mgr.snapshot("192.168.1.42");
        let val = serde_json::to_value(&snap).unwrap();
        assert_eq!(val["ip"], "192.168.1.42");
        assert_eq!(val["username"], "root");
        assert_eq!(val["password"], "root");
        assert_eq!(val["smb"]["port"], 445);
        assert_eq!(val["ftp"]["port"], 21);
        assert_eq!(val["ssh"]["port"], 22);
        assert_eq!(val["ssh"]["enabled"], false);
    }

    #[test]
    fn retry_smb_records_attempt_and_reports_host_status() {
        let mgr = NetServicesManager::new(std::env::temp_dir(), std::env::temp_dir());
        assert!(!mgr.is_smb_running());
        if !NetServicesManager::has_emmc_bridge() {
            assert!(!mgr.retry_smb_if_needed());
            let snap = mgr.snapshot("192.168.1.42");
            assert!(!snap.smb.running);
            assert!(snap.smb.error.is_some());
        }
    }
}
