//! System Clock (SNTP + Timezone) & Storage Self-Healing (TF Card RO detection + fsck).
//!
//! Designed for minimal BaseOS / RK3562 handheld environments:
//! - Pure-Rust RFC 4330 SNTPv4 client over UDP/123 (no `ntpdate` or `chrony` required)
//! - Persistent timezone & NTP preferences stored in `clock.toml` beside `user.toml`
//! - `/proc/mounts` + live write-probe TF card read-only anomaly detection
//! - Guarded `fsck` / `remount,rw` self-healing entry (strictly blocks system root mounts)

use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::net::{ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const NTP_UNIX_EPOCH_DELTA: u64 = 2_208_988_800;

pub const DEFAULT_NTP_SERVERS: &[&str] = &[
    "ntp.aliyun.com",
    "ntp.tencent.com",
    "cn.pool.ntp.org",
    "time.cloudflare.com",
    "pool.ntp.org",
];

pub const COMMON_TIMEZONES: &[(&str, &str)] = &[
    ("Asia/Shanghai", "中国标准时间 (Asia/Shanghai, UTC+8)"),
    ("Asia/Hong_Kong", "香港时间 (Asia/Hong_Kong, UTC+8)"),
    ("Asia/Taipei", "台北时间 (Asia/Taipei, UTC+8)"),
    ("Asia/Tokyo", "日本标准时间 (Asia/Tokyo, UTC+9)"),
    ("Asia/Seoul", "韩国标准时间 (Asia/Seoul, UTC+9)"),
    ("Asia/Singapore", "新加坡时间 (Asia/Singapore, UTC+8)"),
    ("UTC", "协调世界时 (UTC)"),
    ("Europe/London", "伦敦时间 (Europe/London)"),
    ("Europe/Berlin", "中欧时间 (Europe/Berlin)"),
    ("America/Los_Angeles", "美国太平洋时间 (America/Los_Angeles)"),
    ("America/New_York", "美国东部时间 (America/New_York)"),
    ("Australia/Sydney", "悉尼时间 (Australia/Sydney)"),
];

fn default_timezone() -> String {
    "Asia/Shanghai".to_string()
}

fn default_true() -> bool {
    true
}

fn default_ntp_server() -> String {
    "ntp.aliyun.com".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClockConfig {
    #[serde(default = "default_timezone")]
    pub timezone: String,
    #[serde(default = "default_true")]
    pub ntp_enabled: bool,
    #[serde(default = "default_ntp_server")]
    pub ntp_server: String,
    #[serde(default)]
    pub last_sync_unix: u64,
    #[serde(default)]
    pub last_sync_server: String,
}

impl Default for ClockConfig {
    fn default() -> Self {
        Self {
            timezone: default_timezone(),
            ntp_enabled: true,
            ntp_server: default_ntp_server(),
            last_sync_unix: 0,
            last_sync_server: String::new(),
        }
    }
}

impl ClockConfig {
    pub fn path_for_prefs(user_prefs_path: &Path) -> PathBuf {
        user_prefs_path.with_file_name("clock.toml")
    }

    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|raw| toml::from_str::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create clock config dir: {e}"))?;
        }
        let raw = toml::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize clock config: {e}"))?;
        let tmp = path.with_extension("toml.tmp");
        if fs::write(&tmp, &raw).is_ok() && fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&tmp);
        fs::write(path, raw).map_err(|e| format!("failed to write clock config: {e}"))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TimezoneOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClockStatus {
    pub unix_secs: u64,
    pub utc_iso: String,
    pub timezone: String,
    pub system_timezone: String,
    pub ntp_enabled: bool,
    pub ntp_server: String,
    pub last_sync_unix: u64,
    pub last_sync_server: String,
    pub rtc_present: bool,
    pub common_timezones: Vec<TimezoneOption>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TimezoneApplyResult {
    pub timezone: String,
    pub system_updated: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SntpSample {
    pub server: String,
    pub unix_secs: u64,
    pub nanos: u32,
    pub offset_secs: f64,
    pub rtt_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SntpSyncResult {
    pub ok: bool,
    pub server: String,
    pub unix_secs: u64,
    pub utc_iso: String,
    pub offset_secs: f64,
    pub rtt_ms: u64,
    pub applied: bool,
    pub rtc_synced: bool,
    pub message: String,
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Convert UNIX timestamp (seconds) to ISO-8601 UTC string `YYYY-MM-DDTHH:MM:SSZ`.
pub fn format_utc_iso(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    // Howard Hinnant's civil-from-days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

pub fn validate_timezone_name(raw: &str) -> Result<String, String> {
    let tz = raw.trim();
    if tz.is_empty() || tz.len() > 64 {
        return Err("timezone name must be 1..=64 characters".to_string());
    }
    if tz.starts_with('/') || tz.contains("..") || tz.contains("//") {
        return Err("invalid timezone path".to_string());
    }
    if !tz
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'))
    {
        return Err("timezone contains unsupported characters".to_string());
    }
    Ok(tz.to_string())
}

pub fn detect_current_timezone(fallback: &str) -> String {
    if let Ok(tz) = std::env::var("TZ") {
        let trimmed = tz.trim().trim_start_matches(':');
        if !trimmed.is_empty() && validate_timezone_name(trimmed).is_ok() {
            return trimmed.to_string();
        }
    }
    if let Ok(raw) = fs::read_to_string("/etc/timezone") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && validate_timezone_name(trimmed).is_ok() {
            return trimmed.to_string();
        }
    }
    if let Ok(link) = fs::read_link("/etc/localtime") {
        let s = link.to_string_lossy();
        if let Some((_, tail)) = s.split_once("zoneinfo/") {
            if validate_timezone_name(tail).is_ok() {
                return tail.to_string();
            }
        }
    }
    if validate_timezone_name(fallback).is_ok() {
        fallback.trim().to_string()
    } else {
        default_timezone()
    }
}

pub fn apply_timezone(raw_tz: &str) -> Result<TimezoneApplyResult, String> {
    let tz = validate_timezone_name(raw_tz)?;
    std::env::set_var("TZ", &tz);

    let mut system_updated = false;
    let zone_file = Path::new("/usr/share/zoneinfo").join(&tz);
    if zone_file.is_file() {
        #[cfg(unix)]
        {
            let tmp_link = Path::new("/etc/.localtime.fluxui.tmp");
            let _ = fs::remove_file(tmp_link);
            if std::os::unix::fs::symlink(&zone_file, tmp_link).is_ok()
                && fs::rename(tmp_link, "/etc/localtime").is_ok()
            {
                system_updated = true;
            } else {
                let _ = fs::remove_file(tmp_link);
            }
        }
        let _ = fs::write("/etc/timezone", format!("{tz}\n"));
    }

    if !system_updated {
        if let Ok(out) = Command::new("timedatectl")
            .args(["set-timezone", &tz])
            .output()
        {
            if out.status.success() {
                system_updated = true;
            }
        }
    }

    let message = if system_updated {
        format!("系统时区已更新为 {tz}")
    } else {
        format!("已保存时区 {tz}（进程内立即生效；系统 /etc 不可写时由 FluxUI 启动自动应用）")
    };
    Ok(TimezoneApplyResult {
        timezone: tz,
        system_updated,
        message,
    })
}

pub fn clock_status(cfg: &ClockConfig) -> ClockStatus {
    let now = now_unix_secs();
    ClockStatus {
        unix_secs: now,
        utc_iso: format_utc_iso(now),
        timezone: cfg.timezone.clone(),
        system_timezone: detect_current_timezone(&cfg.timezone),
        ntp_enabled: cfg.ntp_enabled,
        ntp_server: cfg.ntp_server.clone(),
        last_sync_unix: cfg.last_sync_unix,
        last_sync_server: cfg.last_sync_server.clone(),
        rtc_present: Path::new("/dev/rtc0").exists() || Path::new("/dev/rtc").exists(),
        common_timezones: COMMON_TIMEZONES
            .iter()
            .map(|(id, label)| TimezoneOption {
                id: (*id).to_string(),
                label: (*label).to_string(),
            })
            .collect(),
    }
}

/// Build a 48-byte RFC 4330 SNTPv4 client request packet (LI=0, VN=4, Mode=3).
pub fn build_sntp_request() -> [u8; 48] {
    let mut pkt = [0u8; 48];
    pkt[0] = 0x23;
    pkt
}

/// Parse a 48-byte SNTPv4 server response into `(unix_secs, nanos)`.
pub fn parse_sntp_response(pkt: &[u8]) -> Result<(u64, u32), String> {
    if pkt.len() < 48 {
        return Err(format!("SNTP response too short ({} bytes)", pkt.len()));
    }
    let li = (pkt[0] >> 6) & 0x03;
    let mode = pkt[0] & 0x07;
    let stratum = pkt[1];
    if li == 3 {
        return Err("SNTP server reports unsynchronized clock (LI=3)".to_string());
    }
    if stratum == 0 {
        return Err("SNTP server returned Kiss-o'-Death (stratum=0)".to_string());
    }
    if mode != 4 && mode != 5 {
        return Err(format!("unexpected SNTP mode {mode}"));
    }
    let ntp_secs = u32::from_be_bytes([pkt[40], pkt[41], pkt[42], pkt[43]]) as u64;
    let ntp_frac = u32::from_be_bytes([pkt[44], pkt[45], pkt[46], pkt[47]]) as u64;
    if ntp_secs < NTP_UNIX_EPOCH_DELTA {
        return Err(format!("invalid NTP timestamp before 1970 ({ntp_secs})"));
    }
    let unix_secs = ntp_secs - NTP_UNIX_EPOCH_DELTA;
    let nanos = ((ntp_frac * 1_000_000_000u64) >> 32) as u32;
    Ok((unix_secs, nanos.min(999_999_999)))
}

pub fn query_sntp_server(server: &str, timeout: Duration) -> Result<SntpSample, String> {
    let trimmed = server.trim();
    if trimmed.is_empty() {
        return Err("empty NTP server".to_string());
    }
    let addr_spec = if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("{trimmed}:123")
    };
    let addrs: Vec<_> = addr_spec
        .to_socket_addrs()
        .map_err(|e| format!("resolve {addr_spec} failed: {e}"))?
        .collect();
    let target = addrs
        .into_iter()
        .find(|a| a.is_ipv4())
        .or_else(|| addr_spec.to_socket_addrs().ok().and_then(|mut it| it.next()))
        .ok_or_else(|| format!("no socket address for {addr_spec}"))?;

    let bind_addr = if target.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let sock = UdpSocket::bind(bind_addr).map_err(|e| format!("bind UDP socket failed: {e}"))?;
    sock.set_read_timeout(Some(timeout))
        .map_err(|e| format!("set read timeout failed: {e}"))?;
    sock.set_write_timeout(Some(timeout))
        .map_err(|e| format!("set write timeout failed: {e}"))?;

    let req = build_sntp_request();
    let t0 = Instant::now();
    sock.send_to(&req, target)
        .map_err(|e| format!("SNTP send to {addr_spec} failed: {e}"))?;

    let mut resp = [0u8; 64];
    let (n, _) = sock
        .recv_from(&mut resp)
        .map_err(|e| format!("SNTP recv from {addr_spec} timed out/failed: {e}"))?;
    let rtt = t0.elapsed();
    let (unix_secs, nanos) = parse_sntp_response(&resp[..n])?;

    let local_now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let remote_now = unix_secs as f64 + (nanos as f64 / 1_000_000_000.0) + (rtt.as_secs_f64() / 2.0);
    let offset_secs = ((remote_now - local_now) * 1000.0).round() / 1000.0;

    Ok(SntpSample {
        server: trimmed.to_string(),
        unix_secs,
        nanos,
        offset_secs,
        rtt_ms: rtt.as_millis() as u64,
    })
}

fn apply_system_clock(unix_secs: u64, nanos: u32) -> (bool, bool, String) {
    let mut applied = false;

    #[cfg(unix)]
    {
        let ts = libc::timespec {
            tv_sec: unix_secs as libc::time_t,
            tv_nsec: nanos as libc::c_long,
        };
        // SAFETY: `ts` is a valid initialized `libc::timespec` passed by pointer to `clock_settime`.
        let rc = unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &ts) };
        if rc == 0 {
            applied = true;
        }
    }

    #[cfg(not(unix))]
    let _ = nanos;

    if !applied {
        if let Ok(out) = Command::new("date")
            .args(["-u", "-s", &format!("@{unix_secs}")])
            .output()
        {
            if out.status.success() {
                applied = true;
            }
        }
    }

    let rtc_synced = if applied {
        Command::new("hwclock")
            .args(["-w"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    } else {
        false
    };

    let msg = if applied && rtc_synced {
        "系统时钟与硬件 RTC 均已校准".to_string()
    } else if applied {
        "系统时钟已校准".to_string()
    } else {
        "已获取网络标准时间，但当前权限不足以写入系统时钟（需 root / CAP_SYS_TIME）".to_string()
    };
    (applied, rtc_synced, msg)
}

pub fn sync_clock_sntp(
    preferred_server: Option<&str>,
    apply_clock: bool,
) -> Result<SntpSyncResult, String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(pref) = preferred_server.map(str::trim).filter(|s| !s.is_empty()) {
        candidates.push(pref.to_string());
    }
    for &srv in DEFAULT_NTP_SERVERS {
        if !candidates.iter().any(|c| c.eq_ignore_ascii_case(srv)) {
            candidates.push(srv.to_string());
        }
    }

    let mut errors = Vec::new();
    for srv in candidates {
        match query_sntp_server(&srv, Duration::from_secs(3)) {
            Ok(sample) => {
                let (applied, rtc_synced, message) = if apply_clock {
                    apply_system_clock(sample.unix_secs, sample.nanos)
                } else {
                    (false, false, "仅查询网络时间（未修改系统时钟）".to_string())
                };
                return Ok(SntpSyncResult {
                    ok: true,
                    server: sample.server,
                    unix_secs: sample.unix_secs,
                    utc_iso: format_utc_iso(sample.unix_secs),
                    offset_secs: sample.offset_secs,
                    rtt_ms: sample.rtt_ms,
                    applied,
                    rtc_synced,
                    message,
                });
            }
            Err(e) => errors.push(format!("{srv}: {e}")),
        }
    }
    Err(format!("所有 NTP 服务器均不可达: {}", errors.join("; ")))
}

/// Apply saved timezone immediately on FluxUI startup and kick off a non-blocking
/// one-shot SNTP sync thread when `ntp_enabled` is true.
pub fn init_clock_on_startup(user_prefs_path: &Path) {
    let cfg_path = ClockConfig::path_for_prefs(user_prefs_path);
    let cfg = ClockConfig::load(&cfg_path);
    if !cfg.timezone.trim().is_empty() {
        let _ = apply_timezone(&cfg.timezone);
    }
    if !cfg.ntp_enabled {
        return;
    }
    let preferred = cfg.ntp_server.clone();
    let _ = std::thread::Builder::new()
        .name("fluxui-sntp".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            match sync_clock_sntp(Some(&preferred), true) {
                Ok(res) => {
                    eprintln!(
                        "FluxUI SNTP sync ok via {} (offset={:+.3}s, applied={}, rtc={})",
                        res.server, res.offset_secs, res.applied, res.rtc_synced
                    );
                    let mut updated = ClockConfig::load(&cfg_path);
                    updated.last_sync_unix = res.unix_secs;
                    updated.last_sync_server = res.server;
                    let _ = updated.save(&cfg_path);
                }
                Err(e) => {
                    eprintln!("FluxUI SNTP startup sync skipped/offline: {e}");
                }
            }
        });
}

// ---------------------------------------------------------------------------
// TF Card Storage Health Detection & fsck Self-Healing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MountInfo {
    pub device: String,
    pub mount_point: String,
    pub fs_type: String,
    pub options: Vec<String>,
    pub is_read_only: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StorageHealth {
    pub status: String, // "healthy" | "read_only" | "missing"
    pub target_path: String,
    pub device: Option<String>,
    pub mount_point: Option<String>,
    pub fs_type: Option<String>,
    pub mount_options: Vec<String>,
    pub mount_is_ro: bool,
    pub write_probe_ok: bool,
    pub write_probe_error: Option<String>,
    pub total_bytes: u64,
    pub avail_bytes: u64,
    pub fsck_tool: Option<String>,
    pub can_repair: bool,
    pub advice: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageRepairMode {
    Check,
    RemountRw,
    Repair,
}

impl StorageRepairMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::RemountRw => "remount_rw",
            Self::Repair => "repair",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StorageRepairResult {
    pub ok: bool,
    pub mode: String,
    pub tool: String,
    pub device: String,
    pub mount_point: String,
    pub exit_code: i32,
    pub writable_after: bool,
    pub output: String,
}

fn unescape_mount_field(s: &str) -> String {
    s.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

pub fn parse_proc_mounts(raw: &str) -> Vec<MountInfo> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let (Some(dev), Some(mp), Some(fs_type), Some(opts_raw)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let options: Vec<String> = opts_raw
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect();
        let is_read_only = options.iter().any(|o| o == "ro");
        out.push(MountInfo {
            device: unescape_mount_field(dev),
            mount_point: unescape_mount_field(mp),
            fs_type: fs_type.to_string(),
            options,
            is_read_only,
        });
    }
    out
}

/// Find the most specific (longest-prefix) mount entry covering `target`.
pub fn find_mount_for_path(mounts: &[MountInfo], target: &Path) -> Option<MountInfo> {
    let target_str = target.to_string_lossy();
    let mut best: Option<&MountInfo> = None;
    let mut best_len = 0usize;
    for m in mounts {
        let mp = m.mount_point.as_str();
        let matches = if mp == "/" {
            target_str.starts_with('/')
        } else {
            let norm = mp.trim_end_matches('/');
            target_str == norm
                || (target_str.starts_with(norm)
                    && target_str.as_bytes().get(norm.len()) == Some(&b'/'))
        };
        if matches && mp.len() >= best_len {
            best = Some(m);
            best_len = mp.len();
        }
    }
    best.cloned()
}

pub fn probe_writable(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err("target directory does not exist".to_string());
    }
    let probe = dir.join(format!(
        ".fluxui_rw_probe_{}_{}",
        std::process::id(),
        now_unix_secs()
    ));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|e| format!("write probe failed: {e}"))?;
    use std::io::Write;
    let res = f.write_all(b"ok");
    drop(f);
    let _ = fs::remove_file(&probe);
    res.map_err(|e| format!("write probe flush failed: {e}"))
}

#[cfg(unix)]
fn statvfs_space(path: &Path) -> Option<(u64, u64)> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let cpath = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut st) };
    if rc != 0 {
        return None;
    }
    let frag = st.f_frsize as u64;
    let total = (st.f_blocks as u64).saturating_mul(frag);
    let avail = (st.f_bavail as u64).saturating_mul(frag);
    Some((total, avail))
}

