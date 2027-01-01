//! LinkSave CLI (`--json` NDJSON `linksave/v1`, `protocol: 1`) adapter.
//!
//! Invokes the external `linksave` binary (from `luguiyi/LinkSave`) as a one-shot
//! subprocess so FluxUI stays insulated from upstream `layout` / `meta.json` schema
//! changes while gaining full WebDAV, `linksave-server` HTTP, S3, 3-way arbitration,
//! and `linkSlot` cross-frontend save interoperability.

use crate::{
    CloudProfile, CloudSyncConfig, ConflictResolution, ConflictStore, SyncConflict, SyncDirection,
    SyncSummary, make_conflict_backup_path, now_unix_secs,
};
use flux_core::{PlatformDef, scan_platform};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const LINKSAVE_DATA_DIR_NAME: &str = ".flux_linksave";

fn de_opt_u64_tolerant<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<serde_json::Value>::deserialize(deserializer)?;
    match val {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Number(n)) => Ok(n.as_u64()),
        Some(serde_json::Value::String(s)) => Ok(s.trim().parse::<u64>().ok()),
        Some(_) => Ok(None),
    }
}

fn de_u32_tolerant<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<serde_json::Value>::deserialize(deserializer)?;
    match val {
        Some(serde_json::Value::Number(n)) => Ok(n.as_u64().unwrap_or(0) as u32),
        Some(serde_json::Value::String(s)) => Ok(s.trim().parse::<u32>().unwrap_or(0)),
        _ => Ok(0),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkSaveProbe {
    pub installed: bool,
    pub bin_path: Option<String>,
    pub version: Option<String>,
    pub features: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkSaveSideMeta {
    #[serde(default, deserialize_with = "de_opt_u64_tolerant")]
    pub version: Option<u64>,
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkSaveUnitResult {
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub result: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub direction: Option<String>,
    #[serde(default, deserialize_with = "de_opt_u64_tolerant")]
    pub version: Option<u64>,
    #[serde(default)]
    pub cloud: Option<LinkSaveSideMeta>,
    #[serde(default)]
    pub local: Option<LinkSaveSideMeta>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkSaveResult {
    #[serde(default)]
    pub schema: String,
    #[serde(default, deserialize_with = "de_u32_tolerant")]
    pub protocol: u32,
    #[serde(default)]
    pub event: String,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub result: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub direction: Option<String>,
    #[serde(default, deserialize_with = "de_opt_u64_tolerant")]
    pub version: Option<u64>,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub conflict_units: Vec<String>,
    #[serde(default)]
    pub conflict_path: Option<String>,
    #[serde(default)]
    pub cloud: Option<LinkSaveSideMeta>,
    #[serde(default)]
    pub local: Option<LinkSaveSideMeta>,
    #[serde(default)]
    pub units: Vec<LinkSaveUnitResult>,
    #[serde(default)]
    pub data: serde_json::Value,
}

/// Locate the `linksave` CLI executable across env overrides, BaseOS package dir,
/// sibling `bin/`, standard device paths, and `PATH`.
pub fn find_linksave_bin() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("FLUXUI_LINKSAVE_BIN").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(raw);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(pkg) = std::env::var_os("FLUXOS_PACKAGE_DIR")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("BASEOS_PACKAGE_DIR").filter(|v| !v.is_empty()))
    {
        let p = PathBuf::from(pkg).join("bin").join("linksave");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            for cand in [parent.join("linksave"), parent.join("bin").join("linksave")] {
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    for fixed in [
        "/mnt/sdcard/Frontends/fluxui/bin/linksave",
        "/mnt/sdcard/bin/linksave",
        "/usr/local/bin/linksave",
        "/usr/bin/linksave",
    ] {
        let p = PathBuf::from(fixed);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let cand = dir.join("linksave");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn parse_ndjson_result_with_raw(
    stdout: &str,
) -> Result<(LinkSaveResult, serde_json::Value), String> {
    let mut last_result: Option<(LinkSaveResult, serde_json::Value)> = None;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.starts_with('{') {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            let is_result = val
                .get("event")
                .and_then(|v| v.as_str())
                .is_none_or(|e| e == "result");
            if is_result {
                if let Ok(parsed) = serde_json::from_value::<LinkSaveResult>(val.clone()) {
                    last_result = Some((parsed, val));
                }
            }
        }
    }
    last_result.ok_or_else(|| {
        let snippet: String = stdout.trim().chars().take(200).collect();
        format!("linksave 未返回有效 JSON 结果: {snippet}")
    })
}

/// Parse the terminal `{"event":"result", ...}` line from `linksave --json` NDJSON stdout.
pub fn parse_ndjson_result(stdout: &str) -> Result<LinkSaveResult, String> {
    parse_ndjson_result_with_raw(stdout).map(|(res, _)| res)
}

fn extract_probe_from_output(
    bin_str: String,
    success: bool,
    stdout: &str,
    stderr: &str,
) -> LinkSaveProbe {
    match parse_ndjson_result_with_raw(stdout) {
        Ok((res, raw)) => {
            let version = res
                .data
                .get("version")
                .and_then(|v| v.as_str())
                .or_else(|| raw.get("version").and_then(|v| v.as_str()))
                .or_else(|| raw.get("app_version").and_then(|v| v.as_str()))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    (!res.detail.trim().is_empty()).then(|| res.detail.trim().to_string())
                });
            let features = res
                .data
                .get("features")
                .or_else(|| raw.get("features"))
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            LinkSaveProbe {
                installed: success,
                bin_path: Some(bin_str),
                version,
                features,
                error: if success {
                    None
                } else {
                    Some(stderr.trim().to_string())
                },
            }
        }
        Err(err) => LinkSaveProbe {
            installed: false,
            bin_path: Some(bin_str),
            version: None,
            features: Vec::new(),
            error: Some(if !stderr.trim().is_empty() {
                format!("{err} ({})", stderr.trim())
            } else {
                err
            }),
        },
    }
}

/// Probe whether `linksave` CLI is installed and query its version + supported features.
pub fn probe_linksave() -> LinkSaveProbe {
    let Some(bin) = find_linksave_bin() else {
        return LinkSaveProbe {
            installed: false,
            bin_path: None,
            version: None,
            features: Vec::new(),
            error: Some("未找到 linksave 可执行文件（可放入 $FLUXOS_PACKAGE_DIR/bin/linksave 或设置 FLUXUI_LINKSAVE_BIN）".to_string()),
        };
    };
    probe_linksave_at(&bin)
}

pub fn probe_linksave_at(bin: &Path) -> LinkSaveProbe {
    let bin_str = bin.to_string_lossy().into_owned();
    let out = match Command::new(bin).args(["version", "--json"]).output() {
        Ok(o) => o,
        Err(e) => {
            return LinkSaveProbe {
                installed: false,
                bin_path: Some(bin_str),
                version: None,
                features: Vec::new(),
                error: Some(format!("无法执行 linksave: {e}")),
            };
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    extract_probe_from_output(bin_str, out.status.success(), &stdout, &stderr)
}

fn sanitize_storage_id(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            out.push(ch.to_ascii_lowercase());
        } else if ch == '_' || ch.is_whitespace() {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    let capped: String = trimmed.chars().take(32).collect();
    if capped.is_empty() || !capped.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) {
        "fluxui-cloud".to_string()
    } else {
        capped
    }
}

fn escape_toml_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn normalize_linksave_kind(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "webdav" => "webdav",
        "s3" => "s3",
        _ => "http",
    }
}

/// Generate a LinkSave `config.toml` (`active` + `[[storage]]`) for the given profile.
pub fn write_linksave_config(data_dir: &Path, profile: &CloudProfile) -> Result<PathBuf, String> {
    let cfg_dir = data_dir.join("Config");
    fs::create_dir_all(&cfg_dir)
        .map_err(|e| format!("创建 LinkSave 配置目录失败: {e}"))?;
    let cfg_path = cfg_dir.join("config.toml");

    let storage_id = sanitize_storage_id(&profile.id);
    let kind = normalize_linksave_kind(&profile.linksave_kind);
    let remote_root = {
        let t = profile.remote_root.trim().trim_matches('/');
        if t.is_empty() {
            "/linkSlot".to_string()
        } else {
            format!("/{t}")
        }
    };
    let name = if profile.name.trim().is_empty() {
        "FluxUI LinkSave".to_string()
    } else {
        profile.name.trim().chars().take(64).collect()
    };

    let mut toml = String::new();
    toml.push_str(&format!("active = {}\n\n", escape_toml_str(&storage_id)));
    toml.push_str("[sync]\n");
    toml.push_str(&format!("timeout_secs = {}\n", profile.timeout_secs.clamp(1, 600)));
    toml.push_str("retries = 2\n\n");

    toml.push_str("[[storage]]\n");
    toml.push_str(&format!("id = {}\n", escape_toml_str(&storage_id)));
    toml.push_str(&format!("name = {}\n", escape_toml_str(&name)));
    toml.push_str(&format!("kind = {}\n", escape_toml_str(kind)));
    if !profile.linksave_app.trim().is_empty() {
        toml.push_str(&format!(
            "app = {}\n",
            escape_toml_str(profile.linksave_app.trim())
        ));
    }
    toml.push_str(&format!(
        "url = {}\n",
        escape_toml_str(profile.endpoint.trim())
    ));
    toml.push_str(&format!("remote_root = {}\n", escape_toml_str(&remote_root)));

    if kind == "s3" {
        toml.push_str(&format!(
            "s3_bucket = {}\n",
            escape_toml_str(profile.s3_bucket.trim())
        ));
        toml.push_str(&format!(
            "s3_region = {}\n",
            escape_toml_str(if profile.s3_region.trim().is_empty() {
                "auto"
            } else {
                profile.s3_region.trim()
            })
        ));
        toml.push_str(&format!(
            "s3_access_key = {}\n",
            escape_toml_str(profile.s3_access_key.trim())
        ));
        toml.push_str(&format!(
            "s3_secret_key = {}\n",
            escape_toml_str(&profile.s3_secret_key)
        ));
        let ps = match profile.s3_path_style.trim().to_ascii_lowercase().as_str() {
            "on" => "on",
            "off" => "off",
            _ => "auto",
        };
        toml.push_str(&format!("s3_path_style = {}\n", escape_toml_str(ps)));
    } else {
        toml.push_str(&format!(
            "username = {}\n",
            escape_toml_str(profile.username.trim())
        ));
        toml.push_str(&format!("password = {}\n", escape_toml_str(&profile.password)));
    }

    fs::write(&cfg_path, toml)
        .map_err(|e| format!("写入 LinkSave config.toml 失败: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&cfg_path, fs::Permissions::from_mode(0o600));
    }
    Ok(cfg_path)
}

fn common_ancestor(a: &Path, b: &Path) -> PathBuf {
    let ac: Vec<Component<'_>> = a.components().collect();
    let bc: Vec<Component<'_>> = b.components().collect();
    let mut out = PathBuf::new();
    for (ca, cb) in ac.iter().zip(bc.iter()) {
        if ca == cb {
            out.push(ca.as_os_str());
        } else {
            break;
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from("/")
    } else {
        out
    }
}

fn rel_slash(root: &Path, target: &Path) -> String {
    target
        .strip_prefix(root)
        .unwrap_or(target)
        .to_string_lossy()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string()
}

/// Generate a `linksave/profile/1` JSON describing FluxUI's local Games/Saves layout.
/// Returns `(root_dir, profile_json_path)`.
pub fn write_fluxui_profile(
    data_dir: &Path,
    saves_root: &Path,
    games_dir: &Path,
    platforms: &[PlatformDef],
) -> Result<(PathBuf, PathBuf), String> {
    fs::create_dir_all(data_dir)
        .map_err(|e| format!("创建 LinkSave 数据目录失败: {e}"))?;
    let abs_saves = fs::canonicalize(saves_root).unwrap_or_else(|_| saves_root.to_path_buf());
    let abs_games = fs::canonicalize(games_dir).unwrap_or_else(|_| games_dir.to_path_buf());
    let root = common_ancestor(&abs_saves, &abs_games);
    let games_rel = rel_slash(&root, &abs_games);
    let saves_rel = rel_slash(&root, &abs_saves);

    let mut seen_dirs: BTreeSet<String> = BTreeSet::new();
    let mut plat_entries = Vec::new();
    for p in platforms {
        let dir = if p.rom_dir.trim().is_empty() {
            p.id.clone()
        } else {
            p.rom_dir.clone()
        };
        if !seen_dirs.insert(dir.clone()) {
            continue;
        }
        let exts: Vec<String> = p
            .extensions
            .iter()
            .map(|e| e.trim_start_matches('.').to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .collect();
        plat_entries.push(serde_json::json!({
            "dir": dir,
            "cloud": p.id,
            "rom_ext": exts,
            "cores": []
        }));
    }

    let profile_json = serde_json::json!({
        "schema": "linksave/profile/1",
        "id": "fluxui",
        "roots": {
            "games": if games_rel.is_empty() { "Games" } else { &games_rel },
            "states": if saves_rel.is_empty() { "Saves" } else { &saves_rel },
            "saves": if saves_rel.is_empty() { "Saves" } else { &saves_rel }
        },
        "platforms": plat_entries,
        "units": {
            "state": {
                "scope": "none",
                "layout": "plain",
                "local": "{states}/{platform}/{game}/",
                "cloud": "{platform}/{sha}/state"
            },
            "sav": {
                "scope": "none",
                "layout": "plain",
                "local": "{saves}/{platform}/{game}.srm",
                "cloud": "{platform}/{sha}/sav"
            }
        }
    });

    let profile_path = data_dir.join("fluxui_profile.json");
    let raw = serde_json::to_string_pretty(&profile_json)
        .map_err(|e| format!("序列化 fluxui_profile.json 失败: {e}"))?;
    fs::write(&profile_path, raw)
        .map_err(|e| format!("写入 fluxui_profile.json 失败: {e}"))?;
    Ok((root, profile_path))
}

fn build_base_cmd(
    bin: &Path,
    root: &Path,
    data_dir: &Path,
    cfg_path: &Path,
    profile_path: &Path,
    profile: &CloudProfile,
) -> Command {
    let mut cmd = Command::new(bin);
    cmd.args([
        "--root",
        &root.to_string_lossy(),
        "--data-dir",
        &data_dir.to_string_lossy(),
        "--config",
        &cfg_path.to_string_lossy(),
        "--profile",
        &profile_path.to_string_lossy(),
        "--log-file",
        "none",
    ]);
    let kind = normalize_linksave_kind(&profile.linksave_kind);
    if kind == "s3" {
        if !profile.s3_access_key.is_empty() {
            cmd.env("LINKSAVE_S3_ACCESS_KEY", &profile.s3_access_key);
        }
        if !profile.s3_secret_key.is_empty() {
            cmd.env("LINKSAVE_S3_SECRET_KEY", &profile.s3_secret_key);
        }
    } else if !profile.password.is_empty() {
        cmd.env("LINKSAVE_WEBDAV_PASSWORD", &profile.password);
    }
    cmd
}

/// Test a LinkSave profile: verifies CLI binary availability + backend reachability.
pub fn test_linksave_profile(profile: &CloudProfile, saves_root: &Path) -> Result<usize, String> {
    if profile.endpoint.trim().is_empty() {
        return Err("LinkSave 服务器地址 (endpoint) 不能为空".to_string());
    }
    let probe = probe_linksave();
    if !probe.installed {
        return Err(probe
            .error
            .unwrap_or_else(|| "未检测到 linksave CLI 二进制".to_string()));
    }
    let kind = normalize_linksave_kind(&profile.linksave_kind);
    match kind {
        "http" => {
            let base = profile.endpoint.trim().trim_end_matches('/');
            let health_url = if base.ends_with("/v1") {
                format!("{base}/health")
            } else {
                format!("{base}/v1/health")
            };
            let agent = ureq::AgentBuilder::new()
                .timeout(std::time::Duration::from_secs(profile.timeout_secs.clamp(1, 30)))
                .build();
            let mut req = agent.get(&health_url);
            if !profile.username.is_empty() || !profile.password.is_empty() {
                let auth = crate::webdav::basic_auth_header(&profile.username, &profile.password);
                req = req.set("Authorization", &auth);
            }
            match req.call() {
                Ok(_) => Ok(1),
                Err(ureq::Error::Status(code, _)) => {
                    Err(format!("linksave-server /v1/health 返回 HTTP {code}"))
                }
                Err(e) => Err(format!("连接 linksave-server 失败: {e}")),
            }
        }
        "webdav" => {
            let client = crate::webdav::WebDavClient::new(
                &profile.endpoint,
                &profile.username,
                &profile.password,
                profile.timeout_secs,
            );
            client.test_connection(&profile.remote_root)
        }
        "s3" => {
            if profile.s3_bucket.trim().is_empty() {
                return Err("S3 Bucket 不能为空".to_string());
            }
            if profile.s3_access_key.trim().is_empty() || profile.s3_secret_key.is_empty() {
                return Err("S3 Access Key 与 Secret Key 不能为空".to_string());
            }
            let data_dir = saves_root.join(LINKSAVE_DATA_DIR_NAME);
            let cfg_path = write_linksave_config(&data_dir, profile)?;
            let bin = PathBuf::from(probe.bin_path.unwrap_or_default());
            let out = Command::new(&bin)
                .args([
                    "--data-dir",
                    &data_dir.to_string_lossy(),
                    "--config",
                    &cfg_path.to_string_lossy(),
                    "--log-file",
                    "none",
                    "config",
                    "show",
                    "--json",
                ])
                .output()
                .map_err(|e| format!("调用 linksave config show 失败: {e}"))?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                return Err(format!("LinkSave S3 配置校验失败: {}", stderr.trim()));
            }
            Ok(1)
        }
        _ => Ok(1),
    }
}

/// Sync a platform's games through the `linksave --json` CLI adapter.
pub fn sync_platform_via_linksave(
    cfg: &CloudSyncConfig,
    profile: &CloudProfile,
    saves_root: &Path,
    games_dir: Option<&Path>,
    platform: &PlatformDef,
    direction: SyncDirection,
) -> Result<SyncSummary, String> {
    let Some(bin) = find_linksave_bin() else {
        return Err("未找到 linksave CLI 二进制（请将 linksave 放入 bin/linksave 或设置 FLUXUI_LINKSAVE_BIN）".to_string());
    };
    let Some(gdir) = games_dir else {
        return Err("LinkSave 同步需要 games_dir 以定位 ROM 文件并计算 SHA-256".to_string());
    };

    let games = scan_platform(platform, gdir);
    if games.is_empty() {
        return Ok(SyncSummary::default());
    }

    let data_dir = saves_root.join(LINKSAVE_DATA_DIR_NAME);
    let cfg_path = write_linksave_config(&data_dir, profile)?;
    let (root, profile_path) =
        write_fluxui_profile(&data_dir, saves_root, gdir, std::slice::from_ref(platform))?;

    let mut summary = SyncSummary::default();
    let mut conflicts = ConflictStore::load(saves_root);
    let plat_dir_arg = if platform.rom_dir.trim().is_empty() {
        platform.id.as_str()
    } else {
        platform.rom_dir.as_str()
    };
    let subcmd = match direction {
        SyncDirection::Both => "sync",
        SyncDirection::PullOnly => "pull",
        SyncDirection::PushOnly => "push",
    };

    for game in &games {
        let Some(stem) = game.rom_path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let mut cmd = build_base_cmd(&bin, &root, &data_dir, &cfg_path, &profile_path, profile);
        cmd.args([
            subcmd,
            "--platform",
            plat_dir_arg,
            "--game",
            stem,
            "--rom",
            &game.rom_path.to_string_lossy(),
            "--caller",
            "fluxui",
        ]);
        if !cfg.sync_states {
            cmd.args(["--only", "sav"]);
        }
        cmd.arg("--json");

        let output = match cmd.output() {
            Ok(o) => o,
            Err(e) => {
                summary.errors.push(format!("{stem}: 启动 linksave 失败 ({e})"));
                continue;
            }
        };
        let exit_code = output.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        let parsed = match parse_ndjson_result(&stdout) {
            Ok(r) => r,
            Err(err) => {
                summary.errors.push(format!(
                    "{stem}: {err} (exit={exit_code}, stderr={})",
                    stderr.trim()
                ));
                continue;
            }
        };

        if exit_code == 2 || parsed.result == "conflict" {
            let local_save = saves_root.join(&platform.id).join(format!("{stem}.srm"));
            let local_size = fs::metadata(&local_save).map(|m| m.len()).unwrap_or(0);
            let local_mtime = crate::file_mtime_and_size(&local_save)
                .map(|(m, _)| m)
                .unwrap_or(0);
            let units_label = if parsed.conflict_units.is_empty() {
                "sav".to_string()
            } else {
                parsed.conflict_units.join(",")
            };
            let cid = format!("linksave-{}-{}-{}", platform.id, stem, now_unix_secs());
            conflicts.upsert(SyncConflict {
                id: cid,
                profile_id: profile.id.clone(),
                platform_id: platform.id.clone(),
                remote_namespace: plat_dir_arg.to_string(),
                rel_path: format!("{stem}.srm ({units_label})"),
                remote_path: format!("linksave://{}/{stem}", platform.id),
                local_path: local_save.to_string_lossy().into_owned(),
                conflict_backup_path: parsed.conflict_path.clone().unwrap_or_default(),
                local_size,
                local_mtime,
                local_sha256: parsed
                    .local
                    .as_ref()
                    .and_then(|m| m.version.map(|v| format!("v{v}")))
                    .unwrap_or_else(|| "linksave-local".to_string()),
                remote_size: 0,
                remote_mtime: None,
                remote_etag: parsed
                    .cloud
                    .as_ref()
                    .and_then(|m| m.version.map(|v| format!("v{v}")))
                    .or_else(|| parsed.cloud.as_ref().and_then(|m| m.updated_at.clone())),
                remote_sha256: parsed
                    .cloud
                    .as_ref()
                    .and_then(|m| m.device.clone())
                    .unwrap_or_else(|| "linksave-cloud".to_string()),
                rom_sha256: None,
                detected_at: now_unix_secs(),
                backend: "linksave".to_string(),
                game_name: Some(stem.to_string()),
                rom_path: Some(game.rom_path.to_string_lossy().into_owned()),
                conflict_units: parsed.conflict_units.clone(),
            });
            summary.conflicts += 1;
            continue;
        }

        if parsed.ok || parsed.result == "ok" || parsed.result == "noop" {
            summary.sha256_matched += 1;
            if parsed.result == "noop" {
                summary.skipped += 1;
            } else {
                let mut counted = false;
                for u in &parsed.units {
                    match u.direction.as_deref() {
                        Some("upload") => {
                            summary.uploaded += 1;
                            counted = true;
                        }
                        Some("download") => {
                            summary.downloaded += 1;
                            counted = true;
                        }
                        _ => {}
                    }
                }
                if !counted {
                    match parsed.direction.as_deref() {
                        Some("upload") => summary.uploaded += 1,
                        Some("download") => summary.downloaded += 1,
                        _ => summary.skipped += 1,
                    }
                }
            }
        } else {
            let reason = if parsed.detail.is_empty() {
                parsed.error.clone()
            } else {
                format!("{} ({})", parsed.detail, parsed.error)
            };
            summary.errors.push(format!("{stem}: {reason}"));
        }
    }

    if let Err(err) = conflicts.save(saves_root) {
        summary.errors.push(err);
    }
    Ok(summary)
}

/// Resolve a LinkSave-tracked conflict by calling `linksave sync --resolve upload|download --json`.
pub fn resolve_conflict_via_linksave(
    profile: &CloudProfile,
    saves_root: &Path,
    conflict: &SyncConflict,
    resolution: ConflictResolution,
) -> Result<(), String> {
    let Some(bin) = find_linksave_bin() else {
        return Err("未找到 linksave CLI 二进制，无法解决冲突".to_string());
    };
    let game_name = conflict
        .game_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "冲突记录缺少 game_name".to_string())?;
    let rom_path_str = conflict
        .rom_path
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "冲突记录缺少 rom_path".to_string())?;
    let rom_path = Path::new(rom_path_str);
    let games_dir = rom_path
        .parent()
        .and_then(|p| p.parent())
        .unwrap_or_else(|| Path::new("/"));

    if resolution == ConflictResolution::KeepBoth {
        let local_path = Path::new(&conflict.local_path);
        if local_path.is_file() {
            let backup = make_conflict_backup_path(local_path);
            fs::copy(local_path, &backup)
                .map_err(|e| format!("保留双方时备份本地存档失败: {e}"))?;
        }
    }

    let resolve_arg = match resolution {
        ConflictResolution::KeepLocal => "upload",
        ConflictResolution::KeepRemote | ConflictResolution::KeepBoth => "download",
    };

    let data_dir = saves_root.join(LINKSAVE_DATA_DIR_NAME);
    let cfg_path = write_linksave_config(&data_dir, profile)?;
    let synthetic_plat = PlatformDef {
        id: conflict.platform_id.clone(),
        name: conflict.platform_id.clone(),
        category: flux_core::PlatformCategory::Handheld,
        media_type: flux_core::MediaType::Cart,
        theme_color: String::new(),
        led_color: String::new(),
        rom_dir: conflict.remote_namespace.clone(),
        extensions: rom_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| vec![e.to_ascii_lowercase()])
            .unwrap_or_default(),
        runner: flux_core::RunnerKind::Retroarch,
        core: String::new(),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        wayland: false,
        save_rule: None,
        perf_profile: None,
    };
    let (root, profile_path) =
        write_fluxui_profile(&data_dir, saves_root, games_dir, &[synthetic_plat])?;

    let mut cmd = build_base_cmd(&bin, &root, &data_dir, &cfg_path, &profile_path, profile);
    cmd.args([
        "sync",
        "--platform",
        &conflict.remote_namespace,
        "--game",
        game_name,
        "--rom",
        rom_path_str,
        "--caller",
        "fluxui",
        "--resolve",
        resolve_arg,
    ]);
    if conflict.conflict_units.len() == 1 {
        cmd.args(["--only", &conflict.conflict_units[0]]);
    }
    cmd.arg("--json");

    let out = cmd
        .output()
        .map_err(|e| format!("执行 linksave --resolve 失败: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let res = parse_ndjson_result(&stdout)?;
    if out.status.success() && (res.ok || res.result == "ok" || res.result == "noop") {
        Ok(())
    } else {
        Err(format!(
            "linksave 冲突解决失败: {} ({}) {}",
            res.detail,
            res.error,
            stderr.trim()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flux_core::{MediaType, PlatformCategory, RunnerKind};
    use std::collections::BTreeMap;

    #[test]
    fn parses_ndjson_progress_and_result_lines() {
        let sample = r#"
{"schema":"linksave/v1","protocol":1,"event":"stage","stage":"connect"}
{"schema":"linksave/v1","protocol":1,"event":"direction","direction":"upload"}
{"schema":"linksave/v1","protocol":1,"event":"result","action":"sync","ok":true,"result":"ok","error":"none","direction":"upload","version":4,"detail":"uploaded sav","units":[{"unit":"sav","result":"ok","error":"none","direction":"upload","version":4}]}
"#;
        let res = parse_ndjson_result(sample).unwrap();
        assert!(res.ok);
        assert_eq!(res.result, "ok");
        assert_eq!(res.version, Some(4));
        assert_eq!(res.direction.as_deref(), Some("upload"));
        assert_eq!(res.units.len(), 1);
        assert_eq!(res.units[0].unit, "sav");
    }

    #[test]
    fn parses_v009_version_json_with_top_level_string_version() {
        let sample = r#"{"action":"version","error":"none","event":"result","ok":true,"protocol":1,"result":"ok","schema":"linksave/v1","version":"0.0.9","features":["http","webdav","s3"]}"#;
        let probe = extract_probe_from_output(
            "/mnt/sdcard/Frontends/fluxui/bin/linksave".into(),
            true,
            sample,
            "",
        );
        assert!(probe.installed);
        assert_eq!(probe.version.as_deref(), Some("0.0.9"));
        assert_eq!(probe.features, vec!["http", "webdav", "s3"]);
        assert!(probe.error.is_none());
    }

    #[test]
    fn generates_linksave_config_and_profile_json() {
        let root = std::env::temp_dir().join(format!("fluxui_ls_cfg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let saves = root.join("Saves");
        let games = root.join("Games");
        fs::create_dir_all(&saves).unwrap();
        fs::create_dir_all(&games).unwrap();
        let data_dir = saves.join(LINKSAVE_DATA_DIR_NAME);

        let profile = CloudProfile {
            id: "home-s3".into(),
            name: "Cloudflare R2".into(),
            provider: "linksave".into(),
            endpoint: "https://account.r2.cloudflarestorage.com".into(),
            remote_root: "linkSlot".into(),
            linksave_kind: "s3".into(),
            linksave_app: "linkSlot".into(),
            s3_bucket: "my-saves".into(),
            s3_region: "auto".into(),
            s3_access_key: "AKIA_TEST".into(),
            s3_secret_key: "SECRET_TEST".into(),
            s3_path_style: "auto".into(),
            ..CloudProfile::default()
        };
        let cfg_path = write_linksave_config(&data_dir, &profile).unwrap();
        let raw = fs::read_to_string(&cfg_path).unwrap();
        assert!(raw.contains("active = \"home-s3\""));
        assert!(raw.contains("kind = \"s3\""));
        assert!(raw.contains("app = \"linkSlot\""));
        assert!(raw.contains("s3_bucket = \"my-saves\""));
        assert!(raw.contains("s3_region = \"auto\""));

        let gba = PlatformDef {
            id: "gba".into(),
            name: "GBA".into(),
            category: PlatformCategory::Handheld,
            media_type: MediaType::Cart,
            theme_color: "#38BDF8".into(),
            led_color: "blue".into(),
            rom_dir: "GBA".into(),
            extensions: vec![".gba".into()],
            runner: RunnerKind::Retroarch,
            core: "mgba_libretro.so".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            wayland: false,
            save_rule: None,
            perf_profile: None,
        };
        let (common_root, prof_path) = write_fluxui_profile(&data_dir, &saves, &games, &[gba]).unwrap();
        assert_eq!(common_root, fs::canonicalize(&root).unwrap());
        let pval: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&prof_path).unwrap()).unwrap();
        assert_eq!(pval["schema"], "linksave/profile/1");
        assert_eq!(pval["id"], "fluxui");
        assert_eq!(pval["platforms"][0]["dir"], "GBA");
        assert_eq!(pval["platforms"][0]["cloud"], "gba");
        assert_eq!(pval["platforms"][0]["rom_ext"][0], "gba");

        let _ = fs::remove_dir_all(&root);
    }
}
