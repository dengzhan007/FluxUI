//! Zero-dependency pure-Rust RFC 959 FTP server embedded in `flux-web`.
//!
//! Designed specifically for Pocket AIS BaseOS (where neither `vsftpd` nor BusyBox `ftpd`
//! is installed). Supports passive mode (`PASV`), UTF-8 filenames (`FEAT` / `OPTS UTF8 ON`),
//! directory listing (`LIST` / `NLST` / `MLSD`), file transfers (`RETR` / `STOR`),
//! management (`SIZE` / `DELE` / `MKD` / `RMD` / `RNFR` / `RNTO`), and strict path-jail
//! enforcement preventing `..` traversal or symlink escape outside `root_dir`.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const DEFAULT_FTP_PORT: u16 = 21;
pub const FALLBACK_FTP_PORT: u16 = 2121;
pub const DEFAULT_FTP_USER: &str = "root";
pub const DEFAULT_FTP_PASS: &str = "root";
const MAX_CONCURRENT_FTP_CLIENTS: usize = 8;

pub struct FtpServerHandle {
    pub port: u16,
    stop: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}

impl FtpServerHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for FtpServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn spawn_ftp_server(
    root_dir: PathBuf,
    preferred_port: u16,
    fallback_port: Option<u16>,
    expected_user: String,
    expected_pass: String,
    lan_ip: String,
) -> Result<FtpServerHandle, String> {
    let bind_ip = "0.0.0.0";
    let (listener, port) = match TcpListener::bind((bind_ip, preferred_port)) {
        Ok(l) => {
            let p = l.local_addr().map(|a| a.port()).unwrap_or(preferred_port);
            (l, p)
        }
        Err(first_err) => {
            if let Some(fb) = fallback_port {
                let l = TcpListener::bind((bind_ip, fb)).map_err(|fb_err| {
                    format!("FTP bind failed on :{preferred_port} ({first_err}) and :{fb} ({fb_err})")
                })?;
                let p = l.local_addr().map(|a| a.port()).unwrap_or(fb);
                (l, p)
            } else {
                return Err(format!("FTP bind failed on :{preferred_port}: {first_err}"));
            }
        }
    };

    let _ = listener.set_nonblocking(true);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let active_clients = Arc::new(AtomicUsize::new(0));
    let root_canonical = fs::canonicalize(&root_dir).unwrap_or(root_dir);

    struct ActiveClientGuard(Arc<AtomicUsize>);
    impl Drop for ActiveClientGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::AcqRel);
        }
    }

    let join = thread::Builder::new()
        .name("fluxui-ftp".into())
        .spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _peer)) => {
                        let prev = active_clients.fetch_add(1, Ordering::AcqRel);
                        if prev >= MAX_CONCURRENT_FTP_CLIENTS {
                            active_clients.fetch_sub(1, Ordering::AcqRel);
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                            let _ = send_reply(&mut stream, 421, "Too many connections");
                            continue;
                        }
                        let guard = ActiveClientGuard(Arc::clone(&active_clients));
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(120)));
                        let root_c = root_canonical.clone();
                        let user_c = expected_user.clone();
                        let pass_c = expected_pass.clone();
                        let ip_c = lan_ip.clone();
                        let stop_c = Arc::clone(&stop_bg);
                        let _ = thread::Builder::new()
                            .name("fluxui-ftp-client".into())
                            .spawn(move || {
                                let _client_guard = guard;
                                handle_client(stream, &root_c, &user_c, &pass_c, &ip_c, &stop_c);
                            });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(80));
                    }
                    Err(_) => {
                        thread::sleep(Duration::from_millis(80));
                    }
                }
            }
        })
        .map_err(|e| format!("failed to spawn FTP thread: {e}"))?;

    Ok(FtpServerHandle {
        port,
        stop,
        join: Some(join),
    })
}

fn send_reply(stream: &mut TcpStream, code: u16, msg: &str) -> std::io::Result<()> {
    write!(stream, "{code} {msg}\r\n")?;
    stream.flush()
}

