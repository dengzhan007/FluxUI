//! Pure-Rust WebDAV client (`ureq` 2 + `rustls` + `webpki-roots` + `roxmltree`, zero OpenSSL).

use crate::crypto::{base64_encode, parse_http_date_unix};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub fn basic_auth_header(username: &str, password: &str) -> String {
    let token = base64_encode(format!("{username}:{password}").as_bytes());
    format!("Basic {token}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime_unix: Option<u64>,
    pub etag: Option<String>,
}

pub struct WebDavClient {
    agent: ureq::Agent,
    base_url: String,
    auth_header: Option<String>,
}

impl WebDavClient {
    pub fn new(endpoint: &str, username: &str, password: &str, timeout_secs: u64) -> Self {
        let dur = Duration::from_secs(timeout_secs.clamp(1, 30));
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(dur)
            .timeout_read(dur)
            .timeout_write(dur)
            .build();
        let auth_header = if username.is_empty() && password.is_empty() {
            None
        } else {
            Some(basic_auth_header(username, password))
        };
        Self {
            agent,
            base_url: endpoint.trim_end_matches('/').to_string(),
            auth_header,
        }
    }

    fn apply_auth(&self, req: ureq::Request) -> ureq::Request {
        if let Some(auth) = &self.auth_header {
            req.set("Authorization", auth)
        } else {
            req
        }
    }

    fn url_for(&self, rel_path: &str) -> String {
        let trimmed = rel_path.trim_matches('/');
        if trimmed.is_empty() {
            return format!("{}/", self.base_url);
        }
        let encoded: Vec<String> = trimmed
            .split('/')
            .filter(|s| !s.is_empty())
            .map(percent_encode_segment)
            .collect();
        format!("{}/{}", self.base_url, encoded.join("/"))
    }

    pub fn mkcol_recursive(&self, rel_dir: &str) -> Result<(), String> {
        let trimmed = rel_dir.trim_matches('/');
        if trimmed.is_empty() {
            return Ok(());
        }
        let mut acc = String::new();
        for seg in trimmed.split('/').filter(|s| !s.is_empty()) {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(seg);
            let url = self.url_for(&acc);
            let req = self.apply_auth(self.agent.request("MKCOL", &url));
            match req.call() {
                Ok(_) => {}
                Err(ureq::Error::Status(code, _)) if matches!(code, 200 | 201 | 204 | 301 | 405) => {}
                Err(ureq::Error::Status(code, resp)) => {
                    return Err(format!("MKCOL {acc} HTTP {code} {}", resp.status_text()));
                }
                Err(e) => return Err(format!("MKCOL {acc} failed: {e}")),
            }
        }
        Ok(())
    }

    pub fn propfind_dir(&self, rel_dir: &str) -> Result<Vec<RemoteEntry>, String> {
        const BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:getlastmodified/><d:getcontentlength/><d:getetag/><d:resourcetype/></d:prop></d:propfind>"#;
        let url = format!("{}/", self.url_for(rel_dir).trim_end_matches('/'));
        let req = self
            .apply_auth(self.agent.request("PROPFIND", &url))
            .set("Depth", "1")
            .set("Content-Type", "application/xml; charset=utf-8");

        let resp = match req.send_string(BODY) {
            Ok(r) => r,
            Err(ureq::Error::Status(404, _)) => return Ok(Vec::new()),
            Err(ureq::Error::Status(code, r)) => {
                return Err(format!("PROPFIND {rel_dir} HTTP {code} {}", r.status_text()));
            }
            Err(e) => return Err(format!("PROPFIND {rel_dir} failed: {e}")),
        };

        let xml = resp
            .into_string()
            .map_err(|e| format!("PROPFIND read body failed: {e}"))?;
        parse_propfind_xml(&xml, &url)
    }

    pub fn get_file_atomic(&self, rel_path: &str, dest_path: &Path) -> Result<u64, String> {
        let url = self.url_for(rel_path);
        let req = self.apply_auth(self.agent.get(&url));
        let resp = match req.call() {
            Ok(r) => r,
            Err(ureq::Error::Status(code, r)) => {
                return Err(format!("GET {rel_path} HTTP {code} {}", r.status_text()));
            }
            Err(e) => return Err(format!("GET {rel_path} failed: {e}")),
        };

        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        let mut tmp_os = dest_path.as_os_str().to_os_string();
        tmp_os.push(".tmp");
        let tmp_path = PathBuf::from(tmp_os);

        let bytes = {
            let mut reader = resp.into_reader();
            let mut out = File::create(&tmp_path)
                .map_err(|e| format!("failed to create {}: {e}", tmp_path.display()))?;
            io::copy(&mut reader, &mut out)
                .map_err(|e| format!("failed to write {}: {e}", tmp_path.display()))?
        };

        fs::rename(&tmp_path, dest_path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("failed to rename {}: {e}", dest_path.display())
        })?;
        Ok(bytes)
    }

    pub fn put_file(&self, rel_path: &str, src_path: &Path) -> Result<Option<String>, String> {
        let file = File::open(src_path)
            .map_err(|e| format!("failed to open {}: {e}", src_path.display()))?;
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        let url = self.url_for(rel_path);
        let req = self
            .apply_auth(self.agent.put(&url))
            .set("Content-Type", "application/octet-stream")
            .set("Content-Length", &len.to_string());

        let resp = match req.send(file) {
            Ok(r) => r,
            Err(ureq::Error::Status(code, r)) => {
                return Err(format!("PUT {rel_path} HTTP {code} {}", r.status_text()));
            }
            Err(e) => return Err(format!("PUT {rel_path} failed: {e}")),
        };
        Ok(resp.header("ETag").map(|s| s.trim_matches('"').to_string()))
    }

    pub fn test_connection(&self, remote_root: &str) -> Result<usize, String> {
        self.mkcol_recursive(remote_root)?;
        let entries = self.propfind_dir(remote_root)?;
        Ok(entries.len())
    }
}

