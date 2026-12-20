//! Sandboxed Lua 5.4 script Mod loader, permission store, and hook runner.
//!
//! Security boundaries:
//! - Only safe stdlib subsets (`TABLE | STRING | MATH | UTF8`) are loaded;
//!   `io`, `os`, `package`, `debug`, `dofile`, `loadfile` are absent.
//! - Memory limit: 16 MiB.
//! - Instruction hook timeout: checked every 10,000 instructions, default 3s limit.
//! - Newly discovered mods default to `enabled = false` and `granted = []` in `mod_permissions.toml`.
//! - Filesystem helpers enforce explicit permissions and canonicalized root containment.

use mlua::{
    Error as LuaError, HookTriggers, Lua, LuaOptions, LuaSerdeExt, StdLib, Value as LuaValue,
    VmState,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MAX_LUA_MEMORY_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_LUA_TIMEOUT_MS: u64 = 3_000;
pub const LUA_HOOK_INSTRUCTION_STEP: u32 = 10_000;
pub const MAX_LUA_LOG_LINES: usize = 200;
pub const MAX_LUA_FILE_BYTES: usize = 4 * 1024 * 1024;

pub const ALL_PERMISSIONS: &[&str] = &[
    "log",
    "notify",
    "fs_read_roms",
    "fs_write_roms",
    "fs_read_config",
    "read_status",
];

pub const ALL_HOOKS: &[&str] = &[
    "after_boot",
    "before_upload",
    "after_upload",
    "before_download",
    "after_download",
    "after_sync",
    "manual",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManualActionDef {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptActionManifest {
    pub id: String,
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_entry")]
    pub entry: String,
    #[serde(default)]
    pub hooks: Vec<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub manual_actions: Vec<ManualActionDef>,
}

fn default_version() -> String {
    "1.0.0".to_string()
}

fn default_entry() -> String {
    "main.lua".to_string()
}

#[derive(Debug, Clone)]
pub struct DiscoveredScriptMod {
    pub manifest: ScriptActionManifest,
    pub dir: PathBuf,
    pub entry_path: PathBuf,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModPermissionEntry {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub granted: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModPermissionsStore {
    #[serde(default)]
    pub mods: BTreeMap<String, ModPermissionEntry>,
}

impl ModPermissionsStore {
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        toml::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create config dir failed: {e}"))?;
        }
        let encoded =
            toml::to_string_pretty(self).map_err(|e| format!("serialize permissions failed: {e}"))?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, encoded).map_err(|e| format!("write permissions tmp failed: {e}"))?;
        fs::rename(&tmp, path).map_err(|e| format!("commit permissions failed: {e}"))
    }

    pub fn get(&self, mod_id: &str) -> ModPermissionEntry {
        self.mods.get(mod_id).cloned().unwrap_or_default()
    }

    pub fn set_entry(&mut self, mod_id: &str, enabled: bool, granted: Vec<String>) {
        let mut clean = Vec::new();
        for p in granted {
            let p_trim = p.trim();
            if ALL_PERMISSIONS.contains(&p_trim) && !clean.iter().any(|x: &String| x == p_trim) {
                clean.push(p_trim.to_string());
            }
        }
        self.mods
            .insert(mod_id.to_string(), ModPermissionEntry { enabled, granted: clean });
    }
}

#[derive(Debug, Clone)]
pub struct SandboxRuntimePaths {
    pub games_dir: PathBuf,
    pub config_dir: PathBuf,
    pub version: String,
    pub platform_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScriptRunResult {
    pub ok: bool,
    pub logs: Vec<String>,
    pub notifications: Vec<String>,
    pub result: JsonValue,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn is_valid_mod_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn is_safe_rel_path(raw: &str) -> bool {
    if raw.contains('\0') || raw.starts_with('/') || raw.starts_with('\\') {
        return false;
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return false;
    }
    let norm = raw.replace('\\', "/");
    for seg in norm.split('/') {
        if seg == ".." {
            return false;
        }
    }
    for comp in Path::new(&norm).components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return false;
        }
    }
    true
}

/// Discover all script Mods containing `action.json` across `mods_roots`.
pub fn discover_script_mods(mods_roots: &[PathBuf]) -> Vec<DiscoveredScriptMod> {
    let mut found: BTreeMap<String, DiscoveredScriptMod> = BTreeMap::new();
    for root in mods_roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && !p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with('.'))
            })
            .collect();
        dirs.sort();
        for dir in dirs {
            let action_path = dir.join("action.json");
            if !action_path.is_file() {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&action_path) else {
                continue;
            };
            let Ok(manifest) = serde_json::from_str::<ScriptActionManifest>(&raw) else {
                continue;
            };
            if !is_valid_mod_id(&manifest.id) || !is_safe_rel_path(&manifest.entry) {
                continue;
            }
            let entry_path = dir.join(&manifest.entry);
            if !entry_path.is_file() {
                continue;
            }
            let (Ok(canon_dir), Ok(canon_entry)) = (dir.canonicalize(), entry_path.canonicalize())
            else {
                continue;
            };
            if !canon_entry.starts_with(&canon_dir) {
                continue;
            }
            found.insert(
                manifest.id.clone(),
                DiscoveredScriptMod {
                    manifest,
                    dir: canon_dir,
                    entry_path: canon_entry,
                },
            );
        }
    }
    found.into_values().collect()
}