#[cfg(not(unix))]
fn statvfs_space(_path: &Path) -> Option<(u64, u64)> {
    None
}

fn find_in_path(bins: &[&str]) -> Option<String> {
    let search_dirs = [
        "/sbin",
        "/usr/sbin",
        "/bin",
        "/usr/bin",
        "/run/emmc-sys/sbin",
        "/run/emmc-sys/usr/sbin",
    ];
    for &bin in bins {
        for dir in search_dirs {
            let p = Path::new(dir).join(bin);
            if p.is_file() {
                return Some(p.to_string_lossy().into_owned());
            }
        }
    }
    if let Ok(path_env) = std::env::var("PATH") {
        for &bin in bins {
            for dir in path_env.split(':') {
                if dir.is_empty() {
                    continue;
                }
                let p = Path::new(dir).join(bin);
                if p.is_file() {
                    return Some(p.to_string_lossy().into_owned());
                }
            }
        }
    }
    None
}

/// Select the right `fsck` tool and non-interactive arguments for a given filesystem type.
pub fn select_fsck_spec(fs_type: &str, device: &str, dry_run: bool) -> (Vec<&'static str>, Vec<String>) {
    let fs_lower = fs_type.trim().to_ascii_lowercase();
    match fs_lower.as_str() {
        "vfat" | "fat32" | "fat" | "msdos" => {
            let args = if dry_run {
                vec!["-n".into(), device.into()]
            } else {
                vec!["-a".into(), "-w".into(), device.into()]
            };
            (vec!["fsck.vfat", "dosfsck", "fsck.fat", "fsck"], args)
        }
        "exfat" | "fuseblk" => {
            let args = if dry_run {
                vec!["-n".into(), device.into()]
            } else {
                vec!["-p".into(), device.into()]
            };
            (vec!["fsck.exfat", "exfatfsck", "fsck"], args)
        }
        "ext2" | "ext3" | "ext4" => {
            let args = if dry_run {
                vec!["-n".into(), device.into()]
            } else {
                vec!["-p".into(), device.into()]
            };
            (vec!["e2fsck", "fsck.ext4", "fsck"], args)
        }
        _ => {
            let args = if dry_run {
                vec!["-n".into(), device.into()]
            } else {
                vec!["-p".into(), device.into()]
            };
            (vec!["fsck"], args)
        }
    }
}

