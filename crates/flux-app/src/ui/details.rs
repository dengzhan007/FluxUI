//! Game Detail modal: scrollable TXT synopsis, rich metadata, and looping local MP4 preview playback.
//!
//! MP4 decoding runs in a dedicated background thread piping raw RGBA frames from `ffmpeg`
//! (`-stream_loop -1 -an`) into a non-blocking double buffer, with clean child termination on `Drop`
//! and graceful fallback to cover art / tactile silhouette when `ffmpeg` or an `.mp4` is unavailable.

use super::guide::{decode_text_bytes, find_guide_files};
use super::silhouettes::render_tactile_media;
use super::state::AppState;
use crate::canvas::{Canvas, DecodedImage, SCREEN_H, SCREEN_W, parse_hex_color, with_alpha};
use flux_core::{GameEntry, MediaType, PlatformDef, format_play_duration};
use flux_mod::{ThemeScheme, ThemeVariant};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

#[allow(dead_code)]
const PREVIEW_W: usize = 384;
#[allow(dead_code)]
const PREVIEW_H: usize = 288;

#[allow(dead_code)]
pub fn default_videos_dir() -> PathBuf {
    std::env::var_os("FLUXUI_VIDEOS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Videos"))
}

#[allow(dead_code)]
pub fn default_docs_dir() -> PathBuf {
    std::env::var_os("FLUXUI_DOCS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Docs"))
}

/// Auto-discover a game's TXT description/synopsis file.
#[allow(dead_code)]
pub fn find_game_description_txt(platform_id: &str, rom_path: &Path) -> Option<PathBuf> {
    let stem = rom_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    if stem.is_empty() {
        return None;
    }
    let rom_dir = rom_path.parent().unwrap_or_else(|| Path::new("."));
    let docs_root = default_docs_dir();
    let plat_lower = platform_id.to_ascii_lowercase();
    let plat_upper = platform_id.to_ascii_uppercase();

    let candidates = [
        rom_dir.join(format!("{stem}.info.txt")),
        rom_dir.join(format!("{stem}.desc.txt")),
        rom_dir.join("Info").join(format!("{stem}.txt")),
        rom_dir.join("info").join(format!("{stem}.txt")),
        rom_dir.join("Descriptions").join(format!("{stem}.txt")),
        docs_root.join(&plat_lower).join(format!("{stem}.txt")),
        docs_root.join(&plat_upper).join(format!("{stem}.txt")),
        docs_root.join(format!("{stem}.txt")),
        PathBuf::from("/mnt/sdcard/Info")
            .join(&plat_lower)
            .join(format!("{stem}.txt")),
        PathBuf::from("/mnt/sdcard/Descriptions")
            .join(&plat_lower)
            .join(format!("{stem}.txt")),
        rom_dir.join(format!("{stem}.txt")),
    ];

    candidates.into_iter().find(|p| p.is_file())
}

/// Auto-discover a game's looping MP4 preview video.
#[allow(dead_code)]
pub fn find_game_preview_mp4(platform_id: &str, rom_path: &Path) -> Option<PathBuf> {
    let stem = rom_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    if stem.is_empty() {
        return None;
    }
    let rom_dir = rom_path.parent().unwrap_or_else(|| Path::new("."));
    let videos_root = default_videos_dir();
    let plat_lower = platform_id.to_ascii_lowercase();
    let plat_upper = platform_id.to_ascii_uppercase();

    let candidates = [
        rom_dir.join(format!("{stem}.mp4")),
        rom_dir.join(format!("{stem}.MP4")),
        rom_dir.join("Videos").join(format!("{stem}.mp4")),
        rom_dir.join("videos").join(format!("{stem}.mp4")),
        videos_root.join(&plat_lower).join(format!("{stem}.mp4")),
        videos_root.join(&plat_upper).join(format!("{stem}.mp4")),
        videos_root.join(format!("{stem}.mp4")),
    ];

    candidates.into_iter().find(|p| p.is_file())
}

pub struct Mp4PreviewPlayer {
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<std::process::Child>>>,
    frame: Arc<Mutex<Option<DecodedImage>>>,
    frame_seq: Arc<AtomicU64>,
    join: Option<thread::JoinHandle<()>>,
}

