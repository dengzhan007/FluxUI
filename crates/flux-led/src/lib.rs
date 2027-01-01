//! Non-blocking Unix datagram client for FluxOS `/run/fluxos-led.sock`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

#[cfg(unix)]
use std::os::unix::net::UnixDatagram;

pub const DEFAULT_SOCKET_PATH: &str = "/run/fluxos-led.sock";
const LEGACY_SOCKET_PATH: &str = "/run/baseos-led.sock";
pub const DEFAULT_LED_CONF_PATH: &str = "/data/led.conf";
pub const DEFAULT_BOOT_CYCLE_MS: u32 = 2500;
pub const MIN_BOOT_CYCLE_MS: u32 = 1100;
pub const MAX_BOOT_CYCLE_MS: u32 = 4800;
/// Default duration (5 min) a Web UI static color preview holds exclusive LED priority.
pub const DEFAULT_COLOR_PREVIEW_LOCK_MS: u64 = 300_000;

static PREVIEW_LOCK_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static MONO_EPOCH: OnceLock<Instant> = OnceLock::new();

fn now_mono_ms() -> u64 {
    let elapsed = MONO_EPOCH.get_or_init(Instant::now).elapsed().as_millis();
    (elapsed as u64).saturating_add(1)
}

/// Hold exclusive LED preview priority for `duration_ms` so background FluxUI platform-color
/// and BGM spectrum syncs cannot overwrite an active Web UI preview.
pub fn acquire_preview_lock(duration_ms: u64) {
    let until = now_mono_ms().saturating_add(duration_ms.max(1));
    PREVIEW_LOCK_UNTIL_MS.store(until, Ordering::Release);
}

/// Release any active LED preview lock immediately.
pub fn release_preview_lock() {
    PREVIEW_LOCK_UNTIL_MS.store(0, Ordering::Release);
}

/// Returns `true` while a Web UI LED preview holds exclusive priority.
pub fn is_preview_locked() -> bool {
    let until = PREVIEW_LOCK_UNTIL_MS.load(Ordering::Acquire);
    until != 0 && now_mono_ms() < until
}

/// Hardware-calibrated native MCU breath periods for brightness levels 1..=4 (in ms).
pub const DEFAULT_BREATH_CYCLES_MS: [u32; 4] = [1330, 2500, 4250, 5700];
pub const BREATH_CYCLE_MIN_MS: [u32; 4] = [900, 1800, 3200, 4200];
pub const BREATH_CYCLE_MAX_MS: [u32; 4] = [2200, 3600, 5400, 7500];

pub fn led_conf_path() -> PathBuf {
    std::env::var("FLUXUI_LED_CONF")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(DEFAULT_LED_CONF_PATH))
}

pub fn clamp_boot_cycle_ms(ms: u32) -> u32 {
    ms.clamp(MIN_BOOT_CYCLE_MS, MAX_BOOT_CYCLE_MS)
}

/// Read `BOOT_CYCLE_MS` from BaseOS `/data/led.conf`, falling back to `DEFAULT_BOOT_CYCLE_MS` (2500 ms).
pub fn read_boot_cycle_ms(path: &Path) -> u32 {
    let Ok(content) = fs::read_to_string(path) else {
        return DEFAULT_BOOT_CYCLE_MS;
    };
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("BOOT_CYCLE_MS=") {
            if let Ok(ms) = val.trim().parse::<u32>() {
                if ms > 0 {
                    return clamp_boot_cycle_ms(ms);
                }
            }
        }
    }
    DEFAULT_BOOT_CYCLE_MS
}

/// Persist `BOOT_CYCLE_MS` to BaseOS `/data/led.conf`, preserving existing `MODE=` / `BRI=` lines.
pub fn write_boot_cycle_ms(path: &Path, ms: u32) -> Result<u32, String> {
    let clamped = clamp_boot_cycle_ms(ms);
    let existing = fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    let mut replaced = false;
    for line in existing.lines() {
        if line.trim_start().starts_with("BOOT_CYCLE_MS=") {
            if !replaced {
                lines.push(format!("BOOT_CYCLE_MS={clamped}"));
                replaced = true;
            }
        } else {
            lines.push(line.to_string());
        }
    }
    if !replaced {
        lines.push(format!("BOOT_CYCLE_MS={clamped}"));
    }
    let mut out = lines.join("\n");
    out.push('\n');

    let tmp = path.with_extension("conf.tmp");
    if fs::write(&tmp, &out).is_ok() && fs::rename(&tmp, path).is_ok() {
        return Ok(clamped);
    }
    let _ = fs::remove_file(&tmp);
    fs::write(path, &out).map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    Ok(clamped)
}

