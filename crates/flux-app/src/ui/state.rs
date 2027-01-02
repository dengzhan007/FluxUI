//! UI application state, category tabs, non-blocking LED pulse state machine,
//! folder browse projection, cross-platform search, START quick modal, manual cloud sync
//! overlay, and deterministic snapshot library builder.

use super::details::GameDetailState;
use super::guide::GuideReaderState;
use super::menu::{PowerMenuState, SysMenuState};
use super::page_fx::{PageTransitionFrame, PageTransitionState, TransitionAxis};
use super::hwctrl::{UsbOtgMode, apply_usb_otg_mode, read_usb_otg_mode};
use super::sysinfo::{
    AudioOutputRoute, apply_audio_route_and_volume_async, apply_rk817_volume_async,
    detect_audio_output_route, read_rk817_volume, resolve_output_volume_on_switch,
};
use crate::canvas::{
    Canvas, DecodedImage, extract_dominant_color, load_image, load_png, parse_hex_color,
};
use flux_core::{
    GameEntry, PlayStatsStore, PlatformCatalog, PlatformCategory, PlatformDef, PlatformLibrary,
    default_play_stats_path, find_platform_dir, game_rel_dir, load_library_cache, match_score,
    now_unix_secs, save_library_cache, scan_library,
};
use flux_led::{LedClient, nearest_led_color};
use flux_mod::{
    AccentColorMode, AnimationSpeed, BlueLightFilter, BrowseMode, DiscoveredCoreMod, LedBgmMode,
    LedColorSource, LedEffect, ListStyle, LoadedTheme, ThemeScheme, UserPrefs,
    cycle_led_custom_color,
    default_fonts_dir, default_mods_roots,
    default_wallpapers_dir, discover_all_core_mods, discover_fonts, discover_themes_in_roots,
    BUILTIN_ALT_CORE_MOD_ID,
    discover_wallpapers,
};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const COVER_QUEUE_HIGH_CAP: usize = 12;
const COVER_QUEUE_LOW_CAP: usize = 6;
const COVER_DECODE_WORKERS: usize = 2;
const COVER_MAX_DIM: usize = 400;
const COVER_PREFETCH_SETTLE_MS: u64 = 100;
const COVER_DISK_WRITE_SETTLE_MS: u64 = 1500;
const COVER_DISK_CACHE_HEAD: usize = 32;
const COVER_DISK_CACHE_MAGIC_V2: u32 = 0x4643_3032; // "FC02" (max_dim=400, RGB565 for opaque / ARGB32 for alpha)
const COVER_DISK_CACHE_FLAG_OPAQUE: u32 = 1 << 0;
const COVER_DISK_CACHE_FLAG_RGB565: u32 = 1 << 1;
const COVER_DISK_CACHE_MAX_FILES: usize = 256;
const COVER_DISK_CACHE_PRUNE_TO: usize = 200;

fn cover_fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn cover_disk_cache_path(cache_dir: &Path, src: &Path) -> PathBuf {
    let hash = cover_fnv1a64(src.to_string_lossy().as_bytes());
    cache_dir.join(format!("{hash:016x}.rgba"))
}

fn cover_src_stamp(src: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(src).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    Some((meta.len(), mtime))
}

#[inline]
fn argb_to_rgb565(px: u32) -> u16 {
    let r = ((px >> 16) & 0xFF) as u16;
    let g = ((px >> 8) & 0xFF) as u16;
    let b = (px & 0xFF) as u16;
    ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3)
}

#[inline]
fn rgb565_to_argb(c: u16) -> u32 {
    let r5 = ((c >> 11) & 0x1F) as u32;
    let g6 = ((c >> 5) & 0x3F) as u32;
    let b5 = (c & 0x1F) as u32;
    let r = (r5 << 3) | (r5 >> 2);
    let g = (g6 << 2) | (g6 >> 4);
    let b = (b5 << 3) | (b5 >> 2);
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

fn read_cover_disk_cache(
    cache_dir: &Path,
    src: &Path,
    stamp: (u64, u64),
) -> Option<Option<DecodedImage>> {
    let bytes = std::fs::read(cover_disk_cache_path(cache_dir, src)).ok()?;
    if bytes.len() < COVER_DISK_CACHE_HEAD {
        return None;
    }
    let len = u64::from_le_bytes(bytes[0..8].try_into().ok()?);
    let mtime = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
    let w = u32::from_le_bytes(bytes[16..20].try_into().ok()?) as usize;
    let h = u32::from_le_bytes(bytes[20..24].try_into().ok()?) as usize;
    let flags = u32::from_le_bytes(bytes[24..28].try_into().ok()?);
    let magic = u32::from_le_bytes(bytes[28..32].try_into().ok()?);
    if (len, mtime) != stamp || magic != COVER_DISK_CACHE_MAGIC_V2 {
        return None;
    }
    if w == 0 && h == 0 {
        return (bytes.len() == COVER_DISK_CACHE_HEAD).then_some(None);
    }
    if w > COVER_MAX_DIM || h > COVER_MAX_DIM {
        return None;
    }
    let pixel_count = w.checked_mul(h)?;
    let is_rgb565 = (flags & COVER_DISK_CACHE_FLAG_RGB565) != 0;
    let expected_body = pixel_count.checked_mul(if is_rgb565 { 2 } else { 4 })?;
    if bytes.len() != COVER_DISK_CACHE_HEAD + expected_body {
        return None;
    }
    let mut pixels = Vec::with_capacity(pixel_count);
    if is_rgb565 {
        for chunk in bytes[COVER_DISK_CACHE_HEAD..].chunks_exact(2) {
            pixels.push(rgb565_to_argb(u16::from_le_bytes([chunk[0], chunk[1]])));
        }
    } else {
        for chunk in bytes[COVER_DISK_CACHE_HEAD..].chunks_exact(4) {
            pixels.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
    }
    Some(Some(DecodedImage {
        width: w,
        height: h,
        pixels,
        is_opaque: (flags & COVER_DISK_CACHE_FLAG_OPAQUE) != 0 || is_rgb565,
    }))
}

fn prune_cover_disk_cache_if_needed(cache_dir: &Path, max_files: usize, prune_to: usize) {
    let Ok(entries) = std::fs::read_dir(cache_dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for ent in entries.flatten() {
        let p = ent.path();
        if p.extension().and_then(|e| e.to_str()) == Some("tmp") {
            let _ = std::fs::remove_file(&p);
            continue;
        }
        if p.extension().and_then(|e| e.to_str()) == Some("rgba") {
            let mtime = ent
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            files.push((mtime, p));
        }
    }
    if files.len() <= max_files {
        return;
    }
    files.sort_by_key(|(mtime, _)| *mtime);
    let drop_count = files.len().saturating_sub(prune_to);
    for (_, path) in files.into_iter().take(drop_count) {
        let _ = std::fs::remove_file(path);
    }
}

fn write_cover_disk_cache(
    cache_dir: &Path,
    src: &Path,
    stamp: (u64, u64),
    decoded: Option<&DecodedImage>,
) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    if std::fs::create_dir_all(cache_dir).is_err() {
        return;
    }
    let (w, h, flags, body_len, use_rgb565) = match decoded {
        Some(img) if img.is_opaque => (
            img.width as u32,
            img.height as u32,
            COVER_DISK_CACHE_FLAG_OPAQUE | COVER_DISK_CACHE_FLAG_RGB565,
            img.pixels.len() * 2,
            true,
        ),
        Some(img) => (
            img.width as u32,
            img.height as u32,
            0u32,
            img.pixels.len() * 4,
            false,
        ),
        None => (0u32, 0u32, 0u32, 0usize, false),
    };
    let mut bytes = Vec::with_capacity(COVER_DISK_CACHE_HEAD + body_len);
    bytes.extend_from_slice(&stamp.0.to_le_bytes());
    bytes.extend_from_slice(&stamp.1.to_le_bytes());
    bytes.extend_from_slice(&w.to_le_bytes());
    bytes.extend_from_slice(&h.to_le_bytes());
    bytes.extend_from_slice(&flags.to_le_bytes());
    bytes.extend_from_slice(&COVER_DISK_CACHE_MAGIC_V2.to_le_bytes());
    if let Some(img) = decoded {
        if use_rgb565 {
            for &px in &img.pixels {
                bytes.extend_from_slice(&argb_to_rgb565(px).to_le_bytes());
            }
        } else {
            for &px in &img.pixels {
                bytes.extend_from_slice(&px.to_le_bytes());
            }
        }
    }
    let final_path = cover_disk_cache_path(cache_dir, src);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = cache_dir.join(format!(
        "{:016x}.{}.{}.tmp",
        cover_fnv1a64(src.to_string_lossy().as_bytes()),
        std::process::id(),
        seq
    ));
    if std::fs::write(&tmp_path, &bytes).is_ok() {
        if std::fs::rename(&tmp_path, &final_path).is_err() {
            let _ = std::fs::remove_file(&tmp_path);
        } else if seq % 16 == 0 {
            prune_cover_disk_cache_if_needed(
                cache_dir,
                COVER_DISK_CACHE_MAX_FILES,
                COVER_DISK_CACHE_PRUNE_TO,
            );
        }
    }
}

/// Read-only cover loader used by decode workers: hits the on-disk RGB565/ARGB32 cache
/// when present, otherwise decodes PNG/JPEG in RAM without writing back to TF card during
/// fast scrolling (disk writes happen strictly on a separate settled-only writer thread).
fn load_cover_read_only(src: &Path, cache_dir: Option<&Path>) -> (Option<DecodedImage>, bool) {
    if let Some(dir) = cache_dir {
        if let Some(stamp) = cover_src_stamp(src) {
            if let Some(cached) = read_cover_disk_cache(dir, src, stamp) {
                return (cached, true);
            }
        }
    }
    let decoded = load_image(src).map(|img| img.downscale_max_dim(COVER_MAX_DIM));
    (decoded, false)
}

struct CoverDiskWriteJob {
    cache_dir: PathBuf,
    src: PathBuf,
    decoded: Option<DecodedImage>,
}

#[derive(Default)]
struct CoverDiskWriteState {
    pending: Option<CoverDiskWriteJob>,
    paused: bool,
    closed: bool,
}

/// Single ultra-low-priority (`nice +15`) background writer that persists at most one
/// settled cover at a time so rapid scrolling and game launch/exit never contend with
/// slow TF-card (`vfat`) writeback queues.
struct CoverDiskWriterHandle {
    shared: Arc<(Mutex<CoverDiskWriteState>, Condvar)>,
}

impl CoverDiskWriterHandle {
    fn spawn() -> Option<Self> {
        let shared = Arc::new((Mutex::new(CoverDiskWriteState::default()), Condvar::new()));
        let worker_shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("fluxui-cover-wr".to_string())
            .spawn(move || {
                #[cfg(target_os = "linux")]
                unsafe {
                    let _ = libc::setpriority(libc::PRIO_PROCESS, 0, 15);
                }
                loop {
                    let job = {
                        let (lock, cv) = &*worker_shared;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        while !guard.closed && (guard.paused || guard.pending.is_none()) {
                            guard = match cv.wait(guard) {
                                Ok(g) => g,
                                Err(p) => p.into_inner(),
                            };
                        }
                        if guard.closed {
                            return;
                        }
                        guard.pending.take()
                    };
                    if let Some(job) = job {
                        if let Some(stamp) = cover_src_stamp(&job.src) {
                            write_cover_disk_cache(
                                &job.cache_dir,
                                &job.src,
                                stamp,
                                job.decoded.as_ref(),
                            );
                        }
                    }
                }
            })
            .ok()?;
        Some(Self { shared })
    }

    fn set_paused(&self, paused: bool) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.paused = paused;
            if paused {
                guard.pending = None;
            } else {
                cv.notify_one();
            }
        }
    }

    fn submit(&self, job: CoverDiskWriteJob) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            if !guard.closed && !guard.paused {
                guard.pending = Some(job);
                cv.notify_one();
            }
        }
    }
}

impl Drop for CoverDiskWriterHandle {
    fn drop(&mut self) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.closed = true;
            guard.pending = None;
            cv.notify_all();
        }
    }
}

#[derive(Default)]
struct CoverDecodeQueue {
    high: VecDeque<PathBuf>,
    low: VecDeque<PathBuf>,
    generation: u64,
    closed: bool,
}

impl CoverDecodeQueue {
    fn clear(&mut self) {
        self.high.clear();
        self.low.clear();
    }

    fn drain_queued(&mut self) -> Vec<PathBuf> {
        let mut drained = Vec::with_capacity(self.high.len() + self.low.len());
        drained.extend(self.high.drain(..));
        drained.extend(self.low.drain(..));
        drained
    }

    fn push(&mut self, path: PathBuf, high_priority: bool) -> Option<PathBuf> {
        if high_priority {
            if let Some(pos) = self.high.iter().position(|p| p == &path) {
                self.high.remove(pos);
            }
            if let Some(pos) = self.low.iter().position(|p| p == &path) {
                self.low.remove(pos);
            }
            let evicted = if self.high.len() >= COVER_QUEUE_HIGH_CAP {
                self.high.pop_front()
            } else {
                None
            };
            self.high.push_back(path);
            evicted
        } else {
            if self.high.iter().any(|p| p == &path) || self.low.iter().any(|p| p == &path) {
                return None;
            }
            let evicted = if self.low.len() >= COVER_QUEUE_LOW_CAP {
                self.low.pop_front()
            } else {
                None
            };
            self.low.push_back(path);
            evicted
        }
    }

    fn promote_to_high(&mut self, path: &Path) -> (bool, Option<PathBuf>) {
        if let Some(pos) = self.low.iter().position(|p| p == path) {
            if let Some(item) = self.low.remove(pos) {
                let evicted = if self.high.len() >= COVER_QUEUE_HIGH_CAP {
                    self.high.pop_front()
                } else {
                    None
                };
                self.high.push_back(item);
                return (true, evicted);
            }
        } else if let Some(pos) = self.high.iter().position(|p| p == path) {
            if let Some(item) = self.high.remove(pos) {
                self.high.push_back(item);
                return (true, None);
            }
        }
        (false, None)
    }

    fn pop_next(&mut self) -> Option<PathBuf> {
        self.high.pop_back().or_else(|| self.low.pop_front())
    }
}

struct CoverWorkerHandle {
    shared: Arc<(Mutex<CoverDecodeQueue>, Condvar)>,
}

impl CoverWorkerHandle {
    fn new(shared: Arc<(Mutex<CoverDecodeQueue>, Condvar)>) -> Self {
        Self { shared }
    }

    fn requeue_clear(&self, generation: u64) {
        let (lock, _) = &*self.shared;
        if let Ok(mut q) = lock.lock() {
            q.generation = generation;
            q.clear();
        }
    }

    fn drain_queued(&self) -> Vec<PathBuf> {
        let (lock, _) = &*self.shared;
        if let Ok(mut q) = lock.lock() {
            q.drain_queued()
        } else {
            Vec::new()
        }
    }

    fn enqueue(&self, path: PathBuf, high_priority: bool) -> (bool, Option<PathBuf>) {
        let (lock, cv) = &*self.shared;
        let Ok(mut q) = lock.lock() else {
            return (false, None);
        };
        if q.closed {
            return (false, None);
        }
        let evicted = q.push(path, high_priority);
        cv.notify_one();
        (true, evicted)
    }

    fn promote_to_high(&self, path: &Path) -> (bool, Option<PathBuf>) {
        let (lock, cv) = &*self.shared;
        let Ok(mut q) = lock.lock() else {
            return (false, None);
        };
        if q.closed {
            return (false, None);
        }
        let (promoted, evicted) = q.promote_to_high(path);
        if promoted {
            cv.notify_one();
        }
        (promoted, evicted)
    }
}