fn resolve_scoped_path(
    raw_rel: &str,
    games_dir: &Path,
    config_dir: &Path,
    is_write: bool,
    granted: &[String],
) -> Result<PathBuf, String> {
    let trimmed = raw_rel.trim().replace('\\', "/");
    if !is_safe_rel_path(&trimmed) {
        return Err("path traversal blocked".into());
    }

    let (base_dir, sub_rel, is_config) = if trimmed == "config" {
        (config_dir, "", true)
    } else if let Some(rest) = trimmed.strip_prefix("config/") {
        (config_dir, rest, true)
    } else if trimmed == "roms" {
        (games_dir, "", false)
    } else if let Some(rest) = trimmed.strip_prefix("roms/") {
        (games_dir, rest, false)
    } else {
        (games_dir, trimmed.as_str(), false)
    };

    if is_config {
        if is_write {
            return Err("permission denied: config directory is read-only".into());
        }
        if !granted.iter().any(|p| p == "fs_read_config") {
            return Err("permission denied: missing fs_read_config".into());
        }
    } else if is_write {
        if !granted.iter().any(|p| p == "fs_write_roms") {
            return Err("permission denied: missing fs_write_roms".into());
        }
    } else if !granted.iter().any(|p| p == "fs_read_roms") {
        return Err("permission denied: missing fs_read_roms".into());
    }

    let canon_root = base_dir
        .canonicalize()
        .map_err(|_| "scoped root directory unavailable".to_string())?;
    let candidate = if sub_rel.is_empty() {
        canon_root.clone()
    } else {
        canon_root.join(sub_rel)
    };

    if candidate.exists() {
        let canon = candidate
            .canonicalize()
            .map_err(|e| format!("failed to resolve path: {e}"))?;
        if !canon.starts_with(&canon_root) {
            return Err("symlink escape blocked".into());
        }
        return Ok(canon);
    }

    if is_write {
        // Walk up to nearest existing ancestor and verify containment.
        let mut anc = candidate.parent();
        while let Some(p) = anc {
            if p.exists() {
                let canon_anc = p
                    .canonicalize()
                    .map_err(|e| format!("failed to resolve parent: {e}"))?;
                if !canon_anc.starts_with(&canon_root) {
                    return Err("symlink escape blocked".into());
                }
                let rel_tail = candidate
                    .strip_prefix(p)
                    .map_err(|_| "path containment error".to_string())?;
                return Ok(canon_anc.join(rel_tail));
            }
            anc = p.parent();
        }
        return Err("invalid target path".into());
    }

    Err("file or directory not found".into())
}