impl Mp4PreviewPlayer {
    #[allow(dead_code)]
    pub fn start(mp4_path: &Path) -> Option<Self> {
        if !mp4_path.is_file() {
            return None;
        }
        let vf = format!(
            "scale={PREVIEW_W}:{PREVIEW_H}:force_original_aspect_ratio=decrease,pad={PREVIEW_W}:{PREVIEW_H}:(ow-iw)/2:(oh-ih)/2:color=0x0a0d12"
        );
        let mut child = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-stream_loop",
                "-1",
                "-i",
            ])
            .arg(mp4_path)
            .args([
                "-an",
                "-vf",
                &vf,
                "-r",
                "20",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;

        let mut stdout = child.stdout.take()?;
        let child = Arc::new(Mutex::new(Some(child)));
        let child_bg = Arc::clone(&child);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let frame = Arc::new(Mutex::new(None::<DecodedImage>));
        let frame_bg = Arc::clone(&frame);
        let frame_seq = Arc::new(AtomicU64::new(0));
        let seq_bg = Arc::clone(&frame_seq);

        let join = thread::Builder::new()
            .name("fluxui-mp4-preview".into())
            .spawn(move || {
                let frame_bytes = PREVIEW_W * PREVIEW_H * 4;
                let mut buf = vec![0u8; frame_bytes];
                while !stop_bg.load(Ordering::Acquire) {
                    if stdout.read_exact(&mut buf).is_err() {
                        break;
                    }
                    let mut pixels = Vec::with_capacity(PREVIEW_W * PREVIEW_H);
                    for c in buf.chunks_exact(4) {
                        pixels.push(
                            0xFF00_0000
                                | ((c[0] as u32) << 16)
                                | ((c[1] as u32) << 8)
                                | c[2] as u32,
                        );
                    }
                    if let Ok(mut guard) = frame_bg.lock() {
                        *guard = Some(DecodedImage {
                            width: PREVIEW_W,
                            height: PREVIEW_H,
                            pixels,
                            is_opaque: true,
                        });
                    }
                    seq_bg.fetch_add(1, Ordering::Release);
                }
                if let Ok(mut guard) = child_bg.lock() {
                    if let Some(mut c) = guard.take() {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                }
            })
            .ok()?;

        Some(Self {
            stop,
            child,
            frame,
            frame_seq,
            join: Some(join),
        })
    }

    pub fn seq(&self) -> u64 {
        self.frame_seq.load(Ordering::Acquire)
    }

    pub fn latest_frame(&self) -> Option<DecodedImage> {
        self.frame.lock().ok().and_then(|g| g.clone())
    }
}

impl Drop for Mp4PreviewPlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Kill ffmpeg before joining so a stalled `stdout.read_exact` receives EOF immediately.
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut c) = guard.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[allow(dead_code)]
fn format_rom_size(path: &Path) -> String {
    let Ok(meta) = fs::metadata(path) else {
        return "--".to_string();
    };
    let bytes = meta.len();
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", (bytes + 512) / 1024)
    } else {
        format!("{bytes} B")
    }
}

pub struct GameDetailState {
    pub platform: PlatformDef,
    pub game: GameEntry,
    pub description: String,
    pub has_custom_description: bool,
    pub scroll_line: usize,
    pub guide_files: Vec<PathBuf>,
    pub file_size_label: String,
    #[allow(dead_code)]
    pub mp4_path: Option<PathBuf>,
    pub video_player: Option<Mp4PreviewPlayer>,
    pub last_video_seq: u64,
    wrapped_desc: Vec<String>,
    wrap_width: i32,
}