fn parse_propfind_xml(xml: &str, request_url: &str) -> Result<Vec<RemoteEntry>, String> {
    let doc = roxmltree::Document::parse(xml)
        .map_err(|e| format!("invalid WebDAV XML response: {e}"))?;
    let req_path = extract_url_path(request_url);
    let mut out = Vec::new();

    for node in doc.descendants().filter(|n| n.has_tag_name("response")) {
        let Some(href_raw) = node
            .children()
            .find(|c| c.has_tag_name("href"))
            .and_then(|c| c.text())
        else {
            continue;
        };
        let href_path = extract_url_path(href_raw);
        let norm_href = href_path.trim_end_matches('/');
        let norm_req = req_path.trim_end_matches('/');
        if norm_href == norm_req {
            continue;
        }
        let seg = norm_href.rsplit('/').next().unwrap_or("");
        let name = percent_decode(seg);
        if name.is_empty() {
            continue;
        }

        let mut is_dir = href_raw.ends_with('/');
        let mut size: u64 = 0;
        let mut mtime_unix: Option<u64> = None;
        let mut etag: Option<String> = None;

        for prop in node.descendants().filter(|n| n.has_tag_name("prop")) {
            for child in prop.children().filter(|c| c.is_element()) {
                match child.tag_name().name() {
                    "resourcetype" => {
                        if child.children().any(|r| r.has_tag_name("collection")) {
                            is_dir = true;
                        }
                    }
                    "getcontentlength" => {
                        if let Some(txt) = child.text() {
                            size = txt.trim().parse().unwrap_or(0);
                        }
                    }
                    "getlastmodified" => {
                        if let Some(txt) = child.text() {
                            mtime_unix = parse_http_date_unix(txt);
                        }
                    }
                    "getetag" => {
                        if let Some(txt) = child.text() {
                            let cleaned = txt.trim().trim_matches('"').to_string();
                            if !cleaned.is_empty() {
                                etag = Some(cleaned);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        out.push(RemoteEntry {
            name,
            is_dir,
            size,
            mtime_unix,
            etag,
        });
    }
    Ok(out)
}

fn extract_url_path(raw: &str) -> String {
    let without_scheme = if let Some(idx) = raw.find("://") {
        let rest = &raw[idx + 3..];
        rest.find('/').map(|p| &rest[p..]).unwrap_or("/")
    } else {
        raw
    };
    without_scheme.split('?').next().unwrap_or("/").to_string()
}

fn percent_encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for &b in seg.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