impl Drop for CoverWorkerHandle {
    fn drop(&mut self) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut q) = lock.lock() {
            q.closed = true;
            q.clear();
            cv.notify_all();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CategoryTab {
    All,
    Recent,
    Favorite,
    Handheld,
    CartConsole,
    DiscConsole,
    Arcade,
    Ports,
}

impl CategoryTab {
    pub const ALL: [CategoryTab; 8] = [
        CategoryTab::All,
        CategoryTab::Recent,
        CategoryTab::Favorite,
        CategoryTab::Handheld,
        CategoryTab::CartConsole,
        CategoryTab::DiscConsole,
        CategoryTab::Arcade,
        CategoryTab::Ports,
    ];

    pub fn visible_tabs(show_recent: bool) -> Vec<CategoryTab> {
        Self::ALL
            .iter()
            .copied()
            .filter(|t| show_recent || *t != CategoryTab::Recent)
            .collect()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Recent => "最近",
            Self::Favorite => "收藏",
            Self::Handheld => "掌机",
            Self::CartConsole => "卡带",
            Self::DiscConsole => "光盘",
            Self::Arcade => "街机",
            Self::Ports => "移植",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Recent => "recent",
            Self::Favorite => "favorite",
            Self::Handheld => "handheld",
            Self::CartConsole => "cart_console",
            Self::DiscConsole => "disc_console",
            Self::Arcade => "arcade",
            Self::Ports => "ports",
        }
    }

    pub fn from_key(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Some(Self::All),
            "recent" => Some(Self::Recent),
            "favorite" => Some(Self::Favorite),
            "handheld" => Some(Self::Handheld),
            "cart_console" => Some(Self::CartConsole),
            "disc_console" => Some(Self::DiscConsole),
            "arcade" | "arcade_ports" => Some(Self::Arcade),
            "ports" => Some(Self::Ports),
            _ => None,
        }
    }

    pub fn matches(self, cat: PlatformCategory) -> bool {
        match self {
            Self::All => true,
            Self::Recent | Self::Favorite => false,
            Self::Handheld => cat == PlatformCategory::Handheld,
            Self::CartConsole => cat == PlatformCategory::CartConsole,
            Self::DiscConsole => cat == PlatformCategory::DiscConsole,
            Self::Arcade => cat == PlatformCategory::Arcade,
            Self::Ports => cat == PlatformCategory::Ports,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ActiveGameRow {
    pub platform: PlatformDef,
    pub game: GameEntry,
}

#[derive(Debug, Clone)]
pub enum BrowseItem {
    Folder {
        name: String,
        rel_path: String,
        game_count: usize,
    },
    Game(ActiveGameRow),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchFocus {
    Keyboard,
    Results,
}

#[derive(Debug, Clone)]
pub struct SearchModalState {
    pub query: String,
    pub osk_row: usize,
    pub osk_col: usize,
    pub focus: SearchFocus,
    pub result_idx: usize,
    pub upper: bool,
    pub symbols: bool,
    pub prev_case_upper: bool,
}

impl SearchModalState {
    pub fn new() -> Self {
        Self {
            query: String::new(),
            osk_row: 1,
            osk_col: 0,
            focus: SearchFocus::Keyboard,
            result_idx: 0,
            upper: false,
            symbols: false,
            prev_case_upper: false,
        }
    }

    /// `Y` shortcut: toggle lowercase <-> uppercase (exits symbol page if active).
    pub fn toggle_case(&mut self) {
        if self.symbols {
            self.symbols = false;
            self.upper = !self.prev_case_upper;
        } else {
            self.upper = !self.upper;
        }
        self.prev_case_upper = self.upper;
    }

    /// `X` shortcut: toggle letters <-> symbols while remembering prior case.
    pub fn toggle_symbols(&mut self) {
        if self.symbols {
            self.symbols = false;
            self.upper = self.prev_case_upper;
        } else {
            self.prev_case_upper = self.upper;
            self.symbols = true;
        }
    }

    pub fn mode_label(&self) -> &'static str {
        if self.symbols {
            "!@#"
        } else if self.upper {
            "ABC"
        } else {
            "abc"
        }
    }

    pub fn rows(&self) -> [&'static [&'static str]; 5] {
        if self.symbols {
            [
                &["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"],
                &["!", "@", "#", "$", "%", "^", "&", "*", "(", ")"],
                &["-", "_", "=", "+", "[", "]", "{", "}", "/", "?"],
                &[".", ",", ":", ";", "'", "\"", "~"],
                &["空格", "退格", "清空", "结果"],
            ]
        } else if self.upper {
            [
                &["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"],
                &["Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P"],
                &["A", "S", "D", "F", "G", "H", "J", "K", "L"],
                &["Z", "X", "C", "V", "B", "N", "M"],
                &["空格", "退格", "清空", "结果"],
            ]
        } else {
            [
                &["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"],
                &["q", "w", "e", "r", "t", "y", "u", "i", "o", "p"],
                &["a", "s", "d", "f", "g", "h", "j", "k", "l"],
                &["z", "x", "c", "v", "b", "n", "m"],
                &["空格", "退格", "清空", "结果"],
            ]
        }
    }
}

impl Default for SearchModalState {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscOption {
    pub label: String,
    pub rom_path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct DiscSelectState {
    pub platform: PlatformDef,
    pub game: GameEntry,
    pub options: Vec<DiscOption>,
    pub selected_idx: usize,
}

/// Smooth cubic ease-out (`0 -> 1`, zero overshoot).
#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// Unified lightweight popup entrance & exit animation for menus, modals, and sub-pages.
/// Runs with zero allocations and stops ticking as soon as settled (`0%` idle CPU).
#[derive(Debug, Clone)]
pub struct PopupAnim {
    started_at: Option<Instant>,
    pub max_slide_px: i32,
    exiting: bool,
}

impl Default for PopupAnim {
    fn default() -> Self {
        Self {
            started_at: None,
            max_slide_px: 28,
            exiting: false,
        }
    }
}

impl PopupAnim {
    pub fn with_slide(max_slide_px: i32) -> Self {
        Self {
            started_at: None,
            max_slide_px,
            exiting: false,
        }
    }

    pub fn set_slide_px(&mut self, max_slide_px: i32) {
        self.max_slide_px = max_slide_px;
    }

    pub fn trigger(&mut self, now: Instant) {
        self.started_at = Some(now);
        self.exiting = false;
    }

    pub fn trigger_exit(&mut self, now: Instant) {
        self.started_at = Some(now);
        self.exiting = true;
    }

    pub fn clear(&mut self) {
        self.started_at = None;
        self.exiting = false;
    }

    pub fn duration_ms(speed: AnimationSpeed, ingame: bool) -> u64 {
        match (speed, ingame) {
            (AnimationSpeed::Off, _) => 0,
            (AnimationSpeed::Fast, false) => 120,
            (AnimationSpeed::Fast, true) => 110,
            (AnimationSpeed::Full, false) => 280,
            (AnimationSpeed::Full, true) => 250,
        }
    }

    pub fn exit_duration_ms(speed: AnimationSpeed, ingame: bool) -> u64 {
        match (speed, ingame) {
            (AnimationSpeed::Off, _) => 0,
            (AnimationSpeed::Fast, false) => 90,
            (AnimationSpeed::Fast, true) => 85,
            (AnimationSpeed::Full, false) => 180,
            (AnimationSpeed::Full, true) => 160,
        }
    }

    /// Returns `(eased_alpha, offset_y_px, still_animating)` for the current timestamp.
    pub fn sample(&self, now: Instant, speed: AnimationSpeed, ingame: bool) -> (f32, i32, bool) {
        let Some(started) = self.started_at else {
            return (1.0, 0, false);
        };
        if self.exiting {
            let dur_ms = Self::exit_duration_ms(speed, ingame);
            if dur_ms == 0 {
                return (0.0, self.max_slide_px, false);
            }
            let elapsed_ms = now.saturating_duration_since(started).as_secs_f32() * 1000.0;
            let raw_t = (elapsed_ms / dur_ms as f32).clamp(0.0, 1.0);
            let eased = ease_out_cubic(raw_t);
            let alpha = 1.0 - eased;
            let dy = (eased * self.max_slide_px as f32).round() as i32;
            return (alpha, dy, raw_t < 1.0);
        }
        let dur_ms = Self::duration_ms(speed, ingame);
        if dur_ms == 0 {
            return (1.0, 0, false);
        }
        let elapsed_ms = now.saturating_duration_since(started).as_secs_f32() * 1000.0;
        let raw_t = (elapsed_ms / dur_ms as f32).clamp(0.0, 1.0);
        let eased = ease_out_cubic(raw_t);
        let dy = ((1.0 - eased) * self.max_slide_px as f32).round() as i32;
        (eased, dy, raw_t < 1.0)
    }

    pub fn is_active(&self, now: Instant, speed: AnimationSpeed, ingame: bool) -> bool {
        self.sample(now, speed, ingame).2
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OsdPhase {
    Hidden,
    Entering,
    Holding,
    Exiting,
}

/// Unified animated OSD pill state (Volume & Brightness) with:
/// - slide-down fade-in (`-18px -> 0px`, `130/80/0 ms`)
/// - repeated-press hold reset without replaying entrance (reversing exit fade cleanly)
/// - smooth bar-fill lerp toward target value (~70 ms settle)
/// - slide-up fade-out (`0px -> -14px`, `160/90/0 ms`) followed by clean idle state
#[derive(Debug, Clone)]
pub struct OsdAnim {
    phase: OsdPhase,
    phase_started_at: Instant,
    hold_until: Instant,
    pub target_val: u8,
    pub display_val: f32,
    alpha_at_phase_start: f32,
}

impl Default for OsdAnim {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            phase: OsdPhase::Hidden,
            phase_started_at: now,
            hold_until: now,
            target_val: 0,
            display_val: 0.0,
            alpha_at_phase_start: 0.0,
        }
    }
}

impl OsdAnim {
    pub const HOLD_MS: u64 = 1600;

    pub fn enter_ms(speed: AnimationSpeed) -> u64 {
        match speed {
            AnimationSpeed::Off => 0,
            AnimationSpeed::Fast => 105,
            AnimationSpeed::Full => 220,
        }
    }

    pub fn exit_ms(speed: AnimationSpeed) -> u64 {
        match speed {
            AnimationSpeed::Off => 0,
            AnimationSpeed::Fast => 115,
            AnimationSpeed::Full => 240,
        }
    }

    pub fn show(&mut self, value: u8, now: Instant, speed: AnimationSpeed) {
        let val = value.min(100);
        let cur_alpha = self.current_alpha(now, speed);
        self.target_val = val;
        self.hold_until = now + Duration::from_millis(Self::HOLD_MS);

        match self.phase {
            OsdPhase::Hidden => {
                self.display_val = val as f32;
                if Self::enter_ms(speed) == 0 {
                    self.phase = OsdPhase::Holding;
                    self.alpha_at_phase_start = 1.0;
                } else {
                    self.phase = OsdPhase::Entering;
                    self.alpha_at_phase_start = 0.0;
                }
                self.phase_started_at = now;
            }
            OsdPhase::Entering | OsdPhase::Holding => {
                // Do not replay entrance on rapid repeat; just reset hold timer.
                if speed == AnimationSpeed::Off {
                    self.display_val = val as f32;
                    self.phase = OsdPhase::Holding;
                    self.alpha_at_phase_start = 1.0;
                }
            }
            OsdPhase::Exiting => {
                // Smoothly reverse fade-out back to visible.
                if Self::enter_ms(speed) == 0 {
                    self.phase = OsdPhase::Holding;
                    self.alpha_at_phase_start = 1.0;
                } else {
                    self.phase = OsdPhase::Entering;
                    self.alpha_at_phase_start = cur_alpha;
                }
                self.phase_started_at = now;
            }
        }
    }

    pub fn is_visible(&self) -> bool {
        self.phase != OsdPhase::Hidden
    }

    pub fn current_alpha(&self, now: Instant, speed: AnimationSpeed) -> f32 {
        match self.phase {
            OsdPhase::Hidden => 0.0,
            OsdPhase::Holding => 1.0,
            OsdPhase::Entering => {
                let dur = Self::enter_ms(speed);
                if dur == 0 {
                    1.0
                } else {
                    let t = ((now.saturating_duration_since(self.phase_started_at).as_secs_f32()
                        * 1000.0)
                        / dur as f32)
                        .clamp(0.0, 1.0);
                    let e = ease_out_cubic(t);
                    self.alpha_at_phase_start + (1.0 - self.alpha_at_phase_start) * e
                }
            }
            OsdPhase::Exiting => {
                let dur = Self::exit_ms(speed);
                if dur == 0 {
                    0.0
                } else {
                    let t = ((now.saturating_duration_since(self.phase_started_at).as_secs_f32()
                        * 1000.0)
                        / dur as f32)
                        .clamp(0.0, 1.0);
                    let e = ease_out_cubic(t);
                    self.alpha_at_phase_start * (1.0 - e)
                }
            }
        }
    }

    /// Advance animation state and bar-fill lerp.
    /// Returns `Some((alpha, offset_y, bar_pct, animating))` while visible, or `None` when hidden.
    /// `animating` is `true` only while entering, exiting, or lerping the bar fill (`false` during steady hold).
    pub fn tick(&mut self, now: Instant, dt_secs: f32, speed: AnimationSpeed) -> Option<(f32, i32, f32, bool)> {
        if self.phase == OsdPhase::Hidden {
            return None;
        }
        // Smooth bar-fill lerp (~70ms settle)
        let mut bar_moving = false;
        let target_f = self.target_val as f32;
        if speed == AnimationSpeed::Off {
            self.display_val = target_f;
        } else {
            let diff = target_f - self.display_val;
            if diff.abs() > 0.25 {
                let factor = (1.0 - (-dt_secs.max(0.0) * 48.0).exp()).clamp(0.25, 1.0);
                self.display_val += diff * factor;
                bar_moving = true;
            } else {
                self.display_val = target_f;
            }
        }

        match self.phase {
            OsdPhase::Hidden => None,
            OsdPhase::Entering => {
                let dur = Self::enter_ms(speed);
                if dur == 0 {
                    self.phase = OsdPhase::Holding;
                    Some((1.0, 0, self.display_val, bar_moving))
                } else {
                    let t = ((now.saturating_duration_since(self.phase_started_at).as_secs_f32()
                        * 1000.0)
                        / dur as f32)
                        .clamp(0.0, 1.0);
                    let e = ease_out_cubic(t);
                    let alpha = self.alpha_at_phase_start + (1.0 - self.alpha_at_phase_start) * e;
                    let dy = -((1.0 - alpha) * 18.0).round() as i32;
                    if t >= 1.0 {
                        self.phase = OsdPhase::Holding;
                        self.alpha_at_phase_start = 1.0;
                    }
                    Some((alpha, dy, self.display_val, t < 1.0 || bar_moving))
                }
            }
            OsdPhase::Holding => {
                if now >= self.hold_until {
                    if Self::exit_ms(speed) == 0 {
                        self.phase = OsdPhase::Hidden;
                        None
                    } else {
                        self.phase = OsdPhase::Exiting;
                        self.phase_started_at = now;
                        self.alpha_at_phase_start = 1.0;
                        Some((1.0, 0, self.display_val, true))
                    }
                } else {
                    Some((1.0, 0, self.display_val, bar_moving))
                }
            }
            OsdPhase::Exiting => {
                let dur = Self::exit_ms(speed);
                if dur == 0 {
                    self.phase = OsdPhase::Hidden;
                    None
                } else {
                    let t = ((now.saturating_duration_since(self.phase_started_at).as_secs_f32()
                        * 1000.0)
                        / dur as f32)
                        .clamp(0.0, 1.0);
                    let e = ease_out_cubic(t);
                    let alpha = self.alpha_at_phase_start * (1.0 - e);
                    let dy = -((1.0 - alpha) * 14.0).round() as i32;
                    if t >= 1.0 {
                        self.phase = OsdPhase::Hidden;
                        None
                    } else {
                        Some((alpha, dy, self.display_val, true))
                    }
                }
            }
        }
    }

    pub fn sample(&self, now: Instant, speed: AnimationSpeed) -> Option<(f32, i32, f32)> {
        if self.phase == OsdPhase::Hidden {
            return None;
        }
        let alpha = self.current_alpha(now, speed);
        let dy = match self.phase {
            OsdPhase::Entering => -((1.0 - alpha) * 18.0).round() as i32,
            OsdPhase::Exiting => -((1.0 - alpha) * 14.0).round() as i32,
            _ => 0,
        };
        Some((alpha, dy, self.display_val))
    }

    #[allow(dead_code)]
    pub fn clear(&mut self) {
        self.phase = OsdPhase::Hidden;
    }
}

/// Dynamic row kind inside the `START` quick modal (current platform / current game overrides).
/// Sort and filter mode for the main game list (P1-7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GameListSort {
    #[default]
    NameAsc,
    RecentPlayed,
    MostPlayed,
    UnplayedOnly,
    FavoritesOnly,
}

impl GameListSort {
    pub fn label(self) -> &'static str {
        match self {
            Self::NameAsc => "A-Z 名称",
            Self::RecentPlayed => "最近游玩",
            Self::MostPlayed => "游玩最久",
            Self::UnplayedOnly => "仅未玩",
            Self::FavoritesOnly => "仅收藏",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::NameAsc => Self::RecentPlayed,
            Self::RecentPlayed => Self::MostPlayed,
            Self::MostPlayed => Self::UnplayedOnly,
            Self::UnplayedOnly => Self::FavoritesOnly,
            Self::FavoritesOnly => Self::NameAsc,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::NameAsc => Self::FavoritesOnly,
            Self::RecentPlayed => Self::NameAsc,
            Self::MostPlayed => Self::RecentPlayed,
            Self::UnplayedOnly => Self::MostPlayed,
            Self::FavoritesOnly => Self::UnplayedOnly,
        }
    }
}

/// One card inside the R2 Game Switcher carousel (P1-1).
#[derive(Debug, Clone)]
pub struct GameSwitcherCard {
    pub row: ActiveGameRow,
    pub thumb_path: Option<PathBuf>,
    pub has_resume_state: bool,
    pub play_seconds: u64,
    pub play_count: u32,
}

/// Full-screen Game Switcher carousel overlay state (P1-1).
#[derive(Debug, Clone)]
pub struct GameSwitcherState {
    pub cards: Vec<GameSwitcherCard>,
    pub selected_idx: usize,
}

/// One PNG screenshot entry inside the simple Screenshot Gallery (P2-2).
#[derive(Debug, Clone)]
pub struct ScreenshotItem {
    pub path: PathBuf,
    pub platform_id: String,
    pub filename: String,
    pub modified_unix: u64,
}

/// Full-screen simple Screenshot Gallery overlay state (P2-2).
#[derive(Debug, Clone)]
pub struct ScreenshotGalleryState {
    pub items: Vec<ScreenshotItem>,
    pub selected_idx: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartQuickItem {
    Core,
    PlatformPerf,
    GamePerf,
    PlatformRenderScale,
    GameRenderScale,
    PlatformFan,
    PlatformBezel,
    PlatformBios,
    ListSortFilter,
    RandomGame,
    PlayStats,
    ManualCloudSync,
}

impl StartQuickItem {
    /// Logical section heading inside the `START` quick modal.
    pub fn section_title(self, has_game: bool) -> &'static str {
        match self {
            Self::Core if has_game => "当前游戏",
            Self::GamePerf | Self::GameRenderScale => "当前游戏",
            Self::Core
            | Self::PlatformPerf
            | Self::PlatformRenderScale
            | Self::PlatformFan
            | Self::PlatformBezel
            | Self::PlatformBios => "当前平台",
            Self::ListSortFilter
            | Self::ManualCloudSync
            | Self::RandomGame
            | Self::PlayStats => "列表与快捷工具",
        }
    }
}

/// Handheld `START` quick modal on the main screen:
/// grouped into Current Game (when selected), Current Platform, and List & Tools.
#[derive(Debug, Clone)]
pub struct StartQuickModalState {
    pub platform: PlatformDef,
    pub game: Option<GameEntry>,
    pub show_bios: bool,
    pub selected_idx: usize,
    pub scroll: usize,
}

impl StartQuickModalState {
    pub const VISIBLE_ROWS: usize = 6;

    #[allow(dead_code)]
    pub fn new(platform: PlatformDef, game: Option<GameEntry>) -> Self {
        Self::new_with_bios(platform, game, false)
    }

    pub fn new_with_bios(platform: PlatformDef, game: Option<GameEntry>, show_bios: bool) -> Self {
        Self {
            platform,
            game,
            show_bios,
            selected_idx: 0,
            scroll: 0,
        }
    }

    pub fn has_render_scale(&self) -> bool {
        flux_mod::platform_supports_render_scale(&self.platform.id)
    }

    pub fn items(&self) -> Vec<StartQuickItem> {
        let mut items = Vec::with_capacity(12);
        if self.game.is_some() {
            items.push(StartQuickItem::Core);
            items.push(StartQuickItem::GamePerf);
            if self.has_render_scale() {
                items.push(StartQuickItem::GameRenderScale);
            }
            items.push(StartQuickItem::PlatformPerf);
            if self.has_render_scale() {
                items.push(StartQuickItem::PlatformRenderScale);
            }
        } else {
            items.push(StartQuickItem::Core);
            items.push(StartQuickItem::PlatformPerf);
            if self.has_render_scale() {
                items.push(StartQuickItem::PlatformRenderScale);
            }
        }
        items.push(StartQuickItem::PlatformFan);
        items.push(StartQuickItem::PlatformBezel);
        if self.show_bios {
            items.push(StartQuickItem::PlatformBios);
        }
        items.push(StartQuickItem::ListSortFilter);
        items.push(StartQuickItem::ManualCloudSync);
        items.push(StartQuickItem::RandomGame);
        items.push(StartQuickItem::PlayStats);
        items
    }

    pub fn item_count(&self) -> usize {
        self.items().len()
    }

    pub fn selected_item(&self) -> StartQuickItem {
        let items = self.items();
        items
            .get(self.selected_idx)
            .copied()
            .unwrap_or(StartQuickItem::Core)
    }

    pub fn ensure_visible(&mut self, visible_rows: usize) {
        let rows = visible_rows.max(1);
        if self.selected_idx < self.scroll {
            self.scroll = self.selected_idx;
        } else if self.selected_idx >= self.scroll + rows {
            self.scroll = self.selected_idx + 1 - rows;
        }
        let max_scroll = self.item_count().saturating_sub(rows);
        if self.scroll > max_scroll {
            self.scroll = max_scroll;
        }
    }

    pub fn move_up(&mut self) {
        let count = self.item_count();
        self.selected_idx = if self.selected_idx == 0 {
            count - 1
        } else {
            self.selected_idx - 1
        };
        self.ensure_visible(Self::VISIBLE_ROWS);
    }

    pub fn move_down(&mut self) {
        self.selected_idx = (self.selected_idx + 1) % self.item_count();
        self.ensure_visible(Self::VISIBLE_ROWS);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudSyncStage {
    Running(String),
    Done(String),
    Error(String),
}

enum CloudSyncEvent {
    Progress(String),
    Finished {
        result: Result<flux_cloud::SyncSummary, String>,
        auto_wifi_off: bool,
    },
}

/// Non-blocking handheld manual cloud sync progress & result overlay.
pub struct CloudSyncOverlayState {
    pub platform_id: String,
    pub platform_name: String,
    pub game_title: Option<String>,
    pub profile_label: String,
    pub sync_states: bool,
    pub started_at: Instant,
    pub stage: CloudSyncStage,
    rx: Option<Receiver<CloudSyncEvent>>,
}

impl CloudSyncOverlayState {
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        let mut finished = false;
        if let Some(rx) = self.rx.as_ref() {
            loop {
                match rx.try_recv() {
                    Ok(CloudSyncEvent::Progress(msg)) => {
                        self.stage = CloudSyncStage::Running(msg);
                        changed = true;
                    }
                    Ok(CloudSyncEvent::Finished {
                        result: Ok(sum),
                        auto_wifi_off,
                    }) => {
                        let mut msg = format!(
                            "同步完成：上传 {} · 下载 {} · 跳过 {}",
                            sum.uploaded, sum.downloaded, sum.skipped
                        );
                        if sum.conflicts > 0 {
                            msg.push_str(&format!(" · 冲突备份 {}", sum.conflicts));
                        }
                        if !sum.errors.is_empty() {
                            msg.push_str(&format!(" · {} 项警告", sum.errors.len()));
                        }
                        if auto_wifi_off {
                            msg.push_str(" · 已自动关闭 Wi-Fi");
                        }
                        self.stage = CloudSyncStage::Done(msg);
                        changed = true;
                        finished = true;
                        break;
                    }
                    Ok(CloudSyncEvent::Finished {
                        result: Err(mut err),
                        auto_wifi_off,
                    }) => {
                        if auto_wifi_off && !err.contains("已自动关闭 Wi-Fi") {
                            err.push_str("（已自动关闭 Wi-Fi）");
                        }
                        self.stage = CloudSyncStage::Error(err);
                        changed = true;
                        finished = true;
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.stage = CloudSyncStage::Error("云同步后台线程意外中断".to_string());
                        changed = true;
                        finished = true;
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                }
            }
        }
        if finished {
            self.rx = None;
        }
        changed
    }

    pub fn is_running(&self) -> bool {
        matches!(self.stage, CloudSyncStage::Running(_))
    }
}

/// Non-blocking 70ms brightness pulse when switching between platforms sharing an LED color.
pub struct LedPulseState {
    last_led: String,
    pulse_until: Option<Instant>,
}

impl LedPulseState {
    pub fn new(led: &LedClient, initial_color: &str) -> Self {
        led.mode(initial_color);
        Self {
            last_led: initial_color.to_string(),
            pulse_until: None,
        }
    }

    pub fn set_color(&mut self, led: &LedClient, color: &str) {
        if led.is_animated() {
            self.pulse_until = None;
            if color != self.last_led.as_str() {
                led.mode(color);
                self.last_led.clear();
                self.last_led.push_str(color);
            }
            return;
        }
        if color == self.last_led.as_str() {
            led.brightness(1);
            self.pulse_until = Some(Instant::now() + Duration::from_millis(70));
        } else {
            if self.pulse_until.take().is_some() {
                led.brightness(led.user_brightness());
            }
            led.mode(color);
            self.last_led.clear();
            self.last_led.push_str(color);
        }
    }

    pub fn sync_now(&mut self, led: &LedClient, color: &str) {
        self.pulse_until = None;
        led.mode(color);
        self.last_led.clear();
        self.last_led.push_str(color);
    }

    pub fn tick(&mut self, led: &LedClient) {
        if let Some(deadline) = self.pulse_until {
            if Instant::now() >= deadline {
                led.brightness(led.user_brightness());
                self.pulse_until = None;
            }
        }
    }
}

pub struct BgCache {
    pub theme_idx: usize,
    pub accent_argb: u32,
    pub wallpaper_version: u64,
    pub wallpaper_dim_pct: u8,
    pub pixels: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuspendedGameBadge {
    pub platform_id: String,
    pub game_title: String,
    pub rom_path: PathBuf,
    pub cover_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DynamicBgTick {
    None,
    ShaderOnly,
    AnimatedImage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BrowseCacheKey {
    category: CategoryTab,
    platform_idx: usize,
    virtual_platform_filter: Option<String>,
    current_folder: Option<String>,
    browse_mode: BrowseMode,
    game_list_sort: GameListSort,
    libraries_ptr: usize,
    libraries_len: usize,
    active_games_len: usize,
    play_stats_len: usize,
    browse_epoch: u64,
}

pub struct DeferredBootInitResult {
    pub core_mods: Vec<DiscoveredCoreMod>,
    pub cloud_config: flux_cloud::CloudSyncConfig,
    pub active_audio_output: AudioOutputRoute,
    pub hw_vol: u8,
    pub usb_otg_mode: UsbOtgMode,
    pub wallpapers: Vec<PathBuf>,
    pub fonts: Option<Vec<PathBuf>>,
    pub refreshed_libraries: Option<Vec<PlatformLibrary>>,
}

fn default_library_cache_path(games_dir: &Path) -> PathBuf {
    if let Some(dir) = std::env::var_os("FLUXUI_INSTANCE_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("library_cache.json");
        }
    }
    games_dir
        .parent()
        .map(|p| p.join(".fluxui/library_cache.json"))
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/.fluxui/library_cache.json"))
}

pub struct AppState {
    pub catalog: PlatformCatalog,
    pub libraries: Vec<PlatformLibrary>,
    pub games_dir: PathBuf,
    pub themes: Vec<LoadedTheme>,
    pub theme_idx: usize,
    pub cat_idx: usize,
    pub platform_idx: usize,
    pub game_idx: usize,
    pub game_scroll: usize,
    pub current_folder: Option<String>,
    pub virtual_platform_filter: Option<String>,
    pub search_modal: Option<SearchModalState>,
    pub game_detail: Option<GameDetailState>,
    pub guide_reader: Option<GuideReaderState>,
    pub show_grid: bool,
    pub grid_idx: usize,
    pub sys_menu: SysMenuState,
    pub power_menu: PowerMenuState,
    pub start_modal: Option<StartQuickModalState>,
    pub cloud_sync_overlay: Option<CloudSyncOverlayState>,
    pub cloud_config: flux_cloud::CloudSyncConfig,
    pub y_hold_progress: f32,
    pub info_modal: Option<(String, Vec<String>)>,
    pub about_scroll: usize,
    pub emmc_hook_modal: Option<EmmcHookModalState>,
    pub trigger_test_modal: Option<crate::sdl2::evdev::TriggerTelemetry>,
    pub bios_alert_modal: Option<BiosAlertModalState>,
    pub game_switcher: Option<GameSwitcherState>,
    pub screenshot_gallery: Option<ScreenshotGalleryState>,
    pub game_list_sort: GameListSort,
    pub emmc_hook_status: EmmcHookStatus,
    pub system_volume: u8,
    pub active_audio_output: AudioOutputRoute,
    pub usb_otg_mode: UsbOtgMode,
    pub volume_osd: Option<(u8, Instant)>,
    pub volume_osd_anim: OsdAnim,
    pub brightness_osd: Option<(u8, Instant)>,
    pub brightness_osd_anim: OsdAnim,
    pub popup_anim: PopupAnim,
    pub active_overlay_key: u16,
    pub closing_overlay_key: u16,
    pub user_prefs: UserPrefs,
    pub user_prefs_path: Option<PathBuf>,
    pub play_stats: PlayStatsStore,
    pub play_stats_path: Option<PathBuf>,
    pub core_mods: Vec<DiscoveredCoreMod>,
    pub suspended_game: Option<SuspendedGameBadge>,
    /// Single-entry cache for the highlighted game's `.resume.state` existence check (zero disk scan).
    pub selected_resume_cache: Option<(PathBuf, bool)>,
    /// Background-populated index of existing `.resume.state` files so `render()`
    /// never performs synchronous TF-card `stat()` calls on the UI thread.
    pub resume_state_index: std::sync::Arc<std::sync::RwLock<Option<HashSet<PathBuf>>>>,
    /// Debounced timestamp for flushing `last_category`/`last_platform_id` to `user.toml`
    /// without stalling rapid platform switching with synchronous TF-card writes.
    pub nav_prefs_dirty_at: Option<Instant>,
    pub disc_select: Option<DiscSelectState>,
    pub jump_osd: Option<(String, Instant)>,
    pub cover_cache: HashMap<PathBuf, Option<DecodedImage>>,
    cover_cache_lru: std::collections::VecDeque<PathBuf>,
    browse_cache: std::cell::RefCell<Option<(BrowseCacheKey, std::sync::Arc<Vec<BrowseItem>>)>>,
    browse_cache_epoch: u64,
    pub hide_selected_cover_for_launch: bool,
    cover_worker: Option<CoverWorkerHandle>,
    cover_rx: Option<Receiver<(PathBuf, u64, Option<DecodedImage>, bool)>>,
    cover_pending: HashSet<PathBuf>,
    cover_generation: u64,
    cover_nav_context: Option<(usize, usize, u64, u64)>,
    cover_nav_game_idx: Option<usize>,
    cover_prefetch_due: Option<Instant>,
    cover_disk_cache_dir: Option<PathBuf>,
    cover_disk_cached: HashSet<PathBuf>,
    cover_disk_writer: Option<CoverDiskWriterHandle>,
    cover_disk_write_due: Option<Instant>,
    cover_disk_write_paused: bool,
    pub sync_cover_decode: bool,
    pub platform_icons_dir: PathBuf,
    pub platform_icon_cache: HashMap<String, Option<DecodedImage>>,
    pub theme_asset_cache: HashMap<String, Option<DecodedImage>>,
    pub theme_phase2_warmed: bool,
    pub bg_image: Option<DecodedImage>,
    pub animated_bg: Option<crate::anim_bg::AnimatedBg>,
    pub animated_bg_frame: usize,
    pub dynamic_bg_epoch: Instant,
    pub dynamic_bg_last_tick: Instant,
    /// Monotonic clamped-dt shader clock so boot init / sleep / I/O stalls never jump `u_time`.
    pub dynamic_bg_time_secs: std::cell::Cell<f64>,
    pub dynamic_bg_last_sample: std::cell::Cell<Option<Instant>>,
    pub bg_cache: Vec<BgCache>,
    /// Cached main-UI framebuffer snapshot reused while a modal overlay is open (`(key, alpha_mode, pixels)`).
    pub modal_backdrop: Option<(u64, bool, Vec<u32>)>,
    /// Cached static `sys_menu` card + top bar chrome snapshot (`(key, pixels)`).
    pub sys_menu_chrome: Option<(u64, Vec<u32>)>,
    pub fonts_dir: PathBuf,
    pub fonts: Vec<PathBuf>,
    pub wallpapers_dir: PathBuf,
    pub wallpapers: Vec<PathBuf>,
    pub active_wallpaper_key: Option<String>,
    pub wallpaper_image: Option<DecodedImage>,
    pub wallpaper_dominant_rgb: Option<(u8, u8, u8)>,
    pub wallpaper_led_color: Option<&'static str>,
    pub wallpaper_version: u64,
    pub web_listen_addr: Option<String>,
    pub net_services: Option<std::sync::Arc<flux_web::NetServicesManager>>,
    pub netplay: flux_libretro::NetplayManager,
    pub status_msg: Option<(String, Instant)>,
    pub network_page: NetworkPage,
    pub wifi_idx: usize,
    pub wifi_saved_idx: usize,
    pub wifi_osk: Option<WifiOskState>,
    pub sleeping: bool,
    pub last_activity: Instant,
    pub cursor_y_anim: f32,
    pub carousel_offset: f32,
    pub cover_fade: f32,
    pub page_transition: Option<PageTransitionState>,
    pub page_entered_at: Instant,
    pub ui_started_at: Instant,
    pub marquee_start: Instant,
    pub marquee_active: bool,
    pub deferred_boot_init_done: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AppStateBootTiming {
    pub scan_ms: u64,
    pub themes_ms: u64,
    pub prefs_ms: u64,
    pub stats_ms: u64,
    pub fonts_ms: u64,
    pub wp_ms: u64,
    pub total_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetworkPage {
    #[default]
    None,
    Wifi,
    WifiSaved,
    WifiOsk,
}

#[derive(Debug, Clone)]
pub struct WifiOskState {
    pub target_ssid: String,
    pub input: String,
    pub row: usize,
    pub col: usize,
    /// 0 = lowercase, 1 = uppercase, 2 = symbols
    pub page: u8,
    pub prev_case_upper: bool,
}

impl WifiOskState {
    pub fn new(ssid: String) -> Self {
        Self {
            target_ssid: ssid,
            input: String::new(),
            row: 0,
            col: 0,
            page: 0,
            prev_case_upper: false,
        }
    }

    /// `Y` shortcut: toggle lowercase <-> uppercase (exits symbol page if active).
    pub fn toggle_case(&mut self) {
        if self.page == 2 {
            self.page = if self.prev_case_upper { 0 } else { 1 };
        } else {
            self.page = if self.page == 0 { 1 } else { 0 };
        }
        self.prev_case_upper = self.page == 1;
    }

    /// `X` shortcut: toggle symbols page while remembering prior letter case.
    pub fn toggle_symbols(&mut self) {
        if self.page == 2 {
            self.page = if self.prev_case_upper { 1 } else { 0 };
        } else {
            self.prev_case_upper = self.page == 1;
            self.page = 2;
        }
    }

    pub fn mode_label(&self) -> &'static str {
        match self.page {
            1 => "ABC",
            2 => "!@#",
            _ => "abc",
        }
    }

    pub fn rows(&self) -> [&'static [&'static str]; 4] {
        match self.page {
            1 => [
                &["Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P"],
                &["A", "S", "D", "F", "G", "H", "J", "K", "L", "_"],
                &["Z", "X", "C", "V", "B", "N", "M", "-", ".", "@"],
                &["a/A", "符", "空格", "退格", "确认", "取消"],
            ],
            2 => [
                &["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"],
                &["!", "@", "#", "$", "%", "^", "&", "*", "(", ")"],
                &["-", "_", "=", "+", "[", "]", "{", "}", "/", "?"],
                &["a/A", "符", "空格", "退格", "确认", "取消"],
            ],
            _ => [
                &["q", "w", "e", "r", "t", "y", "u", "i", "o", "p"],
                &["a", "s", "d", "f", "g", "h", "j", "k", "l", "_"],
                &["z", "x", "c", "v", "b", "n", "m", "-", ".", "@"],
                &["a/A", "符", "空格", "退格", "确认", "取消"],
            ],
        }
    }
}

pub fn default_platform_icons_dir() -> PathBuf {
    std::env::var_os("FLUXUI_PLATFORM_ICONS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/PlatformIcons"))
}

/// Auto-create `<cheats_root>/<platform_id>` and `<bezels_root>/<platform_id>`
/// for every platform that has at least one scanned game, so users immediately
/// see where to drop custom `.cht` cheats and `.png` bezels on the TF card.
/// Guards on root or parent directory existence so host tests do not pollute `/mnt/sdcard`.
pub fn ensure_platform_media_dirs(
    cheats_root: &Path,
    bezels_root: &Path,
    libraries: &[PlatformLibrary],
) {
    let can_create = |root: &Path| {
        root.is_dir() || root.parent().is_some_and(|p| p.is_dir())
    };
    let allow_cheats = can_create(cheats_root);
    let allow_bezels = can_create(bezels_root);
    if !allow_cheats && !allow_bezels {
        return;
    }
    for lib in libraries {
        if lib.games.is_empty() {
            continue;
        }
        if allow_cheats {
            let _ = std::fs::create_dir_all(cheats_root.join(&lib.platform.id));
        }
        if allow_bezels {
            let _ = std::fs::create_dir_all(bezels_root.join(&lib.platform.id));
        }
    }
}

impl AppState {
    /// Cold-boot constructor that loads only what the first rendered UI frame needs
    /// and defers non-first-frame TF-card / OS scans (`ensure_platform_media_dirs`,
    /// `discover_all_core_mods`, `CloudSyncConfig::load`, `read_rk817_volume`,
    /// `discover_wallpapers`, and `discover_fonts` when `user_prefs.font_file` is set)
    /// to `finish_deferred_boot_init()` right after the first frame is visible.
    fn apply_platform_color_overrides(
        catalog: &mut PlatformCatalog,
        libraries: &mut [PlatformLibrary],
        prefs: &UserPrefs,
    ) {
        if prefs.platform_theme_colors.is_empty() && prefs.platform_led_colors.is_empty() {
            return;
        }
        for p in &mut catalog.platforms {
            p.theme_color = prefs.effective_platform_theme_color(&p.id, &p.theme_color);
            p.led_color = prefs.effective_platform_led_color(&p.id, &p.led_color);
        }
        for lib in libraries {
            lib.platform.theme_color =
                prefs.effective_platform_theme_color(&lib.platform.id, &lib.platform.theme_color);
            lib.platform.led_color =
                prefs.effective_platform_led_color(&lib.platform.id, &lib.platform.led_color);
        }
    }

    pub fn new_for_boot(mut catalog: PlatformCatalog, games_dir: PathBuf) -> (Self, AppStateBootTiming) {
        let t_all = Instant::now();

        let t0 = Instant::now();
        let cache_path = default_library_cache_path(&games_dir);
        let mut libraries = load_library_cache(&cache_path, &games_dir)
            .unwrap_or_else(|| scan_library(&catalog, &games_dir));
        let scan_ms = t0.elapsed().as_millis() as u64;

        let t0 = Instant::now();
        let pkg_dir = std::env::var("FLUXOS_PACKAGE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        let mods_roots = default_mods_roots(&pkg_dir);
        let themes = discover_themes_in_roots(&pkg_dir.join("themes"), &mods_roots);
        let themes_ms = t0.elapsed().as_millis() as u64;

        let t0 = Instant::now();
        let user_prefs_path = std::env::var_os("FLUXUI_INSTANCE_DIR")
            .map(|d| PathBuf::from(d).join("user.toml"));
        let cover_disk_cache_dir = user_prefs_path
            .as_deref()
            .and_then(Path::parent)
            .map(|d| d.join("cache").join("covers"));
        let user_prefs = user_prefs_path
            .as_deref()
            .map(UserPrefs::load)
            .unwrap_or_default();
        Self::apply_platform_color_overrides(&mut catalog, &mut libraries, &user_prefs);
        let prefs_ms = t0.elapsed().as_millis() as u64;

        let t0 = Instant::now();
        let play_stats_path = Some(default_play_stats_path());
        let play_stats = play_stats_path
            .as_deref()
            .map(PlayStatsStore::load)
            .unwrap_or_default();
        let stats_ms = t0.elapsed().as_millis() as u64;

        let mut cloud_config = flux_cloud::CloudSyncConfig::default();
        cloud_config.ensure_profiles();

        let theme_idx = user_prefs
            .theme_id
            .as_deref()
            .and_then(|id| themes.iter().position(|t| t.scheme.id == id))
            .unwrap_or(0);

        let t0 = Instant::now();
        let fonts_dir = default_fonts_dir();
        let need_boot_font_scan = user_prefs
            .font_file
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty);
        let fonts = if need_boot_font_scan {
            discover_fonts(&fonts_dir)
        } else {
            Vec::new()
        };
        let fonts_ms = t0.elapsed().as_millis() as u64;

        let wallpapers_dir = default_wallpapers_dir();
        let platform_icons_dir = default_platform_icons_dir();
        let mut s = Self {
            catalog,
            libraries,
            games_dir,
            themes,
            theme_idx,
            cat_idx: 0,
            platform_idx: 0,
            game_idx: 0,
            game_scroll: 0,
            current_folder: None,
            virtual_platform_filter: None,
            search_modal: None,
            game_detail: None,
            guide_reader: None,
            show_grid: false,
            grid_idx: 0,
            sys_menu: SysMenuState::default(),
            power_menu: PowerMenuState::default(),
            start_modal: None,
            cloud_sync_overlay: None,
            cloud_config,
            y_hold_progress: 0.0,
            info_modal: None,
            about_scroll: 0,
            emmc_hook_modal: None,
            trigger_test_modal: None,
            bios_alert_modal: None,
            game_switcher: None,
            screenshot_gallery: None,
            game_list_sort: GameListSort::NameAsc,
            emmc_hook_status: EmmcHookStatus::Unavailable,
            system_volume: 85,
            active_audio_output: AudioOutputRoute::Speaker,
            usb_otg_mode: UsbOtgMode::Adb,
            volume_osd: None,
            volume_osd_anim: OsdAnim::default(),
            brightness_osd: None,
            brightness_osd_anim: OsdAnim::default(),
            popup_anim: PopupAnim::default(),
            active_overlay_key: 0,
            closing_overlay_key: 0,
            user_prefs,
            user_prefs_path,
            play_stats,
            play_stats_path,
            core_mods: Vec::new(),
            suspended_game: None,
            selected_resume_cache: None,
            resume_state_index: std::sync::Arc::new(std::sync::RwLock::new(None)),
            nav_prefs_dirty_at: None,
            disc_select: None,
            jump_osd: None,
            cover_cache: HashMap::new(),
            cover_cache_lru: std::collections::VecDeque::new(),
            browse_cache: std::cell::RefCell::new(None),
            browse_cache_epoch: 0,
            hide_selected_cover_for_launch: false,
            cover_worker: None,
            cover_rx: None,
            cover_pending: HashSet::new(),
            cover_generation: 0,
            cover_nav_context: None,
            cover_nav_game_idx: None,
            cover_prefetch_due: None,
            cover_disk_cache_dir,
            cover_disk_cached: HashSet::new(),
            cover_disk_writer: None,
            cover_disk_write_due: None,
            cover_disk_write_paused: false,
            sync_cover_decode: false,
            platform_icons_dir,
            platform_icon_cache: HashMap::new(),
            theme_asset_cache: HashMap::new(),
            theme_phase2_warmed: false,
            bg_image: None,
            animated_bg: None,
            animated_bg_frame: 0,
            dynamic_bg_epoch: Instant::now(),
            dynamic_bg_last_tick: Instant::now(),
            dynamic_bg_time_secs: std::cell::Cell::new(0.0),
            dynamic_bg_last_sample: std::cell::Cell::new(None),
            bg_cache: Vec::with_capacity(Self::BG_CACHE_MAX_SLOTS),
            modal_backdrop: None,
            sys_menu_chrome: None,
            fonts_dir,
            fonts,
            wallpapers_dir,
            wallpapers: Vec::new(),
            active_wallpaper_key: None,
            wallpaper_image: None,
            wallpaper_dominant_rgb: None,
            wallpaper_led_color: None,
            wallpaper_version: 0,
            web_listen_addr: None,
            net_services: None,
            netplay: flux_libretro::NetplayManager::new(),
            status_msg: None,
            network_page: NetworkPage::None,
            wifi_idx: 0,
            wifi_saved_idx: 0,
            wifi_osk: None,
            sleeping: false,
            last_activity: Instant::now(),
            cursor_y_anim: 0.0,
            carousel_offset: 0.0,
            cover_fade: 1.0,
            page_transition: None,
            page_entered_at: Instant::now(),
            ui_started_at: Instant::now(),
            marquee_start: Instant::now(),
            marquee_active: false,
            deferred_boot_init_done: false,
        };
        s.restore_last_nav_state();

        let t0 = Instant::now();
        s.active_wallpaper_key = s.active_wallpaper_spec();
        if s.needs_static_wallpaper_now() {
            s.load_active_wallpaper_only();
        }
        let wp_ms = t0.elapsed().as_millis() as u64;

        let timing = AppStateBootTiming {
            scan_ms,
            themes_ms,
            prefs_ms,
            stats_ms,
            fonts_ms,
            wp_ms,
            total_ms: t_all.elapsed().as_millis() as u64,
        };
        (s, timing)
    }

    /// Complete non-first-frame initialization deferred out of `new_for_boot()`.
    /// Safe to call multiple times; runs at most once.
    pub fn finish_deferred_boot_init(&mut self) {
        if self.deferred_boot_init_done {
            return;
        }
        self.deferred_boot_init_done = true;

        ensure_platform_media_dirs(
            &flux_libretro::default_cheats_dir(),
            &super::ingame::default_bezels_dir(),
            &self.libraries,
        );
        let pkg_dir = std::env::var("FLUXOS_PACKAGE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        let mods_roots = default_mods_roots(&pkg_dir);
        self.core_mods = discover_all_core_mods(&mods_roots);
        self.reload_cloud_config();
        self.active_audio_output = detect_audio_output_route();
        let hw_vol = read_rk817_volume().unwrap_or(85);
        self.system_volume = resolve_output_volume_on_switch(
            self.active_audio_output,
            hw_vol,
            self.user_prefs.volume_speaker,
            self.user_prefs.volume_headphone,
        );
        self.usb_otg_mode = read_usb_otg_mode();
        self.wallpapers = discover_wallpapers(&self.wallpapers_dir);
        if self.fonts.is_empty() {
            self.fonts = discover_fonts(&self.fonts_dir);
        }
    }

    /// Run the I/O-heavy deferred boot initialization on a background thread so the
    /// main UI loop can begin animating dynamic backgrounds and accepting input
    /// immediately after the boot crossfade completes.
    pub fn spawn_deferred_boot_init(
        &mut self,
    ) -> Option<std::sync::mpsc::Receiver<DeferredBootInitResult>> {
        if self.deferred_boot_init_done {
            return None;
        }
        self.deferred_boot_init_done = true;

        let catalog = self.catalog.clone();
        let games_dir = self.games_dir.clone();
        let libraries = self.libraries.clone();
        let cache_path = default_library_cache_path(&self.games_dir);
        let wallpapers_dir = self.wallpapers_dir.clone();
        let fonts_dir = self.fonts_dir.clone();
        let need_fonts = self.fonts.is_empty();
        let (tx, rx) = std::sync::mpsc::channel();

        let _ = std::thread::Builder::new()
            .name("fluxui-deferred-init".to_string())
            .spawn(move || {
                let fresh_libraries = scan_library(&catalog, &games_dir);
                let changed = fresh_libraries != libraries;
                if changed || !cache_path.is_file() {
                    save_library_cache(&cache_path, &games_dir, &fresh_libraries);
                }
                let effective_libs = if changed { &fresh_libraries } else { &libraries };
                ensure_platform_media_dirs(
                    &flux_libretro::default_cheats_dir(),
                    &super::ingame::default_bezels_dir(),
                    effective_libs,
                );
                let pkg_dir = std::env::var("FLUXOS_PACKAGE_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| PathBuf::from("."));
                let mods_roots = default_mods_roots(&pkg_dir);
                let core_mods = discover_all_core_mods(&mods_roots);
                let mut cloud_config =
                    flux_cloud::CloudSyncConfig::load(&flux_cloud::default_cloud_config_path());
                cloud_config.ensure_profiles();
                let active_audio_output = detect_audio_output_route();
                let hw_vol = read_rk817_volume().unwrap_or(85);
                let usb_otg_mode = read_usb_otg_mode();
                let wallpapers = discover_wallpapers(&wallpapers_dir);
                let fonts = if need_fonts {
                    Some(discover_fonts(&fonts_dir))
                } else {
                    None
                };
                let _ = tx.send(DeferredBootInitResult {
                    core_mods,
                    cloud_config,
                    active_audio_output,
                    hw_vol,
                    usb_otg_mode,
                    wallpapers,
                    fonts,
                    refreshed_libraries: changed.then_some(fresh_libraries),
                });
            });

        Some(rx)
    }

    pub fn apply_deferred_boot_init(&mut self, res: DeferredBootInitResult) {
        self.core_mods = res.core_mods;
        self.cloud_config = res.cloud_config;
        self.active_audio_output = res.active_audio_output;
        self.system_volume = resolve_output_volume_on_switch(
            self.active_audio_output,
            res.hw_vol,
            self.user_prefs.volume_speaker,
            self.user_prefs.volume_headphone,
        );
        self.usb_otg_mode = res.usb_otg_mode;
        self.wallpapers = res.wallpapers;
        if let Some(fonts) = res.fonts {
            if self.fonts.is_empty() {
                self.fonts = fonts;
            }
        }
        if let Some(fresh) = res.refreshed_libraries {
            let prev_plat_id = self
                .libraries
                .get(self.platform_idx)
                .map(|l| l.platform.id.clone());
            let prev_game_id = self
                .libraries
                .get(self.platform_idx)
                .and_then(|l| l.games.get(self.game_idx))
                .map(|g| g.id.clone());
            self.libraries = fresh;
            self.invalidate_browse_cache();
            if let Some(pid) = prev_plat_id {
                if let Some(p_idx) = self.libraries.iter().position(|l| l.platform.id == pid) {
                    self.platform_idx = p_idx;
                    if let Some(gid) = prev_game_id {
                        if let Some(g_idx) =
                            self.libraries[p_idx].games.iter().position(|g| g.id == gid)
                        {
                            self.game_idx = g_idx;
                        }
                    }
                }
            }
            if self.platform_idx >= self.libraries.len() {
                self.platform_idx = 0;
            }
            let cur_len = self
                .libraries
                .get(self.platform_idx)
                .map(|l| l.games.len())
                .unwrap_or(0);
            if self.game_idx >= cur_len {
                self.game_idx = 0;
            }
            self.game_scroll = 0;
            self.sync_game_scroll();
        }
    }

    /// Build deterministic mock libraries for `--dump-frame` when no SD card ROMs exist.
    pub fn new_for_snapshot(catalog: PlatformCatalog) -> Self {
        let themes = vec![
            LoadedTheme::builtin(ThemeScheme::editorial_dark()),
            LoadedTheme::builtin(ThemeScheme::editorial_paper()),
            LoadedTheme::builtin(ThemeScheme::cover_gallery()),
        ];

        let pick = |id: &str| -> Option<PlatformDef> {
            catalog.platforms.iter().find(|p| p.id == id).cloned()
        };

        let mut libraries = Vec::new();
        if let Some(p) = pick("gba") {
            libraries.push(PlatformLibrary {
                platform: p,
                games: vec![
                    GameEntry {
                        id: "gba-aria".into(),
                        title: "恶魔城：晓月圆舞曲 (中文典藏版)".into(),
                        rom_path: PathBuf::from("/mnt/sdcard/Games/GBA/Castlevania - Aria of Sorrow (CN).gba"),
                        cover_path: None,
                        disc_paths: vec![],
                    },
                    GameEntry {
                        id: "gba-emerald".into(),
                        title: "精灵宝可梦 绿宝石 · 究极红宝石特别复刻合集版".into(),
                        rom_path: PathBuf::from("/mnt/sdcard/Games/GBA/Pokemon Emerald.gba"),
                        cover_path: None,
                        disc_paths: vec![],
                    },
                    GameEntry {
                        id: "gba-aw2".into(),
                        title: "高级战争 2：黑洞的崛起".into(),
                        rom_path: PathBuf::from("/mnt/sdcard/Games/GBA/Advance Wars 2.gba"),
                        cover_path: None,
                        disc_paths: vec![],
                    },
                    GameEntry {
                        id: "gba-metroid".into(),
                        title: "银河战士：零点任务".into(),
                        rom_path: PathBuf::from("/mnt/sdcard/Games/GBA/Metroid Zero Mission.gba"),
                        cover_path: None,
                        disc_paths: vec![],
                    },
                    GameEntry {
                        id: "gba-goldensun".into(),
                        title: "黄金太阳：开启的封印".into(),
                        rom_path: PathBuf::from("/mnt/sdcard/Games/GBA/Golden Sun.gba"),
                        cover_path: None,
                        disc_paths: vec![],
                    },
                ],
            });
        }
        if let Some(p) = pick("ps1") {
            libraries.push(PlatformLibrary {
                platform: p,
                games: vec![GameEntry {
                    id: "ps-ff7".into(),
                    title: "最终幻想 VII 国际版".into(),
                    rom_path: PathBuf::from("/mnt/sdcard/Games/PS/Final Fantasy VII.m3u"),
                    cover_path: None,
                    disc_paths: vec![
                        PathBuf::from("/mnt/sdcard/Games/PS/FF7_Disc1.chd"),
                        PathBuf::from("/mnt/sdcard/Games/PS/FF7_Disc2.chd"),
                        PathBuf::from("/mnt/sdcard/Games/PS/FF7_Disc3.chd"),
                    ],
                }],
            });
        }
        if let Some(p) = pick("neogeo") {
            libraries.push(PlatformLibrary {
                platform: p,
                games: vec![GameEntry {
                    id: "neogeo-mslug3".into(),
                    title: "合金弹头 3 (Metal Slug 3)".into(),
                    rom_path: PathBuf::from("/mnt/sdcard/Games/NEOGEO/mslug3.zip"),
                    cover_path: None,
                    disc_paths: vec![],
                }],
            });
        }

        let mut cloud_config = flux_cloud::CloudSyncConfig::default();
        cloud_config.ensure_profiles();

        let mut s = Self {
            catalog,
            libraries,
            games_dir: PathBuf::from("/mnt/sdcard/Games"),
            themes,
            theme_idx: 0,
            cat_idx: 0,
            platform_idx: 0,
            game_idx: 0,
            game_scroll: 0,
            current_folder: None,
            virtual_platform_filter: None,
            search_modal: None,
            game_detail: None,
            guide_reader: None,
            show_grid: false,
            grid_idx: 0,
            sys_menu: SysMenuState::default(),
            power_menu: PowerMenuState::default(),
            start_modal: None,
            cloud_sync_overlay: None,
            cloud_config,
            y_hold_progress: 0.0,
            info_modal: None,
            about_scroll: 0,
            emmc_hook_modal: None,
            trigger_test_modal: None,
            bios_alert_modal: None,
            game_switcher: None,
            screenshot_gallery: None,
            game_list_sort: GameListSort::NameAsc,
            emmc_hook_status: EmmcHookStatus::Unavailable,
            system_volume: 85,
            active_audio_output: AudioOutputRoute::Speaker,
            usb_otg_mode: UsbOtgMode::Adb,
            volume_osd: None,
            volume_osd_anim: OsdAnim::default(),
            brightness_osd: None,
            brightness_osd_anim: OsdAnim::default(),
            popup_anim: PopupAnim::default(),
            active_overlay_key: 0,
            closing_overlay_key: 0,
            user_prefs: UserPrefs::default(),
            user_prefs_path: None,
            play_stats: PlayStatsStore::default(),
            play_stats_path: None,
            core_mods: Vec::new(),
            suspended_game: None,
            selected_resume_cache: None,
            resume_state_index: std::sync::Arc::new(std::sync::RwLock::new(None)),
            nav_prefs_dirty_at: None,
            disc_select: None,
            jump_osd: None,
            cover_cache: HashMap::new(),
            cover_cache_lru: std::collections::VecDeque::new(),
            browse_cache: std::cell::RefCell::new(None),
            browse_cache_epoch: 0,
            hide_selected_cover_for_launch: false,
            cover_worker: None,
            cover_rx: None,
            cover_pending: HashSet::new(),
            cover_generation: 0,
            cover_nav_context: None,
            cover_nav_game_idx: None,
            cover_prefetch_due: None,
            cover_disk_cache_dir: None,
            cover_disk_cached: HashSet::new(),
            cover_disk_writer: None,
            cover_disk_write_due: None,
            cover_disk_write_paused: false,
            sync_cover_decode: true,
            platform_icons_dir: PathBuf::from("/mnt/sdcard/PlatformIcons"),
            platform_icon_cache: HashMap::new(),
            theme_asset_cache: HashMap::new(),
            theme_phase2_warmed: false,
            bg_image: None,
            animated_bg: None,
            animated_bg_frame: 0,
            dynamic_bg_epoch: Instant::now(),
            dynamic_bg_last_tick: Instant::now(),
            dynamic_bg_time_secs: std::cell::Cell::new(0.0),
            dynamic_bg_last_sample: std::cell::Cell::new(None),
            bg_cache: Vec::with_capacity(Self::BG_CACHE_MAX_SLOTS),
            modal_backdrop: None,
            sys_menu_chrome: None,
            fonts_dir: PathBuf::from("/mnt/sdcard/Fonts"),
            fonts: Vec::new(),
            wallpapers_dir: PathBuf::from("/mnt/sdcard/Wallpapers"),
            wallpapers: Vec::new(),
            active_wallpaper_key: None,
            wallpaper_image: None,
            wallpaper_dominant_rgb: None,
            wallpaper_led_color: None,
            wallpaper_version: 0,
            web_listen_addr: None,
            net_services: None,
            netplay: flux_libretro::NetplayManager::new(),
            status_msg: None,
            network_page: NetworkPage::None,
            wifi_idx: 0,
            wifi_saved_idx: 0,
            wifi_osk: None,
            sleeping: false,
            last_activity: Instant::now(),
            cursor_y_anim: 0.0,
            carousel_offset: 0.0,
            cover_fade: 1.0,
            page_transition: None,
            page_entered_at: Instant::now(),
            ui_started_at: Instant::now(),
            marquee_start: Instant::now(),
            marquee_active: false,
            deferred_boot_init_done: true,
        };
        s.refresh_wallpaper();
        s
    }

    /// Persist the active top category tab and platform (or virtual-tab platform filter)
    /// into `user.toml` so cold boot returns to where the user left off.
    pub fn remember_nav_state(&mut self) {
        let cat_key = Some(self.current_category().key().to_string());
        let plat_id = if self.is_virtual_tab() {
            self.virtual_platform_filter.clone()
        } else {
            self.active_library().map(|lib| lib.platform.id.clone())
        };
        if self.user_prefs.last_category != cat_key || self.user_prefs.last_platform_id != plat_id {
            self.user_prefs.last_category = cat_key;
            self.user_prefs.last_platform_id = plat_id;
            self.nav_prefs_dirty_at = Some(Instant::now());
        }
    }

    /// Flush deferred `remember_nav_state` updates to `user.toml` once the user has paused
    /// browsing (`>= 1500ms`), or immediately when `force` is `true` (game launch / sleep / exit).
    pub fn flush_nav_prefs_if_due(&mut self, now: Instant, force: bool) {
        const NAV_PREFS_DEBOUNCE_MS: u64 = 1500;
        let Some(dirty_at) = self.nav_prefs_dirty_at else {
            return;
        };
        if force {
            self.nav_prefs_dirty_at = None;
            self.save_user_prefs();
        } else if now.saturating_duration_since(dirty_at)
            >= std::time::Duration::from_millis(NAV_PREFS_DEBOUNCE_MS)
        {
            self.nav_prefs_dirty_at = None;
            self.save_user_prefs_async();
        }
    }

    /// Restore the last active category tab and platform from `user_prefs` on startup.
    /// Falls back cleanly to `All` / first available platform if the saved tab is hidden
    /// or the saved platform no longer has games.
    pub fn restore_last_nav_state(&mut self) {
        let tabs = self.visible_tabs();
        let target_tab = self
            .user_prefs
            .last_category
            .as_deref()
            .and_then(CategoryTab::from_key)
            .and_then(|tab| tabs.iter().position(|&t| t == tab))
            .unwrap_or(0);
        self.cat_idx = target_tab;
        self.platform_idx = 0;
        self.game_idx = 0;
        self.game_scroll = 0;
        self.current_folder = None;
        self.virtual_platform_filter = None;

        let Some(saved_pid) = self
            .user_prefs
            .last_platform_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
        else {
            return;
        };

        if self.is_virtual_tab() {
            let has_games = self
                .raw_virtual_games(self.current_category())
                .iter()
                .any(|r| r.platform.id.eq_ignore_ascii_case(&saved_pid));
            if has_games {
                if let Some(canon_id) = self
                    .libraries
                    .iter()
                    .find(|l| l.platform.id.eq_ignore_ascii_case(&saved_pid))
                    .map(|l| l.platform.id.clone())
                {
                    self.virtual_platform_filter = Some(canon_id);
                }
            }
        } else if let Some(pos) = self
            .filtered_libraries()
            .iter()
            .position(|lib| lib.platform.id.eq_ignore_ascii_case(&saved_pid))
        {
            self.platform_idx = pos;
        } else if self.current_category() != CategoryTab::All && self.filtered_libraries().is_empty()
        {
            if let Some(pos) = self
                .libraries
                .iter()
                .position(|lib| lib.platform.id.eq_ignore_ascii_case(&saved_pid))
            {
                self.cat_idx = 0;
                self.platform_idx = pos;
            }
        }
    }

    pub fn reload_cloud_config(&mut self) {
        let mut cfg = flux_cloud::CloudSyncConfig::load(&flux_cloud::default_cloud_config_path());
        cfg.ensure_profiles();
        self.cloud_config = cfg;
    }

    pub fn has_configured_cloud_profile(&self) -> bool {
        self.cloud_config
            .profiles
            .iter()
            .any(|p| !p.endpoint.trim().is_empty())
            || !self.cloud_config.endpoint.trim().is_empty()
    }

    pub fn build_cloud_unconfigured_modal(&self) -> (String, Vec<String>) {
        let web_hint = self
            .web_listen_addr
            .as_deref()
            .map(|a| format!("1. 浏览器打开：http://{a} →「云存档」"))
            .unwrap_or_else(|| {
                "1. 先在「网络与互联 → Wi-Fi」联网，再用浏览器打开 Web 管理台".to_string()
            });
        (
            "云存档尚未配置".to_string(),
            vec![
                "云存档需先在 Web 管理台填写 WebDAV 或 LinkSave 配置：".to_string(),
                web_hint,
                "2. 选择 WebDAV / LinkSave 并填写服务器地址与账号密码后保存".to_string(),
                "3. 保存后即可在此按 A / ◀▶ 开启，或在主界面按 START / 长按 Y 手动同步".to_string(),
            ],
        )
    }

    pub fn cloud_profile_label(&self) -> String {
        if !self.has_configured_cloud_profile() {
            return "未配置 (按 A 查看)".to_string();
        }
        if !self.cloud_config.enabled {
            return "已关闭".to_string();
        }
        let p = self.cloud_config.active_profile();
        let prov = if p.provider.eq_ignore_ascii_case("linksave") {
            "LinkSave"
        } else {
            "WebDAV"
        };
        let name = if p.name.trim().is_empty() {
            prov
        } else {
            p.name.trim()
        };
        if p.endpoint.trim().is_empty() {
            format!("{name} (未填地址)")
        } else {
            format!("{name} ({prov})")
        }
    }

    pub fn cloud_sync_content_label(&self) -> &'static str {
        if self.cloud_config.sync_states {
            "电池 + 即时存档"
        } else {
            "仅电池存档"
        }
    }

    pub fn cycle_cloud_profile(&mut self, dir: i8) -> String {
        self.cloud_config.ensure_profiles();
        let mut options: Vec<Option<String>> = vec![None]; // None = disabled
        for p in &self.cloud_config.profiles {
            options.push(Some(p.id.clone()));
        }
        let cur_idx = if !self.cloud_config.enabled {
            0
        } else {
            options
                .iter()
                .position(|opt| opt.as_deref() == Some(self.cloud_config.active_profile_id.as_str()))
                .unwrap_or(0)
        };
        let next_idx = if dir < 0 {
            if cur_idx == 0 {
                options.len() - 1
            } else {
                cur_idx - 1
            }
        } else {
            (cur_idx + 1) % options.len()
        };
        match &options[next_idx] {
            None => {
                self.cloud_config.enabled = false;
            }
            Some(id) => {
                self.cloud_config.enabled = true;
                let _ = self.cloud_config.activate_profile(id);
            }
        }
        if self.user_prefs_path.is_some() {
            let _ = self.cloud_config.save(&flux_cloud::default_cloud_config_path());
        }
        self.cloud_profile_label()
    }

    pub fn toggle_cloud_sync_states(&mut self) -> &'static str {
        self.cloud_config.sync_states = !self.cloud_config.sync_states;
        if self.user_prefs_path.is_some() {
            let _ = self.cloud_config.save(&flux_cloud::default_cloud_config_path());
        }
        self.cloud_sync_content_label()
    }

    pub fn start_manual_cloud_sync(
        &mut self,
        platform: &PlatformDef,
        game_title: Option<String>,
        saves_root: PathBuf,
    ) -> Result<(), String> {
        if self.user_prefs_path.is_some() {
            self.reload_cloud_config();
        }
        if !self.cloud_config.enabled {
            return Err("云存档未启用，请先在 START 菜单或网络设置选择同步方式".to_string());
        }
        let active = self.cloud_config.active_profile();
        let endpoint_ok = !active.endpoint.trim().is_empty()
            || !self.cloud_config.endpoint.trim().is_empty();
        if !endpoint_ok {
            return Err("未配置云端地址，请先在 Web 管理页填写 WebDAV / LinkSave 地址".to_string());
        }

        let cfg = self.cloud_config.clone();
        let games_dir = self.games_dir.clone();
        let platform_id = platform.id.clone();
        let platform_name = platform.name.clone();
        let profile_label = self.cloud_profile_label();
        let sync_states = cfg.sync_states;
        let (tx, rx) = std::sync::mpsc::channel();
        let plat_bg = platform.clone();
        std::thread::Builder::new()
            .name("flux-cloud-manual".into())
            .spawn(move || {
                let wifi_guard = match super::network::ensure_wifi_for_cloud_sync(|msg| {
                    let _ = tx.send(CloudSyncEvent::Progress(msg.to_string()));
                }) {
                    Ok(guard) => guard,
                    Err(err) => {
                        let _ = tx.send(CloudSyncEvent::Finished {
                            result: Err(err),
                            auto_wifi_off: false,
                        });
                        return;
                    }
                };

                let sync_msg = if wifi_guard.turned_on_by_us() {
                    match wifi_guard.connected_ssid() {
                        Some(ssid) => format!("已自动连接 {ssid}，正在同步云存档..."),
                        None => "Wi-Fi 已连接，正在同步云存档...".to_string(),
                    }
                } else {
                    "正在连接云端并校验/传输存档...".to_string()
                };
                let _ = tx.send(CloudSyncEvent::Progress(sync_msg));

                let res = flux_cloud::sync_platform_with_games(
                    &cfg,
                    &saves_root,
                    Some(&games_dir),
                    &plat_bg,
                    flux_cloud::SyncDirection::Both,
                );

                if wifi_guard.turned_on_by_us() {
                    let _ = tx.send(CloudSyncEvent::Progress(
                        "同步结束，正在自动关闭 Wi-Fi 省电...".to_string(),
                    ));
                }
                let auto_wifi_off = wifi_guard.finish();
                let _ = tx.send(CloudSyncEvent::Finished {
                    result: res,
                    auto_wifi_off,
                });
            })
            .map_err(|e| format!("无法启动云同步线程: {e}"))?;

        self.cloud_sync_overlay = Some(CloudSyncOverlayState {
            platform_id,
            platform_name,
            game_title,
            profile_label,
            sync_states,
            started_at: Instant::now(),
            stage: CloudSyncStage::Running("正在检查网络状态...".to_string()),
            rx: Some(rx),
        });
        Ok(())
    }

    pub fn reset_marquee(&mut self) {
        self.marquee_start = Instant::now();
    }

    /// Return the currently displayed foreground accent ARGB (honoring any in-flight page transition).
    pub fn current_display_accent(&self, now: Instant) -> u32 {
        let target = parse_hex_color(&self.resolved_accent_hex(), 0xFF38_BDF8);
        self.sample_page_transition(now, target).display_accent
    }

    /// Sample active page-turn transition parameters for the current frame.
    pub fn sample_page_transition(&self, now: Instant, target_accent: u32) -> PageTransitionFrame {
        if self.effective_anim_speed() == AnimationSpeed::Off {
            return PageTransitionFrame::resting(target_accent);
        }
        match self.page_transition {
            Some(tr) => tr.sample_at(now, target_accent),
            None => PageTransitionFrame::resting(target_accent),
        }
    }

    /// Start (or smoothly interrupt) a directional platform/category page-turn transition.
    pub fn start_page_transition(&mut self, dir: i8, from_accent: u32) {
        self.start_page_transition_with_axis(dir, TransitionAxis::Horizontal, from_accent);
    }

    /// Start (or smoothly interrupt) a directional page-turn transition along the given axis.
    pub fn start_page_transition_with_axis(
        &mut self,
        dir: i8,
        axis: TransitionAxis,
        from_accent: u32,
    ) {
        let now = Instant::now();
        self.page_entered_at = now;
        let motion = self.theme().effective_motion();
        self.page_transition = PageTransitionState::new_at_with_motion(
            dir,
            axis,
            from_accent,
            self.effective_anim_speed(),
            &motion,
            now,
        );
    }

    /// Returns `true` if the active declarative theme has any continuous idle animation
    /// or an in-flight element entrance animation that requires continuous redraws.
    pub fn has_active_theme_idle_or_enter_anim(&self, now: Instant) -> bool {
        if self.effective_anim_speed() == AnimationSpeed::Off {
            return false;
        }
        let Some(layout) = self.theme().layout.as_ref() else {
            return false;
        };
        let elapsed_ms = now.saturating_duration_since(self.page_entered_at).as_secs_f32() * 1000.0;
        layout.elements.iter().any(|el| {
            if !el.visible {
                return false;
            }
            if let Some(idle) = el.idle {
                if idle.kind != flux_mod::ElementIdleKind::None {
                    return true;
                }
            }
            if let Some(enter) = el.enter {
                if enter.is_active(elapsed_ms) {
                    return true;
                }
            }
            false
        })
    }

    /// Advance page transition state; returns `true` while still animating, `false` once finished.
    pub fn tick_page_transition(&mut self, now: Instant) -> bool {
        if self.effective_anim_speed() == AnimationSpeed::Off {
            self.page_transition = None;
            return false;
        }
        if let Some(tr) = self.page_transition {
            if tr.is_finished_at(now) {
                self.page_transition = None;
                false
            } else {
                true
            }
        } else {
            false
        }
    }

    /// Return the primary game-list layout style of the active theme
    /// (`Vertical` for classic/vertical themes, `Carousel` for Cover Gallery, `Grid` for cover walls).
    pub fn active_list_style(&self) -> ListStyle {
        self.theme()
            .layout
            .as_ref()
            .and_then(|l| l.primary_list_style())
            .unwrap_or(ListStyle::Vertical)
    }

    /// Apply a smooth carousel visual offset nudge when stepping between games in `ListStyle::Carousel`.
    /// Positive `delta` (+1.0) shifts cards from the right into center (next game);
    /// negative `delta` (-1.0) shifts cards from the left into center (prev game).
    pub fn nudge_carousel(&mut self, delta: f32) {
        if self.effective_anim_speed() == AnimationSpeed::Off {
            self.carousel_offset = 0.0;
            return;
        }
        self.carousel_offset = (self.carousel_offset + delta).clamp(-3.0, 3.0);
    }

    /// Advance carousel glide animation with frame-rate-independent exponential decay.
    /// Returns `true` while still visibly animating, `false` once snapped to rest (`0.0`).
    pub fn tick_carousel_anim(&mut self, dt_secs: f32) -> bool {
        if self.effective_anim_speed() == AnimationSpeed::Off {
            self.carousel_offset = 0.0;
            return false;
        }
        if self.carousel_offset.abs() <= 0.004 {
            self.carousel_offset = 0.0;
            return false;
        }
        let dt = dt_secs.clamp(0.001, 0.06);
        let lambda: f32 = match self.effective_anim_speed() {
            AnimationSpeed::Off => return false,
            AnimationSpeed::Fast => 22.0,
            AnimationSpeed::Full => 14.0,
        };
        self.carousel_offset *= (-lambda * dt).exp();
        if self.carousel_offset.abs() <= 0.004 {
            self.carousel_offset = 0.0;
            false
        } else {
            true
        }
    }

    pub fn theme(&self) -> &ThemeScheme {
        &self.themes[self.theme_idx].scheme
    }

    pub fn effective_theme(&self) -> ThemeScheme {
        let mut s = self.themes[self.theme_idx].scheme.clone();
        if let Some(fs) = self.user_prefs.font_scale {
            s.font_scale = fs;
        }
        if let Some(style) = self.user_prefs.silhouette_style {
            s.silhouette_style = style;
        }
        if let Some(sfx) = self.user_prefs.ui_sfx {
            s.ui_sfx = sfx;
        }
        if let Some(speed) = self.user_prefs.animation_speed {
            s.anim_speed = speed;
        }
        s
    }

    pub fn effective_anim_speed(&self) -> AnimationSpeed {
        self.user_prefs
            .animation_speed
            .unwrap_or_else(|| self.theme().anim_speed)
    }

    pub fn cycle_animation_speed(&mut self, dir: i8) -> AnimationSpeed {
        let next = self.effective_anim_speed().cycle(dir);
        self.user_prefs.animation_speed = Some(next);
        if next == AnimationSpeed::Off {
            self.page_transition = None;
            self.carousel_offset = 0.0;
            self.ensure_static_wallpaper_if_needed();
        }
        self.save_user_prefs();
        next
    }

    pub fn effective_ui_sfx(&self) -> bool {
        self.user_prefs.ui_sfx.unwrap_or_else(|| self.theme().ui_sfx)
    }

    pub fn save_user_prefs(&self) {
        if let Some(path) = &self.user_prefs_path {
            let _ = self.user_prefs.save(path);
        }
    }

    /// Non-blocking `user.toml` persistence for debounced navigation updates so
    /// single-queue TF-card writes never stall the UI main thread (`prefs=0ms`).
    pub fn save_user_prefs_async(&self) {
        let Some(path) = self.user_prefs_path.clone() else {
            return;
        };
        let prefs = self.user_prefs.clone();
        static PREFS_TX: std::sync::OnceLock<std::sync::mpsc::Sender<(PathBuf, UserPrefs)>> =
            std::sync::OnceLock::new();
        let tx = PREFS_TX.get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel::<(PathBuf, UserPrefs)>();
            let _ = std::thread::Builder::new()
                .name("fluxui-prefs-io".to_string())
                .spawn(move || {
                    while let Ok(mut latest) = rx.recv() {
                        // Coalesce burst writes to the same/newest snapshot.
                        while let Ok(newer) = rx.try_recv() {
                            latest = newer;
                        }
                        let _ = latest.1.save(&latest.0);
                    }
                });
            tx
        });
        let _ = tx.send((path, prefs));
    }

    pub fn set_theme_idx(&mut self, idx: usize, canvas: &mut Canvas) {
        self.theme_idx = idx % self.themes.len().max(1);
        self.carousel_offset = 0.0;
        self.apply_theme_assets(canvas);
        self.user_prefs.theme_id = Some(self.theme().id.clone());
        self.save_user_prefs();
    }

    pub fn cycle_font_scale(&mut self, dir: i8) {
        let presets = UserPrefs::FONT_SCALE_PRESETS;
        let cur = self
            .user_prefs
            .font_scale
            .unwrap_or_else(|| self.theme().clamped_font_scale());
        let cur_idx = presets
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                ((*a - cur).abs())
                    .partial_cmp(&((*b - cur).abs()))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
            .unwrap_or(1);
        let next_idx = if dir < 0 {
            if cur_idx == 0 {
                presets.len() - 1
            } else {
                cur_idx - 1
            }
        } else {
            (cur_idx + 1) % presets.len()
        };
        self.user_prefs.font_scale = Some(presets[next_idx]);
        self.save_user_prefs();
    }

    pub fn font_scale_label(&self) -> String {
        let s = self
            .user_prefs
            .font_scale
            .unwrap_or_else(|| self.theme().clamped_font_scale());
        let tag = if (s - 0.90).abs() < 0.04 {
            "紧凑"
        } else if (s - 1.00).abs() < 0.04 {
            "标准"
        } else if (s - 1.12).abs() < 0.05 {
            "宽松"
        } else {
            "自定义"
        };
        format!("{s:.2}× ({tag})")
    }

    /// Resolve active UI accent color hex (`#RRGGBB`) honoring Web-managed `accent_mode`.
    /// For joystick-LED-linked modes (`FollowLed` / `FollowPlatform`), applies ratio-preserving
    /// inverse compensation against `blue_light` so accents stay true to the physical LED ring.
    pub fn resolved_accent_hex(&self) -> String {
        let bl = self.user_prefs.display_color.blue_light;
        match self.user_prefs.accent_mode {
            AccentColorMode::Custom => self
                .user_prefs
                .normalized_accent_hex()
                .unwrap_or_else(|| self.active_platform_color().0.to_string()),
            AccentColorMode::FollowWallpaper => {
                if let Some((r, g, b)) = self.wallpaper_dominant_rgb {
                    format!("#{r:02X}{g:02X}{b:02X}")
                } else {
                    self.active_platform_color().0.to_string()
                }
            }
            AccentColorMode::FollowLed => {
                let color = self.active_led_color();
                let default_hex = flux_led::led_preset_hex(color);
                let hex = self.user_prefs.effective_led_preset_hex(color, default_hex);
                compensate_hex_for_blue_light(&hex, bl)
            }
            AccentColorMode::FollowPlatform => {
                compensate_hex_for_blue_light(self.active_platform_color().0, bl)
            }
        }
    }

    pub fn cycle_accent_mode(&mut self, dir: i8) {
        self.user_prefs.accent_mode = self.user_prefs.accent_mode.cycle(dir);
        self.ensure_static_wallpaper_if_needed();
        self.bg_cache.clear();
        self.save_user_prefs();
    }

    pub fn accent_mode_label(&self) -> String {
        match self.user_prefs.accent_mode {
            AccentColorMode::Custom => {
                if let Some(hex) = self.user_prefs.normalized_accent_hex() {
                    format!("自定义 ({hex})")
                } else {
                    "自定义 (Web 选色)".to_string()
                }
            }
            AccentColorMode::FollowPlatform => "跟随平台".to_string(),
            AccentColorMode::FollowWallpaper => "跟随壁纸主色".to_string(),
            AccentColorMode::FollowLed => "跟随摇杆灯".to_string(),
        }
    }

    pub fn toggle_cover_presentation(&mut self) {
        self.user_prefs.cover_presentation = self.user_prefs.cover_presentation.toggle();
        self.save_user_prefs();
    }

    pub fn cover_presentation_label(&self) -> &'static str {
        self.user_prefs.cover_presentation.label()
    }

    pub fn adjust_wallpaper_dim(&mut self, delta: f32) {
        let cur = if self.has_active_dynamic_bg_shader() {
            self.effective_dynamic_bg_dim()
        } else {
            self.user_prefs.effective_wallpaper_dim()
        };
        let next = ((cur + delta) * 100.0).round() / 100.0;
        self.user_prefs.wallpaper_dim = Some(next.clamp(0.0, 0.85));
        self.bg_cache.clear();
        self.modal_backdrop = None;
        self.save_user_prefs();
    }

    pub fn toggle_show_recent_tab(&mut self) {
        self.user_prefs.show_recent_tab = !self.user_prefs.show_recent_tab;
        self.virtual_platform_filter = None;
        let tabs = self.visible_tabs();
        if self.cat_idx >= tabs.len() {
            self.cat_idx = 0;
            self.platform_idx = 0;
            self.game_idx = 0;
            self.game_scroll = 0;
        }
        self.save_user_prefs();
    }

    /// Resolve active user custom font path:
    /// 1. `user_prefs.font_file == Some("default")` => force built-in / theme font (`None`).
    /// 2. `user_prefs.font_file == Some(name)` => load from `fonts_dir` (or absolute path) if present.
    /// 3. `None` (or configured file missing) => auto-load the first discovered font in `fonts_dir`
    ///    (LinkSlot-style drop-in folder auto-loading).
    pub fn resolve_user_font_path(&self) -> Option<PathBuf> {
        if let Some(spec) = self.user_prefs.font_file.as_deref().map(str::trim) {
            if spec.eq_ignore_ascii_case("default") {
                return None;
            }
            if !spec.is_empty() {
                let p = Path::new(spec);
                if p.is_absolute() && p.is_file() {
                    return Some(p.to_path_buf());
                }
                let joined = self.fonts_dir.join(spec);
                if joined.is_file() {
                    return Some(joined);
                }
            }
        }
        self.fonts.iter().find(|p| p.is_file()).cloned()
    }

    pub fn toggle_ui_sfx(&mut self) {
        let next = !self.effective_ui_sfx();
        self.user_prefs.ui_sfx = Some(next);
        self.save_user_prefs();
    }

    pub fn toggle_browse_mode(&mut self) -> BrowseMode {
        self.user_prefs.browse_mode = self.user_prefs.browse_mode.toggle();
        self.current_folder = None;
        self.game_idx = 0;
        self.game_scroll = 0;
        self.cursor_y_anim = 0.0;
        self.carousel_offset = 0.0;
        self.cover_fade = 0.25;
        self.reset_marquee();
        self.save_user_prefs();
        self.user_prefs.browse_mode
    }

    pub fn platform_core_mods(&self, platform_id: &str) -> Vec<&DiscoveredCoreMod> {
        self.core_mods
            .iter()
            .filter(|m| {
                m.entry
                    .platforms
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(platform_id))
            })
            .collect()
    }

    pub fn resolved_core_mod(&self, platform_id: &str) -> Option<&DiscoveredCoreMod> {
        let mods = self.platform_core_mods(platform_id);
        if mods.is_empty() {
            return None;
        }
        if let Some(pref) = self.user_prefs.platform_cores.get(platform_id) {
            if pref == "default" {
                return None;
            }
            if let Some(matched) = mods.iter().copied().find(|m| &m.entry.id == pref) {
                return Some(matched);
            }
        }
        mods.into_iter().find(|m| m.entry.priority > 0)
    }

    /// Resolve effective core Mod for a single game:
    /// 1. `user_prefs.game_cores[rom_path] == "default"` => force built-in platform core (`None`).
    /// 2. `user_prefs.game_cores[rom_path] == "<mod_core_id>"` => use matching Mod core for this platform.
    /// 3. Absent or stale => fall back to `resolved_core_mod(platform_id)`.
    pub fn resolved_game_core_mod(
        &self,
        platform_id: &str,
        rom_path: &Path,
    ) -> Option<&DiscoveredCoreMod> {
        let rom_key = rom_path.to_string_lossy();
        if let Some(pref) = self.user_prefs.game_cores.get(rom_key.as_ref()) {
            if pref == "default" {
                return None;
            }
            let mods = self.platform_core_mods(platform_id);
            if let Some(matched) = mods.into_iter().find(|m| &m.entry.id == pref) {
                return Some(matched);
            }
        }
        self.resolved_core_mod(platform_id)
    }

    fn format_core_mod_label(m: &DiscoveredCoreMod) -> String {
        if m.mod_id == BUILTIN_ALT_CORE_MOD_ID {
            m.entry.name.clone()
        } else {
            format!("{} (Mod)", m.entry.name)
        }
    }

    pub fn active_core_label(&self, platform: &PlatformDef) -> String {
        if let Some(m) = self.resolved_core_mod(&platform.id) {
            Self::format_core_mod_label(m)
        } else {
            platform.core.trim_end_matches("_libretro.so").to_string()
        }
    }

    pub fn active_game_core_label(&self, platform: &PlatformDef, rom_path: &Path) -> String {
        if let Some(m) = self.resolved_game_core_mod(&platform.id, rom_path) {
            Self::format_core_mod_label(m)
        } else {
            platform.core.trim_end_matches("_libretro.so").to_string()
        }
    }

    pub fn game_core_override_label(&self, platform: &PlatformDef, rom_path: &Path) -> String {
        let mods = self.platform_core_mods(&platform.id);
        let builtin = platform.core.trim_end_matches("_libretro.so");
        if mods.is_empty() {
            return format!("{builtin} (无 Mod)");
        }
        let rom_key = rom_path.to_string_lossy();
        match self.user_prefs.game_cores.get(rom_key.as_ref()).map(String::as_str) {
            Some("default") => format!("内置核心 ({builtin})"),
            Some(id) => {
                if let Some(m) = mods.into_iter().find(|m| &m.entry.id == id) {
                    Self::format_core_mod_label(m)
                } else {
                    format!("跟随平台 ({})", self.active_core_label(platform))
                }
            }
            None => format!("跟随平台 ({})", self.active_core_label(platform)),
        }
    }

    pub fn cycle_platform_core(&mut self, platform_id: &str, dir: i8) -> Option<String> {
        let mod_ids: Vec<(String, String)> = self
            .platform_core_mods(platform_id)
            .into_iter()
            .map(|m| (m.entry.id.clone(), Self::format_core_mod_label(m)))
            .collect();
        if mod_ids.is_empty() {
            return None;
        }
        let mut options: Vec<(String, String)> = vec![("default".into(), "默认核心".into())];
        options.extend(mod_ids);

        let cur_id = self
            .resolved_core_mod(platform_id)
            .map(|m| m.entry.id.as_str())
            .unwrap_or("default");
        let cur_idx = options
            .iter()
            .position(|(id, _)| id == cur_id)
            .unwrap_or(0);
        let next_idx = if dir < 0 {
            if cur_idx == 0 {
                options.len() - 1
            } else {
                cur_idx - 1
            }
        } else {
            (cur_idx + 1) % options.len()
        };
        let (next_id, next_label) = options[next_idx].clone();
        self.user_prefs
            .platform_cores
            .insert(platform_id.to_string(), next_id);
        self.save_user_prefs();
        Some(next_label)
    }

    pub fn cycle_game_core(
        &mut self,
        platform_id: &str,
        rom_path: &Path,
        dir: i8,
    ) -> Option<String> {
        let mod_ids: Vec<(String, String)> = self
            .platform_core_mods(platform_id)
            .into_iter()
            .map(|m| (m.entry.id.clone(), Self::format_core_mod_label(m)))
            .collect();
        if mod_ids.is_empty() {
            return None;
        }
        let mut options: Vec<(String, String)> = vec![
            (String::new(), "跟随平台".into()),
            ("default".into(), "内置核心".into()),
        ];
        options.extend(mod_ids);

        let rom_key = rom_path.to_string_lossy().into_owned();
        let cur_id = self
            .user_prefs
            .game_cores
            .get(&rom_key)
            .map(String::as_str)
            .unwrap_or("");
        let cur_idx = options
            .iter()
            .position(|(id, _)| id == cur_id)
            .unwrap_or(0);
        let next_idx = if dir < 0 {
            if cur_idx == 0 {
                options.len() - 1
            } else {
                cur_idx - 1
            }
        } else {
            (cur_idx + 1) % options.len()
        };
        let (next_id, next_label) = options[next_idx].clone();
        if next_id.is_empty() {
            self.user_prefs.game_cores.remove(&rom_key);
        } else {
            self.user_prefs.game_cores.insert(rom_key, next_id);
        }
        self.save_user_prefs();
        Some(next_label)
    }

    fn active_platform_id(&self) -> Option<String> {
        if let Some(lib) = self.active_library() {
            return Some(lib.platform.id.clone());
        }
        self.active_selected_row().map(|r| r.platform.id)
    }

    /// Display label for the currently selected platform's bezel preference.
    #[allow(dead_code)]
    pub fn active_platform_bezel_label(&self) -> String {
        let Some(pid) = self.active_platform_id() else {
            return "自动".to_string();
        };
        self.platform_bezel_label_for(&pid)
    }

    pub fn platform_bezel_label_for(&self, platform_id: &str) -> String {
        let pid = platform_id.trim().to_ascii_lowercase();
        match self.user_prefs.effective_platform_bezel(&pid) {
            None => "自动".to_string(),
            Some("off") => "关闭".to_string(),
            Some(fname) => fname
                .strip_suffix(".png")
                .or_else(|| fname.strip_suffix(".PNG"))
                .unwrap_or(fname)
                .to_string(),
        }
    }

    /// Cycle bezel selection for the active platform under its current AspectMode:
    /// 自动 -> 关闭 -> each `.png` in `Bezels/{integer,fit}/<platform_id>/`.
    #[allow(dead_code)]
    pub fn cycle_platform_bezel(&mut self, dir: i8) -> String {
        let Some(pid) = self.active_platform_id() else {
            return "自动".to_string();
        };
        self.cycle_platform_bezel_for(&pid, dir)
    }

    pub fn cycle_platform_bezel_for(&mut self, platform_id: &str, dir: i8) -> String {
        let pid = platform_id.trim().to_ascii_lowercase();
        let aspect_mode = flux_libretro::AspectMode::from_str_lossy(
            self.user_prefs.effective_aspect_mode_str(&pid),
        );
        let mut options: Vec<Option<String>> = vec![None, Some("off".to_string())];
        for fname in super::ingame::discover_platform_bezels_for_aspect(
            &super::ingame::default_bezels_dir(),
            &pid,
            aspect_mode,
        ) {
            options.push(Some(fname));
        }
        let cur = self.user_prefs.effective_platform_bezel(&pid);
        let cur_idx = options
            .iter()
            .position(|o| o.as_deref() == cur)
            .unwrap_or(0);
        let next_idx = if dir < 0 {
            if cur_idx == 0 {
                options.len() - 1
            } else {
                cur_idx - 1
            }
        } else {
            (cur_idx + 1) % options.len()
        };
        match &options[next_idx] {
            None => {
                self.user_prefs.platform_bezels.remove(&pid);
            }
            Some(val) => {
                self.user_prefs
                    .platform_bezels
                    .insert(pid.clone(), val.clone());
            }
        }
        self.save_user_prefs();
        self.platform_bezel_label_for(&pid)
    }

    pub fn toggle_bios_boot_anim(&mut self) -> bool {
        self.user_prefs.bios_boot_anim = !self.user_prefs.bios_boot_anim;
        self.save_user_prefs();
        self.user_prefs.bios_boot_anim
    }

    pub fn platform_supports_bios_option(&self, platform_id: &str) -> bool {
        let pid = platform_id.trim().to_ascii_lowercase();
        let bios_dir = flux_core::resolve_bios_dir_from_games(&self.games_dir);
        let report = flux_core::inspect_platform_bios(&bios_dir, &pid);
        report.supports_boot_anim
            || !flux_core::discover_boot_anim_bios_files(&bios_dir, &pid).is_empty()
    }

    #[allow(dead_code)]
    pub fn platform_bios_file_label(&self) -> String {
        let Some(pid) = self.active_platform_id() else {
            return "默认 / 自动".to_string();
        };
        self.platform_bios_file_label_for(&pid)
    }

    pub fn platform_bios_file_label_for(&self, platform_id: &str) -> String {
        let pid = platform_id.trim().to_ascii_lowercase();
        match self.user_prefs.effective_platform_bios_file(&pid) {
            Some(rel) => rel.to_string(),
            None => "默认 / 自动".to_string(),
        }
    }

    /// Cycle preferred BIOS file for the active platform: 默认 / 自动 -> installed candidate BIOS files.
    #[allow(dead_code)]
    pub fn cycle_platform_bios_file(&mut self, dir: i8) -> String {
        let Some(pid) = self.active_platform_id() else {
            return "默认 / 自动".to_string();
        };
        self.cycle_platform_bios_file_for(&pid, dir)
    }

    pub fn cycle_platform_bios_file_for(&mut self, platform_id: &str, dir: i8) -> String {
        let pid = platform_id.trim().to_ascii_lowercase();
        let bios_dir = flux_core::resolve_bios_dir_from_games(&self.games_dir);
        let mut options: Vec<Option<String>> = vec![None];
        for rel in flux_core::discover_boot_anim_bios_files(&bios_dir, &pid) {
            options.push(Some(rel));
        }
        let cur = self.user_prefs.effective_platform_bios_file(&pid);
        let cur_idx = options
            .iter()
            .position(|o| o.as_deref() == cur)
            .unwrap_or(0);
        let next_idx = if dir < 0 {
            if cur_idx == 0 {
                options.len() - 1
            } else {
                cur_idx - 1
            }
        } else {
            (cur_idx + 1) % options.len()
        };
        match &options[next_idx] {
            None => {
                self.user_prefs.platform_bios_files.remove(&pid);
            }
            Some(val) => {
                self.user_prefs
                    .platform_bios_files
                    .insert(pid.clone(), val.clone());
            }
        }
        self.save_user_prefs();
        self.platform_bios_file_label_for(&pid)
    }

    pub fn sys_menu_visibility(&self) -> super::menu::SysMenuVisibility {
        let has_custom_wallpaper = self.has_active_dynamic_bg_shader()
            || self.animated_bg.is_some()
            || self
                .user_prefs
                .wallpaper
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            || self
                .active_library()
                .and_then(|l| self.user_prefs.platform_wallpapers.get(&l.platform.id))
                .is_some_and(|s| !s.trim().is_empty());
        super::menu::SysMenuVisibility {
            has_custom_wallpaper,
            bezel_enabled: self.user_prefs.bezel_enabled,
            cloud_enabled: self.cloud_config.enabled,
            led_enabled: self.user_prefs.led_enabled,
            led_effect_disabled: self.is_led_effect_disabled(),
            led_color_source_disabled: self.is_led_color_source_disabled(),
            led_custom_color_disabled: self.is_led_custom_color_disabled(),
        }
    }

    pub fn rewind_mode_label(&self) -> &'static str {
        match self.user_prefs.rewind_mode {
            flux_mod::RewindMode::Auto => "自动 (2D 开 / 3D 关)",
            flux_mod::RewindMode::On => "始终开启",
            flux_mod::RewindMode::Off => "关闭",
        }
    }

    pub fn cycle_rewind_mode(&mut self, dir: i8) -> flux_mod::RewindMode {
        const ORDER: [flux_mod::RewindMode; 3] = [
            flux_mod::RewindMode::Auto,
            flux_mod::RewindMode::On,
            flux_mod::RewindMode::Off,
        ];
        let cur = ORDER
            .iter()
            .position(|&m| m == self.user_prefs.rewind_mode)
            .unwrap_or(0);
        let next = if dir < 0 {
            if cur == 0 {
                ORDER.len() - 1
            } else {
                cur - 1
            }
        } else {
            (cur + 1) % ORDER.len()
        };
        self.user_prefs.rewind_mode = ORDER[next];
        self.save_user_prefs();
        self.user_prefs.rewind_mode
    }

    fn fan_mode_cycle_order() -> [flux_mod::fan::FanMode; 7] {
        [
            flux_mod::fan::FanMode::Auto,
            flux_mod::fan::FanMode::FollowPerf,
            flux_mod::fan::FanMode::Quiet,
            flux_mod::fan::FanMode::Balanced,
            flux_mod::fan::FanMode::Performance,
            flux_mod::fan::FanMode::Turbo,
            flux_mod::fan::FanMode::Off,
        ]
    }

    pub fn global_fan_mode_label(&self) -> String {
        if let Some(ref pid) = self.user_prefs.fan.active_preset_id {
            if let Some(p) = self.user_prefs.fan.custom_presets.iter().find(|p| p.id == *pid) {
                return format!("预设: {}", p.name);
            }
        }
        self.user_prefs.fan.mode.label().to_string()
    }

    pub fn cycle_global_fan_mode(&mut self, dir: i8) -> flux_mod::fan::FanMode {
        let order = Self::fan_mode_cycle_order();
        let cur = order
            .iter()
            .position(|&m| m == self.user_prefs.fan.mode)
            .unwrap_or(0);
        let next = if dir < 0 {
            if cur == 0 {
                order.len() - 1
            } else {
                cur - 1
            }
        } else {
            (cur + 1) % order.len()
        };
        self.user_prefs.fan.active_preset_id = None;
        self.user_prefs.fan.mode = order[next];
        self.save_user_prefs();
        order[next]
    }

    pub fn platform_fan_mode_label(&self, platform_id: &str) -> String {
        let pid = platform_id.trim().to_ascii_lowercase();
        let Some(raw) = self.user_prefs.fan.platform_modes.get(&pid) else {
            return "跟随全局".to_string();
        };
        if let Some(preset_id) = raw.strip_prefix("preset:") {
            if let Some(p) = self
                .user_prefs
                .fan
                .custom_presets
                .iter()
                .find(|p| p.id == preset_id)
            {
                return format!("预设: {}", p.name);
            }
        }
        flux_mod::fan::FanMode::from_str_id(raw)
            .map(|m| m.label().to_string())
            .unwrap_or_else(|| raw.clone())
    }

    pub fn cycle_platform_fan_mode(&mut self, platform_id: &str, dir: i8) -> String {
        let pid = platform_id.trim().to_ascii_lowercase();
        let mut options: Vec<Option<&'static str>> = vec![None];
        for m in Self::fan_mode_cycle_order() {
            options.push(Some(m.as_str()));
        }
        let cur = self
            .user_prefs
            .fan
            .platform_modes
            .get(&pid)
            .map(|s| s.as_str());
        let cur_idx = options
            .iter()
            .position(|o| *o == cur)
            .unwrap_or(0);
        let next_idx = if dir < 0 {
            if cur_idx == 0 {
                options.len() - 1
            } else {
                cur_idx - 1
            }
        } else {
            (cur_idx + 1) % options.len()
        };
        match options[next_idx] {
            None => {
                self.user_prefs.fan.platform_modes.remove(&pid);
            }
            Some(sel) => {
                self.user_prefs
                    .fan
                    .platform_modes
                    .insert(pid.clone(), sel.to_string());
            }
        }
        self.save_user_prefs();
        self.platform_fan_mode_label(&pid)
    }

    pub fn adjust_brightness(&mut self, delta: i8) {
        let cur = self.user_prefs.effective_brightness_pct() as i16;
        let next = (cur + delta as i16).clamp(5, 100) as u8;
        self.user_prefs.brightness_pct = Some(next);
        let now = Instant::now();
        let speed = self.effective_anim_speed();
        self.brightness_osd = Some((next, now + Duration::from_millis(OsdAnim::HOLD_MS + OsdAnim::exit_ms(speed))));
        self.brightness_osd_anim.show(next, now, speed);
        super::hwctrl::apply_backlight_pct(next);
        self.save_user_prefs();
    }

    pub fn cycle_blue_light(&mut self, dir: i8) {
        self.user_prefs.display_color.blue_light =
            self.user_prefs.display_color.blue_light.cycle(dir);
        self.save_user_prefs();
    }

    pub fn cycle_handheld_color(&mut self, dir: i8) {
        self.user_prefs.display_color.handheld_color =
            self.user_prefs.display_color.handheld_color.cycle(dir);
        self.save_user_prefs();
    }

    pub fn cycle_gb_palette(&mut self, dir: i8) {
        self.user_prefs.display_color.gb_palette =
            self.user_prefs.display_color.gb_palette.cycle(dir);
        self.save_user_prefs();
    }

    pub fn display_color_uniforms(
        &self,
        platform_id: Option<&str>,
    ) -> crate::sdl2::DisplayColorUniforms {
        crate::sdl2::DisplayColorUniforms::from_prefs(&self.user_prefs.display_color, platform_id)
    }

    pub fn cycle_sleep_timeout(&mut self, dir: i8) {
        let presets = UserPrefs::SLEEP_TIMEOUT_PRESETS;
        let idx = presets
            .iter()
            .position(|&s| s == self.user_prefs.sleep_timeout_secs)
            .unwrap_or(2);
        let next = if dir < 0 {
            if idx == 0 { presets.len() - 1 } else { idx - 1 }
        } else {
            (idx + 1) % presets.len()
        };
        self.user_prefs.sleep_timeout_secs = presets[next];
        self.save_user_prefs();
    }

    pub fn sleep_timeout_label(&self) -> &'static str {
        match self.user_prefs.sleep_timeout_secs {
            0 => "关闭",
            60 => "1 分钟",
            180 => "3 分钟",
            300 => "5 分钟",
            600 => "10 分钟",
            _ => "3 分钟",
        }
    }

    pub fn cycle_sleep_to_poweroff(&mut self, dir: i8) {
        let presets = UserPrefs::SLEEP_TO_POWEROFF_PRESETS;
        let idx = presets
            .iter()
            .position(|&m| m == self.user_prefs.sleep_to_poweroff_mins)
            .unwrap_or(3);
        let next = if dir < 0 {
            if idx == 0 { presets.len() - 1 } else { idx - 1 }
        } else {
            (idx + 1) % presets.len()
        };
        self.user_prefs.sleep_to_poweroff_mins = presets[next];
        self.save_user_prefs();
    }

    pub fn sleep_to_poweroff_label(&self) -> &'static str {
        match self.user_prefs.sleep_to_poweroff_mins {
            0 => "关闭",
            15 => "15 分钟",
            30 => "30 分钟",
            60 => "1 小时",
            120 => "2 小时",
            _ => "1 小时",
        }
    }

    pub fn toggle_led_enabled(&mut self) {
        self.user_prefs.led_enabled = !self.user_prefs.led_enabled;
        self.save_user_prefs();
    }

    /// Continuous 5-step LED control: 0 (off) <-> 1 <-> 2 <-> 3 <-> 4.
    /// Left from 1 turns LEDs off (preserving last non-zero brightness for A-toggle);
    /// Right from off turns LEDs on at level 1.
    pub fn adjust_led_brightness(&mut self, dir: i8) {
        let cur = if self.user_prefs.led_enabled {
            self.user_prefs.effective_led_brightness() as i8
        } else {
            0
        };
        let next = (cur + dir).clamp(0, 4);
        if next == 0 {
            self.user_prefs.led_enabled = false;
        } else {
            self.user_prefs.led_enabled = true;
            self.user_prefs.led_brightness = next as u8;
        }
        self.save_user_prefs();
    }

    pub fn cycle_led_effect(&mut self, dir: i8) {
        self.user_prefs.led_effect = self.user_prefs.led_effect.cycle(dir);
        self.save_user_prefs();
    }

    pub fn cycle_led_bgm_mode(&mut self, dir: i8) {
        self.user_prefs.led_bgm_mode = self.user_prefs.led_bgm_mode.cycle(dir);
        self.save_user_prefs();
    }

    pub fn cycle_led_color_source(&mut self, dir: i8) -> LedColorSource {
        self.user_prefs.led_color_source = self.user_prefs.led_color_source.cycle(dir);
        self.ensure_static_wallpaper_if_needed();
        self.save_user_prefs();
        self.user_prefs.led_color_source
    }

    pub fn cycle_led_custom_color(&mut self, dir: i8) {
        self.user_prefs.led_custom_color =
            cycle_led_custom_color(&self.user_prefs.led_custom_color, dir).to_string();
        self.save_user_prefs();
    }

    pub fn toggle_led_off_in_game(&mut self) {
        self.user_prefs.led_off_in_game = !self.user_prefs.led_off_in_game;
        self.save_user_prefs();
    }

    pub fn is_led_effect_disabled(&self) -> bool {
        self.user_prefs.led_bgm_mode.is_active()
    }

    pub fn is_led_color_source_disabled(&self) -> bool {
        self.user_prefs.led_bgm_mode == LedBgmMode::NeonSpectrum
            || (!self.user_prefs.led_bgm_mode.is_active()
                && matches!(
                    self.user_prefs.led_effect,
                    LedEffect::Rainbow | LedEffect::RainbowBreath
                ))
    }

    pub fn is_led_custom_color_disabled(&self) -> bool {
        self.is_led_color_source_disabled()
            || self.user_prefs.led_color_source != LedColorSource::Custom
    }

    pub fn cycle_dpad_debounce(&mut self, dir: i8) {
        self.user_prefs.dpad_debounce = self.user_prefs.dpad_debounce.cycle(dir);
        self.save_user_prefs();
    }

    pub fn toggle_trigger_digital(&mut self) {
        self.user_prefs.trigger_digital = !self.user_prefs.trigger_digital;
        self.save_user_prefs();
    }

    pub fn cycle_perf_profile(&mut self, dir: i8) {
        self.user_prefs.perf_profile = self.user_prefs.perf_profile.cycle(dir);
        super::hwctrl::apply_perf_profile_for_context(
            self.user_prefs.perf_profile,
            None,
            super::hwctrl::PerfContext::Menu,
        );
        self.save_user_prefs();
    }

    pub fn global_perf_display_label(&self) -> &'static str {
        if self.user_prefs.perf_profile == flux_mod::PerfProfile::Auto {
            "自动 (按平台)"
        } else {
            self.user_prefs.perf_profile.label()
        }
    }

    pub fn cycle_platform_perf(
        &mut self,
        platform_id: &str,
        dir: i8,
    ) -> Option<flux_mod::PerfProfile> {
        let key = platform_id.trim().to_ascii_lowercase();
        let cur = self.user_prefs.platform_perf_override(&key);
        let next = flux_mod::cycle_perf_override(cur, dir);
        match next {
            Some(p) => {
                self.user_prefs.platform_perf.insert(key, p);
            }
            None => {
                self.user_prefs.platform_perf.remove(&key);
                self.user_prefs.platform_perf.remove(platform_id);
            }
        }
        self.save_user_prefs();
        next
    }

    pub fn cycle_game_perf(&mut self, rom_path: &str, dir: i8) -> Option<flux_mod::PerfProfile> {
        let cur = self.user_prefs.game_perf_override(rom_path);
        let next = flux_mod::cycle_perf_override(cur, dir);
        match next {
            Some(p) => {
                self.user_prefs
                    .game_perf
                    .insert(rom_path.to_string(), p);
            }
            None => {
                self.user_prefs.game_perf.remove(rom_path);
            }
        }
        self.save_user_prefs();
        next
    }

    pub fn platform_perf_override_label(&self, platform: &PlatformDef) -> String {
        if let Some(ov) = self.user_prefs.platform_perf_override(&platform.id) {
            ov.label().to_string()
        } else {
            let hint = platform
                .perf_profile
                .as_deref()
                .and_then(flux_mod::PerfProfile::from_str_opt);
            let eff = self
                .user_prefs
                .effective_perf_profile_with_hint(&platform.id, hint);
            format!("跟随全局 ({})", eff.label())
        }
    }

    pub fn game_perf_override_label(&self, platform: &PlatformDef, rom_path: &str) -> String {
        if let Some(ov) = self.user_prefs.game_perf_override(rom_path) {
            ov.label().to_string()
        } else {
            let hint = platform
                .perf_profile
                .as_deref()
                .and_then(flux_mod::PerfProfile::from_str_opt);
            let eff = self
                .user_prefs
                .effective_perf_profile_for_game(&platform.id, None, hint);
            format!("跟随平台 ({})", eff.label())
        }
    }

    pub fn cycle_platform_render_scale(
        &mut self,
        platform_id: &str,
        dir: i8,
    ) -> Option<flux_mod::RenderScale> {
        let key = platform_id.trim().to_ascii_lowercase();
        let cur = self.user_prefs.platform_render_scale_override(&key);
        let next = flux_mod::cycle_render_scale_override(cur, dir);
        match next {
            Some(s) => {
                self.user_prefs.platform_render_scale.insert(key, s);
            }
            None => {
                self.user_prefs.platform_render_scale.remove(&key);
                self.user_prefs.platform_render_scale.remove(platform_id);
            }
        }
        self.save_user_prefs();
        next
    }

    pub fn cycle_game_render_scale(
        &mut self,
        rom_path: &str,
        dir: i8,
    ) -> Option<flux_mod::RenderScale> {
        let cur = self.user_prefs.game_render_scale_override(rom_path);
        let next = flux_mod::cycle_render_scale_override(cur, dir);
        match next {
            Some(s) => {
                self.user_prefs
                    .game_render_scale
                    .insert(rom_path.to_string(), s);
            }
            None => {
                self.user_prefs.game_render_scale.remove(rom_path);
            }
        }
        self.save_user_prefs();
        next
    }

    pub fn platform_render_scale_override_label(&self, platform: &PlatformDef) -> String {
        if let Some(ov) = self.user_prefs.platform_render_scale_override(&platform.id) {
            ov.label().to_string()
        } else {
            "默认 (1x 原生)".to_string()
        }
    }

    pub fn game_render_scale_override_label(&self, platform: &PlatformDef, rom_path: &str) -> String {
        if let Some(ov) = self.user_prefs.game_render_scale_override(rom_path) {
            ov.label().to_string()
        } else {
            let eff = self.user_prefs.effective_render_scale(&platform.id, None);
            format!("跟随平台 ({})", eff.short_label())
        }
    }

    pub fn cycle_fast_forward_speed(&mut self, dir: i8) {
        self.user_prefs.cycle_fast_forward_speed(dir as i32);
        self.save_user_prefs();
    }

    pub fn toggle_bgm_enabled(&mut self) {
        self.user_prefs.bgm_enabled = !self.user_prefs.bgm_enabled;
        self.save_user_prefs();
    }

    pub fn adjust_volume(&mut self, delta: i8) {
        let next = (self.system_volume as i16 + delta as i16).clamp(0, 100) as u8;
        self.system_volume = next;
        match self.active_audio_output {
            AudioOutputRoute::Speaker => self.user_prefs.volume_speaker = Some(next),
            AudioOutputRoute::Headphone => self.user_prefs.volume_headphone = Some(next),
        }
        self.save_user_prefs();
        let now = Instant::now();
        let speed = self.effective_anim_speed();
        self.volume_osd = Some((next, now + Duration::from_millis(OsdAnim::HOLD_MS + OsdAnim::exit_ms(speed))));
        self.volume_osd_anim.show(next, now, speed);
        apply_rk817_volume_async(next);
    }

    /// Poll 3.5mm headphone audio state and switch output + memory volume (P1-5).
    pub fn poll_audio_output_switch(&mut self) -> Option<String> {
        let detected = detect_audio_output_route();
        if detected == self.active_audio_output {
            return None;
        }
        match self.active_audio_output {
            AudioOutputRoute::Speaker => self.user_prefs.volume_speaker = Some(self.system_volume),
            AudioOutputRoute::Headphone => {
                self.user_prefs.volume_headphone = Some(self.system_volume);
            }
        }
        self.active_audio_output = detected;
        let target_vol = resolve_output_volume_on_switch(
            detected,
            self.system_volume,
            self.user_prefs.volume_speaker,
            self.user_prefs.volume_headphone,
        );
        self.system_volume = target_vol;
        match detected {
            AudioOutputRoute::Speaker => self.user_prefs.volume_speaker = Some(target_vol),
            AudioOutputRoute::Headphone => self.user_prefs.volume_headphone = Some(target_vol),
        }
        self.save_user_prefs();
        apply_audio_route_and_volume_async(detected, target_vol);
        let now = Instant::now();
        let speed = self.effective_anim_speed();
        self.volume_osd = Some((
            target_vol,
            now + Duration::from_millis(OsdAnim::HOLD_MS + OsdAnim::exit_ms(speed)),
        ));
        self.volume_osd_anim.show(target_vol, now, speed);
        Some(format!("音频输出: {}（音量 {target_vol}%）", detected.label()))
    }

    /// Switch USB-C OTG / gadget role mode (P1-6). Reboot always defaults back to ADB.
    pub fn cycle_usb_otg_mode(&mut self, dir: i8) -> Result<String, String> {
        let next = self.usb_otg_mode.cycle(dir);
        apply_usb_otg_mode(next)?;
        self.usb_otg_mode = next;
        Ok(format!("USB 模式已切换: {}（重启恢复默认）", next.label()))
    }

    pub fn apply_theme_assets(&mut self, canvas: &mut Canvas) {
        let loaded = &self.themes[self.theme_idx];
        let font_path = self
            .resolve_user_font_path()
            .or_else(|| loaded.resolved_font_path());
        canvas.set_custom_font(font_path.as_deref());
        // Release old decoded background/theme assets BEFORE decoding the replacement so
        // hot-reloading a large GIF/APNG or switching animation_speed never double-buffers
        // two ~36 MiB frame sets simultaneously in RAM.
        let bg_path = loaded.resolved_background_path();
        let anim_spec = loaded.resolve_animated_bg_path();
        self.bg_image = None;
        self.animated_bg = None;
        self.theme_asset_cache.clear();
        self.theme_phase2_warmed = false;
        self.bg_cache.clear();

        self.bg_image = bg_path.and_then(|p| load_png(&p));
        self.animated_bg = anim_spec.and_then(|(path, require_multi_frame)| {
            crate::anim_bg::AnimatedBg::load_from_file(&path, require_multi_frame)
        });
        self.animated_bg_frame = 0;
        let now = Instant::now();
        self.dynamic_bg_epoch = now;
        self.dynamic_bg_last_tick = now;
        self.dynamic_bg_time_secs.set(0.0);
        self.dynamic_bg_last_sample.set(None);
    }

    /// Resolve the active GPU dynamic background shader preset:
    /// 1. Explicit user choice in Settings (`user_prefs.dynamic_bg_shader`, including `None`).
    /// 2. Active theme's `[background].shader` if set.
    /// 3. `None` when a theme GIF/APNG, theme static `bg_image`, or user custom wallpaper is active.
    /// 4. Built-in default: `BgShaderPreset::Waves` (丝带波浪, follows active platform accent color).
    pub fn effective_dynamic_bg_shader(&self) -> flux_mod::BgShaderPreset {
        if let Some(preset) = self.user_prefs.dynamic_bg_shader {
            return preset;
        }
        let theme_shader = self.theme().effective_background().shader;
        if theme_shader.is_active() {
            return theme_shader;
        }
        if self.animated_bg.is_some()
            || self.bg_image.is_some()
            || self.active_wallpaper_key.is_some()
        {
            return flux_mod::BgShaderPreset::None;
        }
        flux_mod::BgShaderPreset::Waves
    }

    /// Returns `true` when a GPU dynamic background shader is active
    /// and global animations are not disabled (`AnimationSpeed::Off`).
    pub fn has_active_dynamic_bg_shader(&self) -> bool {
        self.effective_anim_speed() != AnimationSpeed::Off
            && self.effective_dynamic_bg_shader().is_active()
    }

    /// Returns `true` when the active background has a visual backdrop (either a decoded
    /// static wallpaper or a live GPU dynamic background shader) so readability scrims stay
    /// consistent even when static wallpaper decode is deferred at cold boot.
    pub fn has_backdrop_visual(&self) -> bool {
        self.wallpaper_image.is_some() || self.has_active_dynamic_bg_shader()
    }

    /// Returns `true` when the static wallpaper image (or its dominant color) is actively
    /// needed right now; false when a GPU dynamic shader renders the backdrop and neither
    /// accent nor LED color follows the wallpaper.
    fn needs_static_wallpaper_now(&self) -> bool {
        !self.has_active_dynamic_bg_shader()
            || self.user_prefs.accent_mode == AccentColorMode::FollowWallpaper
            || self.user_prefs.led_color_source == LedColorSource::FollowWallpaper
    }

    fn ensure_static_wallpaper_if_needed(&mut self) {
        if self.wallpaper_image.is_none() && self.needs_static_wallpaper_now() {
            self.load_active_wallpaper_only();
        }
    }

    /// Darkening veil opacity (`0.0..=0.85`) applied over animated backgrounds for UI contrast.
    /// Honors explicit user `wallpaper_dim` when configured, falling back to theme default dim.
    pub fn effective_dynamic_bg_dim(&self) -> f32 {
        self.user_prefs
            .wallpaper_dim
            .unwrap_or_else(|| self.theme().effective_background().effective_dim())
            .clamp(0.0, 0.85)
    }

    /// Build GLES2 uniform snapshot for the active dynamic background shader at `now`.
    /// Returns an inactive (`preset = 0`) struct when disabled or `AnimationSpeed::Off`.
    pub fn dynamic_bg_uniforms(&self, now: Instant) -> crate::sdl2::DynamicBgUniforms {
        let shader = self.effective_dynamic_bg_shader();
        if self.effective_anim_speed() == AnimationSpeed::Off || !shader.is_active() {
            return crate::sdl2::DynamicBgUniforms::default();
        }
        let bg = self.theme().effective_background();
        let to_rgb = |hex: &str, fallback: u32| -> [f32; 3] {
            let argb = parse_hex_color(hex, fallback);
            [
                ((argb >> 16) & 0xFF) as f32 / 255.0,
                ((argb >> 8) & 0xFF) as f32 / 255.0,
                (argb & 0xFF) as f32 / 255.0,
            ]
        };
        let color_a = bg
            .color_a
            .as_deref()
            .map(|h| to_rgb(h, 0xFF0D_1018))
            .unwrap_or_else(|| to_rgb(&self.theme().bg_color, 0xFF0D_1018));
        let color_b = bg
            .color_b
            .as_deref()
            .map(|h| to_rgb(h, 0xFF08_0A10))
            .unwrap_or([
                (color_a[0] * 0.55).clamp(0.0, 1.0),
                (color_a[1] * 0.58).clamp(0.0, 1.0),
                (color_a[2] * 0.68).clamp(0.0, 1.0),
            ]);
        let accent_argb = self.current_display_accent(now);
        let accent = [
            ((accent_argb >> 16) & 0xFF) as f32 / 255.0,
            ((accent_argb >> 8) & 0xFF) as f32 / 255.0,
            (accent_argb & 0xFF) as f32 / 255.0,
        ];
        let speed_mul = match self.effective_anim_speed() {
            AnimationSpeed::Off => 0.0,
            AnimationSpeed::Fast => 1.35,
            AnimationSpeed::Full => 1.0,
        };
        const DYNAMIC_BG_TIME_WRAP_SECS: f64 = 3600.0;
        // Clamp per-frame delta to 50ms (~3 frames) so post-boot init stalls, shader compile,
        // or sleep/wake pauses resume smoothly from the exact frozen frame with zero jump.
        const DYNAMIC_BG_MAX_FRAME_DT_SECS: f64 = 0.05;
        let dt = match self.dynamic_bg_last_sample.get() {
            Some(prev) => now
                .saturating_duration_since(prev)
                .as_secs_f64()
                .min(DYNAMIC_BG_MAX_FRAME_DT_SECS),
            None => 0.0,
        };
        let next_time = (self.dynamic_bg_time_secs.get()
            + dt * bg.effective_speed() as f64 * speed_mul as f64)
            .rem_euclid(DYNAMIC_BG_TIME_WRAP_SECS);
        self.dynamic_bg_time_secs.set(next_time);
        self.dynamic_bg_last_sample.set(Some(now));
        let elapsed = next_time as f32;
        crate::sdl2::DynamicBgUniforms {
            preset: shader.as_uniform_id(),
            time_secs: elapsed,
            intensity: bg.effective_intensity(),
            color_a,
            color_b,
            accent,
            dim: self.effective_dynamic_bg_dim(),
        }
    }

    /// Advance dynamic background timing (GLES2 shader cadence or GIF/APNG frame index)
    /// and distinguish GPU shader-only ticks (which can reuse the cached VRAM UI texture
    /// with zero CPU `render_frame`) from animated image frame flips (which need a CPU blit).
    pub fn tick_dynamic_bg_kind(&mut self, now: Instant) -> DynamicBgTick {
        if self.effective_anim_speed() == AnimationSpeed::Off {
            self.animated_bg_frame = 0;
            return DynamicBgTick::None;
        }
        let bg = self.theme().effective_background();
        if self.effective_dynamic_bg_shader().is_active() {
            let fps = bg.effective_shader_fps() as u64;
            // At >=60 FPS let every VSync tick present a fresh shader frame without
            // sub-frame jitter dropping 60 FPS down to 30 FPS.
            let interval = if fps >= 60 {
                Duration::ZERO
            } else {
                // Subtract 2ms slack so 30 FPS (31ms) aligns cleanly with 2x16.6ms VSync ticks
                // instead of slipping to 3x16ms (~20 FPS) under idle delay(16).
                Duration::from_millis((1000 / fps.max(1)).saturating_sub(2).max(15))
            };
            if now.saturating_duration_since(self.dynamic_bg_last_tick) >= interval {
                self.dynamic_bg_last_tick = now;
                return DynamicBgTick::ShaderOnly;
            }
            return DynamicBgTick::None;
        }
        if let Some(anim) = self.animated_bg.as_ref() {
            if anim.frame_count() <= 1 {
                return DynamicBgTick::None;
            }
            let fps_cap = bg.effective_anim_image_fps();
            let elapsed_ms = now
                .saturating_duration_since(self.dynamic_bg_epoch)
                .as_millis() as u64;
            let next_frame = anim.frame_index_at(elapsed_ms, fps_cap);
            if next_frame != self.animated_bg_frame {
                self.animated_bg_frame = next_frame;
                self.dynamic_bg_last_tick = now;
                return DynamicBgTick::AnimatedImage;
            }
        }
        DynamicBgTick::None
    }

    /// Advance dynamic background timing (GLES2 shader cadence or GIF/APNG frame index).
    /// Returns `true` when a new frame should be presented. Guaranteed `false` (0% idle CPU)
    /// when disabled or when `AnimationSpeed::Off`.
    #[cfg(test)]
    pub fn tick_dynamic_bg(&mut self, now: Instant) -> bool {
        self.tick_dynamic_bg_kind(now) != DynamicBgTick::None
    }

    pub fn set_toast(&mut self, msg: impl Into<String>) {
        self.status_msg = Some((msg.into(), Instant::now() + Duration::from_millis(1800)));
    }

    pub fn visible_tabs(&self) -> Vec<CategoryTab> {
        CategoryTab::visible_tabs(self.user_prefs.show_recent_tab)
    }

    pub fn current_category(&self) -> CategoryTab {
        let tabs = self.visible_tabs();
        tabs.get(self.cat_idx).copied().unwrap_or(CategoryTab::All)
    }

    pub fn is_virtual_tab(&self) -> bool {
        matches!(
            self.current_category(),
            CategoryTab::Recent | CategoryTab::Favorite
        )
    }

    pub fn virtual_filter_platform(&self) -> Option<&PlatformDef> {
        if !self.is_virtual_tab() {
            return None;
        }
        let pid = self.virtual_platform_filter.as_deref()?;
        self.libraries
            .iter()
            .map(|l| &l.platform)
            .find(|p| p.id == pid)
            .or_else(|| self.catalog.platforms.iter().find(|p| p.id == pid))
    }

    pub fn filtered_libraries(&self) -> Vec<&PlatformLibrary> {
        let cat = self.current_category();
        self.libraries
            .iter()
            .filter(|lib| cat.matches(lib.platform.category))
            .collect()
    }

    pub fn filtered_platform_count(&self) -> usize {
        if self.is_virtual_tab() {
            1
        } else {
            self.filtered_libraries().len()
        }
    }

    fn raw_virtual_games(&self, cat: CategoryTab) -> Vec<ActiveGameRow> {
        match cat {
            CategoryTab::Recent => {
                let mut rows = Vec::new();
                for meta in self.play_stats.recent_entries(64) {
                    if let Some((lib, game)) = self.find_game_by_rom_path(&meta.rom_path) {
                        rows.push(ActiveGameRow {
                            platform: lib.platform.clone(),
                            game: game.clone(),
                        });
                    }
                }
                rows
            }
            CategoryTab::Favorite => {
                let mut rows = Vec::new();
                for meta in self.play_stats.favorite_entries() {
                    if let Some((lib, game)) = self.find_game_by_rom_path(&meta.rom_path) {
                        rows.push(ActiveGameRow {
                            platform: lib.platform.clone(),
                            game: game.clone(),
                        });
                    }
                }
                rows
            }
            _ => Vec::new(),
        }
    }

    pub fn apply_game_list_sort(&self, mut rows: Vec<ActiveGameRow>) -> Vec<ActiveGameRow> {
        match self.game_list_sort {
            GameListSort::NameAsc => rows,
            GameListSort::RecentPlayed => {
                rows.sort_by(|a, b| {
                    let ta = self
                        .play_stats
                        .get(&a.game.rom_path.to_string_lossy())
                        .map(|m| m.last_played_unix)
                        .unwrap_or(0);
                    let tb = self
                        .play_stats
                        .get(&b.game.rom_path.to_string_lossy())
                        .map(|m| m.last_played_unix)
                        .unwrap_or(0);
                    tb.cmp(&ta).then_with(|| a.game.title.cmp(&b.game.title))
                });
                rows
            }
            GameListSort::MostPlayed => {
                rows.sort_by(|a, b| {
                    let sa = self
                        .play_stats
                        .get(&a.game.rom_path.to_string_lossy())
                        .map(|m| m.play_seconds)
                        .unwrap_or(0);
                    let sb = self
                        .play_stats
                        .get(&b.game.rom_path.to_string_lossy())
                        .map(|m| m.play_seconds)
                        .unwrap_or(0);
                    sb.cmp(&sa).then_with(|| a.game.title.cmp(&b.game.title))
                });
                rows
            }
            GameListSort::UnplayedOnly => rows
                .into_iter()
                .filter(|r| {
                    self.play_stats
                        .get(&r.game.rom_path.to_string_lossy())
                        .map(|m| m.play_count == 0)
                        .unwrap_or(true)
                })
                .collect(),
            GameListSort::FavoritesOnly => rows
                .into_iter()
                .filter(|r| self.play_stats.is_favorite(&r.game.rom_path.to_string_lossy()))
                .collect(),
        }
    }

    pub fn cycle_game_list_sort(&mut self, forward: bool) -> &'static str {
        self.game_list_sort = if forward {
            self.game_list_sort.next()
        } else {
            self.game_list_sort.prev()
        };
        self.game_idx = 0;
        self.game_scroll = 0;
        self.cursor_y_anim = 0.0;
        self.carousel_offset = 0.0;
        self.reset_marquee();
        self.game_list_sort.label()
    }

    pub fn pick_random_game(&self) -> Option<ActiveGameRow> {
        let mut pool = self.active_games();
        if pool.is_empty() {
            for lib in &self.libraries {
                for g in &lib.games {
                    pool.push(ActiveGameRow {
                        platform: lib.platform.clone(),
                        game: g.clone(),
                    });
                }
            }
        }
        if pool.is_empty() {
            return None;
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize ^ (d.as_secs() as usize).wrapping_mul(2654435761))
            .unwrap_or(self.game_idx);
        let idx = (nanos ^ self.game_idx.wrapping_mul(31)) % pool.len();
        Some(pool.swap_remove(idx))
    }

    pub fn open_game_switcher(&mut self) -> bool {
        let saves_root = super::ingame::saves_root_dir();
        let mut cards = Vec::new();
        for meta in self.play_stats.recent_entries(24) {
            let found = self.libraries.iter().find_map(|lib| {
                lib.games
                    .iter()
                    .find(|g| g.rom_path.to_string_lossy() == meta.rom_path)
                    .or_else(|| {
                        if lib.platform.id == meta.platform_id {
                            let target_name = Path::new(&meta.rom_path).file_name();
                            lib.games.iter().find(|g| g.rom_path.file_name() == target_name)
                        } else {
                            None
                        }
                    })
                    .map(|g| ActiveGameRow {
                        platform: lib.platform.clone(),
                        game: g.clone(),
                    })
            });
            let Some(row) = found else {
                continue;
            };
            let resume_path = super::ingame::rom_resume_state_path(
                &saves_root,
                &row.platform.id,
                &row.game.rom_path,
            );
            let thumb_candidate = super::ingame::rom_save_state_thumb_path(&resume_path);
            let has_resume_state = resume_path.is_file();
            let thumb_path = if thumb_candidate.is_file() {
                Some(thumb_candidate)
            } else {
                row.game.cover_path.clone()
            };
            cards.push(GameSwitcherCard {
                row,
                thumb_path,
                has_resume_state,
                play_seconds: meta.play_seconds,
                play_count: meta.play_count,
            });
        }
        if cards.is_empty() {
            self.set_toast("暂无最近游玩记录".to_string());
            return false;
        }
        self.game_switcher = Some(GameSwitcherState {
            cards,
            selected_idx: 0,
        });
        true
    }

    pub fn remove_selected_switcher_card(&mut self) -> Option<String> {
        let sw = self.game_switcher.as_mut()?;
        if sw.cards.is_empty() {
            self.game_switcher = None;
            return None;
        }
        let idx = sw.selected_idx.min(sw.cards.len() - 1);
        let removed = sw.cards.remove(idx);
        let title = removed.row.game.title.clone();
        let rom_key = removed.row.game.rom_path.to_string_lossy().to_string();
        if let Some(entry) = self.play_stats.entries.get_mut(&rom_key) {
            entry.last_played_unix = 0;
            self.browse_cache_epoch = self.browse_cache_epoch.wrapping_add(1);
            self.browse_cache.borrow_mut().take();
        }
        if let Some(ref p) = self.play_stats_path {
            let _ = self.play_stats.save(p);
        }
        let saves_root = super::ingame::saves_root_dir();
        let resume_path = super::ingame::rom_resume_state_path(
            &saves_root,
            &removed.row.platform.id,
            &removed.row.game.rom_path,
        );
        let thumb_path = super::ingame::rom_save_state_thumb_path(&resume_path);
        let _ = std::fs::remove_file(&resume_path);
        let _ = std::fs::remove_file(&thumb_path);
        if let Ok(mut guard) = self.resume_state_index.write() {
            if let Some(set) = guard.as_mut() {
                set.remove(&resume_path);
            }
        }
        if sw.cards.is_empty() {
            self.game_switcher = None;
        } else {
            sw.selected_idx = idx.min(sw.cards.len() - 1);
        }
        Some(title)
    }

    pub fn build_play_stats_modal(&self) -> (String, Vec<String>) {
        let mut total_secs: u64 = 0;
        let mut total_launches: u64 = 0;
        let mut played_games: usize = 0;
        let mut fav_games: usize = 0;
        let mut plat_secs: BTreeMap<String, u64> = BTreeMap::new();
        let mut ranked: Vec<&flux_core::GamePlayMeta> = Vec::new();

        for meta in self.play_stats.entries.values() {
            if meta.favorite {
                fav_games += 1;
            }
            if meta.play_count > 0 || meta.play_seconds > 0 {
                played_games += 1;
                total_secs = total_secs.saturating_add(meta.play_seconds);
                total_launches = total_launches.saturating_add(meta.play_count as u64);
                *plat_secs.entry(meta.platform_id.clone()).or_insert(0) += meta.play_seconds;
                ranked.push(meta);
            }
        }

        let total_dur = if total_secs == 0 {
            "0m".to_string()
        } else {
            flux_core::format_play_duration(total_secs)
                .trim_start_matches("已玩 ")
                .to_string()
        };

        let mut lines = vec![
            format!("累计总时长: {total_dur}  ·  启动次数: {total_launches} 次"),
            format!("已游玩游戏: {played_games} 款  ·  已收藏: {fav_games} 款"),
            String::new(),
        ];

        let mut top_plats: Vec<(String, u64)> = plat_secs.into_iter().collect();
        top_plats.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        if !top_plats.is_empty() {
            let summary: Vec<String> = top_plats
                .into_iter()
                .take(3)
                .map(|(pid, secs)| {
                    let dur = if secs == 0 {
                        "0m".to_string()
                    } else {
                        flux_core::format_play_duration(secs)
                            .trim_start_matches("已玩 ")
                            .to_string()
                    };
                    format!("{} {}", pid.to_uppercase(), dur)
                })
                .collect();
            lines.push(format!("常玩平台: {}", summary.join("  |  ")));
            lines.push(String::new());
        }

        ranked.sort_by(|a, b| {
            b.play_seconds
                .cmp(&a.play_seconds)
                .then_with(|| b.play_count.cmp(&a.play_count))
                .then_with(|| a.title.cmp(&b.title))
        });

        if ranked.is_empty() {
            lines.push("还没有游戏游玩时长记录，启动任意游戏后自动统计。".to_string());
        } else {
            lines.push("游玩时长排行 Top 5:".to_string());
            for (i, m) in ranked.into_iter().take(5).enumerate() {
                let dur = if m.play_seconds == 0 {
                    "<1m".to_string()
                } else {
                    flux_core::format_play_duration(m.play_seconds)
                        .trim_start_matches("已玩 ")
                        .to_string()
                };
                lines.push(format!(
                    "{}. {} [{}]  {} · {}次",
                    i + 1,
                    m.title,
                    m.platform_id.to_uppercase(),
                    dur,
                    m.play_count
                ));
            }
        }

        ("游玩统计总览".to_string(), lines)
    }

    pub fn open_screenshot_gallery(&mut self) -> bool {
        let root = super::ingame::screenshots_root_dir();
        let mut items: Vec<ScreenshotItem> = Vec::new();
        if let Ok(plat_dirs) = std::fs::read_dir(&root) {
            for ent in plat_dirs.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    let plat_id = ent.file_name().to_string_lossy().to_string();
                    if let Ok(files) = std::fs::read_dir(&p) {
                        for f in files.flatten() {
                            let fp = f.path();
                            if fp
                                .extension()
                                .and_then(|e| e.to_str())
                                .is_some_and(|e| e.eq_ignore_ascii_case("png"))
                            {
                                let modified_unix = f
                                    .metadata()
                                    .ok()
                                    .and_then(|m| m.modified().ok())
                                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                                    .map(|d| d.as_secs())
                                    .unwrap_or(0);
                                items.push(ScreenshotItem {
                                    filename: f.file_name().to_string_lossy().to_string(),
                                    platform_id: plat_id.clone(),
                                    path: fp,
                                    modified_unix,
                                });
                            }
                        }
                    }
                } else if p
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("png"))
                {
                    let modified_unix = ent
                        .metadata()
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    items.push(ScreenshotItem {
                        filename: ent.file_name().to_string_lossy().to_string(),
                        platform_id: "misc".to_string(),
                        path: p,
                        modified_unix,
                    });
                }
            }
        }
        items.sort_by(|a, b| {
            b.modified_unix
                .cmp(&a.modified_unix)
                .then_with(|| b.filename.cmp(&a.filename))
        });
        if items.is_empty() {
            self.set_toast("暂无游戏截图 · 游戏中按截图热键即可保存".to_string());
            return false;
        }
        self.screenshot_gallery = Some(ScreenshotGalleryState {
            items,
            selected_idx: 0,
        });
        true
    }

    pub fn delete_selected_screenshot(&mut self) -> Option<String> {
        let gal = self.screenshot_gallery.as_mut()?;
        if gal.items.is_empty() {
            self.screenshot_gallery = None;
            return None;
        }
        let idx = gal.selected_idx.min(gal.items.len() - 1);
        let removed = gal.items.remove(idx);
        let _ = std::fs::remove_file(&removed.path);
        if gal.items.is_empty() {
            self.screenshot_gallery = None;
        } else {
            gal.selected_idx = idx.min(gal.items.len() - 1);
        }
        Some(removed.filename)
    }

    pub fn active_games(&self) -> Vec<ActiveGameRow> {
        match self.current_category() {
            cat @ (CategoryTab::Recent | CategoryTab::Favorite) => {
                let rows = self.raw_virtual_games(cat);
                if let Some(ref pid) = self.virtual_platform_filter {
                    rows.into_iter()
                        .filter(|r| r.platform.id == *pid)
                        .collect()
                } else {
                    rows
                }
            }
            _ => {
                let rows = self
                    .active_library()
                    .map(|lib| {
                        lib.games
                            .iter()
                            .map(|g| ActiveGameRow {
                                platform: lib.platform.clone(),
                                game: g.clone(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.apply_game_list_sort(rows)
            }
        }
    }

    /// Project the current platform/tab list into visible `BrowseItem` rows.
    /// In `BrowseMode::Folder` on a real platform tab, immediate subdirectories under
    /// `current_folder` appear first, followed by games directly inside `current_folder`.
    pub fn active_browse_items(&self) -> Vec<BrowseItem> {
        if self.is_virtual_tab() || self.user_prefs.browse_mode == BrowseMode::Flat {
            return self
                .active_games()
                .into_iter()
                .map(BrowseItem::Game)
                .collect();
        }
        let Some(lib) = self.active_library() else {
            return Vec::new();
        };
        let plat_dir = find_platform_dir(&self.games_dir, &lib.platform.rom_dir)
            .unwrap_or_else(|| self.games_dir.join(&lib.platform.rom_dir));
        let prefix = self.current_folder.as_deref();

        let mut folders: BTreeMap<String, (String, usize)> = BTreeMap::new();
        let mut games: Vec<BrowseItem> = Vec::new();

        for g in &lib.games {
            let rel = game_rel_dir(&g.rom_path, &plat_dir);
            match (prefix, rel.as_deref()) {
                (None, None) => {
                    games.push(BrowseItem::Game(ActiveGameRow {
                        platform: lib.platform.clone(),
                        game: g.clone(),
                    }));
                }
                (None, Some(r)) => {
                    let top = r.split('/').next().unwrap_or(r);
                    let entry = folders
                        .entry(top.to_string())
                        .or_insert_with(|| (top.to_string(), 0));
                    entry.1 += 1;
                }
                (Some(cur), Some(r)) if r == cur => {
                    games.push(BrowseItem::Game(ActiveGameRow {
                        platform: lib.platform.clone(),
                        game: g.clone(),
                    }));
                }
                (Some(cur), Some(r))
                    if r.starts_with(cur) && r.as_bytes().get(cur.len()) == Some(&b'/') =>
                {
                    let rest = &r[cur.len() + 1..];
                    let next_seg = rest.split('/').next().unwrap_or(rest);
                    let full = format!("{cur}/{next_seg}");
                    let entry = folders
                        .entry(next_seg.to_string())
                        .or_insert_with(|| (full, 0));
                    entry.1 += 1;
                }
                _ => {}
            }
        }

        let mut out: Vec<BrowseItem> = folders
            .into_iter()
            .map(|(name, (rel_path, game_count))| BrowseItem::Folder {
                name,
                rel_path,
                game_count,
            })
            .collect();
        let sorted_games: Vec<BrowseItem> = self
            .apply_game_list_sort(
                games
                    .into_iter()
                    .filter_map(|it| match it {
                        BrowseItem::Game(row) => Some(row),
                        BrowseItem::Folder { .. } => None,
                    })
                    .collect(),
            )
            .into_iter()
            .map(BrowseItem::Game)
            .collect();
        out.extend(sorted_games);
        out
    }

    /// Invalidate the memoized browse list projection after library or play-stats mutations.
    pub fn invalidate_browse_cache(&mut self) {
        self.browse_cache_epoch = self.browse_cache_epoch.wrapping_add(1);
        self.browse_cache.borrow_mut().take();
    }

    fn current_browse_cache_key(&self) -> BrowseCacheKey {
        let active_games_len = if self.is_virtual_tab() {
            0
        } else {
            self.active_library().map(|l| l.games.len()).unwrap_or(0)
        };
        BrowseCacheKey {
            category: self.current_category(),
            platform_idx: self.platform_idx,
            virtual_platform_filter: self.virtual_platform_filter.clone(),
            current_folder: self.current_folder.clone(),
            browse_mode: self.user_prefs.browse_mode,
            game_list_sort: self.game_list_sort,
            libraries_ptr: self.libraries.as_ptr() as usize,
            libraries_len: self.libraries.len(),
            active_games_len,
            play_stats_len: self.play_stats.entries.len(),
            browse_epoch: self.browse_cache_epoch,
        }
    }

    /// Return a cached `Arc<Vec<BrowseItem>>` for the active platform/tab/folder/sort.
    /// Avoids O(N) deep-cloning 1,000+ `GameEntry` structs on every 60 FPS frame.
    pub fn active_browse_items_arc(&self) -> std::sync::Arc<Vec<BrowseItem>> {
        let key = self.current_browse_cache_key();
        {
            let guard = self.browse_cache.borrow();
            if let Some((cached_key, cached_items)) = guard.as_ref() {
                if *cached_key == key {
                    return std::sync::Arc::clone(cached_items);
                }
            }
        }
        let items = std::sync::Arc::new(self.active_browse_items());
        *self.browse_cache.borrow_mut() = Some((key, std::sync::Arc::clone(&items)));
        items
    }

    /// Fast count of visible browse items without cloning every `GameEntry` per frame.
    pub fn active_browse_len(&self) -> usize {
        if !self.is_virtual_tab()
            && self.user_prefs.browse_mode == BrowseMode::Flat
            && self.game_list_sort == GameListSort::NameAsc
        {
            return self.active_library().map(|lib| lib.games.len()).unwrap_or(0);
        }
        self.active_browse_items_arc().len()
    }

    /// Clone only the visible `[start..end)` slice of browse items (5–6 rows per frame).
    pub fn active_browse_window(&self, start: usize, end: usize) -> Vec<BrowseItem> {
        if !self.is_virtual_tab()
            && self.user_prefs.browse_mode == BrowseMode::Flat
            && self.game_list_sort == GameListSort::NameAsc
        {
            let Some(lib) = self.active_library() else {
                return Vec::new();
            };
            let lo = start.min(lib.games.len());
            let hi = end.min(lib.games.len());
            if lo >= hi {
                return Vec::new();
            }
            return lib.games[lo..hi]
                .iter()
                .map(|g| {
                    BrowseItem::Game(ActiveGameRow {
                        platform: lib.platform.clone(),
                        game: g.clone(),
                    })
                })
                .collect();
        }
        let all = self.active_browse_items_arc();
        let lo = start.min(all.len());
        let hi = end.min(all.len());
        if lo >= hi {
            return Vec::new();
        }
        all[lo..hi].to_vec()
    }

    /// Fetch a single browse item at `idx` without cloning the entire platform library.
    pub fn active_browse_item_at(&self, idx: usize) -> Option<BrowseItem> {
        if !self.is_virtual_tab()
            && self.user_prefs.browse_mode == BrowseMode::Flat
            && self.game_list_sort == GameListSort::NameAsc
        {
            let lib = self.active_library()?;
            let g = lib.games.get(idx)?;
            return Some(BrowseItem::Game(ActiveGameRow {
                platform: lib.platform.clone(),
                game: g.clone(),
            }));
        }
        self.active_browse_items_arc().get(idx).cloned()
    }

    pub fn active_selected_browse_item(&self) -> Option<BrowseItem> {
        self.active_browse_item_at(self.game_idx)
    }

    pub fn enter_folder(&mut self, rel_path: String) {
        self.current_folder = Some(rel_path);
        self.game_idx = 0;
        self.game_scroll = 0;
        self.cursor_y_anim = 0.0;
        self.carousel_offset = 0.0;
        self.cover_fade = 0.25;
        self.reset_marquee();
    }

    pub fn leave_folder(&mut self) -> bool {
        let Some(cur) = self.current_folder.take() else {
            return false;
        };
        let prev_name = if let Some((parent, child)) = cur.rsplit_once('/') {
            self.current_folder = Some(parent.to_string());
            child.to_string()
        } else {
            self.current_folder = None;
            cur
        };
        let items = self.active_browse_items();
        self.game_idx = items
            .iter()
            .position(|it| matches!(it, BrowseItem::Folder { name, .. } if name == &prev_name))
            .unwrap_or(0);
        self.game_scroll = 0;
        self.sync_game_scroll();
        self.cursor_y_anim = visible_selected_row(self) as f32;
        self.carousel_offset = 0.0;
        self.cover_fade = 0.25;
        self.reset_marquee();
        true
    }

    /// Cross-platform ROM search using Pinyin initials, ASCII acronyms, and multi-token matching.
    pub fn search_all_games(&self, query: &str) -> Vec<ActiveGameRow> {
        let mut scored: Vec<(u32, ActiveGameRow)> = Vec::new();
        for lib in &self.libraries {
            for game in &lib.games {
                let fname = game
                    .rom_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("");
                if let Some(score) = match_score(
                    query,
                    &game.title,
                    fname,
                    &lib.platform.id,
                    &lib.platform.name,
                ) {
                    scored.push((
                        score,
                        ActiveGameRow {
                            platform: lib.platform.clone(),
                            game: game.clone(),
                        },
                    ));
                }
            }
        }
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.game.title.to_lowercase().cmp(&b.1.game.title.to_lowercase()))
        });
        scored.into_iter().map(|(_, row)| row).collect()
    }

    fn find_game_by_rom_path(&self, rom_path: &str) -> Option<(&PlatformLibrary, &GameEntry)> {
        for lib in &self.libraries {
            for game in &lib.games {
                if game.rom_path.to_string_lossy() == rom_path {
                    return Some((lib, game));
                }
            }
        }
        None
    }

    pub fn active_selected_row(&self) -> Option<ActiveGameRow> {
        match self.active_selected_browse_item() {
            Some(BrowseItem::Game(row)) => Some(row),
            _ => None,
        }
    }

    pub fn is_suspended_rom(&self, rom_path: &Path) -> bool {
        self.suspended_game
            .as_ref()
            .is_some_and(|s| s.rom_path == rom_path)
    }

    /// Spawn a detached background scan of `saves_root/*/*.resume.state` to populate
    /// `resume_state_index` without blocking the UI thread on TF-card `stat()` calls.
    pub fn spawn_resume_state_scan(&self) {
        let index = std::sync::Arc::clone(&self.resume_state_index);
        let saves_root = super::ingame::saves_root_dir();
        let _ = std::thread::Builder::new()
            .name("fluxui-resume-scan".to_string())
            .spawn(move || {
                #[cfg(target_os = "linux")]
                unsafe {
                    let _ = libc::setpriority(libc::PRIO_PROCESS, 0, 5);
                }
                let mut found = HashSet::new();
                if let Ok(entries) = std::fs::read_dir(&saves_root) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p.is_dir() {
                            if let Ok(sub) = std::fs::read_dir(&p) {
                                for f in sub.flatten() {
                                    let fp = f.path();
                                    if fp
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .is_some_and(|n| n.ends_with(".resume.state"))
                                    {
                                        found.insert(fp);
                                    }
                                }
                            }
                        } else if p
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.ends_with(".resume.state"))
                        {
                            found.insert(p);
                        }
                    }
                }
                if let Ok(mut guard) = index.write() {
                    *guard = Some(found);
                }
            });
    }

    /// Zero-I/O memory lookup for the highlighted ROM's dedicated `.resume.state`.
    /// Returns `false` while the initial background scan is still running so `render()`
    /// never blocks on synchronous TF-card `stat()` calls.
    pub fn selected_has_resume_state(&mut self, platform_id: &str, rom_path: &Path) -> bool {
        if !self.user_prefs.effective_auto_load_state(platform_id) {
            return false;
        }
        let Ok(guard) = self.resume_state_index.try_read() else {
            return false;
        };
        let Some(ref set) = *guard else {
            return false;
        };
        let saves_root = super::ingame::saves_root_dir();
        let expected = super::ingame::rom_resume_state_path(&saves_root, platform_id, rom_path);
        set.contains(&expected)
    }

    pub fn save_play_stats(&self) {
        if let Some(path) = &self.play_stats_path {
            let _ = self.play_stats.save(path);
        }
    }

    pub fn toggle_selected_favorite(&mut self) -> Option<(String, bool)> {
        let row = self.active_selected_row()?;
        let rom_str = row.game.rom_path.to_string_lossy().into_owned();
        let fav = self
            .play_stats
            .toggle_favorite(&row.platform.id, &rom_str, &row.game.title);
        self.invalidate_browse_cache();
        self.save_play_stats();
        if self.current_category() == CategoryTab::Favorite && !fav {
            if self.virtual_platform_filter.is_some() && self.active_browse_items_arc().is_empty() {
                self.virtual_platform_filter = None;
            }
            let new_len = self.active_browse_items_arc().len();
            self.game_idx = if new_len == 0 {
                0
            } else {
                self.game_idx.min(new_len - 1)
            };
            self.sync_game_scroll();
        }
        Some((row.game.title, fav))
    }

    pub fn record_play_session(&mut self, platform_id: &str, game: &GameEntry, duration_secs: u64) {
        if duration_secs == 0 {
            return;
        }
        let rom_str = game.rom_path.to_string_lossy().into_owned();
        self.play_stats.record_session(
            platform_id,
            &rom_str,
            &game.title,
            duration_secs,
            now_unix_secs(),
        );
        self.invalidate_browse_cache();
        self.save_play_stats();
    }

    pub fn jump_game_initial(&mut self, forward: bool) -> Option<String> {
        let items = self.active_browse_items();
        let titles: Vec<&str> = items
            .iter()
            .map(|it| match it {
                BrowseItem::Folder { name, .. } => name.as_str(),
                BrowseItem::Game(r) => r.game.title.as_str(),
            })
            .collect();
        let (next_idx, key) = compute_initial_jump(&titles, self.game_idx, forward)?;
        self.game_idx = next_idx;
        self.sync_game_scroll();
        self.cursor_y_anim = visible_selected_row(self) as f32;
        if self.active_list_style() == ListStyle::Carousel {
            self.nudge_carousel(if forward { 1.15 } else { -1.15 });
        }
        self.cover_fade = 0.35;
        self.reset_marquee();
        self.jump_osd = Some((key.clone(), Instant::now() + Duration::from_millis(1000)));
        Some(key)
    }

    /// Return the platforms shown in the `Y` platform selector grid, scoped to
    /// the current top category tab (`全部` / `掌机` / `卡带` / `光盘` / `街机` / `移植` / `收藏` / `最近`).
    pub fn grid_platforms(&self) -> Vec<&PlatformDef> {
        match self.current_category() {
            cat @ (CategoryTab::Recent | CategoryTab::Favorite) => {
                let mut seen: Vec<String> = Vec::new();
                for row in self.raw_virtual_games(cat) {
                    if !seen.contains(&row.platform.id) {
                        seen.push(row.platform.id);
                    }
                }
                seen.iter()
                    .filter_map(|pid| {
                        self.libraries
                            .iter()
                            .find(|l| l.platform.id == *pid)
                            .map(|l| &l.platform)
                    })
                    .collect()
            }
            CategoryTab::All => {
                if self.libraries.is_empty() {
                    self.catalog.platforms.iter().collect()
                } else {
                    self.libraries.iter().map(|l| &l.platform).collect()
                }
            }
            cat => {
                if self.libraries.is_empty() {
                    self.catalog
                        .platforms
                        .iter()
                        .filter(|p| cat.matches(p.category))
                        .collect()
                } else {
                    self.filtered_libraries()
                        .into_iter()
                        .map(|l| &l.platform)
                        .collect()
                }
            }
        }
    }

    pub fn active_library(&self) -> Option<&PlatformLibrary> {
        if self.is_virtual_tab() {
            return None;
        }
        let list = self.filtered_libraries();
        list.get(self.platform_idx).copied()
    }

    pub fn active_platform_color(&self) -> (&str, &str) {
        if self.is_virtual_tab() {
            if let Some(row) = self.active_selected_row() {
                if let Some(lib) = self
                    .libraries
                    .iter()
                    .find(|l| l.platform.id == row.platform.id)
                {
                    return (&lib.platform.theme_color, &lib.platform.led_color);
                }
            }
            return (&self.theme().accent_color, "cyan");
        }
        if let Some(lib) = self.active_library() {
            (&lib.platform.theme_color, &lib.platform.led_color)
        } else {
            (&self.theme().accent_color, "cyan")
        }
    }

    pub fn active_led_color(&self) -> &str {
        match self.user_prefs.led_color_source {
            LedColorSource::Custom => self.user_prefs.effective_led_custom_color(),
            LedColorSource::FollowWallpaper => {
                if let Some(c) = self.wallpaper_led_color {
                    return c;
                }
                self.active_platform_color().1
            }
            LedColorSource::FollowPlatform => self.active_platform_color().1,
        }
    }

    fn active_wallpaper_spec(&self) -> Option<String> {
        let plat_id = self.active_library().map(|l| l.platform.id.as_str());
        self.user_prefs
            .effective_wallpaper_for(plat_id)
            .map(str::to_string)
    }

    fn load_wallpaper_for_spec(&mut self, spec: Option<&str>) {
        let custom_img = spec.and_then(|s| {
            let p = Path::new(s);
            let resolved = if p.is_absolute() && p.is_file() {
                Some(p.to_path_buf())
            } else {
                let joined = self.wallpapers_dir.join(s);
                joined.is_file().then_some(joined)
            };
            resolved.and_then(|path| load_image(&path))
        });

        // Fall back to the embedded dark obsidian + cyan/violet light-ribbon wallpaper
        // whenever no custom or per-platform wallpaper is configured.
        let effective_img =
            custom_img.or_else(super::default_wallpaper::default_wallpaper_image);

        if let Some(img) = effective_img {
            let rgb = extract_dominant_color(&img);
            let led = nearest_led_color(rgb.0, rgb.1, rgb.2);
            self.wallpaper_image = Some(img);
            self.wallpaper_dominant_rgb = Some(rgb);
            self.wallpaper_led_color = Some(led);
        } else {
            self.wallpaper_image = None;
            self.wallpaper_dominant_rgb = None;
            self.wallpaper_led_color = None;
        }
        self.wallpaper_version = self.wallpaper_version.wrapping_add(1);
        self.bg_cache.clear();
    }

    fn load_active_wallpaper_only(&mut self) {
        let spec = self.active_wallpaper_spec();
        self.active_wallpaper_key = spec.clone();
        self.load_wallpaper_for_spec(spec.as_deref());
    }

    pub fn refresh_wallpaper(&mut self) {
        self.wallpapers = discover_wallpapers(&self.wallpapers_dir);
        self.load_active_wallpaper_only();
    }

    /// Switch active wallpaper immediately if the newly selected platform has a distinct
    /// per-platform wallpaper binding (or returns to global/built-in default).
    pub fn sync_wallpaper_for_active_platform(&mut self) {
        let spec = self.active_wallpaper_spec();
        if spec != self.active_wallpaper_key {
            self.active_wallpaper_key = spec.clone();
            if self.needs_static_wallpaper_now() {
                self.load_wallpaper_for_spec(spec.as_deref());
            }
        }
    }

    /// Unified background selector cycling seamlessly across:
    /// `[Dynamic shaders (5 presets), Static built-in obsidian ribbon, Custom wallpapers...]`.
    /// Eliminates hidden mutual exclusion between dynamic shader and static wallpaper settings.
    pub fn cycle_wallpaper(&mut self, dir: i8) -> String {
        const DYNAMIC_PRESETS: [flux_mod::BgShaderPreset; 5] = [
            flux_mod::BgShaderPreset::Aurora,
            flux_mod::BgShaderPreset::Grid,
            flux_mod::BgShaderPreset::Starfield,
            flux_mod::BgShaderPreset::Waves,
            flux_mod::BgShaderPreset::Crt,
        ];
        self.wallpapers = discover_wallpapers(&self.wallpapers_dir);
        let dyn_count = DYNAMIC_PRESETS.len();
        let static_builtin_idx = dyn_count;
        let total = dyn_count + 1 + self.wallpapers.len();

        let cur_idx = if self.has_active_dynamic_bg_shader() {
            let active = self.effective_dynamic_bg_shader();
            DYNAMIC_PRESETS
                .iter()
                .position(|&p| p == active)
                .unwrap_or(0)
        } else if let Some(cur) = self.user_prefs.wallpaper.as_deref() {
            self.wallpapers
                .iter()
                .position(|p| {
                    p.file_name().and_then(|n| n.to_str()) == Some(cur)
                        || p.to_string_lossy() == cur
                })
                .map(|i| static_builtin_idx + 1 + i)
                .unwrap_or(static_builtin_idx)
        } else {
            static_builtin_idx
        };

        let next_idx = if dir < 0 {
            if cur_idx == 0 {
                total - 1
            } else {
                cur_idx - 1
            }
        } else {
            (cur_idx + 1) % total
        };

        if next_idx < dyn_count {
            self.user_prefs.dynamic_bg_shader = Some(DYNAMIC_PRESETS[next_idx]);
            self.user_prefs.wallpaper = None;
            let now = Instant::now();
            self.dynamic_bg_epoch = now;
            self.dynamic_bg_last_tick = now;
            self.dynamic_bg_time_secs.set(0.0);
            self.dynamic_bg_last_sample.set(None);
        } else if next_idx == static_builtin_idx {
            self.user_prefs.dynamic_bg_shader = Some(flux_mod::BgShaderPreset::None);
            self.user_prefs.wallpaper = None;
        } else {
            self.user_prefs.dynamic_bg_shader = Some(flux_mod::BgShaderPreset::None);
            self.user_prefs.wallpaper = self.wallpapers[next_idx - static_builtin_idx - 1]
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_string());
        }

        self.bg_cache.clear();
        self.modal_backdrop = None;
        self.save_user_prefs();
        self.active_wallpaper_key = self.active_wallpaper_spec();
        if self.needs_static_wallpaper_now() {
            self.load_active_wallpaper_only();
        }
        self.wallpaper_label()
    }

    pub fn wallpaper_label(&self) -> String {
        if self.has_active_dynamic_bg_shader() {
            return format!("动态 · {}", self.effective_dynamic_bg_shader().label());
        }
        if self.animated_bg.is_some() {
            return "动态 · 主题动图".to_string();
        }
        let plat_id = self.active_library().map(|l| l.platform.id.as_str());
        if let Some(pid) = plat_id {
            if let Some(wp) = self.user_prefs.platform_wallpapers.get(pid) {
                if !wp.trim().is_empty() {
                    let name = Path::new(wp)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(wp);
                    return format!("图片 · {name} (平台专属)");
                }
            }
        }
        if let Some(name) = self
            .user_prefs
            .wallpaper
            .as_deref()
            .and_then(|s| Path::new(s).file_name().and_then(|n| n.to_str()))
        {
            return format!("图片 · {name}");
        }
        "静态 · 内置深空光带".to_string()
    }

    pub fn apply_hot_reload(&mut self, base_platforms_path: &Path, canvas: &mut Canvas) {
        if let Some(path) = &self.user_prefs_path {
            self.user_prefs = UserPrefs::load(path);
        }
        if let Some(path) = &self.play_stats_path {
            self.play_stats = PlayStatsStore::load(path);
        }
        self.reload_cloud_config();
        let tabs = self.visible_tabs();
        if self.cat_idx >= tabs.len() {
            self.cat_idx = 0;
        }
        if !self.is_virtual_tab() {
            self.virtual_platform_filter = None;
        }
        self.cover_cache.clear();
        self.cover_cache_lru.clear();
        self.cover_pending.clear();
        self.cover_disk_cached.clear();
        self.cover_generation = self.cover_generation.wrapping_add(1);
        self.cover_nav_context = None;
        self.cover_nav_game_idx = None;
        self.cover_prefetch_due = None;
        self.cover_disk_write_due = None;
        if let Some(worker) = self.cover_worker.as_ref() {
            worker.requeue_clear(self.cover_generation);
        }
        self.platform_icon_cache.clear();
        self.theme_asset_cache.clear();
        self.theme_phase2_warmed = false;
        let pkg_dir = std::env::var("FLUXOS_PACKAGE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        let mods_roots = default_mods_roots(&pkg_dir);
        self.themes = discover_themes_in_roots(&pkg_dir.join("themes"), &mods_roots);
        self.core_mods = discover_all_core_mods(&mods_roots);

        if let Some(tid) = self.user_prefs.theme_id.as_deref() {
            if let Some(pos) = self.themes.iter().position(|t| t.scheme.id == tid) {
                self.theme_idx = pos;
            }
        }
        self.theme_idx = self.theme_idx.min(self.themes.len().saturating_sub(1));
        self.fonts = discover_fonts(&self.fonts_dir);
        self.apply_theme_assets(canvas);
        self.wallpapers = discover_wallpapers(&self.wallpapers_dir);
        self.active_wallpaper_key = self.active_wallpaper_spec();
        if self.needs_static_wallpaper_now() {
            self.load_active_wallpaper_only();
        }
        super::hwctrl::apply_backlight_pct(self.user_prefs.effective_brightness_pct());
        super::hwctrl::apply_perf_profile_for_context(
            self.user_prefs.perf_profile,
            None,
            super::hwctrl::PerfContext::Menu,
        );

        let mut overlays = vec![flux_core::default_platforms_overlay_dir()];
        overlays.extend(mods_roots);
        if let Ok(mut new_catalog) = PlatformCatalog::load_with_overlays(base_platforms_path, &overlays) {
            let mut new_libraries = scan_library(&new_catalog, &self.games_dir);
            Self::apply_platform_color_overrides(
                &mut new_catalog,
                &mut new_libraries,
                &self.user_prefs,
            );
            self.catalog = new_catalog;
            self.libraries = new_libraries;
            self.invalidate_browse_cache();
            ensure_platform_media_dirs(
                &flux_libretro::default_cheats_dir(),
                &super::ingame::default_bezels_dir(),
                &self.libraries,
            );
            let flen = self.filtered_platform_count();
            if flen == 0 {
                self.platform_idx = 0;
                self.game_idx = 0;
                self.game_scroll = 0;
                self.current_folder = None;
            } else {
                self.platform_idx = self.platform_idx.min(flen - 1);
                if self.current_folder.is_some() && self.active_browse_items().is_empty() {
                    self.current_folder = None;
                }
                if self.virtual_platform_filter.is_some() && self.active_browse_items().is_empty() {
                    self.virtual_platform_filter = None;
                }
                let glen = self.active_browse_items().len();
                self.game_idx = if glen == 0 { 0 } else { self.game_idx.min(glen - 1) };
                self.sync_game_scroll();
            }
            self.sync_wallpaper_for_active_platform();
        }
        self.bg_cache.clear();
    }

    pub const BG_CACHE_MAX_SLOTS: usize = 6;

    pub fn bg_cache_get(
        &mut self,
        theme_idx: usize,
        accent_argb: u32,
        wallpaper_version: u64,
        wallpaper_dim_pct: u8,
        dst: &mut [u32],
    ) -> bool {
        if let Some(pos) = self.bg_cache.iter().position(|c| {
            c.theme_idx == theme_idx
                && c.accent_argb == accent_argb
                && c.wallpaper_version == wallpaper_version
                && c.wallpaper_dim_pct == wallpaper_dim_pct
        }) {
            let entry = self.bg_cache.remove(pos);
            dst.copy_from_slice(&entry.pixels);
            self.bg_cache.push(entry);
            true
        } else {
            false
        }
    }

    pub fn bg_cache_put(
        &mut self,
        theme_idx: usize,
        accent_argb: u32,
        wallpaper_version: u64,
        wallpaper_dim_pct: u8,
        src: &[u32],
    ) {
        if let Some(pos) = self.bg_cache.iter().position(|c| {
            c.theme_idx == theme_idx
                && c.accent_argb == accent_argb
                && c.wallpaper_version == wallpaper_version
                && c.wallpaper_dim_pct == wallpaper_dim_pct
        }) {
            let mut entry = self.bg_cache.remove(pos);
            entry.pixels.copy_from_slice(src);
            self.bg_cache.push(entry);
            return;
        }
        if self.bg_cache.len() >= Self::BG_CACHE_MAX_SLOTS {
            let mut entry = self.bg_cache.remove(0);
            entry.theme_idx = theme_idx;
            entry.accent_argb = accent_argb;
            entry.wallpaper_version = wallpaper_version;
            entry.wallpaper_dim_pct = wallpaper_dim_pct;
            entry.pixels.copy_from_slice(src);
            self.bg_cache.push(entry);
        } else {
            self.bg_cache.push(BgCache {
                theme_idx,
                accent_argb,
                wallpaper_version,
                wallpaper_dim_pct,
                pixels: src.to_vec(),
            });
        }
    }

    #[cfg(test)]
    pub fn set_cover_disk_cache_dir(&mut self, dir: Option<PathBuf>) {
        self.cover_disk_cache_dir = dir;
        self.cover_worker = None;
        self.cover_rx = None;
        self.cover_pending.clear();
        self.cover_disk_cached.clear();
        self.cover_disk_writer = None;
        self.cover_disk_write_due = None;
    }

    /// Pause background cover disk writes and drain queued cover decodes before launching
    /// a game, opening a modal overlay, or entering sleep so single-queue TF-card I/O is
    /// completely free for ROM/save-state reads and writes.
    pub fn pause_cover_disk_writes(&mut self) {
        if !self.cover_disk_write_paused {
            self.cover_disk_write_paused = true;
            if let Some(writer) = self.cover_disk_writer.as_ref() {
                writer.set_paused(true);
            }
            if let Some(worker) = self.cover_worker.as_ref() {
                for dropped in worker.drain_queued() {
                    self.cover_pending.remove(&dropped);
                }
            }
        }
        self.cover_disk_write_due = None;
    }

    /// Resume settled cover disk writes after a cooldown (e.g. 2s after exiting a game so
    /// `.resume.state`, `.srm`, and `play_stats` flush cleanly without writeback contention).
    pub fn resume_cover_disk_writes_after(&mut self, cooldown: Duration) {
        self.cover_disk_write_paused = false;
        if let Some(writer) = self.cover_disk_writer.as_ref() {
            writer.set_paused(false);
        }
        self.cover_disk_write_due = Some(Instant::now() + cooldown);
    }

    pub fn is_cover_disk_write_paused(&self) -> bool {
        self.cover_disk_write_paused
    }

    /// Detect platform/folder switches or rapid game scrolling so queued-but-unstarted
    /// covers from passed-over items are drained immediately (modeled on linkSlot's
    /// `cart_faces::requeue` + generation invalidation), `±1/±2` prefetch waits until
    /// settled (100ms), and on-disk cover caching waits until settled (1500ms).
    pub fn sync_cover_navigation(&mut self) {
        let folder_hash = self
            .current_folder
            .as_deref()
            .map_or(0, |s| cover_fnv1a64(s.as_bytes()));
        let ctx = (
            self.cat_idx,
            self.platform_idx,
            folder_hash,
            self.browse_cache_epoch,
        );
        let now = Instant::now();
        match self.cover_nav_context {
            None => {
                self.cover_nav_context = Some(ctx);
                self.cover_nav_game_idx = Some(self.game_idx);
                if !self.cover_disk_write_paused {
                    self.cover_disk_write_due =
                        Some(now + Duration::from_millis(COVER_DISK_WRITE_SETTLE_MS));
                }
            }
            Some(prev_ctx) if prev_ctx != ctx => {
                self.cover_nav_context = Some(ctx);
                self.cover_nav_game_idx = Some(self.game_idx);
                self.cover_generation = self.cover_generation.wrapping_add(1);
                self.cover_pending.clear();
                if let Some(worker) = self.cover_worker.as_ref() {
                    worker.requeue_clear(self.cover_generation);
                }
                self.cover_prefetch_due =
                    Some(now + Duration::from_millis(COVER_PREFETCH_SETTLE_MS));
                if !self.cover_disk_write_paused {
                    self.cover_disk_write_due =
                        Some(now + Duration::from_millis(COVER_DISK_WRITE_SETTLE_MS));
                }
            }
            Some(_) => {
                if self.cover_nav_game_idx != Some(self.game_idx) {
                    self.cover_nav_game_idx = Some(self.game_idx);
                    if let Some(worker) = self.cover_worker.as_ref() {
                        for dropped in worker.drain_queued() {
                            self.cover_pending.remove(&dropped);
                        }
                    }
                    self.cover_prefetch_due =
                        Some(now + Duration::from_millis(COVER_PREFETCH_SETTLE_MS));
                    if !self.cover_disk_write_paused {
                        self.cover_disk_write_due =
                            Some(now + Duration::from_millis(COVER_DISK_WRITE_SETTLE_MS));
                    }
                }
            }
        }
    }

    fn maybe_flush_settled_cover_to_disk(&mut self, now: Instant) {
        if self.cover_disk_write_paused {
            return;
        }
        let Some(cache_dir) = self.cover_disk_cache_dir.clone() else {
            return;
        };
        let Some(due) = self.cover_disk_write_due else {
            return;
        };
        if now < due {
            return;
        }
        let selected_cover = match self.active_selected_browse_item() {
            Some(BrowseItem::Game(row)) => row.game.cover_path,
            _ => None,
        };
        let Some(path) = selected_cover else {
            self.cover_disk_write_due = None;
            return;
        };
        if self.cover_disk_cached.contains(&path) {
            self.cover_disk_write_due = None;
            return;
        }
        let Some(entry) = self.cover_cache.get(&path) else {
            // Still decoding; keep `due` armed so we persist once it lands in RAM.
            return;
        };
        self.cover_disk_write_due = None;
        self.cover_disk_cached.insert(path.clone());
        if self.cover_disk_writer.is_none() {
            self.cover_disk_writer = CoverDiskWriterHandle::spawn();
        }
        if let Some(writer) = self.cover_disk_writer.as_ref() {
            writer.submit(CoverDiskWriteJob {
                cache_dir,
                src: path,
                decoded: entry.clone(),
            });
        }
    }

    fn ensure_cover_worker(&mut self) {
        if self.cover_worker.is_some() {
            return;
        }
        let mut init_q = CoverDecodeQueue::default();
        init_q.generation = self.cover_generation;
        let shared = Arc::new((Mutex::new(init_q), Condvar::new()));
        let (res_tx, res_rx) =
            std::sync::mpsc::channel::<(PathBuf, u64, Option<DecodedImage>, bool)>();
        let mut spawned = 0usize;
        for idx in 0..COVER_DECODE_WORKERS {
            let worker_shared = Arc::clone(&shared);
            let tx = res_tx.clone();
            let disk_cache_dir = self.cover_disk_cache_dir.clone();
            if std::thread::Builder::new()
                .name(format!("fluxui-cover-{idx}"))
                .spawn(move || {
                    #[cfg(target_os = "linux")]
                    unsafe {
                        let _ = libc::setpriority(libc::PRIO_PROCESS, 0, 5);
                    }
                    loop {
                        let (next_path, job_gen) = {
                            let (lock, cv) = &*worker_shared;
                            let mut q = match lock.lock() {
                                Ok(g) => g,
                                Err(_) => break,
                            };
                            loop {
                                if q.closed {
                                    return;
                                }
                                if let Some(p) = q.pop_next() {
                                    break (p, q.generation);
                                }
                                q = match cv.wait(q) {
                                    Ok(g) => g,
                                    Err(_) => return,
                                };
                            }
                        };
                        let (decoded, from_disk) =
                            load_cover_read_only(&next_path, disk_cache_dir.as_deref());
                        if tx.send((next_path, job_gen, decoded, from_disk)).is_err() {
                            break;
                        }
                    }
                })
                .is_ok()
            {
                spawned += 1;
            }
        }
        if spawned > 0 {
            self.cover_worker = Some(CoverWorkerHandle::new(shared));
            self.cover_rx = Some(res_rx);
        }
    }

    /// Returns `true` when `path` is currently queued or decoding on the background cover worker.
    pub fn is_cover_pending(&self, path: &Path) -> bool {
        self.cover_pending.contains(path)
    }

    fn enqueue_cover(&mut self, path: &Path, high_priority: bool) -> bool {
        if self.cover_cache.contains_key(path) {
            return true;
        }
        if self.cover_pending.contains(path) {
            if high_priority {
                if let Some(worker) = self.cover_worker.as_ref() {
                    let (_, evicted) = worker.promote_to_high(path);
                    if let Some(old) = evicted {
                        self.cover_pending.remove(&old);
                    }
                }
            }
            return true;
        }
        self.ensure_cover_worker();
        if let Some(worker) = self.cover_worker.as_ref() {
            let owned = path.to_path_buf();
            let (ok, evicted) = worker.enqueue(owned.clone(), high_priority);
            if ok {
                if let Some(old) = evicted {
                    self.cover_pending.remove(&old);
                }
                self.cover_pending.insert(owned);
                return true;
            }
        }
        false
    }

    /// Enqueue a low-priority background decode for an adjacent cover without blocking the UI.
    pub fn prefetch_cover(&mut self, path: &Path) {
        let force_sync = self.sync_cover_decode
            || std::env::var_os("FLUXUI_SYNC_COVERS").is_some_and(|v| v == "1");
        if force_sync || self.cover_cache.contains_key(path) || self.cover_pending.contains(path) {
            return;
        }
        let _ = self.enqueue_cover(path, false);
    }

    /// Prefetch up to 4 neighboring game covers (`±1`, `±2`) around the active selection.
    /// Suppressed while rapidly scrolling until the cursor settles for `COVER_PREFETCH_SETTLE_MS`.
    pub fn prefetch_adjacent_covers(&mut self) {
        self.sync_cover_navigation();
        if self
            .cover_prefetch_due
            .is_some_and(|due| Instant::now() < due)
        {
            return;
        }
        self.cover_prefetch_due = None;
        let total = self.active_browse_len();
        if total <= 1 {
            return;
        }
        let cur = self.game_idx.min(total - 1);
        let lo = cur.saturating_sub(2);
        let hi = (cur + 3).min(total);
        let items = self.active_browse_window(lo, hi);
        let mut candidates = Vec::with_capacity(4);
        for offset in [1isize, -1, 2, -2] {
            let idx = cur as isize + offset;
            if idx < lo as isize || idx >= hi as isize {
                continue;
            }
            let rel = (idx - lo as isize) as usize;
            if let Some(BrowseItem::Game(row)) = items.get(rel) {
                if let Some(ref p) = row.game.cover_path {
                    candidates.push(p.clone());
                }
            }
        }
        for path in candidates {
            self.prefetch_cover(&path);
        }
    }

    /// Drain background-decoded cover images into `cover_cache` without blocking the UI thread.
    /// Returns `true` when at least one pending cover finished decoding (success or error) and
    /// the UI should redraw. Only resets `cover_fade` when the currently selected cover arrives.
    pub fn poll_async_covers(&mut self) -> bool {
        self.sync_cover_navigation();
        let now = Instant::now();
        if self.cover_prefetch_due.is_some_and(|due| now >= due) {
            self.cover_prefetch_due = None;
            self.prefetch_adjacent_covers();
        }
        let mut any_finished = false;
        let mut selected_loaded = false;
        let mut finished = Vec::new();
        if let Some(rx) = self.cover_rx.as_ref() {
            while let Ok(item) = rx.try_recv() {
                finished.push(item);
            }
        }
        if !finished.is_empty() {
            let current_gen = self.cover_generation;
            let selected_cover = match self.active_selected_browse_item() {
                Some(BrowseItem::Game(row)) => row.game.cover_path,
                _ => None,
            };
            for (path, job_gen, decoded, from_disk) in finished {
                if job_gen != current_gen {
                    continue;
                }
                self.cover_pending.remove(&path);
                any_finished = true;
                if from_disk {
                    self.cover_disk_cached.insert(path.clone());
                }
                if decoded.is_some() && selected_cover.as_deref() == Some(path.as_path()) {
                    selected_loaded = true;
                }
                self.insert_cover_cache_entry(path, decoded);
            }
        }
        self.maybe_flush_settled_cover_to_disk(now);
        if !any_finished {
            return false;
        }
        if selected_loaded {
            self.cover_fade = if self.effective_anim_speed() == AnimationSpeed::Off {
                1.0
            } else {
                0.0
            };
        }
        any_finished
    }

    fn insert_cover_cache_entry(&mut self, path: PathBuf, decoded: Option<DecodedImage>) {
        const MAX_COVER_CACHE_IMAGES: usize = 96;
        const MAX_COVER_CACHE_TOTAL: usize = 512;
        if let Some(pos) = self.cover_cache_lru.iter().position(|p| p == &path) {
            self.cover_cache_lru.remove(pos);
        }
        if decoded.is_some() {
            self.cover_cache_lru.push_back(path.clone());
        }
        self.cover_cache.insert(path, decoded);
        while self.cover_cache_lru.len() > MAX_COVER_CACHE_IMAGES {
            if let Some(oldest) = self.cover_cache_lru.pop_front() {
                self.cover_cache.remove(&oldest);
            }
        }
        if self.cover_cache.len() > MAX_COVER_CACHE_TOTAL {
            self.cover_cache.retain(|_, v| v.is_some());
        }
    }

    pub fn get_cover(&mut self, path: &Path) -> Option<&DecodedImage> {
        self.sync_cover_navigation();
        if self.cover_cache.contains_key(path) {
            if self.cover_cache.get(path).is_some_and(Option::is_some)
                && self.cover_cache_lru.back().map(PathBuf::as_path) != Some(path)
            {
                if let Some(pos) = self.cover_cache_lru.iter().position(|p| p.as_path() == path) {
                    if let Some(p) = self.cover_cache_lru.remove(pos) {
                        self.cover_cache_lru.push_back(p);
                    }
                }
            }
            return self.cover_cache.get(path).and_then(|o| o.as_ref());
        }
        let force_sync = self.sync_cover_decode
            || std::env::var_os("FLUXUI_SYNC_COVERS").is_some_and(|v| v == "1");
        if force_sync {
            let (decoded, from_disk) =
                load_cover_read_only(path, self.cover_disk_cache_dir.as_deref());
            if from_disk {
                self.cover_disk_cached.insert(path.to_path_buf());
            }
            self.insert_cover_cache_entry(path.to_path_buf(), decoded);
            return self.cover_cache.get(path).and_then(|o| o.as_ref());
        }
        if self.enqueue_cover(path, true) {
            return None;
        }
        // Fallback to sync only if spawning the worker thread failed.
        let (decoded, from_disk) = load_cover_read_only(path, self.cover_disk_cache_dir.as_deref());
        if from_disk {
            self.cover_disk_cached.insert(path.to_path_buf());
        }
        self.insert_cover_cache_entry(path.to_path_buf(), decoded);
        self.cover_cache.get(path).and_then(|o| o.as_ref())
    }

    /// Load and cache an arbitrary PNG/JPG asset relative to the active theme directory.
    /// Caches both hits and misses (cleared on theme switch) so per-frame lookups never hit disk.
    pub fn get_theme_asset(&mut self, rel: &str) -> Option<&DecodedImage> {
        let key = rel.trim();
        if key.is_empty() {
            return None;
        }
        if !self.theme_asset_cache.contains_key(key) {
            let decoded = self
                .themes
                .get(self.theme_idx)
                .and_then(|t| t.resolve_asset_path(key))
                .and_then(|path| load_image(&path));
            self.theme_asset_cache.insert(key.to_string(), decoded);
        }
        self.theme_asset_cache.get(key).and_then(|o| o.as_ref())
    }

    /// Load an optional theme icon override from `assets/icons/<name>.(png|jpg)`.
    pub fn get_theme_icon(&mut self, name: &str) -> Option<&DecodedImage> {
        let key = name.trim();
        if key.is_empty() {
            return None;
        }
        let png = format!("assets/icons/{key}.png");
        if self.get_theme_asset(&png).is_some() {
            return self.theme_asset_cache.get(&png).and_then(|o| o.as_ref());
        }
        let jpg = format!("assets/icons/{key}.jpg");
        if self.get_theme_asset(&jpg).is_some() {
            return self.theme_asset_cache.get(&jpg).and_then(|o| o.as_ref());
        }
        None
    }

    /// Load an optional theme keycap sprite override from `assets/keys/<key>.(png|jpg)`.
    pub fn get_theme_key_icon(&mut self, key_label: &str) -> Option<&DecodedImage> {
        let norm = key_label.trim().to_ascii_lowercase();
        if norm.is_empty() {
            return None;
        }
        let aliases: &[&str] = match norm.as_str() {
            "sel" | "select" => &["select", "sel"],
            "st" | "start" => &["start", "st"],
            "back" | "menu" => &["back", "menu"],
            _ => &[],
        };
        if !aliases.is_empty() {
            for &alias in aliases {
                let png = format!("assets/keys/{alias}.png");
                if self.get_theme_asset(&png).is_some() {
                    return self.theme_asset_cache.get(&png).and_then(|o| o.as_ref());
                }
                let jpg = format!("assets/keys/{alias}.jpg");
                if self.get_theme_asset(&jpg).is_some() {
                    return self.theme_asset_cache.get(&jpg).and_then(|o| o.as_ref());
                }
            }
            return None;
        }
        let png = format!("assets/keys/{norm}.png");
        if self.get_theme_asset(&png).is_some() {
            return self.theme_asset_cache.get(&png).and_then(|o| o.as_ref());
        }
        let jpg = format!("assets/keys/{norm}.jpg");
        if self.get_theme_asset(&jpg).is_some() {
            return self.theme_asset_cache.get(&jpg).and_then(|o| o.as_ref());
        }
        None
    }

    /// Pre-warm Phase 2 theme override assets (`assets/keys/`, `assets/icons/`, and configured
    /// 9-slice frame textures) once per active external theme so read-only `&AppState` renderers
    /// can look them up in O(1) with zero per-frame disk I/O.
    pub fn ensure_theme_phase2_assets_loaded(&mut self) {
        if self.theme_phase2_warmed {
            return;
        }
        self.theme_phase2_warmed = true;
        let Some(theme) = self.themes.get(self.theme_idx) else {
            return;
        };
        if theme.root_dir.is_none() {
            return;
        }
        let s = &theme.scheme;
        let frame_srcs: Vec<String> = [
            s.dialog.frame.as_ref(),
            s.frames.panel.as_ref(),
            s.osd.frame.as_ref(),
            s.frames.osd.as_ref(),
            s.overlay.toast_frame.as_ref(),
            s.frames.toast.as_ref(),
            s.frames.card.as_ref(),
            s.frames.selection.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(|spec| spec.src.clone())
        .collect();

        for src in frame_srcs {
            let _ = self.get_theme_asset(&src);
        }
        for key in ["A", "B", "X", "Y", "SEL", "ST", "BACK", "HOME", "L1", "R1", "L2", "R2"] {
            let _ = self.get_theme_key_icon(key);
        }
        for icon in [
            "wifi_connected",
            "wifi",
            "wifi_disconnected",
            "wifi_off",
            "battery_charging",
            "battery_low",
            "battery_full",
            "battery_mid",
            "battery",
            "cat_display",
            "cat_main_ui",
            "cat_game",
            "cat_controls",
            "cat_network",
            "cat_system",
        ] {
            let _ = self.get_theme_icon(icon);
        }
    }

    /// Read-only O(1) lookup for a previously cached theme asset.
    pub fn cached_theme_asset(&self, rel: &str) -> Option<&DecodedImage> {
        let key = rel.trim();
        if key.is_empty() {
            return None;
        }
        self.theme_asset_cache.get(key).and_then(|o| o.as_ref())
    }

    /// Read-only O(1) lookup for a pre-warmed theme icon (`assets/icons/<name>.(png|jpg)`).
    pub fn cached_theme_icon(&self, name: &str) -> Option<&DecodedImage> {
        let key = name.trim();
        if key.is_empty() {
            return None;
        }
        self.cached_theme_asset(&format!("assets/icons/{key}.png"))
            .or_else(|| self.cached_theme_asset(&format!("assets/icons/{key}.jpg")))
    }

    /// Read-only O(1) lookup for a pre-warmed theme keycap sprite (`assets/keys/<key>.(png|jpg)`).
    pub fn cached_theme_key_icon(&self, key_label: &str) -> Option<&DecodedImage> {
        let norm = key_label.trim().to_ascii_lowercase();
        if norm.is_empty() {
            return None;
        }
        let aliases: &[&str] = match norm.as_str() {
            "sel" | "select" => &["select", "sel"],
            "st" | "start" => &["start", "st"],
            "back" | "menu" => &["back", "menu"],
            _ => &[],
        };
        if !aliases.is_empty() {
            for &alias in aliases {
                if let Some(img) = self
                    .cached_theme_asset(&format!("assets/keys/{alias}.png"))
                    .or_else(|| self.cached_theme_asset(&format!("assets/keys/{alias}.jpg")))
                {
                    return Some(img);
                }
            }
            return None;
        }
        self.cached_theme_asset(&format!("assets/keys/{norm}.png"))
            .or_else(|| self.cached_theme_asset(&format!("assets/keys/{norm}.jpg")))
    }

    /// Load optional console PNG icon: checks active theme `assets/icons/platform_<id>.png` /
    /// `assets/icons/<id>.png` first, then `/mnt/sdcard/PlatformIcons/<id>.png` and package defaults.
    pub fn get_platform_icon(&mut self, platform_id: &str) -> Option<&DecodedImage> {
        let key = platform_id.trim().to_ascii_lowercase();
        let theme_candidates = [
            format!("assets/icons/platform_{key}.png"),
            format!("assets/icons/platform_{key}.jpg"),
            format!("assets/icons/{key}.png"),
            format!("assets/icons/{key}.jpg"),
        ];
        let mut matched_theme_rel: Option<String> = None;
        for rel in &theme_candidates {
            if self.get_theme_asset(rel).is_some() {
                matched_theme_rel = Some(rel.clone());
                break;
            }
        }
        if let Some(rel) = matched_theme_rel {
            return self.theme_asset_cache.get(&rel).and_then(|o| o.as_ref());
        }
        if !self.platform_icon_cache.contains_key(&key) {
            let pkg_dir = std::env::var("FLUXOS_PACKAGE_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("."));
            let upper = key.to_uppercase();
            let candidates = [
                self.platform_icons_dir.join(format!("{key}.png")),
                self.platform_icons_dir.join(format!("{upper}.png")),
                self.platform_icons_dir.join(format!("{key}.jpg")),
                pkg_dir.join("assets/platform_icons").join(format!("{key}.png")),
                PathBuf::from(format!("assets/platform_icons/{key}.png")),
            ];
            let decoded = candidates
                .iter()
                .find(|p| p.is_file())
                .and_then(|p| load_image(p));
            self.platform_icon_cache.insert(key.clone(), decoded);
        }
        self.platform_icon_cache.get(&key).and_then(|o| o.as_ref())
    }
}

pub fn game_initial_key(title: &str) -> String {
    let Some(ch) = title.trim().chars().next() else {
        return "#".to_string();
    };
    if ch.is_ascii_alphabetic() {
        ch.to_ascii_uppercase().to_string()
    } else if ch.is_ascii_digit() || ch.is_ascii_punctuation() {
        "#".to_string()
    } else {
        ch.to_string()
    }
}

pub fn compute_initial_jump(
    titles: &[&str],
    current_idx: usize,
    forward: bool,
) -> Option<(usize, String)> {
    if titles.is_empty() {
        return None;
    }
    let mut groups: Vec<(usize, String)> = Vec::new();
    for (idx, title) in titles.iter().enumerate() {
        let key = game_initial_key(title);
        if groups.last().is_none_or(|(_, last_k)| *last_k != key) {
            groups.push((idx, key));
        }
    }
    let cur_g = groups
        .iter()
        .rposition(|(start, _)| *start <= current_idx)
        .unwrap_or(0);
    let next_g = if forward {
        (cur_g + 1) % groups.len()
    } else if cur_g == 0 {
        groups.len() - 1
    } else {
        cur_g - 1
    };
    Some(groups[next_g].clone())
}

pub fn build_disc_options(game: &GameEntry) -> Vec<DiscOption> {
    let mut options = Vec::new();
    let is_m3u = game
        .rom_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("m3u"));
    if is_m3u {
        options.push(DiscOption {
            label: "默认启动 (.m3u 自动多盘)".to_string(),
            rom_path: game.rom_path.clone(),
        });
    }
    for (idx, path) in game.disc_paths.iter().enumerate() {
        let fname = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Disc");
        options.push(DiscOption {
            label: format!("Disc {} — {}", idx + 1, fname),
            rom_path: path.clone(),
        });
    }
    options
}

pub fn visible_window(total: usize, selected: usize, visible: usize) -> (usize, usize) {
    if total == 0 || visible == 0 {
        return (0, 0);
    }
    let half = visible / 2;
    let mut start = selected.saturating_sub(half);
    if start + visible > total {
        start = total.saturating_sub(visible);
    }
    let end = (start + visible).min(total);
    (start, end)
}

pub fn edge_scroll_window(
    total: usize,
    selected: usize,
    scroll: usize,
    visible: usize,
) -> (usize, usize) {
    if total == 0 || visible == 0 {
        return (0, 0);
    }
    let sel = selected.min(total - 1);
    let max_start = total.saturating_sub(visible);
    let mut start = scroll.min(max_start);
    if sel < start {
        start = sel;
    } else if sel >= start + visible {
        start = sel + 1 - visible;
    }
    start = start.min(max_start);
    let end = (start + visible).min(total);
    (start, end)
}

impl AppState {
    pub fn game_visible_rows(&self) -> usize {
        self.theme()
            .layout
            .as_ref()
            .and_then(|l| l.primary_list_window_size())
            .unwrap_or_else(|| self.theme().visible_rows.clamp(4, 6))
    }

    pub fn game_list_window(&self, total: usize, visible: usize) -> (usize, usize) {
        edge_scroll_window(total, self.game_idx, self.game_scroll, visible)
    }

    pub fn sync_game_scroll(&mut self) {
        let total = self.active_browse_len();
        let visible = self.game_visible_rows();
        let (start, _) = edge_scroll_window(total, self.game_idx, self.game_scroll, visible);
        self.game_scroll = start;
    }
}

pub fn visible_selected_row(state: &AppState) -> usize {
    let visible = state.game_visible_rows();
    let total = state.active_browse_len();
    if total > 0 {
        let (start, _) = state.game_list_window(total, visible);
        state.game_idx.saturating_sub(start)
    } else {
        0
    }
}

#[cfg(test)]
mod edge_scroll_tests {
    use super::edge_scroll_window;

    #[test]
    fn edge_scroll_tracks_bottom_on_down_and_top_on_up() {
        let total = 12;
        let visible = 5;
        let mut scroll = 0;

        // Moving down through the first page keeps scroll at 0.
        for idx in 0..5 {
            let (s, e) = edge_scroll_window(total, idx, scroll, visible);
            scroll = s;
            assert_eq!((s, e), (0, 5));
            assert_eq!(idx - s, idx);
        }

        // Continuing down keeps selection pinned on the last visible row (row 4).
        for idx in 5..12 {
            let (s, e) = edge_scroll_window(total, idx, scroll, visible);
            scroll = s;
            assert_eq!(idx - s, visible - 1);
            assert_eq!(e - s, visible);
        }
        assert_eq!(scroll, 7);

        // Moving back up keeps scroll fixed until reaching top visible row (idx 7 -> row 0).
        for idx in (7..=10).rev() {
            let (s, _) = edge_scroll_window(total, idx, scroll, visible);
            scroll = s;
            assert_eq!(scroll, 7);
        }

        // Continuing up keeps selection pinned on the first visible row (row 0).
        for idx in (0..7).rev() {
            let (s, e) = edge_scroll_window(total, idx, scroll, visible);
            scroll = s;
            assert_eq!(idx - s, 0);
            assert_eq!(e - s, visible);
        }
        assert_eq!(scroll, 0);

        // Wrap from top (0) to bottom (11) jumps directly to last page with cursor on bottom row.
        let (s, e) = edge_scroll_window(total, 11, scroll, visible);
        assert_eq!((s, e), (7, 12));
        assert_eq!(11 - s, visible - 1);

        // Wrap from bottom (11) to top (0) jumps directly to first page with cursor on top row.
        let (s, e) = edge_scroll_window(total, 0, s, visible);
        assert_eq!((s, e), (0, 5));
        assert_eq!(0 - s, 0);
    }
}

pub const EMMC_HOOK_BIN: &str = "/usr/sbin/fluxos-emmc-roms-hook";
pub const EMMC_HOOK_PROMPT_MARKER: &str = "/run/fluxos-emmc-roms-prompt-pending";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmmcHookStatus {
    Installed,
    NotInstalled,
    UnsupportedEmmc,
    StorageUnavailable,
    Unavailable,
}

impl EmmcHookStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Installed => "已安装",
            Self::NotInstalled => "未安装",
            Self::UnsupportedEmmc => "不支持的原厂系统",
            Self::StorageUnavailable => "STORAGE 不可用",
            Self::Unavailable => "不可用",
        }
    }

    pub fn parse_output(text: &str) -> Self {
        let lower = text.trim().to_ascii_lowercase();
        if lower.contains("not_installed") || lower.contains("not-installed") || lower == "absent" {
            Self::NotInstalled
        } else if lower.contains("installed") {
            Self::Installed
        } else if lower.contains("unsupported") {
            Self::UnsupportedEmmc
        } else if lower.contains("storage") && lower.contains("unavail") {
            Self::StorageUnavailable
        } else if lower.is_empty() {
            Self::Unavailable
        } else {
            Self::NotInstalled
        }
    }
}

