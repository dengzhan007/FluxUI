//! Embedded LAN Web management server (`tiny_http`) & LinkSave configuration.

pub mod bios_pack;
pub mod charge_anim;
pub mod collection;
pub mod core_guide;
pub mod esde;
pub mod fan;
pub mod ftp;
pub mod fxp;
pub mod hotkey_capture;
pub mod modzip;
pub mod ops;
pub mod pack_import;
pub mod services;
pub mod sync_ext;

pub use fan::{FanPatch, FanPresetUpsert, FanSnapshot};
pub use services::{NetServicesManager, ServiceStatus, ServicesSnapshot, ServicesUpdate};

use flux_cloud::{
    CloudProfileUpsert, CloudProfileView, CloudSyncConfig as RealCloudSyncConfig,
    CloudSyncConfigUpdate, CloudSyncConfigView, ConflictResolution, SyncDirection,
    list_conflicts, probe_linksave, resolve_conflict, sync_all_platforms_with_games,
    sync_platform_with_games, test_webdav_connection_in,
};
use flux_core::{
    PlatformCatalog, PlatformDef, PlayStatsStore, discover_emmc_cores, execute_pegasus_import,
    find_platform_dir, matches_query, plan_pegasus_import, scan_library, scan_platform,
};
use flux_led::{extract_dominant_color_argb, led_preset_hex, nearest_led_color};
use flux_libretro::{
    DEFAULT_DISCOVERY_PORT, DEFAULT_INPUT_DELAY, DEFAULT_TCP_PORT, HostConfig, JoinConfig,
    NetplayManager, NetplayMode, normalize_sha256,
};
use flux_mod::{
    ALL_PERMISSIONS, BlueLightFilter, DEFAULT_LUA_TIMEOUT_MS, DpadDebounceTier, GbPalette,
    HandheldColorMode, HotkeyConfig, LedColorSource, ModPermissionsStore, PerfProfile, RewindMode,
    SandboxRuntimePaths, UserPrefs, discover_all_core_mods, discover_fonts, discover_script_mods,
    discover_themes_in_roots, discover_wallpapers, is_supported_font_ext, is_supported_wallpaper_ext,
    run_script_hook, trigger_hook_for_enabled_mods,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const INDEX_HTML: &str = include_str!("assets/index.html");
const ACCENT_PANEL_HTML: &str = include_str!("assets/accent_panel.html");
const CHARGE_ANIM_PANEL_HTML: &str = include_str!("assets/charge_anim_panel.html");
const BIOS_BOOT_ANIM_PANEL_HTML: &str = include_str!("assets/bios_boot_anim_panel.html");
const HOTKEY_STUDIO_HTML: &str = include_str!("assets/hotkey_studio.html");
const CORE_GUIDE_PANEL_HTML: &str = include_str!("assets/core_guide_panel.html");
const PACK_IMPORT_PANEL_HTML: &str = include_str!("assets/pack_import_panel.html");
const SYNC_EXT_PANEL_HTML: &str = include_str!("assets/sync_ext_panel.html");
const BIOS_SCAN_BATCH_PANEL_HTML: &str = include_str!("assets/bios_scan_batch_panel.html");
const POCKET_AIS_DUAL_B64: &str = include_str!("assets/pocket_ais_dual.b64");
const MAX_UPLOAD_BYTES: usize = 15 * 1024 * 1024;
const MAX_FONT_UPLOAD_BYTES: usize = 32 * 1024 * 1024;
const MAX_ROM_UPLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB streaming limit
const MAX_CORE_UPLOAD_BYTES: usize = 256 * 1024 * 1024; // 256 MiB per-core / zip upload limit

fn hotkey_studio_html_rendered() -> String {
    let b64: String = POCKET_AIS_DUAL_B64
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .map(|b| b as char)
        .collect();
    if HOTKEY_STUDIO_HTML.contains("__POCKET_AIS_DUAL_B64__") {
        return HOTKEY_STUDIO_HTML.replace("__POCKET_AIS_DUAL_B64__", &b64);
    }
    const PREFIX: &str = "const POCKET_AIS_DUAL_WEBP = 'data:image/webp;base64,";
    if let Some(start) = HOTKEY_STUDIO_HTML.find(PREFIX) {
        let val_start = start + PREFIX.len();
        if let Some(rel_end) = HOTKEY_STUDIO_HTML[val_start..].find("';") {
            let mut out = String::with_capacity(HOTKEY_STUDIO_HTML.len() + 64);
            out.push_str(&HOTKEY_STUDIO_HTML[..val_start]);
            out.push_str(&b64);
            out.push_str(&HOTKEY_STUDIO_HTML[val_start + rel_end..]);
            return out;
        }
    }
    HOTKEY_STUDIO_HTML.to_string()
}

fn serve_index_html() -> String {
    let hotkey_html = hotkey_studio_html_rendered();
    if let Some(pos) = INDEX_HTML.rfind("</body>") {
        let mut out = String::with_capacity(
            INDEX_HTML.len()
                + ACCENT_PANEL_HTML.len()
                + CHARGE_ANIM_PANEL_HTML.len()
                + BIOS_BOOT_ANIM_PANEL_HTML.len()
                + hotkey_html.len()
                + CORE_GUIDE_PANEL_HTML.len()
                + PACK_IMPORT_PANEL_HTML.len()
                + SYNC_EXT_PANEL_HTML.len()
                + BIOS_SCAN_BATCH_PANEL_HTML.len()
                + 14,
        );
        out.push_str(&INDEX_HTML[..pos]);
        out.push('\n');
        out.push_str(ACCENT_PANEL_HTML);
        out.push('\n');
        out.push_str(CHARGE_ANIM_PANEL_HTML);
        out.push('\n');
        out.push_str(BIOS_BOOT_ANIM_PANEL_HTML);
        out.push('\n');
        out.push_str(&hotkey_html);
        out.push('\n');
        out.push_str(CORE_GUIDE_PANEL_HTML);
        out.push('\n');
        out.push_str(PACK_IMPORT_PANEL_HTML);
        out.push('\n');
        out.push_str(SYNC_EXT_PANEL_HTML);
        out.push('\n');
        out.push_str(BIOS_SCAN_BATCH_PANEL_HTML);
        out.push('\n');
        out.push_str(&INDEX_HTML[pos..]);
        out
    } else {
        format!(
            "{INDEX_HTML}\n{ACCENT_PANEL_HTML}\n{CHARGE_ANIM_PANEL_HTML}\n{BIOS_BOOT_ANIM_PANEL_HTML}\n{hotkey_html}\n{CORE_GUIDE_PANEL_HTML}\n{PACK_IMPORT_PANEL_HTML}\n{SYNC_EXT_PANEL_HTML}\n{BIOS_SCAN_BATCH_PANEL_HTML}"
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebConfig {
    pub enabled: bool,
    pub bind_addr: String,
    pub port: u16,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bind_addr: "0.0.0.0".into(),
            port: 8080,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CloudSyncProvider {
    #[default]
    Disabled,
    LinkSave,
    WebDav,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CloudSyncConfig {
    pub provider: CloudSyncProvider,
    pub endpoint: String,
    pub auto_pull_before_launch: bool,
    pub auto_push_after_exit: bool,
}

impl WebConfig {
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

#[derive(Clone)]
pub struct WebServerContext {
    pub version: String,
    pub reload_seq: Arc<AtomicU64>,
    pub user_prefs_path: PathBuf,
    pub play_stats_path: PathBuf,
    pub wallpapers_dir: PathBuf,
    pub fonts_dir: PathBuf,
    pub platforms_overlay_dir: PathBuf,
    pub base_platforms_path: PathBuf,
    pub themes_root: PathBuf,
    pub mods_roots: Vec<PathBuf>,
    pub games_dir: PathBuf,
    pub cloud_config_path: PathBuf,
    pub saves_dir: PathBuf,
    pub bezels_dir: PathBuf,
    pub cheats_dir: PathBuf,
    pub suspended_game: Arc<Mutex<Option<String>>>,
    /// Currently running game platform ID (`None` when in FluxUI menu), used for per-platform
    /// fan mode overrides and `FollowPerf` evaluation.
    pub active_platform: Arc<Mutex<Option<String>>>,
    /// Optional latest rendered PNG frame when `FLUXUI_TEST_HOOK=1`.
    pub debug_screenshot: Option<Arc<Mutex<Option<Vec<u8>>>>>,
    /// Optional UI input action injection channel when `FLUXUI_TEST_HOOK=1`.
    pub debug_input_tx: Option<Sender<String>>,
    /// Optional LAN services manager (SMB / FTP / SSH).
    pub net_services: Option<Arc<NetServicesManager>>,
    /// Shared LAN Netplay session manager (UDP discovery, TCP rooms, lockstep/netpacket).
    pub netplay: NetplayManager,
}

pub struct WebServerHandle {
    pub port: u16,
    pub lan_ip: String,
    pub lan_url: String,
    stop: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
    fan_join: Option<thread::JoinHandle<()>>,
}

impl Drop for WebServerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        if let Some(fj) = self.fan_join.take() {
            let _ = fj.join();
        }
    }
}

pub fn detect_lan_ip() -> String {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("192.168.1.1:80").is_ok() || sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                let ip = addr.ip().to_string();
                if ip != "0.0.0.0" {
                    return ip;
                }
            }
        }
    }
    "127.0.0.1".to_string()
}

pub fn spawn_server(ctx: WebServerContext, default_port: u16) -> Option<WebServerHandle> {
    let port = std::env::var("FLUXUI_WEB_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(default_port);
    spawn_server_bind(ctx, &format!("0.0.0.0:{port}"))
}

static HOTKEY_CAPTURE_BUSY: AtomicBool = AtomicBool::new(false);

struct HotkeyCaptureGuard;
impl Drop for HotkeyCaptureGuard {
    fn drop(&mut self) {
        HOTKEY_CAPTURE_BUSY.store(false, Ordering::Release);
    }
}

fn handle_hotkey_capture_async(mut req: Request, user_prefs_path: PathBuf) {
    if HOTKEY_CAPTURE_BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        let resp = json_response(
            200,
            json!({
                "ok": false,
                "status": "busy",
                "message": "已有按键录入正在进行中，请稍候完成或等待超时后再试",
            }),
        );
        let _ = req.respond(resp);
        return;
    }

    let spawned = thread::Builder::new()
        .name("fluxui-hk-capture".into())
        .spawn(move || {
            let _guard = HotkeyCaptureGuard;
            #[derive(Deserialize, Default)]
            struct CaptureReq {
                timeout_ms: Option<u64>,
            }
            let timeout_ms = read_body_limited(&mut req, 4096)
                .ok()
                .and_then(|b| serde_json::from_slice::<CaptureReq>(&b).ok())
                .and_then(|r| r.timeout_ms);
            let prefs = UserPrefs::load(&user_prefs_path);
            let outcome = hotkey_capture::capture_handheld_button(
                &prefs.hotkeys.modifiers,
                hotkey_capture::clamp_timeout(timeout_ms),
            );
            let resp = json_response(200, serde_json::to_value(outcome).unwrap_or_default());
            let _ = req.respond(resp);
        });

    if let Err(err) = spawned {
        HOTKEY_CAPTURE_BUSY.store(false, Ordering::Release);
        eprintln!("FluxUI hotkey capture worker spawn failed: {err}");
    }
}

pub fn spawn_server_bind(ctx: WebServerContext, bind_addr: &str) -> Option<WebServerHandle> {
    let server = match Server::http(bind_addr) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("FluxUI web server bind {bind_addr} failed (degraded): {err}");
            return None;
        }
    };
    let port = server.server_addr().to_ip().map(|a| a.port()).unwrap_or(8080);
    let bind_loopback = bind_addr.starts_with("127.0.0.1");
    let lan_ip = if bind_loopback {
        "127.0.0.1".to_string()
    } else {
        detect_lan_ip()
    };
    let lan_url = format!("{lan_ip}:{port}");
    let stop = Arc::new(AtomicBool::new(false));
    if let Some(ref mgr) = ctx.net_services {
        let mgr_bg = Arc::clone(mgr);
        let prefs_path_bg = ctx.user_prefs_path.clone();
        let ip_bg = lan_ip.clone();
        let stop_init = Arc::clone(&stop);
        let _ = thread::Builder::new()
            .name("fluxui-net-svc-init".into())
            .spawn(move || {
                let prefs = UserPrefs::load(&prefs_path_bg);
                mgr_bg.apply_prefs(&prefs, &ip_bg);
                if prefs.smb_enabled
                    && !mgr_bg.is_smb_running()
                    && services::NetServicesManager::has_emmc_bridge()
                {
                    for _ in 0..6 {
                        for _ in 0..20 {
                            if stop_init.load(Ordering::Acquire) {
                                return;
                            }
                            thread::sleep(Duration::from_millis(100));
                        }
                        if mgr_bg.retry_smb_if_needed() {
                            break;
                        }
                    }
                }
            });
    }
    let base_plat_bg = ctx.base_platforms_path.clone();
    let overlay_dir_bg = ctx.platforms_overlay_dir.clone();
    let mods_roots_bg = ctx.mods_roots.clone();
    let hint_lookup: fan::PlatformPerfHintLookup = Arc::new(move |pid: &str| {
        let mut overlays = vec![overlay_dir_bg.clone()];
        overlays.extend(mods_roots_bg.iter().cloned());
        let catalog = PlatformCatalog::load_with_overlays(&base_plat_bg, &overlays).ok()?;
        catalog
            .platforms
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case(pid))
            .and_then(|p| p.perf_profile.as_deref())
            .and_then(PerfProfile::from_str_opt)
    });
    let fan_join = fan::spawn_fan_controller_with_hint(
        ctx.user_prefs_path.clone(),
        Arc::clone(&ctx.active_platform),
        Some(hint_lookup),
        Arc::clone(&stop),
    );
    let stop_bg = Arc::clone(&stop);
    let mut lan_ip_bg = lan_ip.clone();
    let mut lan_url_bg = lan_url.clone();
    let mut last_ip_check = std::time::Instant::now();

    // Non-blocking Lua script Mod `after_boot` lifecycle hook.
    {
        let ctx_boot = ctx.clone();
        let _ = thread::Builder::new()
            .name("fluxui-lua-after-boot".into())
            .spawn(move || {
                let paths = build_lua_paths(&ctx_boot);
                let _ = trigger_hook_for_enabled_mods(
                    &ctx_boot.mods_roots,
                    &mod_permissions_path(&ctx_boot),
                    "after_boot",
                    json!({ "version": ctx_boot.version }),
                    &paths,
                );
            });
    }

    let join = thread::Builder::new()
        .name("fluxui-web".into())
        .spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                match server.recv_timeout(Duration::from_millis(120)) {
                    Ok(Some(req)) => {
                        let req_path = req.url().split('?').next().unwrap_or("");
                        if *req.method() == Method::Post
                            && req_path == "/api/prefs/hotkeys/capture"
                        {
                            handle_hotkey_capture_async(req, ctx.user_prefs_path.clone());
                        } else {
                            if !bind_loopback {
                                let refresh_interval = if lan_ip_bg == "127.0.0.1" {
                                    Duration::from_secs(1)
                                } else {
                                    Duration::from_secs(10)
                                };
                                if last_ip_check.elapsed() >= refresh_interval {
                                    let fresh_ip = detect_lan_ip();
                                    if fresh_ip != lan_ip_bg {
                                        lan_ip_bg = fresh_ip;
                                        lan_url_bg = format!("{lan_ip_bg}:{port}");
                                    }
                                    last_ip_check = std::time::Instant::now();
                                }
                            }
                            handle_request(req, &ctx, &lan_ip_bg, port, &lan_url_bg);
                        }
                    }
                    Ok(None) => {}
                    Err(_) => break,
                }
            }
        })
        .ok()?;

    Some(WebServerHandle {
        port,
        lan_ip,
        lan_url,
        stop,
        join: Some(join),
        fan_join,
    })
}

pub(crate) fn json_response(status: u16, value: serde_json::Value) -> Response<std::io::Cursor<Vec<u8>>> {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp = Response::from_data(body).with_status_code(StatusCode(status));
    if let Ok(h) = Header::from_bytes("Content-Type", "application/json; charset=utf-8") {
        resp.add_header(h);
    }
    resp
}

pub(crate) fn err_response(status: u16, msg: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    json_response(status, json!({ "error": msg }))
}

fn html_response(html: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    let mut resp = Response::from_string(html).with_status_code(StatusCode(200));
    if let Ok(h) = Header::from_bytes("Content-Type", "text/html; charset=utf-8") {
        resp.add_header(h);
    }
    resp
}

pub fn sanitize_filename(raw: &str) -> Option<String> {
    let trimmed = sanitize_plain_filename(raw)?;
    let p = Path::new(&trimmed);
    if !is_supported_wallpaper_ext(p) {
        return None;
    }
    Some(trimmed)
}

pub fn sanitize_font_filename(raw: &str) -> Option<String> {
    let trimmed = sanitize_plain_filename(raw)?;
    let p = Path::new(&trimmed);
    if !is_supported_font_ext(p) {
        return None;
    }
    Some(trimmed)
}

fn is_valid_font_header(bytes: &[u8]) -> bool {
    if bytes.len() < 12 {
        return false;
    }
    matches!(
        &bytes[0..4],
        b"OTTO" | [0x00, 0x01, 0x00, 0x00] | b"ttcf" | b"true"
    )
}

pub fn sanitize_plain_filename(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('.')
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn header_val(req: &Request, name: &'static str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| url_decode(h.value.as_str()))
}

pub(crate) fn query_param(raw_url: &str, key: &str) -> Option<String> {
    let query = raw_url.split_once('?')?.1;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(url_decode(&v.replace('+', " ")));
            }
        }
    }
    None
}

pub(crate) fn find_platform<'a>(catalog: &'a PlatformCatalog, id: &str) -> Option<&'a PlatformDef> {
    catalog.platforms.iter().find(|p| p.id == id)
}

pub(crate) fn url_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) fn read_body_limited(req: &mut Request, limit: usize) -> Result<Vec<u8>, &'static str> {
    let mut buf = Vec::new();
    let reader = req.as_reader();
    let mut limited = reader.take((limit + 1) as u64);
    limited
        .read_to_end(&mut buf)
        .map_err(|_| "failed to read request body")?;
    if buf.len() > limit {
        return Err("payload exceeds size limit");
    }
    Ok(buf)
}

pub(crate) fn decode_image_rgb_argb(bytes: &[u8]) -> Option<(usize, usize, Vec<u32>)> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        let mut reader = decoder.read_info().ok()?;
        let mut buf = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf).ok()?;
        let data = &buf[..info.buffer_size()];
        let w = info.width as usize;
        let h = info.height as usize;
        let mut pixels = Vec::with_capacity(w * h);
        match info.color_type {
            png::ColorType::Rgba => {
                for c in data.chunks_exact(4) {
                    pixels.push(
                        ((c[3] as u32) << 24)
                            | ((c[0] as u32) << 16)
                            | ((c[1] as u32) << 8)
                            | c[2] as u32,
                    );
                }
            }
            png::ColorType::Rgb => {
                for c in data.chunks_exact(3) {
                    pixels.push(
                        0xFF00_0000 | ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32,
                    );
                }
            }
            png::ColorType::GrayscaleAlpha => {
                for c in data.chunks_exact(2) {
                    let v = c[0] as u32;
                    pixels.push(((c[1] as u32) << 24) | (v << 16) | (v << 8) | v);
                }
            }
            png::ColorType::Grayscale => {
                for &v in data {
                    let v = v as u32;
                    pixels.push(0xFF00_0000 | (v << 16) | (v << 8) | v);
                }
            }
            _ => return None,
        }
        return Some((w, h, pixels));
    }

    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        use zune_jpeg::JpegDecoder;
        use zune_jpeg::zune_core::colorspace::ColorSpace;
        let mut dec = JpegDecoder::new(bytes);
        dec.decode_headers().ok()?;
        let info = dec.info()?;
        let w = info.width as usize;
        let h = info.height as usize;
        let data = dec.decode().ok()?;
        let cs = dec.get_output_colorspace()?;
        let mut pixels = Vec::with_capacity(w * h);
        match cs {
            ColorSpace::RGB => {
                for c in data.chunks_exact(3) {
                    pixels.push(
                        0xFF00_0000 | ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32,
                    );
                }
            }
            ColorSpace::RGBA => {
                for c in data.chunks_exact(4) {
                    pixels.push(
                        ((c[3] as u32) << 24)
                            | ((c[0] as u32) << 16)
                            | ((c[1] as u32) << 8)
                            | c[2] as u32,
                    );
                }
            }
            ColorSpace::Luma => {
                for &v in &data {
                    let v = v as u32;
                    pixels.push(0xFF00_0000 | (v << 16) | (v << 8) | v);
                }
            }
            _ => return None,
        }
        return Some((w, h, pixels));
    }
    None
}

fn analyze_wallpaper_file(path: &Path) -> (String, &'static str) {
    if let Ok(bytes) = fs::read(path) {
        if let Some((w, h, pixels)) = decode_image_rgb_argb(&bytes) {
            let (r, g, b) = extract_dominant_color_argb(&pixels, w, h);
            let led = nearest_led_color(r, g, b);
            return (format!("#{r:02X}{g:02X}{b:02X}"), led);
        }
    }
    ("#F8FAFC".to_string(), "white")
}