/// Normalize a virtual FTP path (always rooted with `/`, no `..` escaping above `/`).
fn normalize_virtual_path(cwd: &str, arg: &str) -> String {
    let base = if arg.starts_with('/') {
        arg.to_string()
    } else if cwd == "/" {
        format!("/{arg}")
    } else {
        format!("{cwd}/{arg}")
    };
    let mut parts: Vec<&str> = Vec::new();
    let normalized = base.replace('\\', "/");
    for seg in normalized.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let _ = parts.pop();
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", parts.join("/"))
    }
}

/// Resolve a virtual FTP path inside `root` and ensure neither existing targets nor
/// symlink ancestors escape `root`.
fn resolve_jailed_path(root: &Path, cwd: &str, raw_arg: &str) -> Result<(String, PathBuf), &'static str> {
    if raw_arg.contains('\0') {
        return Err("invalid path");
    }
    // Reject explicit parent traversal that escapes root if raw arg tries to escape
    let vpath = normalize_virtual_path(cwd, raw_arg);
    let mut candidate = root.to_path_buf();
    for comp in Path::new(vpath.trim_start_matches('/')).components() {
        match comp {
            Component::Normal(s) => candidate.push(s),
            Component::CurDir => {}
            _ => return Err("path traversal denied"),
        }
    }

    // Verify canonical path (for existing paths) or nearest existing ancestor (for new files/dirs).
    let root_canon = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut check = candidate.as_path();
    loop {
        if check.exists() || check.symlink_metadata().is_ok() {
            let canon = fs::canonicalize(check).map_err(|_| "symlink escape denied")?;
            if !canon.starts_with(&root_canon) {
                return Err("path escapes root");
            }
            break;
        }
        match check.parent() {
            Some(p) if p != check => check = p,
            _ => return Err("path escapes root"),
        }
    }

    Ok((vpath, candidate))
}

fn parse_ipv4_octets(stream: &TcpStream, fallback_ip: &str) -> [u8; 4] {
    if let Ok(local) = stream.local_addr() {
        if let IpAddr::V4(v4) = local.ip() {
            if !v4.is_unspecified() {
                return v4.octets();
            }
        }
    }
    if let Ok(v4) = fallback_ip.parse::<Ipv4Addr>() {
        return v4.octets();
    }
    [127, 0, 0, 1]
}

fn accept_pasv(listener: Option<TcpListener>, stop: &AtomicBool) -> Option<TcpStream> {
    let l = listener?;
    let _ = l.set_nonblocking(true);
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline && !stop.load(Ordering::Acquire) {
        match l.accept() {
            Ok((s, _)) => {
                let _ = s.set_nonblocking(false);
                let _ = s.set_read_timeout(Some(Duration::from_secs(120)));
                let _ = s.set_write_timeout(Some(Duration::from_secs(120)));
                return Some(s);
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(15));
            }
            Err(_) => return None,
        }
    }
    None
}

fn format_list_line(name: &str, meta: &fs::Metadata) -> String {
    let kind = if meta.is_dir() { 'd' } else { '-' };
    let perms = if meta.is_dir() { "rwxr-xr-x" } else { "rw-r--r--" };
    let size = if meta.is_dir() { 0 } else { meta.len() };
    let (month, day, hh_mm) = format_unix_ls_time(meta.modified().unwrap_or(UNIX_EPOCH));
    format!("{kind}{perms} 1 root root {size:>10} {month} {day:>2} {hh_mm} {name}\r\n")
}

fn format_mlsd_line(name: &str, meta: &fs::Metadata) -> String {
    let ftype = if meta.is_dir() { "dir" } else { "file" };
    let size = if meta.is_dir() { 0 } else { meta.len() };
    let modify = format_mlsd_time(meta.modified().unwrap_or(UNIX_EPOCH));
    format!("type={ftype};size={size};modify={modify}; {name}\r\n")
}

fn format_unix_ls_time(t: SystemTime) -> (&'static str, u32, String) {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (_y, m, d, hh, mm, _ss) = civil_from_unix(secs as i64);
    let mon = MONTHS[(m.saturating_sub(1) as usize).min(11)];
    (mon, d, format!("{hh:02}:{mm:02}"))
}