#[derive(Debug, Clone)]
pub struct EmmcHookModalState {
    pub first_boot: bool,
    pub status: EmmcHookStatus,
    pub selected_idx: usize,
    pub message: Option<String>,
}

impl EmmcHookModalState {
    pub fn new(first_boot: bool, status: EmmcHookStatus) -> Self {
        Self {
            first_boot,
            status,
            selected_idx: 0,
            message: None,
        }
    }

    pub fn first_boot(status: EmmcHookStatus) -> Self {
        Self::new(true, status)
    }
}

#[derive(Debug, Clone)]
pub struct BiosAlertModalState {
    pub platform: PlatformDef,
    pub game: GameEntry,
    pub report: flux_core::PlatformBiosReport,
    pub bios_dir: PathBuf,
    pub web_url: Option<String>,
    pub skip_auto_load: bool,
    pub selected_idx: usize,
}

impl BiosAlertModalState {
    pub fn new(
        platform: PlatformDef,
        game: GameEntry,
        report: flux_core::PlatformBiosReport,
        bios_dir: PathBuf,
        web_url: Option<String>,
        skip_auto_load: bool,
    ) -> Self {
        Self {
            platform,
            game,
            report,
            bios_dir,
            web_url,
            skip_auto_load,
            selected_idx: 0,
        }
    }
}