pub fn validate_repair_target(device: &str, mount_point: &Path) -> Result<(), String> {
    let dev = device.trim();
    if !dev.starts_with("/dev/") || dev.len() < 6 || dev.contains("..") {
        return Err(format!("refusing to run fsck on non-block device: {dev}"));
    }
    if !dev
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.'))
    {
        return Err(format!("invalid characters in device path: {dev}"));
    }
    let mp = mount_point.to_string_lossy();
    let norm = mp.trim_end_matches('/');
    if norm.is_empty()
        || matches!(
            norm,
            "/" | "/boot" | "/etc" | "/usr" | "/var" | "/proc" | "/sys" | "/dev" | "/run/emmc-sys"
        )
    {
        return Err(format!(
            "refusing to repair protected system mount point: {}",
            mount_point.display()
        ));
    }
    Ok(())
}

pub fn inspect_storage_health_with(mounts_raw: &str, target_dir: &Path) -> StorageHealth {
    let mounts = parse_proc_mounts(mounts_raw);
    let canon = fs::canonicalize(target_dir).unwrap_or_else(|_| target_dir.to_path_buf());
    let mount = find_mount_for_path(&mounts, &canon);

    let exists = target_dir.is_dir();
    let (write_probe_ok, write_probe_error) = if exists {
        match probe_writable(target_dir) {
            Ok(()) => (true, None),
            Err(e) => (false, Some(e)),
        }
    } else {
        (false, Some("目录不存在或未挂载".to_string()))
    };

    let (total_bytes, avail_bytes) = if exists {
        statvfs_space(target_dir).unwrap_or((0, 0))
    } else {
        (0, 0)
    };

    let mount_is_ro = mount.as_ref().is_some_and(|m| m.is_read_only);
    let device = mount.as_ref().map(|m| m.device.clone());
    let mount_point = mount.as_ref().map(|m| m.mount_point.clone());
    let fs_type = mount.as_ref().map(|m| m.fs_type.clone());
    let mount_options = mount.as_ref().map(|m| m.options.clone()).unwrap_or_default();

    let fsck_tool = fs_type.as_deref().and_then(|ft| {
        let (bins, _) = select_fsck_spec(ft, "/dev/null", true);
        find_in_path(&bins)
    });

    let can_repair = device
        .as_deref()
        .zip(mount_point.as_deref())
        .is_some_and(|(d, mp)| validate_repair_target(d, Path::new(mp)).is_ok())
        && fsck_tool.is_some();

    let (status, advice) = if !exists {
        (
            "missing".to_string(),
            "未检测到 TF 卡挂载目录，请检查插槽或重新插拔 TF 卡。".to_string(),
        )
    } else if mount_is_ro || !write_probe_ok {
        (
            "read_only".to_string(),
            "检测到 TF 卡处于只读异常状态（可能由意外断电或文件系统脏标记引起），建议立即执行 fsck 自愈修复。".to_string(),
        )
    } else {
        (
            "healthy".to_string(),
            "TF 卡挂载与读写状态正常。".to_string(),
        )
    };

    StorageHealth {
        status,
        target_path: target_dir.to_string_lossy().into_owned(),
        device,
        mount_point,
        fs_type,
        mount_options,
        mount_is_ro,
        write_probe_ok,
        write_probe_error,
        total_bytes,
        avail_bytes,
        fsck_tool,
        can_repair,
        advice,
    }
}