fn format_mlsd_time(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (y, m, d, hh, mm, ss) = civil_from_unix(secs as i64);
    format!("{y:04}{m:02}{d:02}{hh:02}{mm:02}{ss:02}")
}

fn civil_from_unix(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hh = (sod / 3600) as u32;
    let mm = ((sod % 3600) / 60) as u32;
    let ss = (sod % 60) as u32;
    // Howard Hinnant's civil_from_days
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, hh, mm, ss)
}

fn handle_client(
    mut ctrl: TcpStream,
    root: &Path,
    expected_user: &str,
    expected_pass: &str,
    lan_ip: &str,
    stop: &AtomicBool,
) {
    if send_reply(&mut ctrl, 220, "FluxOS FTP Server ready").is_err() {
        return;
    }
    let Ok(ctrl_clone) = ctrl.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(ctrl_clone);
    let mut line = String::new();

    let mut pending_user: Option<String> = None;
    let mut authed = false;
    let mut cwd = "/".to_string();
    let mut pasv_listener: Option<TcpListener> = None;
    let mut rename_from: Option<PathBuf> = None;

    while !stop.load(Ordering::Acquire) {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            continue;
        }
        let (cmd_raw, arg) = match trimmed.split_once(' ') {
            Some((c, a)) => (c, a),
            None => (trimmed, ""),
        };
        let cmd = cmd_raw.to_ascii_uppercase();

        match cmd.as_str() {
            "USER" => {
                pending_user = Some(arg.to_string());
                authed = false;
                let _ = send_reply(&mut ctrl, 331, "Password required");
            }
            "PASS" => {
                let ok = pending_user.as_deref() == Some(expected_user) && arg == expected_pass;
                if ok {
                    authed = true;
                    let _ = send_reply(&mut ctrl, 230, "Login successful");
                } else {
                    authed = false;
                    let _ = send_reply(&mut ctrl, 530, "Login incorrect");
                }
            }
            "QUIT" => {
                let _ = send_reply(&mut ctrl, 221, "Goodbye");
                break;
            }
            "NOOP" => {
                let _ = send_reply(&mut ctrl, 200, "OK");
            }
            "SYST" => {
                let _ = send_reply(&mut ctrl, 215, "UNIX Type: L8");
            }
            "FEAT" => {
                let _ = write!(
                    ctrl,
                    "211-Features:\r\n UTF8\r\n SIZE\r\n MLSD\r\n PASV\r\n211 End\r\n"
                );
                let _ = ctrl.flush();
            }
            "OPTS" => {
                if arg.to_ascii_uppercase().starts_with("UTF8") {
                    let _ = send_reply(&mut ctrl, 200, "UTF8 mode enabled");
                } else {
                    let _ = send_reply(&mut ctrl, 501, "Unsupported option");
                }
            }
            "TYPE" => {
                let t = arg.trim().to_ascii_uppercase();
                if t == "I" || t == "A" || t.starts_with("I ") || t.starts_with("A ") {
                    let _ = send_reply(&mut ctrl, 200, &format!("Type set to {t}"));
                } else {
                    let _ = send_reply(&mut ctrl, 504, "Unsupported type");
                }
            }
            "ABOR" => {
                pasv_listener = None;
                let _ = send_reply(&mut ctrl, 226, "Abort successful");
            }
            _ if !authed => {
                let _ = send_reply(&mut ctrl, 530, "Please login with USER and PASS");
            }
            "PWD" | "XPWD" => {
                let _ = send_reply(&mut ctrl, 257, &format!("\"{cwd}\" is current directory"));
            }
            "CWD" => match resolve_jailed_path(root, &cwd, arg) {
                Ok((vpath, real)) if real.is_dir() => {
                    cwd = vpath;
                    let _ = send_reply(&mut ctrl, 250, "Directory changed");
                }
                _ => {
                    let _ = send_reply(&mut ctrl, 550, "Failed to change directory");
                }
            },
            "CDUP" => {
                if let Ok((vpath, real)) = resolve_jailed_path(root, &cwd, "..") {
                    if real.is_dir() {
                        cwd = vpath;
                        let _ = send_reply(&mut ctrl, 250, "Directory changed");
                        continue;
                    }
                }
                let _ = send_reply(&mut ctrl, 550, "Failed to change directory");
            }
            "PASV" => match TcpListener::bind(("0.0.0.0", 0)) {
                Ok(l) => {
                    let port = l.local_addr().map(|a| a.port()).unwrap_or(0);
                    let oct = parse_ipv4_octets(&ctrl, lan_ip);
                    let p1 = port >> 8;
                    let p2 = port & 0xFF;
                    pasv_listener = Some(l);
                    let _ = send_reply(
                        &mut ctrl,
                        227,
                        &format!(
                            "Entering Passive Mode ({},{},{},{},{p1},{p2}).",
                            oct[0], oct[1], oct[2], oct[3]
                        ),
                    );
                }
                Err(_) => {
                    let _ = send_reply(&mut ctrl, 425, "Cannot open passive listener");
                }
            },
            "LIST" | "NLST" | "MLSD" => {
                let target_arg = if cmd == "MLSD" {
                    arg.trim()
                } else {
                    arg.split_whitespace()
                        .filter(|s| !s.starts_with('-'))
                        .collect::<Vec<_>>()
                        .join(" ")
                        .leak()
                };
                let target_arg = if target_arg.is_empty() { "." } else { target_arg };
                let Ok((_, dir_path)) = resolve_jailed_path(root, &cwd, target_arg) else {
                    pasv_listener = None;
                    let _ = send_reply(&mut ctrl, 550, "Access denied");
                    continue;
                };
                let _ = send_reply(&mut ctrl, 150, "Opening data connection for listing");
                let Some(mut data) = accept_pasv(pasv_listener.take(), stop) else {
                    let _ = send_reply(&mut ctrl, 425, "Data connection failed");
                    continue;
                };
                let ok = if dir_path.is_dir() {
                    if let Ok(rd) = fs::read_dir(&dir_path) {
                        for entry in rd.flatten() {
                            let name = entry.file_name().to_string_lossy().into_owned();
                            let Ok(meta) = entry.metadata() else { continue };
                            let row = match cmd.as_str() {
                                "NLST" => format!("{name}\r\n"),
                                "MLSD" => format_mlsd_line(&name, &meta),
                                _ => format_list_line(&name, &meta),
                            };
                            if data.write_all(row.as_bytes()).is_err() {
                                break;
                            }
                        }
                        true
                    } else {
                        false
                    }
                } else if dir_path.is_file() {
                    if let Ok(meta) = dir_path.metadata() {
                        let name = dir_path
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let row = match cmd.as_str() {
                            "NLST" => format!("{name}\r\n"),
                            "MLSD" => format_mlsd_line(&name, &meta),
                            _ => format_list_line(&name, &meta),
                        };
                        data.write_all(row.as_bytes()).is_ok()
                    } else {
                        false
                    }
                } else {
                    false
                };
                drop(data);
                if ok {
                    let _ = send_reply(&mut ctrl, 226, "Directory send OK");
                } else {
                    let _ = send_reply(&mut ctrl, 550, "Failed to list directory");
                }
            }
            "SIZE" => match resolve_jailed_path(root, &cwd, arg) {
                Ok((_, real)) if real.is_file() => match real.metadata() {
                    Ok(m) => {
                        let _ = send_reply(&mut ctrl, 213, &m.len().to_string());
                    }
                    Err(_) => {
                        let _ = send_reply(&mut ctrl, 550, "Could not stat file");
                    }
                },
                _ => {
                    let _ = send_reply(&mut ctrl, 550, "File not found");
                }
            },
            "RETR" => match resolve_jailed_path(root, &cwd, arg) {
                Ok((_, real)) if real.is_file() => match File::open(&real) {
                    Ok(mut file) => {
                        let _ = send_reply(&mut ctrl, 150, "Opening binary mode data connection");
                        let Some(mut data) = accept_pasv(pasv_listener.take(), stop) else {
                            let _ = send_reply(&mut ctrl, 425, "Data connection failed");
                            continue;
                        };
                        let res = std::io::copy(&mut file, &mut data);
                        drop(data);
                        if res.is_ok() {
                            let _ = send_reply(&mut ctrl, 226, "Transfer complete");
                        } else {
                            let _ = send_reply(&mut ctrl, 426, "Transfer aborted");
                        }
                    }
                    Err(_) => {
                        pasv_listener = None;
                        let _ = send_reply(&mut ctrl, 550, "Failed to open file");
                    }
                },
                _ => {
                    pasv_listener = None;
                    let _ = send_reply(&mut ctrl, 550, "File not found");
                }
            },
            "STOR" => match resolve_jailed_path(root, &cwd, arg) {
                Ok((_, real)) => {
                    if let Some(parent) = real.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    match File::create(&real) {
                        Ok(mut file) => {
                            let _ =
                                send_reply(&mut ctrl, 150, "Ok to send data");
                            let Some(mut data) = accept_pasv(pasv_listener.take(), stop) else {
                                let _ = send_reply(&mut ctrl, 425, "Data connection failed");
                                continue;
                            };
                            let mut buf = [0u8; 32 * 1024];
                            let mut ok = true;
                            loop {
                                match data.read(&mut buf) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        if file.write_all(&buf[..n]).is_err() {
                                            ok = false;
                                            break;
                                        }
                                    }
                                    Err(_) => {
                                        ok = false;
                                        break;
                                    }
                                }
                            }
                            let _ = file.flush();
                            drop(data);
                            if ok {
                                let _ = send_reply(&mut ctrl, 226, "Transfer complete");
                            } else {
                                let _ = send_reply(&mut ctrl, 426, "Write failed");
                            }
                        }
                        Err(_) => {
                            pasv_listener = None;
                            let _ = send_reply(&mut ctrl, 550, "Failed to create file");
                        }
                    }
                }
                Err(_) => {
                    pasv_listener = None;
                    let _ = send_reply(&mut ctrl, 550, "Access denied");
                }
            },
            "DELE" => match resolve_jailed_path(root, &cwd, arg) {
                Ok((_, real)) if fs::remove_file(&real).is_ok() => {
                    let _ = send_reply(&mut ctrl, 250, "File deleted");
                }
                _ => {
                    let _ = send_reply(&mut ctrl, 550, "Delete failed");
                }
            },
            "MKD" | "XMKD" => match resolve_jailed_path(root, &cwd, arg) {
                Ok((vpath, real)) if fs::create_dir_all(&real).is_ok() => {
                    let _ = send_reply(&mut ctrl, 257, &format!("\"{vpath}\" created"));
                }
                _ => {
                    let _ = send_reply(&mut ctrl, 550, "Create directory failed");
                }
            },
            "RMD" | "XRMD" => match resolve_jailed_path(root, &cwd, arg) {
                Ok((_, real)) if fs::remove_dir(&real).is_ok() => {
                    let _ = send_reply(&mut ctrl, 250, "Directory removed");
                }
                _ => {
                    let _ = send_reply(&mut ctrl, 550, "Remove directory failed");
                }
            },
            "RNFR" => match resolve_jailed_path(root, &cwd, arg) {
                Ok((_, real)) if real.exists() => {
                    rename_from = Some(real);
                    let _ = send_reply(&mut ctrl, 350, "Ready for RNTO");
                }
                _ => {
                    rename_from = None;
                    let _ = send_reply(&mut ctrl, 550, "Source not found");
                }
            },
            "RNTO" => {
                if let Some(from) = rename_from.take() {
                    match resolve_jailed_path(root, &cwd, arg) {
                        Ok((_, to)) if fs::rename(&from, &to).is_ok() => {
                            let _ = send_reply(&mut ctrl, 250, "Rename successful");
                        }
                        _ => {
                            let _ = send_reply(&mut ctrl, 550, "Rename failed");
                        }
                    }
                } else {
                    let _ = send_reply(&mut ctrl, 503, "RNFR required first");
                }
            }
            _ => {
                let _ = send_reply(&mut ctrl, 502, "Command not implemented");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_line(reader: &mut BufReader<TcpStream>) -> String {
        let mut s = String::new();
        reader.read_line(&mut s).expect("read reply");
        s
    }

    fn cmd(writer: &mut TcpStream, reader: &mut BufReader<TcpStream>, line: &str) -> String {
        write!(writer, "{line}\r\n").expect("write cmd");
        writer.flush().expect("flush cmd");
        read_line(reader)
    }

    fn open_pasv(writer: &mut TcpStream, reader: &mut BufReader<TcpStream>) -> TcpStream {
        let resp = cmd(writer, reader, "PASV");
        assert!(resp.starts_with("227"), "unexpected PASV reply: {resp}");
        let start = resp.find('(').unwrap() + 1;
        let end = resp.find(')').unwrap();
        let nums: Vec<u16> = resp[start..end]
            .split(',')
            .map(|n| n.trim().parse().unwrap())
            .collect();
        let port = (nums[4] << 8) | nums[5];
        TcpStream::connect(("127.0.0.1", port)).expect("connect pasv")
    }

    #[test]
    fn ftp_auth_crud_and_traversal_defense() {
        let root = std::env::temp_dir().join(format!(
            "fluxui_ftp_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();

        let mut handle = spawn_ftp_server(
            root.clone(),
            0,
            None,
            "root".into(),
            "root".into(),
            "127.0.0.1".into(),
        )
        .expect("spawn ftp");

        let mut ctrl = TcpStream::connect(("127.0.0.1", handle.port)).expect("connect");
        let mut reader = BufReader::new(ctrl.try_clone().unwrap());
        assert!(read_line(&mut reader).starts_with("220"));

        // Reject wrong password
        assert!(cmd(&mut ctrl, &mut reader, "USER root").starts_with("331"));
        assert!(cmd(&mut ctrl, &mut reader, "PASS wrong").starts_with("530"));

        // Accept root/root
        assert!(cmd(&mut ctrl, &mut reader, "USER root").starts_with("331"));
        assert!(cmd(&mut ctrl, &mut reader, "PASS root").starts_with("230"));

        // MKD + STOR
        assert!(cmd(&mut ctrl, &mut reader, "MKD testdir").starts_with("257"));
        assert!(cmd(&mut ctrl, &mut reader, "CWD testdir").starts_with("250"));
        let mut data = open_pasv(&mut ctrl, &mut reader);
        assert!(cmd(&mut ctrl, &mut reader, "STOR hello.txt").starts_with("150"));
        data.write_all(b"hello fluxui").unwrap();
        drop(data);
        assert!(read_line(&mut reader).starts_with("226"));

        // SIZE + RETR
        assert!(cmd(&mut ctrl, &mut reader, "SIZE hello.txt").starts_with("213 12"));
        let mut data = open_pasv(&mut ctrl, &mut reader);
        assert!(cmd(&mut ctrl, &mut reader, "RETR hello.txt").starts_with("150"));
        let mut got = String::new();
        data.read_to_string(&mut got).unwrap();
        drop(data);
        assert_eq!(got, "hello fluxui");
        assert!(read_line(&mut reader).starts_with("226"));

        // LIST
        let mut data = open_pasv(&mut ctrl, &mut reader);
        assert!(cmd(&mut ctrl, &mut reader, "LIST").starts_with("150"));
        let mut listing = String::new();
        data.read_to_string(&mut listing).unwrap();
        drop(data);
        assert!(listing.contains("hello.txt"));
        assert!(read_line(&mut reader).starts_with("226"));

        // RNFR / RNTO + DELE
        assert!(cmd(&mut ctrl, &mut reader, "RNFR hello.txt").starts_with("350"));
        assert!(cmd(&mut ctrl, &mut reader, "RNTO world.txt").starts_with("250"));
        assert!(cmd(&mut ctrl, &mut reader, "DELE world.txt").starts_with("250"));

        // Path traversal clamps inside root and never reads host files
        let (_, jailed) = resolve_jailed_path(&root, "/testdir", "../../../../etc/passwd").unwrap();
        let root_canon = fs::canonicalize(&root).unwrap();
        assert!(jailed.starts_with(&root_canon));

        // QUIT
        assert!(cmd(&mut ctrl, &mut reader, "QUIT").starts_with("221"));

        handle.stop();
        let _ = fs::remove_dir_all(&root);
    }
}