pub fn clamp_breath_cycle_ms(bri: u8, ms: u32) -> u32 {
    let idx = (bri.clamp(1, 4) - 1) as usize;
    ms.clamp(BREATH_CYCLE_MIN_MS[idx], BREATH_CYCLE_MAX_MS[idx])
}

/// Read per-brightness `BREATH_CYCLE_1..4` overrides from `/data/led.conf`,
/// falling back to `DEFAULT_BREATH_CYCLES_MS`.
pub fn read_breath_cycles_ms(path: &Path) -> [u32; 4] {
    let mut out = DEFAULT_BREATH_CYCLES_MS;
    let Ok(content) = fs::read_to_string(path) else {
        return out;
    };
    for line in content.lines() {
        let trimmed = line.trim();
        for tier in 1u8..=4 {
            let prefix = format!("BREATH_CYCLE_{tier}=");
            if let Some(val) = trimmed.strip_prefix(&prefix) {
                if let Ok(ms) = val.trim().parse::<u32>() {
                    if ms > 0 {
                        out[(tier - 1) as usize] = clamp_breath_cycle_ms(tier, ms);
                    }
                }
            }
        }
    }
    out
}

/// Persist or clear (`None`) `BREATH_CYCLE_<bri>` in `/data/led.conf`, preserving all other keys.
pub fn write_breath_cycle_ms(path: &Path, bri: u8, ms: Option<u32>) -> Result<u32, String> {
    let tier = bri.clamp(1, 4);
    let idx = (tier - 1) as usize;
    let key_prefix = format!("BREATH_CYCLE_{tier}=");
    let effective = ms
        .map(|v| clamp_breath_cycle_ms(tier, v))
        .unwrap_or(DEFAULT_BREATH_CYCLES_MS[idx]);

    let existing = fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    let mut replaced = false;
    for line in existing.lines() {
        if line.trim_start().starts_with(&key_prefix) {
            if let Some(_) = ms {
                if !replaced {
                    lines.push(format!("{key_prefix}{effective}"));
                    replaced = true;
                }
            }
        } else {
            lines.push(line.to_string());
        }
    }
    if ms.is_some() && !replaced {
        lines.push(format!("{key_prefix}{effective}"));
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }

    let tmp = path.with_extension("conf.tmp");
    if fs::write(&tmp, &out).is_ok() && fs::rename(&tmp, path).is_ok() {
        return Ok(effective);
    }
    let _ = fs::remove_file(&tmp);
    fs::write(path, &out).map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    Ok(effective)
}

pub struct LedClient {
    socket_path: PathBuf,
    enabled: AtomicBool,
    user_brightness: AtomicU8,
    effect_code: AtomicU8,
    #[cfg(unix)]
    sock: Option<UnixDatagram>,
}

impl LedClient {
    pub fn new<P: AsRef<Path>>(socket_path: P) -> Self {
        #[cfg(unix)]
        let sock = UnixDatagram::unbound()
            .ok()
            .and_then(|s| s.set_nonblocking(true).ok().map(|_| s));
        Self {
            socket_path: socket_path.as_ref().to_path_buf(),
            enabled: AtomicBool::new(true),
            user_brightness: AtomicU8::new(3),
            effect_code: AtomicU8::new(0),
            #[cfg(unix)]
            sock,
        }
    }

    pub fn from_env() -> Self {
        let path = std::env::var("FLUXUI_LED_SOCKET").unwrap_or_else(|_| {
            if Path::new(DEFAULT_SOCKET_PATH).exists() || !Path::new(LEGACY_SOCKET_PATH).exists() {
                DEFAULT_SOCKET_PATH.to_string()
            } else {
                LEGACY_SOCKET_PATH.to_string()
            }
        });
        Self::new(path)
    }

