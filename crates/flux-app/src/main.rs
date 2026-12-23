mod canvas;
mod sdl2;
mod ui;

use flux_core::{PlatformCatalog, scan_library};
use flux_led::LedClient;
use flux_mod::ThemeScheme;
use flux_web::WebConfig;
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut platforms_path = PathBuf::from("config/platforms.toml");
    let mut games_dir = PathBuf::from(
        env::var("FLUXUI_GAMES_DIR").unwrap_or_else(|_| "/mnt/sdcard/Games".to_string()),
    );
    let mut list_platforms = false;
    let mut scan_only = false;
    let mut led_test = false;
    let mut no_audio = false;
    let mut dump_frame_dir: Option<PathBuf> = None;
    let mut smoke_core: Option<(String, PathBuf)> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--version" | "-V" => {
                println!("FluxUI {VERSION}");
                return ExitCode::SUCCESS;
            }
            "--platforms" => {
                if let Some(v) = args.get(i + 1) {
                    platforms_path = PathBuf::from(v);
                    i += 1;
                }
            }
            "--games" => {
                if let Some(v) = args.get(i + 1) {
                    games_dir = PathBuf::from(v);
                    i += 1;
                }
            }
            "--list-platforms" => list_platforms = true,
            "--scan" => scan_only = true,
            "--led-test" => led_test = true,
            "--no-audio" => no_audio = true,
            "--dump-frame" => {
                if let Some(v) = args.get(i + 1) {
                    dump_frame_dir = Some(PathBuf::from(v));
                    i += 1;
                } else {
                    eprintln!("--dump-frame requires a directory argument");
                    return ExitCode::from(2);
                }
            }
            "--smoke-core" => {
                if let (Some(c), Some(r)) = (args.get(i + 1), args.get(i + 2)) {
                    smoke_core = Some((c.clone(), PathBuf::from(r)));
                    i += 2;
                } else {
                    eprintln!("--smoke-core requires <core> <rom>");
                    return ExitCode::from(2);
                }
            }
            "--help" | "-h" => {
                print_help();
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown argument: {other}");
                print_help();
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let pkg_dir = env::var("BASEOS_PACKAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    let mods_roots = flux_mod::default_mods_roots(&pkg_dir);
    let mut overlay_dirs = vec![flux_core::default_platforms_overlay_dir()];
    overlay_dirs.extend(mods_roots);

    let catalog = match PlatformCatalog::load_with_overlays(&platforms_path, &overlay_dirs) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("FluxUI error: {err}");
            return ExitCode::from(1);
        }
    };

    if let Some((core_name, rom_path)) = smoke_core {
        let Some(core_path) = flux_libretro::resolve_core_path(&core_name) else {
            eprintln!("smoke-core: core not found: {core_name}");
            return ExitCode::from(1);
        };
        let sys_dir = PathBuf::from(env::var("FLUXUI_BIOS_DIR").unwrap_or_else(|_| "/mnt/sdcard/Bios".into()));
        let save_dir = PathBuf::from("/tmp/fluxui-smoke-saves");
        eprintln!("smoke-core: loading {} with {}", core_path.display(), rom_path.display());
        match flux_libretro::LibretroCore::load(&core_path, &rom_path, &sys_dir, &save_dir) {
            Ok(mut core) => {
                eprintln!(
                    "smoke-core: loaded '{}' fps={:.2} audio={:.1}Hz",
                    core.library_name(),
                    core.fps(),
                    core.sample_rate()
                );
                let total_frames: usize = env::var("FLUXUI_SMOKE_FRAMES")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .filter(|&n| n > 0 && n <= 3600)
                    .unwrap_or(180);
                let dump_dir = env::var_os("FLUXUI_SMOKE_DUMP_DIR")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from);
                if let Some(ref d) = dump_dir {
                    let _ = std::fs::create_dir_all(d);
                }
                let joy = flux_libretro::JoypadState::default();
                let mut sample_frames = vec![0usize, 59, 179, total_frames.saturating_sub(1)];
                if total_frames >= 360 {
                    sample_frames.push(359);
                }
                if total_frames >= 600 {
                    sample_frames.push(599);
                }
                sample_frames.sort_unstable();
                sample_frames.dedup();
                for f in 0..total_frames {
                    core.run_frame(&joy);
                    if sample_frames.contains(&f) {
                        let (w, h) = core.frame_size();
                        let pixels = core.frame_pixels();
                        let mut non_black = 0usize;
                        let mut non_white = 0usize;
                        let mut colors = std::collections::HashSet::new();
                        for &px in pixels {
                            let rgb = px & 0x00FF_FFFF;
                            if rgb != 0 {
                                non_black += 1;
                            }
                            if rgb != 0x00FF_FFFF {
                                non_white += 1;
                            }
                            colors.insert(rgb);
                        }
                        let unique_colors = colors.len();
                        let verdict = if unique_colors >= 8 && non_black > 0 && non_white > 0 {
                            "REAL_OUTPUT"
                        } else if non_black == 0 {
                            "BLACK_SCREEN"
                        } else if non_white == 0 {
                            "WHITE_SCREEN"
                        } else {
                            "LOW_COLOR_SCREEN"
                        };
                        eprintln!(
                            "smoke-core: frame {f} size={w}x{h} ar={:.4} rot={} unique_colors={unique_colors} non_black={non_black} non_white={non_white} verdict={verdict} shutdown={}",
                            core.aspect_ratio(),
                            core.rotation(),
                            core.shutdown_requested()
                        );
                        if let Some(ref d) = dump_dir {
                            if w > 0 && h > 0 && pixels.len() >= w * h {
                                let out_path = d.join(format!("frame_{f:04}.png"));
                                if let Ok(file) = std::fs::File::create(&out_path) {
                                    let mut enc = png::Encoder::new(
                                        std::io::BufWriter::new(file),
                                        w as u32,
                                        h as u32,
                                    );
                                    enc.set_color(png::ColorType::Rgba);
                                    enc.set_depth(png::BitDepth::Eight);
                                    if let Ok(mut writer) = enc.write_header() {
                                        let mut rgba = Vec::with_capacity(w * h * 4);
                                        for &px in &pixels[..w * h] {
                                            rgba.push(((px >> 16) & 0xFF) as u8);
                                            rgba.push(((px >> 8) & 0xFF) as u8);
                                            rgba.push((px & 0xFF) as u8);
                                            rgba.push(255);
                                        }
                                        let _ = writer.write_image_data(&rgba);
                                    }
                                }
                            }
                        }
                    }
                }
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("smoke-core: load error: {e}");
                return ExitCode::from(1);
            }
        }
    }

    if list_platforms {
        for p in &catalog.platforms {
            println!(
                "{:<8} {:<22} {:?} {:?} {:?} ({})",
                p.id, p.name, p.category, p.media_type, p.runner, p.rom_dir
            );
        }
        return ExitCode::SUCCESS;
    }

    if led_test {
        let led = LedClient::from_env();
        led.beat(4, "cyan");
        println!("sent LED beat test to baseos-ledd");
        return ExitCode::SUCCESS;
    }

    if scan_only {
        let libraries = scan_library(&catalog, &games_dir);
        let theme = ThemeScheme::default();
        let web = WebConfig::default();
        println!(
            "FluxUI {VERSION} ready | theme={} | web={}:{} | active_platforms={}/{}",
            theme.name,
            web.bind_addr,
            web.port,
            libraries.len(),
            catalog.platforms.len()
        );
        for lib in &libraries {
            println!(
                "  - {} [{}]: {} game(s)",
                lib.platform.name,
                lib.platform.id,
                lib.games.len()
            );
        }
        return ExitCode::SUCCESS;
    }

    if let Some(dir) = dump_frame_dir {
        match ui::dump_frames(catalog, &dir) {
            Ok(files) => {
                for f in files {
                    println!("dumped {}", f.display());
                }
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("FluxUI dump-frame error: {err}");
                return ExitCode::from(1);
            }
        }
    }

    let startup_prefs_path = env::var("FLUXUI_PREFS_PATH")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            games_dir
                .parent()
                .map(|p| p.join(".fluxui/user.toml"))
                .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/.fluxui/user.toml"))
        });
    flux_web::ops::syshealth::init_clock_on_startup(&startup_prefs_path);

    if let Err(err) = ui::run_ui(catalog, platforms_path, games_dir, !no_audio) {
        eprintln!("FluxUI UI error: {err}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

fn print_help() {
    println!(
        "FluxUI {VERSION}\n\
         Usage: fluxui [OPTIONS]\n\
           --platforms <PATH>   Path to platforms.toml (default: config/platforms.toml)\n\
           --games <DIR>        Root Games directory (default: $FLUXUI_GAMES_DIR or /mnt/sdcard/Games)\n\
           --list-platforms     Print all configured platforms and exit\n\
           --scan               Scan ROM library and print active platforms\n\
           --led-test           Send a beat pulse to /run/baseos-led.sock\n\
           --no-audio           Disable UI sound effects and BGM\n\
           --dump-frame <DIR>   Render headless 1024x768 PNG snapshots to DIR and exit\n\
           -V, --version        Print version"
    );
}