pub fn inspect_storage_health(target_dir: &Path) -> StorageHealth {
    let raw = fs::read_to_string("/proc/mounts").unwrap_or_default();
    inspect_storage_health_with(&raw, target_dir)
}

pub fn repair_storage(
    target_dir: &Path,
    mode: StorageRepairMode,
) -> Result<StorageRepairResult, String> {
    let health = inspect_storage_health(target_dir);
    let device = health
        .device
        .ok_or_else(|| "未在 /proc/mounts 找到对应块设备".to_string())?;
    let mount_point_str = health
        .mount_point
        .ok_or_else(|| "未找到挂载点".to_string())?;
    let mount_point = PathBuf::from(&mount_point_str);
    validate_repair_target(&device, &mount_point)?;

    let fs_type = health.fs_type.unwrap_or_else(|| "auto".to_string());
    let mut log = String::new();

    if mode == StorageRepairMode::RemountRw {
        let out = Command::new("mount")
            .args(["-o", "remount,rw", &mount_point_str])
            .output()
            .map_err(|e| format!("failed to execute mount: {e}"))?;
        let code = out.status.code().unwrap_or(-1);
        log.push_str(&String::from_utf8_lossy(&out.stdout));
        log.push_str(&String::from_utf8_lossy(&out.stderr));
        let writable_after = probe_writable(target_dir).is_ok();
        return Ok(StorageRepairResult {
            ok: out.status.success() && writable_after,
            mode: mode.as_str().to_string(),
            tool: "mount -o remount,rw".to_string(),
            device,
            mount_point: mount_point_str,
            exit_code: code,
            writable_after,
            output: log.trim().to_string(),
        });
    }

    let dry_run = mode == StorageRepairMode::Check;
    let (bins, args) = select_fsck_spec(&fs_type, &device, dry_run);
    let tool = find_in_path(&bins)
        .ok_or_else(|| format!("系统未安装适用于 {fs_type} 的 fsck 工具 ({})", bins.join("/")))?;

    if !dry_run {
        #[cfg(unix)]
        unsafe {
            libc::sync();
        }
        let ro_out = Command::new("mount")
            .args(["-o", "remount,ro", &mount_point_str])
            .output();
        if let Ok(o) = ro_out {
            if !o.status.success() {
                log.push_str(&format!(
                    "[remount,ro note] {}\n",
                    String::from_utf8_lossy(&o.stderr).trim()
                ));
            }
        }
    }

    let fsck_out = Command::new(&tool)
        .args(&args)
        .output()
        .map_err(|e| format!("failed to run {tool}: {e}"))?;
    let exit_code = fsck_out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&fsck_out.stdout);
    let stderr = String::from_utf8_lossy(&fsck_out.stderr);
    if !stdout.trim().is_empty() {
        log.push_str(stdout.trim());
        log.push('\n');
    }
    if !stderr.trim().is_empty() {
        log.push_str(stderr.trim());
        log.push('\n');
    }

    if !dry_run {
        let rw_out = Command::new("mount")
            .args(["-o", "remount,rw", &mount_point_str])
            .output();
        if let Ok(o) = rw_out {
            if !o.status.success() {
                log.push_str(&format!(
                    "[remount,rw] {}\n",
                    String::from_utf8_lossy(&o.stderr).trim()
                ));
            }
        }
    }

    let writable_after = probe_writable(target_dir).is_ok();
    // Standard fsck exit codes: 0 = no errors, 1 = filesystem errors corrected
    let fsck_ok = exit_code == 0 || exit_code == 1;
    let ok = if dry_run {
        fsck_ok
    } else {
        fsck_ok && writable_after
    };

    Ok(StorageRepairResult {
        ok,
        mode: mode.as_str().to_string(),
        tool,
        device,
        mount_point: mount_point_str,
        exit_code,
        writable_after,
        output: log.trim().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sntp_packet_roundtrip_and_local_udp_mock() {
        let req = build_sntp_request();
        assert_eq!(req.len(), 48);
        assert_eq!(req[0], 0x23);

        // Spawn local mock SNTPv4 server returning fixed timestamp 2026-06-01T12:00:00Z
        let expected_unix: u64 = 1_780_315_200;
        let ntp_secs = (expected_unix + NTP_UNIX_EPOCH_DELTA) as u32;
        let server = UdpSocket::bind("127.0.0.1:0").expect("bind mock sntp");
        let port = server.local_addr().unwrap().port();
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        let th = std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            let (n, peer) = server.recv_from(&mut buf).unwrap();
            assert_eq!(n, 48);
            assert_eq!(buf[0] & 0x07, 3); // client mode
            let mut resp = [0u8; 48];
            resp[0] = (0 << 6) | (4 << 3) | 4; // LI=0, VN=4, Mode=4 (Server)
            resp[1] = 2; // Stratum 2
            resp[40..44].copy_from_slice(&ntp_secs.to_be_bytes());
            resp[44..48].copy_from_slice(&0x8000_0000u32.to_be_bytes()); // 0.5s
            server.send_to(&resp, peer).unwrap();
        });

        let sample = query_sntp_server(&format!("127.0.0.1:{port}"), Duration::from_secs(2))
            .expect("query mock sntp");
        th.join().unwrap();
        assert_eq!(sample.unix_secs, expected_unix);
        assert!((sample.nanos as i64 - 500_000_000).abs() <= 1);
        assert_eq!(format_utc_iso(sample.unix_secs), "2026-06-01T12:00:00Z");

        // Reject Kiss-o'-Death stratum 0
        let mut kod = [0u8; 48];
        kod[0] = 0x24;
        kod[1] = 0;
        assert!(parse_sntp_response(&kod).is_err());
    }

    #[test]
    fn timezone_validation_and_clock_config_roundtrip() {
        assert_eq!(
            validate_timezone_name("Asia/Shanghai").unwrap(),
            "Asia/Shanghai"
        );
        assert_eq!(validate_timezone_name("UTC").unwrap(), "UTC");
        assert!(validate_timezone_name("../etc/passwd").is_err());
        assert!(validate_timezone_name("/Asia/Shanghai").is_err());
        assert!(validate_timezone_name("Asia/Shanghai; rm -rf /").is_err());

        let root =
            std::env::temp_dir().join(format!("fluxui_clock_cfg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let cfg_path = ClockConfig::path_for_prefs(&root.join("user.toml"));
        let cfg = ClockConfig {
            timezone: "Asia/Tokyo".into(),
            ntp_enabled: false,
            ntp_server: "time.cloudflare.com".into(),
            last_sync_unix: 1_780_315_200,
            last_sync_server: "time.cloudflare.com".into(),
        };
        cfg.save(&cfg_path).unwrap();
        let loaded = ClockConfig::load(&cfg_path);
        assert_eq!(loaded, cfg);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn proc_mounts_parsing_ro_detection_and_fsck_selection() {
        let root =
            std::env::temp_dir().join(format!("fluxui_storage_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let canon_root = fs::canonicalize(&root).unwrap();
        let root_str = canon_root.to_string_lossy();

        let sample_mounts = format!(
            "/dev/mmcblk0p2 / ext4 rw,relatime 0 0\n\
             /dev/mmcblk1p1 {root_str} exfat ro,noatime,fmask=0022 0 0\n"
        );
        let mounts = parse_proc_mounts(&sample_mounts);
        assert_eq!(mounts.len(), 2);
        assert!(mounts[1].is_read_only);

        let health = inspect_storage_health_with(&sample_mounts, &root);
        assert_eq!(health.status, "read_only");
        assert!(health.mount_is_ro);
        assert_eq!(health.device.as_deref(), Some("/dev/mmcblk1p1"));
        assert_eq!(health.fs_type.as_deref(), Some("exfat"));

        let healthy_mounts = format!(
            "/dev/mmcblk0p2 / ext4 rw,relatime 0 0\n\
             /dev/mmcblk1p1 {root_str} vfat rw,noatime 0 0\n"
        );
        let health_ok = inspect_storage_health_with(&healthy_mounts, &root);
        assert_eq!(health_ok.status, "healthy");
        assert!(!health_ok.mount_is_ro);
        assert!(health_ok.write_probe_ok);

        let (vfat_bins, vfat_args) = select_fsck_spec("vfat", "/dev/mmcblk1p1", false);
        assert_eq!(vfat_bins[0], "fsck.vfat");
        assert_eq!(vfat_args, vec!["-a", "-w", "/dev/mmcblk1p1"]);

        let (exfat_bins, exfat_args) = select_fsck_spec("exfat", "/dev/mmcblk1p1", true);
        assert_eq!(exfat_bins[0], "fsck.exfat");
        assert_eq!(exfat_args, vec!["-n", "/dev/mmcblk1p1"]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn repair_target_guard_rejects_system_mounts_and_bad_devices() {
        assert!(validate_repair_target("/dev/mmcblk1p1", Path::new("/mnt/sdcard")).is_ok());
        assert!(validate_repair_target("/dev/mmcblk0p2", Path::new("/")).is_err());
        assert!(validate_repair_target("/dev/mmcblk0p1", Path::new("/boot")).is_err());
        assert!(validate_repair_target("/dev/mmcblk0p3", Path::new("/run/emmc-sys")).is_err());
        assert!(validate_repair_target("tmpfs", Path::new("/mnt/sdcard")).is_err());
        assert!(validate_repair_target("/dev/sda1;reboot", Path::new("/mnt/sdcard")).is_err());
    }
}
