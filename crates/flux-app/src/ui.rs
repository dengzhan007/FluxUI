use crate::canvas::{Canvas, DecodedImage, SCREEN_H, SCREEN_W, load_png, parse_hex_color};
use crate::sdl2::{InputAction, SdlVideo};
use flux_core::{
    MediaType, NoopLaunchHook, PlatformCatalog, PlatformCategory, PlatformDef, PlatformLibrary,
    build_launch_plan, execute_launch_plan, scan_library,
};
use flux_led::LedClient;
use flux_mod::ThemeScheme;
use std::collections::HashMap;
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
            Self::CartConsole => "卡带主机",
            Self::DiscConsole => "光盘主机",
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

struct AppState {
    catalog: PlatformCatalog,
    libraries: Vec<PlatformLibrary>,
    games_dir: PathBuf,
    cat_idx: usize,
    platform_idx: usize,
    game_idx: usize,
    show_grid: bool,
    grid_idx: usize,
    cover_cache: HashMap<PathBuf, Option<DecodedImage>>,
    status_msg: Option<String>,
}

impl AppState {
    fn new(catalog: PlatformCatalog, games_dir: PathBuf) -> Self {
        let libraries = scan_library(&catalog, &games_dir);
        Self {
            catalog,
            libraries,
            games_dir,
            cat_idx: 0,
            platform_idx: 0,
            game_idx: 0,
            show_grid: false,
            grid_idx: 0,
            cover_cache: HashMap::new(),
            status_msg: None,
        }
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
            ("#38BDF8", "cyan")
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
    let theme = ThemeScheme::default();
    let led = LedClient::from_env();
    let mut state = AppState::new(catalog, games_dir);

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

        if dirty_frames > 0 {
            render_frame(&mut canvas, &mut state, &theme, 0.0);
            sdl.present(&canvas.pixels)?;
            dirty_frames -= 1;
        }

        let actions = sdl.poll_actions(&mut axis_state);
        for action in actions {
            dirty_frames = 2;
            state.status_msg = None;

            if state.show_grid {
                let grid_items = state.grid_platforms();
                let count = grid_items.len();
                match action {
                    InputAction::Back | InputAction::PlatformMenu => state.show_grid = false,
                    InputAction::Exit => {
                        led.restore();
                        return Ok(());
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
                        } else {
                            state.status_msg = Some(format!("{} 目录暂无 ROM", chosen_id.to_uppercase()));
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
                InputAction::PlatformMenu => {
                    state.show_grid = true;
                    state.grid_idx = state.platform_idx.min(state.grid_platforms().len().saturating_sub(1));
                }
                InputAction::PrevCat => {
                    state.cat_idx = if state.cat_idx == 0 {
                        CategoryTab::ALL.len() - 1
                    } else {
                        state.cat_idx - 1
                    };
                    state.platform_idx = 0;
                    state.game_idx = 0;
                    let lcol = state.active_platform_color().1.to_string();
                    set_led(&lcol, &mut last_led, &mut led_pulse_until);
                }
                InputAction::NextCat => {
                    state.cat_idx = (state.cat_idx + 1) % CategoryTab::ALL.len();
                    state.platform_idx = 0;
                    state.game_idx = 0;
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
                        let lcol = state.active_platform_color().1.to_string();
                        set_led(&lcol, &mut last_led, &mut led_pulse_until);
                    }
                }
                InputAction::Right => {
                    let count = state.filtered_libraries().len();
                    if count > 0 {
                        state.platform_idx = (state.platform_idx + 1) % count;
                        state.game_idx = 0;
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
                        }
                    }
                }
                InputAction::Down => {
                    if let Some(lib) = state.active_library() {
                        let count = lib.games.len();
                        if count > 0 {
                            state.game_idx = (state.game_idx + 1) % count;
                        }
                    }
                }
                InputAction::Confirm => {
                    if let Some(lib) = state.active_library() {
                        if let Some(game) = lib.games.get(state.game_idx) {
                            let plan = build_launch_plan(&lib.platform, game);
                            led.beat(4, &plan.led_color);
                            for step in 1..=10 {
                                render_frame(&mut canvas, &mut state, &theme, step as f32 / 10.0);
                                let _ = sdl.present(&canvas.pixels);
                                sdl.delay(25);
                            }
                            drop(sdl);
                            let res = execute_launch_plan(&plan, &NoopLaunchHook);
                            sdl = SdlVideo::open("FluxUI", SCREEN_W as i32, SCREEN_H as i32)?;
                            let lcol = state.active_platform_color().1.to_string();
                            set_led(&lcol, &mut last_led, &mut led_pulse_until);
                            if let Err(err) = res {
                                state.status_msg = Some(format!("启动失败: {err}"));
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

fn render_frame(canvas: &mut Canvas, state: &mut AppState, theme: &ThemeScheme, launch_anim: f32) {
    let bg_top = parse_hex_color(&theme.bg_color, 0xFF0F_1117);
    let panel = parse_hex_color(&theme.panel_color, 0xFF18_1C26);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF3_F5F9);
    let txt_muted = parse_hex_color(&theme.text_muted, 0xFF95_A0B5);
    let (accent_hex, _) = state.active_platform_color();
    let accent = parse_hex_color(accent_hex, 0xFF38_BDF8);

    canvas.clear_gradient(bg_top, 0xFF09_0B10);
    // Subtle top accent glow bar
    canvas.fill_rect(0, 0, SCREEN_W as i32, 4, accent);

    // Top bar (64px)
    canvas.fill_rect(0, 4, SCREEN_W as i32, 60, 0xCC12_151E);
    canvas.fill_round_rect(24, 14, 108, 38, 10, accent);
    canvas.draw_text(40, 21, 22, 0xFF0B_0E14, 90, "FluxUI");

    let mut tab_x = 152;
    for (idx, tab) in CategoryTab::ALL.iter().enumerate() {
        let active = idx == state.cat_idx;
        let tw = 128;
        if active {
            canvas.fill_round_rect(tab_x, 16, tw, 34, 8, 0x44FF_FFFF);
        }
        canvas.draw_text(
            tab_x + 12,
            22,
            19,
            if active { txt_main } else { txt_muted },
            tw - 16,
            tab.label(),
        );
        tab_x += tw + 8;
    }

    let summary = format!("{} 平台", state.libraries.len());
    canvas.draw_text(880, 22, 18, txt_muted, 120, &summary);

    // Main split panels
    canvas.fill_round_rect(24, 82, 464, 622, 16, panel);
    canvas.fill_round_rect(508, 82, 492, 622, 16, panel);

    let filtered_count = state.filtered_libraries().len();
    if let Some(lib) = state.active_library().cloned() {
        // Platform header inside left panel
        canvas.fill_round_rect(40, 98, 432, 44, 10, 0x22FF_FFFF);
        canvas.fill_rect(40, 106, 6, 28, accent);
        let plat_title = format!(
            "{}  ({}/{})",
            lib.platform.name,
            state.platform_idx + 1,
            filtered_count
        );
        canvas.draw_text(58, 108, 22, txt_main, 396, &plat_title);

        // Scrollable game list (11 visible rows)
        let visible = 11usize;
        let start = state.game_idx.saturating_sub(visible / 2);
        let end = (start + visible).min(lib.games.len());
        let mut ry = 158;
        for idx in start..end {
            let game = &lib.games[idx];
            let selected = idx == state.game_idx;
            if selected {
                canvas.fill_round_rect(38, ry, 436, 44, 10, accent);
            }
            let title_col = if selected { 0xFF0A_0D12 } else { txt_main };
            let mut label = game.title.clone();
            if game.disc_paths.len() > 1 {
                label = format!("{}  [{}CD]", label, game.disc_paths.len());
            }
            canvas.draw_text(54, ry + 10, 20, title_col, 404, &label);
            ry += 48;
        }

        // Right panel: Cover card + metadata
        if let Some(game) = lib.games.get(state.game_idx).cloned() {
            let anim_dy = match lib.platform.media_type {
                MediaType::Cart => (launch_anim * 60.0) as i32,
                MediaType::Disc => -(launch_anim * 40.0) as i32,
                MediaType::Arcade => (launch_anim * 30.0) as i32,
            };
            canvas.fill_round_rect(544, 110 + anim_dy, 420, 380, 16, 0xFF0E_1118);

            let cover_img = game
                .cover_path
                .as_ref()
                .and_then(|p| state.get_cover(p))
                .map(|img| img as *const DecodedImage);
            if let Some(ptr) = cover_img {
                // SAFETY: `ptr` borrows from `state.cover_cache` which is immutable here.
                let img = unsafe { &*ptr };
                canvas.draw_image_fit(img, 560, 124 + anim_dy, 388, 352);
            } else {
                render_media_placeholder(canvas, &lib.platform, &game.title, accent, 560, 124 + anim_dy);
            }

            canvas.draw_text(544, 514, 24, txt_main, 428, &game.title);
            let media_tag = match lib.platform.media_type {
                MediaType::Cart => "卡带介质",
                MediaType::Disc => "光盘介质",
                MediaType::Arcade => "街机/移植",
            };
            let meta_line = format!("{}  ·  {}  ·  {}", lib.platform.name, media_tag, lib.platform.core);
            canvas.draw_text(544, 554, 18, txt_muted, 428, &meta_line);

            let rom_name = game
                .rom_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            canvas.draw_text(544, 588, 16, txt_muted, 428, rom_name);
        }
    } else {
        // Polished empty-state onboarding screen
        canvas.draw_text(56, 130, 26, txt_main, 400, "尚未检测到游戏 ROM");
        let hint_path = format!("目录: {}", state.games_dir.display());
        canvas.draw_text(56, 182, 18, txt_muted, 400, &hint_path);
        canvas.draw_text(56, 224, 18, txt_muted, 400, "支持 GB / GBA / FC / SFC / MD / PS / DC / Ports 等");
        canvas.draw_text(56, 264, 18, accent, 400, "按 Y / Select 可预览全部 22 个已配置平台");
        canvas.draw_text(56, 304, 18, txt_muted, 400, "按 Start 退出并返回 BaseOS 诊断页");

        canvas.fill_round_rect(544, 120, 420, 360, 16, 0xFF0E_1118);
        canvas.draw_text(630, 260, 34, accent, 300, "FluxUI Ready");
        canvas.draw_text(606, 315, 18, txt_muted, 330, "1024×768 · RK3562 KMSDRM · UART1 LED");
    }

    if let Some(msg) = &state.status_msg {
        canvas.fill_round_rect(260, 650, 504, 40, 10, 0xEEB9_1C1C);
        canvas.draw_text(280, 660, 18, txt_main, 464, msg);
    }

    // Bottom key-hint bar
    canvas.fill_rect(0, 720, SCREEN_W as i32, 48, 0xEE0B_0D13);
    canvas.draw_text(
        32,
        733,
        18,
        txt_muted,
        960,
        "A 启动    B 返回    Y/Select 平台网格    左右 切平台    L1/R1 切分类    Start 退出",
    );

    if state.show_grid {
        render_platform_grid(canvas, state, txt_main, txt_muted);
    }
}

fn render_media_placeholder(
    canvas: &mut Canvas,
    platform: &PlatformDef,
    title: &str,
    accent: u32,
    x: i32,
    y: i32,
) {
    match platform.media_type {
        MediaType::Cart => {
            canvas.fill_round_rect(x + 64, y + 16, 260, 320, 18, accent);
            canvas.fill_round_rect(x + 88, y + 48, 212, 180, 10, 0xFF14_1822);
            canvas.draw_text(x + 104, y + 122, 22, 0xFFF3_F5F9, 180, title);
            canvas.draw_text(x + 104, y + 266, 20, 0xFF0B_0E14, 180, &platform.name);
        }
        MediaType::Disc => {
            canvas.fill_round_rect(x + 34, y + 16, 320, 320, 160, accent);
            canvas.fill_round_rect(x + 154, y + 136, 80, 80, 40, 0xFF0E_1118);
            canvas.draw_text(x + 74, y + 72, 22, 0xFF0B_0E14, 240, &platform.name);
            canvas.draw_text(x + 74, y + 258, 18, 0xFF0B_0E14, 240, title);
        }
        MediaType::Arcade => {
            canvas.fill_round_rect(x + 20, y + 40, 348, 260, 16, accent);
            canvas.fill_round_rect(x + 36, y + 56, 316, 176, 10, 0xFF10_131B);
            canvas.draw_text(x + 54, y + 130, 24, 0xFFF3_F5F9, 280, title);
            canvas.draw_text(x + 54, y + 252, 20, 0xFF0B_0E14, 280, &platform.name);
        }
    }
}

fn render_platform_grid(canvas: &mut Canvas, state: &AppState, txt_main: u32, txt_muted: u32) {
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, 0xD808_0A10);
    canvas.fill_round_rect(62, 64, 900, 640, 20, 0xFF16_1A24);
    canvas.draw_text(94, 88, 26, txt_main, 400, "选择平台");
    canvas.draw_text(670, 94, 18, txt_muted, 260, "A 确认   ·   B/Y 关闭");

    let items = state.grid_platforms();
    let cols = 4;
    let card_w = 198;
    let card_h = 84;
    let gap = 14;
    let start_x = 94;
    let start_y = 140;

    let page_offset = (state.grid_idx / 20) * 20;
    for (slot, plat) in items.iter().skip(page_offset).take(20).enumerate() {
        let abs_idx = page_offset + slot;
        let col = (slot % cols) as i32;
        let row = (slot / cols) as i32;
        let cx = start_x + col * (card_w + gap);
        let cy = start_y + row * (card_h + gap);
        let selected = abs_idx == state.grid_idx;
        let pcol = parse_hex_color(&plat.theme_color, 0xFF38_BDF8);

        canvas.fill_round_rect(
            cx,
            cy,
            card_w,
            card_h,
            12,
            if selected { pcol } else { 0xFF20_2634 },
        );
        canvas.fill_rect(cx, cy + 16, 6, card_h - 32, pcol);
        canvas.draw_text(
            cx + 18,
            cy + 20,
            18,
            if selected { 0xFF0A_0D12 } else { txt_main },
            card_w - 28,
            &plat.name,
        );
        canvas.draw_text(
            cx + 18,
            cy + 48,
            15,
            if selected { 0xFF18_1C26 } else { txt_muted },
            card_w - 28,
            &plat.rom_dir,
        );
    }
}