    pub fn send_raw(&self, cmd: &str) {
        #[cfg(unix)]
        if let Some(sock) = &self.sock {
            let _ = sock.send_to(cmd.as_bytes(), &self.socket_path);
        }
        #[cfg(not(unix))]
        let _ = (&self.socket_path, cmd);
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
        if enabled {
            if !is_preview_locked() {
                let bri = self.user_brightness.load(Ordering::Relaxed).clamp(1, 4);
                self.send_raw(&format!("bri {bri}"));
            }
        } else {
            self.send_raw("bri 0");
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_user_brightness(&self, level_1_to_4: u8) {
        let bri = level_1_to_4.clamp(1, 4);
        self.user_brightness.store(bri, Ordering::Relaxed);
        if self.is_enabled() && !is_preview_locked() {
            self.send_raw(&format!("bri {bri}"));
        }
    }

    pub fn user_brightness(&self) -> u8 {
        self.user_brightness.load(Ordering::Relaxed)
    }

    /// Hardware effect mode: 0=solid, 1=single-color MCU breath, 2=rainbow scroll, 3=rainbow breath.
    pub fn set_effect_code(&self, code: u8) {
        self.effect_code.store(code.min(3), Ordering::Relaxed);
    }

    pub fn effect_code(&self) -> u8 {
        self.effect_code.load(Ordering::Relaxed)
    }

    pub fn is_animated(&self) -> bool {
        self.effect_code() != 0
    }

    pub fn mode(&self, name: &str) {
        if self.is_enabled() && !is_preview_locked() {
            let cmd_mode = match self.effect_code() {
                1 => color_to_breath_mode(name),
                2 => "rainbow",
                3 => "breath",
                _ => name,
            };
            self.send_raw(&format!("mode {cmd_mode}"));
        }
    }

    pub fn brightness(&self, level_1_to_4: u8) {
        if level_1_to_4 == 0 || (self.is_enabled() && !is_preview_locked()) {
            self.send_raw(&format!("bri {}", level_1_to_4.min(4)));
        }
    }

    /// Show the max-brightness white slow-breath indicator (`bri 4`, native ~5.7s smooth
    /// MCU cycle) during USB soft sleep, bypassing user `enabled` and Web UI preview locks
    /// so the device clearly signals sleep.
    pub fn set_soft_sleep_indicator(&self) {
        // Send mode before bri so entering soft sleep from `bri 0` (`led_enabled = false`)
        // activates white breathing directly without briefly flashing the previous platform color.
        self.send_raw("mode breath_w");
        self.send_raw("bri 4");
    }

    pub fn beat(&self, level_1_to_4: u8, color: &str) {
        if self.is_enabled() && !is_preview_locked() {
            self.send_raw(&format!("beat {} {color}", level_1_to_4.clamp(1, 4)));
        }
    }

    pub fn audio(&self, level: u8, bass: u8, mid: u8, treble: u8) {
        if self.is_enabled() && !is_preview_locked() {
            self.send_raw(&format!(
                "audio {} {} {} {}",
                level.min(100),
                bass.min(100),
                mid.min(100),
                treble.min(100)
            ));
        }
    }

    pub fn audio_brightness(&self, level: u8, color: &str) {
        if self.is_enabled() && !is_preview_locked() {
            self.send_raw(&format!("audio_bri {} {color}", level.min(100)));
        }
    }

    pub fn restore(&self) {
        if self.is_enabled() && !is_preview_locked() {
            self.send_raw("restore");
        }
    }

    /// Hold exclusive LED preview priority and light a static preset color directly.
    pub fn preview_color(&self, color: &str, brightness: u8, lock_ms: u64) {
        let bri = brightness.clamp(1, 4);
        acquire_preview_lock(lock_ms);
        self.send_raw(&format!("bri {bri}"));
        self.send_raw(&format!("mode {color}"));
    }

    pub fn set_boot_cycle_ms(&self, ms: u32) {
        self.send_raw(&format!("boot_cycle {}", clamp_boot_cycle_ms(ms)));
    }

    pub fn test_boot(&self, ms: Option<u32>) {
        let effective = ms.map(clamp_boot_cycle_ms).unwrap_or(DEFAULT_BOOT_CYCLE_MS);
        acquire_preview_lock((effective as u64).saturating_mul(2).max(4000));
        match ms {
            Some(v) => self.send_raw(&format!("test_boot {}", clamp_boot_cycle_ms(v))),
            None => self.send_raw("test_boot"),
        }
    }

    pub fn set_breath_cycle_ms(&self, bri: u8, ms: Option<u32>) {
        let tier = bri.clamp(1, 4);
        match ms {
            Some(v) => self.send_raw(&format!(
                "breath_cycle {tier} {}",
                clamp_breath_cycle_ms(tier, v)
            )),
            None => self.send_raw(&format!("breath_cycle {tier} 0")),
        }
    }

    pub fn test_switch(&self, bri: u8, ms: Option<u32>) {
        let tier = bri.clamp(1, 4);
        let effective = ms
            .map(|v| clamp_breath_cycle_ms(tier, v))
            .unwrap_or(DEFAULT_BREATH_CYCLES_MS[(tier - 1) as usize]);
        acquire_preview_lock((effective as u64).saturating_mul(2).max(4000));
        match ms {
            Some(v) => self.send_raw(&format!(
                "test_switch {tier} {}",
                clamp_breath_cycle_ms(tier, v)
            )),
            None => self.send_raw(&format!("test_switch {tier}")),
        }
    }
}

/// Map a static color name to Pocket AIS MCU native stepless breathing mode (`17..=24`).
pub fn color_to_breath_mode(name: &str) -> &'static str {
    match name.trim().to_ascii_lowercase().as_str() {
        "green" | "g" | "led_g" | "breath_g" | "led_breath_g" => "breath_g",
        "blue" | "b" | "led_b" | "breath_b" | "led_breath_b" => "breath_b",
        "red" | "r" | "led_r" | "breath_r" | "led_breath_r" => "breath_r",
        "cyan" | "c" | "led_g_b" | "breath_c" | "led_breath_g_b" => "breath_c",
        "yellow" | "y" | "led_r_g" | "breath_y" | "led_breath_r_g" => "breath_y",
        "magenta" | "purple" | "m" | "led_b_r" | "breath_m" | "led_breath_b_r" => "breath_m",
        "white" | "w" | "led_r_b_g" | "breath_w" | "led_breath_r_b_g" => "breath_w",
        "rainbow" | "scroll" | "led_scrolling" | "breath" | "led_breath" => "breath",
        _ => "breath_c",
    }
}

/// Hardware-calibrated default UI accent hex values matching Pocket AIS's 7 fixed
/// joystick LED presets under `blue_light = "off"`.
pub fn led_preset_hex(name: &str) -> &'static str {
    match name {
        "red" => "#FF0000",
        "yellow" => "#FFE814",
        "green" => "#1DFF35",
        "cyan" => "#00D2D2",
        "blue" => "#007AFF",
        "magenta" => "#FF40B9",
        _ => "#F0F3FF",
    }
}

fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let v = max;
    let s = if max > 1e-5 { delta / max } else { 0.0 };
    let mut h = if delta <= 1e-5 {
        0.0
    } else if (max - rf).abs() < 1e-5 {
        60.0 * (((gf - bf) / delta) % 6.0)
    } else if (max - gf).abs() < 1e-5 {
        60.0 * (((bf - rf) / delta) + 2.0)
    } else {
        60.0 * (((rf - gf) / delta) + 4.0)
    };
    if h < 0.0 {
        h += 360.0;
    }
    (h, s, v)
}

/// Extract dominant RGB color from an ARGB8888 pixel buffer by sampling ~4000 pixels
/// into 12 hue buckets weighted by `saturation^1.5 * value`.
pub fn extract_dominant_color_argb(pixels: &[u32], width: usize, height: usize) -> (u8, u8, u8) {
    let total = width.saturating_mul(height).min(pixels.len());
    if total == 0 {
        return (240, 244, 248);
    }
    let step = (total / 4000).max(1);
    let mut buckets_w = [0.0f64; 12];
    let mut buckets_r = [0.0f64; 12];
    let mut buckets_g = [0.0f64; 12];
    let mut buckets_b = [0.0f64; 12];
    let mut sampled = 0usize;
    let mut chromatic = 0usize;

    let mut idx = 0usize;
    while idx < total {
        let px = pixels[idx];
        let a = (px >> 24) & 0xFF;
        if a >= 32 {
            sampled += 1;
            let r = ((px >> 16) & 0xFF) as u8;
            let g = ((px >> 8) & 0xFF) as u8;
            let b = (px & 0xFF) as u8;
            let (h, s, v) = rgb_to_hsv(r, g, b);
            if v >= 0.14 && !(v > 0.96 && s < 0.08) && s >= 0.16 {
                chromatic += 1;
                let bucket = ((h / 30.0).floor() as usize) % 12;
                let w = (s.powf(1.5) * v) as f64;
                buckets_w[bucket] += w;
                buckets_r[bucket] += (r as f64) * w;
                buckets_g[bucket] += (g as f64) * w;
                buckets_b[bucket] += (b as f64) * w;
            }
        }
        idx += step;
    }

    if sampled == 0 || (chromatic * 100) < (sampled * 8) {
        return (240, 244, 248);
    }

    let mut best_idx = 0usize;
    let mut best_w = -1.0f64;
    for (i, &w) in buckets_w.iter().enumerate() {
        if w > best_w {
            best_w = w;
            best_idx = i;
        }
    }
    if best_w <= 0.0 {
        return (240, 244, 248);
    }
    let r = (buckets_r[best_idx] / best_w).round().clamp(0.0, 255.0) as u8;
    let g = (buckets_g[best_idx] / best_w).round().clamp(0.0, 255.0) as u8;
    let b = (buckets_b[best_idx] / best_w).round().clamp(0.0, 255.0) as u8;
    (r, g, b)
}