pub fn emmc_hook_pending_first_boot() -> bool {
    Path::new(EMMC_HOOK_PROMPT_MARKER).exists()
}

pub fn probe_emmc_hook_status() -> EmmcHookStatus {
    if !Path::new(EMMC_HOOK_BIN).exists() {
        return EmmcHookStatus::Unavailable;
    }
    match std::process::Command::new(EMMC_HOOK_BIN)
        .arg("status")
        .output()
    {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let combined = if stdout.trim().is_empty() {
                stderr.as_ref()
            } else {
                stdout.as_ref()
            };
            EmmcHookStatus::parse_output(combined)
        }
        Err(_) => EmmcHookStatus::Unavailable,
    }
}

pub fn run_emmc_hook_action(action: &str) -> Result<String, String> {
    if !Path::new(EMMC_HOOK_BIN).exists() {
        return Err("未检测到 fluxos-emmc-roms-hook 工具".into());
    }
    let mut cmd = std::process::Command::new(EMMC_HOOK_BIN);
    for arg in action.split_whitespace() {
        cmd.arg(arg);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("执行兼容脚本失败: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        Ok(if stdout.is_empty() {
            "操作已完成".into()
        } else {
            stdout
        })
    } else {
        Err(if stderr.is_empty() {
            stdout
        } else {
            stderr
        })
    }
}