fn push_bounded(buf: &Arc<Mutex<Vec<String>>>, line: String) {
    if let Ok(mut guard) = buf.lock() {
        if guard.len() < MAX_LUA_LOG_LINES {
            guard.push(line);
        }
    }
}

/// Execute a script Mod hook in an isolated Lua 5.4 sandbox.
pub fn run_script_hook(
    script_mod: &DiscoveredScriptMod,
    perm: &ModPermissionEntry,
    hook_name: &str,
    context: JsonValue,
    paths: &SandboxRuntimePaths,
    timeout: Duration,
) -> ScriptRunResult {
    let started = Instant::now();
    let logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let notifications = Arc::new(Mutex::new(Vec::<String>::new()));

    if !perm.enabled {
        return ScriptRunResult {
            ok: false,
            logs: Vec::new(),
            notifications: Vec::new(),
            result: JsonValue::Null,
            duration_ms: 0,
            error: Some(format!("script mod '{}' is disabled", script_mod.manifest.id)),
        };
    }

    let source = match fs::read_to_string(&script_mod.entry_path) {
        Ok(s) => s,
        Err(e) => {
            return ScriptRunResult {
                ok: false,
                logs: Vec::new(),
                notifications: Vec::new(),
                result: JsonValue::Null,
                duration_ms: started.elapsed().as_millis() as u64,
                error: Some(format!("failed to read script entry: {e}")),
            };
        }
    };

    let exec_res = (|| -> Result<JsonValue, String> {
        let stdlib = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8;
        let lua = Lua::new_with(stdlib, LuaOptions::default())
            .map_err(|e| format!("lua init failed: {e}"))?;
        let _ = lua.set_memory_limit(MAX_LUA_MEMORY_BYTES);

        // Remove any dangerous globals if somehow present.
        let globals = lua.globals();
        for forbidden in ["os", "io", "package", "debug", "require", "dofile", "loadfile"] {
            let _ = globals.set(forbidden, LuaValue::Nil);
        }

        // Timeout hook checked every 10,000 VM instructions.
        let hook_start = Instant::now();
        lua.set_hook(
            HookTriggers::new().every_nth_instruction(LUA_HOOK_INSTRUCTION_STEP),
            move |_lua, _debug| {
                if hook_start.elapsed() > timeout {
                    Err(LuaError::RuntimeError(format!(
                        "lua execution timeout (>{}ms)",
                        timeout.as_millis()
                    )))
                } else {
                    Ok(VmState::Continue)
                }
            },
        );

        let flux = lua
            .create_table()
            .map_err(|e| format!("create flux table failed: {e}"))?;

        let granted = Arc::new(perm.granted.clone());
        let games_dir = Arc::new(paths.games_dir.clone());
        let config_dir = Arc::new(paths.config_dir.clone());

        // flux.log(msg)
        {
            let logs_cb = Arc::clone(&logs);
            let g_cb = Arc::clone(&granted);
            let f = lua
                .create_function(move |_, msg: String| {
                    if !g_cb.iter().any(|p| p == "log") {
                        return Err(LuaError::RuntimeError(
                            "permission denied: missing log".into(),
                        ));
                    }
                    let clipped: String = msg.chars().take(512).collect();
                    push_bounded(&logs_cb, clipped);
                    Ok(())
                })
                .map_err(|e| format!("bind flux.log failed: {e}"))?;
            flux.set("log", f)
                .map_err(|e| format!("set flux.log failed: {e}"))?;
        }

        // flux.notify(msg)
        {
            let notify_cb = Arc::clone(&notifications);
            let g_cb = Arc::clone(&granted);
            let f = lua
                .create_function(move |_, msg: String| {
                    if !g_cb.iter().any(|p| p == "notify") {
                        return Err(LuaError::RuntimeError(
                            "permission denied: missing notify".into(),
                        ));
                    }
                    let clipped: String = msg.chars().take(256).collect();
                    push_bounded(&notify_cb, clipped);
                    Ok(())
                })
                .map_err(|e| format!("bind flux.notify failed: {e}"))?;
            flux.set("notify", f)
                .map_err(|e| format!("set flux.notify failed: {e}"))?;
        }

        // flux.list_dir(rel_path)
        {
            let g_cb = Arc::clone(&granted);
            let games_cb = Arc::clone(&games_dir);
            let cfg_cb = Arc::clone(&config_dir);
            let f = lua
                .create_function(move |lua, rel_path: String| {
                    let target = resolve_scoped_path(&rel_path, &games_cb, &cfg_cb, false, &g_cb)
                        .map_err(LuaError::RuntimeError)?;
                    if !target.is_dir() {
                        return Err(LuaError::RuntimeError("not a directory".into()));
                    }
                    let out = lua.create_table()?;
                    let mut names = Vec::new();
                    let rd = fs::read_dir(&target)
                        .map_err(|e| LuaError::RuntimeError(format!("read_dir failed: {e}")))?;
                    for entry in rd.flatten() {
                        if let Some(name) = entry.file_name().to_str() {
                            names.push(name.to_string());
                        }
                    }
                    names.sort();
                    for (i, n) in names.into_iter().enumerate() {
                        out.set(i + 1, n)?;
                    }
                    Ok(out)
                })
                .map_err(|e| format!("bind flux.list_dir failed: {e}"))?;
            flux.set("list_dir", f)
                .map_err(|e| format!("set flux.list_dir failed: {e}"))?;
        }

        // flux.read_text(rel_path)
        {
            let g_cb = Arc::clone(&granted);
            let games_cb = Arc::clone(&games_dir);
            let cfg_cb = Arc::clone(&config_dir);
            let f = lua
                .create_function(move |_, rel_path: String| {
                    let target = resolve_scoped_path(&rel_path, &games_cb, &cfg_cb, false, &g_cb)
                        .map_err(LuaError::RuntimeError)?;
                    let meta = fs::metadata(&target)
                        .map_err(|e| LuaError::RuntimeError(format!("stat failed: {e}")))?;
                    if meta.len() as usize > MAX_LUA_FILE_BYTES {
                        return Err(LuaError::RuntimeError("file exceeds 4 MiB limit".into()));
                    }
                    fs::read_to_string(&target)
                        .map_err(|e| LuaError::RuntimeError(format!("read failed: {e}")))
                })
                .map_err(|e| format!("bind flux.read_text failed: {e}"))?;
            flux.set("read_text", f)
                .map_err(|e| format!("set flux.read_text failed: {e}"))?;
        }

        // flux.write_text(rel_path, content)
        {
            let g_cb = Arc::clone(&granted);
            let games_cb = Arc::clone(&games_dir);
            let cfg_cb = Arc::clone(&config_dir);
            let f = lua
                .create_function(move |_, (rel_path, content): (String, String)| {
                    if content.len() > MAX_LUA_FILE_BYTES {
                        return Err(LuaError::RuntimeError("content exceeds 4 MiB limit".into()));
                    }
                    let target = resolve_scoped_path(&rel_path, &games_cb, &cfg_cb, true, &g_cb)
                        .map_err(LuaError::RuntimeError)?;
                    if let Some(parent) = target.parent() {
                        fs::create_dir_all(parent)
                            .map_err(|e| LuaError::RuntimeError(format!("mkdir failed: {e}")))?;
                    }
                    fs::write(&target, content.as_bytes())
                        .map_err(|e| LuaError::RuntimeError(format!("write failed: {e}")))?;
                    Ok(true)
                })
                .map_err(|e| format!("bind flux.write_text failed: {e}"))?;
            flux.set("write_text", f)
                .map_err(|e| format!("set flux.write_text failed: {e}"))?;
        }

        // flux.status()
        {
            let g_cb = Arc::clone(&granted);
            let version = paths.version.clone();
            let platform_count = paths.platform_count;
            let f = lua
                .create_function(move |lua, ()| {
                    if !g_cb.iter().any(|p| p == "read_status") {
                        return Err(LuaError::RuntimeError(
                            "permission denied: missing read_status".into(),
                        ));
                    }
                    let tbl = lua.create_table()?;
                    tbl.set("version", version.as_str())?;
                    tbl.set("platform_count", platform_count)?;
                    Ok(tbl)
                })
                .map_err(|e| format!("bind flux.status failed: {e}"))?;
            flux.set("status", f)
                .map_err(|e| format!("set flux.status failed: {e}"))?;
        }

        globals
            .set("flux", flux)
            .map_err(|e| format!("set flux global failed: {e}"))?;

        let val: LuaValue = lua
            .load(&source)
            .set_name(&script_mod.manifest.entry)
            .eval()
            .map_err(|e| format!("lua load error: {e}"))?;

        // Convention:
        // - If script returns a table with `on_hook(hook_name, ctx)` function, call it.
        // - Else if global `on_hook` function exists, call it.
        // - Else treat the script return value directly as result.
        let ctx_lua = lua
            .to_value(&context)
            .map_err(|e| format!("serialize hook context failed: {e}"))?;

        let result_lua = if let LuaValue::Table(ref t) = val {
            if let Ok(func) = t.get::<mlua::Function>("on_hook") {
                func.call::<LuaValue>((hook_name, ctx_lua))
                    .map_err(|e| format!("lua hook error: {e}"))?
            } else {
                val
            }
        } else if let Ok(func) = globals.get::<mlua::Function>("on_hook") {
            func.call::<LuaValue>((hook_name, ctx_lua))
                .map_err(|e| format!("lua hook error: {e}"))?
        } else {
            val
        };

        let result_json: JsonValue = lua
            .from_value(result_lua)
            .unwrap_or_else(|_| json!(null));
        Ok(result_json)
    })();

    let collected_logs = logs.lock().map(|g| g.clone()).unwrap_or_default();
    let collected_notes = notifications.lock().map(|g| g.clone()).unwrap_or_default();
    let duration_ms = started.elapsed().as_millis() as u64;

    match exec_res {
        Ok(result) => ScriptRunResult {
            ok: true,
            logs: collected_logs,
            notifications: collected_notes,
            result,
            duration_ms,
            error: None,
        },
        Err(err) => ScriptRunResult {
            ok: false,
            logs: collected_logs,
            notifications: collected_notes,
            result: JsonValue::Null,
            duration_ms,
            error: Some(err),
        },
    }
}