impl GameDetailState {
    #[allow(dead_code)]
    pub fn open(platform: PlatformDef, game: GameEntry) -> Self {
        let desc_path = find_game_description_txt(&platform.id, &game.rom_path);
        let (description, has_custom_description) = if let Some(dp) = desc_path {
            match fs::read(&dp) {
                Ok(bytes) => {
                    let txt = decode_text_bytes(&bytes)
                        .replace("\r\n", "\n")
                        .replace('\r', "\n")
                        .trim()
                        .to_string();
                    if txt.is_empty() {
                        (default_missing_desc_hint(&platform.id, &game.rom_path), false)
                    } else {
                        (txt, true)
                    }
                }
                Err(_) => (default_missing_desc_hint(&platform.id, &game.rom_path), false),
            }
        } else {
            (default_missing_desc_hint(&platform.id, &game.rom_path), false)
        };

        let guide_files = find_guide_files(&platform.id, &game.rom_path);
        let file_size_label = format_rom_size(&game.rom_path);
        let mp4_path = find_game_preview_mp4(&platform.id, &game.rom_path);
        let video_player = mp4_path.as_deref().and_then(Mp4PreviewPlayer::start);

        Self {
            platform,
            game,
            description,
            has_custom_description,
            scroll_line: 0,
            guide_files,
            file_size_label,
            mp4_path,
            video_player,
            last_video_seq: 0,
            wrapped_desc: Vec::new(),
            wrap_width: 0,
        }
    }

    /// Returns `true` if a fresh MP4 video frame has arrived since the last render.
    pub fn poll_video_frame(&mut self) -> bool {
        if let Some(ref player) = self.video_player {
            let seq = player.seq();
            if seq != self.last_video_seq {
                self.last_video_seq = seq;
                return true;
            }
        }
        false
    }

    pub fn scroll_up(&mut self) {
        self.scroll_line = self.scroll_line.saturating_sub(1);
    }

    pub fn scroll_down(&mut self) {
        let max_s = self.wrapped_desc.len().saturating_sub(1);
        if self.scroll_line < max_s {
            self.scroll_line += 1;
        }
    }

    fn ensure_wrapped(&mut self, canvas: &mut Canvas, font_sz: u16, max_w: i32) {
        if self.wrap_width == max_w && !self.wrapped_desc.is_empty() {
            return;
        }
        let mut out = Vec::new();
        for para in self.description.lines() {
            let t = para.trim_end();
            if t.is_empty() {
                out.push(String::new());
            } else {
                let w = canvas.wrap_text_lines(font_sz, max_w, 400, t);
                if w.is_empty() {
                    out.push(String::new());
                } else {
                    out.extend(w);
                }
            }
        }
        self.wrapped_desc = out;
        self.wrap_width = max_w;
    }
}