/// Ratio-preserving inverse pre-compensation for `UI_FRAGMENT_SHADER_SRC`'s multiplicative
/// `blue_light` tint so joystick-LED-calibrated accent colors keep their exact hue across
/// eye-care tiers without clipping channels or adding any GPU shader cost.
pub fn compensate_hex_for_blue_light(hex: &str, blue_light: BlueLightFilter) -> String {
    let tint = blue_light.rgb_tint();
    if (tint[0] - 1.0).abs() < 1e-4
        && (tint[1] - 1.0).abs() < 1e-4
        && (tint[2] - 1.0).abs() < 1e-4
    {
        return hex.to_string();
    }
    let Some(rgb) = flux_mod::normalize_hex_color(hex) else {
        return hex.to_string();
    };
    let r = u8::from_str_radix(&rgb[1..3], 16).unwrap_or(0) as f32 / 255.0;
    let g = u8::from_str_radix(&rgb[3..5], 16).unwrap_or(0) as f32 / 255.0;
    let b = u8::from_str_radix(&rgb[5..7], 16).unwrap_or(0) as f32 / 255.0;
    let cr = r / tint[0].max(1e-3);
    let cg = g / tint[1].max(1e-3);
    let cb = b / tint[2].max(1e-3);
    let max_c = cr.max(cg).max(cb);
    let scale = if max_c > 1.0 { 1.0 / max_c } else { 1.0 };
    let fr = (cr * scale * 255.0).round().clamp(0.0, 255.0) as u8;
    let fg = (cg * scale * 255.0).round().clamp(0.0, 255.0) as u8;
    let fb = (cb * scale * 255.0).round().clamp(0.0, 255.0) as u8;
    format!("#{fr:02X}{fg:02X}{fb:02X}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use flux_mod::{CoreModEntry, CoreRunnerPreference};

    fn test_catalog() -> PlatformCatalog {
        PlatformCatalog::from_toml_str(include_str!("../../../../config/platforms.toml"))
            .expect("valid platforms.toml")
    }

    #[test]
    fn ensure_platform_media_dirs_creates_cheats_and_bezels_for_non_empty_platforms() {
        let base = std::env::temp_dir().join(format!(
            "fluxui_media_dirs_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let cheats_root = base.join("Cheats");
        let bezels_root = base.join("Bezels");

        let catalog = test_catalog();
        let gba = catalog.platforms.iter().find(|p| p.id == "gba").unwrap().clone();
        let ps1 = catalog.platforms.iter().find(|p| p.id == "ps1").unwrap().clone();
        let libs = vec![
            PlatformLibrary {
                platform: gba,
                games: vec![GameEntry {
                    id: "gba-1".into(),
                    title: "Test".into(),
                    rom_path: PathBuf::from("/mnt/sdcard/Games/GBA/Test.gba"),
                    cover_path: None,
                    disc_paths: vec![],
                }],
            },
            PlatformLibrary {
                platform: ps1,
                games: vec![],
            },
        ];

        ensure_platform_media_dirs(&cheats_root, &bezels_root, &libs);

        assert!(cheats_root.join("gba").is_dir());
        assert!(bezels_root.join("gba").is_dir());
        assert!(!cheats_root.join("ps1").exists());
        assert!(!bezels_root.join("ps1").exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn grid_platforms_scopes_to_category_and_virtual_tabs() {
        let mut state = AppState::new_for_snapshot(test_catalog());
        let tab_idx = |s: &AppState, target: CategoryTab| -> usize {
            s.visible_tabs()
                .iter()
                .position(|&t| t == target)
                .expect("tab visible")
        };

        // All: all 3 snapshot platforms
        state.cat_idx = tab_idx(&state, CategoryTab::All);
        let all_ids: Vec<&str> = state.grid_platforms().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(all_ids, vec!["gba", "ps1", "neogeo"]);

        // Handheld / DiscConsole / Arcade / Ports / CartConsole
        state.cat_idx = tab_idx(&state, CategoryTab::Handheld);
        let hh_ids: Vec<&str> = state.grid_platforms().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(hh_ids, vec!["gba"]);

        state.cat_idx = tab_idx(&state, CategoryTab::DiscConsole);
        let disc_ids: Vec<&str> = state.grid_platforms().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(disc_ids, vec!["ps1"]);

        state.cat_idx = tab_idx(&state, CategoryTab::Arcade);
        let arc_ids: Vec<&str> = state.grid_platforms().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(arc_ids, vec!["neogeo"]);

        state.cat_idx = tab_idx(&state, CategoryTab::Ports);
        assert!(state.grid_platforms().is_empty());

        state.cat_idx = tab_idx(&state, CategoryTab::CartConsole);
        assert!(state.grid_platforms().is_empty());

        // Favorite tab: empty initially, then scoped to platforms with favorites
        state.cat_idx = tab_idx(&state, CategoryTab::Favorite);
        assert!(state.grid_platforms().is_empty());

        let gba_rom = state.libraries[0].games[0].rom_path.to_string_lossy().into_owned();
        let ps1_rom = state.libraries[1].games[0].rom_path.to_string_lossy().into_owned();
        let neogeo_game = state.libraries[2].games[0].clone();
        state.play_stats.toggle_favorite("gba", &gba_rom, "Aria");
        state.play_stats.toggle_favorite("ps1", &ps1_rom, "FF7");

        let fav_ids: Vec<&str> = state.grid_platforms().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(fav_ids.len(), 2);
        assert!(fav_ids.contains(&"gba"));
        assert!(fav_ids.contains(&"ps1"));

        // Filtering Favorite to ps1 narrows active_games() but keeps both platforms in grid_platforms()
        state.virtual_platform_filter = Some("ps1".into());
        assert_eq!(state.active_games().len(), 1);
        assert_eq!(state.active_games()[0].platform.id, "ps1");
        assert_eq!(state.grid_platforms().len(), 2);

        // Removing the last favorite under the active filter auto-clears virtual_platform_filter
        state.game_idx = 0;
        let removed = state.toggle_selected_favorite();
        assert!(matches!(removed, Some((_, false))));
        assert!(state.virtual_platform_filter.is_none());
        assert_eq!(state.active_games().len(), 1);
        assert_eq!(state.active_games()[0].platform.id, "gba");

        // Recent tab: scoped to platforms with recorded play sessions
        state.record_play_session("neogeo", &neogeo_game, 120);
        state.cat_idx = tab_idx(&state, CategoryTab::Recent);
        let rec_ids: Vec<&str> = state.grid_platforms().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(rec_ids, vec!["neogeo"]);
    }

    #[test]
    fn restores_last_category_and_platform_from_user_prefs() {
        let mut state = AppState::new_for_snapshot(test_catalog());
        let tab_idx = |s: &AppState, target: CategoryTab| -> usize {
            s.visible_tabs()
                .iter()
                .position(|&t| t == target)
                .expect("tab visible")
        };

        // 1. Save All + neogeo and restore
        state.cat_idx = tab_idx(&state, CategoryTab::All);
        state.platform_idx = 2;
        state.remember_nav_state();
        assert_eq!(state.user_prefs.last_category.as_deref(), Some("all"));
        assert_eq!(state.user_prefs.last_platform_id.as_deref(), Some("neogeo"));

        state.cat_idx = 0;
        state.platform_idx = 0;
        state.restore_last_nav_state();
        assert_eq!(state.current_category(), CategoryTab::All);
        assert_eq!(
            state.active_library().map(|l| l.platform.id.as_str()),
            Some("neogeo")
        );

        // 2. Restore DiscConsole + ps1
        state.user_prefs.last_category = Some("disc_console".into());
        state.user_prefs.last_platform_id = Some("ps1".into());
        state.restore_last_nav_state();
        assert_eq!(state.current_category(), CategoryTab::DiscConsole);
        assert_eq!(
            state.active_library().map(|l| l.platform.id.as_str()),
            Some("ps1")
        );

        // 3. Legacy "arcade_ports" key restores to Arcade + neogeo
        state.user_prefs.last_category = Some("arcade_ports".into());
        state.user_prefs.last_platform_id = Some("neogeo".into());
        state.restore_last_nav_state();
        assert_eq!(state.current_category(), CategoryTab::Arcade);
        assert_eq!(
            state.active_library().map(|l| l.platform.id.as_str()),
            Some("neogeo")
        );

        // 4. Virtual tab Favorite + platform filter restores only when favorites exist
        let ps1_rom = state.libraries[1].games[0].rom_path.to_string_lossy().into_owned();
        state.play_stats.toggle_favorite("ps1", &ps1_rom, "FF7");
        state.user_prefs.last_category = Some("favorite".into());
        state.user_prefs.last_platform_id = Some("ps1".into());
        state.restore_last_nav_state();
        assert_eq!(state.current_category(), CategoryTab::Favorite);
        assert_eq!(state.virtual_platform_filter.as_deref(), Some("ps1"));

        // 5. Hidden Recent tab falls back cleanly to All
        state.user_prefs.show_recent_tab = false;
        state.user_prefs.last_category = Some("recent".into());
        state.user_prefs.last_platform_id = Some("ps1".into());
        state.restore_last_nav_state();
        assert_eq!(state.current_category(), CategoryTab::All);
        assert_eq!(
            state.active_library().map(|l| l.platform.id.as_str()),
            Some("ps1")
        );
    }

    #[test]
    fn start_quick_modal_wraps_four_items_and_cycles_cloud_profiles() {
        let mut state = AppState::new_for_snapshot(test_catalog());
        assert!(!state.has_configured_cloud_profile());
        assert_eq!(state.cloud_profile_label(), "未配置 (按 A 查看)");

        state.cloud_config.profiles = vec![
            flux_cloud::CloudProfile {
                id: "dav".into(),
                name: "坚果云".into(),
                provider: "webdav".into(),
                endpoint: "https://dav.jianguoyun.com/dav/saves".into(),
                ..flux_cloud::CloudProfile::default()
            },
            flux_cloud::CloudProfile {
                id: "ls".into(),
                name: "LinkSave".into(),
                provider: "linksave".into(),
                endpoint: "https://ls.example.com".into(),
                ..flux_cloud::CloudProfile::default()
            },
        ];
        assert!(state.has_configured_cloud_profile());
        state.cloud_config.enabled = false;
        assert_eq!(state.cloud_profile_label(), "已关闭");
        assert_eq!(state.cloud_sync_content_label(), "仅电池存档");

        assert_eq!(state.cycle_cloud_profile(1), "坚果云 (WebDAV)");
        assert!(state.cloud_config.enabled);
        assert_eq!(state.cycle_cloud_profile(1), "LinkSave (LinkSave)");
        assert_eq!(state.cycle_cloud_profile(1), "已关闭");
        assert!(!state.cloud_config.enabled);

        assert_eq!(state.toggle_cloud_sync_states(), "电池 + 即时存档");
        assert_eq!(state.toggle_cloud_sync_states(), "仅电池存档");

        let gba = state.catalog.platforms[0].clone();
        let mut m = StartQuickModalState::new(gba, None);
        assert_eq!(m.selected_idx, 0);
        assert_eq!(m.item_count(), 8);
        assert_eq!(m.selected_item(), StartQuickItem::Core);
        m.move_up();
        assert_eq!(m.selected_idx, 7);
        assert_eq!(m.selected_item(), StartQuickItem::PlayStats);
        m.move_down();
        assert_eq!(m.selected_idx, 0);

        let mut dc = state.catalog.platforms[0].clone();
        dc.id = "dc".to_string();
        let mut mdc = StartQuickModalState::new_with_bios(dc.clone(), None, true);
        assert!(mdc.has_render_scale());
        assert_eq!(mdc.item_count(), 10);
        assert_eq!(mdc.scroll, 0);
        mdc.move_up();
        assert_eq!(mdc.selected_idx, 9);
        assert_eq!(mdc.selected_item(), StartQuickItem::PlayStats);
        assert_eq!(mdc.scroll, 4);
        mdc.move_down();
        assert_eq!(mdc.selected_idx, 0);
        assert_eq!(mdc.scroll, 0);

        let sample_game = GameEntry {
            id: "dc-sa".into(),
            title: "Sonic Adventure".into(),
            rom_path: PathBuf::from("/mnt/sdcard/Games/DC/Sonic.chd"),
            cover_path: None,
            disc_paths: vec![],
        };
        let mdc_game = StartQuickModalState::new_with_bios(dc, Some(sample_game), true);
        let items = mdc_game.items();
        assert_eq!(items.len(), 12);
        assert_eq!(items[0], StartQuickItem::Core);
        assert_eq!(items[1], StartQuickItem::GamePerf);
        assert_eq!(items[2], StartQuickItem::GameRenderScale);
        assert_eq!(items[3], StartQuickItem::PlatformPerf);
    }

    #[test]
    fn popup_and_osd_animations_respect_speed_and_settle_cleanly() {
        let t0 = Instant::now();
        let mut pop = PopupAnim::default();
        pop.trigger(t0);

        // Off snaps instantaneously
        let (a_off, dy_off, active_off) = pop.sample(t0, AnimationSpeed::Off, false);
        assert_eq!((a_off, dy_off, active_off), (1.0, 0, false));

        // Full starts slid down + transparent, eases smoothly, and settles at 280ms
        let (a0, dy0, act0) = pop.sample(t0, AnimationSpeed::Full, false);
        assert!(act0 && a0 < 0.05 && dy0 == 28);
        let (a_mid, dy_mid, act_mid) =
            pop.sample(t0 + Duration::from_millis(140), AnimationSpeed::Full, false);
        assert!(act_mid && a_mid > 0.8 && dy_mid < 6);
        let (a_end, dy_end, act_end) =
            pop.sample(t0 + Duration::from_millis(290), AnimationSpeed::Full, false);
        assert_eq!((a_end, dy_end, act_end), (1.0, 0, false));

        // Power menu slides down from top (negative max_slide_px)
        let mut pwr = PopupAnim::with_slide(-28);
        pwr.trigger(t0);
        let (_, pwr_dy0, pwr_act0) = pwr.sample(t0, AnimationSpeed::Full, true);
        assert!(pwr_act0 && pwr_dy0 == -28);
        let (_, pwr_dy_end, pwr_act_end) =
            pwr.sample(t0 + Duration::from_millis(260), AnimationSpeed::Full, true);
        assert!(!pwr_act_end && pwr_dy_end == 0);

        // OSD enter, repeat hold reset (no replay), lerp, and exit fade to None
        let mut osd = OsdAnim::default();
        osd.show(50, t0, AnimationSpeed::Full);
        let s0 = osd.tick(t0, 0.016, AnimationSpeed::Full).unwrap();
        assert!(s0.3 && s0.1 == -18);
        let s_hold = osd
            .tick(t0 + Duration::from_millis(260), 0.016, AnimationSpeed::Full)
            .unwrap();
        assert!(!s_hold.3 && (s_hold.0 - 1.0).abs() < 0.001 && s_hold.1 == 0);
        // Repeat press updates target smoothly without replaying enter
        osd.show(60, t0 + Duration::from_millis(350), AnimationSpeed::Full);
        let s_rep = osd
            .tick(t0 + Duration::from_millis(366), 0.016, AnimationSpeed::Full)
            .unwrap();
        assert!(s_rep.3 && s_rep.1 == 0 && s_rep.2 > 50.0 && s_rep.2 < 60.0);
        // Expire hold -> exit phase -> hidden (None)
        let s_exit = osd
            .tick(t0 + Duration::from_millis(2100), 0.016, AnimationSpeed::Full)
            .unwrap();
        assert!(s_exit.3);
        let s_done = osd.tick(t0 + Duration::from_millis(2400), 0.016, AnimationSpeed::Full);
        assert!(s_done.is_none());

        // Off mode clears immediately after hold
        osd.show(80, t0, AnimationSpeed::Off);
        let off_hold = osd.tick(t0, 0.016, AnimationSpeed::Off).unwrap();
        assert_eq!((off_hold.0, off_hold.1, off_hold.2, off_hold.3), (1.0, 0, 80.0, false));
        assert!(osd
            .tick(t0 + Duration::from_millis(OsdAnim::HOLD_MS + 10), 0.016, AnimationSpeed::Off)
            .is_none());
    }

    #[test]
    fn osk_shortcuts_toggle_case_and_symbols_preserving_prior_case() {
        let mut w = WifiOskState::new("TestWiFi".into());
        assert_eq!(w.mode_label(), "abc");
        w.toggle_case();
        assert_eq!(w.mode_label(), "ABC");
        w.toggle_symbols();
        assert_eq!(w.mode_label(), "!@#");
        // Returning from symbols restores uppercase
        w.toggle_symbols();
        assert_eq!(w.mode_label(), "ABC");

        let mut s = SearchModalState::new();
        assert_eq!(s.mode_label(), "abc");
        s.toggle_case();
        assert_eq!(s.mode_label(), "ABC");
        s.toggle_symbols();
        assert_eq!(s.mode_label(), "!@#");
        s.toggle_symbols();
        assert_eq!(s.mode_label(), "ABC");
    }

    #[test]
    fn resolved_accent_honors_custom_wallpaper_and_follow_led_modes() {
        let mut state = AppState::new_for_snapshot(test_catalog());
        state.user_prefs.accent_mode = AccentColorMode::Custom;
        state.user_prefs.accent_color = Some("#FF6B9D".into());
        assert_eq!(state.resolved_accent_hex(), "#FF6B9D");

        state.user_prefs.accent_mode = AccentColorMode::FollowWallpaper;
        state.wallpaper_dominant_rgb = Some((0x22, 0xC5, 0x5E));
        assert_eq!(state.resolved_accent_hex(), "#22C55E");

        state.user_prefs.accent_mode = AccentColorMode::FollowLed;
        assert_eq!(
            state.resolved_accent_hex(),
            flux_led::led_preset_hex(state.active_led_color())
        );
        assert_eq!(state.accent_mode_label(), "跟随摇杆灯");
    }

    #[test]
    fn compensate_hex_for_blue_light_preserves_hue_and_off_brightness() {
        // Off is an exact identity, keeping non-max colors like cyan #00D2D2 intact.
        assert_eq!(
            compensate_hex_for_blue_light("#00D2D2", BlueLightFilter::Off),
            "#00D2D2"
        );
        assert_eq!(
            compensate_hex_for_blue_light("#FF0000", BlueLightFilter::Strong),
            "#FF0000"
        );

        // Under Light ([1.0, 0.94, 0.84]), cyan #00D2D2 has headroom so shader output matches exactly.
        let light_cyan = compensate_hex_for_blue_light("#00D2D2", BlueLightFilter::Light);
        let t_l = BlueLightFilter::Light.rgb_tint();
        let lr = u8::from_str_radix(&light_cyan[1..3], 16).unwrap() as f32 * t_l[0];
        let lg = u8::from_str_radix(&light_cyan[3..5], 16).unwrap() as f32 * t_l[1];
        let lb = u8::from_str_radix(&light_cyan[5..7], 16).unwrap() as f32 * t_l[2];
        assert!(lr < 1.0);
        assert!((lg - 210.0).abs() <= 1.5, "lg={lg}");
        assert!((lb - 210.0).abs() <= 1.5, "lb={lb}");

        // Under Medium ([1.0, 0.87, 0.70]) and Strong ([1.0, 0.78, 0.54]), channel ratios stay exact.
        for tier in [BlueLightFilter::Medium, BlueLightFilter::Strong] {
            let comp = compensate_hex_for_blue_light("#007AFF", tier);
            let t = tier.rgb_tint();
            let g = u8::from_str_radix(&comp[3..5], 16).unwrap() as f32 * t[1];
            let b = u8::from_str_radix(&comp[5..7], 16).unwrap() as f32 * t[2];
            let ratio = g / b;
            let expected = 122.0 / 255.0;
            assert!(
                (ratio - expected).abs() < 0.015,
                "tier={tier:?} comp={comp} ratio={ratio} expected={expected}"
            );
        }

        // FollowLed / FollowPlatform compensate, while Custom stays untouched.
        let mut state = AppState::new_for_snapshot(test_catalog());
        state.user_prefs.display_color.blue_light = BlueLightFilter::Medium;
        state.user_prefs.accent_mode = AccentColorMode::FollowLed;
        let expected_led = compensate_hex_for_blue_light(
            flux_led::led_preset_hex(state.active_led_color()),
            BlueLightFilter::Medium,
        );
        assert_eq!(state.resolved_accent_hex(), expected_led);

        state.user_prefs.accent_mode = AccentColorMode::Custom;
        state.user_prefs.accent_color = Some("#007AFF".into());
        assert_eq!(state.resolved_accent_hex(), "#007AFF");
    }

    #[test]
    fn default_wallpaper_loads_automatically_when_no_custom_set() {
        let mut state = AppState::new_for_snapshot(test_catalog());
        assert!(state.wallpaper_image.is_some());
        // Default background is Waves (丝带波浪) dynamic shader (WYSIWYG label)
        let waves_lbl = format!("动态 · {}", flux_mod::BgShaderPreset::Waves.label());
        let crt_lbl = format!("动态 · {}", flux_mod::BgShaderPreset::Crt.label());
        assert_eq!(state.wallpaper_label(), waves_lbl);
        // Cycling forwards: Waves (3) -> Crt (4) -> static built-in wallpaper (5) without default re-activating
        assert_eq!(state.cycle_wallpaper(1), crt_lbl);
        let lbl = state.cycle_wallpaper(1);
        assert_eq!(lbl, "静态 · 内置深空光带");
        assert_eq!(state.effective_dynamic_bg_shader(), flux_mod::BgShaderPreset::None);
        assert!(!state.has_active_dynamic_bg_shader());
        // Cycling backwards returns to Crt dynamic shader
        assert_eq!(state.cycle_wallpaper(-1), crt_lbl);
        assert!(state.has_active_dynamic_bg_shader());
    }

    #[test]
    fn initial_jump_groups_and_wraps() {
        let titles = [
            "1942",
            "Advance Wars",
            "Aladdin",
            "Castlevania",
            "Zelda",
            "塞尔达传说",
        ];
        assert_eq!(
            compute_initial_jump(&titles, 0, true),
            Some((1, "A".to_string()))
        );
        assert_eq!(
            compute_initial_jump(&titles, 1, true),
            Some((3, "C".to_string()))
        );
        assert_eq!(
            compute_initial_jump(&titles, 5, true),
            Some((0, "#".to_string()))
        );
        assert_eq!(
            compute_initial_jump(&titles, 0, false),
            Some((5, "塞".to_string()))
        );
    }

    #[test]
    fn multi_disc_options_include_m3u_and_discs() {
        let game = GameEntry {
            id: "ps1:ff7.m3u".into(),
            title: "Final Fantasy VII".into(),
            rom_path: PathBuf::from("/roms/PS/FF7.m3u"),
            cover_path: None,
            disc_paths: vec![
                PathBuf::from("/roms/PS/FF7 (Disc 1).cue"),
                PathBuf::from("/roms/PS/FF7 (Disc 2).cue"),
            ],
        };
        let opts = build_disc_options(&game);
        assert_eq!(opts.len(), 3);
        assert!(opts[0].label.contains(".m3u"));
        assert_eq!(opts[0].rom_path, PathBuf::from("/roms/PS/FF7.m3u"));
        assert_eq!(opts[1].label, "Disc 1 — FF7 (Disc 1).cue");
        assert_eq!(opts[2].label, "Disc 2 — FF7 (Disc 2).cue");
    }

    #[test]
    fn folder_browse_mode_lists_subdirs_and_navigates_two_levels() {
        let mut state = AppState::new_for_snapshot(test_catalog());
        let gba = state
            .catalog
            .platforms
            .iter()
            .find(|p| p.id == "gba")
            .unwrap()
            .clone();
        state.libraries = vec![PlatformLibrary {
            platform: gba,
            games: vec![
                GameEntry {
                    id: "root".into(),
                    title: "Root Game".into(),
                    rom_path: PathBuf::from("/mnt/sdcard/Games/GBA/Root.gba"),
                    cover_path: None,
                    disc_paths: vec![],
                },
                GameEntry {
                    id: "sub1".into(),
                    title: "RPG One".into(),
                    rom_path: PathBuf::from("/mnt/sdcard/Games/GBA/RPG/One.gba"),
                    cover_path: None,
                    disc_paths: vec![],
                },
                GameEntry {
                    id: "sub2".into(),
                    title: "RPG Deep".into(),
                    rom_path: PathBuf::from("/mnt/sdcard/Games/GBA/RPG/CN/Deep.gba"),
                    cover_path: None,
                    disc_paths: vec![],
                },
            ],
        }];

        // Flat mode lists all 3 games
        assert_eq!(state.active_browse_items().len(), 3);

        // Folder mode lists RPG folder (2 games) + Root Game
        state.toggle_browse_mode();
        assert_eq!(state.user_prefs.browse_mode, BrowseMode::Folder);
        let root_items = state.active_browse_items();
        assert_eq!(root_items.len(), 2);
        match &root_items[0] {
            BrowseItem::Folder {
                name,
                rel_path,
                game_count,
            } => {
                assert_eq!(name, "RPG");
                assert_eq!(rel_path, "RPG");
                assert_eq!(*game_count, 2);
            }
            _ => panic!("expected folder first"),
        }

        // Enter RPG -> CN folder (1 game) + RPG One
        state.enter_folder("RPG".into());
        let lvl1 = state.active_browse_items();
        assert_eq!(lvl1.len(), 2);
        assert!(matches!(&lvl1[0], BrowseItem::Folder { name, rel_path, game_count } if name == "CN" && rel_path == "RPG/CN" && *game_count == 1));

        // Enter RPG/CN -> RPG Deep
        state.enter_folder("RPG/CN".into());
        let lvl2 = state.active_browse_items();
        assert_eq!(lvl2.len(), 1);
        assert!(matches!(&lvl2[0], BrowseItem::Game(r) if r.game.title == "RPG Deep"));

        // Leave RPG/CN -> back to RPG with CN selected
        assert!(state.leave_folder());
        assert_eq!(state.current_folder.as_deref(), Some("RPG"));
        assert_eq!(state.game_idx, 0);

        // Leave RPG -> back to root with RPG selected
        assert!(state.leave_folder());
        assert_eq!(state.current_folder, None);
        assert_eq!(state.game_idx, 0);
        assert!(!state.leave_folder());
    }

    #[test]
    fn search_all_games_ranks_pinyin_and_platform_queries() {
        let state = AppState::new_for_snapshot(test_catalog());

        let r1 = state.search_all_games("emc");
        assert_eq!(r1.len(), 1);
        assert!(r1[0].game.title.contains("恶魔城"));

        let r2 = state.search_all_games("ps1 zzhx");
        assert_eq!(r2.len(), 1);
        assert!(r2[0].game.title.contains("最终幻想"));

        let r3 = state.search_all_games("hjdt");
        assert_eq!(r3.len(), 1);
        assert!(r3[0].game.title.contains("合金弹头"));
    }

    #[test]
    fn per_game_core_override_precedence_and_cycling() {
        let mut state = AppState::new_for_snapshot(test_catalog());
        let gba = state
            .catalog
            .platforms
            .iter()
            .find(|p| p.id == "gba")
            .unwrap()
            .clone();
        let rom_a = PathBuf::from("/mnt/sdcard/Games/GBA/Castlevania - Aria of Sorrow (CN).gba");
        let rom_b = PathBuf::from("/mnt/sdcard/Games/GBA/Pokemon Emerald.gba");

        state.core_mods = vec![
            DiscoveredCoreMod {
                mod_id: "mod-armgba".into(),
                mod_root: PathBuf::from("/mnt/sdcard/Mods/mod-armgba"),
                entry: CoreModEntry {
                    id: "armgba".into(),
                    name: "armGBA".into(),
                    platforms: vec!["GBA".into()],
                    core_so: "cores/armgba_libretro.so".into(),
                    runner: CoreRunnerPreference::Direct,
                    priority: 100,
                    args: vec![],
                    env: BTreeMap::new(),
                    wayland: false,
                },
                so_path: PathBuf::from("/mnt/sdcard/Mods/mod-armgba/cores/armgba_libretro.so"),
            },
            DiscoveredCoreMod {
                mod_id: "mod-alt".into(),
                mod_root: PathBuf::from("/mnt/sdcard/Mods/mod-alt"),
                entry: CoreModEntry {
                    id: "gpsp_standalone".into(),
                    name: "gpSP Plus".into(),
                    platforms: vec!["gba".into()],
                    core_so: "bin/gpsp.sh".into(),
                    runner: CoreRunnerPreference::Standalone,
                    priority: 10,
                    args: vec!["{rom}".into()],
                    env: BTreeMap::new(),
                    wayland: false,
                },
                so_path: PathBuf::from("/mnt/sdcard/Mods/mod-alt/bin/gpsp.sh"),
            },
        ];

        // By default both games follow platform high-priority Mod (armGBA)
        assert_eq!(
            state.resolved_game_core_mod("gba", &rom_a).map(|m| m.entry.id.as_str()),
            Some("armgba")
        );
        assert!(state.game_core_override_label(&gba, &rom_a).starts_with("跟随平台"));

        // Cycle rom_a forward: 跟随平台 -> 内置核心 ("default")
        let lbl1 = state.cycle_game_core("gba", &rom_a, 1).unwrap();
        assert_eq!(lbl1, "内置核心");
        assert!(state.resolved_game_core_mod("gba", &rom_a).is_none());
        assert_eq!(state.active_game_core_label(&gba, &rom_a), "mgba");
        // rom_b still follows platform Mod
        assert_eq!(
            state.resolved_game_core_mod("gba", &rom_b).map(|m| m.entry.id.as_str()),
            Some("armgba")
        );

        // Cycle rom_a forward twice -> armGBA -> gpSP Plus
        assert_eq!(state.cycle_game_core("gba", &rom_a, 1).as_deref(), Some("armGBA (Mod)"));
        assert_eq!(state.cycle_game_core("gba", &rom_a, 1).as_deref(), Some("gpSP Plus (Mod)"));
        assert_eq!(
            state.resolved_game_core_mod("gba", &rom_a).map(|m| m.entry.id.as_str()),
            Some("gpsp_standalone")
        );
        assert_eq!(state.active_game_core_label(&gba, &rom_a), "gpSP Plus (Mod)");

        // Cycle once more wraps back to 跟随平台 (removes override key)
        assert_eq!(state.cycle_game_core("gba", &rom_a, 1).as_deref(), Some("跟随平台"));
        assert!(!state.user_prefs.game_cores.contains_key(rom_a.to_string_lossy().as_ref()));
    }

    #[test]
    fn custom_font_resolution_and_auto_load() {
        let dir = std::env::temp_dir().join(format!("fluxui_state_fonts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut state = AppState::new_for_snapshot(test_catalog());
        state.fonts_dir = dir.clone();

        // 1. Empty folder -> built-in default
        assert!(state.resolve_user_font_path().is_none());

        // 2. Drop-in folder auto-load (LinkSlot style) when user_prefs.font_file is None
        std::fs::write(dir.join("HarmonyOS.ttf"), b"\x00\x01\x00\x00").unwrap();
        std::fs::write(dir.join("MiSans.otf"), b"OTTO").unwrap();
        state.fonts = discover_fonts(&dir);
        assert_eq!(state.resolve_user_font_path(), Some(dir.join("HarmonyOS.ttf")));

        // 3. Explicit selection from Web UI overrides auto-load
        state.user_prefs.font_file = Some("MiSans.otf".into());
        assert_eq!(state.resolve_user_font_path(), Some(dir.join("MiSans.otf")));

        // 4. Explicit "default" forces built-in Noto even when custom fonts exist
        state.user_prefs.font_file = Some("default".into());
        assert!(state.resolve_user_font_path().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn page_transition_lifecycle_honors_animation_speed_and_ticks_to_rest() {
        let mut state = AppState::new_for_snapshot(test_catalog());
        let from_accent = state.current_display_accent(Instant::now());
        state.platform_idx = 1;
        state.start_page_transition(1, from_accent);
        assert!(state.page_transition.is_some());

        let started = state.page_transition.unwrap().started_at;
        assert!(state.tick_page_transition(started + Duration::from_millis(60)));
        assert!(state.page_transition.is_some());
        assert!(!state.tick_page_transition(started + Duration::from_millis(420)));
        assert!(state.page_transition.is_none());

        // AnimationSpeed::Off bypasses transition immediately
        state.themes[state.theme_idx].scheme.anim_speed = AnimationSpeed::Off;
        state.start_page_transition(-1, from_accent);
        assert!(state.page_transition.is_none());
    }

    #[test]
    fn carousel_anim_nudges_decays_and_respects_anim_speed() {
        let mut state = AppState::new_for_snapshot(test_catalog());
        assert_eq!(state.active_list_style(), ListStyle::Vertical);
        state.theme_idx = 2;
        assert_eq!(state.active_list_style(), ListStyle::Carousel);

        state.nudge_carousel(1.0);
        assert!((state.carousel_offset - 1.0).abs() < 1e-5);
        state.nudge_carousel(5.0);
        assert!((state.carousel_offset - 3.0).abs() < 1e-5);

        let mut ticks = 0;
        while state.tick_carousel_anim(1.0 / 60.0) && ticks < 120 {
            ticks += 1;
        }
        assert!(ticks > 5 && ticks < 90, "expected smooth decay, took {ticks} ticks");
        assert_eq!(state.carousel_offset, 0.0);

        state.themes[state.theme_idx].scheme.anim_speed = AnimationSpeed::Off;
        state.nudge_carousel(-1.0);
        assert_eq!(state.carousel_offset, 0.0);
        assert!(!state.tick_carousel_anim(1.0 / 60.0));
    }

    #[test]
    fn boot_state_defers_non_first_frame_work_and_finishes_idempotently() {
        let catalog = test_catalog();
        let tmp = std::env::temp_dir().join(format!(
            "fluxui-boot-defer-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let (mut state, timing) = AppState::new_for_boot(catalog, tmp.clone());
        assert!(!state.deferred_boot_init_done);
        // Default Aurora dynamic shader is active and neither accent nor LED follows
        // the wallpaper, so static wallpaper decode is deferred off the cold-boot path.
        assert!(state.has_active_dynamic_bg_shader());
        assert!(state.has_backdrop_visual());
        assert!(state.wallpaper_image.is_none());
        assert!(timing.total_ms < 60_000);

        // Switching off animations immediately loads the static fallback wallpaper on demand.
        while state.effective_anim_speed() != AnimationSpeed::Off {
            state.cycle_animation_speed(1);
        }
        assert!(!state.has_active_dynamic_bg_shader());
        assert!(state.wallpaper_image.is_some());

        state.finish_deferred_boot_init();
        assert!(state.deferred_boot_init_done);
        // Second call must be a safe no-op.
        state.finish_deferred_boot_init();
        assert!(state.deferred_boot_init_done);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn dynamic_bg_shader_and_animated_image_respect_animation_speed() {
        let mut state = AppState::new_for_snapshot(test_catalog());
        let t0 = Instant::now();
        state.dynamic_bg_epoch = t0;
        state.dynamic_bg_last_tick = t0;

        // Built-in default activates platform-accent Waves (丝带波浪) shader when no static wallpaper is set.
        assert_eq!(
            state.effective_dynamic_bg_shader(),
            flux_mod::BgShaderPreset::Waves
        );
        assert!(state.has_active_dynamic_bg_shader());
        assert_eq!(state.dynamic_bg_uniforms(t0 + Duration::from_secs(1)).preset, 4);

        // Explicitly disabling dynamic background via user_prefs yields zero ticks & inactive uniforms.
        state.user_prefs.dynamic_bg_shader = Some(flux_mod::BgShaderPreset::None);
        assert!(!state.has_active_dynamic_bg_shader());
        assert!(!state.dynamic_bg_uniforms(t0 + Duration::from_secs(1)).is_active());
        assert!(!state.tick_dynamic_bg(t0 + Duration::from_secs(1)));

        // Enable Waves shader at 20 FPS -> ticks every 50ms.
        state.user_prefs.dynamic_bg_shader = None;
        state.themes[state.theme_idx].scheme.background.shader = flux_mod::BgShaderPreset::Waves;
        state.themes[state.theme_idx].scheme.background.fps = Some(20);
        state.themes[state.theme_idx].scheme.anim_speed = AnimationSpeed::Full;
        assert!(state.has_active_dynamic_bg_shader());
        state.dynamic_bg_time_secs.set(0.0);
        state.dynamic_bg_last_sample.set(None);
        let u0 = state.dynamic_bg_uniforms(t0);
        assert_eq!(u0.preset, 4);
        assert!(u0.is_active());
        assert_eq!(u0.time_secs, 0.0);
        // Normal frame step advances smoothly.
        let u1 = state.dynamic_bg_uniforms(t0 + Duration::from_millis(30));
        assert!(u1.time_secs > 0.02 && u1.time_secs < 0.04, "u1={}", u1.time_secs);
        // Long boot/init stall (2s) is clamped to <= 50ms so wallpaper never jumps.
        let u2 = state.dynamic_bg_uniforms(t0 + Duration::from_secs(2));
        assert!(
            u2.time_secs - u1.time_secs <= 0.055,
            "stall jump detected: {} -> {}",
            u1.time_secs,
            u2.time_secs
        );
        assert!(!state.tick_dynamic_bg(t0 + Duration::from_millis(20)));
        assert!(state.tick_dynamic_bg(t0 + Duration::from_millis(60)));

        // AnimationSpeed::Off disables shader & ticking completely.
        state.user_prefs.animation_speed = Some(AnimationSpeed::Off);
        assert!(!state.has_active_dynamic_bg_shader());
        assert!(!state.dynamic_bg_uniforms(t0 + Duration::from_secs(2)).is_active());
        assert!(!state.tick_dynamic_bg(t0 + Duration::from_secs(2)));

        // Animated image suppresses default Aurora and advances frames when enabled, resetting to 0 when Off.
        state.themes[state.theme_idx].scheme.background.shader = flux_mod::BgShaderPreset::None;
        state.user_prefs.animation_speed = Some(AnimationSpeed::Full);
        state.animated_bg = crate::anim_bg::AnimatedBg::from_frames(
            2,
            2,
            vec![
                crate::anim_bg::AnimatedBgFrame {
                    pixels: vec![0xFFFF_0000; 4],
                    delay_ms: 100,
                },
                crate::anim_bg::AnimatedBgFrame {
                    pixels: vec![0xFF00_00FF; 4],
                    delay_ms: 100,
                },
            ],
        );
        state.animated_bg_frame = 0;
        assert!(!state.tick_dynamic_bg(t0 + Duration::from_millis(50)));
        assert!(state.tick_dynamic_bg(t0 + Duration::from_millis(120)));
        assert_eq!(state.animated_bg_frame, 1);
        state.user_prefs.animation_speed = Some(AnimationSpeed::Off);
        assert!(!state.tick_dynamic_bg(t0 + Duration::from_millis(240)));
        assert_eq!(state.animated_bg_frame, 0);
    }

    #[test]
    fn async_cover_high_priority_promotes_and_caps_queue() {
        let mut q = CoverDecodeQueue::default();
        for i in 0..COVER_QUEUE_LOW_CAP {
            assert!(q.push(PathBuf::from(format!("low_{i}.png")), false).is_none());
        }
        let evicted = q.push(PathBuf::from("low_overflow.png"), false);
        assert_eq!(evicted, Some(PathBuf::from("low_0.png")));

        // Promoting an item from low queue moves it to the back of high queue (next popped).
        assert_eq!(q.promote_to_high(Path::new("low_3.png")), (true, None));
        assert_eq!(q.pop_next(), Some(PathBuf::from("low_3.png")));
        assert_eq!(q.pop_next(), Some(PathBuf::from("low_1.png")));

        // High-priority queue evicts oldest when exceeding cap.
        for i in 0..COVER_QUEUE_HIGH_CAP {
            assert!(q.push(PathBuf::from(format!("high_{i}.png")), true).is_none());
        }
        let high_evicted = q.push(PathBuf::from("high_overflow.png"), true);
        assert_eq!(high_evicted, Some(PathBuf::from("high_0.png")));
        assert_eq!(q.pop_next(), Some(PathBuf::from("high_overflow.png")));
    }

    #[test]
    fn async_cover_pending_suppresses_fallback_and_only_fades_selected() {
        let mut state = AppState::new_for_snapshot(test_catalog());
        state.sync_cover_decode = false;
        state.user_prefs.animation_speed = Some(AnimationSpeed::Full);
        state.cover_fade = 1.0;

        let dir = std::env::temp_dir().join(format!("flux_cov_pending_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let selected_path = dir.join("selected.png");
        let neighbor_path = dir.join("neighbor.png");
        let broken_path = dir.join("broken.png");
        let mut canvas = Canvas::new();
        canvas.pixels.fill(0xFF11_2233);
        let png = canvas.encode_png().unwrap();
        std::fs::write(&selected_path, &png).unwrap();
        std::fs::write(&neighbor_path, &png).unwrap();
        std::fs::write(&broken_path, b"not-a-png").unwrap();

        let plat = test_catalog().platforms[0].clone();
        state.libraries = vec![PlatformLibrary {
            platform: plat,
            games: vec![
                GameEntry {
                    id: "sel".into(),
                    title: "Sel".into(),
                    rom_path: dir.join("sel.gba"),
                    cover_path: Some(selected_path.clone()),
                    disc_paths: vec![],
                },
                GameEntry {
                    id: "nbr".into(),
                    title: "Nbr".into(),
                    rom_path: dir.join("nbr.gba"),
                    cover_path: Some(neighbor_path.clone()),
                    disc_paths: vec![],
                },
            ],
        }];
        state.cat_idx = 0;
        state.platform_idx = 0;
        state.game_idx = 0;

        // 1) Enqueue broken file first directly via worker channel: poll returns true when failed
        //    so render falls back to tactile media instead of staying blank forever.
        assert!(state.get_cover(&broken_path).is_none());
        assert!(state.is_cover_pending(&broken_path));
        let deadline = Instant::now() + Duration::from_secs(5);
        while state.is_cover_pending(&broken_path) && Instant::now() < deadline {
            state.poll_async_covers();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!state.is_cover_pending(&broken_path));
        assert!(state.cover_cache.contains_key(&broken_path));
        assert_eq!(state.cover_fade, 1.0);

        // 2) Prefetching a neighbor cover must NOT reset cover_fade when it finishes.
        state.prefetch_cover(&neighbor_path);
        assert!(state.is_cover_pending(&neighbor_path));
        let deadline = Instant::now() + Duration::from_secs(5);
        while state.is_cover_pending(&neighbor_path) && Instant::now() < deadline {
            state.poll_async_covers();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!state.is_cover_pending(&neighbor_path));
        assert!(state.cover_cache.get(&neighbor_path).and_then(|o| o.as_ref()).is_some());
        assert_eq!(state.cover_fade, 1.0);

        // 3) Loading the selected cover resets cover_fade to 0.0 once decoded.
        assert!(state.get_cover(&selected_path).is_none());
        assert!(state.is_cover_pending(&selected_path));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_finished = false;
        while state.is_cover_pending(&selected_path) && Instant::now() < deadline {
            if state.poll_async_covers() {
                saw_finished = true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(saw_finished);
        assert!(!state.is_cover_pending(&selected_path));
        assert!(state.cover_cache.get(&selected_path).and_then(|o| o.as_ref()).is_some());
        assert_eq!(state.cover_fade, 0.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fast_scroll_drains_queued_covers_and_defers_prefetch_until_settled() {
        let mut q = CoverDecodeQueue::default();
        q.push(PathBuf::from("a.png"), true);
        q.push(PathBuf::from("b.png"), false);
        let drained = q.drain_queued();
        assert_eq!(drained, vec![PathBuf::from("a.png"), PathBuf::from("b.png")]);
        assert!(q.pop_next().is_none());

        let mut state = AppState::new_for_snapshot(test_catalog());
        state.sync_cover_decode = false;
        let plat = test_catalog().platforms[0].clone();
        state.libraries = vec![PlatformLibrary {
            platform: plat,
            games: (0..5)
                .map(|i| GameEntry {
                    id: format!("g{i}"),
                    title: format!("Game {i}"),
                    rom_path: PathBuf::from(format!("/tmp/nonexistent_{i}.gba")),
                    cover_path: Some(PathBuf::from(format!("/tmp/nonexistent_cov_{i}.png"))),
                    disc_paths: vec![],
                })
                .collect(),
        }];
        state.cat_idx = 0;
        state.platform_idx = 0;
        state.game_idx = 0;
        state.sync_cover_navigation();

        // Moving game_idx triggers the settle window and suppresses immediate neighbor prefetch.
        state.game_idx = 2;
        state.prefetch_adjacent_covers();
        assert!(state.cover_prefetch_due.is_some());
        assert!(state.cover_pending.is_empty());

        // Switching platform/category bumps generation and clears pending.
        let prev_gen = state.cover_generation;
        state.cat_idx = 1;
        state.sync_cover_navigation();
        assert_eq!(state.cover_generation, prev_gen.wrapping_add(1));
    }

    #[test]
    fn cover_disk_rgba_cache_hits_and_invalidates_on_change() {
        let dir = std::env::temp_dir().join(format!("flux_cov_disk_{}", std::process::id()));
        let cache_dir = dir.join("cache");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let src_path = dir.join("boxart.png");
        let mut canvas = Canvas::new();
        canvas.pixels.fill(0xFF44_88CC);
        let png = canvas.encode_png().unwrap();
        std::fs::write(&src_path, &png).unwrap();

        // Read-only loader decodes PNG without writing to disk during fast scroll.
        let (first_opt, from_disk) = load_cover_read_only(&src_path, Some(&cache_dir));
        assert!(!from_disk);
        let first = first_opt.expect("decode png");
        assert!(first.width <= COVER_MAX_DIM && first.height <= COVER_MAX_DIM);
        assert!(first.is_opaque);
        let cache_file = cover_disk_cache_path(&cache_dir, &src_path);
        assert!(!cache_file.exists());

        // Explicit settled disk write stores opaque covers as RGB565 (50% smaller than ARGB32).
        let stamp = cover_src_stamp(&src_path).unwrap();
        write_cover_disk_cache(&cache_dir, &src_path, stamp, Some(&first));
        assert!(cache_file.exists());
        let expected_rgb565_len = COVER_DISK_CACHE_HEAD + first.pixels.len() * 2;
        assert_eq!(std::fs::metadata(&cache_file).unwrap().len() as usize, expected_rgb565_len);

        // Subsequent read hits disk cache directly and reconstructs opaque RGB565 pixels closely.
        let (cached_opt, hit) = load_cover_read_only(&src_path, Some(&cache_dir));
        assert!(hit);
        let cached = cached_opt.expect("cached image");
        assert_eq!(cached.width, first.width);
        assert_eq!(cached.height, first.height);
        assert!(cached.is_opaque);
        assert_eq!(cached.pixels.len(), first.pixels.len());
        let p0 = cached.pixels[0];
        let o0 = first.pixels[0];
        assert_eq!(p0 >> 24, 0xFF);
        assert!(((p0 >> 16) & 0xFF).abs_diff((o0 >> 16) & 0xFF) <= 8);
        assert!(((p0 >> 8) & 0xFF).abs_diff((o0 >> 8) & 0xFF) <= 4);
        assert!((p0 & 0xFF).abs_diff(o0 & 0xFF) <= 8);

        // Changing source file size invalidates the stale disk cache entry.
        let mut bigger = png.clone();
        bigger.extend_from_slice(&[0u8; 16]);
        std::fs::write(&src_path, &bigger).unwrap();
        let new_stamp = cover_src_stamp(&src_path).unwrap();
        assert_ne!(new_stamp.0, stamp.0);
        assert!(read_cover_disk_cache(&cache_dir, &src_path, new_stamp).is_none());

        // Truncated/corrupt cache file is safely ignored.
        std::fs::write(&cache_file, b"short").unwrap();
        assert!(read_cover_disk_cache(&cache_dir, &src_path, stamp).is_none());

        // Cache pruning caps directory size cleanly.
        for i in 0..6 {
            std::fs::write(cache_dir.join(format!("{i:016x}.rgba")), b"test").unwrap();
        }
        prune_cover_disk_cache_if_needed(&cache_dir, 4, 2);
        let remaining = std::fs::read_dir(&cache_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("rgba"))
            .count();
        assert_eq!(remaining, 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cycle_wallpaper_skips_static_decode_while_dynamic_shader_active() {
        let mut state = AppState::new_for_snapshot(test_catalog());
        // Simulate cold-boot state where dynamic shader is active and static wallpaper was skipped.
        state.wallpaper_image = None;
        assert!(state.has_active_dynamic_bg_shader());

        // Cycling between dynamic shaders (Waves -> Crt) must not decode static wallpaper.
        let crt_lbl = state.cycle_wallpaper(1);
        assert!(crt_lbl.starts_with("动态"));
        assert!(state.wallpaper_image.is_none());

        // Cycling onto the built-in static wallpaper loads it cleanly on demand.
        let static_lbl = state.cycle_wallpaper(1);
        assert_eq!(static_lbl, "静态 · 内置深空光带");
        assert!(state.wallpaper_image.is_some());
    }
}