/// Best-effort non-blocking lifecycle hook dispatcher for all enabled script Mods
/// subscribed to `hook_name`. Never panics or blocks callers on failure.
pub fn trigger_hook_for_enabled_mods(
    mods_roots: &[PathBuf],
    permissions_path: &Path,
    hook_name: &str,
    context: JsonValue,
    paths: &SandboxRuntimePaths,
) -> Vec<(String, ScriptRunResult)> {
    let store = ModPermissionsStore::load(permissions_path);
    let mods = discover_script_mods(mods_roots);
    let mut results = Vec::new();
    for m in mods {
        let perm = store.get(&m.manifest.id);
        if !perm.enabled {
            continue;
        }
        if !m.manifest.hooks.iter().any(|h| h == hook_name) {
            continue;
        }
        let res = run_script_hook(
            &m,
            &perm,
            hook_name,
            context.clone(),
            paths,
            Duration::from_millis(DEFAULT_LUA_TIMEOUT_MS),
        );
        if !res.ok {
            eprintln!(
                "FluxUI lua mod '{}' hook '{hook_name}' error: {}",
                m.manifest.id,
                res.error.as_deref().unwrap_or("unknown")
            );
        }
        results.push((m.manifest.id, res));
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("flux_lua_{tag}_{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_mod(mods_root: &Path, id: &str, lua_code: &str, perms: &[&str]) -> DiscoveredScriptMod {
        let mod_dir = mods_root.join(id);
        fs::create_dir_all(&mod_dir).unwrap();
        let manifest = json!({
            "id": id,
            "name": format!("Test {id}"),
            "version": "1.0.0",
            "entry": "main.lua",
            "hooks": ["after_boot", "manual"],
            "permissions": perms,
            "manual_actions": [
                { "id": "ping", "label": "Ping", "confirm": false }
            ]
        });
        fs::write(mod_dir.join("action.json"), serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
        fs::write(mod_dir.join("main.lua"), lua_code).unwrap();
        discover_script_mods(&[mods_root.to_path_buf()])
            .into_iter()
            .find(|m| m.manifest.id == id)
            .unwrap()
    }

    #[test]
    fn sandbox_blocks_os_io_require() {
        let root = temp_dir("sandbox_block");
        let mods_dir = root.join("mods");
        let games_dir = root.join("games");
        let cfg_dir = root.join("cfg");
        fs::create_dir_all(&games_dir).unwrap();
        fs::create_dir_all(&cfg_dir).unwrap();

        let code = r#"
            function on_hook(hook, ctx)
                return {
                    has_os = (os ~= nil),
                    has_io = (io ~= nil),
                    has_package = (package ~= nil),
                    has_debug = (debug ~= nil),
                    has_require = (require ~= nil),
                    has_dofile = (dofile ~= nil),
                    has_loadfile = (loadfile ~= nil),
                }
            end
        "#;
        let m = write_mod(&mods_dir, "probe", code, &[]);
        let perm = ModPermissionEntry { enabled: true, granted: vec![] };
        let paths = SandboxRuntimePaths {
            games_dir,
            config_dir: cfg_dir,
            version: "0.1.0".into(),
            platform_count: 3,
        };
        let res = run_script_hook(&m, &perm, "manual", json!({}), &paths, Duration::from_secs(2));
        assert!(res.ok, "unexpected error: {:?}", res.error);
        assert_eq!(res.result["has_os"], false);
        assert_eq!(res.result["has_io"], false);
        assert_eq!(res.result["has_package"], false);
        assert_eq!(res.result["has_debug"], false);
        assert_eq!(res.result["has_require"], false);
        assert_eq!(res.result["has_dofile"], false);
        assert_eq!(res.result["has_loadfile"], false);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn infinite_loop_times_out() {
        let root = temp_dir("timeout");
        let mods_dir = root.join("mods");
        let games_dir = root.join("games");
        let cfg_dir = root.join("cfg");
        fs::create_dir_all(&games_dir).unwrap();
        fs::create_dir_all(&cfg_dir).unwrap();

        let m = write_mod(&mods_dir, "looper", "while true do end", &[]);
        let perm = ModPermissionEntry { enabled: true, granted: vec![] };
        let paths = SandboxRuntimePaths {
            games_dir,
            config_dir: cfg_dir,
            version: "0.1.0".into(),
            platform_count: 1,
        };
        let res = run_script_hook(
            &m,
            &perm,
            "manual",
            json!({}),
            &paths,
            Duration::from_millis(120),
        );
        assert!(!res.ok);
        assert!(res.error.unwrap_or_default().contains("timeout"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn permissions_and_scoped_fs_work() {
        let root = temp_dir("perms_fs");
        let mods_dir = root.join("mods");
        let games_dir = root.join("games");
        let cfg_dir = root.join("cfg");
        fs::create_dir_all(games_dir.join("GBA")).unwrap();
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::write(games_dir.join("GBA/note.txt"), "hello-rom").unwrap();
        fs::write(cfg_dir.join("user.toml"), "theme = 'dark'").unwrap();

        let code = r#"
            function on_hook(hook, ctx)
                flux.log("running " .. hook .. ":" .. (ctx.action_id or ""))
                local files = flux.list_dir("GBA")
                local txt = flux.read_text("GBA/note.txt")
                flux.write_text("GBA/out.txt", txt .. "-ok")
                local cfg = flux.read_text("config/user.toml")
                local st = flux.status()
                return { files = files, txt = txt, cfg_len = #cfg, platforms = st.platform_count }
            end
        "#;
        let m = write_mod(&mods_dir, "helper", code, &["log", "fs_read_roms", "fs_write_roms", "fs_read_config", "read_status"]);
        let paths = SandboxRuntimePaths {
            games_dir: games_dir.clone(),
            config_dir: cfg_dir.clone(),
            version: "0.1.0".into(),
            platform_count: 5,
        };

        // Denied when disabled
        let disabled = ModPermissionEntry::default();
        let res_dis = run_script_hook(&m, &disabled, "manual", json!({}), &paths, Duration::from_secs(2));
        assert!(!res_dis.ok);

        // Denied when enabled but missing permissions
        let empty_perm = ModPermissionEntry { enabled: true, granted: vec![] };
        let res_no_perm = run_script_hook(&m, &empty_perm, "manual", json!({}), &paths, Duration::from_secs(2));
        assert!(!res_no_perm.ok);
        assert!(res_no_perm.error.unwrap_or_default().contains("permission denied"));

        // Succeeds when granted
        let full_perm = ModPermissionEntry {
            enabled: true,
            granted: vec![
                "log".into(),
                "fs_read_roms".into(),
                "fs_write_roms".into(),
                "fs_read_config".into(),
                "read_status".into(),
            ],
        };
        let res_ok = run_script_hook(
            &m,
            &full_perm,
            "manual",
            json!({"action_id": "ping"}),
            &paths,
            Duration::from_secs(2),
        );
        assert!(res_ok.ok, "unexpected error: {:?}", res_ok.error);
        assert_eq!(res_ok.logs, vec!["running manual:ping"]);
        assert_eq!(res_ok.result["txt"], "hello-rom");
        assert_eq!(res_ok.result["platforms"], 5);
        assert_eq!(fs::read_to_string(games_dir.join("GBA/out.txt")).unwrap(), "hello-rom-ok");

        // Traversal blocked even with full permissions
        let esc = write_mod(
            &mods_dir,
            "escape",
            r#"return flux.read_text("../cfg/user.toml")"#,
            &["fs_read_roms"],
        );
        let res_esc = run_script_hook(&esc, &full_perm, "manual", json!({}), &paths, Duration::from_secs(2));
        assert!(!res_esc.ok);
        assert!(res_esc.error.unwrap_or_default().contains("traversal"));

        // Config write blocked even with full permissions
        let cfg_w = write_mod(
            &mods_dir,
            "cfgw",
            r#"return flux.write_text("config/user.toml", "bad")"#,
            &["fs_write_roms", "fs_read_config"],
        );
        let res_cw = run_script_hook(&cfg_w, &full_perm, "manual", json!({}), &paths, Duration::from_secs(2));
        assert!(!res_cw.ok);
        assert!(res_cw.error.unwrap_or_default().contains("read-only"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn permissions_store_persists() {
        let root = temp_dir("store");
        let path = root.join("mod_permissions.toml");
        let mut store = ModPermissionsStore::load(&path);
        assert!(!store.get("abc").enabled);
        store.set_entry("abc", true, vec!["log".into(), "invalid_perm".into(), "fs_read_roms".into()]);
        store.save(&path).unwrap();

        let loaded = ModPermissionsStore::load(&path);
        let entry = loaded.get("abc");
        assert!(entry.enabled);
        assert_eq!(entry.granted, vec!["log", "fs_read_roms"]);
        let _ = fs::remove_dir_all(&root);
    }
}