#[allow(dead_code)]
fn default_missing_desc_hint(platform_id: &str, rom_path: &Path) -> String {
    let stem = rom_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("游戏名");
    format!(
        "暂无该游戏的文字简介。\n\n可将 UTF-8 / GBK 文本简介放入以下任一位置自动识别：\n• /mnt/sdcard/Docs/{platform_id}/{stem}.txt\n• ROM 同目录 {stem}.info.txt 或 {stem}.txt\n\n可将演示视频放入以下位置自动循环预览：\n• /mnt/sdcard/Videos/{platform_id}/{stem}.mp4\n• ROM 同目录 Videos/{stem}.mp4 或 {stem}.mp4"
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_game_detail_modal(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    state: &mut AppState,
    accent: u32,
) {
    let Some(mut detail) = state.game_detail.take() else {
        return;
    };

    let is_light = theme.variant == ThemeVariant::Light;
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let badge_bg = parse_hex_color(&theme.badge_bg, 0xFF23_2A39);
    let badge_txt = parse_hex_color(&theme.badge_text, 0xFFDC_E4F2);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_subtle = if is_light { 0xFF4B_5563 } else { 0xFF9B_A5B7 };
    let divider = parse_hex_color(&theme.divider_color, 0xFF26_2E3F);
    let hairline = with_alpha(
        if is_light { 0x0000_0000 } else { 0x00FF_FFFF },
        (theme.hairline_alpha.clamp(0.0, 1.0) * 255.0) as u8,
    );

    let scrim = if is_light { 0xCCF0_ECE4 } else { 0xDC07_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mw = 944;
    let mh = 668;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, card_bg);
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    // Header
    let title_sz = theme.scaled_font(28);
    let sub_sz = theme.scaled_font(17);
    let rom_str = detail.game.rom_path.to_string_lossy().into_owned();
    let play_meta = state.play_stats.get(&rom_str).cloned();
    let is_fav = play_meta.as_ref().is_some_and(|m| m.favorite);
    let title_text = if is_fav {
        format!("★ {}", detail.game.title)
    } else {
        detail.game.title.clone()
    };
    canvas.draw_text_ellipsis(mx + 28, my + 18, title_sz, txt_main, mw - 180, &title_text);

    let plat_badge = detail.platform.id.to_uppercase();
    let pbw = canvas.measure_text(sub_sz, &plat_badge) + 22;
    canvas.fill_round_rect(mx + mw - 28 - pbw, my + 20, pbw, 30, 8, with_alpha(accent, 42));
    canvas.stroke_round_rect(mx + mw - 28 - pbw, my + 20, pbw, 30, 8, with_alpha(accent, 180));
    canvas.draw_text_centered(
        mx + mw - 28 - pbw / 2,
        my + 20 + (30 - sub_sz as i32) / 2,
        sub_sz,
        accent,
        pbw - 8,
        &plat_badge,
    );
    canvas.fill_rect(mx + 28, my + 62, mw - 56, 1, with_alpha(divider, 160));

    // Left Column: Video preview (or cover art / tactile silhouette) + metadata
    let lx = mx + 28;
    let ly = my + 78;
    let lw = 384;
    let media_h = 288;
    canvas.fill_round_rect(lx, ly, lw, media_h, 12, 0xFF0A_0D12);
    canvas.stroke_round_rect(lx, ly, lw, media_h, 12, hairline);

    let video_frame = detail.video_player.as_ref().and_then(|p| p.latest_frame());
    if let Some(vf) = video_frame {
        canvas.draw_image_fit(&vf, lx, ly, lw, media_h);
        // Live MP4 badge
        let badge_w = 104;
        canvas.fill_round_rect(lx + 10, ly + 10, badge_w, 26, 7, 0xCC0A_0D12);
        canvas.stroke_round_rect(lx + 10, ly + 10, badge_w, 26, 7, with_alpha(accent, 190));
        canvas.draw_text_centered(
            lx + 10 + badge_w / 2,
            ly + 14,
            theme.scaled_font(14),
            accent,
            badge_w - 8,
            "▶ MP4 预览",
        );
    } else if let Some(cp) = detail.game.cover_path.clone() {
        if let Some(img) = state.get_cover(&cp) {
            let img_clone = img.clone();
            canvas.draw_image_fit(&img_clone, lx + 8, ly + 8, lw - 16, media_h - 16);
        }
    } else {
        render_tactile_media(
            canvas,
            theme,
            &detail.platform,
            &detail.game.title,
            accent,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            hairline,
            theme.shadow_strength,
            is_light,
            lx,
            ly,
            lw,
            media_h,
        );
    }

    // Metadata rows below media box
    let meta_y = ly + media_h + 18;
    let media_tag = match detail.platform.media_type {
        MediaType::Cart => "卡带",
        MediaType::Disc => "光盘",
        MediaType::Arcade => "街机",
    };
    let core_lbl = state.active_game_core_label(&detail.platform, &detail.game.rom_path);
    let play_dur = play_meta
        .as_ref()
        .map(|m| format_play_duration(m.play_seconds))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "尚未游玩".to_string());
    let guide_lbl = if detail.guide_files.is_empty() {
        "未发现攻略".to_string()
    } else {
        format!("{} 份攻略 (按 Y 阅读)", detail.guide_files.len())
    };
    let remap_cnt = state
        .user_prefs
        .effective_control_profile(&rom_str)
        .custom_count();
    let remap_lbl = if remap_cnt > 0 {
        format!("已自定义 ({remap_cnt} 项)")
    } else {
        "默认映射".to_string()
    };

    let meta_rows = [
        ("平台 / 介质", format!("{} · {}", detail.platform.name, media_tag)),
        ("激活核心", core_lbl),
        ("文件大小", detail.file_size_label.clone()),
        ("累计游玩", play_dur),
        ("按键配置", remap_lbl),
        ("游戏攻略", guide_lbl),
    ];

    let mk_sz = theme.scaled_font(16);
    for (i, (k, v)) in meta_rows.iter().enumerate() {
        let ry = meta_y + i as i32 * 34;
        canvas.fill_round_rect(lx, ry, lw, 28, 7, with_alpha(surface, 170));
        canvas.draw_text(lx + 10, ry + 5, mk_sz, txt_subtle, 100, k);
        let vw = canvas.measure_text(mk_sz, v).min(lw - 120);
        let vcol = if i == 5 && !detail.guide_files.is_empty() {
            accent
        } else {
            badge_txt
        };
        canvas.draw_text_ellipsis(lx + lw - 10 - vw, ry + 5, mk_sz, vcol, lw - 120, v);
    }

    // Right Column: Scrollable TXT description
    let rx = lx + lw + 26;
    let rw = mw - 56 - lw - 26;
    let ry = ly;
    let rh = mh - 144;
    canvas.fill_round_rect(rx, ry, rw, rh, 12, with_alpha(surface, 150));
    canvas.stroke_round_rect(rx, ry, rw, rh, 12, hairline);

    let sec_sz = theme.scaled_font(20);
    let sec_title = if detail.has_custom_description {
        "游戏简介 (TXT)"
    } else {
        "游戏简介 · 媒体放置说明"
    };
    canvas.draw_text(rx + 18, ry + 14, sec_sz, txt_main, rw - 36, sec_title);
    canvas.fill_rect(rx + 18, ry + 46, rw - 36, 1, with_alpha(divider, 140));

    let desc_sz = theme.scaled_font(19);
    detail.ensure_wrapped(canvas, desc_sz, rw - 44);
    let body_y = ry + 58;
    let body_h = rh - 72;
    let line_step = desc_sz as i32 + 9;
    let vis_lines = (body_h / line_step.max(16)).max(1) as usize;
    let total_lines = detail.wrapped_desc.len();
    let start = detail.scroll_line.min(total_lines.saturating_sub(1));
    let end = (start + vis_lines).min(total_lines);
    for (slot, idx) in (start..end).enumerate() {
        let line = &detail.wrapped_desc[idx];
        if !line.is_empty() {
            canvas.draw_text_ellipsis(
                rx + 18,
                body_y + slot as i32 * line_step,
                desc_sz,
                if detail.has_custom_description {
                    txt_main
                } else {
                    txt_subtle
                },
                rw - 44,
                line,
            );
        }
    }

    if total_lines > vis_lines {
        let track_x = rx + rw - 12;
        let track_y = body_y;
        let track_h = body_h;
        canvas.fill_round_rect(track_x, track_y, 4, track_h, 2, with_alpha(txt_subtle, 50));
        let thumb_h = ((track_h as usize * vis_lines) / total_lines).max(24) as i32;
        let max_s = total_lines.saturating_sub(vis_lines).max(1);
        let thumb_y = track_y + ((track_h - thumb_h) * start.min(max_s) as i32) / max_s as i32;
        canvas.fill_round_rect(track_x, thumb_y, 4, thumb_h, 2, with_alpha(accent, 210));
    }

    // Footer bar
    canvas.fill_rect(mx + 28, my + mh - 48, mw - 56, 1, with_alpha(divider, 150));
    let foot = "A 启动游戏  ·  Y 阅读攻略  ·  X 收藏/取消  ·  ↑↓ 滚动简介  ·  B 返回列表";
    canvas.draw_text_ellipsis(mx + 28, my + mh - 36, sub_sz, txt_subtle, mw - 56, foot);
    let _ = badge_bg;

    state.game_detail = Some(detail);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_description_txt_and_mp4_preview_with_graceful_fallback() {
        let root = std::env::temp_dir().join(format!("fluxui_detail_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let gba_dir = root.join("GBA");
        fs::create_dir_all(gba_dir.join("Videos")).unwrap();
        let rom = gba_dir.join("Aria.gba");
        fs::write(&rom, b"ROM").unwrap();
        let txt = gba_dir.join("Aria.info.txt");
        fs::write(&txt, "晓月圆舞曲是 GBA 经典动作 RPG。").unwrap();
        let mp4 = gba_dir.join("Videos/Aria.mp4");
        fs::write(&mp4, b"NOT_A_REAL_MP4").unwrap();

        assert_eq!(find_game_description_txt("gba", &rom).as_deref(), Some(txt.as_path()));
        assert_eq!(find_game_preview_mp4("gba", &rom).as_deref(), Some(mp4.as_path()));

        let _ = fs::remove_dir_all(&root);
    }
}
