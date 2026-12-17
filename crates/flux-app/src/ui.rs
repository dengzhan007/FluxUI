use crate::canvas::{
    Canvas, DecodedImage, SCREEN_H, SCREEN_W, load_png, parse_hex_color, with_alpha,
};
use crate::sdl2::{InputAction, SdlVideo};
use flux_core::{
    MediaType, NoopLaunchHook, PlatformCatalog, PlatformCategory, PlatformDef, PlatformLibrary,
    build_launch_plan, execute_launch_plan, scan_library,
};
use flux_led::LedClient;
use flux_mod::{AnimationSpeed, LoadedTheme, ThemeScheme, ThemeVariant, discover_themes};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CategoryTab {
    All,
    Handheld,
    CartConsole,
    DiscConsole,
    ArcadePorts,
}

impl CategoryTab {
    const ALL: [CategoryTab; 5] = [
        CategoryTab::All,
        CategoryTab::Handheld,
        CategoryTab::CartConsole,
        CategoryTab::DiscConsole,
        CategoryTab::ArcadePorts,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Handheld => "掌机",
            Self::CartConsole => "卡带",
            Self::DiscConsole => "光盘",
            Self::ArcadePorts => "街机与移植",
        }
    }

    fn matches(self, cat: PlatformCategory) -> bool {
        match self {
            Self::All => true,
            Self::Handheld => cat == PlatformCategory::Handheld,
            Self::CartConsole => cat == PlatformCategory::CartConsole,
            Self::DiscConsole => cat == PlatformCategory::DiscConsole,
            Self::ArcadePorts => cat == PlatformCategory::ArcadePorts,
        }
    }
}

struct SystemStatus {
    time_str: String,
    battery_pct: Option<u8>,
    charging: bool,
    wifi_up: bool,
    last_refresh: Instant,
}

impl SystemStatus {
    fn new() -> Self {
        let mut s = Self {
            time_str: String::new(),
            battery_pct: None,
            charging: false,
            wifi_up: false,
            last_refresh: Instant::now() - Duration::from_secs(10),
        };
        s.refresh_if_needed();
        s
    }

    fn refresh_if_needed(&mut self) -> bool {
        if self.last_refresh.elapsed() < Duration::from_secs(2) {
            return false;
        }
        self.last_refresh = Instant::now();
        let prev_time = self.time_str.clone();
        let prev_bat = self.battery_pct;
        let prev_wifi = self.wifi_up;

        self.time_str = read_local_hhmm();
        let (pct, chg) = read_battery();
        self.battery_pct = pct;
        self.charging = chg;
        self.wifi_up = read_wifi_up();

        prev_time != self.time_str || prev_bat != self.battery_pct || prev_wifi != self.wifi_up
    }
}

fn read_local_hhmm() -> String {
    unsafe {
        let mut now: libc::time_t = 0;
        libc::time(&mut now);
        let mut tm: libc::tm = std::mem::zeroed();
        if !libc::localtime_r(&now, &mut tm).is_null() {
            return format!("{:02}:{:02}", tm.tm_hour, tm.tm_min);
        }
    }
    "--:--".to_string()
}

fn read_battery() -> (Option<u8>, bool) {
    let Ok(entries) = fs::read_dir("/sys/class/power_supply") else {
        return (None, false);
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let cap_path = dir.join("capacity");
        if let Ok(raw) = fs::read_to_string(&cap_path) {
            if let Ok(pct) = raw.trim().parse::<u8>() {
                let status = fs::read_to_string(dir.join("status")).unwrap_or_default();
                let charging = status.trim().eq_ignore_ascii_case("Charging");
                return (Some(pct.min(100)), charging);
            }
        }
    }
    (None, false)
}

fn read_wifi_up() -> bool {
    for iface in ["wlan0", "wlan1", "wlp1s0"] {
        let state = format!("/sys/class/net/{iface}/operstate");
        if let Ok(raw) = fs::read_to_string(&state) {
            if raw.trim() == "up" {
                return true;
            }
        }
        let carrier = format!("/sys/class/net/{iface}/carrier");
        if let Ok(raw) = fs::read_to_string(&carrier) {
            if raw.trim() == "1" {
                return true;
            }
        }
    }
    false
}

struct AppState {
    catalog: PlatformCatalog,
    libraries: Vec<PlatformLibrary>,
    games_dir: PathBuf,
    themes: Vec<LoadedTheme>,
    theme_idx: usize,
    cat_idx: usize,
    platform_idx: usize,
    game_idx: usize,
    show_grid: bool,
    grid_idx: usize,
    cover_cache: HashMap<PathBuf, Option<DecodedImage>>,
    bg_image: Option<DecodedImage>,
    status_msg: Option<(String, Instant)>,
    // Smooth UI motion state
    cursor_y_anim: f32,
    cover_fade: f32,
}

