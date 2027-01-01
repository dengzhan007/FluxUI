mod anim_bg;
mod canvas;
mod canvas_mt;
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
    ui::boot_fx::mark_process_start();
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
    let mut bench_hw: Option<(String, PathBuf)> = None;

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
            "--bench-hw" => {
                if let (Some(c), Some(r)) = (args.get(i + 1), args.get(i + 2)) {
                    bench_hw = Some((c.clone(), PathBuf::from(r)));
                    i += 2;
                } else {
                    eprintln!("--bench-hw requires <core> <rom>");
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

    let is_ui_launch = !list_platforms
        && !scan_only
        && !led_test
        && dump_frame_dir.is_none()
        && smoke_core.is_none()
        && bench_hw.is_none();
    if is_ui_launch {
        // Run Boot DVFS boost (CPU + GPU + DMC sysfs OPP/PLL transitions, ~40-65 ms)
        // on a background thread so `ui::run_ui()` enters immediately without stalling
        // `pre_ui`. `hwctrl::LAST_APPLIED_STATE` serializes this against later `Menu`
        // down-clocking after `first_render` + crossfade.
        if let Ok(handle) = std::thread::Builder::new()
            .name("boot-dvfs".to_string())
            .spawn(|| {
                ui::hwctrl::apply_perf_profile_for_context(
                    flux_mod::PerfProfile::Auto,
                    None,
                    ui::hwctrl::PerfContext::Boot,
                );
            })
        {
            ui::hwctrl::register_boot_dvfs_handle(handle);
        }
        if let Err(err) = ui::run_ui(platforms_path, games_dir, !no_audio) {
            eprintln!("FluxUI UI error: {err}");
            return ExitCode::from(1);
        }
        return ExitCode::SUCCESS;
    }

    let pkg_dir = env::var("FLUXOS_PACKAGE_DIR").or_else(|_| env::var("BASEOS_PACKAGE_DIR"))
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

    if let Some((core_name, rom_path)) = bench_hw {
        return run_bench_hw(&core_name, &rom_path);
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
        println!("sent LED beat test to fluxos-ledd");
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

    ExitCode::SUCCESS
}

fn run_bench_hw(core_name: &str, rom_path: &std::path::Path) -> ExitCode {
    let Some(core_path) = flux_libretro::resolve_core_path(core_name) else {
        eprintln!("bench-hw: core not found: {core_name}");
        return ExitCode::from(1);
    };
    let sys_dir = PathBuf::from(
        env::var("FLUXUI_BIOS_DIR").unwrap_or_else(|_| "/mnt/sdcard/Bios".into()),
    );
    let save_dir = PathBuf::from("/tmp/fluxui-bench-saves");
    let scale: u8 = env::var("FLUXUI_RENDER_SCALE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
        .clamp(1, 3);
    let swap_interval: i32 = env::var("FLUXUI_SWAP_INTERVAL")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let do_swap = env::var("FLUXUI_BENCH_SKIP_SWAP").as_deref() != Ok("1");
    let warmup: usize = env::var("FLUXUI_BENCH_WARMUP")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(90);
    let measure: usize = env::var("FLUXUI_BENCH_FRAMES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(180);
    let switch_scale_at: Option<(usize, u8)> = env::var("FLUXUI_BENCH_SWITCH_SCALE")
        .ok()
        .and_then(|s| s.parse::<u8>().ok())
        .map(|target| (warmup + measure / 2, target.clamp(1, 3)));
    let pace_fps = env::var("FLUXUI_BENCH_PACE").as_deref() == Ok("1");

    let mut sdl = match sdl2::SdlVideo::open("FluxUI Bench", 1024, 768) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("bench-hw: SdlVideo::open failed: {e}");
            return ExitCode::from(1);
        }
    };
    sdl.set_swap_interval(swap_interval);
    let hw_host = sdl.hw_render_host();
    let use_async_hw = env::var("FLUXUI_HW_ASYNC_PRESENT").as_deref() == Ok("1");

    eprintln!(
        "bench-hw: core={} rom={} scale={scale}x swap_interval={swap_interval} async_hw={use_async_hw} do_swap={do_swap} warmup={warmup} measure={measure} pace={pace_fps} opts='{}'",
        core_path.display(),
        rom_path.display(),
        env::var("FLUXUI_CORE_OPTS").unwrap_or_default()
    );
    let load_t0 = std::time::Instant::now();
    let mut core = match flux_libretro::LibretroCore::load_with_hw_and_scale(
        &core_path,
        rom_path,
        &sys_dir,
        &save_dir,
        Some(hw_host),
        scale,
    ) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("bench-hw: load error: {e}");
            return ExitCode::from(1);
        }
    };
    let load_ms = load_t0.elapsed().as_millis();
    if let Ok(state_path) = env::var("FLUXUI_BENCH_STATE") {
        if !state_path.trim().is_empty() {
            if core_name.to_ascii_lowercase().contains("yabasanshiro") {
                for _ in 0..3 {
                    core.run_frame(&flux_libretro::JoypadState::default());
                }
            }
            match std::fs::read(&state_path) {
                Ok(bytes) => {
                    let ok = core.unserialize(&bytes);
                    eprintln!(
                        "bench-hw: loaded state '{state_path}' ({} bytes) ok={ok}",
                        bytes.len()
                    );
                }
                Err(e) => eprintln!("bench-hw: failed to read state '{state_path}': {e}"),
            }
        }
    }
    let bench_filter = match env::var("FLUXUI_BENCH_FILTER")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "lcd3x" => flux_libretro::VideoFilter::Lcd3x,
        "scanline" => flux_libretro::VideoFilter::Scanline,
        "sharp" | "sharp_bilinear" => flux_libretro::VideoFilter::SharpBilinear,
        _ => flux_libretro::VideoFilter::None,
    };
    let fps = core.fps();
    let frame_dur = std::time::Duration::from_micros(((1_000_000.0 / fps).round() as u64).max(16_600));
    eprintln!(
        "bench-hw: loaded '{}' hw={} fps={:.2} load_ms={load_ms}ms",
        core.library_name(),
        core.is_hw_render(),
        fps
    );
    let mut hw_presenter = if core.is_hw_render() && use_async_hw {
        sdl.start_hw_async_presenter(1024, 768)
    } else {
        None
    };

    let joy = flux_libretro::JoypadState::default();
    let color = sdl2::DisplayColorUniforms::default();
    let mut core_us_sum: u64 = 0;
    let mut draw_us_sum: u64 = 0;
    let mut swap_us_sum: u64 = 0;
    let mut measured: u64 = 0;
    let mut last_hw_info: Option<flux_libretro::HwFrameInfo> = None;
    let mut measure_start = std::time::Instant::now();
    let mut next_frame = std::time::Instant::now();
    let total = warmup + measure;
    let mut probe_after_warmup: Option<(usize, usize)> = None;
    let mut probe_after_switch: Option<(usize, usize)> = None;

    for f in 0..total {
        if let Some((at_f, new_scale)) = switch_scale_at {
            if f == at_f {
                let needs_restart = core.set_render_scale(new_scale);
                eprintln!(
                    "bench-hw: mid-game switch_scale -> {new_scale}x at frame {f} (needs_restart={needs_restart})"
                );
            }
        }
        if f == warmup {
            measure_start = std::time::Instant::now();
            next_frame = measure_start;
        }
        let t0 = std::time::Instant::now();
        core.run_frame(&joy);
        let t1 = std::time::Instant::now();
        let (mut draw_us, mut swap_us) = (0u64, 0u64);
        if let Some(hw) = core.hw_render_frame() {
            last_hw_info = Some(hw);
            if let Some(ref mut hp) = hw_presenter {
                draw_us = hp.submit_frame(
                    hw,
                    core.aspect_ratio(),
                    flux_libretro::AspectMode::AspectFit,
                    bench_filter,
                    false,
                    false,
                    color,
                );
                swap_us = 0;
            } else if let Ok((d, s)) = sdl.present_hw_game_frame_timed(
                hw,
                core.aspect_ratio(),
                flux_libretro::AspectMode::AspectFit,
                bench_filter,
                false,
                false,
                color,
                do_swap,
            ) {
                draw_us = d;
                swap_us = s;
            }
            if hw_presenter.is_none() && f == warmup {
                probe_after_warmup = sdl.probe_backbuffer_stats();
            }
            if hw_presenter.is_none() {
                if let Some((at_f, _)) = switch_scale_at {
                    if f == at_f + 20 {
                        probe_after_switch = sdl.probe_backbuffer_stats();
                    }
                }
            }
        }
        if f >= warmup {
            core_us_sum += t1.duration_since(t0).as_micros() as u64;
            draw_us_sum += draw_us;
            swap_us_sum += swap_us;
            measured += 1;
        }
        if pace_fps {
            let proposed = next_frame + frame_dur;
            let now = std::time::Instant::now();
            if proposed > now {
                std::thread::sleep(proposed - now);
                next_frame = proposed;
            } else {
                next_frame = now;
            }
        }
    }
    let wall_s = measure_start.elapsed().as_secs_f64().max(0.001);
    let m = measured.max(1) as f64;
    let core_ms = core_us_sum as f64 / m / 1000.0;
    let draw_ms = draw_us_sum as f64 / m / 1000.0;
    let swap_ms = swap_us_sum as f64 / m / 1000.0;
    let submit_ms = draw_ms + swap_ms;
    let eff_fps = measured as f64 / wall_s;
    let mut hp_stats = (0u64, 0u64, 0u64);
    if let Some(hp) = hw_presenter.take() {
        hp_stats = hp.stats();
        hp.finish();
    }
    let probe_end = if core.is_hw_render() {
        sdl.probe_backbuffer_stats()
    } else {
        None
    };
    let (sw_w, sw_h) = core.frame_size();
    eprintln!(
        "bench-hw RESULT: core={core_name} scale={scale}x swap={swap_interval} async={} hw={} frames={measured} core_ms={core_ms:.2} draw_ms={draw_ms:.2} swap_ms={swap_ms:.2} submit_ms={submit_ms:.2} eff_fps={eff_fps:.2} present_swapped={} p_draw_us={} p_swap_us={} hw_info={last_hw_info:?} sw_size={sw_w}x{sw_h} probe_warmup={probe_after_warmup:?} probe_switch={probe_after_switch:?} probe_end={probe_end:?}",
        use_async_hw,
        core.is_hw_render(),
        hp_stats.0,
        hp_stats.1,
        hp_stats.2
    );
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
           --led-test           Send a beat pulse to /run/fluxos-led.sock\n\
           --no-audio           Disable UI sound effects and BGM\n\
           --dump-frame <DIR>   Render headless 1024x768 PNG snapshots to DIR and exit\n\
           -V, --version        Print version"
    );
}