/// Map an RGB color to the closest Pocket AIS hardware LED preset name.
pub fn nearest_led_color(r: u8, g: u8, b: u8) -> &'static str {
    let (h, s, _v) = rgb_to_hsv(r, g, b);
    if s < 0.16 {
        return "white";
    }
    if !(25.0..330.0).contains(&h) {
        "red"
    } else if h < 75.0 {
        "yellow"
    } else if h < 155.0 {
        "green"
    } else if h < 205.0 {
        "cyan"
    } else if h < 270.0 {
        "blue"
    } else {
        "magenta"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_socket_does_not_panic() {
        let client = LedClient::new("/tmp/nonexistent-fluxui-led.sock");
        client.mode("cyan");
        client.beat(4, "blue");
        client.audio(80, 90, 40, 20);
        client.restore();
    }

    #[test]
    fn dominant_color_maps_all_seven_led_presets() {
        let cases = [
            (0xFFEF_4444u32, "red"),
            (0xFFFA_CC15u32, "yellow"),
            (0xFF22_C55Eu32, "green"),
            (0xFF06_B6D4u32, "cyan"),
            (0xFF3B_82F6u32, "blue"),
            (0xFFD9_46EFu32, "magenta"),
            (0xFFD0_D4D8u32, "white"),
        ];
        for (argb, expected) in cases {
            let pixels = vec![argb; 64 * 64];
            let (r, g, b) = extract_dominant_color_argb(&pixels, 64, 64);
            assert_eq!(nearest_led_color(r, g, b), expected, "failed for {expected}");
        }
    }

    #[test]
    fn boot_cycle_conf_roundtrip_preserves_existing_keys() {
        let dir = std::env::temp_dir().join(format!("flux_led_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let conf = dir.join("led.conf");
        assert_eq!(read_boot_cycle_ms(&conf), DEFAULT_BOOT_CYCLE_MS);

        fs::write(&conf, "MODE=LED_G_B\nBRI=3\n").unwrap();
        assert_eq!(read_boot_cycle_ms(&conf), DEFAULT_BOOT_CYCLE_MS);

        assert_eq!(write_boot_cycle_ms(&conf, 4375).unwrap(), 4375);
        assert_eq!(read_boot_cycle_ms(&conf), 4375);
        let content = fs::read_to_string(&conf).unwrap();
        assert!(content.contains("MODE=LED_G_B"));
        assert!(content.contains("BRI=3"));
        assert!(content.contains("BOOT_CYCLE_MS=4375"));

        // Clamping checks
        assert_eq!(write_boot_cycle_ms(&conf, 500).unwrap(), MIN_BOOT_CYCLE_MS);
        assert_eq!(read_boot_cycle_ms(&conf), MIN_BOOT_CYCLE_MS);
        assert_eq!(write_boot_cycle_ms(&conf, 9999).unwrap(), MAX_BOOT_CYCLE_MS);
        assert_eq!(read_boot_cycle_ms(&conf), MAX_BOOT_CYCLE_MS);

        assert_eq!(read_breath_cycles_ms(&conf), DEFAULT_BREATH_CYCLES_MS);
        assert_eq!(write_breath_cycle_ms(&conf, 4, Some(5625)).unwrap(), 5625);
        assert_eq!(read_breath_cycles_ms(&conf)[3], 5625);
        assert_eq!(write_breath_cycle_ms(&conf, 4, Some(99999)).unwrap(), BREATH_CYCLE_MAX_MS[3]);
        assert_eq!(write_breath_cycle_ms(&conf, 4, None).unwrap(), DEFAULT_BREATH_CYCLES_MS[3]);
        assert_eq!(read_breath_cycles_ms(&conf)[3], DEFAULT_BREATH_CYCLES_MS[3]);
        let content2 = fs::read_to_string(&conf).unwrap();
        assert!(!content2.contains("BREATH_CYCLE_4="));
        assert!(content2.contains("BOOT_CYCLE_MS="));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    static TEST_PREVIEW_LOCK_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(unix)]
    #[test]
    fn boot_cycle_and_test_boot_send_socket_commands() {
        let _guard = TEST_PREVIEW_LOCK_MUTEX.lock().unwrap();
        release_preview_lock();
        let dir = std::env::temp_dir().join(format!("flux_led_sock_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let sock_path = dir.join("led.sock");
        let _ = fs::remove_file(&sock_path);
        let server = UnixDatagram::bind(&sock_path).unwrap();
        server.set_nonblocking(true).unwrap();

        let client = LedClient::new(&sock_path);
        client.set_boot_cycle_ms(4150);
        client.test_boot(Some(4325));
        assert!(is_preview_locked());
        client.test_boot(None);

        let mut buf = [0u8; 64];
        let n1 = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n1], b"boot_cycle 4150");
        let n2 = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n2], b"test_boot 4325");
        let n3 = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n3], b"test_boot");

        release_preview_lock();
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn preview_lock_blocks_normal_sync_until_released() {
        let _guard = TEST_PREVIEW_LOCK_MUTEX.lock().unwrap();
        release_preview_lock();
        let dir = std::env::temp_dir().join(format!("flux_led_preview_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let sock_path = dir.join("led.sock");
        let _ = fs::remove_file(&sock_path);
        let server = UnixDatagram::bind(&sock_path).unwrap();
        server.set_nonblocking(true).unwrap();

        let client = LedClient::new(&sock_path);
        client.preview_color("magenta", 4, 60_000);
        assert!(is_preview_locked());

        // Normal background syncs must be suppressed while locked.
        client.mode("cyan");
        client.brightness(2);
        client.audio_brightness(80, "blue");
        client.audio(80, 90, 50, 30);
        // Sleep blackout (bri 0) must still go through.
        client.brightness(0);

        let mut buf = [0u8; 64];
        let n1 = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n1], b"bri 4");
        let n2 = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n2], b"mode magenta");
        let n3 = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n3], b"bri 0");
        assert!(server.recv(&mut buf).is_err());

        // Once released, normal mode sync works again.
        release_preview_lock();
        assert!(!is_preview_locked());
        client.mode("cyan");
        let n4 = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n4], b"mode cyan");

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn soft_sleep_indicator_bypasses_disable_and_preview_lock() {
        let _guard = TEST_PREVIEW_LOCK_MUTEX.lock().unwrap();
        release_preview_lock();
        let dir = std::env::temp_dir().join(format!("flux_led_softsleep_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let sock_path = dir.join("led.sock");
        let _ = fs::remove_file(&sock_path);
        let server = UnixDatagram::bind(&sock_path).unwrap();
        server.set_nonblocking(true).unwrap();

        let client = LedClient::new(&sock_path);
        client.set_enabled(false);
        acquire_preview_lock(60_000);
        // Drain bri 0 from set_enabled(false)
        let mut buf = [0u8; 64];
        let n0 = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n0], b"bri 0");

        client.set_soft_sleep_indicator();
        let n1 = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n1], b"mode breath_w");
        let n2 = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n2], b"bri 4");

        release_preview_lock();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn led_preset_hex_matches_calibrated_pocket_ais_defaults() {
        assert_eq!(led_preset_hex("red"), "#FF0000");
        assert_eq!(led_preset_hex("yellow"), "#FFE814");
        assert_eq!(led_preset_hex("green"), "#1DFF35");
        assert_eq!(led_preset_hex("cyan"), "#00D2D2");
        assert_eq!(led_preset_hex("blue"), "#007AFF");
        assert_eq!(led_preset_hex("magenta"), "#FF40B9");
        assert_eq!(led_preset_hex("white"), "#F0F3FF");
        assert_eq!(led_preset_hex("unknown"), "#F0F3FF");
    }
}