#[derive(Debug, Default, Deserialize)]
struct HardwarePrefsPatch {
    brightness_pct: Option<u8>,
    sleep_timeout_secs: Option<u32>,
    led_enabled: Option<bool>,
    led_off_in_game: Option<bool>,
    led_brightness: Option<u8>,
    led_effect: Option<flux_mod::LedEffect>,
    led_bgm_mode: Option<flux_mod::LedBgmMode>,
    led_color_source: Option<LedColorSource>,
    led_custom_color: Option<String>,
    led_preset_hex_overrides: Option<BTreeMap<String, String>>,
    led_boot_cycle_ms: Option<u32>,
    led_breath_cycle_bri: Option<u8>,
    led_breath_cycle_ms: Option<u32>,
    led_breath_cycle_reset_bri: Option<u8>,
    dpad_debounce: Option<DpadDebounceTier>,
    trigger_digital: Option<bool>,
    perf_profile: Option<PerfProfile>,
    platform_perf: Option<BTreeMap<String, String>>,
    fast_forward_speed: Option<u8>,
    rewind_mode: Option<RewindMode>,
    rewind_buffer_mb: Option<u32>,
    bgm_enabled: Option<bool>,
    bgm_volume: Option<u8>,
    fast_resume: Option<bool>,
    auto_load_state: Option<bool>,
    auto_save_state: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct DisplayColorPatch {
    preset: Option<String>,
    brightness: Option<i32>,
    contrast: Option<i32>,
    saturation: Option<i32>,
    hue: Option<i32>,
    color_temp: Option<i32>,
    blue_light: Option<BlueLightFilter>,
    handheld_color: Option<HandheldColorMode>,
    gb_palette: Option<GbPalette>,
}

fn display_color_json(prefs: &UserPrefs) -> serde_json::Value {
    let dc = prefs.display_color.clamped();
    json!({
        "brightness": dc.brightness,
        "contrast": dc.contrast,
        "saturation": dc.saturation,
        "hue": dc.hue,
        "color_temp": dc.color_temp,
        "blue_light": dc.blue_light,
        "handheld_color": dc.handheld_color,
        "gb_palette": dc.gb_palette,
        "presets": [
            { "id": "standard", "label": "标准" },
            { "id": "warm_eye_care", "label": "暖色护眼" },
            { "id": "vivid", "label": "鲜艳" },
            { "id": "retro_film", "label": "复古胶片" }
        ]
    })
}

fn read_cpufreq_summary() -> (String, Option<u32>) {
    let pol = Path::new("/sys/devices/system/cpu/cpufreq/policy0");
    let gov = fs::read_to_string(pol.join("scaling_governor"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    let mhz = fs::read_to_string(pol.join("scaling_cur_freq"))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .map(|khz| khz / 1000);
    (gov, mhz)
}

fn read_gpu_devfreq_summary() -> (String, Option<u32>) {
    let devfreq_root = Path::new("/sys/class/devfreq");
    let Ok(entries) = fs::read_dir(devfreq_root) else {
        return ("unknown".to_string(), None);
    };
    let mut gpu_dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().contains("gpu"))
                && p.join("governor").exists()
        })
        .collect();
    gpu_dirs.sort();
    let Some(gpu_dir) = gpu_dirs.into_iter().next() else {
        return ("unknown".to_string(), None);
    };
    let gov = fs::read_to_string(gpu_dir.join("governor"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    let mhz = fs::read_to_string(gpu_dir.join("cur_freq"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|hz| (hz / 1_000_000) as u32);
    (gov, mhz)
}

fn hardware_json(prefs: &UserPrefs) -> serde_json::Value {
    let (cpu_governor, cpu_freq_mhz) = read_cpufreq_summary();
    let (gpu_governor, gpu_freq_mhz) = read_gpu_devfreq_summary();
    json!({
        "brightness_pct": prefs.effective_brightness_pct(),
        "sleep_timeout_secs": prefs.sleep_timeout_secs,
        "led_enabled": prefs.led_enabled,
        "led_off_in_game": prefs.led_off_in_game,
        "led_brightness": prefs.effective_led_brightness(),
        "led_effect": prefs.led_effect.as_str(),
        "led_bgm_mode": prefs.led_bgm_mode.as_str(),
        "led_color_source": prefs.led_color_source.as_str(),
        "led_custom_color": prefs.effective_led_custom_color(),
        "led_preset_hex_overrides": prefs.normalized_led_preset_hex_overrides(),
        "led_preset_hex_defaults": {
            "white": led_preset_hex("white"),
            "cyan": led_preset_hex("cyan"),
            "blue": led_preset_hex("blue"),
            "red": led_preset_hex("red"),
            "yellow": led_preset_hex("yellow"),
            "green": led_preset_hex("green"),
            "magenta": led_preset_hex("magenta"),
        },
        "led_boot_cycle_ms": flux_led::read_boot_cycle_ms(&flux_led::led_conf_path()),
        "led_boot_cycle_default_ms": flux_led::DEFAULT_BOOT_CYCLE_MS,
        "led_boot_cycle_min_ms": flux_led::MIN_BOOT_CYCLE_MS,
        "led_boot_cycle_max_ms": flux_led::MAX_BOOT_CYCLE_MS,
        "led_breath_cycles_ms": flux_led::read_breath_cycles_ms(&flux_led::led_conf_path()),
        "led_breath_cycles_default_ms": flux_led::DEFAULT_BREATH_CYCLES_MS,
        "led_breath_cycles_min_ms": flux_led::BREATH_CYCLE_MIN_MS,
        "led_breath_cycles_max_ms": flux_led::BREATH_CYCLE_MAX_MS,
        "dpad_debounce": prefs.dpad_debounce,
        "trigger_digital": prefs.trigger_digital,
        "perf_profile": prefs.perf_profile,
        "platform_perf": prefs.platform_perf,
        "fast_forward_speed": prefs.effective_fast_forward_speed(),
        "rewind_mode": prefs.rewind_mode,
        "rewind_buffer_mb": prefs.effective_rewind_buffer_mb(),
        "bgm_enabled": prefs.bgm_enabled,
        "bgm_volume": prefs.effective_bgm_volume(),
        "fast_resume": prefs.fast_resume,
        "auto_load_state": prefs.auto_load_state,
        "auto_save_state": prefs.auto_save_state,
        "cpu_governor": cpu_governor,
        "cpu_freq_mhz": cpu_freq_mhz,
        "gpu_governor": gpu_governor,
        "gpu_freq_mhz": gpu_freq_mhz,
    })
}

fn save_prefs_atomic(prefs: &UserPrefs, path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create prefs dir: {e}"))?;
    }
    let tmp = path.with_extension("toml.tmp");
    prefs.save(&tmp)?;
    if fs::rename(&tmp, path).is_err() {
        prefs.save(path)?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

fn extract_multipart_file(content_type: &str, body: &[u8]) -> Option<(String, Vec<u8>)> {
    let boundary_key = "boundary=";
    let b_pos = content_type.find(boundary_key)?;
    let boundary = content_type[b_pos + boundary_key.len()..]
        .split(';')
        .next()?
        .trim()
        .trim_matches('"');
    let marker = format!("--{boundary}").into_bytes();
    let start = body.windows(marker.len()).position(|w| w == marker.as_slice())?;
    let after_marker = &body[start + marker.len()..];
    let header_end = after_marker.windows(4).position(|w| w == b"\r\n\r\n")?;
    let headers_str = String::from_utf8_lossy(&after_marker[..header_end]);
    let fname = headers_str.split("filename=\"").nth(1)?.split('"').next()?.to_string();
    let data_start = &after_marker[header_end + 4..];
    let end_rel = data_start
        .windows(marker.len())
        .position(|w| w == marker.as_slice())
        .unwrap_or(data_start.len());
    let mut payload = &data_start[..end_rel];
    if let Some(stripped) = payload.strip_suffix(b"\r\n") {
        payload = stripped;
    }
    Some((fname, payload.to_vec()))
}

pub(crate) fn load_effective_catalog(ctx: &WebServerContext) -> Result<PlatformCatalog, String> {
    let mut overlays = vec![ctx.platforms_overlay_dir.clone()];
    overlays.extend(ctx.mods_roots.iter().cloned());
    PlatformCatalog::load_with_overlays(&ctx.base_platforms_path, &overlays)
}

fn active_platform_perf_hint(
    ctx: &WebServerContext,
    active_platform: Option<&str>,
) -> Option<PerfProfile> {
    let pid = active_platform?.trim();
    if pid.is_empty() {
        return None;
    }
    let catalog = load_effective_catalog(ctx).ok()?;
    catalog
        .platforms
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(pid))
        .and_then(|p| p.perf_profile.as_deref())
        .and_then(PerfProfile::from_str_opt)
}

#[derive(Debug, Default, Serialize)]
struct RenameSyncSummary {
    renamed_covers: usize,
    renamed_saves: usize,
    renamed_states: usize,
    renamed_cheats: usize,
    renamed_bezels: usize,
    updated_stats: bool,
    updated_game_core: bool,
}

fn rename_if_present(src: &Path, dst: &Path) -> bool {
    if src == dst || !src.is_file() || dst.exists() {
        return false;
    }
    fs::rename(src, dst).is_ok()
}

/// Synchronize covers, SRAM saves, save states (with PNG thumbnails), cheats,
/// per-game bezels, `play_stats.toml`, `user_prefs.game_cores`, and `user_prefs.game_controls`
/// when a ROM is renamed on disk.
fn sync_associated_files_on_rename(
    ctx: &WebServerContext,
    plat: &PlatformDef,
    plat_dir: &Path,
    old_rom_path: &Path,
    new_rom_path: &Path,
    old_stem: &str,
    new_stem: &str,
) -> RenameSyncSummary {
    let mut sum = RenameSyncSummary::default();

    for folder in ["Imgs", "imgs", "images"] {
        let dir = plat_dir.join(folder);
        if !dir.is_dir() {
            continue;
        }
        for ext in ["png", "jpg", "jpeg", "PNG", "JPG", "JPEG"] {
            let src = dir.join(format!("{old_stem}.{ext}"));
            let dst = dir.join(format!("{new_stem}.{ext}"));
            if rename_if_present(&src, &dst) {
                sum.renamed_covers += 1;
            }
        }
    }

    let mut save_dirs = vec![
        ctx.saves_dir.join(&plat.id),
        ctx.saves_dir.join(&plat.rom_dir),
        ctx.saves_dir.join("states").join(&plat.id),
    ];
    save_dirs.dedup();
    let sram_exts = [
        "srm", "sav", "eep", "fla", "mpk", "mcr", "mcd", "dsv", "rtc", "SRM", "SAV",
    ];
    let state_prefix = format!("{old_stem}.state");

    for dir in &save_dirs {
        if !dir.is_dir() {
            continue;
        }
        for ext in sram_exts {
            let src = dir.join(format!("{old_stem}.{ext}"));
            let dst = dir.join(format!("{new_stem}.{ext}"));
            if rename_if_present(&src, &dst) {
                sum.renamed_saves += 1;
            }
        }
        if let Ok(entries) = fs::read_dir(dir) {
            let state_files: Vec<String> = entries
                .flatten()
                .filter_map(|e| {
                    let p = e.path();
                    if !p.is_file() {
                        return None;
                    }
                    let name = p.file_name()?.to_str()?.to_string();
                    name.starts_with(&state_prefix).then_some(name)
                })
                .collect();
            for fname in state_files {
                let suffix = &fname[old_stem.len()..];
                let src = dir.join(&fname);
                let dst = dir.join(format!("{new_stem}{suffix}"));
                if rename_if_present(&src, &dst) {
                    sum.renamed_states += 1;
                }
            }
        }
    }

    let cheat_dir = ctx.cheats_dir.join(&plat.id);
    if cheat_dir.is_dir() {
        for ext in ["cht", "CHT"] {
            if rename_if_present(
                &cheat_dir.join(format!("{old_stem}.{ext}")),
                &cheat_dir.join(format!("{new_stem}.{ext}")),
            ) {
                sum.renamed_cheats += 1;
            }
        }
    }

    let bezel_dir = ctx.bezels_dir.join(&plat.id);
    if bezel_dir.is_dir() {
        for ext in ["png", "PNG"] {
            if rename_if_present(
                &bezel_dir.join(format!("{old_stem}.{ext}")),
                &bezel_dir.join(format!("{new_stem}.{ext}")),
            ) {
                sum.renamed_bezels += 1;
            }
        }
    }

    let mut stats = PlayStatsStore::load(&ctx.play_stats_path);
    let old_str = old_rom_path.to_string_lossy().into_owned();
    let new_str = new_rom_path.to_string_lossy().into_owned();
    if stats.rename_rom(&old_str, &new_str, new_stem) {
        if stats.save(&ctx.play_stats_path).is_ok() {
            sum.updated_stats = true;
        }
    }

    let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
    let changed_core = prefs.rename_game_core_key(&old_str, &new_str);
    let changed_ctrl = prefs.rename_game_controls_key(&old_str, &new_str);
    let changed_perf = prefs.rename_game_perf_key(&old_str, &new_str);
    if (changed_core || changed_ctrl || changed_perf)
        && save_prefs_atomic(&prefs, &ctx.user_prefs_path).is_ok()
    {
        sum.updated_game_core = changed_core;
    }

    sum
}

pub(crate) fn config_dir_of(ctx: &WebServerContext) -> PathBuf {
    ctx.user_prefs_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn mod_permissions_path(ctx: &WebServerContext) -> PathBuf {
    config_dir_of(ctx).join("mod_permissions.toml")
}

fn build_lua_paths(ctx: &WebServerContext) -> SandboxRuntimePaths {
    let platform_count = load_effective_catalog(ctx)
        .map(|c| c.platforms.len())
        .unwrap_or(0);
    SandboxRuntimePaths {
        games_dir: ctx.games_dir.clone(),
        config_dir: config_dir_of(ctx),
        version: ctx.version.clone(),
        platform_count,
    }
}

pub(crate) fn build_fxp_roots(ctx: &WebServerContext) -> fxp::FxpTargetRoots {
    let cfg_dir = config_dir_of(ctx);
    let sd_root = ctx
        .games_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| cfg_dir.clone());
    let bios_dir = flux_core::resolve_bios_dir_from_games(&ctx.games_dir);
    let dat_dir = std::env::var_os("FLUXUI_DAT_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| sd_root.join("DAT"));
    let mods_dir = ctx
        .mods_roots
        .last()
        .cloned()
        .unwrap_or_else(|| sd_root.join("Mods"));
    fxp::FxpTargetRoots {
        platforms_overlay_dir: ctx.platforms_overlay_dir.clone(),
        cores_dir: modzip::default_user_cores_dir(),
        bios_dir,
        dat_dir,
        mods_dir,
        themes_dir: ctx.themes_root.clone(),
        installed_json_path: cfg_dir.join("fxp").join("installed.json"),
    }
}

fn handle_m16_request(mut req: Request, ctx: &WebServerContext, raw_url: &str, path: &str) {
    let method = req.method().clone();
    match (method, path) {
        // ---- Module A: Web Collection ZIP ----
        (Method::Get, "/api/collections/export") => {
            let plat_id = query_param(raw_url, "platform").unwrap_or_default();
            let include_saves = matches!(
                query_param(raw_url, "include_saves")
                    .as_deref()
                    .map(|s| s.trim()),
                Some("1") | Some("true") | Some("yes")
            );
            let catalog = load_effective_catalog(ctx).unwrap_or_default();
            let Some(plat) = find_platform(&catalog, &plat_id).cloned() else {
                let _ = req.respond(err_response(404, "unknown platform"));
                return;
            };
            let tmp_dir = collection::collection_tmp_dir(&config_dir_of(ctx));
            match collection::export_platform_collection(
                &plat,
                &ctx.games_dir,
                &ctx.saves_dir,
                &ctx.cheats_dir,
                &tmp_dir,
                include_saves,
            ) {
                Ok((zip_path, _manifest)) => match collection::TempFileReader::open(zip_path) {
                    Ok(reader) => {
                        let len = reader.len() as usize;
                        let mut resp = Response::new(
                            StatusCode(200),
                            vec![],
                            reader,
                            Some(len),
                            None,
                        );
                        if let Ok(h) = Header::from_bytes("Content-Type", "application/zip") {
                            resp.add_header(h);
                        }
                        let disp = format!(
                            "attachment; filename=\"fluxui-collection-{}.zip\"",
                            plat.id
                        );
                        if let Ok(h) = Header::from_bytes("Content-Disposition", disp.as_bytes()) {
                            resp.add_header(h);
                        }
                        let _ = req.respond(resp);
                    }
                    Err(e) => {
                        let _ = req.respond(err_response(500, &format!("open export zip failed: {e}")));
                    }
                },
                Err(e) => {
                    let _ = req.respond(err_response(500, &e));
                }
            }
        }
        (Method::Post, "/api/collections/import/init") => {
            #[derive(Deserialize)]
            struct InitReq {
                filename: String,
                total_size: u64,
                #[serde(default)]
                chunk_size: Option<usize>,
            }
            let resp = match read_body_limited(&mut req, 64 * 1024) {
                Ok(body) => match serde_json::from_slice::<InitReq>(&body) {
                    Ok(info) => {
                        let tmp_dir = collection::collection_tmp_dir(&config_dir_of(ctx));
                        match collection::init_chunked_upload(
                            &tmp_dir,
                            &info.filename,
                            info.total_size,
                            info.chunk_size,
                        ) {
                            Ok((upload_id, chunk_size)) => json_response(
                                200,
                                json!({ "upload_id": upload_id, "chunk_size": chunk_size }),
                            ),
                            Err(e) => err_response(400, &e),
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid json: {e}")),
                },
                Err(e) => err_response(400, e),
            };
            let _ = req.respond(resp);
        }
        (Method::Post, "/api/collections/import/chunk") => {
            let upload_id = query_param(raw_url, "upload_id").unwrap_or_default();
            let index: u64 = query_param(raw_url, "index")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let resp = match read_body_limited(&mut req, collection::MAX_CHUNK_BYTES) {
                Ok(data) => {
                    let tmp_dir = collection::collection_tmp_dir(&config_dir_of(ctx));
                    match collection::write_upload_chunk(&tmp_dir, &upload_id, index, &data) {
                        Ok(written_to) => json_response(
                            200,
                            json!({ "ok": true, "upload_id": upload_id, "index": index, "offset_end": written_to }),
                        ),
                        Err(e) => err_response(400, &e),
                    }
                }
                Err(e) => err_response(400, e),
            };
            let _ = req.respond(resp);
        }
        (Method::Post, "/api/collections/import/commit") => {
            #[derive(Deserialize)]
            struct CommitReq {
                upload_id: String,
                #[serde(default)]
                target_platform: Option<String>,
            }
            let resp = match read_body_limited(&mut req, 64 * 1024) {
                Ok(body) => match serde_json::from_slice::<CommitReq>(&body) {
                    Ok(info) => {
                        let tmp_dir = collection::collection_tmp_dir(&config_dir_of(ctx));
                        let catalog = load_effective_catalog(ctx).unwrap_or_default();
                        let plat_opt = info
                            .target_platform
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .and_then(|id| find_platform(&catalog, id).cloned())
                            .or_else(|| catalog.platforms.first().cloned());
                        match plat_opt {
                            Some(plat) => match collection::commit_chunked_upload(
                                &tmp_dir,
                                &info.upload_id,
                                &plat,
                                &ctx.games_dir,
                                &ctx.saves_dir,
                                &ctx.cheats_dir,
                            ) {
                                Ok(summary) => {
                                    ctx.reload_seq.fetch_add(1, Ordering::Release);
                                    json_response(
                                        200,
                                        serde_json::to_value(summary)
                                            .unwrap_or_else(|_| json!({ "ok": true })),
                                    )
                                }
                                Err(e) => err_response(400, &e),
                            },
                            None => err_response(400, "no target platform available"),
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid json: {e}")),
                },
                Err(e) => err_response(400, e),
            };
            let _ = req.respond(resp);
        }
        (Method::Delete, p) if p.starts_with("/api/collections/import/") => {
            let upload_id = url_decode(&p["/api/collections/import/".len()..]);
            let tmp_dir = collection::collection_tmp_dir(&config_dir_of(ctx));
            let resp = match collection::cancel_chunked_upload(&tmp_dir, &upload_id) {
                Ok(()) => json_response(200, json!({ "ok": true })),
                Err(e) => err_response(400, &e),
            };
            let _ = req.respond(resp);
        }

        // ---- Module B: .fxp Extension Packs ----
        (Method::Get, "/api/fxp/installed") => {
            let roots = build_fxp_roots(ctx);
            let store = fxp::InstalledFxpStore::load(&roots.installed_json_path);
            let items: Vec<_> = store
                .packages
                .into_iter()
                .map(|p| {
                    json!({
                        "id": p.id,
                        "name": p.name,
                        "version": p.version,
                        "kind": p.kind.as_str(),
                        "description": p.description,
                        "files_count": p.files_installed.len(),
                        "installed_at_unix": p.installed_at_unix,
                    })
                })
                .collect();
            let _ = req.respond(json_response(200, json!({ "items": items })));
        }
        (Method::Post, "/api/fxp/install") => {
            let roots = build_fxp_roots(ctx);
            let tmp_dir = config_dir_of(ctx).join("fxp");
            let _ = fs::create_dir_all(&tmp_dir);
            let tmp_fxp = tmp_dir.join(format!(
                ".upload_{}.fxp.tmp",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let write_res = (|| -> Result<u64, String> {
                let file = fs::File::create(&tmp_fxp)
                    .map_err(|e| format!("create temp fxp failed: {e}"))?;
                let mut writer = std::io::BufWriter::with_capacity(64 * 1024, file);
                let mut limited = req.as_reader().take(fxp::MAX_FXP_UPLOAD_BYTES + 1);
                let written = std::io::copy(&mut limited, &mut writer)
                    .map_err(|e| format!("stream copy failed: {e}"))?;
                use std::io::Write;
                writer.flush().map_err(|e| format!("flush failed: {e}"))?;
                if written > fxp::MAX_FXP_UPLOAD_BYTES {
                    return Err("fxp upload exceeds 256 MiB limit".into());
                }
                Ok(written)
            })();
            let resp = match write_res {
                Ok(_) => match fxp::install_fxp_package(&tmp_fxp, &roots) {
                    Ok(report) => {
                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                        let bios_dir = flux_core::resolve_bios_dir_from_games(&ctx.games_dir);
                        let missing_bios = flux_core::inspect_missing_bios_for_core_files(
                            &bios_dir,
                            &report.installed_files,
                            "extension",
                            "扩展核心 (.fxp)",
                        );
                        let mut val = serde_json::to_value(&report)
                            .unwrap_or_else(|_| json!({ "ok": true }));
                        if let Some(obj) = val.as_object_mut() {
                            obj.insert("missing_bios".into(), json!(missing_bios));
                            obj.insert("bios_dir".into(), json!(bios_dir.to_string_lossy()));
                        }
                        json_response(200, val)
                    }
                    Err(e) => err_response(400, &e),
                },
                Err(e) => err_response(400, &e),
            };
            let _ = fs::remove_file(&tmp_fxp);
            let _ = req.respond(resp);
        }
        (Method::Get, "/api/extensions/mirror") => {
            let mirror = ops::load_github_mirror(&config_dir_of(ctx));
            let _ = req.respond(json_response(200, json!({ "mirror_prefix": mirror })));
        }
        (Method::Post, "/api/extensions/mirror") => {
            let body = match read_body_limited(&mut req, 8 * 1024) {
                Ok(b) => b,
                Err(e) => {
                    let _ = req.respond(err_response(400, &e));
                    return;
                }
            };
            #[derive(Deserialize)]
            struct MirrorReq {
                #[serde(default)]
                mirror_prefix: String,
            }
            let parsed: MirrorReq = match serde_json::from_slice(&body) {
                Ok(v) => v,
                Err(e) => {
                    let _ = req.respond(err_response(400, &format!("invalid JSON: {e}")));
                    return;
                }
            };
            match ops::save_github_mirror(&config_dir_of(ctx), &parsed.mirror_prefix) {
                Ok(mirror) => {
                    let _ = req.respond(json_response(
                        200,
                        json!({ "ok": true, "mirror_prefix": mirror }),
                    ));
                }
                Err(e) => {
                    let _ = req.respond(err_response(400, &e));
                }
            }
        }
        (Method::Get, "/api/extensions/official-catalog") => {
            const OFFICIAL_CATALOG_URL: &str =
                "https://github.com/dengzhan007/FluxOS-Extensions/releases/latest/download/catalog.json";
            let cfg_dir = config_dir_of(ctx);
            let active_mirror = ops::load_github_mirror(&cfg_dir);
            let (effective_url, mirror_used) =
                match ops::apply_github_mirror(OFFICIAL_CATALOG_URL, &active_mirror) {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = req.respond(err_response(400, &e));
                        return;
                    }
                };
            let tmp_dir = cfg_dir.join("fxp");
            let _ = fs::create_dir_all(&tmp_dir);
            let tmp_file = tmp_dir.join(format!(
                ".catalog_dl_{}.tmp",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let resp = match ops::download_file_to_with_label(
                &effective_url,
                &tmp_file,
                "官方扩展目录",
            ) {
                Err(e) => err_response(502, &e),
                Ok(()) => match fs::read(&tmp_file) {
                    Err(e) => err_response(500, &format!("读取目录缓存失败: {e}")),
                    Ok(bytes) => match serde_json::from_slice::<serde_json::Value>(&bytes) {
                        Err(e) => err_response(502, &format!("官方目录 JSON 解析失败: {e}")),
                        Ok(catalog) => json_response(
                            200,
                            json!({
                                "ok": true,
                                "source": "device_catalog",
                                "mirror_used": mirror_used,
                                "catalog": catalog,
                            }),
                        ),
                    },
                },
            };
            let _ = fs::remove_file(&tmp_file);
            let _ = req.respond(resp);
        }
        (Method::Post, "/api/extensions/install-url") => {
            let body = match read_body_limited(&mut req, 16 * 1024) {
                Ok(b) => b,
                Err(e) => {
                    let _ = req.respond(err_response(400, &e));
                    return;
                }
            };
            #[derive(Deserialize)]
            struct InstallUrlReq {
                url: String,
                #[serde(default)]
                mirror_prefix: Option<String>,
                #[serde(default)]
                save_mirror: bool,
                #[serde(default)]
                filename: Option<String>,
            }
            let parsed: InstallUrlReq = match serde_json::from_slice(&body) {
                Ok(v) => v,
                Err(e) => {
                    let _ = req.respond(err_response(400, &format!("invalid JSON: {e}")));
                    return;
                }
            };
            let cfg_dir = config_dir_of(ctx);
            let active_mirror = match parsed.mirror_prefix {
                Some(ref raw) => {
                    if parsed.save_mirror {
                        match ops::save_github_mirror(&cfg_dir, raw) {
                            Ok(m) => m,
                            Err(e) => {
                                let _ = req.respond(err_response(400, &e));
                                return;
                            }
                        }
                    } else {
                        match ops::normalize_mirror_prefix(raw) {
                            Ok(m) => m,
                            Err(e) => {
                                let _ = req.respond(err_response(400, &e));
                                return;
                            }
                        }
                    }
                }
                None => ops::load_github_mirror(&cfg_dir),
            };
            let (effective_url, mirror_used) =
                match ops::apply_github_mirror(&parsed.url, &active_mirror) {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = req.respond(err_response(400, &e));
                        return;
                    }
                };
            let raw_name = parsed
                .filename
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| {
                    let clean = parsed
                        .url
                        .trim()
                        .split(['?', '#'])
                        .next()
                        .unwrap_or("");
                    let last = clean.rsplit('/').next().unwrap_or("");
                    url_decode(last)
                });
            let Some(name) = sanitize_plain_filename(&raw_name) else {
                let _ = req.respond(err_response(
                    400,
                    "无法从链接识别合法文件名（请提供 .fxp / *_libretro.so / .zip 直链）",
                ));
                return;
            };
            let lower = name.to_ascii_lowercase();
            let max_bytes = if lower.ends_with(".fxp") {
                fxp::MAX_FXP_UPLOAD_BYTES
            } else if lower.ends_with("_libretro.so") {
                MAX_CORE_UPLOAD_BYTES as u64
            } else if lower.ends_with(".zip") {
                modzip::MAX_ZIP_UPLOAD_BYTES
            } else {
                let _ = req.respond(err_response(
                    400,
                    "仅支持 .fxp、*_libretro.so 或 .zip 扩展直链",
                ));
                return;
            };

            let tmp_dir = cfg_dir.join("fxp");
            let _ = fs::create_dir_all(&tmp_dir);
            let tmp_file = tmp_dir.join(format!(
                ".url_dl_{}.tmp",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let resp = match ops::download_file_to_with_label(&effective_url, &tmp_file, "扩展包") {
                Err(e) => err_response(400, &e),
                Ok(()) => {
                    let dl_len = fs::metadata(&tmp_file).map(|m| m.len()).unwrap_or(0);
                    if dl_len == 0 {
                        err_response(400, "下载文件为空，请检查链接或加速源是否有效")
                    } else if dl_len > max_bytes {
                        err_response(400, "下载文件超出大小限制")
                    } else if lower.ends_with(".fxp") {
                        let roots = build_fxp_roots(ctx);
                        match fxp::install_fxp_package(&tmp_file, &roots) {
                            Ok(report) => {
                                ctx.reload_seq.fetch_add(1, Ordering::Release);
                                let bios_dir = flux_core::resolve_bios_dir_from_games(&ctx.games_dir);
                                let missing_bios = flux_core::inspect_missing_bios_for_core_files(
                                    &bios_dir,
                                    &report.installed_files,
                                    "extension",
                                    "扩展核心 (.fxp)",
                                );
                                json_response(
                                    200,
                                    json!({
                                        "ok": true,
                                        "route": "fxp",
                                        "id": report.id,
                                        "name": report.name,
                                        "version": report.version,
                                        "kind": report.kind,
                                        "files_installed": report.files_installed,
                                        "installed_files": report.installed_files,
                                        "missing_bios": missing_bios,
                                        "bios_dir": bios_dir.to_string_lossy(),
                                        "effective_url": effective_url,
                                        "mirror_used": mirror_used,
                                    }),
                                )
                            }
                            Err(e) => err_response(400, &e),
                        }
                    } else if lower.ends_with("_libretro.so") {
                        let strict_arch = cfg!(target_arch = "aarch64");
                        match fs::read(&tmp_file) {
                            Err(e) => err_response(500, &format!("read downloaded core failed: {e}")),
                            Ok(bytes) => {
                                if bytes.len() < 20 || &bytes[0..4] != b"\x7FELF" {
                                    err_response(400, "无效的 ELF 文件：仅支持合法的 *_libretro.so 核心")
                                } else {
                                    let e_machine = u16::from_le_bytes([bytes[18], bytes[19]]);
                                    if strict_arch && e_machine != 183 {
                                        err_response(
                                            400,
                                            &format!("仅支持 aarch64 (ARM64) 核心，检测到架构码 {e_machine}"),
                                        )
                                    } else {
                                        let user_cores_dir = modzip::default_user_cores_dir();
                                        if let Err(e) = fs::create_dir_all(&user_cores_dir) {
                                            err_response(500, &format!("create user cores dir failed: {e}"))
                                        } else {
                                            let dest = user_cores_dir.join(&name);
                                            let tmp_dest = user_cores_dir.join(format!(".{name}.tmp"));
                                            match fs::write(&tmp_dest, &bytes)
                                                .and_then(|_| fs::rename(&tmp_dest, &dest))
                                            {
                                                Ok(()) => {
                                                    ctx.reload_seq.fetch_add(1, Ordering::Release);
                                                    let bios_dir = flux_core::resolve_bios_dir_from_games(&ctx.games_dir);
                                                    let missing_bios = flux_core::inspect_missing_bios_for_core_files(
                                                        &bios_dir,
                                                        &[name.clone()],
                                                        "extension",
                                                        "扩展核心 (.so)",
                                                    );
                                                    json_response(
                                                        200,
                                                        json!({
                                                            "ok": true,
                                                            "route": "so",
                                                            "kind": "core",
                                                            "name": name,
                                                            "files_installed": 1,
                                                            "path": dest.to_string_lossy(),
                                                            "arch": if e_machine == 183 { "aarch64" } else { "other" },
                                                            "missing_bios": missing_bios,
                                                            "bios_dir": bios_dir.to_string_lossy(),
                                                            "effective_url": effective_url,
                                                            "mirror_used": mirror_used,
                                                        }),
                                                    )
                                                }
                                                Err(e) => {
                                                    let _ = fs::remove_file(&tmp_dest);
                                                    err_response(500, &format!("install core failed: {e}"))
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        let user_mods_dir = ctx
                            .mods_roots
                            .last()
                            .cloned()
                            .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Mods"));
                        let user_cores_dir = modzip::default_user_cores_dir();
                        match modzip::install_zip_package(
                            &tmp_file,
                            &name,
                            &user_mods_dir,
                            &user_cores_dir,
                            &ctx.bezels_dir,
                        ) {
                            Ok(res) => {
                                ctx.reload_seq.fetch_add(1, Ordering::Release);
                                json_response(
                                    200,
                                    json!({
                                        "ok": true,
                                        "route": "zip",
                                        "kind": res.kind.as_str(),
                                        "name": res.name,
                                        "files_installed": res.files_installed,
                                        "path": res.target_path.to_string_lossy(),
                                        "effective_url": effective_url,
                                        "mirror_used": mirror_used,
                                    }),
                                )
                            }
                            Err(e) => err_response(400, &e),
                        }
                    }
                }
            };
            let _ = fs::remove_file(&tmp_file);
            let _ = req.respond(resp);
        }
        (Method::Delete, p) if p.starts_with("/api/fxp/") => {
            let pack_id = url_decode(&p["/api/fxp/".len()..]);
            let roots = build_fxp_roots(ctx);
            let resp = match fxp::uninstall_fxp_package(&pack_id, &roots) {
                Ok(removed) => {
                    ctx.reload_seq.fetch_add(1, Ordering::Release);
                    json_response(200, json!({ "ok": true, "id": pack_id, "removed_files": removed }))
                }
                Err(e) => err_response(404, &e),
            };
            let _ = req.respond(resp);
        }

        // ---- Module C: Lua 5.4 Script Mods & Permissions ----
        (Method::Get, "/api/mods/scripts") => {
            let store = ModPermissionsStore::load(&mod_permissions_path(ctx));
            let mods = discover_script_mods(&ctx.mods_roots);
            let items: Vec<_> = mods
                .into_iter()
                .map(|m| {
                    let perm = store.get(&m.manifest.id);
                    json!({
                        "id": m.manifest.id,
                        "name": m.manifest.name,
                        "version": m.manifest.version,
                        "description": m.manifest.description,
                        "entry": m.manifest.entry,
                        "hooks": m.manifest.hooks,
                        "permissions": m.manifest.permissions,
                        "manual_actions": m.manifest.manual_actions,
                        "enabled": perm.enabled,
                        "granted": perm.granted,
                    })
                })
                .collect();
            let _ = req.respond(json_response(
                200,
                json!({ "items": items, "all_permissions": ALL_PERMISSIONS }),
            ));
        }
        (Method::Post, "/api/mods/scripts/permissions") => {
            #[derive(Deserialize)]
            struct PermReq {
                mod_id: String,
                enabled: bool,
                #[serde(default)]
                granted: Vec<String>,
            }
            let resp = match read_body_limited(&mut req, 64 * 1024) {
                Ok(body) => match serde_json::from_slice::<PermReq>(&body) {
                    Ok(info) => {
                        let ppath = mod_permissions_path(ctx);
                        let mut store = ModPermissionsStore::load(&ppath);
                        store.set_entry(&info.mod_id, info.enabled, info.granted);
                        match store.save(&ppath) {
                            Ok(()) => {
                                let saved = store.get(&info.mod_id);
                                json_response(
                                    200,
                                    json!({
                                        "ok": true,
                                        "mod_id": info.mod_id,
                                        "enabled": saved.enabled,
                                        "granted": saved.granted,
                                    }),
                                )
                            }
                            Err(e) => err_response(500, &e),
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid json: {e}")),
                },
                Err(e) => err_response(400, e),
            };
            let _ = req.respond(resp);
        }
        (Method::Post, "/api/mods/scripts/run") => {
            #[derive(Deserialize)]
            struct RunReq {
                mod_id: String,
                action_id: String,
            }
            let resp = match read_body_limited(&mut req, 64 * 1024) {
                Ok(body) => match serde_json::from_slice::<RunReq>(&body) {
                    Ok(info) => {
                        let mods = discover_script_mods(&ctx.mods_roots);
                        let Some(target) = mods.into_iter().find(|m| m.manifest.id == info.mod_id)
                        else {
                            let _ = req.respond(err_response(404, "script mod not found"));
                            return;
                        };
                        let store = ModPermissionsStore::load(&mod_permissions_path(ctx));
                        let perm = store.get(&target.manifest.id);
                        if !perm.enabled {
                            let _ = req.respond(err_response(403, "script mod is disabled"));
                            return;
                        }
                        let paths = build_lua_paths(ctx);
                        let res = run_script_hook(
                            &target,
                            &perm,
                            "manual",
                            json!({ "action_id": info.action_id }),
                            &paths,
                            Duration::from_millis(DEFAULT_LUA_TIMEOUT_MS),
                        );
                        let status = if res.ok {
                            200
                        } else if res
                            .error
                            .as_deref()
                            .is_some_and(|e| e.contains("permission denied"))
                        {
                            403
                        } else {
                            400
                        };
                        json_response(
                            status,
                            serde_json::to_value(res).unwrap_or_else(|_| json!({ "ok": false })),
                        )
                    }
                    Err(e) => err_response(400, &format!("invalid json: {e}")),
                },
                Err(e) => err_response(400, e),
            };
            let _ = req.respond(resp);
        }
        _ => {
            let _ = req.respond(err_response(404, "not found"));
        }
    }
}

fn handle_request(
    mut req: Request,
    ctx: &WebServerContext,
    lan_ip: &str,
    port: u16,
    lan_url: &str,
) {
    let method = req.method().clone();
    let raw_url = req.url().to_string();
    let path = raw_url.split('?').next().unwrap_or("/");

    if path == "/api/ops/charge-anim" || path.starts_with("/api/ops/charge-anim/") {
        charge_anim::handle_charge_anim_request(req, &raw_url, path);
        return;
    }
    if path == "/api/bios/unpack"
        || path == "/api/bios/boot-anim"
        || path.starts_with("/api/bios/boot-anim/")
    {
        bios_pack::handle_bios_pack_request(req, ctx, &raw_url, path);
        return;
    }
    if path == "/api/pack-import" || path.starts_with("/api/pack-import/") {
        pack_import::handle_pack_import_request(req, ctx, &raw_url, path);
        return;
    }
    if path.starts_with("/api/ops/") {
        ops::handle_ops_request(req, ctx, &raw_url, path);
        return;
    }
    if path.starts_with("/api/sync-ext/") {
        sync_ext::handle_sync_ext_request(req, ctx, &raw_url, path);
        return;
    }
    if path.starts_with("/api/collections/")
        || path.starts_with("/api/fxp/")
        || path.starts_with("/api/extensions/")
        || path.starts_with("/api/mods/scripts")
    {
        handle_m16_request(req, ctx, &raw_url, path);
        return;
    }

    let resp = match (method, path) {
        (Method::Get | Method::Head, "/") => html_response(&serve_index_html()),
        (Method::Get | Method::Head, "/favicon.ico") => {
            const FAVICON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><defs><linearGradient id="bg" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#0F172A"/><stop offset="100%" stop-color="#1E1B4B"/></linearGradient><linearGradient id="wv" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#38BDF8"/><stop offset="100%" stop-color="#A855F7"/></linearGradient></defs><rect width="32" height="32" rx="8" fill="url(#bg)"/><rect x="3.5" y="7.5" width="25" height="17" rx="4.5" fill="none" stroke="url(#wv)" stroke-width="2"/><rect x="10" y="10.5" width="12" height="11" rx="2" fill="#0B1220" stroke="#38BDF8" stroke-opacity=".45" stroke-width="1"/><path d="M11 17.5c1.8-2.8 3.6-2.8 5 0s3.2 2.8 5 0" fill="none" stroke="url(#wv)" stroke-width="1.8" stroke-linecap="round"/><path d="M6.8 14v4M5 16h3.6" stroke="#E2E8F0" stroke-width="1.5" stroke-linecap="round"/><circle cx="25.2" cy="14.7" r="1.15" fill="#38BDF8"/><circle cx="23.4" cy="17.2" r="1.15" fill="#A855F7"/></svg>"##;
            let mut r = Response::from_data(FAVICON_SVG.to_vec()).with_status_code(StatusCode(200));
            if let Ok(h) = Header::from_bytes("Content-Type", "image/svg+xml") {
                r.add_header(h);
            }
            if let Ok(h) = Header::from_bytes("Cache-Control", "public, max-age=86400") {
                r.add_header(h);
            }
            r
        }
        (Method::Get, "/api/debug/screenshot") => match &ctx.debug_screenshot {
            None => err_response(404, "debug hooks disabled (set FLUXUI_TEST_HOOK=1)"),
            Some(slot) => {
                let bytes_opt = slot.lock().ok().and_then(|g| g.clone());
                match bytes_opt {
                    Some(bytes) => {
                        let mut r = Response::from_data(bytes).with_status_code(StatusCode(200));
                        if let Ok(h) = Header::from_bytes("Content-Type", "image/png") {
                            r.add_header(h);
                        }
                        if let Ok(h) = Header::from_bytes("Cache-Control", "no-store") {
                            r.add_header(h);
                        }
                        r
                    }
                    None => err_response(503, "no frame rendered yet"),
                }
            }
        },
        (Method::Post, "/api/debug/input") => match &ctx.debug_input_tx {
            None => err_response(404, "debug hooks disabled (set FLUXUI_TEST_HOOK=1)"),
            Some(tx) => {
                #[derive(Deserialize)]
                struct DebugInputReq {
                    #[serde(default)]
                    action: Option<String>,
                    #[serde(default)]
                    actions: Vec<String>,
                }
                match read_body_limited(&mut req, 16 * 1024) {
                    Ok(body) => match serde_json::from_slice::<DebugInputReq>(&body) {
                        Ok(parsed) => {
                            let mut list = Vec::new();
                            if let Some(a) = parsed.action {
                                if !a.trim().is_empty() {
                                    list.push(a);
                                }
                            }
                            for a in parsed.actions {
                                if !a.trim().is_empty() {
                                    list.push(a);
                                }
                            }
                            if list.is_empty() {
                                err_response(400, "action or actions array is required")
                            } else {
                                let mut queued = 0usize;
                                for act in list {
                                    if tx.send(act).is_ok() {
                                        queued += 1;
                                    }
                                }
                                json_response(200, json!({ "ok": true, "queued": queued }))
                            }
                        }
                        Err(e) => err_response(400, &format!("invalid debug input json: {e}")),
                    },
                    Err(e) => err_response(400, e),
                }
            }
        },
        (Method::Get, "/api/status") => {
            let prefs = UserPrefs::load(&ctx.user_prefs_path);
            let catalog = load_effective_catalog(ctx).unwrap_or_default();
            let libs = scan_library(&catalog, &ctx.games_dir);
            let game_count: usize = libs.iter().map(|l| l.games.len()).sum();
            let suspended = ctx.suspended_game.lock().ok().and_then(|g| g.clone());
            let (dom_hex, led_name) = prefs
                .wallpaper
                .as_deref()
                .and_then(|w| {
                    let p = if Path::new(w).is_absolute() {
                        PathBuf::from(w)
                    } else {
                        ctx.wallpapers_dir.join(w)
                    };
                    p.is_file().then(|| analyze_wallpaper_file(&p))
                })
                .unwrap_or_else(|| ("#38BDF8".to_string(), "cyan"));
            let active_plat_id = ctx
                .active_platform
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .or_else(|| prefs.last_platform_id.clone());
            let active_lib = active_plat_id
                .as_deref()
                .and_then(|pid| {
                    libs.iter()
                        .find(|l| l.platform.id.eq_ignore_ascii_case(pid))
                })
                .or_else(|| libs.first());
            let led_color_owned: String = match prefs.led_color_source {
                LedColorSource::Custom => prefs.effective_led_custom_color().to_string(),
                LedColorSource::FollowWallpaper if prefs.wallpaper.is_some() => led_name.to_string(),
                _ => active_lib
                    .map(|l| prefs.effective_platform_led_color(&l.platform.id, &l.platform.led_color))
                    .unwrap_or_else(|| "cyan".to_string()),
            };
            let led_color = led_color_owned.as_str();
            let led_color_hex =
                prefs.effective_led_preset_hex(led_color, led_preset_hex(led_color));
            json_response(
                200,
                json!({
                    "version": ctx.version,
                    "lan_ip": lan_ip,
                    "port": port,
                    "lan_url": lan_url,
                    "platform_count": catalog.platforms.len(),
                    "game_count": game_count,
                    "suspended_game": suspended,
                    "wallpaper": prefs.wallpaper,
                    "font_file": prefs.font_file,
                    "dominant_hex": dom_hex,
                    "led_color": led_color,
                    "led_color_hex": led_color_hex,
                    "led_color_source": prefs.led_color_source,
                    "led_custom_color": prefs.effective_led_custom_color(),
                    "led_bgm_mode": prefs.led_bgm_mode.as_str(),
                    "accent_mode": prefs.accent_mode,
                    "accent_color": prefs.normalized_accent_hex(),
                    "wallpaper_dim": prefs.effective_wallpaper_dim(),
                    "language": prefs.effective_language(),
                }),
            )
        }
        (Method::Get, "/api/i18n") => {
            let prefs = UserPrefs::load(&ctx.user_prefs_path);
            let mods_dir = fxp_target_roots(ctx).mods_dir;
            let active = flux_core::normalize_locale_code(&prefs.effective_language());
            let locales = flux_core::list_available_locales(Some(&mods_dir));
            let strings = flux_core::load_locale_strings(&active, Some(&mods_dir));
            json_response(
                200,
                json!({
                    "active": active,
                    "locales": locales,
                    "strings": strings,
                }),
            )
        }
        (Method::Post, "/api/i18n") => match read_body_limited(&mut req, 16 * 1024) {
            Ok(body) => match serde_json::from_slice::<serde_json::Value>(&body) {
                Ok(v) => {
                    let raw = v
                        .get("locale")
                        .and_then(|x| x.as_str())
                        .unwrap_or_default();
                    let norm = flux_core::normalize_locale_code(raw);
                    let mods_dir = fxp_target_roots(ctx).mods_dir;
                    let locales = flux_core::list_available_locales(Some(&mods_dir));
                    if !locales.iter().any(|l| l.code.eq_ignore_ascii_case(&norm)) {
                        err_response(400, &format!("unsupported locale: {norm}"))
                    } else {
                        let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                        prefs.language = Some(norm.clone());
                        if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                            err_response(500, &e)
                        } else {
                            ctx.reload_seq.fetch_add(1, Ordering::Release);
                            let strings = flux_core::load_locale_strings(&norm, Some(&mods_dir));
                            json_response(
                                200,
                                json!({
                                    "ok": true,
                                    "active": norm,
                                    "locales": locales,
                                    "strings": strings,
                                }),
                            )
                        }
                    }
                }
                Err(e) => err_response(400, &format!("invalid json: {e}")),
            },
            Err(e) => err_response(400, &e),
        },
        (Method::Get, "/api/system/hardware") => {
            let prefs = UserPrefs::load(&ctx.user_prefs_path);
            json_response(200, hardware_json(&prefs))
        }
        (Method::Get, "/api/system/fan") => {
            let prefs = UserPrefs::load(&ctx.user_prefs_path);
            let active_plat = ctx.active_platform.lock().ok().and_then(|g| g.clone());
            let hint = active_platform_perf_hint(ctx, active_plat.as_deref());
            let snap =
                fan::read_fan_snapshot_for_user_with_hint(&prefs, active_plat.as_deref(), hint);
            json_response(200, serde_json::to_value(&snap).unwrap_or_else(|_| json!({})))
        }
        (Method::Post, "/api/system/fan") => match read_body_limited(&mut req, 64 * 1024) {
            Ok(body) => match serde_json::from_slice::<FanPatch>(&body) {
                Ok(patch) => {
                    let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                    patch.apply_to(&mut prefs.fan);
                    if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                        err_response(500, &e)
                    } else {
                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                        let active_plat = ctx.active_platform.lock().ok().and_then(|g| g.clone());
                        let hint = active_platform_perf_hint(ctx, active_plat.as_deref());
                        let snap = fan::apply_fan_for_user_with_hint(
                            &prefs,
                            active_plat.as_deref(),
                            hint,
                        );
                        json_response(
                            200,
                            serde_json::to_value(&snap).unwrap_or_else(|_| json!({})),
                        )
                    }
                }
                Err(e) => err_response(400, &format!("invalid fan json: {e}")),
            },
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/system/fan/presets") => match read_body_limited(&mut req, 64 * 1024) {
            Ok(body) => match serde_json::from_slice::<FanPresetUpsert>(&body) {
                Ok(upsert) => {
                    let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                    let fixed_pct = upsert.fixed_pct.unwrap_or(prefs.fan.fixed_pct);
                    let curve = upsert.curve.unwrap_or_else(|| prefs.fan.curve.clone());
                    let activate = upsert.activate.unwrap_or(false);
                    match prefs.fan.upsert_custom_preset(
                        upsert.id,
                        upsert.name,
                        upsert.kind,
                        fixed_pct,
                        curve,
                        activate,
                    ) {
                        Ok(saved) => {
                            if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                                err_response(500, &e)
                            } else {
                                ctx.reload_seq.fetch_add(1, Ordering::Release);
                                let active_plat =
                                    ctx.active_platform.lock().ok().and_then(|g| g.clone());
                                let hint = active_platform_perf_hint(ctx, active_plat.as_deref());
                                let snap = fan::apply_fan_for_user_with_hint(
                                    &prefs,
                                    active_plat.as_deref(),
                                    hint,
                                );
                                json_response(
                                    200,
                                    json!({
                                        "ok": true,
                                        "preset": saved,
                                        "snapshot": snap,
                                    }),
                                )
                            }
                        }
                        Err(e) => err_response(400, &e),
                    }
                }
                Err(e) => err_response(400, &format!("invalid fan preset json: {e}")),
            },
            Err(e) => err_response(400, e),
        },
        (Method::Delete, p) if p.starts_with("/api/system/fan/presets/") => {
            let id = url_decode(&p["/api/system/fan/presets/".len()..]);
            let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
            if !prefs.fan.delete_custom_preset(&id) {
                err_response(404, "fan preset not found")
            } else if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                err_response(500, &e)
            } else {
                ctx.reload_seq.fetch_add(1, Ordering::Release);
                let active_plat = ctx.active_platform.lock().ok().and_then(|g| g.clone());
                let hint = active_platform_perf_hint(ctx, active_plat.as_deref());
                let snap = fan::apply_fan_for_user_with_hint(&prefs, active_plat.as_deref(), hint);
                json_response(200, serde_json::to_value(&snap).unwrap_or_else(|_| json!({})))
            }
        }
        (Method::Post, "/api/system/fan/reset") => {
            let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
            prefs.fan.reset();
            if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                err_response(500, &e)
            } else {
                ctx.reload_seq.fetch_add(1, Ordering::Release);
                let active_plat = ctx.active_platform.lock().ok().and_then(|g| g.clone());
                let hint = active_platform_perf_hint(ctx, active_plat.as_deref());
                let snap = fan::apply_fan_for_user_with_hint(&prefs, active_plat.as_deref(), hint);
                json_response(200, serde_json::to_value(&snap).unwrap_or_else(|_| json!({})))
            }
        }
        (Method::Get, "/api/system/usb-mode") => {
            let mode = fs::read_to_string("/run/usb-role-mode")
                .ok()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| matches!(s.as_str(), "adb" | "host"))
                .unwrap_or_else(|| "adb".to_string());
            let supported = Path::new("/usr/sbin/fluxos-usb-role").exists();
            json_response(
                200,
                json!({
                    "mode": mode,
                    "supported": supported,
                    "options": [
                        { "id": "adb", "label": "充电与 ADB（默认）" },
                        { "id": "host", "label": "OTG 主机（外接手柄/键鼠）" }
                    ]
                }),
            )
        }
        (Method::Post, "/api/system/usb-mode") => match read_body_limited(&mut req, 4 * 1024) {
            Ok(body) => match serde_json::from_slice::<serde_json::Value>(&body) {
                Ok(val) => {
                    let mode = val
                        .get("mode")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    if !matches!(mode.as_str(), "adb" | "host") {
                        json_response(400, json!({ "error": "invalid usb mode (expected adb|host)" }))
                    } else if !Path::new("/usr/sbin/fluxos-usb-role").exists() {
                        json_response(501, json!({ "error": "fluxos-usb-role not installed on host" }))
                    } else {
                        match std::process::Command::new("/usr/sbin/fluxos-usb-role")
                            .args(["set", &mode])
                            .output()
                        {
                            Ok(out) if out.status.success() => {
                                ctx.reload_seq.fetch_add(1, Ordering::Release);
                                json_response(200, json!({ "ok": true, "mode": mode }))
                            }
                            Ok(out) => json_response(
                                500,
                                json!({ "error": String::from_utf8_lossy(&out.stderr).trim().to_string() }),
                            ),
                            Err(e) => json_response(500, json!({ "error": e.to_string() })),
                        }
                    }
                }
                Err(e) => json_response(400, json!({ "error": format!("invalid json: {e}") })),
            },
            Err(e) => json_response(413, json!({ "error": e })),
        },
        (Method::Get, "/api/system/services") => {
            if let Some(ref mgr) = ctx.net_services {
                let snap = mgr.snapshot(lan_ip);
                json_response(200, serde_json::to_value(&snap).unwrap_or_else(|_| json!({})))
            } else {
                let prefs = UserPrefs::load(&ctx.user_prefs_path);
                json_response(
                    200,
                    json!({
                        "ip": lan_ip,
                        "username": "root",
                        "password": "root",
                        "smb": { "enabled": prefs.smb_enabled, "running": false, "port": 445, "url": format!(r"\\{lan_ip}\FluxOS") },
                        "ftp": { "enabled": prefs.ftp_enabled, "running": false, "port": 21, "url": format!("ftp://root:root@{lan_ip}:21") },
                        "ssh": { "enabled": prefs.ssh_enabled, "running": false, "port": 22, "url": format!("ssh root@{lan_ip}") },
                    }),
                )
            }
        }
        (Method::Post, "/api/system/services") => match read_body_limited(&mut req, 16 * 1024) {
            Ok(body) => match serde_json::from_slice::<ServicesUpdate>(&body) {
                Ok(upd) => {
                    if let Some(ref mgr) = ctx.net_services {
                        match mgr.apply_update(&ctx.user_prefs_path, upd, lan_ip) {
                            Ok(snap) => {
                                ctx.reload_seq.fetch_add(1, Ordering::Release);
                                json_response(
                                    200,
                                    serde_json::to_value(&snap).unwrap_or_else(|_| json!({})),
                                )
                            }
                            Err(e) => err_response(500, &e),
                        }
                    } else {
                        let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                        if let Some(v) = upd.smb_enabled {
                            prefs.smb_enabled = v;
                        }
                        if let Some(v) = upd.ftp_enabled {
                            prefs.ftp_enabled = v;
                        }
                        if let Some(v) = upd.ssh_enabled {
                            prefs.ssh_enabled = v;
                        }
                        if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                            err_response(500, &e)
                        } else {
                            ctx.reload_seq.fetch_add(1, Ordering::Release);
                            json_response(
                                200,
                                json!({
                                    "ip": lan_ip,
                                    "username": "root",
                                    "password": "root",
                                    "smb": { "enabled": prefs.smb_enabled, "running": false, "port": 445, "url": format!(r"\\{lan_ip}\FluxOS") },
                                    "ftp": { "enabled": prefs.ftp_enabled, "running": false, "port": 21, "url": format!("ftp://root:root@{lan_ip}:21") },
                                    "ssh": { "enabled": prefs.ssh_enabled, "running": false, "port": 22, "url": format!("ssh root@{lan_ip}") },
                                }),
                            )
                        }
                    }
                }
                Err(e) => err_response(400, &format!("invalid services json: {e}")),
            },
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/system/hardware") => match read_body_limited(&mut req, 64 * 1024) {
            Ok(body) => match serde_json::from_slice::<HardwarePrefsPatch>(&body) {
                Ok(patch) => {
                    let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                    if let Some(b) = patch.brightness_pct {
                        prefs.brightness_pct = Some(b.clamp(5, 100));
                    }
                    if let Some(s) = patch.sleep_timeout_secs {
                        prefs.sleep_timeout_secs = s;
                    }
                    let led_mode_patched = patch.led_enabled.is_some()
                        || patch.led_brightness.is_some()
                        || patch.led_effect.is_some()
                        || patch.led_bgm_mode.is_some()
                        || patch.led_color_source.is_some()
                        || patch.led_custom_color.is_some();
                    if let Some(on) = patch.led_enabled {
                        prefs.led_enabled = on;
                    }
                    if let Some(off_in_game) = patch.led_off_in_game {
                        prefs.led_off_in_game = off_in_game;
                    }
                    if let Some(lb) = patch.led_brightness {
                        prefs.led_brightness = lb.clamp(1, 4);
                    }
                    if let Some(le) = patch.led_effect {
                        prefs.led_effect = le;
                    }
                    if let Some(bm) = patch.led_bgm_mode {
                        prefs.led_bgm_mode = bm;
                    }
                    if let Some(src) = patch.led_color_source {
                        prefs.led_color_source = src;
                    }
                    if let Some(ref lc) = patch.led_custom_color {
                        prefs.led_custom_color = flux_mod::normalize_led_custom_color(lc).to_string();
                    }
                    if led_mode_patched {
                        flux_led::release_preview_lock();
                    }
                    if let Some(overrides) = patch.led_preset_hex_overrides {
                        let mut clean = BTreeMap::new();
                        for (k, v) in overrides {
                            let norm_k = flux_mod::normalize_led_custom_color(&k);
                            if let Some(hex) = flux_mod::normalize_hex_color(&v) {
                                if !hex.eq_ignore_ascii_case(led_preset_hex(norm_k)) {
                                    clean.insert(norm_k.to_string(), hex);
                                }
                            }
                        }
                        prefs.led_preset_hex_overrides = clean;
                    }
                    if let Some(boot_ms) = patch.led_boot_cycle_ms {
                        let clamped = flux_led::clamp_boot_cycle_ms(boot_ms);
                        let conf_path = flux_led::led_conf_path();
                        if conf_path.parent().is_some_and(|p| p.exists()) {
                            let _ = flux_led::write_boot_cycle_ms(&conf_path, clamped);
                        }
                        flux_led::LedClient::from_env().set_boot_cycle_ms(clamped);
                    }
                    if let Some(reset_bri) = patch.led_breath_cycle_reset_bri {
                        let tier = reset_bri.clamp(1, 4);
                        let conf_path = flux_led::led_conf_path();
                        if conf_path.parent().is_some_and(|p| p.exists()) {
                            let _ = flux_led::write_breath_cycle_ms(&conf_path, tier, None);
                        }
                        flux_led::LedClient::from_env().set_breath_cycle_ms(tier, None);
                    } else if let (Some(bri), Some(ms)) =
                        (patch.led_breath_cycle_bri, patch.led_breath_cycle_ms)
                    {
                        let tier = bri.clamp(1, 4);
                        let clamped = flux_led::clamp_breath_cycle_ms(tier, ms);
                        let conf_path = flux_led::led_conf_path();
                        if conf_path.parent().is_some_and(|p| p.exists()) {
                            let _ = flux_led::write_breath_cycle_ms(&conf_path, tier, Some(clamped));
                        }
                        flux_led::LedClient::from_env().set_breath_cycle_ms(tier, Some(clamped));
                    }
                    if let Some(dd) = patch.dpad_debounce {
                        prefs.dpad_debounce = dd;
                    }
                    if let Some(td) = patch.trigger_digital {
                        prefs.trigger_digital = td;
                    }
                    if let Some(pp) = patch.perf_profile {
                        prefs.perf_profile = pp;
                    }
                    let platform_perf_changed = if let Some(ref map) = patch.platform_perf {
                        let mut next = BTreeMap::new();
                        for (k, v) in map {
                            let pid = k.trim().to_ascii_lowercase();
                            if pid.is_empty() {
                                continue;
                            }
                            if let Some(prof) = PerfProfile::from_str_opt(v) {
                                if prof != PerfProfile::Auto {
                                    next.insert(pid, prof);
                                }
                            }
                        }
                        prefs.platform_perf = next;
                        true
                    } else {
                        false
                    };
                    if let Some(ff) = patch.fast_forward_speed {
                        prefs.fast_forward_speed = UserPrefs::clamp_fast_forward_speed(ff);
                    }
                    if let Some(rm) = patch.rewind_mode {
                        prefs.rewind_mode = rm;
                        prefs.rewind_enabled = !matches!(rm, RewindMode::Off);
                    }
                    if let Some(rmb) = patch.rewind_buffer_mb {
                        prefs.rewind_buffer_mb = rmb.clamp(16, 128);
                    }
                    if let Some(bgm) = patch.bgm_enabled {
                        prefs.bgm_enabled = bgm;
                    }
                    if let Some(bvol) = patch.bgm_volume {
                        prefs.bgm_volume = bvol.min(100);
                    }
                    if let Some(fr) = patch.fast_resume {
                        prefs.fast_resume = fr;
                    }
                    if let Some(al) = patch.auto_load_state {
                        prefs.auto_load_state = al;
                    }
                    if let Some(asv) = patch.auto_save_state {
                        prefs.auto_save_state = asv;
                    }
                    if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                        err_response(500, &e)
                    } else {
                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                        if patch.perf_profile.is_some() || platform_perf_changed {
                            let active_plat =
                                ctx.active_platform.lock().ok().and_then(|g| g.clone());
                            let hint = active_platform_perf_hint(ctx, active_plat.as_deref());
                            let _ = fan::apply_fan_for_user_with_hint(
                                &prefs,
                                active_plat.as_deref(),
                                hint,
                            );
                        }
                        json_response(200, hardware_json(&prefs))
                    }
                }
                Err(e) => err_response(400, &format!("invalid hardware json: {e}")),
            },
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/system/led/test-boot") => match read_body_limited(&mut req, 4 * 1024) {
            Ok(body) => {
                #[derive(Deserialize, Default)]
                struct LedTestBootReq {
                    boot_cycle_ms: Option<u32>,
                }
                let parsed: Result<LedTestBootReq, _> = if body.is_empty() {
                    Ok(LedTestBootReq::default())
                } else {
                    serde_json::from_slice(&body)
                };
                match parsed {
                    Ok(req_body) => {
                        let effective = req_body
                            .boot_cycle_ms
                            .map(flux_led::clamp_boot_cycle_ms)
                            .unwrap_or_else(|| {
                                flux_led::read_boot_cycle_ms(&flux_led::led_conf_path())
                            });
                        flux_led::LedClient::from_env().test_boot(Some(effective));
                        json_response(
                            200,
                            json!({ "ok": true, "boot_cycle_ms": effective, "preview_locked": true }),
                        )
                    }
                    Err(e) => err_response(400, &format!("invalid test-boot json: {e}")),
                }
            }
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/system/led/test-switch") => match read_body_limited(&mut req, 4 * 1024) {
            Ok(body) => {
                #[derive(Deserialize, Default)]
                struct LedTestSwitchReq {
                    brightness: Option<u8>,
                    cycle_ms: Option<u32>,
                }
                let parsed: Result<LedTestSwitchReq, _> = if body.is_empty() {
                    Ok(LedTestSwitchReq::default())
                } else {
                    serde_json::from_slice(&body)
                };
                match parsed {
                    Ok(req_body) => {
                        let prefs = UserPrefs::load(&ctx.user_prefs_path);
                        let bri = req_body
                            .brightness
                            .unwrap_or_else(|| prefs.effective_led_brightness())
                            .clamp(1, 4);
                        let effective = req_body
                            .cycle_ms
                            .map(|ms| flux_led::clamp_breath_cycle_ms(bri, ms))
                            .unwrap_or_else(|| {
                                flux_led::read_breath_cycles_ms(&flux_led::led_conf_path())
                                    [(bri - 1) as usize]
                            });
                        flux_led::LedClient::from_env().test_switch(bri, Some(effective));
                        json_response(
                            200,
                            json!({ "ok": true, "brightness": bri, "cycle_ms": effective, "preview_locked": true }),
                        )
                    }
                    Err(e) => err_response(400, &format!("invalid test-switch json: {e}")),
                }
            }
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/system/led/preview-color") => match read_body_limited(&mut req, 4 * 1024) {
            Ok(body) => {
                #[derive(Deserialize, Default)]
                struct LedPreviewColorReq {
                    color: Option<String>,
                    brightness: Option<u8>,
                    restore: Option<bool>,
                }
                let parsed: Result<LedPreviewColorReq, _> = if body.is_empty() {
                    Ok(LedPreviewColorReq::default())
                } else {
                    serde_json::from_slice(&body)
                };
                match parsed {
                    Ok(req_body) => {
                        if req_body.restore == Some(true) {
                            flux_led::release_preview_lock();
                            ctx.reload_seq.fetch_add(1, Ordering::Release);
                            json_response(
                                200,
                                json!({ "ok": true, "restored": true, "preview_locked": false }),
                            )
                        } else {
                            let prefs = UserPrefs::load(&ctx.user_prefs_path);
                            let bri = req_body
                                .brightness
                                .unwrap_or_else(|| prefs.effective_led_brightness())
                                .clamp(1, 4);
                            let color = flux_mod::normalize_led_custom_color(
                                req_body.color.as_deref().unwrap_or("white"),
                            );
                            let client = flux_led::LedClient::from_env();
                            client.preview_color(color, bri, flux_led::DEFAULT_COLOR_PREVIEW_LOCK_MS);
                            json_response(
                                200,
                                json!({
                                    "ok": true,
                                    "color": color,
                                    "brightness": bri,
                                    "preview_locked": true,
                                    "lock_ms": flux_led::DEFAULT_COLOR_PREVIEW_LOCK_MS,
                                }),
                            )
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid preview-color json: {e}")),
                }
            }
            Err(e) => err_response(400, e),
        },
        (Method::Get, "/api/system/display") => {
            let prefs = UserPrefs::load(&ctx.user_prefs_path);
            json_response(200, display_color_json(&prefs))
        }
        (Method::Post, "/api/system/display") => match read_body_limited(&mut req, 64 * 1024) {
            Ok(body) => match serde_json::from_slice::<DisplayColorPatch>(&body) {
                Ok(patch) => {
                    let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                    if let Some(ref preset) = patch.preset {
                        if !prefs.display_color.apply_preset(preset) {
                            let _ = req.respond(err_response(400, "unknown display preset"));
                            return;
                        }
                    }
                    if let Some(b) = patch.brightness {
                        prefs.display_color.brightness = b.clamp(-50, 50) as i8;
                    }
                    if let Some(c) = patch.contrast {
                        prefs.display_color.contrast = c.clamp(50, 150) as u8;
                    }
                    if let Some(s) = patch.saturation {
                        prefs.display_color.saturation = s.clamp(0, 200) as u8;
                    }
                    if let Some(h) = patch.hue {
                        prefs.display_color.hue = h.clamp(-180, 180) as i16;
                    }
                    if let Some(t) = patch.color_temp {
                        prefs.display_color.color_temp = t.clamp(-50, 50) as i8;
                    }
                    if let Some(bl) = patch.blue_light {
                        prefs.display_color.blue_light = bl;
                    }
                    if let Some(hc) = patch.handheld_color {
                        prefs.display_color.handheld_color = hc;
                    }
                    if let Some(gp) = patch.gb_palette {
                        prefs.display_color.gb_palette = gp;
                    }
                    prefs.display_color = prefs.display_color.clamped();
                    if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                        err_response(500, &e)
                    } else {
                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                        json_response(200, display_color_json(&prefs))
                    }
                }
                Err(e) => err_response(400, &format!("invalid display json: {e}")),
            },
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/system/display/reset") => {
            let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
            prefs.display_color.reset();
            if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                err_response(500, &e)
            } else {
                ctx.reload_seq.fetch_add(1, Ordering::Release);
                json_response(200, display_color_json(&prefs))
            }
        }
        (Method::Get, "/api/prefs") => {
            let prefs = UserPrefs::load(&ctx.user_prefs_path);
            json_response(200, serde_json::to_value(prefs).unwrap_or_default())
        }
        (Method::Put, "/api/prefs") => match read_body_limited(&mut req, 1024 * 1024) {
            Ok(body) => match serde_json::from_slice::<UserPrefs>(&body) {
                Ok(mut prefs) => {
                    if let Some(dim) = prefs.wallpaper_dim {
                        prefs.wallpaper_dim = Some(dim.clamp(0.0, 0.85));
                    }
                    prefs.accent_color = prefs.normalized_accent_hex();
                    prefs.display_color = prefs.display_color.clamped();
                    prefs.fan = prefs.fan.clamped();
                    if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                        err_response(500, &e)
                    } else {
                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                        let (dom_hex, led_name) = prefs
                            .wallpaper
                            .as_deref()
                            .and_then(|w| {
                                let p = ctx.wallpapers_dir.join(w);
                                p.is_file().then(|| analyze_wallpaper_file(&p))
                            })
                            .unwrap_or_else(|| ("#38BDF8".to_string(), "cyan"));
                        json_response(
                            200,
                            json!({
                                "prefs": prefs,
                                "dominant_hex": dom_hex,
                                "led_color": led_name,
                                "led_color_hex": led_preset_hex(led_name),
                            }),
                        )
                    }
                }
                Err(e) => err_response(400, &format!("invalid prefs json: {e}")),
            },
            Err(e) => err_response(400, e),
        },
        (Method::Get, "/api/backup/export") => {
            let include_states = query_param(&raw_url, "include_states")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            let cfg_dir = config_dir_of(ctx);
            match build_backup_zip(&cfg_dir, &ctx.saves_dir, include_states) {
                Ok(bytes) => {
                    let mut resp = Response::from_data(bytes).with_status_code(StatusCode(200));
                    if let Ok(h) = Header::from_bytes("Content-Type", "application/zip") {
                        resp.add_header(h);
                    }
                    let fname = if include_states {
                        "fluxui-backup-full.zip"
                    } else {
                        "fluxui-backup.zip"
                    };
                    if let Ok(h) = Header::from_bytes(
                        "Content-Disposition",
                        format!("attachment; filename=\"{fname}\""),
                    ) {
                        resp.add_header(h);
                    }
                    resp
                }
                Err(e) => err_response(500, &format!("backup export failed: {e}")),
            }
        }
        (Method::Post, "/api/backup/import") => match read_body_limited(&mut req, MAX_CORE_UPLOAD_BYTES) {
            Ok(body) => {
                let cfg_dir = config_dir_of(ctx);
                match restore_backup_zip(&body, &cfg_dir, &ctx.saves_dir) {
                    Ok((restored_config, restored_saves, skipped)) => {
                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                        json_response(
                            200,
                            json!({
                                "ok": true,
                                "restored_config": restored_config,
                                "restored_saves": restored_saves,
                                "skipped": skipped,
                            }),
                        )
                    }
                    Err(e) => err_response(400, &format!("backup import failed: {e}")),
                }
            }
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/prefs/hotkeys/reset") => {
            let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
            prefs.hotkeys = HotkeyConfig::default();
            if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                err_response(500, &e)
            } else {
                ctx.reload_seq.fetch_add(1, Ordering::Release);
                json_response(200, serde_json::to_value(prefs).unwrap_or_default())
            }
        }
        (Method::Post, "/api/prefs/hotkeys/capture") => {
            #[derive(Deserialize, Default)]
            struct CaptureReq {
                timeout_ms: Option<u64>,
            }
            let timeout_ms = read_body_limited(&mut req, 4096)
                .ok()
                .and_then(|b| serde_json::from_slice::<CaptureReq>(&b).ok())
                .and_then(|r| r.timeout_ms);
            let prefs = UserPrefs::load(&ctx.user_prefs_path);
            let outcome = hotkey_capture::capture_handheld_button(
                &prefs.hotkeys.modifiers,
                hotkey_capture::clamp_timeout(timeout_ms),
            );
            json_response(200, serde_json::to_value(outcome).unwrap_or_default())
        }
        (Method::Get, "/api/wallpapers") => {
            let prefs = UserPrefs::load(&ctx.user_prefs_path);
            let active_name = prefs
                .wallpaper
                .as_deref()
                .and_then(|w| Path::new(w).file_name().and_then(|n| n.to_str()))
                .map(|s| s.to_string());
            let list: Vec<serde_json::Value> = discover_wallpapers(&ctx.wallpapers_dir)
                .into_iter()
                .filter_map(|p| {
                    let name = p.file_name()?.to_str()?.to_string();
                    let size = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                    let (dom_hex, led_name) = analyze_wallpaper_file(&p);
                    let active = active_name.as_deref() == Some(name.as_str());
                    Some(json!({
                        "name": name,
                        "size": size,
                        "active": active,
                        "dominant_hex": dom_hex,
                        "led_color": led_name,
                        "led_color_hex": led_preset_hex(led_name),
                    }))
                })
                .collect();
            json_response(200, json!({ "wallpapers": list }))
        }
        (Method::Get, p) if p.starts_with("/api/wallpapers/file/") => {
            let raw_name = url_decode(&p["/api/wallpapers/file/".len()..]);
            match sanitize_filename(&raw_name) {
                None => err_response(403, "invalid wallpaper filename"),
                Some(name) => {
                    let target = ctx.wallpapers_dir.join(&name);
                    if !target.is_file() {
                        err_response(404, "wallpaper not found")
                    } else if let Ok(bytes) = fs::read(&target) {
                        let mime = if name.to_ascii_lowercase().ends_with(".png") {
                            "image/png"
                        } else {
                            "image/jpeg"
                        };
                        let mut r = Response::from_data(bytes).with_status_code(StatusCode(200));
                        if let Ok(h) = Header::from_bytes("Content-Type", mime) {
                            r.add_header(h);
                        }
                        r
                    } else {
                        err_response(500, "failed to read wallpaper")
                    }
                }
            }
        }
        (Method::Post, "/api/wallpapers/upload") => {
            let content_type = req
                .headers()
                .iter()
                .find(|h| h.field.equiv("Content-Type"))
                .map(|h| h.value.as_str().to_string())
                .unwrap_or_default();
            let header_fname = req
                .headers()
                .iter()
                .find(|h| h.field.equiv("X-Filename"))
                .map(|h| url_decode(h.value.as_str()));

            match read_body_limited(&mut req, MAX_UPLOAD_BYTES) {
                Err(e) => err_response(400, e),
                Ok(body) => {
                    let parsed = if content_type.contains("multipart/form-data") {
                        extract_multipart_file(&content_type, &body)
                    } else {
                        header_fname.map(|n| (n, body))
                    };
                    match parsed {
                        None => err_response(400, "missing filename or multipart payload"),
                        Some((raw_name, bytes)) => match sanitize_filename(&raw_name) {
                            None => err_response(403, "invalid or unsupported filename"),
                            Some(name) => {
                                if decode_image_rgb_argb(&bytes).is_none() {
                                    err_response(400, "invalid PNG or JPEG image data")
                                } else if let Err(e) = fs::create_dir_all(&ctx.wallpapers_dir) {
                                    err_response(500, &format!("mkdir failed: {e}"))
                                } else {
                                    let dest = ctx.wallpapers_dir.join(&name);
                                    if let Err(e) = fs::write(&dest, &bytes) {
                                        err_response(500, &format!("write failed: {e}"))
                                    } else {
                                        let (dom_hex, led_name) = analyze_wallpaper_file(&dest);
                                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                                        json_response(
                                            200,
                                            json!({
                                                "name": name,
                                                "size": bytes.len(),
                                                "dominant_hex": dom_hex,
                                                "led_color": led_name,
                                                "led_color_hex": led_preset_hex(led_name),
                                            }),
                                        )
                                    }
                                }
                            }
                        },
                    }
                }
            }
        }
        (Method::Delete, p) if p.starts_with("/api/wallpapers/") => {
            let raw_name = url_decode(&p["/api/wallpapers/".len()..]);
            match sanitize_filename(&raw_name) {
                None => err_response(403, "invalid wallpaper filename"),
                Some(name) => {
                    let target = ctx.wallpapers_dir.join(&name);
                    if target.is_file() {
                        let _ = fs::remove_file(&target);
                    }
                    let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                    let active_matches = prefs
                        .wallpaper
                        .as_deref()
                        .and_then(|w| Path::new(w).file_name().and_then(|n| n.to_str()))
                        == Some(name.as_str());
                    if active_matches {
                        prefs.wallpaper = None;
                        let _ = save_prefs_atomic(&prefs, &ctx.user_prefs_path);
                    }
                    ctx.reload_seq.fetch_add(1, Ordering::Release);
                    json_response(200, json!({ "ok": true }))
                }
            }
        }
        (Method::Get, "/api/fonts") => {
            let prefs = UserPrefs::load(&ctx.user_prefs_path);
            let discovered = discover_fonts(&ctx.fonts_dir);
            let configured = prefs
                .font_file
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let (effective_active, mode): (Option<String>, &str) = match configured {
                Some(c) if c.eq_ignore_ascii_case("default") => (None, "default"),
                Some(c) => {
                    let candidate = if Path::new(c).is_absolute() {
                        PathBuf::from(c)
                    } else {
                        ctx.fonts_dir.join(c)
                    };
                    if candidate.is_file() {
                        let name = candidate
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(c)
                            .to_string();
                        (Some(name), "manual")
                    } else {
                        let auto = discovered
                            .first()
                            .and_then(|p| p.file_name().and_then(|n| n.to_str()))
                            .map(|s| s.to_string());
                        (auto, "auto")
                    }
                }
                None => {
                    let auto = discovered
                        .first()
                        .and_then(|p| p.file_name().and_then(|n| n.to_str()))
                        .map(|s| s.to_string());
                    (auto, "auto")
                }
            };
            let list: Vec<serde_json::Value> = discovered
                .into_iter()
                .filter_map(|p| {
                    let name = p.file_name()?.to_str()?.to_string();
                    let size = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                    let active = effective_active.as_deref() == Some(name.as_str());
                    Some(json!({
                        "name": name,
                        "size": size,
                        "active": active,
                    }))
                })
                .collect();
            json_response(
                200,
                json!({
                    "configured": prefs.font_file,
                    "active": effective_active,
                    "mode": mode,
                    "fonts_dir": ctx.fonts_dir.to_string_lossy(),
                    "fonts": list,
                }),
            )
        }
        (Method::Post, "/api/fonts/upload") => {
            let content_type = req
                .headers()
                .iter()
                .find(|h| h.field.equiv("Content-Type"))
                .map(|h| h.value.as_str().to_string())
                .unwrap_or_default();
            let header_fname = req
                .headers()
                .iter()
                .find(|h| h.field.equiv("X-Filename"))
                .map(|h| url_decode(h.value.as_str()));

            match read_body_limited(&mut req, MAX_FONT_UPLOAD_BYTES) {
                Err(e) => err_response(400, e),
                Ok(body) => {
                    let parsed = if content_type.contains("multipart/form-data") {
                        extract_multipart_file(&content_type, &body)
                    } else {
                        header_fname.map(|n| (n, body))
                    };
                    match parsed {
                        None => err_response(400, "missing filename or multipart payload"),
                        Some((raw_name, bytes)) => match sanitize_font_filename(&raw_name) {
                            None => err_response(403, "invalid or unsupported font filename (.ttf/.otf/.ttc)"),
                            Some(name) => {
                                if !is_valid_font_header(&bytes) {
                                    err_response(400, "invalid TrueType/OpenType font file header")
                                } else if let Err(e) = fs::create_dir_all(&ctx.fonts_dir) {
                                    err_response(500, &format!("mkdir failed: {e}"))
                                } else {
                                    let dest = ctx.fonts_dir.join(&name);
                                    let tmp = ctx.fonts_dir.join(format!(".{name}.tmp"));
                                    if let Err(e) =
                                        fs::write(&tmp, &bytes).and_then(|_| fs::rename(&tmp, &dest))
                                    {
                                        let _ = fs::remove_file(&tmp);
                                        err_response(500, &format!("write failed: {e}"))
                                    } else {
                                        let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                                        prefs.font_file = Some(name.clone());
                                        let _ = save_prefs_atomic(&prefs, &ctx.user_prefs_path);
                                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                                        json_response(
                                            200,
                                            json!({
                                                "ok": true,
                                                "name": name,
                                                "size": bytes.len(),
                                            }),
                                        )
                                    }
                                }
                            }
                        },
                    }
                }
            }
        }
        (Method::Post, "/api/fonts/select") => {
            #[derive(Deserialize)]
            struct SelectFontReq {
                #[serde(default)]
                name: Option<String>,
            }
            match read_body_limited(&mut req, 16 * 1024) {
                Err(e) => err_response(400, e),
                Ok(body) => match serde_json::from_slice::<SelectFontReq>(&body) {
                    Err(e) => err_response(400, &format!("invalid font select json: {e}")),
                    Ok(sel) => {
                        let raw = sel.name.as_deref().map(str::trim).unwrap_or("");
                        let next_pref = if raw.is_empty() || raw.eq_ignore_ascii_case("auto") {
                            Ok(None)
                        } else if raw.eq_ignore_ascii_case("default") {
                            Ok(Some("default".to_string()))
                        } else {
                            match sanitize_font_filename(raw) {
                                None => Err((403, "invalid font filename")),
                                Some(safe) => {
                                    if ctx.fonts_dir.join(&safe).is_file() {
                                        Ok(Some(safe))
                                    } else {
                                        Err((404, "font file not found"))
                                    }
                                }
                            }
                        };
                        match next_pref {
                            Err((code, msg)) => err_response(code, msg),
                            Ok(val) => {
                                let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                                prefs.font_file = val;
                                if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                                    err_response(500, &e)
                                } else {
                                    ctx.reload_seq.fetch_add(1, Ordering::Release);
                                    json_response(
                                        200,
                                        json!({ "ok": true, "font_file": prefs.font_file }),
                                    )
                                }
                            }
                        }
                    }
                },
            }
        }
        (Method::Delete, p) if p.starts_with("/api/fonts/") => {
            let raw_name = url_decode(&p["/api/fonts/".len()..]);
            match sanitize_font_filename(&raw_name) {
                None => err_response(403, "invalid font filename"),
                Some(name) => {
                    let target = ctx.fonts_dir.join(&name);
                    if target.is_file() {
                        let _ = fs::remove_file(&target);
                    }
                    let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                    let active_matches = prefs
                        .font_file
                        .as_deref()
                        .and_then(|f| Path::new(f).file_name().and_then(|n| n.to_str()))
                        == Some(name.as_str());
                    if active_matches {
                        prefs.font_file = None;
                        let _ = save_prefs_atomic(&prefs, &ctx.user_prefs_path);
                    }
                    ctx.reload_seq.fetch_add(1, Ordering::Release);
                    json_response(200, json!({ "ok": true }))
                }
            }
        }
        (Method::Get, "/api/themes") => {
            let themes: Vec<serde_json::Value> =
                discover_themes_in_roots(&ctx.themes_root, &ctx.mods_roots)
                .into_iter()
                .map(|t| {
                    json!({
                        "id": t.scheme.id,
                        "name": t.scheme.name,
                        "variant": t.scheme.variant,
                    })
                })
                .collect();
            json_response(200, json!({ "themes": themes }))
        }
        (Method::Get, "/api/cores") => {
            let discovered_mods = discover_all_core_mods(&ctx.mods_roots);
            let fxp_store = fxp::InstalledFxpStore::load(&build_fxp_roots(ctx).installed_json_path);
            let core_mods: Vec<serde_json::Value> = discovered_mods
                .iter()
                .map(|m| {
                    json!({
                        "id": m.entry.id,
                        "mod_id": m.mod_id,
                        "name": m.entry.name,
                        "platforms": m.entry.platforms,
                        "runner": m.entry.runner,
                        "runner_label": m.entry.runner.label(),
                        "priority": m.entry.priority,
                        "wayland": m.entry.wayland,
                        "args": m.entry.args,
                        "env": m.entry.env,
                        "so_path": m.so_path.to_string_lossy(),
                        "guide": core_guide::lookup_core_guide_with_fxp(&m.entry.id, &fxp_store)
                            .or_else(|| core_guide::lookup_core_guide_with_fxp(&m.entry.core_so, &fxp_store)),
                    })
                })
                .collect();
            let mut core_dirs = ctx.mods_roots.clone();
            let user_cores_dir = modzip::default_user_cores_dir();
            if !core_dirs.contains(&user_cores_dir) {
                core_dirs.push(user_cores_dir.clone());
            }
            let emmc_cores = discover_emmc_cores(&core_dirs);
            let catalog = load_effective_catalog(ctx).unwrap_or_default();
            let prefs = UserPrefs::load(&ctx.user_prefs_path);
            let bios_dir = flux_core::resolve_bios_dir_from_games(&ctx.games_dir);
            let platform_defaults = core_guide::build_platform_core_overviews(
                &catalog,
                &prefs,
                &discovered_mods,
                &user_cores_dir,
                &bios_dir,
                &fxp_store,
            );
            json_response(
                200,
                json!({
                    "core_mods": core_mods,
                    "emmc_cores": emmc_cores,
                    "platform_defaults": platform_defaults,
                    "core_guides": core_guide::all_core_guides_with_fxp(&fxp_store),
                }),
            )
        }
        (Method::Post, "/api/cores/platform-default") => {
            #[derive(Deserialize)]
            struct PlatformCoreReq {
                platform_id: String,
                #[serde(default)]
                core_id: String,
            }
            match read_body_limited(&mut req, 16 * 1024) {
                Ok(body) => match serde_json::from_slice::<PlatformCoreReq>(&body) {
                    Ok(pc) => {
                        let pid = pc.platform_id.trim().to_ascii_lowercase();
                        if pid.is_empty() {
                            err_response(400, "platform_id is required")
                        } else {
                            let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                            let cid = pc.core_id.trim().to_string();
                            let configured = if cid.is_empty() || cid == "default" {
                                prefs.platform_cores.remove(&pid);
                                "default".to_string()
                            } else {
                                prefs.platform_cores.insert(pid.clone(), cid.clone());
                                cid
                            };
                            if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                                err_response(500, &format!("failed to save prefs: {e}"))
                            } else {
                                ctx.reload_seq.fetch_add(1, Ordering::Release);
                                json_response(
                                    200,
                                    json!({
                                        "ok": true,
                                        "platform_id": pid,
                                        "configured_core": configured,
                                    }),
                                )
                            }
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid json: {e}")),
                },
                Err(e) => err_response(400, e),
            }
        }
        (Method::Get, "/api/platforms") => {
            let base = PlatformCatalog::load_file(&ctx.base_platforms_path).unwrap_or_default();
            let custom_path = ctx.platforms_overlay_dir.join("custom.toml");
            let custom = PlatformCatalog::load_file(&custom_path).unwrap_or_default();
            let eff = load_effective_catalog(ctx).unwrap_or_else(|_| base.clone());
            let prefs = UserPrefs::load(&ctx.user_prefs_path);
            let list: Vec<serde_json::Value> = eff
                .platforms
                .into_iter()
                .map(|p| {
                    let source = if custom.by_id(&p.id).is_some() {
                        "overlay"
                    } else if base.by_id(&p.id).is_some() {
                        "builtin"
                    } else {
                        "overlay"
                    };
                    let default_theme = flux_mod::normalize_hex_color(&p.theme_color)
                        .unwrap_or_else(|| p.theme_color.clone());
                    let default_led = flux_mod::normalize_platform_led_color(&p.led_color).to_string();
                    let eff_theme = prefs.effective_platform_theme_color(&p.id, &default_theme);
                    let eff_led = prefs.effective_platform_led_color(&p.id, &default_led);
                    let color_overridden = !eff_theme.eq_ignore_ascii_case(&default_theme)
                        || !eff_led.eq_ignore_ascii_case(&default_led);
                    let mut val = serde_json::to_value(&p).unwrap_or_default();
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("source".into(), json!(source));
                        obj.insert("default_theme_color".into(), json!(default_theme));
                        obj.insert("default_led_color".into(), json!(default_led));
                        obj.insert("theme_color".into(), json!(eff_theme));
                        obj.insert("led_color".into(), json!(eff_led));
                        obj.insert("color_overridden".into(), json!(color_overridden));
                    }
                    val
                })
                .collect();
            json_response(200, json!({ "platforms": list }))
        }
        (Method::Post, "/api/appearance/platform-colors") => match read_body_limited(&mut req, 128 * 1024) {
            Ok(body) => {
                #[derive(Deserialize, Default)]
                struct PlatformColorsPatch {
                    #[serde(default)]
                    platform_theme_colors: Option<BTreeMap<String, String>>,
                    #[serde(default)]
                    platform_led_colors: Option<BTreeMap<String, String>>,
                    #[serde(default)]
                    reset_all: Option<bool>,
                }
                match serde_json::from_slice::<PlatformColorsPatch>(&body) {
                    Ok(patch) => {
                        let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                        let eff = load_effective_catalog(ctx).unwrap_or_default();
                        if patch.reset_all == Some(true) {
                            prefs.platform_theme_colors.clear();
                            prefs.platform_led_colors.clear();
                        } else {
                            if let Some(map) = patch.platform_theme_colors {
                                let mut clean = BTreeMap::new();
                                for (pid, raw) in map {
                                    let pid_trim = pid.trim();
                                    if pid_trim.is_empty() {
                                        continue;
                                    }
                                    if let Some(hex) = flux_mod::normalize_hex_color(&raw) {
                                        let def = eff
                                            .by_id(pid_trim)
                                            .and_then(|p| flux_mod::normalize_hex_color(&p.theme_color));
                                        if def.as_deref().map(|d| !d.eq_ignore_ascii_case(&hex)).unwrap_or(true) {
                                            clean.insert(pid_trim.to_string(), hex);
                                        }
                                    }
                                }
                                prefs.platform_theme_colors = clean;
                            }
                            if let Some(map) = patch.platform_led_colors {
                                let mut clean = BTreeMap::new();
                                for (pid, raw) in map {
                                    let pid_trim = pid.trim();
                                    if pid_trim.is_empty() {
                                        continue;
                                    }
                                    let led = flux_mod::normalize_platform_led_color(&raw);
                                    let def = eff
                                        .by_id(pid_trim)
                                        .map(|p| flux_mod::normalize_platform_led_color(&p.led_color));
                                    if def.map(|d| d != led).unwrap_or(true) {
                                        clean.insert(pid_trim.to_string(), led.to_string());
                                    }
                                }
                                prefs.platform_led_colors = clean;
                            }
                        }
                        if let Err(e) = prefs.save(&ctx.user_prefs_path) {
                            err_response(500, &e)
                        } else {
                            ctx.reload_seq.fetch_add(1, Ordering::Release);
                            json_response(
                                200,
                                json!({
                                    "ok": true,
                                    "platform_theme_colors": prefs.platform_theme_colors,
                                    "platform_led_colors": prefs.platform_led_colors,
                                }),
                            )
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid platform-colors json: {e}")),
                }
            }
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/platforms") => match read_body_limited(&mut req, 512 * 1024) {
            Ok(body) => match serde_json::from_slice::<PlatformDef>(&body) {
                Ok(plat) => {
                    if plat.id.trim().is_empty() || plat.name.trim().is_empty() {
                        err_response(400, "platform id and name are required")
                    } else {
                        let custom_path = ctx.platforms_overlay_dir.join("custom.toml");
                        let mut custom = PlatformCatalog::load_file(&custom_path).unwrap_or_default();
                        let pid = plat.id.clone();
                        custom.merge_overlay(PlatformCatalog {
                            platforms: vec![plat],
                        });
                        if let Err(e) = fs::create_dir_all(&ctx.platforms_overlay_dir) {
                            err_response(500, &format!("mkdir failed: {e}"))
                        } else {
                            match toml::to_string_pretty(&custom) {
                                Ok(raw) => {
                                    if let Err(e) = fs::write(&custom_path, raw) {
                                        err_response(500, &format!("write failed: {e}"))
                                    } else {
                                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                                        json_response(200, json!({ "ok": true, "id": pid }))
                                    }
                                }
                                Err(e) => err_response(500, &format!("toml error: {e}")),
                            }
                        }
                    }
                }
                Err(e) => err_response(400, &format!("invalid platform json: {e}")),
            },
            Err(e) => err_response(400, e),
        },
        (Method::Delete, p) if p.starts_with("/api/platforms/") => {
            let id = url_decode(&p["/api/platforms/".len()..]);
            let custom_path = ctx.platforms_overlay_dir.join("custom.toml");
            let mut custom = PlatformCatalog::load_file(&custom_path).unwrap_or_default();
            let before = custom.platforms.len();
            custom.platforms.retain(|item| item.id != id);
            if custom.platforms.len() != before {
                if custom.platforms.is_empty() {
                    let _ = fs::remove_file(&custom_path);
                } else if let Ok(raw) = toml::to_string_pretty(&custom) {
                    let _ = fs::write(&custom_path, raw);
                }
                ctx.reload_seq.fetch_add(1, Ordering::Release);
            }
            json_response(200, json!({ "ok": true }))
        }
        (Method::Get, "/api/library") => {
            let plat_filter = query_param(&raw_url, "platform").unwrap_or_default();
            let kw_filter = query_param(&raw_url, "q").unwrap_or_default();
            let catalog = load_effective_catalog(ctx).unwrap_or_default();
            let stats = PlayStatsStore::load(&ctx.play_stats_path);
            let prefs = UserPrefs::load(&ctx.user_prefs_path);
            let all_core_mods = discover_all_core_mods(&ctx.mods_roots);
            let mut platforms_json = Vec::new();
            for plat in &catalog.platforms {
                if !plat_filter.is_empty() && plat.id != plat_filter {
                    continue;
                }
                let available_cores: Vec<serde_json::Value> = all_core_mods
                    .iter()
                    .filter(|m| {
                        m.entry
                            .platforms
                            .iter()
                            .any(|p| p.eq_ignore_ascii_case(&plat.id))
                    })
                    .map(|m| {
                        json!({
                            "id": m.entry.id,
                            "name": m.entry.name,
                            "runner": m.entry.runner,
                            "runner_label": m.entry.runner.label(),
                            "priority": m.entry.priority,
                        })
                    })
                    .collect();
                let games = scan_platform(plat, &ctx.games_dir);
                let mut games_json = Vec::new();
                for g in games {
                    let fname = g
                        .rom_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string();
                    if !kw_filter.trim().is_empty()
                        && !matches_query(&kw_filter, &g.title, &fname, &plat.id, &plat.name)
                    {
                        continue;
                    }
                    let rom_str = g.rom_path.to_string_lossy().into_owned();
                    let meta = stats.get(&rom_str);
                    let core_override = prefs
                        .game_cores
                        .get(&rom_str)
                        .cloned()
                        .unwrap_or_default();
                    let perf_override = prefs
                        .game_perf_override(&rom_str)
                        .map(|p| p.as_str().to_string());
                    let effective_perf = prefs
                        .effective_perf_profile_for_game(
                            &plat.id,
                            Some(&rom_str),
                            plat.perf_profile
                                .as_deref()
                                .and_then(PerfProfile::from_str_opt),
                        )
                        .as_str()
                        .to_string();
                    let stem = g
                        .rom_path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_string();
                    games_json.push(json!({
                        "title": g.title,
                        "rom_path": rom_str,
                        "filename": fname,
                        "stem": stem,
                        "has_cover": g.cover_path.as_ref().is_some_and(|p| p.is_file()),
                        "favorite": meta.is_some_and(|m| m.favorite),
                        "play_seconds": meta.map_or(0, |m| m.play_seconds),
                        "last_played_unix": meta.map_or(0, |m| m.last_played_unix),
                        "disc_count": g.disc_paths.len(),
                        "core_override": core_override,
                        "perf_override": perf_override,
                        "effective_perf": effective_perf,
                    }));
                }
                platforms_json.push(json!({
                    "platform_id": plat.id,
                    "platform_name": plat.name,
                    "rom_dir": plat.rom_dir,
                    "extensions": plat.extensions,
                    "default_core": plat.core.trim_end_matches("_libretro.so"),
                    "available_cores": available_cores,
                    "games": games_json,
                }));
            }
            json_response(200, json!({ "platforms": platforms_json }))
        }
        (Method::Post, "/api/library/game-core") => {
            #[derive(Deserialize)]
            struct GameCoreReq {
                rom_path: String,
                #[serde(default)]
                core_id: String,
            }
            match read_body_limited(&mut req, 64 * 1024) {
                Ok(body) => match serde_json::from_slice::<GameCoreReq>(&body) {
                    Ok(gc) => {
                        let rom_key = gc.rom_path.trim().to_string();
                        if rom_key.is_empty() {
                            err_response(400, "rom_path is required")
                        } else {
                            let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                            let cid = gc.core_id.trim().to_string();
                            let effective = if cid.is_empty() || cid == "follow" {
                                prefs.game_cores.remove(&rom_key);
                                String::new()
                            } else {
                                prefs.game_cores.insert(rom_key.clone(), cid.clone());
                                cid
                            };
                            if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                                err_response(500, &format!("failed to save prefs: {e}"))
                            } else {
                                ctx.reload_seq.fetch_add(1, Ordering::Release);
                                json_response(
                                    200,
                                    json!({
                                        "ok": true,
                                        "rom_path": rom_key,
                                        "core_override": effective,
                                    }),
                                )
                            }
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid json: {e}")),
                },
                Err(e) => err_response(400, e),
            }
        }
        (Method::Post, "/api/library/game-perf") => {
            #[derive(Deserialize)]
            struct GamePerfReq {
                rom_path: String,
                #[serde(default)]
                perf_profile: Option<String>,
            }
            match read_body_limited(&mut req, 64 * 1024) {
                Ok(body) => match serde_json::from_slice::<GamePerfReq>(&body) {
                    Ok(gp) => {
                        let rom_key = gp.rom_path.trim().to_string();
                        if rom_key.is_empty() {
                            err_response(400, "rom_path is required")
                        } else {
                            let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                            let raw = gp
                                .perf_profile
                                .as_deref()
                                .unwrap_or("")
                                .trim()
                                .to_ascii_lowercase();
                            let effective: Option<&str> =
                                if raw.is_empty() || raw == "follow" || raw == "auto" {
                                    prefs.game_perf.remove(&rom_key);
                                    None
                                } else if let Some(prof) = PerfProfile::from_str_opt(&raw) {
                                    prefs.game_perf.insert(rom_key.clone(), prof);
                                    Some(prof.as_str())
                                } else {
                                    let _ = req.respond(err_response(400, "invalid perf_profile"));
                                    return;
                                };
                            if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                                err_response(500, &format!("failed to save prefs: {e}"))
                            } else {
                                ctx.reload_seq.fetch_add(1, Ordering::Release);
                                json_response(
                                    200,
                                    json!({
                                        "ok": true,
                                        "rom_path": rom_key,
                                        "perf_override": effective,
                                    }),
                                )
                            }
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid json: {e}")),
                },
                Err(e) => err_response(400, e),
            }
        }
        (Method::Post, "/api/library/favorite") => {
            #[derive(Deserialize)]
            struct FavReq {
                rom_path: String,
                #[serde(default)]
                platform_id: String,
                #[serde(default)]
                title: String,
            }
            match read_body_limited(&mut req, 64 * 1024) {
                Ok(body) => match serde_json::from_slice::<FavReq>(&body) {
                    Ok(f) => {
                        let mut stats = PlayStatsStore::load(&ctx.play_stats_path);
                        let fav = stats.toggle_favorite(&f.platform_id, &f.rom_path, &f.title);
                        if let Err(e) = stats.save(&ctx.play_stats_path) {
                            err_response(500, &format!("failed to save play_stats: {e}"))
                        } else {
                            ctx.reload_seq.fetch_add(1, Ordering::Release);
                            json_response(200, json!({ "favorite": fav }))
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid json: {e}")),
                },
                Err(e) => err_response(400, e),
            }
        }
        (Method::Post, "/api/roms/rename") => {
            #[derive(Deserialize)]
            struct RenameRomReq {
                platform_id: String,
                #[serde(default)]
                rom_path: Option<String>,
                #[serde(default)]
                filename: Option<String>,
                new_stem: String,
            }
            match read_body_limited(&mut req, 64 * 1024) {
                Ok(body) => match serde_json::from_slice::<RenameRomReq>(&body) {
                    Ok(ren) => {
                        let catalog = load_effective_catalog(ctx).unwrap_or_default();
                        let Some(plat) = find_platform(&catalog, &ren.platform_id).cloned() else {
                            let _ = req.respond(err_response(400, "unknown platform_id"));
                            return;
                        };
                        let Some(raw_new_stem) = sanitize_plain_filename(&ren.new_stem) else {
                            let _ = req.respond(err_response(400, "invalid new_stem"));
                            return;
                        };
                        let plat_dir = find_platform_dir(&ctx.games_dir, &plat.rom_dir)
                            .unwrap_or_else(|| ctx.games_dir.join(&plat.rom_dir));
                        let Ok(canon_plat) = fs::canonicalize(&plat_dir) else {
                            let _ = req.respond(err_response(404, "platform directory not found"));
                            return;
                        };

                        let old_rom_path = if let Some(rp) = ren.rom_path.as_deref().filter(|s| !s.is_empty()) {
                            let candidate = PathBuf::from(rp);
                            let Ok(canon_old) = fs::canonicalize(&candidate) else {
                                let _ = req.respond(err_response(404, "rom not found"));
                                return;
                            };
                            if !canon_old.starts_with(&canon_plat) {
                                let _ = req.respond(err_response(403, "rom outside platform directory"));
                                return;
                            }
                            candidate
                        } else if let Some(fname) = ren.filename.as_deref().and_then(sanitize_plain_filename) {
                            let candidate = plat_dir.join(fname);
                            if !candidate.is_file() {
                                let _ = req.respond(err_response(404, "rom not found"));
                                return;
                            }
                            candidate
                        } else {
                            let _ = req.respond(err_response(400, "rom_path or filename is required"));
                            return;
                        };

                        let old_stem = old_rom_path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("")
                            .to_string();
                        if old_stem.is_empty() {
                            let _ = req.respond(err_response(400, "invalid source rom stem"));
                            return;
                        }
                        let ext = old_rom_path
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("");
                        let new_stem = if !ext.is_empty()
                            && raw_new_stem
                                .to_ascii_lowercase()
                                .ends_with(&format!(".{}", ext.to_ascii_lowercase()))
                        {
                            raw_new_stem[..raw_new_stem.len() - ext.len() - 1].trim().to_string()
                        } else {
                            raw_new_stem
                        };
                        let Some(new_stem) = sanitize_plain_filename(&new_stem) else {
                            let _ = req.respond(err_response(400, "invalid new_stem"));
                            return;
                        };

                        let new_filename = if ext.is_empty() {
                            new_stem.clone()
                        } else {
                            format!("{new_stem}.{ext}")
                        };
                        let parent_dir = old_rom_path.parent().unwrap_or(&plat_dir);
                        let new_rom_path = parent_dir.join(&new_filename);

                        if new_rom_path == old_rom_path {
                            json_response(
                                200,
                                json!({
                                    "ok": true,
                                    "unchanged": true,
                                    "new_filename": new_filename,
                                    "new_stem": new_stem,
                                }),
                            )
                        } else if new_rom_path.exists() {
                            err_response(409, "target filename already exists")
                        } else if let Err(e) = fs::rename(&old_rom_path, &new_rom_path) {
                            err_response(500, &format!("rename rom failed: {e}"))
                        } else {
                            let sync = sync_associated_files_on_rename(
                                ctx,
                                &plat,
                                &plat_dir,
                                &old_rom_path,
                                &new_rom_path,
                                &old_stem,
                                &new_stem,
                            );
                            ctx.reload_seq.fetch_add(1, Ordering::Release);
                            json_response(
                                200,
                                json!({
                                    "ok": true,
                                    "old_stem": old_stem,
                                    "new_stem": new_stem,
                                    "new_filename": new_filename,
                                    "new_rom_path": new_rom_path.to_string_lossy(),
                                    "sync": sync,
                                }),
                            )
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid rename json: {e}")),
                },
                Err(e) => err_response(400, e),
            }
        }
        (Method::Post, "/api/roms/upload") => {
            let plat_id = header_val(&req, "X-Platform-Id").unwrap_or_default();
            let raw_name = header_val(&req, "X-Filename").unwrap_or_default();
            let catalog = load_effective_catalog(ctx).unwrap_or_default();
            let Some(plat) = find_platform(&catalog, &plat_id).cloned() else {
                let _ = req.respond(err_response(400, "unknown platform_id"));
                return;
            };
            let Some(filename) = sanitize_plain_filename(&raw_name) else {
                let _ = req.respond(err_response(400, "invalid filename"));
                return;
            };
            let ext = Path::new(&filename)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();
            let allowed_ext = plat
                .extensions
                .iter()
                .any(|e| e.trim_start_matches('.').eq_ignore_ascii_case(&ext));
            if !allowed_ext {
                let _ = req.respond(err_response(400, "unsupported rom extension for platform"));
                return;
            }
            let target_dir = ctx.games_dir.join(&plat.rom_dir);
            if let Err(e) = fs::create_dir_all(&target_dir) {
                let _ = req.respond(err_response(500, &format!("mkdir failed: {e}")));
                return;
            }
            let target_path = target_dir.join(&filename);
            let tmp_path = target_dir.join(format!(".{filename}.uploading"));
            let _ = trigger_hook_for_enabled_mods(
                &ctx.mods_roots,
                &mod_permissions_path(ctx),
                "before_upload",
                json!({ "platform_id": plat.id, "filename": filename }),
                &build_lua_paths(ctx),
            );
            let written_res = (|| -> Result<u64, String> {
                let file = fs::File::create(&tmp_path).map_err(|e| format!("create tmp failed: {e}"))?;
                let mut writer = std::io::BufWriter::with_capacity(64 * 1024, file);
                let mut limited = req.as_reader().take(MAX_ROM_UPLOAD_BYTES + 1);
                let written = std::io::copy(&mut limited, &mut writer)
                    .map_err(|e| format!("stream copy failed: {e}"))?;
                use std::io::Write;
                writer.flush().map_err(|e| format!("flush failed: {e}"))?;
                if written > MAX_ROM_UPLOAD_BYTES {
                    return Err("rom exceeds 2GB limit".to_string());
                }
                Ok(written)
            })();
            match written_res {
                Ok(written) => {
                    if let Err(e) = fs::rename(&tmp_path, &target_path) {
                        let _ = fs::remove_file(&tmp_path);
                        err_response(500, &format!("rename failed: {e}"))
                    } else {
                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                        let _ = trigger_hook_for_enabled_mods(
                            &ctx.mods_roots,
                            &mod_permissions_path(ctx),
                            "after_upload",
                            json!({ "platform_id": plat.id, "filename": filename, "size": written }),
                            &build_lua_paths(ctx),
                        );
                        json_response(
                            200,
                            json!({
                                "ok": true,
                                "platform_id": plat.id,
                                "filename": filename,
                                "size": written,
                            }),
                        )
                    }
                }
                Err(e) => {
                    let _ = fs::remove_file(&tmp_path);
                    err_response(400, &e)
                }
            }
        }
        (Method::Delete, "/api/roms") => {
            #[derive(Deserialize)]
            struct DeleteRomReq {
                platform_id: String,
                filename: String,
            }
            match read_body_limited(&mut req, 64 * 1024) {
                Ok(body) => match serde_json::from_slice::<DeleteRomReq>(&body) {
                    Ok(del) => {
                        let catalog = load_effective_catalog(ctx).unwrap_or_default();
                        let Some(plat) = find_platform(&catalog, &del.platform_id) else {
                            let _ = req.respond(err_response(400, "unknown platform_id"));
                            return;
                        };
                        let Some(filename) = sanitize_plain_filename(&del.filename) else {
                            let _ = req.respond(err_response(400, "invalid filename"));
                            return;
                        };
                        let target_dir = ctx.games_dir.join(&plat.rom_dir);
                        let target_path = target_dir.join(&filename);
                        if !target_path.is_file() {
                            err_response(404, "rom not found")
                        } else if let Err(e) = fs::remove_file(&target_path) {
                            err_response(500, &format!("delete failed: {e}"))
                        } else {
                            ctx.reload_seq.fetch_add(1, Ordering::Release);
                            json_response(200, json!({ "ok": true }))
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid json: {e}")),
                },
                Err(e) => err_response(400, e),
            }
        }
        (Method::Post, "/api/pegasus/preview") => match read_body_limited(&mut req, 64 * 1024) {
            Ok(bytes) => {
                #[derive(Deserialize)]
                struct PegasusPreviewReq {
                    platform_id: String,
                    source_dir: String,
                }
                match serde_json::from_slice::<PegasusPreviewReq>(&bytes) {
                    Ok(body) => {
                        let plat_id = body.platform_id.trim();
                        let src_str = body.source_dir.trim();
                        if plat_id.is_empty() || src_str.is_empty() {
                            err_response(400, "platform_id and source_dir are required")
                        } else {
                            let catalog = load_effective_catalog(ctx).unwrap_or_default();
                            let Some(plat) = find_platform(&catalog, plat_id).cloned() else {
                                let _ = req.respond(err_response(404, "unknown platform_id"));
                                return;
                            };
                            let src_path = PathBuf::from(src_str);
                            if !src_path.is_dir() {
                                err_response(400, "source_dir does not exist or is not a directory")
                            } else {
                                match plan_pegasus_import(
                                    &src_path,
                                    &plat.id,
                                    &plat.rom_dir,
                                    &ctx.games_dir,
                                ) {
                                    Ok(plan) => {
                                        let covers_found = plan
                                            .items
                                            .iter()
                                            .filter(|i| i.src_cover.is_some())
                                            .count();
                                        let items: Vec<serde_json::Value> = plan
                                            .items
                                            .iter()
                                            .map(|i| {
                                                json!({
                                                    "title": i.title,
                                                    "rom_stem": i.rom_stem,
                                                    "src_rom": i.src_rom,
                                                    "dst_rom": i.dst_rom,
                                                    "has_cover": i.src_cover.is_some(),
                                                    "dst_cover": i.dst_cover,
                                                    "developer": i.developer,
                                                    "genre": i.genre,
                                                    "release": i.release,
                                                })
                                            })
                                            .collect();
                                        json_response(
                                            200,
                                            json!({
                                                "ok": true,
                                                "platform_id": plan.platform_id,
                                                "rom_dir_name": plan.rom_dir_name,
                                                "collection_name": plan.collection_name,
                                                "metadata_file": plan.metadata_file,
                                                "total_items": items.len(),
                                                "covers_found": covers_found,
                                                "missing_roms": plan.missing_roms,
                                                "items": items,
                                            }),
                                        )
                                    }
                                    Err(e) => err_response(400, &e),
                                }
                            }
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid json: {e}")),
                }
            }
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/pegasus/import") => match read_body_limited(&mut req, 64 * 1024) {
            Ok(bytes) => {
                #[derive(Deserialize)]
                struct PegasusImportReq {
                    platform_id: String,
                    source_dir: String,
                    #[serde(default)]
                    overwrite: bool,
                }
                match serde_json::from_slice::<PegasusImportReq>(&bytes) {
                    Ok(body) => {
                        let plat_id = body.platform_id.trim();
                        let src_str = body.source_dir.trim();
                        if plat_id.is_empty() || src_str.is_empty() {
                            err_response(400, "platform_id and source_dir are required")
                        } else {
                            let catalog = load_effective_catalog(ctx).unwrap_or_default();
                            let Some(plat) = find_platform(&catalog, plat_id).cloned() else {
                                let _ = req.respond(err_response(404, "unknown platform_id"));
                                return;
                            };
                            let src_path = PathBuf::from(src_str);
                            if !src_path.is_dir() {
                                err_response(400, "source_dir does not exist or is not a directory")
                            } else {
                                match plan_pegasus_import(
                                    &src_path,
                                    &plat.id,
                                    &plat.rom_dir,
                                    &ctx.games_dir,
                                ) {
                                    Ok(plan) => {
                                        let missing_roms = plan.missing_roms.clone();
                                        match execute_pegasus_import(
                                            &plan,
                                            &ctx.games_dir,
                                            body.overwrite,
                                        ) {
                                            Ok(rep) => {
                                                ctx.reload_seq.fetch_add(1, Ordering::Release);
                                                json_response(
                                                    200,
                                                    json!({
                                                        "ok": true,
                                                        "platform_id": rep.platform_id,
                                                        "roms_copied": rep.roms_copied,
                                                        "roms_skipped": rep.roms_skipped,
                                                        "covers_copied": rep.covers_copied,
                                                        "covers_skipped": rep.covers_skipped,
                                                        "metadata_entries_written": rep.metadata_entries_written,
                                                        "metadata_sidecar_path": rep.metadata_sidecar_path,
                                                        "missing_roms": missing_roms,
                                                    }),
                                                )
                                            }
                                            Err(e) => err_response(500, &e),
                                        }
                                    }
                                    Err(e) => err_response(400, &e),
                                }
                            }
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid json: {e}")),
                }
            }
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/esde/preview") => match read_body_limited(&mut req, 64 * 1024) {
            Ok(bytes) => {
                #[derive(Deserialize)]
                struct EsdePreviewReq {
                    platform_id: String,
                    source_dir: String,
                    #[serde(default)]
                    roms_dir: Option<String>,
                    #[serde(default)]
                    media_dir: Option<String>,
                    #[serde(default = "default_esde_true")]
                    include_videos: bool,
                    #[serde(default = "default_esde_true")]
                    include_screenshots: bool,
                }
                fn default_esde_true() -> bool {
                    true
                }
                match serde_json::from_slice::<EsdePreviewReq>(&bytes) {
                    Ok(body) => {
                        let plat_id = body.platform_id.trim();
                        let src_str = body.source_dir.trim();
                        if plat_id.is_empty() || src_str.is_empty() {
                            err_response(400, "platform_id and source_dir are required")
                        } else {
                            let catalog = load_effective_catalog(ctx).unwrap_or_default();
                            let Some(plat) = find_platform(&catalog, plat_id).cloned() else {
                                let _ = req.respond(err_response(404, "unknown platform_id"));
                                return;
                            };
                            let src_path = PathBuf::from(src_str);
                            if !src_path.is_dir() {
                                err_response(400, "source_dir does not exist or is not a directory")
                            } else {
                                let opts = crate::esde::EsdeImportOptions {
                                    overwrite: false,
                                    include_videos: body.include_videos,
                                    include_screenshots: body.include_screenshots,
                                    roms_dir: body.roms_dir,
                                    media_dir: body.media_dir,
                                };
                                match crate::esde::plan_esde_import(
                                    &src_path,
                                    &plat.id,
                                    &plat.rom_dir,
                                    &ctx.games_dir,
                                    &opts,
                                ) {
                                    Ok(plan) => {
                                        let covers_found = plan
                                            .items
                                            .iter()
                                            .filter(|i| i.src_cover.is_some())
                                            .count();
                                        let screenshots_found = plan
                                            .items
                                            .iter()
                                            .filter(|i| i.src_screenshot.is_some())
                                            .count();
                                        let videos_found = plan
                                            .items
                                            .iter()
                                            .filter(|i| i.src_video.is_some())
                                            .count();
                                        let items: Vec<serde_json::Value> = plan
                                            .items
                                            .iter()
                                            .map(|i| {
                                                json!({
                                                    "title": i.title,
                                                    "rom_stem": i.rom_stem,
                                                    "src_rom": i.src_rom,
                                                    "dst_rom": i.dst_rom,
                                                    "rom_exists": i.rom_exists,
                                                    "has_cover": i.src_cover.is_some(),
                                                    "cover_source": i.cover_source,
                                                    "dst_cover": i.dst_cover,
                                                    "has_screenshot": i.src_screenshot.is_some(),
                                                    "dst_screenshot": i.dst_screenshot,
                                                    "has_video": i.src_video.is_some(),
                                                    "dst_video": i.dst_video,
                                                    "developer": i.developer,
                                                    "genre": i.genre,
                                                    "release": i.release,
                                                })
                                            })
                                            .collect();
                                        json_response(
                                            200,
                                            json!({
                                                "ok": true,
                                                "platform_id": plan.platform_id,
                                                "rom_dir_name": plan.rom_dir_name,
                                                "system_name": plan.system_name,
                                                "gamelist_file": plan.gamelist_file,
                                                "roms_base_dir": plan.roms_base_dir,
                                                "media_roots": plan.media_roots,
                                                "total_items": items.len(),
                                                "covers_found": covers_found,
                                                "screenshots_found": screenshots_found,
                                                "videos_found": videos_found,
                                                "hidden_skipped": plan.hidden_skipped,
                                                "unsafe_paths_skipped": plan.unsafe_paths_skipped,
                                                "missing_roms": plan.missing_roms,
                                                "items": items,
                                            }),
                                        )
                                    }
                                    Err(e) => err_response(400, &e),
                                }
                            }
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid json: {e}")),
                }
            }
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/esde/import") => match read_body_limited(&mut req, 64 * 1024) {
            Ok(bytes) => {
                #[derive(Deserialize)]
                struct EsdeImportReq {
                    platform_id: String,
                    source_dir: String,
                    #[serde(default)]
                    roms_dir: Option<String>,
                    #[serde(default)]
                    media_dir: Option<String>,
                    #[serde(default)]
                    overwrite: bool,
                    #[serde(default = "default_esde_true")]
                    include_videos: bool,
                    #[serde(default = "default_esde_true")]
                    include_screenshots: bool,
                }
                fn default_esde_true() -> bool {
                    true
                }
                match serde_json::from_slice::<EsdeImportReq>(&bytes) {
                    Ok(body) => {
                        let plat_id = body.platform_id.trim();
                        let src_str = body.source_dir.trim();
                        if plat_id.is_empty() || src_str.is_empty() {
                            err_response(400, "platform_id and source_dir are required")
                        } else {
                            let catalog = load_effective_catalog(ctx).unwrap_or_default();
                            let Some(plat) = find_platform(&catalog, plat_id).cloned() else {
                                let _ = req.respond(err_response(404, "unknown platform_id"));
                                return;
                            };
                            let src_path = PathBuf::from(src_str);
                            if !src_path.is_dir() {
                                err_response(400, "source_dir does not exist or is not a directory")
                            } else {
                                let opts = crate::esde::EsdeImportOptions {
                                    overwrite: body.overwrite,
                                    include_videos: body.include_videos,
                                    include_screenshots: body.include_screenshots,
                                    roms_dir: body.roms_dir,
                                    media_dir: body.media_dir,
                                };
                                match crate::esde::plan_esde_import(
                                    &src_path,
                                    &plat.id,
                                    &plat.rom_dir,
                                    &ctx.games_dir,
                                    &opts,
                                ) {
                                    Ok(plan) => match crate::esde::execute_esde_import(
                                        &plan,
                                        &ctx.games_dir,
                                        body.overwrite,
                                    ) {
                                        Ok(rep) => {
                                            ctx.reload_seq.fetch_add(1, Ordering::Release);
                                            json_response(
                                                200,
                                                json!({
                                                    "ok": true,
                                                    "platform_id": rep.platform_id,
                                                    "roms_copied": rep.roms_copied,
                                                    "roms_skipped": rep.roms_skipped,
                                                    "covers_copied": rep.covers_copied,
                                                    "covers_skipped": rep.covers_skipped,
                                                    "screenshots_copied": rep.screenshots_copied,
                                                    "screenshots_skipped": rep.screenshots_skipped,
                                                    "videos_copied": rep.videos_copied,
                                                    "videos_skipped": rep.videos_skipped,
                                                    "info_written": rep.info_written,
                                                    "metadata_entries_written": rep.metadata_entries_written,
                                                    "metadata_sidecar_path": rep.metadata_sidecar_path,
                                                    "missing_roms": rep.missing_roms,
                                                    "errors": rep.errors,
                                                }),
                                            )
                                        }
                                        Err(e) => err_response(500, &e),
                                    },
                                    Err(e) => err_response(400, &e),
                                }
                            }
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid json: {e}")),
                }
            }
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/covers/upload") => {
            let plat_id = header_val(&req, "X-Platform-Id").unwrap_or_default();
            let raw_stem = header_val(&req, "X-Rom-Stem").unwrap_or_default();
            let raw_name = header_val(&req, "X-Filename").unwrap_or_default();
            let catalog = load_effective_catalog(ctx).unwrap_or_default();
            let Some(plat) = find_platform(&catalog, &plat_id).cloned() else {
                let _ = req.respond(err_response(400, "unknown platform_id"));
                return;
            };
            let Some(rom_stem) = sanitize_plain_filename(&raw_stem) else {
                let _ = req.respond(err_response(400, "invalid rom_stem"));
                return;
            };
            let Some(filename) = sanitize_filename(&raw_name) else {
                let _ = req.respond(err_response(400, "invalid cover filename (png/jpg/jpeg only)"));
                return;
            };
            let ext = Path::new(&filename)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_else(|| "png".to_string());
            match read_body_limited(&mut req, MAX_UPLOAD_BYTES) {
                Ok(bytes) => {
                    if decode_image_rgb_argb(&bytes).is_none() {
                        err_response(400, "invalid or corrupt PNG/JPEG image")
                    } else {
                        let imgs_dir = ctx.games_dir.join(&plat.rom_dir).join("Imgs");
                        if let Err(e) = fs::create_dir_all(&imgs_dir) {
                            err_response(500, &format!("mkdir failed: {e}"))
                        } else {
                            for old_ext in ["png", "jpg", "jpeg", "PNG", "JPG", "JPEG"] {
                                let old_p = imgs_dir.join(format!("{rom_stem}.{old_ext}"));
                                if old_p.is_file() {
                                    let _ = fs::remove_file(&old_p);
                                }
                            }
                            let cover_name = format!("{rom_stem}.{ext}");
                            let target = imgs_dir.join(&cover_name);
                            let tmp = imgs_dir.join(format!(".{cover_name}.tmp"));
                            if let Err(e) = fs::write(&tmp, &bytes).and_then(|_| fs::rename(&tmp, &target)) {
                                let _ = fs::remove_file(&tmp);
                                err_response(500, &format!("write failed: {e}"))
                            } else {
                                ctx.reload_seq.fetch_add(1, Ordering::Release);
                                json_response(200, json!({ "ok": true, "cover_file": cover_name }))
                            }
                        }
                    }
                }
                Err(e) => err_response(400, e),
            }
        }
        (Method::Get, "/api/cloud/config") => {
            let cfg = RealCloudSyncConfig::load(&ctx.cloud_config_path);
            let view = CloudSyncConfigView::from(&cfg);
            json_response(200, serde_json::to_value(view).unwrap_or_else(|_| json!({})))
        }
        (Method::Post, "/api/cloud/config") => match read_body_limited(&mut req, 128 * 1024) {
            Ok(body) => match serde_json::from_slice::<CloudSyncConfigUpdate>(&body) {
                Ok(upd) => {
                    let mut cfg = RealCloudSyncConfig::load(&ctx.cloud_config_path);
                    cfg.apply_update(upd);
                    if let Err(e) = cfg.save(&ctx.cloud_config_path) {
                        err_response(500, &e)
                    } else {
                        let view = CloudSyncConfigView::from(&cfg);
                        json_response(200, json!({ "ok": true, "config": view }))
                    }
                }
                Err(e) => err_response(400, &format!("invalid cloud config json: {e}")),
            },
            Err(e) => err_response(400, e),
        },
        (Method::Get, "/api/cloud/profiles") => {
            let cfg = RealCloudSyncConfig::load(&ctx.cloud_config_path);
            let view = CloudSyncConfigView::from(&cfg);
            let ls = probe_linksave();
            json_response(
                200,
                json!({
                    "active_profile_id": view.active_profile_id,
                    "profiles": view.profiles,
                    "linksave_cli": ls,
                }),
            )
        }
        (Method::Post, "/api/cloud/profiles") => match read_body_limited(&mut req, 128 * 1024) {
            Ok(body) => match serde_json::from_slice::<CloudProfileUpsert>(&body) {
                Ok(upsert) => {
                    let mut cfg = RealCloudSyncConfig::load(&ctx.cloud_config_path);
                    match cfg.upsert_profile(upsert) {
                        Ok(prof) => {
                            if let Err(e) = cfg.save(&ctx.cloud_config_path) {
                                err_response(500, &e)
                            } else {
                                let view = CloudSyncConfigView::from(&cfg);
                                let prof_view = CloudProfileView::from(&prof);
                                json_response(
                                    200,
                                    json!({
                                        "ok": true,
                                        "profile": prof_view,
                                        "config": view,
                                    }),
                                )
                            }
                        }
                        Err(e) => err_response(400, &e),
                    }
                }
                Err(e) => err_response(400, &format!("invalid cloud profile json: {e}")),
            },
            Err(e) => err_response(400, e),
        },
        (Method::Post, p) if p.starts_with("/api/cloud/profiles/") && p.ends_with("/activate") => {
            let trimmed = &p["/api/cloud/profiles/".len()..p.len() - "/activate".len()];
            let id = url_decode(trimmed);
            let mut cfg = RealCloudSyncConfig::load(&ctx.cloud_config_path);
            match cfg.activate_profile(&id) {
                Ok(prof) => {
                    if let Err(e) = cfg.save(&ctx.cloud_config_path) {
                        err_response(500, &e)
                    } else {
                        let view = CloudSyncConfigView::from(&cfg);
                        json_response(
                            200,
                            json!({
                                "ok": true,
                                "active_profile_id": prof.id,
                                "config": view,
                            }),
                        )
                    }
                }
                Err(e) => err_response(404, &e),
            }
        }
        (Method::Delete, p) if p.starts_with("/api/cloud/profiles/") => {
            let id = url_decode(&p["/api/cloud/profiles/".len()..]);
            let mut cfg = RealCloudSyncConfig::load(&ctx.cloud_config_path);
            match cfg.delete_profile(&id) {
                Ok(()) => {
                    if let Err(e) = cfg.save(&ctx.cloud_config_path) {
                        err_response(500, &e)
                    } else {
                        let view = CloudSyncConfigView::from(&cfg);
                        json_response(200, json!({ "ok": true, "config": view }))
                    }
                }
                Err(e) => err_response(404, &e),
            }
        }
        (Method::Get, "/api/cloud/conflicts") => {
            let conflicts = list_conflicts(&ctx.saves_dir);
            json_response(200, json!({ "conflicts": conflicts }))
        }
        (Method::Post, "/api/cloud/conflicts/resolve") => {
            #[derive(Deserialize)]
            struct ResolveReq {
                id: String,
                resolution: ConflictResolution,
            }
            match read_body_limited(&mut req, 64 * 1024) {
                Ok(body) => match serde_json::from_slice::<ResolveReq>(&body) {
                    Ok(r) => {
                        let cfg = RealCloudSyncConfig::load(&ctx.cloud_config_path);
                        match resolve_conflict(&cfg, &ctx.saves_dir, &r.id, r.resolution) {
                            Ok(resolved) => {
                                let remaining = list_conflicts(&ctx.saves_dir);
                                json_response(
                                    200,
                                    json!({
                                        "ok": true,
                                        "resolved": resolved,
                                        "remaining": remaining,
                                    }),
                                )
                            }
                            Err(e) => err_response(400, &e),
                        }
                    }
                    Err(e) => err_response(400, &format!("invalid conflict resolve json: {e}")),
                },
                Err(e) => err_response(400, e),
            }
        }
        (Method::Post, "/api/cloud/test") => {
            let mut cfg = RealCloudSyncConfig::load(&ctx.cloud_config_path);
            if let Ok(body) = read_body_limited(&mut req, 128 * 1024) {
                if !body.is_empty() {
                    if let Ok(upd) = serde_json::from_slice::<CloudSyncConfigUpdate>(&body) {
                        cfg.apply_update(upd);
                    }
                }
            }
            match test_webdav_connection_in(&cfg, &ctx.saves_dir) {
                Ok(entries) => json_response(200, json!({ "ok": true, "entries": entries })),
                Err(e) => err_response(502, &e),
            }
        }
        (Method::Post, "/api/cloud/sync") => {
            if ctx.netplay.guardrails().cloud_sync_disabled {
                json_response(
                    409,
                    json!({
                        "ok": false,
                        "error": "cloud sync is disabled while LAN netplay is active",
                        "cloud_sync_disabled": true
                    }),
                )
            } else {
            let cfg = RealCloudSyncConfig::load(&ctx.cloud_config_path);
            let catalog = load_effective_catalog(ctx).unwrap_or_default();
            let plat_filter = query_param(&raw_url, "platform").unwrap_or_default();
            let res = if !plat_filter.is_empty() {
                if let Some(plat) = find_platform(&catalog, &plat_filter) {
                    sync_platform_with_games(
                        &cfg,
                        &ctx.saves_dir,
                        Some(&ctx.games_dir),
                        plat,
                        SyncDirection::Both,
                    )
                } else {
                    Err(format!("platform '{plat_filter}' not found"))
                }
            } else {
                sync_all_platforms_with_games(&cfg, &ctx.saves_dir, Some(&ctx.games_dir), &catalog)
            };
            match res {
                Ok(summary) => {
                    let _ = trigger_hook_for_enabled_mods(
                        &ctx.mods_roots,
                        &mod_permissions_path(ctx),
                        "after_sync",
                        json!({ "platform_id": plat_filter }),
                        &build_lua_paths(ctx),
                    );
                    json_response(200, serde_json::to_value(summary).unwrap_or_else(|_| json!({})))
                }
                Err(e) => err_response(400, &e),
            }
            }
        }
        (Method::Get, "/api/netplay/status") => {
            let status = ctx.netplay.status();
            json_response(200, serde_json::to_value(status).unwrap_or_else(|_| json!({})))
        }
        (Method::Get, "/api/netplay/rooms") => {
            let port = query_param(&raw_url, "discovery_port")
                .and_then(|v| v.parse::<u16>().ok());
            let rooms = ctx.netplay.list_rooms(port);
            let enriched: Vec<serde_json::Value> = rooms
                .into_iter()
                .map(|r| {
                    let mut v = serde_json::to_value(&r).unwrap_or_else(|_| json!({}));
                    if let Some(obj) = v.as_object_mut() {
                        obj.insert("local_match".to_string(), json!(false));
                    }
                    v
                })
                .collect();
            json_response(200, json!({ "rooms": enriched }))
        }
        (Method::Post, "/api/netplay/host") => match read_body_limited(&mut req, 64 * 1024) {
            Ok(body) => {
                let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                let platform_id = parsed["platform_id"].as_str().unwrap_or("").to_string();
                let rom_path = parsed["rom_path"].as_str().unwrap_or("");
                let mut rom_sha256 = parsed["rom_sha256"]
                    .as_str()
                    .map(normalize_sha256)
                    .unwrap_or_default();
                let mut game_title = parsed["game_title"].as_str().unwrap_or("").to_string();
                if rom_sha256.is_empty() && !rom_path.is_empty() {
                    let p = Path::new(rom_path);
                    if p.is_file() {
                        if let Ok(bytes) = fs::read(p) {
                            rom_sha256 = flux_cloud::crypto::Sha256::digest_hex(&bytes);
                        }
                    }
                    if game_title.is_empty() {
                        game_title = p
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("")
                            .to_string();
                    }
                }
                let core_name = parsed["core_name"].as_str().unwrap_or("").to_string();
                let nickname = parsed["nickname"].as_str().unwrap_or("Host").to_string();
                let host_name = parsed["host_name"].as_str().unwrap_or("Pocket-AIS").to_string();
                let max_players = parsed["max_players"].as_u64().unwrap_or(2).clamp(2, 4) as u8;
                let input_delay = parsed["input_delay"]
                    .as_u64()
                    .unwrap_or(DEFAULT_INPUT_DELAY as u64)
                    .min(6) as u8;
                let tcp_port = parsed["tcp_port"].as_u64().unwrap_or(DEFAULT_TCP_PORT as u64) as u16;
                let discovery_port = parsed["discovery_port"]
                    .as_u64()
                    .unwrap_or(DEFAULT_DISCOVERY_PORT as u64) as u16;
                let mode = match parsed["mode"].as_str() {
                    Some("netpacket") => NetplayMode::Netpacket,
                    _ => NetplayMode::Lockstep,
                };
                let beacon_target = parsed["beacon_target"]
                    .as_str()
                    .and_then(|s| s.parse().ok());
                let grace_window = parsed["grace_window_ms"]
                    .as_u64()
                    .map(Duration::from_millis)
                    .unwrap_or(flux_libretro::DEFAULT_GRACE_WINDOW);

                let cfg = HostConfig {
                    host_name,
                    nickname,
                    platform_id,
                    game_title,
                    rom_sha256,
                    core_name,
                    mode,
                    max_players,
                    input_delay,
                    tcp_port,
                    discovery_port,
                    beacon_target,
                    grace_window,
                    ..Default::default()
                };
                match ctx.netplay.start_host(cfg) {
                    Ok(status) => {
                        json_response(200, serde_json::to_value(status).unwrap_or_else(|_| json!({})))
                    }
                    Err(e) => err_response(500, &format!("failed to start netplay host: {e}")),
                }
            }
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/netplay/join") => match read_body_limited(&mut req, 64 * 1024) {
            Ok(body) => {
                let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                let host_ip = parsed["host_ip"].as_str().unwrap_or("").trim().to_string();
                if host_ip.is_empty() {
                    err_response(400, "missing host_ip")
                } else {
                let tcp_port = parsed["tcp_port"].as_u64().unwrap_or(DEFAULT_TCP_PORT as u64) as u16;
                let nickname = parsed["nickname"].as_str().unwrap_or("Player").to_string();
                let client_id = parsed["client_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("cli-{}", flux_libretro::netplay::now_unix_ms()));
                let rom_sha256 = parsed["rom_sha256"].as_str().unwrap_or("").to_string();
                let core_name = parsed["core_name"].as_str().unwrap_or("").to_string();
                let requested_seat = parsed["requested_seat"].as_u64().map(|v| v as u8);

                let cfg = JoinConfig {
                    host_ip,
                    tcp_port,
                    client_id,
                    nickname,
                    rom_sha256,
                    core_name,
                    requested_seat,
                };
                match ctx.netplay.join_room(cfg) {
                    Ok(status) => {
                        json_response(200, serde_json::to_value(status).unwrap_or_else(|_| json!({})))
                    }
                    Err((reason, detail)) => json_response(
                        409,
                        json!({ "ok": false, "reason": reason, "detail": detail }),
                    ),
                }
                }
            }
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/netplay/swap") => match read_body_limited(&mut req, 32 * 1024) {
            Ok(body) => {
                let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                let platform_id = parsed["platform_id"].as_str().unwrap_or("").to_string();
                let game_title = parsed["game_title"].as_str().unwrap_or("").to_string();
                let rom_sha256 = parsed["rom_sha256"].as_str().unwrap_or("").to_string();
                let core_name = parsed["core_name"].as_str().unwrap_or("").to_string();
                if ctx.netplay.swap_rom(platform_id, game_title, rom_sha256, core_name) {
                    json_response(200, json!({ "ok": true }))
                } else {
                    err_response(409, "not currently hosting a netplay room")
                }
            }
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/netplay/stop") => {
            ctx.netplay.stop();
            let status = ctx.netplay.status();
            json_response(200, serde_json::to_value(status).unwrap_or_else(|_| json!({})))
        }
        (Method::Get, "/api/bios") => {
            let bios_dir = flux_core::resolve_bios_dir_from_games(&ctx.games_dir);
            let reports = flux_core::inspect_all_bios(&bios_dir);
            let installed = flux_core::list_installed_bios_files(&bios_dir);
            let prefs = UserPrefs::load(&ctx.user_prefs_path);
            let platforms_json: Vec<serde_json::Value> = reports
                .into_iter()
                .map(|r| {
                    let candidates =
                        flux_core::discover_boot_anim_bios_files(&bios_dir, &r.platform_id);
                    let selected_file = prefs
                        .effective_platform_bios_file(&r.platform_id)
                        .map(str::to_string);
                    let mut val = serde_json::to_value(&r).unwrap_or_else(|_| json!({}));
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("boot_candidates".into(), json!(candidates));
                        obj.insert("selected_bios_file".into(), json!(selected_file));
                    }
                    val
                })
                .collect();
            json_response(
                200,
                json!({
                    "bios_dir": bios_dir.to_string_lossy(),
                    "bios_boot_anim": prefs.bios_boot_anim,
                    "platform_bios_files": prefs.platform_bios_files,
                    "platforms": platforms_json,
                    "installed_files": installed,
                }),
            )
        }
        (Method::Get, "/api/bios/scan") => {
            let bios_dir = flux_core::resolve_bios_dir_from_games(&ctx.games_dir);
            let roots = build_fxp_roots(ctx);
            let fxp_store = fxp::InstalledFxpStore::load(&roots.installed_json_path);
            let discovered_mods = discover_all_core_mods(&ctx.mods_roots);
            let catalog = load_effective_catalog(ctx).unwrap_or_default();
            let emmc_cores = discover_emmc_cores(&[]);
            let user_cores_dir = modzip::default_user_cores_dir();

            let mut probes: Vec<flux_core::CoreBiosProbe> = Vec::new();

            // 1. Built-in eMMC cores present on device
            for so in &emmc_cores {
                let plats: Vec<String> = catalog
                    .platforms
                    .iter()
                    .filter(|p| p.core.eq_ignore_ascii_case(so))
                    .map(|p| p.id.clone())
                    .collect();
                let name = core_guide::lookup_core_guide_with_fxp(so, &fxp_store)
                    .map(|g| g.name)
                    .unwrap_or_else(|| {
                        so.strip_suffix("_libretro.so")
                            .or_else(|| so.strip_suffix(".so"))
                            .unwrap_or(so)
                            .to_string()
                    });
                probes.push(flux_core::CoreBiosProbe {
                    core_so: so.clone(),
                    core_name: name,
                    source: "builtin".into(),
                    source_label: "内置核心".into(),
                    platforms: plats,
                });
            }

            // 2. Discovered core mods (built-in alt cores + TF .fxp extension cores + custom Mod cores)
            for m in &discovered_mods {
                if !m.entry.core_so.to_ascii_lowercase().ends_with(".so") {
                    continue;
                }
                let (source, source_label) = if m.mod_id == flux_mod::BUILTIN_ALT_CORE_MOD_ID {
                    ("builtin", "内置核心")
                } else if m.mod_id == flux_mod::TF_EXTENSION_CORE_MOD_ID {
                    ("extension", "扩展核心 (.fxp)")
                } else {
                    ("extension", "自定义 Mod 核心")
                };
                probes.push(flux_core::CoreBiosProbe {
                    core_so: m.entry.core_so.clone(),
                    core_name: m.entry.name.clone(),
                    source: source.into(),
                    source_label: source_label.into(),
                    platforms: m.entry.platforms.clone(),
                });
            }

            // 3. Installed .fxp core packages from installed.json
            for rec in &fxp_store.packages {
                for rel in &rec.files_installed {
                    let lower = rel.to_ascii_lowercase();
                    if !lower.starts_with("cores/") || !lower.ends_with(".so") {
                        continue;
                    }
                    let Some(so) = Path::new(rel).file_name().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    probes.push(flux_core::CoreBiosProbe {
                        core_so: so.to_string(),
                        core_name: rec.name.clone(),
                        source: "extension".into(),
                        source_label: "扩展核心 (.fxp)".into(),
                        platforms: Vec::new(),
                    });
                }
            }

            // 4. Direct *_libretro.so files placed in TF user Cores/ directory
            if let Ok(entries) = fs::read_dir(&user_cores_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !path.is_file() {
                        continue;
                    }
                    let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    if !fname.to_ascii_lowercase().ends_with(".so") {
                        continue;
                    }
                    let name = core_guide::lookup_core_guide_with_fxp(fname, &fxp_store)
                        .map(|g| g.name)
                        .unwrap_or_else(|| {
                            fname
                                .strip_suffix("_libretro.so")
                                .or_else(|| fname.strip_suffix(".so"))
                                .unwrap_or(fname)
                                .to_string()
                        });
                    probes.push(flux_core::CoreBiosProbe {
                        core_so: fname.to_string(),
                        core_name: name,
                        source: "extension".into(),
                        source_label: "扩展核心".into(),
                        platforms: Vec::new(),
                    });
                }
            }

            let report = flux_core::inspect_missing_bios_for_cores(&bios_dir, &probes);
            json_response(
                200,
                serde_json::to_value(&report).unwrap_or_else(|_| json!({})),
            )
        }
        (Method::Post, "/api/bios/upload") => {
            let raw_name = query_param(&raw_url, "filename")
                .or_else(|| header_val(&req, "X-Filename"))
                .unwrap_or_default();
            let raw_subdir = query_param(&raw_url, "subdir")
                .or_else(|| header_val(&req, "X-Subdir"))
                .unwrap_or_default();
            let clean_sub = raw_subdir.trim().trim_matches('/');
            let clean_name = raw_name.trim();
            let auto_route = clean_sub.eq_ignore_ascii_case("auto")
                || query_param(&raw_url, "auto_route")
                    .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                || header_val(&req, "X-Auto-Route")
                    .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let (rel_path, auto_routed) = if auto_route {
                flux_core::resolve_auto_bios_rel_path(clean_name)
            } else if clean_sub.is_empty() {
                (clean_name.to_string(), false)
            } else {
                (format!("{clean_sub}/{clean_name}"), false)
            };
            if !flux_core::is_safe_bios_rel_path(&rel_path) {
                err_response(400, "invalid BIOS filename or subdir")
            } else {
                const MAX_BIOS_UPLOAD_BYTES: usize = 64 * 1024 * 1024;
                match read_body_limited(&mut req, MAX_BIOS_UPLOAD_BYTES) {
                    Ok(body) if body.is_empty() => err_response(400, "empty BIOS payload"),
                    Ok(body) => {
                        let bios_dir = flux_core::resolve_bios_dir_from_games(&ctx.games_dir);
                        let dest = bios_dir.join(&rel_path);
                        if let Some(parent) = dest.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        let tmp = dest.with_extension(format!(
                            "fluxtmp.{}",
                            std::process::id()
                        ));
                        if let Err(e) = fs::write(&tmp, &body)
                            .and_then(|_| fs::rename(&tmp, &dest))
                        {
                            let _ = fs::remove_file(&tmp);
                            err_response(500, &format!("write BIOS failed: {e}"))
                        } else {
                            ctx.reload_seq.fetch_add(1, Ordering::Release);
                            json_response(
                                200,
                                json!({
                                    "ok": true,
                                    "rel_path": rel_path,
                                    "auto_routed": auto_routed,
                                    "size_bytes": body.len(),
                                    "bios_dir": bios_dir.to_string_lossy(),
                                }),
                            )
                        }
                    }
                    Err(e) => err_response(400, e),
                }
            }
        }
        (Method::Delete, "/api/bios") => {
            let mut rel = query_param(&raw_url, "rel_path").unwrap_or_default();
            if rel.is_empty() {
                if let Ok(body) = read_body_limited(&mut req, 64 * 1024) {
                    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body) {
                        if let Some(s) = v.get("rel_path").and_then(|x| x.as_str()) {
                            rel = s.to_string();
                        }
                    }
                }
            }
            let rel = rel.trim().to_string();
            if !flux_core::is_safe_bios_rel_path(&rel) {
                err_response(400, "invalid BIOS rel_path")
            } else {
                let bios_dir = flux_core::resolve_bios_dir_from_games(&ctx.games_dir);
                let target = bios_dir.join(&rel);
                if !target.is_file() {
                    err_response(404, "BIOS file not found")
                } else if let Err(e) = fs::remove_file(&target) {
                    err_response(500, &format!("delete BIOS failed: {e}"))
                } else {
                    ctx.reload_seq.fetch_add(1, Ordering::Release);
                    json_response(200, json!({ "ok": true, "deleted": rel }))
                }
            }
        }
        (Method::Post, "/api/bios/config") => match read_body_limited(&mut req, 256 * 1024) {
            Ok(body) => match serde_json::from_slice::<serde_json::Value>(&body) {
                Ok(val) => {
                    let mut prefs = UserPrefs::load(&ctx.user_prefs_path);
                    if let Some(on) = val.get("bios_boot_anim").and_then(|v| v.as_bool()) {
                        prefs.bios_boot_anim = on;
                    }
                    if let Some(map) = val
                        .get("platform_bios_files")
                        .and_then(|v| v.as_object())
                    {
                        for (plat, file_v) in map {
                            let pid = plat.trim().to_ascii_lowercase();
                            if pid.is_empty() {
                                continue;
                            }
                            let f = file_v.as_str().unwrap_or("").trim();
                            if f.is_empty() {
                                prefs.platform_bios_files.remove(&pid);
                            } else if flux_core::is_safe_bios_rel_path(f) {
                                prefs.platform_bios_files.insert(pid, f.to_string());
                            } else {
                                let _ = req.respond(err_response(
                                    400,
                                    "invalid BIOS file path in platform_bios_files",
                                ));
                                return;
                            }
                        }
                    }
                    if let Err(e) = save_prefs_atomic(&prefs, &ctx.user_prefs_path) {
                        err_response(500, &e)
                    } else {
                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                        json_response(
                            200,
                            json!({
                                "ok": true,
                                "bios_boot_anim": prefs.bios_boot_anim,
                                "platform_bios_files": prefs.platform_bios_files,
                            }),
                        )
                    }
                }
                Err(e) => err_response(400, &format!("invalid json: {e}")),
            },
            Err(e) => err_response(400, e),
        },
        (Method::Post, "/api/bezels/upload") => {
            let plat_id = query_param(&raw_url, "platform").unwrap_or_else(|| "default".into());
            let raw_stem = query_param(&raw_url, "stem").unwrap_or_default();
            match read_body_limited(&mut req, MAX_UPLOAD_BYTES) {
                Ok(body) => {
                    let is_png = body.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
                    if !is_png || decode_image_rgb_argb(&body).is_none() {
                        err_response(400, "bezel must be a valid PNG image (<=15MB)")
                    } else {
                        let dest = if plat_id == "default" {
                            ctx.bezels_dir.join("default.png")
                        } else if let Some(safe_plat) = sanitize_plain_filename(&plat_id) {
                            if !raw_stem.is_empty() {
                                match sanitize_plain_filename(&raw_stem) {
                                    Some(safe_stem) => ctx.bezels_dir.join(safe_plat).join(format!("{safe_stem}.png")),
                                    None => {
                                        let _ = req.respond(err_response(400, "invalid stem"));
                                        return;
                                    }
                                }
                            } else {
                                ctx.bezels_dir.join(format!("{safe_plat}.png"))
                            }
                        } else {
                            let _ = req.respond(err_response(400, "invalid platform"));
                            return;
                        };
                        if let Some(parent) = dest.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        if let Err(e) = fs::write(&dest, &body) {
                            err_response(500, &format!("write bezel failed: {e}"))
                        } else {
                            json_response(200, json!({ "ok": true, "path": dest.to_string_lossy() }))
                        }
                    }
                }
                Err(e) => err_response(400, e),
            }
        }
        (Method::Post, "/api/cheats/upload") => {
            let plat_id = query_param(&raw_url, "platform").unwrap_or_default();
            let raw_name = query_param(&raw_url, "filename")
                .or_else(|| query_param(&raw_url, "stem").map(|s| format!("{s}.cht")))
                .unwrap_or_default();
            let Some(safe_plat) = sanitize_plain_filename(&plat_id) else {
                let _ = req.respond(err_response(400, "invalid platform"));
                return;
            };
            let Some(safe_name) = sanitize_plain_filename(&raw_name) else {
                let _ = req.respond(err_response(400, "invalid filename"));
                return;
            };
            if !safe_name.to_ascii_lowercase().ends_with(".cht") {
                let _ = req.respond(err_response(400, "cheat file must have .cht extension"));
                return;
            }
            match read_body_limited(&mut req, 2 * 1024 * 1024) {
                Ok(body) => {
                    if std::str::from_utf8(&body).is_err() {
                        err_response(400, "cheat file must be valid UTF-8 text")
                    } else {
                        let dir = ctx.cheats_dir.join(&safe_plat);
                        let _ = fs::create_dir_all(&dir);
                        let dest = dir.join(&safe_name);
                        if let Err(e) = fs::write(&dest, &body) {
                            err_response(500, &format!("write cheat failed: {e}"))
                        } else {
                            json_response(200, json!({ "ok": true, "filename": safe_name }))
                        }
                    }
                }
                Err(e) => err_response(400, e),
            }
        }
        (Method::Post, "/api/cores/upload") => {
            let content_type = req
                .headers()
                .iter()
                .find(|h| h.field.equiv("Content-Type"))
                .map(|h| h.value.as_str().to_string())
                .unwrap_or_default();
            let q_name = query_param(&raw_url, "name")
                .or_else(|| query_param(&raw_url, "filename"))
                .or_else(|| header_val(&req, "X-Filename"));
            let strict_arch = cfg!(target_arch = "aarch64")
                || query_param(&raw_url, "strict_arch")
                    .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let parsed = match read_body_limited(&mut req, MAX_CORE_UPLOAD_BYTES) {
                Ok(body) => {
                    if content_type.contains("multipart/form-data") {
                        extract_multipart_file(&content_type, &body)
                            .map(|(n, b)| (q_name.clone().unwrap_or(n), b))
                            .ok_or_else(|| "invalid multipart payload".to_string())
                    } else if let Some(n) = q_name {
                        Ok((n, body))
                    } else {
                        Err("missing filename (?name= or X-Filename)".to_string())
                    }
                }
                Err(e) => Err(e.to_string()),
            };
            let (raw_name, bytes) = match parsed {
                Ok(v) => v,
                Err(e) => {
                    let _ = req.respond(err_response(400, &e));
                    return;
                }
            };
            let Some(name) = sanitize_plain_filename(&raw_name) else {
                let _ = req.respond(err_response(400, "非法文件名"));
                return;
            };
            let lower = name.to_ascii_lowercase();
            let user_cores_dir = modzip::default_user_cores_dir();
            if lower.ends_with("_libretro.so") {
                if bytes.len() < 20 || &bytes[0..4] != b"\x7FELF" {
                    json_response(
                        400,
                        json!({ "ok": false, "error": "无效的 ELF 文件：仅支持合法的 *_libretro.so 核心" }),
                    )
                } else {
                    let e_machine = u16::from_le_bytes([bytes[18], bytes[19]]);
                    if strict_arch && e_machine != 183 {
                        json_response(
                            400,
                            json!({
                                "ok": false,
                                "error": format!("仅支持 aarch64 (ARM64) 核心，检测到架构码 {e_machine}")
                            }),
                        )
                    } else if let Err(e) = fs::create_dir_all(&user_cores_dir) {
                        err_response(500, &format!("create user cores dir failed: {e}"))
                    } else {
                        let dest = user_cores_dir.join(&name);
                        let nanos = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_nanos())
                            .unwrap_or(0);
                        let tmp = user_cores_dir.join(format!(
                            ".{name}.tmp.{}.{}",
                            std::process::id(),
                            nanos
                        ));
                        let write_res = fs::write(&tmp, &bytes).and_then(|_| {
                            if let Err(e) = fs::rename(&tmp, &dest) {
                                let _ = fs::remove_file(&tmp);
                                Err(e)
                            } else {
                                Ok(())
                            }
                        });
                        match write_res {
                            Ok(()) => {
                                ctx.reload_seq.fetch_add(1, Ordering::Release);
                                let bios_dir = flux_core::resolve_bios_dir_from_games(&ctx.games_dir);
                                let missing_bios = flux_core::inspect_missing_bios_for_core_files(
                                    &bios_dir,
                                    &[name.clone()],
                                    "extension",
                                    "扩展核心 (.so)",
                                );
                                json_response(
                                    200,
                                    json!({
                                        "ok": true,
                                        "kind": "core",
                                        "name": name,
                                        "size": bytes.len(),
                                        "arch": e_machine,
                                        "path": dest.to_string_lossy(),
                                        "missing_bios": missing_bios,
                                        "bios_dir": bios_dir.to_string_lossy(),
                                    }),
                                )
                            }
                            Err(e) => {
                                let _ = fs::remove_file(&tmp);
                                err_response(500, &format!("write core failed: {e}"))
                            }
                        }
                    }
                }
            } else if lower.ends_with(".zip") {
                let user_mods_dir = ctx
                    .mods_roots
                    .last()
                    .cloned()
                    .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Mods"));
                if let Err(e) = fs::create_dir_all(&user_mods_dir) {
                    let _ = req.respond(err_response(500, &format!("mkdir failed: {e}")));
                    return;
                }
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                let tmp_zip = user_mods_dir.join(format!(
                    ".core_upload_{}.{}.zip.tmp",
                    std::process::id(),
                    nanos
                ));
                let res = match fs::write(&tmp_zip, &bytes) {
                    Ok(()) => {
                        let installed = modzip::install_zip_package(
                            &tmp_zip,
                            &name,
                            &user_mods_dir,
                            &user_cores_dir,
                            &ctx.bezels_dir,
                        );
                        let _ = fs::remove_file(&tmp_zip);
                        installed
                    }
                    Err(e) => Err(format!("create temp zip failed: {e}")),
                };
                match res {
                    Ok(info) => {
                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                        json_response(
                            200,
                            json!({
                                "ok": true,
                                "kind": "zip",
                                "name": name,
                                "summary": {
                                    "kind": info.kind.as_str(),
                                    "name": info.name,
                                    "files_installed": info.files_installed,
                                    "path": info.target_path.to_string_lossy(),
                                },
                            }),
                        )
                    }
                    Err(e) => json_response(400, json!({ "ok": false, "error": e })),
                }
            } else {
                json_response(
                    400,
                    json!({ "ok": false, "error": "仅支持 *_libretro.so 或 .zip 核心包" }),
                )
            }
        }
        (Method::Post, "/api/mods/install") => {
            let raw_name = header_val(&req, "X-Filename")
                .or_else(|| query_param(&raw_url, "filename"))
                .unwrap_or_else(|| "package.zip".to_string());
            let user_mods_dir = ctx
                .mods_roots
                .last()
                .cloned()
                .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Mods"));
            let user_cores_dir = modzip::default_user_cores_dir();
            if let Err(e) = fs::create_dir_all(&user_mods_dir) {
                let _ = req.respond(err_response(500, &format!("mkdir failed: {e}")));
                return;
            }
            let tmp_zip = user_mods_dir.join(format!(
                ".upload_{}.zip.tmp",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let write_res = (|| -> Result<u64, String> {
                let file = fs::File::create(&tmp_zip)
                    .map_err(|e| format!("create temp zip failed: {e}"))?;
                let mut writer = std::io::BufWriter::with_capacity(64 * 1024, file);
                let mut limited = req.as_reader().take(modzip::MAX_ZIP_UPLOAD_BYTES + 1);
                let written = std::io::copy(&mut limited, &mut writer)
                    .map_err(|e| format!("stream copy failed: {e}"))?;
                use std::io::Write;
                writer.flush().map_err(|e| format!("flush failed: {e}"))?;
                if written > modzip::MAX_ZIP_UPLOAD_BYTES {
                    return Err("zip upload exceeds 128 MiB limit".into());
                }
                Ok(written)
            })();
            let resp = match write_res {
                Ok(_) => match modzip::install_zip_package(
                    &tmp_zip,
                    &raw_name,
                    &user_mods_dir,
                    &user_cores_dir,
                    &ctx.bezels_dir,
                ) {
                    Ok(res) => {
                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                        json_response(
                            200,
                            json!({
                                "ok": true,
                                "kind": res.kind.as_str(),
                                "name": res.name,
                                "files_installed": res.files_installed,
                                "path": res.target_path.to_string_lossy(),
                            }),
                        )
                    }
                    Err(e) => err_response(400, &e),
                },
                Err(e) => err_response(400, &e),
            };
            let _ = fs::remove_file(&tmp_zip);
            resp
        }
        (Method::Get, "/api/mods/installed") => {
            let user_mods_dir = ctx
                .mods_roots
                .last()
                .cloned()
                .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Mods"));
            let user_cores_dir = modzip::default_user_cores_dir();
            let items = modzip::list_installed_packages(&user_mods_dir, &user_cores_dir);
            json_response(200, json!({ "items": items }))
        }
        (Method::Delete, "/api/mods/installed") => {
            #[derive(Deserialize)]
            struct DelModReq {
                kind: String,
                name: String,
            }
            let parsed = match read_body_limited(&mut req, 16 * 1024) {
                Ok(body) if !body.is_empty() => serde_json::from_slice::<DelModReq>(&body)
                    .map_err(|e| format!("invalid delete json: {e}")),
                _ => {
                    let kind = query_param(&raw_url, "kind").unwrap_or_default();
                    let name = query_param(&raw_url, "name").unwrap_or_default();
                    Ok(DelModReq { kind, name })
                }
            };
            match parsed {
                Ok(info) => {
                    let user_mods_dir = ctx
                        .mods_roots
                        .last()
                        .cloned()
                        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Mods"));
                    let user_cores_dir = modzip::default_user_cores_dir();
                    match modzip::delete_installed_package(
                        &info.kind,
                        &info.name,
                        &user_mods_dir,
                        &user_cores_dir,
                    ) {
                        Ok(()) => {
                            ctx.reload_seq.fetch_add(1, Ordering::Release);
                            json_response(200, json!({ "ok": true }))
                        }
                        Err(e) => err_response(400, &e),
                    }
                }
                Err(e) => err_response(400, &e),
            }
        }
        (Method::Get, "/api/covers/file") => {
            let plat_id = query_param(&raw_url, "platform").unwrap_or_default();
            let raw_stem = query_param(&raw_url, "stem").unwrap_or_default();
            let catalog = load_effective_catalog(ctx).unwrap_or_default();
            let Some(plat) = find_platform(&catalog, &plat_id) else {
                let _ = req.respond(err_response(404, "platform not found"));
                return;
            };
            let Some(stem) = sanitize_plain_filename(&raw_stem) else {
                let _ = req.respond(err_response(400, "invalid stem"));
                return;
            };
            let plat_dir = ctx.games_dir.join(&plat.rom_dir);
            let mut found: Option<PathBuf> = None;
            for folder in ["Imgs", "imgs"] {
                for ext in ["png", "jpg", "jpeg", "PNG", "JPG", "JPEG"] {
                    let p = plat_dir.join(folder).join(format!("{stem}.{ext}"));
                    if p.is_file() {
                        found = Some(p);
                        break;
                    }
                }
                if found.is_some() {
                    break;
                }
            }
            if found.is_none() {
                let games = scan_platform(plat, &ctx.games_dir);
                for g in games {
                    if g.rom_path.file_stem().and_then(|s| s.to_str()) == Some(stem.as_str()) {
                        if let Some(cp) = g.cover_path.filter(|p| p.is_file()) {
                            found = Some(cp);
                            break;
                        }
                    }
                }
            }
            if let Some(cover_path) = found {
                if let Ok(bytes) = fs::read(&cover_path) {
                    let mime = if cover_path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
                    {
                        "image/png"
                    } else {
                        "image/jpeg"
                    };
                    let mut resp = Response::from_data(bytes).with_status_code(StatusCode(200));
                    if let Ok(h) = Header::from_bytes("Content-Type", mime) {
                        resp.add_header(h);
                    }
                    if let Ok(h) = Header::from_bytes("Cache-Control", "no-store") {
                        resp.add_header(h);
                    }
                    let _ = req.respond(resp);
                    return;
                }
            }
            err_response(404, "cover not found")
        }
        _ => err_response(404, "not found"),
    };
    let _ = req.respond(resp);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;

    #[test]
    fn roundtrips_web_config_json() {
        let cfg = WebConfig::default();
        let json = cfg.to_json_pretty().expect("serialize");
        let parsed: WebConfig = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(cfg, parsed);
    }

    #[test]
    fn sanitize_filename_blocks_path_traversal() {
        assert!(sanitize_filename("../secret.png").is_none());
        assert!(sanitize_filename("sub/a.png").is_none());
        assert!(sanitize_filename(r"sub\a.png").is_none());
        assert!(sanitize_filename(".hidden.png").is_none());
        assert!(sanitize_filename("evil.sh").is_none());
        assert_eq!(sanitize_filename("bg_01.jpg").as_deref(), Some("bg_01.jpg"));
    }

    fn http_call(
        port: u16,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> (u16, String) {
        let (code, raw) = http_call_bytes(port, method, path, headers, body);
        (code, String::from_utf8_lossy(&raw).into_owned())
    }

    fn http_call_bytes(
        port: u16,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> (u16, Vec<u8>) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect test server");
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n",
            body.len()
        );
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        stream.flush().unwrap();

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).unwrap();
        let code: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).unwrap();
            if n == 0 || line == "\r\n" || line == "\n" {
                break;
            }
        }
        let mut raw_body = Vec::new();
        reader.read_to_end(&mut raw_body).unwrap();
        (code, raw_body)
    }

    fn make_solid_png(r: u8, g: u8, b: u8) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, 8, 8);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            let mut data = Vec::with_capacity(8 * 8 * 4);
            for _ in 0..64 {
                data.extend_from_slice(&[r, g, b, 255]);
            }
            writer.write_image_data(&data).unwrap();
        }
        out
    }

    #[test]
    fn fan_control_api_roundtrip_modes_custom_curve_and_reset() {
        let root = std::env::temp_dir().join(format!(
            "fluxui_web_fan_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let base_plat = root.join("platforms.toml");
        fs::write(&base_plat, "platforms = []\n").unwrap();

        let reload_seq = Arc::new(AtomicU64::new(0));
        let active_plat = Arc::new(Mutex::new(None));
        let ctx = WebServerContext {
            version: "0.1.0-test".into(),
            reload_seq: Arc::clone(&reload_seq),
            user_prefs_path: root.join("user.toml"),
            play_stats_path: root.join("play_stats.toml"),
            wallpapers_dir: root.join("Wallpapers"),
            fonts_dir: root.join("Fonts"),
            platforms_overlay_dir: root.join("platforms.d"),
            base_platforms_path: base_plat,
            themes_root: root.join("themes"),
            mods_roots: vec![root.join("Mods")],
            games_dir: root.join("Games"),
            cloud_config_path: root.join("cloud_sync.toml"),
            saves_dir: root.join("Saves"),
            bezels_dir: root.join("Bezels"),
            cheats_dir: root.join("Cheats"),
            suspended_game: Arc::new(Mutex::new(None)),
            active_platform: Arc::clone(&active_plat),
            debug_screenshot: None,
            debug_input_tx: None,
            net_services: None,
            netplay: NetplayManager::new(),
        };

        let handle = spawn_server_bind(ctx, "127.0.0.1:0").expect("spawn web server");
        let port = handle.port;

        let (code, body) = http_call(port, "GET", "/api/system/fan", &[], &[]);
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["prefs"]["mode"], "auto");
        assert_eq!(v["prefs"]["fixed_pct"], 50);
        assert_eq!(v["prefs"]["curve"].as_array().unwrap().len(), 4);
        assert!(v["builtin_curves"]["quiet"].is_array());

        let fixed_patch = serde_json::to_vec(&json!({
            "mode": "custom_fixed",
            "fixed_pct": 75
        }))
        .unwrap();
        let (code, body) = http_call(
            port,
            "POST",
            "/api/system/fan",
            &[("Content-Type", "application/json")],
            &fixed_patch,
        );
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["prefs"]["mode"], "custom_fixed");
        assert_eq!(v["prefs"]["fixed_pct"], 75);
        assert_eq!(v["target_duty_pct"], 75);
        assert_eq!(reload_seq.load(Ordering::Acquire), 1);

        let curve_patch = serde_json::to_vec(&json!({
            "mode": "custom_curve",
            "curve": [
                { "temp_c": 42, "duty_pct": 10 },
                { "temp_c": 56, "duty_pct": 45 },
                { "temp_c": 68, "duty_pct": 80 },
                { "temp_c": 78, "duty_pct": 100 }
            ]
        }))
        .unwrap();
        let (code, body) = http_call(
            port,
            "POST",
            "/api/system/fan",
            &[("Content-Type", "application/json")],
            &curve_patch,
        );
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["prefs"]["mode"], "custom_curve");
        assert_eq!(v["prefs"]["curve"][0]["temp_c"], 42);
        assert_eq!(v["prefs"]["curve"][3]["duty_pct"], 100);
        assert_eq!(reload_seq.load(Ordering::Acquire), 2);

        // Save & activate a named custom preset
        let preset_req = serde_json::to_vec(&json!({
            "id": "night-quiet",
            "name": "夜间低噪",
            "kind": "fixed",
            "fixed_pct": 30,
            "activate": true
        }))
        .unwrap();
        let (code, body) = http_call(
            port,
            "POST",
            "/api/system/fan/presets",
            &[("Content-Type", "application/json")],
            &preset_req,
        );
        assert_eq!(code, 200, "upsert preset failed: {body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["preset"]["id"], "night-quiet");
        assert_eq!(v["snapshot"]["effective_selector"], "preset:night-quiet");
        assert_eq!(v["snapshot"]["target_duty_pct"], 30);

        // Configure FollowPerf + per-platform override
        let adv_patch = serde_json::to_vec(&json!({
            "mode": "follow_perf",
            "perf_map": {
                "power_save": "preset:night-quiet",
                "balanced": "balanced",
                "performance": "performance"
            },
            "platform_modes": {
                "psp": "preset:night-quiet"
            }
        }))
        .unwrap();
        let (code, body) = http_call(
            port,
            "POST",
            "/api/system/fan",
            &[("Content-Type", "application/json")],
            &adv_patch,
        );
        assert_eq!(code, 200, "adv patch failed: {body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["prefs"]["mode"], "follow_perf");
        assert_eq!(v["prefs"]["platform_modes"]["psp"], "preset:night-quiet");

        // Simulate entering a PSP game -> platform override activates
        *active_plat.lock().unwrap() = Some("psp".to_string());
        let (code, body) = http_call(port, "GET", "/api/system/fan", &[], &[]);
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["active_platform"], "psp");
        assert_eq!(v["effective_source"], "platform_override");
        assert_eq!(v["effective_selector"], "preset:night-quiet");
        assert_eq!(v["target_duty_pct"], 30);
        *active_plat.lock().unwrap() = None;

        // Delete the preset -> cleaned up from platform_modes and perf_map
        let (code, body) = http_call(port, "DELETE", "/api/system/fan/presets/night-quiet", &[], &[]);
        assert_eq!(code, 200, "delete preset failed: {body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(v["prefs"]["custom_presets"].as_array().unwrap().is_empty());
        assert!(v["prefs"]["platform_modes"].as_object().unwrap().is_empty());

        let (code, body) = http_call(port, "POST", "/api/system/fan/reset", &[], &[]);
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["prefs"]["mode"], "auto");
        assert_eq!(v["prefs"]["fixed_pct"], 50);

        drop(handle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn debug_test_hooks_endpoint_roundtrip_and_disabled_gate() {
        let root = std::env::temp_dir().join(format!("fluxui_web_dbg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let base_plat = root.join("platforms.toml");
        fs::write(&base_plat, "platforms = []\n").unwrap();

        // 1. Disabled by default -> 404
        let ctx_off = WebServerContext {
            version: "0.1.0-test".into(),
            reload_seq: Arc::new(AtomicU64::new(0)),
            user_prefs_path: root.join("user.toml"),
            play_stats_path: root.join("play_stats.toml"),
            wallpapers_dir: root.join("Wallpapers"),
            fonts_dir: root.join("Fonts"),
            platforms_overlay_dir: root.join("platforms.d"),
            base_platforms_path: base_plat.clone(),
            themes_root: root.join("themes"),
            mods_roots: vec![root.join("Mods")],
            games_dir: root.join("Games"),
            cloud_config_path: root.join("cloud_sync.toml"),
            saves_dir: root.join("Saves"),
            bezels_dir: root.join("Bezels"),
            cheats_dir: root.join("Cheats"),
            suspended_game: Arc::new(Mutex::new(None)),
            active_platform: Arc::new(Mutex::new(None)),
            debug_screenshot: None,
            debug_input_tx: None,
            net_services: None,
            netplay: NetplayManager::new(),
        };
        let h_off = spawn_server_bind(ctx_off, "127.0.0.1:0").expect("spawn off server");
        let (code, _) = http_call(h_off.port, "GET", "/api/debug/screenshot", &[], &[]);
        assert_eq!(code, 404);
        let (code, _) = http_call(
            h_off.port,
            "POST",
            "/api/debug/input",
            &[("Content-Type", "application/json")],
            br#"{"action":"down"}"#,
        );
        assert_eq!(code, 404);
        drop(h_off);

        // 2. Enabled -> screenshot PNG + input queue
        let png_bytes = make_solid_png(12, 34, 56);
        let shot_slot = Arc::new(Mutex::new(Some(png_bytes.clone())));
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx_on = WebServerContext {
            version: "0.1.0-test".into(),
            reload_seq: Arc::new(AtomicU64::new(0)),
            user_prefs_path: root.join("user.toml"),
            play_stats_path: root.join("play_stats.toml"),
            wallpapers_dir: root.join("Wallpapers"),
            fonts_dir: root.join("Fonts"),
            platforms_overlay_dir: root.join("platforms.d"),
            base_platforms_path: base_plat,
            themes_root: root.join("themes"),
            mods_roots: vec![root.join("Mods")],
            games_dir: root.join("Games"),
            cloud_config_path: root.join("cloud_sync.toml"),
            saves_dir: root.join("Saves"),
            bezels_dir: root.join("Bezels"),
            cheats_dir: root.join("Cheats"),
            suspended_game: Arc::new(Mutex::new(None)),
            active_platform: Arc::new(Mutex::new(None)),
            debug_screenshot: Some(shot_slot),
            debug_input_tx: Some(tx),
            net_services: None,
            netplay: NetplayManager::new(),
        };
        let h_on = spawn_server_bind(ctx_on, "127.0.0.1:0").expect("spawn on server");
        let (code, raw) = http_call_bytes(h_on.port, "GET", "/api/debug/screenshot", &[], &[]);
        assert_eq!(code, 200);
        assert_eq!(raw, png_bytes);

        let (code, body) = http_call(
            h_on.port,
            "POST",
            "/api/debug/input",
            &[("Content-Type", "application/json")],
            br#"{"actions":["start","down","confirm"]}"#,
        );
        assert_eq!(code, 200);
        assert!(body.contains("\"queued\":3"));
        assert_eq!(rx.try_recv().unwrap(), "start");
        assert_eq!(rx.try_recv().unwrap(), "down");
        assert_eq!(rx.try_recv().unwrap(), "confirm");

        drop(h_on);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cloud_multicloud_profiles_and_conflicts_api() {
        let root = std::env::temp_dir().join(format!(
            "fluxui_web_cloud_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let base_plat = root.join("platforms.toml");
        fs::write(&base_plat, "platforms = []\n").unwrap();

        let ctx = WebServerContext {
            version: "0.1.0-test".into(),
            reload_seq: Arc::new(AtomicU64::new(0)),
            user_prefs_path: root.join("user.toml"),
            play_stats_path: root.join("play_stats.toml"),
            wallpapers_dir: root.join("Wallpapers"),
            fonts_dir: root.join("Fonts"),
            platforms_overlay_dir: root.join("platforms.d"),
            base_platforms_path: base_plat,
            themes_root: root.join("themes"),
            mods_roots: vec![root.join("Mods")],
            games_dir: root.join("Games"),
            cloud_config_path: root.join("cloud_sync.toml"),
            saves_dir: root.join("Saves"),
            bezels_dir: root.join("Bezels"),
            cheats_dir: root.join("Cheats"),
            suspended_game: Arc::new(Mutex::new(None)),
            active_platform: Arc::new(Mutex::new(None)),
            debug_screenshot: None,
            debug_input_tx: None,
            net_services: None,
            netplay: NetplayManager::new(),
        };

        let handle = spawn_server_bind(ctx, "127.0.0.1:0").expect("spawn web server");
        let port = handle.port;

        let p1 = serde_json::to_vec(&json!({
            "id": "jianguoyun",
            "name": "坚果云 WebDAV",
            "provider": "webdav",
            "endpoint": "https://dav.jianguoyun.com/dav",
            "remote_root": "FluxOS/Saves",
            "username": "user1",
            "password": "secret1",
            "activate": true
        }))
        .unwrap();
        let (code, body) = http_call(
            port,
            "POST",
            "/api/cloud/profiles",
            &[("Content-Type", "application/json")],
            &p1,
        );
        assert_eq!(code, 200, "create p1 failed: {body}");
        assert!(body.contains("\"jianguoyun\""));
        assert!(!body.contains("secret1"));

        let p2 = serde_json::to_vec(&json!({
            "id": "home-linksave",
            "name": "家里 LinkSave",
            "provider": "linksave",
            "linksave_kind": "http",
            "linksave_app": "linkSlot",
            "endpoint": "http://192.168.1.9:8788/v1",
            "remote_root": "linkSlot",
            "username": "admin",
            "password": "secret2"
        }))
        .unwrap();
        let (code, body) = http_call(
            port,
            "POST",
            "/api/cloud/profiles",
            &[("Content-Type", "application/json")],
            &p2,
        );
        assert_eq!(code, 200, "create p2 failed: {body}");

        let (code, body) = http_call(port, "GET", "/api/cloud/profiles", &[], &[]);
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["active_profile_id"], "jianguoyun");
        assert_eq!(v["profiles"].as_array().unwrap().len(), 2);
        assert!(v["linksave_cli"].is_object());

        let (code, body) = http_call(
            port,
            "POST",
            "/api/cloud/profiles/home-linksave/activate",
            &[],
            &[],
        );
        assert_eq!(code, 200, "activate failed: {body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["active_profile_id"], "home-linksave");
        assert_eq!(v["config"]["provider"], "linksave");

        let (code, body) = http_call(port, "DELETE", "/api/cloud/profiles/jianguoyun", &[], &[]);
        assert_eq!(code, 200, "delete failed: {body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["config"]["profiles"].as_array().unwrap().len(), 1);

        let (code, body) = http_call(port, "GET", "/api/cloud/conflicts", &[], &[]);
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(v["conflicts"].as_array().unwrap().is_empty());

        drop(handle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn display_color_api_roundtrip_clamping_presets_and_reset() {
        let root = std::env::temp_dir().join(format!(
            "fluxui_web_display_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let base_plat = root.join("platforms.toml");
        fs::write(&base_plat, "platforms = []\n").unwrap();

        let reload_seq = Arc::new(AtomicU64::new(0));
        let ctx = WebServerContext {
            version: "0.1.0-test".into(),
            reload_seq: Arc::clone(&reload_seq),
            user_prefs_path: root.join("user.toml"),
            play_stats_path: root.join("play_stats.toml"),
            wallpapers_dir: root.join("Wallpapers"),
            fonts_dir: root.join("Fonts"),
            platforms_overlay_dir: root.join("platforms.d"),
            base_platforms_path: base_plat,
            themes_root: root.join("themes"),
            mods_roots: vec![root.join("Mods")],
            games_dir: root.join("Games"),
            cloud_config_path: root.join("cloud_sync.toml"),
            saves_dir: root.join("Saves"),
            bezels_dir: root.join("Bezels"),
            cheats_dir: root.join("Cheats"),
            suspended_game: Arc::new(Mutex::new(None)),
            active_platform: Arc::new(Mutex::new(None)),
            debug_screenshot: None,
            debug_input_tx: None,
            net_services: None,
            netplay: NetplayManager::new(),
        };

        let handle = spawn_server_bind(ctx, "127.0.0.1:0").expect("spawn web server");
        let port = handle.port;

        let (code, body) = http_call(port, "GET", "/api/system/display", &[], &[]);
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["brightness"], 0);
        assert_eq!(v["contrast"], 100);
        assert_eq!(v["saturation"], 100);
        assert_eq!(v["hue"], 0);
        assert_eq!(v["color_temp"], 0);
        assert_eq!(v["blue_light"], "off");
        assert_eq!(v["handheld_color"], "auto");
        assert_eq!(v["gb_palette"], "off");

        let patch = serde_json::to_vec(&json!({
            "brightness": 120,
            "contrast": 10,
            "saturation": 350,
            "hue": -220,
            "color_temp": 99,
            "blue_light": "strong",
            "handheld_color": "gba",
            "gb_palette": "dmg_green"
        }))
        .unwrap();
        let (code, body) = http_call(
            port,
            "POST",
            "/api/system/display",
            &[("Content-Type", "application/json")],
            &patch,
        );
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["brightness"], 50);
        assert_eq!(v["contrast"], 50);
        assert_eq!(v["saturation"], 200);
        assert_eq!(v["hue"], -180);
        assert_eq!(v["color_temp"], 50);
        assert_eq!(v["blue_light"], "strong");
        assert_eq!(v["handheld_color"], "gba");
        assert_eq!(v["gb_palette"], "dmg_green");
        assert_eq!(reload_seq.load(Ordering::Acquire), 1);

        let preset = serde_json::to_vec(&json!({ "preset": "warm_eye_care" })).unwrap();
        let (code, body) = http_call(
            port,
            "POST",
            "/api/system/display",
            &[("Content-Type", "application/json")],
            &preset,
        );
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["color_temp"], 22);
        assert_eq!(v["blue_light"], "medium");
        assert_eq!(v["gb_palette"], "dmg_green");
        assert_eq!(reload_seq.load(Ordering::Acquire), 2);

        let bad = serde_json::to_vec(&json!({ "preset": "nonexistent" })).unwrap();
        let (code, _) = http_call(
            port,
            "POST",
            "/api/system/display",
            &[("Content-Type", "application/json")],
            &bad,
        );
        assert_eq!(code, 400);

        let (code, body) = http_call(port, "POST", "/api/system/display/reset", &[], &[]);
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["brightness"], 0);
        assert_eq!(v["contrast"], 100);
        assert_eq!(v["saturation"], 100);
        assert_eq!(v["hue"], 0);
        assert_eq!(v["color_temp"], 0);
        assert_eq!(v["blue_light"], "off");
        assert_eq!(v["handheld_color"], "auto");
        assert_eq!(v["gb_palette"], "off");
        assert_eq!(reload_seq.load(Ordering::Acquire), 3);

        drop(handle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn web_api_integration_roundtrip_and_security() {
        let root = std::env::temp_dir().join(format!("fluxui_web_int_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let base_plat = root.join("platforms.toml");
        fs::write(&base_plat, "platforms = []\n").unwrap();

        let mod_dir = root.join("Mods/gpsp-plus");
        fs::create_dir_all(mod_dir.join("bin")).unwrap();
        fs::write(mod_dir.join("bin/launch.sh"), b"#!/bin/sh\n").unwrap();
        fs::write(
            mod_dir.join("mod.toml"),
            r#"
id = "gpsp-plus"
name = "gpSP Plus Mod"
version = "1.0.0"
enabled = true

[[cores]]
id = "gpsp_plus"
name = "gpSP Plus"
platforms = ["gba"]
binary = "bin/launch.sh"
runner = "standalone"
priority = 20
wayland = true
args = ["--mod", "{mod_dir}", "{rom}"]
"#,
        )
        .unwrap();

        let reload_seq = Arc::new(AtomicU64::new(0));
        let ctx = WebServerContext {
            version: "0.1.0-test".into(),
            reload_seq: Arc::clone(&reload_seq),
            user_prefs_path: root.join("user.toml"),
            play_stats_path: root.join("play_stats.toml"),
            wallpapers_dir: root.join("Wallpapers"),
            fonts_dir: root.join("Fonts"),
            platforms_overlay_dir: root.join("platforms.d"),
            base_platforms_path: base_plat,
            themes_root: root.join("themes"),
            mods_roots: vec![root.join("Mods")],
            games_dir: root.join("Games"),
            cloud_config_path: root.join("cloud_sync.toml"),
            saves_dir: root.join("Saves"),
            bezels_dir: root.join("Bezels"),
            cheats_dir: root.join("Cheats"),
            suspended_game: Arc::new(Mutex::new(None)),
            active_platform: Arc::new(Mutex::new(None)),
            debug_screenshot: None,
            debug_input_tx: None,
            net_services: None,
            netplay: NetplayManager::new(),
        };

        let handle = spawn_server_bind(ctx, "127.0.0.1:0").expect("spawn web server");
        let port = handle.port;

        let (code, html_body) = http_call(port, "GET", "/", &[], &[]);
        assert_eq!(code, 200);
        assert!(html_body.contains("flux-accent-card"));

        let (code, body) = http_call(port, "GET", "/api/status", &[], &[]);
        assert_eq!(code, 200);
        assert!(body.contains("0.1.0-test"));
        assert!(body.contains("\"accent_mode\""));

        let (code, cores_body) = http_call(port, "GET", "/api/cores", &[], &[]);
        assert_eq!(code, 200);
        assert!(cores_body.contains("gpsp_plus"));
        assert!(cores_body.contains("\"runner\":\"standalone\""));
        assert!(cores_body.contains("\"wayland\":true"));

        let (code, _) = http_call(port, "GET", "/api/prefs", &[], &[]);
        assert_eq!(code, 200);
        let prefs_json = serde_json::to_vec(&UserPrefs {
            wallpaper_dim: Some(0.55),
            led_color_source: LedColorSource::FollowWallpaper,
            accent_mode: flux_mod::AccentColorMode::Custom,
            accent_color: Some("a855f7".into()),
            ..UserPrefs::default()
        })
        .unwrap();
        let (code, prefs_put_body) = http_call(
            port,
            "PUT",
            "/api/prefs",
            &[("Content-Type", "application/json")],
            &prefs_json,
        );
        assert_eq!(code, 200);
        assert!(prefs_put_body.contains("\"#A855F7\""));
        assert_eq!(reload_seq.load(Ordering::Acquire), 1);

        let (code, hw_body) = http_call(port, "GET", "/api/system/hardware", &[], &[]);
        assert_eq!(code, 200);
        let hw_v: serde_json::Value = serde_json::from_str(&hw_body).unwrap();
        assert_eq!(hw_v["brightness_pct"], 80);
        assert_eq!(hw_v["rewind_mode"], "auto");
        assert_eq!(hw_v["rewind_buffer_mb"], 48);

        let hw_patch = serde_json::to_vec(&json!({
            "brightness_pct": 65,
            "led_enabled": false,
            "led_off_in_game": true,
            "led_brightness": 2,
            "dpad_debounce": "medium",
            "perf_profile": "performance",
            "rewind_mode": "on",
            "rewind_buffer_mb": 64,
            "sleep_timeout_secs": 300
        }))
        .unwrap();
        let (code, hw_post) = http_call(
            port,
            "POST",
            "/api/system/hardware",
            &[("Content-Type", "application/json")],
            &hw_patch,
        );
        assert_eq!(code, 200);
        let hw_post_v: serde_json::Value = serde_json::from_str(&hw_post).unwrap();
        assert_eq!(hw_post_v["brightness_pct"], 65);
        assert_eq!(hw_post_v["led_enabled"], false);
        assert_eq!(hw_post_v["led_off_in_game"], true);
        assert_eq!(hw_post_v["led_brightness"], 2);
        assert_eq!(hw_post_v["dpad_debounce"], "medium");
        assert_eq!(hw_post_v["perf_profile"], "performance");
        assert_eq!(hw_post_v["rewind_mode"], "on");
        assert_eq!(hw_post_v["rewind_buffer_mb"], 64);
        assert_eq!(hw_post_v["sleep_timeout_secs"], 300);
        assert_eq!(hw_post_v["led_boot_cycle_default_ms"], 2500);

        let (code, tb_body) = http_call(
            port,
            "POST",
            "/api/system/led/test-boot",
            &[("Content-Type", "application/json")],
            br#"{"boot_cycle_ms":4325}"#,
        );
        assert_eq!(code, 200);
        let tb_v: serde_json::Value = serde_json::from_str(&tb_body).unwrap();
        assert_eq!(tb_v["ok"], true);
        assert_eq!(tb_v["boot_cycle_ms"], 4325);

        let (code, ts_body) = http_call(
            port,
            "POST",
            "/api/system/led/test-switch",
            &[("Content-Type", "application/json")],
            br#"{"brightness":4,"cycle_ms":5625}"#,
        );
        assert_eq!(code, 200);
        let ts_v: serde_json::Value = serde_json::from_str(&ts_body).unwrap();
        assert_eq!(ts_v["ok"], true);
        assert_eq!(ts_v["brightness"], 4);
        assert_eq!(ts_v["cycle_ms"], 5625);

        let png_bytes = make_solid_png(34, 197, 94);
        let (code, body) = http_call(
            port,
            "POST",
            "/api/wallpapers/upload",
            &[
                ("Content-Type", "application/octet-stream"),
                ("X-Filename", "emerald.png"),
            ],
            &png_bytes,
        );
        assert_eq!(code, 200);
        assert!(body.contains("\"green\""));
        assert_eq!(reload_seq.load(Ordering::Acquire), 3);

        let (code, _) = http_call(port, "GET", "/api/wallpapers/file/..%2Fuser.toml", &[], &[]);
        assert!(code == 400 || code == 403);

        let plat_json = br##"{"id":"pico8","name":"PICO-8","category":"handheld","media_type":"cart","theme_color":"#EF4444","led_color":"red","rom_dir":"PICO8","extensions":["p8"],"runner":"direct","core":"/usr/bin/pico8"}"##;
        let (code, _) = http_call(
            port,
            "POST",
            "/api/platforms",
            &[("Content-Type", "application/json")],
            plat_json,
        );
        assert_eq!(code, 200);
        assert!(root.join("platforms.d/custom.toml").is_file());
        assert_eq!(reload_seq.load(Ordering::Acquire), 4);

        let gba_plat = br##"{"id":"gba","name":"Game Boy Advance","category":"handheld","media_type":"cart","theme_color":"#8B5CF6","led_color":"magenta","rom_dir":"GBA","extensions":["gba","zip"],"runner":"retroarch","core":"mgba_libretro.so"}"##;
        let (code, _) = http_call(
            port,
            "POST",
            "/api/platforms",
            &[("Content-Type", "application/json")],
            gba_plat,
        );
        assert_eq!(code, 200);

        let (code, _) = http_call(
            port,
            "POST",
            "/api/roms/upload",
            &[("X-Platform-Id", "gba"), ("X-Filename", "../evil.gba")],
            b"ROMDATA",
        );
        assert_eq!(code, 400);

        let (code, _) = http_call(
            port,
            "POST",
            "/api/roms/upload",
            &[("X-Platform-Id", "gba"), ("X-Filename", "bad.iso")],
            b"ROMDATA",
        );
        assert_eq!(code, 400);

        let (code, body) = http_call(
            port,
            "POST",
            "/api/roms/upload",
            &[("X-Platform-Id", "gba"), ("X-Filename", "Metroid Fusion.gba")],
            b"GBA_TEST_ROM_BYTES",
        );
        assert_eq!(code, 200);
        assert!(body.contains("\"ok\":true"));
        assert!(root.join("Games/GBA/Metroid Fusion.gba").is_file());

        let cover_png = make_solid_png(56, 189, 248);
        let (code, _) = http_call(
            port,
            "POST",
            "/api/covers/upload",
            &[
                ("X-Platform-Id", "gba"),
                ("X-Rom-Stem", "Metroid Fusion"),
                ("X-Filename", "cover.png"),
            ],
            &cover_png,
        );
        assert_eq!(code, 200);
        assert!(root.join("Games/GBA/Imgs/Metroid Fusion.png").is_file());

        let (code, body) = http_call(port, "GET", "/api/library?platform=gba&q=metroid", &[], &[]);
        assert_eq!(code, 200);
        assert!(body.contains("Metroid Fusion"));
        assert!(body.contains("\"has_cover\":true"));
        assert!(body.contains("gpsp_plus"));

        let (code, _) = http_call(
            port,
            "GET",
            "/api/covers/file?platform=gba&stem=Metroid+Fusion",
            &[],
            &[],
        );
        assert_eq!(code, 200);

        let rom_path_str = root.join("Games/GBA/Metroid Fusion.gba").to_string_lossy().into_owned();
        let fav_req = serde_json::to_vec(&json!({
            "rom_path": rom_path_str,
            "platform_id": "gba",
            "title": "Metroid Fusion"
        }))
        .unwrap();
        let (code, body) = http_call(
            port,
            "POST",
            "/api/library/favorite",
            &[("Content-Type", "application/json")],
            &fav_req,
        );
        assert_eq!(code, 200);
        assert!(body.contains("\"favorite\":true"));

        let gc_req = serde_json::to_vec(&json!({
            "rom_path": rom_path_str,
            "core_id": "gpsp_plus"
        }))
        .unwrap();
        let (code, gc_body) = http_call(
            port,
            "POST",
            "/api/library/game-core",
            &[("Content-Type", "application/json")],
            &gc_req,
        );
        assert_eq!(code, 200);
        assert!(gc_body.contains("\"core_override\":\"gpsp_plus\""));

        let gp_req = serde_json::to_vec(&json!({
            "rom_path": rom_path_str,
            "perf_profile": "max"
        }))
        .unwrap();
        let (code, gp_body) = http_call(
            port,
            "POST",
            "/api/library/game-perf",
            &[("Content-Type", "application/json")],
            &gp_req,
        );
        assert_eq!(code, 200);
        assert!(gp_body.contains("\"perf_override\":\"max\""));

        let pp_req = serde_json::to_vec(&json!({
            "platform_perf": { "dc": "performance", "gba": "auto" }
        }))
        .unwrap();
        let (code, pp_body) = http_call(
            port,
            "POST",
            "/api/system/hardware",
            &[("Content-Type", "application/json")],
            &pp_req,
        );
        assert_eq!(code, 200);
        assert!(pp_body.contains("\"dc\":\"performance\""));
        assert!(!pp_body.contains("\"gba\":\"auto\""));

        fs::create_dir_all(root.join("Saves/gba")).unwrap();
        fs::write(root.join("Saves/gba/Metroid Fusion.srm"), b"SRAM").unwrap();
        fs::write(root.join("Saves/gba/Metroid Fusion.state0"), b"STATE0").unwrap();
        fs::write(root.join("Saves/gba/Metroid Fusion.state0.png"), b"THUMB").unwrap();
        fs::create_dir_all(root.join("Cheats/gba")).unwrap();
        fs::write(root.join("Cheats/gba/Metroid Fusion.cht"), b"cheats = 0\n").unwrap();
        fs::create_dir_all(root.join("Bezels/gba")).unwrap();
        fs::write(root.join("Bezels/gba/Metroid Fusion.png"), b"BEZEL").unwrap();

        let rename_req = serde_json::to_vec(&json!({
            "platform_id": "gba",
            "rom_path": rom_path_str,
            "new_stem": "银河战士 融合"
        }))
        .unwrap();
        let (code, ren_body) = http_call(
            port,
            "POST",
            "/api/roms/rename",
            &[("Content-Type", "application/json")],
            &rename_req,
        );
        assert_eq!(code, 200, "rename failed: {ren_body}");
        assert!(ren_body.contains("\"updated_game_core\":true"));
        assert!(root.join("Games/GBA/银河战士 融合.gba").is_file());
        assert!(!root.join("Games/GBA/Metroid Fusion.gba").exists());
        assert!(root.join("Games/GBA/Imgs/银河战士 融合.png").is_file());
        assert!(root.join("Saves/gba/银河战士 融合.srm").is_file());
        assert!(root.join("Saves/gba/银河战士 融合.state0").is_file());
        assert!(root.join("Saves/gba/银河战士 融合.state0.png").is_file());
        assert!(root.join("Cheats/gba/银河战士 融合.cht").is_file());
        assert!(root.join("Bezels/gba/银河战士 融合.png").is_file());

        let (code, py_body) = http_call(port, "GET", "/api/library?platform=gba&q=yhzs", &[], &[]);
        assert_eq!(code, 200);
        assert!(py_body.contains("银河战士 融合"), "pinyin search failed: {py_body}");
        assert!(py_body.contains("\"favorite\":true"));
        assert!(py_body.contains("\"core_override\":\"gpsp_plus\""));
        assert!(py_body.contains("\"perf_override\":\"max\""));

        let new_rom_str = root.join("Games/GBA/银河战士 融合.gba").to_string_lossy().into_owned();
        let gc_clear = serde_json::to_vec(&json!({
            "rom_path": new_rom_str,
            "core_id": "follow"
        }))
        .unwrap();
        let (code, gc_clear_body) = http_call(
            port,
            "POST",
            "/api/library/game-core",
            &[("Content-Type", "application/json")],
            &gc_clear,
        );
        assert_eq!(code, 200);
        assert!(gc_clear_body.contains("\"core_override\":\"\""));

        let del_req = serde_json::to_vec(&json!({
            "platform_id": "gba",
            "filename": "银河战士 融合.gba"
        }))
        .unwrap();
        let (code, _) = http_call(
            port,
            "DELETE",
            "/api/roms",
            &[("Content-Type", "application/json")],
            &del_req,
        );
        assert_eq!(code, 200);
        assert!(!root.join("Games/GBA/银河战士 融合.gba").exists());

        let cores_dir = root.join("Cores");
        fs::create_dir_all(&cores_dir).unwrap();
        let make_zip = |files: &[(&str, &[u8])]| -> Vec<u8> {
            use std::io::Write;
            let mut buf = std::io::Cursor::new(Vec::new());
            {
                let mut zw = zip::ZipWriter::new(&mut buf);
                let opts = zip::write::SimpleFileOptions::default();
                for (name, data) in files {
                    zw.start_file(*name, opts).unwrap();
                    zw.write_all(data).unwrap();
                }
                zw.finish().unwrap();
            }
            buf.into_inner()
        };

        let mod_zip = make_zip(&[
            ("cool-theme/theme.toml", b"id = \"cool\"\nname = \"Cool\"\n"),
            ("cool-theme/readme.txt", b"hello"),
        ]);
        let (code, body) = http_call(
            port,
            "POST",
            "/api/mods/install",
            &[("X-Filename", "cool-theme.zip")],
            &mod_zip,
        );
        assert_eq!(code, 200, "mod install failed: {body}");
        assert!(body.contains("\"kind\":\"mod\""));
        assert!(root.join("Mods/cool-theme/theme.toml").is_file());

        let (code, body) = http_call(port, "GET", "/api/mods/installed", &[], &[]);
        assert_eq!(code, 200);
        assert!(body.contains("cool-theme"));

        let (code, _) = http_call(
            port,
            "DELETE",
            "/api/mods/installed",
            &[("Content-Type", "application/json")],
            br#"{"kind":"mod","name":"cool-theme"}"#,
        );
        assert_eq!(code, 200);
        assert!(!root.join("Mods/cool-theme").exists());

        let slip_zip = make_zip(&[("../evil.txt", b"pwned")]);
        let (code, body) = http_call(
            port,
            "POST",
            "/api/mods/install",
            &[("X-Filename", "slip.zip")],
            &slip_zip,
        );
        assert_eq!(code, 400, "expected 400 for zip slip, got {code}: {body}");

        let many_names: Vec<String> = (0..2005).map(|i| format!("f{i}.png")).collect();
        let many_files: Vec<(&str, &[u8])> = many_names.iter().map(|s| (s.as_str(), &b"x"[..])).collect();
        let bomb_zip = make_zip(&many_files);
        let (code, body) = http_call(
            port,
            "POST",
            "/api/mods/install",
            &[("X-Filename", "bomb.zip")],
            &bomb_zip,
        );
        assert_eq!(code, 400, "expected 400 for zip bomb, got {code}: {body}");

        let core_zip_bytes = make_zip(&[("custom_libretro.so", b"ELF")]);
        let core_zip_path = root.join("core_test.zip");
        fs::write(&core_zip_path, core_zip_bytes).unwrap();
        let inst = modzip::install_zip_package(
            &core_zip_path,
            "core_test.zip",
            &root.join("Mods"),
            &cores_dir,
            &root.join("Bezels"),
        )
        .unwrap();
        assert_eq!(inst.kind, modzip::ZipPackageKind::Core);
        assert!(cores_dir.join("custom_libretro.so").is_file());
        modzip::delete_installed_package("core", "custom_libretro.so", &root.join("Mods"), &cores_dir).unwrap();
        assert!(!cores_dir.join("custom_libretro.so").exists());

        drop(handle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fonts_api_upload_select_list_and_delete() {
        let root = std::env::temp_dir().join(format!("fluxui_web_fonts_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let base_plat = root.join("platforms.toml");
        fs::write(&base_plat, "platforms = []\n").unwrap();

        let reload_seq = Arc::new(AtomicU64::new(0));
        let ctx = WebServerContext {
            version: "0.1.0-test".into(),
            reload_seq: Arc::clone(&reload_seq),
            user_prefs_path: root.join("user.toml"),
            play_stats_path: root.join("play_stats.toml"),
            wallpapers_dir: root.join("Wallpapers"),
            fonts_dir: root.join("Fonts"),
            platforms_overlay_dir: root.join("platforms.d"),
            base_platforms_path: base_plat,
            themes_root: root.join("themes"),
            mods_roots: vec![root.join("Mods")],
            games_dir: root.join("Games"),
            cloud_config_path: root.join("cloud_sync.toml"),
            saves_dir: root.join("Saves"),
            bezels_dir: root.join("Bezels"),
            cheats_dir: root.join("Cheats"),
            suspended_game: Arc::new(Mutex::new(None)),
            active_platform: Arc::new(Mutex::new(None)),
            debug_screenshot: None,
            debug_input_tx: None,
            net_services: None,
            netplay: NetplayManager::new(),
        };

        let handle = spawn_server_bind(ctx, "127.0.0.1:0").expect("spawn web server");
        let port = handle.port;

        // 1. Empty directory -> auto mode, no active custom font
        let (code, body) = http_call(port, "GET", "/api/fonts", &[], &[]);
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["mode"], "auto");
        assert!(v["active"].is_null());
        assert!(v["fonts"].as_array().unwrap().is_empty());

        // 2. Reject invalid extension, path traversal, and invalid header
        let fake_ttf = [0x00u8, 0x01, 0x00, 0x00, 0, 1, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4];
        let (code, _) = http_call(
            port,
            "POST",
            "/api/fonts/upload",
            &[("X-Filename", "../evil.ttf")],
            &fake_ttf,
        );
        assert_eq!(code, 403);
        let (code, _) = http_call(
            port,
            "POST",
            "/api/fonts/upload",
            &[("X-Filename", "bad.txt")],
            &fake_ttf,
        );
        assert_eq!(code, 403);
        let (code, _) = http_call(
            port,
            "POST",
            "/api/fonts/upload",
            &[("X-Filename", "corrupt.ttf")],
            b"not-a-real-font-file",
        );
        assert_eq!(code, 400);

        // 3. Upload valid TTF -> activates immediately and bumps reload_seq
        let (code, body) = http_call(
            port,
            "POST",
            "/api/fonts/upload",
            &[("X-Filename", "PixelCJK.ttf")],
            &fake_ttf,
        );
        assert_eq!(code, 200, "upload failed: {body}");
        assert_eq!(reload_seq.load(Ordering::Acquire), 1);
        assert!(root.join("Fonts/PixelCJK.ttf").is_file());

        let (code, body) = http_call(port, "GET", "/api/fonts", &[], &[]);
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["mode"], "manual");
        assert_eq!(v["active"], "PixelCJK.ttf");
        assert_eq!(v["fonts"].as_array().unwrap().len(), 1);
        assert_eq!(v["fonts"][0]["active"], true);

        // 4. Drop another OTF directly on disk (LinkSlot-style) & switch to auto mode
        let fake_otf = b"OTTO\x00\x01\x00\x00\x00\x00\x00\x00abcd";
        fs::write(root.join("Fonts/Alpha.otf"), fake_otf).unwrap();
        let (code, _) = http_call(
            port,
            "POST",
            "/api/fonts/select",
            &[("Content-Type", "application/json")],
            br#"{"name":""}"#,
        );
        assert_eq!(code, 200);
        let (code, body) = http_call(port, "GET", "/api/fonts", &[], &[]);
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["mode"], "auto");
        assert_eq!(v["active"], "Alpha.otf");

        // 5. Force built-in default
        let (code, _) = http_call(
            port,
            "POST",
            "/api/fonts/select",
            &[("Content-Type", "application/json")],
            br#"{"name":"default"}"#,
        );
        assert_eq!(code, 200);
        let (code, body) = http_call(port, "GET", "/api/fonts", &[], &[]);
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["mode"], "default");
        assert!(v["active"].is_null());

        // 6. Select PixelCJK.ttf then delete it -> clears configured and falls back to Alpha.otf
        let (code, _) = http_call(
            port,
            "POST",
            "/api/fonts/select",
            &[("Content-Type", "application/json")],
            br#"{"name":"PixelCJK.ttf"}"#,
        );
        assert_eq!(code, 200);
        let (code, _) = http_call(port, "DELETE", "/api/fonts/PixelCJK.ttf", &[], &[]);
        assert_eq!(code, 200);
        assert!(!root.join("Fonts/PixelCJK.ttf").exists());

        let (code, body) = http_call(port, "GET", "/api/fonts", &[], &[]);
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["mode"], "auto");
        assert_eq!(v["active"], "Alpha.otf");

        drop(handle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cores_batch_upload_validation_and_atomic_write() {
        let root = std::env::temp_dir().join(format!("fluxui_web_cores_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let cores_dir = root.join("Cores");
        fs::create_dir_all(root.join("Mods")).unwrap();
        fs::create_dir_all(&cores_dir).unwrap();
        let prev_cores_env = std::env::var_os("FLUXUI_CORES_DIR");
        std::env::set_var("FLUXUI_CORES_DIR", &cores_dir);

        let base_plat = root.join("platforms.toml");
        fs::write(&base_plat, "platforms = []\n").unwrap();
        let reload_seq = Arc::new(AtomicU64::new(0));
        let ctx = WebServerContext {
            version: "0.1.0-test".into(),
            reload_seq: Arc::clone(&reload_seq),
            user_prefs_path: root.join("user.toml"),
            play_stats_path: root.join("play_stats.toml"),
            wallpapers_dir: root.join("Wallpapers"),
            fonts_dir: root.join("Fonts"),
            platforms_overlay_dir: root.join("platforms.d"),
            base_platforms_path: base_plat,
            themes_root: root.join("themes"),
            mods_roots: vec![root.join("Mods")],
            games_dir: root.join("Games"),
            cloud_config_path: root.join("cloud_sync.toml"),
            saves_dir: root.join("Saves"),
            bezels_dir: root.join("Bezels"),
            cheats_dir: root.join("Cheats"),
            suspended_game: Arc::new(Mutex::new(None)),
            active_platform: Arc::new(Mutex::new(Some("gba".to_string()))),
            debug_screenshot: None,
            debug_input_tx: None,
            net_services: None,
            netplay: NetplayManager::new(),
        };
        let handle = spawn_server_bind(ctx, "127.0.0.1:0").expect("spawn web server");
        let port = handle.port;

        // 1. Valid ELF64 + EM_AARCH64 (183)
        let mut aarch64_elf = vec![0u8; 64];
        aarch64_elf[0..4].copy_from_slice(b"\x7FELF");
        aarch64_elf[4] = 2;
        aarch64_elf[18..20].copy_from_slice(&183u16.to_le_bytes());
        let (code, body) = http_call(
            port,
            "POST",
            "/api/cores/upload?name=test_libretro.so&strict_arch=1",
            &[("Content-Type", "application/octet-stream")],
            &aarch64_elf,
        );
        assert_eq!(code, 200, "valid aarch64 core failed: {body}");
        assert!(body.contains("\"kind\":\"core\""));
        assert!(body.contains("\"arch\":183"));
        assert!(cores_dir.join("test_libretro.so").is_file());
        assert_eq!(reload_seq.load(Ordering::Acquire), 1);

        // 2. Wrong architecture rejected when strict_arch=1
        let mut x86_elf = vec![0u8; 64];
        x86_elf[0..4].copy_from_slice(b"\x7FELF");
        x86_elf[18..20].copy_from_slice(&62u16.to_le_bytes());
        let (code, body) = http_call(
            port,
            "POST",
            "/api/cores/upload?name=x86_libretro.so&strict_arch=1",
            &[],
            &x86_elf,
        );
        assert_eq!(code, 400, "expected 400 for non-aarch64 core: {body}");
        assert!(body.contains("62"));

        // 3. Invalid non-ELF rejected
        let (code, body) = http_call(
            port,
            "POST",
            "/api/cores/upload?name=bad_libretro.so",
            &[],
            b"not an elf binary",
        );
        assert_eq!(code, 400, "expected 400 for non-ELF: {body}");

        // 4. Path traversal rejected
        let (code, body) = http_call(
            port,
            "POST",
            "/api/cores/upload?name=../evil_libretro.so",
            &[],
            &aarch64_elf,
        );
        assert_eq!(code, 400, "expected 400 for traversal: {body}");

        // 5. Unsupported extension rejected
        let (code, body) = http_call(
            port,
            "POST",
            "/api/cores/upload?name=foo.txt",
            &[],
            b"hello",
        );
        assert_eq!(code, 400, "expected 400 for bad ext: {body}");

        // Restore env var
        match prev_cores_env {
            Some(v) => std::env::set_var("FLUXUI_CORES_DIR", v),
            None => std::env::remove_var("FLUXUI_CORES_DIR"),
        }
        drop(handle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pegasus_preview_and_import_endpoints_copy_roms_covers_and_chinese_meta() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("fluxui_web_pegasus_test_{nanos}"));
        let cfg = root.join("cfg");
        let games = root.join("Roms");
        let src = root.join("pegasus_gba");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(&games).unwrap();
        fs::create_dir_all(src.join("media/zelda_minish")).unwrap();

        fs::write(src.join("zelda_minish.gba"), b"GBA_ROM").unwrap();
        fs::write(src.join("media/zelda_minish/boxFront.png"), b"PNG_BYTES").unwrap();
        fs::write(
            src.join("metadata.pegasus.txt"),
            "collection: Game Boy Advance\nshortname: gba\n\ngame: 塞尔达传说 缩小帽\nfile: zelda_minish.gba\ndeveloper: Capcom\ndescription: 经典佳作\n\ngame: 缺失ROM\nfile: missing.gba\n",
        )
        .unwrap();

        let base_plat = cfg.join("platforms.toml");
        fs::write(
            &base_plat,
            r##"
[[platforms]]
id = "gba"
name = "Game Boy Advance"
category = "handheld"
media_type = "cart"
theme_color = "#6366F1"
led_color = "blue"
rom_dir = "GBA"
extensions = ["gba", "zip"]
runner = "retroarch"
core = "mgba_libretro.so"
"##,
        )
        .unwrap();

        let reload_seq = Arc::new(AtomicU64::new(0));
        let ctx = WebServerContext {
            version: "test".into(),
            reload_seq: Arc::clone(&reload_seq),
            user_prefs_path: cfg.join("user.toml"),
            play_stats_path: cfg.join("play_stats.json"),
            wallpapers_dir: cfg.join("wallpapers"),
            fonts_dir: cfg.join("fonts"),
            platforms_overlay_dir: cfg.join("platforms"),
            base_platforms_path: base_plat,
            themes_root: cfg.join("themes"),
            mods_roots: vec![],
            games_dir: games.clone(),
            cloud_config_path: cfg.join("cloud.toml"),
            saves_dir: cfg.join("saves"),
            bezels_dir: cfg.join("bezels"),
            cheats_dir: cfg.join("cheats"),
            suspended_game: Arc::new(Mutex::new(None)),
            active_platform: Arc::new(Mutex::new(None)),
            debug_screenshot: None,
            debug_input_tx: None,
            net_services: None,
            netplay: NetplayManager::new(),
        };
        let handle = spawn_server_bind(ctx, "127.0.0.1:0").expect("spawn web server");
        let port = handle.port;

        // 1. Preview
        let payload = serde_json::to_vec(&json!({
            "platform_id": "gba",
            "source_dir": src.to_string_lossy(),
        }))
        .unwrap();
        let (code, body) = http_call(
            port,
            "POST",
            "/api/pegasus/preview",
            &[("Content-Type", "application/json")],
            &payload,
        );
        assert_eq!(code, 200, "preview failed: {body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["total_items"], 1);
        assert_eq!(v["covers_found"], 1);
        assert_eq!(v["missing_roms"], json!(["missing.gba"]));
        assert_eq!(v["items"][0]["title"], "塞尔达传说 缩小帽");

        // 2. Import
        let imp_payload = serde_json::to_vec(&json!({
            "platform_id": "gba",
            "source_dir": src.to_string_lossy(),
            "overwrite": false,
        }))
        .unwrap();
        let (code, body) = http_call(
            port,
            "POST",
            "/api/pegasus/import",
            &[("Content-Type", "application/json")],
            &imp_payload,
        );
        assert_eq!(code, 200, "import failed: {body}");
        let r: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(r["roms_copied"], 1);
        assert_eq!(r["covers_copied"], 1);
        assert_eq!(r["metadata_entries_written"], 1);
        assert!(games.join("GBA/zelda_minish.gba").is_file());
        assert!(games.join("GBA/Imgs/zelda_minish.png").is_file());
        assert!(games.join("GBA/pegasus_meta.json").is_file());
        assert!(reload_seq.load(Ordering::Acquire) >= 1);

        // 3. Unknown platform returns 404
        let bad = serde_json::to_vec(&json!({
            "platform_id": "nonexistent",
            "source_dir": src.to_string_lossy(),
        }))
        .unwrap();
        let (code, _) = http_call(
            port,
            "POST",
            "/api/pegasus/preview",
            &[("Content-Type", "application/json")],
            &bad,
        );
        assert_eq!(code, 404);

        drop(handle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn esde_preview_and_import_endpoints_map_media_and_metadata() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("fluxui_web_esde_test_{nanos}"));
        let cfg = root.join("cfg");
        let games = root.join("Roms");
        let esde = root.join("ES-DE");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(&games).unwrap();
        fs::create_dir_all(esde.join("gamelists/gba")).unwrap();
        fs::create_dir_all(esde.join("ROMs/gba")).unwrap();
        fs::create_dir_all(esde.join("downloaded_media/gba/covers")).unwrap();
        fs::create_dir_all(esde.join("downloaded_media/gba/screenshots")).unwrap();
        fs::create_dir_all(esde.join("downloaded_media/gba/videos")).unwrap();

        fs::write(esde.join("ROMs/gba/advance_wars.gba"), b"AW_ROM").unwrap();
        fs::write(
            esde.join("downloaded_media/gba/covers/advance_wars.png"),
            b"COVER_PNG",
        )
        .unwrap();
        fs::write(
            esde.join("downloaded_media/gba/screenshots/advance_wars.jpg"),
            b"SHOT_JPG",
        )
        .unwrap();
        fs::write(
            esde.join("downloaded_media/gba/videos/advance_wars.mp4"),
            b"VID_MP4",
        )
        .unwrap();
        fs::write(
            esde.join("gamelists/gba/gamelist.xml"),
            "<gameList>\n  <game>\n    <path>./advance_wars.gba</path>\n    <name>高级战争</name>\n    <desc>回合制策略神作。</desc>\n    <developer>Intelligent Systems</developer>\n    <releasedate>20010910T000000</releasedate>\n  </game>\n  <game>\n    <path>./missing.gba</path>\n    <name>缺失ROM</name>\n  </game>\n  <game>\n    <path>../../etc/passwd</path>\n    <name>越界路径</name>\n  </game>\n</gameList>",
        )
        .unwrap();

        let base_plat = cfg.join("platforms.toml");
        fs::write(
            &base_plat,
            r##"
[[platforms]]
id = "gba"
name = "Game Boy Advance"
category = "handheld"
media_type = "cart"
theme_color = "#6366F1"
led_color = "blue"
rom_dir = "GBA"
extensions = ["gba", "zip"]
runner = "retroarch"
core = "mgba_libretro.so"
"##,
        )
        .unwrap();

        let reload_seq = Arc::new(AtomicU64::new(0));
        let ctx = WebServerContext {
            version: "test".into(),
            reload_seq: Arc::clone(&reload_seq),
            user_prefs_path: cfg.join("user.toml"),
            play_stats_path: cfg.join("play_stats.json"),
            wallpapers_dir: cfg.join("wallpapers"),
            fonts_dir: cfg.join("fonts"),
            platforms_overlay_dir: cfg.join("platforms"),
            base_platforms_path: base_plat,
            themes_root: cfg.join("themes"),
            mods_roots: vec![],
            games_dir: games.clone(),
            cloud_config_path: cfg.join("cloud.toml"),
            saves_dir: cfg.join("saves"),
            bezels_dir: cfg.join("bezels"),
            cheats_dir: cfg.join("cheats"),
            suspended_game: Arc::new(Mutex::new(None)),
            active_platform: Arc::new(Mutex::new(None)),
            debug_screenshot: None,
            debug_input_tx: None,
            net_services: None,
            netplay: NetplayManager::new(),
        };
        let handle = spawn_server_bind(ctx, "127.0.0.1:0").expect("spawn web server");
        let port = handle.port;

        // 1. Dry-run preview
        let payload = serde_json::to_vec(&json!({
            "platform_id": "gba",
            "source_dir": esde.to_string_lossy(),
        }))
        .unwrap();
        let (code, body) = http_call(
            port,
            "POST",
            "/api/esde/preview",
            &[("Content-Type", "application/json")],
            &payload,
        );
        assert_eq!(code, 200, "esde preview failed: {body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["system_name"], "gba");
        assert_eq!(v["total_items"], 1);
        assert_eq!(v["covers_found"], 1);
        assert_eq!(v["screenshots_found"], 1);
        assert_eq!(v["videos_found"], 1);
        assert_eq!(v["unsafe_paths_skipped"], 1);
        assert_eq!(v["missing_roms"], json!(["./missing.gba"]));
        assert_eq!(v["items"][0]["title"], "高级战争");
        assert_eq!(v["items"][0]["cover_source"], "covers");
        // Dry-run must not write any files into games_dir
        assert!(!games.join("GBA/advance_wars.gba").exists());

        // 2. One-click import
        let imp_payload = serde_json::to_vec(&json!({
            "platform_id": "gba",
            "source_dir": esde.to_string_lossy(),
            "overwrite": false,
            "include_screenshots": true,
            "include_videos": true,
        }))
        .unwrap();
        let (code, body) = http_call(
            port,
            "POST",
            "/api/esde/import",
            &[("Content-Type", "application/json")],
            &imp_payload,
        );
        assert_eq!(code, 200, "esde import failed: {body}");
        let r: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(r["roms_copied"], 1);
        assert_eq!(r["covers_copied"], 1);
        assert_eq!(r["screenshots_copied"], 1);
        assert_eq!(r["videos_copied"], 1);
        assert_eq!(r["info_written"], 1);
        assert_eq!(r["metadata_entries_written"], 1);
        assert!(games.join("GBA/advance_wars.gba").is_file());
        assert!(games.join("GBA/Imgs/advance_wars.png").is_file());
        assert!(games.join("GBA/Screenshots/advance_wars.jpg").is_file());
        assert!(games.join("GBA/Videos/advance_wars.mp4").is_file());
        assert!(games.join("GBA/Info/advance_wars.txt").is_file());
        let sidecar = fs::read_to_string(games.join("GBA/pegasus_meta.json")).unwrap();
        assert!(sidecar.contains("高级战争"));
        assert!(sidecar.contains("2001-09-10"));
        assert!(reload_seq.load(Ordering::Acquire) >= 1);

        // 3. Unknown platform returns 404
        let bad = serde_json::to_vec(&json!({
            "platform_id": "nonexistent",
            "source_dir": esde.to_string_lossy(),
        }))
        .unwrap();
        let (code, _) = http_call(
            port,
            "POST",
            "/api/esde/preview",
            &[("Content-Type", "application/json")],
            &bad,
        );
        assert_eq!(code, 404);

        // 4. Empty source_dir returns 400
        let empty = serde_json::to_vec(&json!({
            "platform_id": "gba",
            "source_dir": "",
        }))
        .unwrap();
        let (code, _) = http_call(
            port,
            "POST",
            "/api/esde/import",
            &[("Content-Type", "application/json")],
            &empty,
        );
        assert_eq!(code, 400);

        drop(handle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bios_api_upload_inspect_config_and_delete() {
        let root = std::env::temp_dir().join(format!(
            "flux_web_bios_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg = root.join("config");
        let games = root.join("Games");
        let _ = fs::create_dir_all(&cfg);
        let _ = fs::create_dir_all(&games);

        let base_plat = cfg.join("platforms.toml");
        fs::write(&base_plat, "").unwrap();
        let reload_seq = Arc::new(AtomicU64::new(0));
        let ctx = WebServerContext {
            version: "test".into(),
            reload_seq: Arc::clone(&reload_seq),
            user_prefs_path: cfg.join("user.toml"),
            play_stats_path: cfg.join("play_stats.json"),
            wallpapers_dir: cfg.join("wallpapers"),
            fonts_dir: cfg.join("fonts"),
            platforms_overlay_dir: cfg.join("platforms"),
            base_platforms_path: base_plat,
            themes_root: cfg.join("themes"),
            mods_roots: vec![],
            games_dir: games.clone(),
            cloud_config_path: cfg.join("cloud.toml"),
            saves_dir: cfg.join("saves"),
            bezels_dir: cfg.join("bezels"),
            cheats_dir: cfg.join("cheats"),
            suspended_game: Arc::new(Mutex::new(None)),
            active_platform: Arc::new(Mutex::new(None)),
            debug_screenshot: None,
            debug_input_tx: None,
            net_services: None,
            netplay: NetplayManager::new(),
        };

        let handle = spawn_server_bind(ctx, "127.0.0.1:0").expect("spawn web server");
        let port = handle.port;

        // 1. Initial GET /api/bios shows segacd missing required BIOS
        let (code, body) = http_call(port, "GET", "/api/bios", &[], &[]);
        assert_eq!(code, 200, "GET /api/bios failed: {body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["bios_boot_anim"], false);
        let scd = v["platforms"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["platform_id"] == "segacd")
            .unwrap();
        assert_eq!(scd["status"], "missing");

        // 2. Reject path traversal upload
        let (code, _) = http_call(
            port,
            "POST",
            "/api/bios/upload",
            &[("X-Filename", "../evil.bin")],
            b"bad",
        );
        assert_eq!(code, 400);

        // 3. Upload valid-size PS1 BIOS (512 KiB)
        let dummy_bios = vec![0xA5u8; 524_288];
        let (code, body) = http_call(
            port,
            "POST",
            "/api/bios/upload",
            &[("X-Filename", "scph5501.bin")],
            &dummy_bios,
        );
        assert_eq!(code, 200, "upload failed: {body}");
        assert!(root.join("Bios/scph5501.bin").is_file());

        // 4. Configure bios_boot_anim + platform_bios_files
        let cfg_body = serde_json::to_vec(&json!({
            "bios_boot_anim": true,
            "platform_bios_files": { "ps1": "scph5501.bin" },
        }))
        .unwrap();
        let (code, body) = http_call(
            port,
            "POST",
            "/api/bios/config",
            &[("Content-Type", "application/json")],
            &cfg_body,
        );
        assert_eq!(code, 200, "config failed: {body}");

        // 5. Re-inspect reflects boot anim enabled and selected file
        let (code, body) = http_call(port, "GET", "/api/bios", &[], &[]);
        assert_eq!(code, 200);
        let v2: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v2["bios_boot_anim"], true);
        assert_eq!(v2["platform_bios_files"]["ps1"], "scph5501.bin");
        assert!(v2["installed_files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["rel_path"] == "scph5501.bin"));

        // 6. Delete BIOS file
        let (code, body) = http_call(
            port,
            "DELETE",
            "/api/bios?rel_path=scph5501.bin",
            &[],
            &[],
        );
        assert_eq!(code, 200, "delete failed: {body}");
        assert!(!root.join("Bios/scph5501.bin").exists());

        drop(handle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn backup_export_and_import_roundtrip_respects_include_states_and_traversal_guard() {
        let root = std::env::temp_dir().join(format!(
            "fluxweb-backup-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg = root.join("Config");
        let saves = root.join("Saves");
        fs::create_dir_all(saves.join("gba")).unwrap();
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join("user.toml"), "system_volume = 72\n").unwrap();
        fs::write(saves.join("gba/zelda.srm"), b"BATTERY_SAVE").unwrap();
        fs::write(saves.join("gba/zelda.state0"), b"SAVESTATE_BLOB").unwrap();
        fs::write(saves.join("gba/zelda.resume.state"), b"RESUME_BLOB").unwrap();

        // Default export excludes savestates
        let zip_default = build_backup_zip(&cfg, &saves, false).unwrap();
        let mut ar = zip::ZipArchive::new(std::io::Cursor::new(&zip_default)).unwrap();
        let names: Vec<String> = (0..ar.len())
            .map(|i| ar.by_index(i).unwrap().name().to_string())
            .collect();
        assert!(names.contains(&"Config/user.toml".to_string()));
        assert!(names.contains(&"Saves/gba/zelda.srm".to_string()));
        assert!(!names.iter().any(|n| n.contains(".state")));

        // Full export includes savestates
        let zip_full = build_backup_zip(&cfg, &saves, true).unwrap();
        let mut ar_full = zip::ZipArchive::new(std::io::Cursor::new(&zip_full)).unwrap();
        let full_names: Vec<String> = (0..ar_full.len())
            .map(|i| ar_full.by_index(i).unwrap().name().to_string())
            .collect();
        assert!(full_names.contains(&"Saves/gba/zelda.state0".to_string()));
        assert!(full_names.contains(&"Saves/gba/zelda.resume.state".to_string()));

        // Restore into clean target
        let dst_cfg = root.join("RestoreConfig");
        let dst_saves = root.join("RestoreSaves");
        let (rc, rs, sk) = restore_backup_zip(&zip_full, &dst_cfg, &dst_saves).unwrap();
        assert_eq!(rc, 1);
        assert_eq!(rs, 3);
        assert_eq!(sk, 0);
        assert_eq!(fs::read_to_string(dst_cfg.join("user.toml")).unwrap(), "system_volume = 72\n");
        assert_eq!(fs::read(dst_saves.join("gba/zelda.srm")).unwrap(), b"BATTERY_SAVE");

        // Reject path traversal
        let mut bad_buf = std::io::Cursor::new(Vec::new());
        {
            use std::io::Write;
            let mut zw = zip::ZipWriter::new(&mut bad_buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("Config/../../evil.txt", opts).unwrap();
            zw.write_all(b"nope").unwrap();
            zw.finish().unwrap();
        }
        assert!(restore_backup_zip(&bad_buf.into_inner(), &dst_cfg, &dst_saves).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hotkey_studio_html_and_capture_endpoint_smoke() {
        let html = serve_index_html();
        assert!(html.contains("id=\"hotkey-studio\""), "missing hotkey-studio mount");
        assert!(html.contains("/api/prefs/hotkeys/capture"), "missing capture endpoint call");
        assert!(
            !html.contains("__POCKET_AIS_DUAL_B64__"),
            "pocket_ais_dual.b64 placeholder was not substituted"
        );
        assert!(
            html.contains("data:image/webp;base64,UklGRt4bAABXRUJQVlA4INIb"),
            "missing verified Pocket AIS dual-view WebP data URI"
        );

        let root = std::env::temp_dir().join(format!(
            "fluxui_web_hk_cap_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let base_plat = root.join("platforms.toml");
        fs::write(&base_plat, "platforms = []\n").unwrap();

        let ctx = WebServerContext {
            version: "0.1.0-test".into(),
            reload_seq: Arc::new(AtomicU64::new(0)),
            user_prefs_path: root.join("user.toml"),
            play_stats_path: root.join("play_stats.toml"),
            wallpapers_dir: root.join("Wallpapers"),
            fonts_dir: root.join("Fonts"),
            platforms_overlay_dir: root.join("platforms.d"),
            base_platforms_path: base_plat,
            themes_root: root.join("themes"),
            mods_roots: vec![root.join("Mods")],
            games_dir: root.join("Games"),
            cloud_config_path: root.join("cloud_sync.toml"),
            saves_dir: root.join("Saves"),
            bezels_dir: root.join("Bezels"),
            cheats_dir: root.join("Cheats"),
            suspended_game: Arc::new(Mutex::new(None)),
            active_platform: Arc::new(Mutex::new(None)),
            debug_screenshot: None,
            debug_input_tx: None,
            net_services: None,
            netplay: NetplayManager::new(),
        };

        let handle = spawn_server_bind(ctx, "127.0.0.1:0").expect("spawn web server");
        let cap_port = handle.port;
        let cap_thread = thread::spawn(move || {
            http_call(
                cap_port,
                "POST",
                "/api/prefs/hotkeys/capture",
                &[("Content-Type", "application/json")],
                br#"{"timeout_ms":600}"#,
            )
        });
        thread::sleep(Duration::from_millis(60));
        let t0 = std::time::Instant::now();
        let (st_code, st_body) = http_call(handle.port, "GET", "/api/status", &[], &[]);
        let st_elapsed = t0.elapsed();
        assert_eq!(st_code, 200, "concurrent /api/status failed: {st_body}");
        assert!(
            st_elapsed < Duration::from_millis(300),
            "/api/status blocked by capture worker: {st_elapsed:?}"
        );

        let (code, body) = cap_thread.join().expect("capture thread panicked");
        assert_eq!(code, 200, "capture endpoint failed: {body}");
        let val: serde_json::Value = serde_json::from_str(&body).expect("valid json");
        let status = val.get("status").and_then(|v| v.as_str()).unwrap_or("");
        assert!(
            matches!(status, "captured" | "timeout" | "unavailable" | "busy"),
            "unexpected capture status: {body}"
        );

        drop(handle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn head_root_returns_200_ok_without_body() {
        let root = std::env::temp_dir().join(format!(
            "fluxui_web_head_root_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let base_plat = root.join("platforms.toml");
        fs::write(&base_plat, "platforms = []\n").unwrap();

        let ctx = WebServerContext {
            version: "0.1.0-test".into(),
            reload_seq: Arc::new(AtomicU64::new(0)),
            user_prefs_path: root.join("user.toml"),
            play_stats_path: root.join("play_stats.toml"),
            wallpapers_dir: root.join("Wallpapers"),
            fonts_dir: root.join("Fonts"),
            platforms_overlay_dir: root.join("platforms.d"),
            base_platforms_path: base_plat,
            themes_root: root.join("themes"),
            mods_roots: vec![root.join("Mods")],
            games_dir: root.join("Games"),
            cloud_config_path: root.join("cloud_sync.toml"),
            saves_dir: root.join("Saves"),
            bezels_dir: root.join("Bezels"),
            cheats_dir: root.join("Cheats"),
            suspended_game: Arc::new(Mutex::new(None)),
            active_platform: Arc::new(Mutex::new(None)),
            debug_screenshot: None,
            debug_input_tx: None,
            net_services: None,
            netplay: NetplayManager::new(),
        };

        let handle = spawn_server_bind(ctx, "127.0.0.1:0").expect("spawn web server");
        let (code, body) = http_call_bytes(handle.port, "HEAD", "/", &[], &[]);
        assert_eq!(code, 200, "HEAD / should return 200 OK");
        assert!(body.is_empty(), "HEAD / must not return a response body");

        drop(handle);
        let _ = fs::remove_dir_all(&root);
    }
}

fn is_savestate_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains(".state") || lower.ends_with(".undo")
}

fn walk_add_to_zip<W: std::io::Write + std::io::Seek>(
    zw: &mut zip::ZipWriter<W>,
    base_dir: &Path,
    cur_dir: &Path,
    zip_prefix: &str,
    skip_states: bool,
) -> Result<(), String> {
    let Ok(rd) = fs::read_dir(cur_dir) else {
        return Ok(());
    };
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for ent in rd.flatten() {
        let p = ent.path();
        let fname = ent.file_name().to_string_lossy().to_string();
        if fname.starts_with('.') || fname.ends_with(".tmp") || fname == "collections_tmp" {
            continue;
        }
        if p.is_dir() {
            walk_add_to_zip(zw, base_dir, &p, zip_prefix, skip_states)?;
        } else if p.is_file() {
            if skip_states && is_savestate_filename(&fname) {
                continue;
            }
            let Ok(rel) = p.strip_prefix(base_dir) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let entry_name = format!("{zip_prefix}/{rel_str}");
            if let Ok(data) = fs::read(&p) {
                use std::io::Write;
                zw.start_file(entry_name, opts)
                    .map_err(|e| format!("zip start_file: {e}"))?;
                zw.write_all(&data)
                    .map_err(|e| format!("zip write: {e}"))?;
            }
        }
    }
    Ok(())
}

fn build_backup_zip(
    config_dir: &Path,
    saves_dir: &Path,
    include_states: bool,
) -> Result<Vec<u8>, String> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        walk_add_to_zip(&mut zw, config_dir, config_dir, "Config", false)?;
        walk_add_to_zip(&mut zw, saves_dir, saves_dir, "Saves", !include_states)?;
        zw.finish().map_err(|e| format!("zip finish: {e}"))?;
    }
    Ok(buf.into_inner())
}

fn validate_safe_rel_path(rel: &str) -> Result<PathBuf, String> {
    if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') {
        return Err(format!("invalid archive path: {rel}"));
    }
    let mut out = PathBuf::new();
    for comp in Path::new(rel).components() {
        match comp {
            std::path::Component::Normal(c) => out.push(c),
            _ => return Err(format!("unsafe archive path: {rel}")),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(format!("empty archive path: {rel}"));
    }
    Ok(out)
}

fn restore_backup_zip(
    zip_bytes: &[u8],
    config_dir: &Path,
    saves_dir: &Path,
) -> Result<(usize, usize, usize), String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes))
        .map_err(|e| format!("invalid zip archive: {e}"))?;
    let mut restored_config = 0usize;
    let mut restored_saves = 0usize;
    let mut skipped = 0usize;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("zip entry error: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let raw_name = entry.name().to_string();
        if raw_name.contains("..") || raw_name.starts_with('/') || raw_name.contains('\\') {
            return Err(format!("unsafe path in backup zip: {raw_name}"));
        }
        let (target_root, rel_str, is_cfg) = if let Some(rest) = raw_name.strip_prefix("Config/") {
            (config_dir, rest, true)
        } else if let Some(rest) = raw_name.strip_prefix("Saves/") {
            (saves_dir, rest, false)
        } else {
            skipped += 1;
            continue;
        };
        let safe_rel = validate_safe_rel_path(rel_str)?;
        let dest = target_root.join(safe_rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
        }
        let mut data = Vec::new();
        entry
            .read_to_end(&mut data)
            .map_err(|e| format!("read zip entry {raw_name}: {e}"))?;
        let mut tmp_os = dest.as_os_str().to_os_string();
        tmp_os.push(".bak_tmp");
        let tmp_path = PathBuf::from(tmp_os);
        fs::write(&tmp_path, &data)
            .map_err(|e| format!("write {}: {e}", tmp_path.display()))?;
        fs::rename(&tmp_path, &dest).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("rename {}: {e}", dest.display())
        })?;
        if is_cfg {
            restored_config += 1;
        } else {
            restored_saves += 1;
        }
    }
    Ok((restored_config, restored_saves, skipped))
}