impl AppState {
    fn new(catalog: PlatformCatalog, games_dir: PathBuf) -> Self {
        let libraries = scan_library(&catalog, &games_dir);
        let pkg_dir = std::env::var("BASEOS_PACKAGE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        let themes = discover_themes(&pkg_dir.join("themes"), &pkg_dir.join("mods"));
        Self {
            catalog,
            libraries,
            games_dir,
            themes,
            theme_idx: 0,
            cat_idx: 0,
            platform_idx: 0,
            game_idx: 0,
            show_grid: false,
            grid_idx: 0,
            cover_cache: HashMap::new(),
            bg_image: None,
            status_msg: None,
            cursor_y_anim: 0.0,
            cover_fade: 1.0,
        }
    }

    fn theme(&self) -> &ThemeScheme {
        &self.themes[self.theme_idx].scheme
    }

    fn apply_theme_assets(&mut self, canvas: &mut Canvas) {
        let loaded = &self.themes[self.theme_idx];
        let font_path = loaded.resolved_font_path();
        canvas.set_custom_font(font_path.as_deref());
        self.bg_image = loaded
            .resolved_background_path()
            .and_then(|p| load_png(&p));
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.status_msg = Some((msg.into(), Instant::now() + Duration::from_millis(1800)));
    }

    fn current_category(&self) -> CategoryTab {
        CategoryTab::ALL[self.cat_idx]
    }

    fn filtered_libraries(&self) -> Vec<&PlatformLibrary> {
        let cat = self.current_category();
        self.libraries
            .iter()
            .filter(|lib| cat.matches(lib.platform.category))
            .collect()
    }

    fn grid_platforms(&self) -> Vec<&PlatformDef> {
        if self.libraries.is_empty() {
            self.catalog.platforms.iter().collect()
        } else {
            self.libraries.iter().map(|l| &l.platform).collect()
        }
    }

    fn active_library(&self) -> Option<&PlatformLibrary> {
        let list = self.filtered_libraries();
        list.get(self.platform_idx).copied()
    }

    fn active_platform_color(&self) -> (&str, &str) {
        if let Some(lib) = self.active_library() {
            (&lib.platform.theme_color, &lib.platform.led_color)
        } else {
            (&self.theme().accent_color, "cyan")
        }
    }

    fn get_cover(&mut self, path: &Path) -> Option<&DecodedImage> {
        if !self.cover_cache.contains_key(path) {
            self.cover_cache.insert(path.to_path_buf(), load_png(path));
        }
        self.cover_cache.get(path).and_then(|o| o.as_ref())
    }
}

pub fn run_ui(catalog: PlatformCatalog, games_dir: PathBuf) -> Result<(), String> {
    let mut sdl = SdlVideo::open("FluxUI", SCREEN_W as i32, SCREEN_H as i32)?;
    let mut canvas = Canvas::new();
    let led = LedClient::from_env();
    let mut state = AppState::new(catalog, games_dir);
    state.apply_theme_assets(&mut canvas);
    let mut sys = SystemStatus::new();

    let mut last_led = state.active_platform_color().1.to_string();
    let mut led_pulse_until: Option<Instant> = None;
    led.mode(&last_led);

    let set_led = |color: &str, last: &mut String, pulse: &mut Option<Instant>| {
        if color == last.as_str() {
            led.brightness(1);
            *pulse = Some(Instant::now() + Duration::from_millis(70));
        } else {
            if pulse.take().is_some() {
                led.brightness(4);
            }
            led.mode(color);
            last.clear();
            last.push_str(color);
        }
    };

    let mut axis_state = (0i8, 0i8);
    let mut dirty_frames: u8 = 2;

    loop {
        if let Some(deadline) = led_pulse_until {
            if Instant::now() >= deadline {
                led.brightness(4);
                led_pulse_until = None;
            }
        }

        if let Some((_, until)) = &state.status_msg {
            if Instant::now() >= *until {
                state.status_msg = None;
                dirty_frames = dirty_frames.max(2);
            }
        }

        if sys.refresh_if_needed() {
            dirty_frames = dirty_frames.max(2);
        }

        // Advance lightweight UI animations (auto-sleeps when settled for ~0% idle CPU)
        let target_row = visible_selected_row(&state) as f32;
        let anim_step = match state.theme().anim_speed {
            AnimationSpeed::Off => 1.0,
            AnimationSpeed::Fast => 0.45,
            AnimationSpeed::Full => 0.28,
        };
        let mut animating = false;
        let dy = target_row - state.cursor_y_anim;
        if dy.abs() > 0.02 {
            state.cursor_y_anim += dy * anim_step;
            animating = true;
        } else {
            state.cursor_y_anim = target_row;
        }
        if state.cover_fade < 0.99 {
            state.cover_fade = (state.cover_fade + anim_step * 0.65).min(1.0);
            animating = true;
        }

        if dirty_frames > 0 || animating {
            render_frame(&mut canvas, &mut state, &sys, 0.0);
            sdl.present(&canvas.pixels)?;
            if dirty_frames > 0 {
                dirty_frames -= 1;
            }
        }

        let actions = sdl.poll_actions(&mut axis_state);
        for action in actions {
            dirty_frames = 2;

            if state.show_grid {
                let grid_items = state.grid_platforms();
                let count = grid_items.len();
                match action {
                    InputAction::Back | InputAction::PlatformMenu => state.show_grid = false,
                    InputAction::Exit => {
                        led.restore();
                        return Ok(());
                    }
                    InputAction::ToggleTheme => {
                        state.theme_idx = (state.theme_idx + 1) % state.themes.len();
                        state.apply_theme_assets(&mut canvas);
                        let name = state.theme().name.clone();
                        state.set_toast(format!("主题: {name}"));
                    }
                    InputAction::Left if count > 0 => {
                        state.grid_idx = if state.grid_idx == 0 {
                            count - 1
                        } else {
                            state.grid_idx - 1
                        };
                        let c = state.grid_platforms()[state.grid_idx].led_color.clone();
                        set_led(&c, &mut last_led, &mut led_pulse_until);
                    }
                    InputAction::Right if count > 0 => {
                        state.grid_idx = (state.grid_idx + 1) % count;
                        let c = state.grid_platforms()[state.grid_idx].led_color.clone();
                        set_led(&c, &mut last_led, &mut led_pulse_until);
                    }
                    InputAction::Up if count > 0 => {
                        state.grid_idx = state.grid_idx.saturating_sub(4);
                        let c = state.grid_platforms()[state.grid_idx].led_color.clone();
                        set_led(&c, &mut last_led, &mut led_pulse_until);
                    }
                    InputAction::Down if count > 0 => {
                        state.grid_idx = (state.grid_idx + 4).min(count - 1);
                        let c = state.grid_platforms()[state.grid_idx].led_color.clone();
                        set_led(&c, &mut last_led, &mut led_pulse_until);
                    }
                    InputAction::Confirm if count > 0 => {
                        let chosen_id = state.grid_platforms()[state.grid_idx].id.clone();
                        state.cat_idx = 0;
                        if let Some(pos) = state
                            .libraries
                            .iter()
                            .position(|l| l.platform.id == chosen_id)
                        {
                            state.platform_idx = pos;
                            state.game_idx = 0;
                            state.cursor_y_anim = 0.0;
                            state.cover_fade = 0.2;
                        } else {
                            state.set_toast(format!("{} 目录暂无 ROM", chosen_id.to_uppercase()));
                        }
                        state.show_grid = false;
                        let lcol = state.active_platform_color().1.to_string();
                        set_led(&lcol, &mut last_led, &mut led_pulse_until);
                    }
                    _ => {}
                }
                continue;
            }

            match action {
                InputAction::Exit => {
                    led.restore();
                    return Ok(());
                }
                InputAction::ToggleTheme => {
                    state.theme_idx = (state.theme_idx + 1) % state.themes.len();
                    state.apply_theme_assets(&mut canvas);
                    let name = state.theme().name.clone();
                    state.set_toast(format!("主题: {name}"));
                }
                InputAction::PlatformMenu => {
                    state.show_grid = true;
                    state.grid_idx = state
                        .platform_idx
                        .min(state.grid_platforms().len().saturating_sub(1));
                }
                InputAction::PrevCat => {
                    state.cat_idx = if state.cat_idx == 0 {
                        CategoryTab::ALL.len() - 1
                    } else {
                        state.cat_idx - 1
                    };
                    state.platform_idx = 0;
                    state.game_idx = 0;
                    state.cursor_y_anim = 0.0;
                    state.cover_fade = 0.25;
                    let lcol = state.active_platform_color().1.to_string();
                    set_led(&lcol, &mut last_led, &mut led_pulse_until);
                }
                InputAction::NextCat => {
                    state.cat_idx = (state.cat_idx + 1) % CategoryTab::ALL.len();
                    state.platform_idx = 0;
                    state.game_idx = 0;
                    state.cursor_y_anim = 0.0;
                    state.cover_fade = 0.25;
                    let lcol = state.active_platform_color().1.to_string();
                    set_led(&lcol, &mut last_led, &mut led_pulse_until);
                }
                InputAction::Left => {
                    let count = state.filtered_libraries().len();
                    if count > 0 {
                        state.platform_idx = if state.platform_idx == 0 {
                            count - 1
                        } else {
                            state.platform_idx - 1
                        };
                        state.game_idx = 0;
                        state.cursor_y_anim = 0.0;
                        state.cover_fade = 0.25;
                        let lcol = state.active_platform_color().1.to_string();
                        set_led(&lcol, &mut last_led, &mut led_pulse_until);
                    }
                }
                InputAction::Right => {
                    let count = state.filtered_libraries().len();
                    if count > 0 {
                        state.platform_idx = (state.platform_idx + 1) % count;
                        state.game_idx = 0;
                        state.cursor_y_anim = 0.0;
                        state.cover_fade = 0.25;
                        let lcol = state.active_platform_color().1.to_string();
                        set_led(&lcol, &mut last_led, &mut led_pulse_until);
                    }
                }
                InputAction::Up => {
                    if let Some(lib) = state.active_library() {
                        let count = lib.games.len();
                        if count > 0 {
                            state.game_idx = if state.game_idx == 0 {
                                count - 1
                            } else {
                                state.game_idx - 1
                            };
                            state.cover_fade = 0.35;
                        }
                    }
                }
                InputAction::Down => {
                    if let Some(lib) = state.active_library() {
                        let count = lib.games.len();
                        if count > 0 {
                            state.game_idx = (state.game_idx + 1) % count;
                            state.cover_fade = 0.35;
                        }
                    }
                }
                InputAction::Confirm => {
                    if let Some(lib) = state.active_library() {
                        if let Some(game) = lib.games.get(state.game_idx) {
                            let plan = build_launch_plan(&lib.platform, game);
                            led.beat(4, &plan.led_color);
                            if state.theme().anim_speed != AnimationSpeed::Off {
                                for step in 1..=10 {
                                    render_frame(&mut canvas, &mut state, &sys, step as f32 / 10.0);
                                    let _ = sdl.present(&canvas.pixels);
                                    sdl.delay(22);
                                }
                            }
                            drop(sdl);
                            let res = execute_launch_plan(&plan, &NoopLaunchHook);
                            sdl = SdlVideo::open("FluxUI", SCREEN_W as i32, SCREEN_H as i32)?;
                            let lcol = state.active_platform_color().1.to_string();
                            set_led(&lcol, &mut last_led, &mut led_pulse_until);
                            if let Err(err) = res {
                                state.set_toast(format!("启动失败: {err}"));
                            }
                        }
                    } else {
                        state.show_grid = true;
                    }
                }
                InputAction::Back => {}
            }
        }

        sdl.delay(16);
    }
}

fn visible_window(total: usize, selected: usize, visible: usize) -> (usize, usize) {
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

fn visible_selected_row(state: &AppState) -> usize {
    let visible = state.theme().visible_rows.clamp(5, 12);
    if let Some(lib) = state.active_library() {
        let (start, _) = visible_window(lib.games.len(), state.game_idx, visible);
        state.game_idx.saturating_sub(start)
    } else {
        0
    }
}

fn render_frame(canvas: &mut Canvas, state: &mut AppState, sys: &SystemStatus, launch_anim: f32) {
    let theme = state.theme().clone();
    let is_light = theme.variant == ThemeVariant::Light;

    let bg_top = parse_hex_color(&theme.bg_color, 0xFF0D_1016);
    let bg_bot = parse_hex_color(&theme.bg_bottom, 0xFF08_0A0E);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_muted = parse_hex_color(&theme.text_muted, 0xFF8B_96AC);
    let badge_bg = parse_hex_color(&theme.badge_bg, 0xFF23_2A39);
    let badge_txt = parse_hex_color(&theme.badge_text, 0xFFDC_E4F2);
    let divider = parse_hex_color(&theme.divider_color, 0xFF26_2E3F);
    let accent = parse_hex_color(state.active_platform_color().0, 0xFF38_BDF8);
    let hairline = with_alpha(
        if is_light { 0x0000_0000 } else { 0x00FF_FFFF },
        (theme.hairline_alpha.clamp(0.0, 1.0) * 255.0) as u8,
    );

    // 1. Clean gradient canvas + optional Mod background + subtle platform ambient glow
    canvas.clear_gradient(bg_top, bg_bot);
    if let Some(bg) = state.bg_image.as_ref() {
        canvas.draw_image_fit(bg, 0, 0, SCREEN_W as i32, SCREEN_H as i32);
    }
    canvas.draw_radial_glow(820, 180, 440, accent, theme.ambient_glow);
    canvas.draw_radial_glow(160, 680, 280, accent, theme.ambient_glow * 0.35);

    // 2. Top Editorial Bar (54px) — borderless, lightweight, crisp
    if theme.show_category_bar || theme.show_status_bar {
        if theme.show_category_bar {
            // Subtle Flux brand dot + name
            canvas.fill_circle(42, 31, 6, accent);
            canvas.draw_text(58, 19, 20, txt_main, 84, "Flux");

            let mut tx = 140;
            for (idx, tab) in CategoryTab::ALL.iter().enumerate() {
                let active = idx == state.cat_idx;
                let label = tab.label();
                let lw = canvas.measure_text(18, label);
                canvas.draw_text(
                    tx,
                    20,
                    18,
                    if active { txt_main } else { txt_muted },
                    lw + 12,
                    label,
                );
                if active {
                    canvas.fill_round_rect(tx, 46, lw.max(24), 3, 2, accent);
                }
                tx += lw + 26;
            }
        }

        if theme.show_status_bar {
            render_status_cluster(canvas, sys, txt_main, txt_muted, accent);
        }

        // Ultra-thin editorial top divider
        canvas.fill_rect(36, 56, SCREEN_W as i32 - 72, 1, with_alpha(divider, 160));
    }

    // 3. Main Borderless Split Columns (geometry driven by theme.list_ratio)
    let ratio = theme.list_ratio.clamp(0.36, 0.58);
    let left_x = 36;
    let left_w = ((SCREEN_W as f32 - 104.0) * ratio) as i32;
    let right_x = left_x + left_w + 32;
    let right_w = SCREEN_W as i32 - right_x - 36;
    let content_y = 74;
    let content_h = 626;

    let filtered_count = state.filtered_libraries().len();
    if let Some(lib) = state.active_library().cloned() {
        // Left column: editorial platform title + counter + floating game list
        canvas.draw_text(left_x, content_y, 30, txt_main, left_w - 86, &lib.platform.name);
        let idx_badge = format!("{:02} / {:02}", state.platform_idx + 1, filtered_count);
        let bw = canvas.measure_text(15, &idx_badge);
        canvas.draw_text(
            left_x + left_w - bw,
            content_y + 11,
            15,
            txt_muted,
            bw + 8,
            &idx_badge,
        );

        let sub = format!("{} 款游戏", lib.games.len());
        canvas.draw_text(left_x, content_y + 38, 15, txt_muted, left_w, &sub);
        canvas.fill_rect(left_x, content_y + 64, left_w, 1, with_alpha(divider, 130));

        let visible = theme.visible_rows.clamp(5, 11);
        let list_y = content_y + 78;
        let row_h = ((content_h - 86) / visible as i32).clamp(44, 62);
        let (start, end) = visible_window(lib.games.len(), state.game_idx, visible);

        // Smooth sliding focus pill behind selected row
        if !lib.games.is_empty() {
            let pill_y = list_y + (state.cursor_y_anim * row_h as f32).round() as i32;
            let pill_h = row_h - 6;
            let pill_col = if is_light {
                with_alpha(card_bg, 245)
            } else {
                with_alpha(surface, 225)
            };
            if is_light {
                canvas.draw_drop_shadow(
                    left_x,
                    pill_y,
                    left_w,
                    pill_h,
                    theme.item_radius,
                    theme.shadow_strength * 0.65,
                );
            }
            canvas.fill_round_rect(left_x, pill_y, left_w, pill_h, theme.item_radius, pill_col);
            canvas.stroke_round_rect(left_x, pill_y, left_w, pill_h, theme.item_radius, hairline);
            // Crisp 4px platform accent bar on left edge
            canvas.fill_round_rect(left_x + 6, pill_y + 10, 4, pill_h - 20, 2, accent);
        }

        for (slot, idx) in (start..end).enumerate() {
            let game = &lib.games[idx];
            let selected = idx == state.game_idx;
            let ry = list_y + slot as i32 * row_h;
            let text_col = if selected { txt_main } else { txt_muted };
            let mut label = game.title.clone();
            if game.disc_paths.len() > 1 {
                label = format!("{}  [{}CD]", label, game.disc_paths.len());
            }
            let font_sz = if selected { 20 } else { 18 };
            let ty = ry + (row_h - 6 - font_sz as i32) / 2;
            canvas.draw_text(left_x + 22, ty, font_sz, text_col, left_w - 34, &label);
        }

        // Right column: linkSlot tactile showcase stage + magazine metadata
        if theme.show_media_stage {
            if let Some(game) = lib.games.get(state.game_idx).cloned() {
                let fade_dy = ((1.0 - state.cover_fade) * 14.0) as i32;
                let anim_dy = match lib.platform.media_type {
                    MediaType::Cart => (launch_anim * 64.0) as i32,
                    MediaType::Disc => -(launch_anim * 44.0) as i32,
                    MediaType::Arcade => (launch_anim * 34.0) as i32,
                };
                let stage_x = right_x;
                let stage_y = content_y + 8 + fade_dy + anim_dy;
                let stage_w = right_w;
                let stage_h = 418;

                let cover_ptr = game
                    .cover_path
                    .as_ref()
                    .and_then(|p| state.get_cover(p))
                    .map(|img| img as *const DecodedImage);

                if let Some(ptr) = cover_ptr {
                    let img = unsafe { &*ptr };
                    // Compute exact fitted rect first so shadow hugs the actual cover art
                    let sw = (stage_w - 24) as f32 / img.width.max(1) as f32;
                    let sh = (stage_h - 20) as f32 / img.height.max(1) as f32;
                    let sc = sw.min(sh);
                    let dw = ((img.width as f32 * sc) as i32).max(1);
                    let dh = ((img.height as f32 * sc) as i32).max(1);
                    let ox = stage_x + (stage_w - dw) / 2;
                    let oy = stage_y + (stage_h - dh) / 2;
                    canvas.draw_drop_shadow(ox, oy, dw, dh, 10, theme.shadow_strength);
                    let (rx, ry, rw, rh) =
                        canvas.draw_image_fit(img, stage_x + 12, stage_y + 10, stage_w - 24, stage_h - 20);
                    canvas.stroke_round_rect(rx, ry, rw, rh, 2, hairline);
                } else {
                    render_tactile_media(
                        canvas,
                        &lib.platform,
                        &game.title,
                        accent,
                        card_bg,
                        surface,
                        txt_main,
                        txt_muted,
                        hairline,
                        theme.shadow_strength,
                        is_light,
                        stage_x,
                        stage_y,
                        stage_w,
                        stage_h,
                    );
                }

                // Editorial metadata block below showcase
                let meta_y = content_y + 456;
                canvas.draw_text(right_x, meta_y, 26, txt_main, right_w, &game.title);
                canvas.fill_rect(right_x, meta_y + 42, right_w, 1, with_alpha(divider, 150));

                let media_tag = match lib.platform.media_type {
                    MediaType::Cart => "卡带",
                    MediaType::Disc => "光盘",
                    MediaType::Arcade => "街机",
                };
                let mut px = right_x;
                let pill_y = meta_y + 56;
                for tag in [
                    lib.platform.id.to_uppercase(),
                    media_tag.to_string(),
                    lib.platform.core.replace("_libretro.so", ""),
                ] {
                    let tw = canvas.measure_text(14, &tag);
                    let pw = tw + 20;
                    if px + pw <= right_x + right_w {
                        canvas.fill_round_rect(px, pill_y, pw, 26, 8, badge_bg);
                        canvas.stroke_round_rect(px, pill_y, pw, 26, 8, hairline);
                        canvas.draw_text(px + 10, pill_y + 5, 14, badge_txt, tw + 4, &tag);
                        px += pw + 8;
                    }
                }

                let rom_name = game
                    .rom_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("");
                canvas.draw_text(right_x, meta_y + 96, 14, txt_muted, right_w, rom_name);
            }
        }
    } else {
        // Refined minimalist empty-state onboarding screen
        canvas.draw_text(left_x, content_y + 32, 30, txt_main, left_w, "准备好装入游戏");
        canvas.draw_text(
            left_x,
            content_y + 84,
            17,
            txt_muted,
            left_w,
            "将 ROM 放入对应平台目录即可自动识别：",
        );
        let path_str = format!("{}", state.games_dir.display());
        let pw = (canvas.measure_text(16, &path_str) + 28).min(left_w);
        canvas.fill_round_rect(left_x, content_y + 120, pw, 36, 10, badge_bg);
        canvas.stroke_round_rect(left_x, content_y + 120, pw, 36, 10, hairline);
        canvas.draw_text(left_x + 14, content_y + 129, 16, txt_main, pw - 20, &path_str);

        canvas.draw_text(
            left_x,
            content_y + 184,
            16,
            txt_muted,
            left_w,
            "•  按 Y / Select 浏览全部 22 个平台",
        );
        canvas.draw_text(
            left_x,
            content_y + 218,
            16,
            txt_muted,
            left_w,
            "•  按 X 即时切换深色 / 暖白杂志主题",
        );
        canvas.draw_text(
            left_x,
            content_y + 252,
            16,
            txt_muted,
            left_w,
            "•  放入 themes/ 或 mods/ 目录即可扩展主题包",
        );

        // Right tactile showcase card
        let cx = right_x + 36;
        let cy = content_y + 36;
        let cw = right_w - 72;
        let ch = 410;
        canvas.draw_drop_shadow(cx, cy, cw, ch, theme.card_radius, theme.shadow_strength);
        canvas.fill_round_rect(cx, cy, cw, ch, theme.card_radius, card_bg);
        canvas.stroke_round_rect(cx, cy, cw, ch, theme.card_radius, hairline);
        canvas.fill_round_rect(cx + 28, cy + 28, 44, 6, 3, accent);
        canvas.draw_text(cx + 28, cy + 64, 34, txt_main, cw - 56, "FluxUI");
        canvas.draw_text(
            cx + 28,
            cy + 114,
            17,
            txt_muted,
            cw - 56,
            &format!("当前主题 · {}", theme.name),
        );
        canvas.fill_rect(cx + 28, cy + 162, cw - 56, 1, with_alpha(divider, 140));
        canvas.draw_text(cx + 28, cy + 188, 16, txt_muted, cw - 56, "1024 × 768 · Mali-G52 GLES2");
        canvas.draw_text(cx + 28, cy + 220, 16, txt_muted, cw - 56, "evdev 全按键 · UART1 摇杆灯");
        canvas.draw_text(cx + 28, cy + 252, 16, accent, cw - 56, "支持 scheme.toml / Mod 主题扩展");
    }

    // Floating toast notification (theme switch / errors)
    if let Some((msg, _)) = &state.status_msg {
        let tw = canvas.measure_text(16, msg);
        let box_w = (tw + 44).clamp(180, 560);
        let bx = (SCREEN_W as i32 - box_w) / 2;
        let by = 656;
        canvas.draw_drop_shadow(bx, by, box_w, 40, 12, theme.shadow_strength);
        canvas.fill_round_rect(bx, by, box_w, 40, 12, card_bg);
        canvas.stroke_round_rect(bx, by, box_w, 40, 12, with_alpha(accent, 180));
        canvas.draw_text_centered(SCREEN_W as i32 / 2, by + 11, 16, txt_main, box_w - 24, msg);
    }

    // 4. Bottom Physical Keycap Bar (48px)
    if theme.show_key_hints {
        canvas.fill_rect(36, 718, SCREEN_W as i32 - 72, 1, with_alpha(divider, 140));
        let mut kx = 40;
        let ky = 743;
        kx = draw_keycap_hint(canvas, kx, ky, "A", "启动", accent, is_light, badge_bg, txt_muted);
        kx = draw_keycap_hint(canvas, kx, ky, "B", "返回", badge_bg, is_light, badge_bg, txt_muted);
        kx = draw_keycap_hint(canvas, kx, ky, "X", "主题", badge_bg, is_light, badge_bg, txt_muted);
        kx = draw_keycap_hint(canvas, kx, ky, "Y", "平台", badge_bg, is_light, badge_bg, txt_muted);
        kx = draw_keycap_hint(canvas, kx, ky, "L/R", "分类", badge_bg, is_light, badge_bg, txt_muted);
        let _ = draw_keycap_hint(canvas, kx, ky, "ST", "退出", badge_bg, is_light, badge_bg, txt_muted);

        // Subtle current theme badge on bottom right
        let t_label = format!("{}", theme.name);
        let tw = canvas.measure_text(14, &t_label);
        canvas.draw_text(SCREEN_W as i32 - 40 - tw, 735, 14, txt_muted, tw + 8, &t_label);
    }

    // 5. Platform Grid Overlay
    if state.show_grid {
        render_platform_grid(
            canvas,
            state,
            card_bg,
            surface,
            txt_main,
            txt_muted,
            hairline,
            theme.shadow_strength,
            theme.card_radius,
            is_light,
        );
    }
}

fn render_status_cluster(
    canvas: &mut Canvas,
    sys: &SystemStatus,
    txt_main: u32,
    txt_muted: u32,
    accent: u32,
) {
    let mut rx = SCREEN_W as i32 - 36;

    // Clock
    let tw = canvas.measure_text(17, &sys.time_str);
    rx -= tw;
    canvas.draw_text(rx, 21, 17, txt_main, tw + 6, &sys.time_str);
    rx -= 20;

    // Battery icon + %
    if let Some(pct) = sys.battery_pct {
        let pct_s = format!("{pct}%");
        let pw = canvas.measure_text(15, &pct_s);
        rx -= pw;
        canvas.draw_text(rx, 22, 15, txt_muted, pw + 6, &pct_s);
        rx -= 34;

        let bx = rx;
        let by = 22;
        canvas.stroke_round_rect(bx, by, 26, 15, 3, txt_muted);
        canvas.fill_rect(bx + 26, by + 4, 2, 7, txt_muted);
        let fill_w = ((pct as i32 * 20) / 100).clamp(2, 20);
        let fill_col = if sys.charging {
            accent
        } else if pct <= 15 {
            0xFFEF_4444
        } else {
            txt_main
        };
        canvas.fill_round_rect(bx + 3, by + 3, fill_w, 9, 2, fill_col);
        rx -= 18;
    }

    // Minimal Wi-Fi indicator (3 vertical signal bars)
    let wifi_col = if sys.wifi_up { accent } else { with_alpha(txt_muted, 90) };
    canvas.fill_round_rect(rx - 14, 31, 3, 6, 1, wifi_col);
    canvas.fill_round_rect(rx - 9, 27, 3, 10, 1, wifi_col);
    canvas.fill_round_rect(rx - 4, 22, 3, 15, 1, wifi_col);
}

#[allow(clippy::too_many_arguments)]
fn draw_keycap_hint(
    canvas: &mut Canvas,
    x: i32,
    cy: i32,
    key: &str,
    label: &str,
    cap_bg: u32,
    is_light: bool,
    neutral_bg: u32,
    txt_muted: u32,
) -> i32 {
    let is_accent = cap_bg != neutral_bg;
    let kw = if key.len() <= 1 { 24 } else { 36 };
    let cap_txt = if is_accent {
        0xFF0A_0D12
    } else if is_light {
        0xFF1E_2430
    } else {
        0xFFE6_ECF8
    };
    canvas.fill_round_rect(x, cy - 12, kw, 24, 12, cap_bg);
    canvas.draw_text_centered(x + kw / 2, cy - 8, 13, cap_txt, kw, key);

    let lw = canvas.measure_text(15, label);
    canvas.draw_text(x + kw + 8, cy - 8, 15, txt_muted, lw + 6, label);
    x + kw + 8 + lw + 24
}

/// Procedural linkSlot-inspired tactile media silhouette (zero external art needed).
#[allow(clippy::too_many_arguments)]
fn render_tactile_media(
    canvas: &mut Canvas,
    platform: &PlatformDef,
    title: &str,
    accent: u32,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_muted: u32,
    hairline: u32,
    shadow_strength: f32,
    is_light: bool,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    let cx = x + w / 2;
    let cy = y + h / 2;

    match platform.media_type {
        MediaType::Cart => {
            let cw = 276;
            let ch = 336;
            let ox = cx - cw / 2;
            let oy = cy - ch / 2;
            canvas.draw_drop_shadow(ox, oy, cw, ch, 18, shadow_strength);
            canvas.fill_round_rect(ox, oy, cw, ch, 18, card_bg);
            canvas.stroke_round_rect(ox, oy, cw, ch, 18, hairline);

            // Molded top grip ridges (linkSlot tactile cue)
            for i in 0..3 {
                canvas.fill_round_rect(ox + 26, oy + 16 + i * 9, cw - 52, 3, 1, with_alpha(txt_muted, 55));
            }
            // Recessed artwork label
            let lx = ox + 22;
            let ly = oy + 52;
            let lw = cw - 44;
            let lh = 204;
            canvas.fill_round_rect(lx, ly, lw, lh, 12, surface);
            canvas.fill_round_rect(lx, ly, lw, 6, 3, accent);
            canvas.stroke_round_rect(lx, ly, lw, lh, 12, hairline);
            canvas.draw_text_centered(cx, ly + 74, 22, txt_main, lw - 28, title);
            canvas.draw_text_centered(cx, ly + 114, 15, txt_muted, lw - 28, &platform.name);

            // Bottom subtle alignment notch
            canvas.fill_round_rect(cx - 26, oy + ch - 26, 52, 8, 4, with_alpha(accent, 170));
        }
        MediaType::Disc => {
            let r = 166;
            canvas.draw_drop_shadow(cx - r, cy - r, r * 2, r * 2, r, shadow_strength);
            canvas.fill_circle(cx, cy, r, card_bg);
            canvas.stroke_circle(cx, cy, r, hairline);
            // Subtle accent outer ring
            canvas.stroke_circle(cx, cy, r - 8, with_alpha(accent, 140));
            // Inner translucent hub + spindle hole
            canvas.fill_circle(cx, cy, 48, surface);
            canvas.stroke_circle(cx, cy, 48, hairline);
            canvas.fill_circle(cx, cy, 22, if is_light { 0xFFE6_E1D6 } else { 0xFF0A_0C11 });
            canvas.stroke_circle(cx, cy, 22, hairline);

            canvas.draw_text_centered(cx, cy - 108, 17, accent, 220, &platform.name);
            canvas.draw_text_centered(cx, cy + 78, 20, txt_main, 230, title);
        }
        MediaType::Arcade => {
            let cw = 368;
            let ch = 286;
            let ox = cx - cw / 2;
            let oy = cy - ch / 2;
            canvas.draw_drop_shadow(ox, oy, cw, ch, 18, shadow_strength);
            canvas.fill_round_rect(ox, oy, cw, ch, 18, card_bg);
            canvas.stroke_round_rect(ox, oy, cw, ch, 18, hairline);

            // Top marquee stripe
            canvas.fill_round_rect(ox + 20, oy + 18, cw - 40, 26, 8, with_alpha(accent, 210));
            canvas.draw_text_centered(cx, oy + 23, 14, 0xFF0A_0D12, cw - 60, &platform.name);

            // Recessed CRT screen frame
            let sx = ox + 24;
            let sy = oy + 58;
            let sw = cw - 48;
            let sh = 198;
            canvas.fill_round_rect(sx, sy, sw, sh, 12, surface);
            canvas.stroke_round_rect(sx, sy, sw, sh, 12, hairline);
            canvas.draw_text_centered(cx, sy + 82, 24, txt_main, sw - 32, title);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_platform_grid(
    canvas: &mut Canvas,
    state: &AppState,
    card_bg: u32,
    surface: u32,
    txt_main: u32,
    txt_muted: u32,
    hairline: u32,
    shadow_strength: f32,
    card_radius: i32,
    is_light: bool,
) {
    let scrim = if is_light { 0xC8F0_ECE4 } else { 0xD407_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mx = 56;
    let my = 58;
    let mw = 912;
    let mh = 652;
    canvas.draw_drop_shadow(mx, my, mw, mh, card_radius, shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, card_radius, card_bg);
    canvas.stroke_round_rect(mx, my, mw, mh, card_radius, hairline);

    canvas.draw_text(mx + 32, my + 24, 24, txt_main, 300, "选择平台");
    let items = state.grid_platforms();
    let count_hint = format!("{} 个平台  ·  A 确认  ·  B/Y 关闭", items.len());
    let hw = canvas.measure_text(15, &count_hint);
    canvas.draw_text(mx + mw - 32 - hw, my + 30, 15, txt_muted, hw + 8, &count_hint);

    let cols = 4;
    let card_w = 200;
    let card_h = 84;
    let gap = 16;
    let start_x = mx + 32;
    let start_y = my + 78;

    let page_offset = (state.grid_idx / 20) * 20;
    for (slot, plat) in items.iter().skip(page_offset).take(20).enumerate() {
        let abs_idx = page_offset + slot;
        let col = (slot % cols) as i32;
        let row = (slot / cols) as i32;
        let cx = start_x + col * (card_w + gap);
        let cy = start_y + row * (card_h + gap);
        let selected = abs_idx == state.grid_idx;
        let pcol = parse_hex_color(&plat.theme_color, 0xFF38_BDF8);

        let fill = if selected { pcol } else { surface };
        canvas.fill_round_rect(cx, cy, card_w, card_h, 12, fill);
        if !selected {
            canvas.stroke_round_rect(cx, cy, card_w, card_h, 12, hairline);
            canvas.fill_round_rect(cx + 8, cy + 18, 4, card_h - 36, 2, pcol);
        }
        canvas.draw_text(
            cx + 22,
            cy + 20,
            17,
            if selected { 0xFF0A_0D12 } else { txt_main },
            card_w - 30,
            &plat.name,
        );
        canvas.draw_text(
            cx + 22,
            cy + 48,
            14,
            if selected { 0xFF1A_202C } else { txt_muted },
            card_w - 30,
            &plat.rom_dir,
        );
    }
}
