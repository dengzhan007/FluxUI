//! Pegasus Frontend / 天马 G (`metadata.pegasus.txt`) pack parser and importer.
//!
//! Supports standard Pegasus metadata files used by Chinese retro handheld packs (天马 G):
//! - Collection header (`collection`, `shortname`, `extensions`, `launch`)
//! - Per-game blocks (`game`, `file`, `files`, `sort-by`, `developer`, `publisher`, `genre`,
//!   `release`, `players`, multi-line `description` with `.` paragraph breaks, and `assets.*`)
//! - Auto-discovery of `media/<rom_stem>/boxFront.{png,jpg,jpeg,webp}` (and screenshot/logo fallback)
//! - Dry-run import planning + safe copy into FluxUI's `Roms/<PLAT>/`, `Roms/<PLAT>/Imgs/`,
//!   and `Roms/<PLAT>/pegasus_meta.json` sidecar (display title + description).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Parsed Pegasus `metadata.pegasus.txt` collection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PegasusCollection {
    pub collection: Option<String>,
    pub shortname: Option<String>,
    pub extensions: Vec<String>,
    pub games: Vec<PegasusGame>,
}

/// Single game entry parsed from `metadata.pegasus.txt`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PegasusGame {
    pub title: String,
    pub files: Vec<String>,
    pub sort_by: Option<String>,
    pub developer: Option<String>,
    pub publisher: Option<String>,
    pub genre: Option<String>,
    pub release: Option<String>,
    pub players: Option<String>,
    pub description: Option<String>,
    pub box_front: Option<String>,
    pub logo: Option<String>,
    pub screenshot: Option<String>,
}

/// Resolved import action for one game in a Pegasus-G pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PegasusImportItem {
    pub title: String,
    pub rom_stem: String,
    pub src_rom: PathBuf,
    pub dst_rom: PathBuf,
    pub src_cover: Option<PathBuf>,
    pub dst_cover: Option<PathBuf>,
    pub description: Option<String>,
    pub developer: Option<String>,
    pub genre: Option<String>,
    pub release: Option<String>,
}

/// Dry-run import plan produced by [`plan_pegasus_import`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PegasusImportPlan {
    pub platform_id: String,
    pub rom_dir_name: String,
    pub collection_name: Option<String>,
    pub metadata_file: PathBuf,
    pub items: Vec<PegasusImportItem>,
    pub missing_roms: Vec<String>,
}

/// Summary report returned by [`execute_pegasus_import`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PegasusImportReport {
    pub platform_id: String,
    pub roms_copied: usize,
    pub roms_skipped: usize,
    pub covers_copied: usize,
    pub covers_skipped: usize,
    pub metadata_entries_written: usize,
    pub metadata_sidecar_path: PathBuf,
}

/// Sidecar entry written to `<roms_dir>/pegasus_meta.json` (keyed by ROM stem).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PegasusMetaEntry {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub developer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
}

/// Parse a `metadata.pegasus.txt` (UTF-8, optional BOM, LF or CRLF).
pub fn parse_pegasus_metadata(src: &str) -> PegasusCollection {
    let text = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut col = PegasusCollection::default();
    let mut current: Option<PegasusGame> = None;
    let mut active_multiline: Option<&'static str> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();

        if trimmed.is_empty() {
            active_multiline = None;
            continue;
        }
        if trimmed.starts_with('#') {
            continue;
        }

        // Indented continuation line for `files:` or `description:`
        if line.starts_with(' ') || line.starts_with('\t') {
            if let (Some(game), Some(field)) = (current.as_mut(), active_multiline) {
                match field {
                    "files" => {
                        if !trimmed.is_empty() {
                            game.files.push(trimmed.to_string());
                        }
                    }
                    "description" => {
                        let d = game.description.get_or_insert_with(String::new);
                        if trimmed == "." {
                            if !d.is_empty() {
                                d.push_str("\n\n");
                            }
                        } else {
                            if !d.is_empty() && !d.ends_with('\n') {
                                d.push('\n');
                            }
                            d.push_str(trimmed);
                        }
                    }
                    _ => {}
                }
            }
            continue;
        }

        active_multiline = None;
        let Some((raw_key, raw_val)) = line.split_once(':') else {
            continue;
        };
        let key = raw_key.trim().to_ascii_lowercase();
        let val = raw_val.trim();

        if key == "game" {
            if let Some(prev) = current.take() {
                if !prev.title.is_empty() || !prev.files.is_empty() {
                    col.games.push(prev);
                }
            }
            current = Some(PegasusGame {
                title: val.to_string(),
                ..Default::default()
            });
            continue;
        }

        if let Some(game) = current.as_mut() {
            match key.as_str() {
                "file" => {
                    if !val.is_empty() {
                        game.files.push(val.to_string());
                    }
                }
                "files" => {
                    if !val.is_empty() {
                        game.files.push(val.to_string());
                    }
                    active_multiline = Some("files");
                }
                "sort-by" | "sort-title" => {
                    if !val.is_empty() {
                        game.sort_by = Some(val.to_string());
                    }
                }
                "developer" | "developers" => {
                    if !val.is_empty() {
                        game.developer = Some(val.to_string());
                    }
                }
                "publisher" | "publishers" => {
                    if !val.is_empty() {
                        game.publisher = Some(val.to_string());
                    }
                }
                "genre" | "genres" => {
                    if !val.is_empty() {
                        game.genre = Some(val.to_string());
                    }
                }
                "release" => {
                    if !val.is_empty() {
                        game.release = Some(val.to_string());
                    }
                }
                "players" => {
                    if !val.is_empty() {
                        game.players = Some(val.to_string());
                    }
                }
                "description" | "summary" => {
                    if !val.is_empty() {
                        game.description = Some(val.to_string());
                    }
                    active_multiline = Some("description");
                }
                "assets.boxfront" | "assets.box_front" | "assets.cartridge" => {
                    if !val.is_empty() && game.box_front.is_none() {
                        game.box_front = Some(val.to_string());
                    }
                }
                "assets.logo" => {
                    if !val.is_empty() && game.logo.is_none() {
                        game.logo = Some(val.to_string());
                    }
                }
                "assets.screenshot" | "assets.titlescreen" => {
                    if !val.is_empty() && game.screenshot.is_none() {
                        game.screenshot = Some(val.to_string());
                    }
                }
                _ => {}
            }
        } else {
            match key.as_str() {
                "collection" => {
                    if !val.is_empty() {
                        col.collection = Some(val.to_string());
                    }
                }
                "shortname" => {
                    if !val.is_empty() {
                        col.shortname = Some(val.to_string());
                    }
                }
                "extensions" | "extension" => {
                    for ext in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        col.extensions.push(ext.trim_start_matches('.').to_ascii_lowercase());
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(last) = current.take() {
        if !last.title.is_empty() || !last.files.is_empty() {
            col.games.push(last);
        }
    }

    col
}

/// Locate `metadata.pegasus.txt` or `metadata.txt` inside `source_dir`.
pub fn find_pegasus_metadata_file(source_dir: &Path) -> Option<PathBuf> {
    for name in ["metadata.pegasus.txt", "metadata.txt"] {
        let p = source_dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn resolve_cover_candidate(source_dir: &Path, game: &PegasusGame, rom_stem: &str) -> Option<PathBuf> {
    // 1. Explicit metadata asset paths (boxFront > screenshot > logo)
    for explicit in [&game.box_front, &game.screenshot, &game.logo] {
        if let Some(rel) = explicit {
            let p = source_dir.join(rel.replace('\\', "/"));
            if p.is_file() {
                return Some(p);
            }
        }
    }

    // 2. Standard Pegasus-G auto-discovery layout: `media/<stem_or_title>/{boxFront,screenshot,logo}.{png,jpg,jpeg,webp}`
    const NAMES: [&str; 5] = ["boxFront", "boxfront", "screenshot", "titlescreen", "logo"];
    const EXTS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];
    let media_root = source_dir.join("media");
    if media_root.is_dir() {
        for folder in [rom_stem, game.title.as_str()] {
            if folder.is_empty() {
                continue;
            }
            let dir = media_root.join(folder);
            if !dir.is_dir() {
                continue;
            }
            for name in NAMES {
                for ext in EXTS {
                    let p = dir.join(format!("{name}.{ext}"));
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

/// Build a dry-run import plan from a Pegasus-G platform directory into FluxUI's
/// `<roms_root>/<rom_dir_name>` and `<roms_root>/<rom_dir_name>/Imgs/` folders
/// (matching `scanner::find_imgs_cover`).
pub fn plan_pegasus_import(
    source_dir: &Path,
    platform_id: &str,
    rom_dir_name: &str,
    roms_root: &Path,
) -> Result<PegasusImportPlan, String> {
    let meta_path = find_pegasus_metadata_file(source_dir)
        .ok_or_else(|| format!("未在 {} 找到 metadata.pegasus.txt", source_dir.display()))?;
    let raw = fs::read_to_string(&meta_path)
        .map_err(|e| format!("读取 {} 失败: {e}", meta_path.display()))?;
    let col = parse_pegasus_metadata(&raw);

    let dst_rom_dir = roms_root.join(rom_dir_name);
    let dst_img_dir = dst_rom_dir.join("Imgs");
    let mut plan = PegasusImportPlan {
        platform_id: platform_id.to_string(),
        rom_dir_name: rom_dir_name.to_string(),
        collection_name: col.collection.clone(),
        metadata_file: meta_path,
        items: Vec::new(),
        missing_roms: Vec::new(),
    };

    for game in &col.games {
        let Some(first_file) = game.files.first() else {
            continue;
        };
        let norm_rel = first_file.replace('\\', "/");
        let src_rom = source_dir.join(&norm_rel);
        if !src_rom.is_file() {
            plan.missing_roms.push(norm_rel);
            continue;
        }
        let Some(file_name) = src_rom.file_name().map(|n| n.to_os_string()) else {
            continue;
        };
        let rom_stem = src_rom
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&game.title)
            .to_string();

        let src_cover = resolve_cover_candidate(source_dir, game, &rom_stem);
        let dst_cover = src_cover.as_ref().map(|c| {
            let ext = c.extension().and_then(|e| e.to_str()).unwrap_or("png");
            dst_img_dir.join(format!("{rom_stem}.{ext}"))
        });
        let dst_rom = dst_rom_dir.join(&file_name);

        plan.items.push(PegasusImportItem {
            title: if game.title.is_empty() {
                rom_stem.clone()
            } else {
                game.title.clone()
            },
            rom_stem,
            src_rom,
            dst_rom,
            src_cover,
            dst_cover,
            description: game.description.clone(),
            developer: game.developer.clone(),
            genre: game.genre.clone(),
            release: game.release.clone(),
        });
    }

    Ok(plan)
}

/// Execute a previously planned Pegasus-G import, copying ROMs & covers and merging Chinese
/// titles/descriptions into `<roms_root>/<rom_dir_name>/pegasus_meta.json`.
pub fn execute_pegasus_import(
    plan: &PegasusImportPlan,
    roms_root: &Path,
    overwrite: bool,
) -> Result<PegasusImportReport, String> {
    let dst_rom_dir = roms_root.join(&plan.rom_dir_name);
    fs::create_dir_all(&dst_rom_dir)
        .map_err(|e| format!("创建 ROM 目录 {} 失败: {e}", dst_rom_dir.display()))?;

    let sidecar_path = dst_rom_dir.join("pegasus_meta.json");
    let mut meta_map: BTreeMap<String, PegasusMetaEntry> = fs::read_to_string(&sidecar_path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();

    let mut report = PegasusImportReport {
        platform_id: plan.platform_id.clone(),
        metadata_sidecar_path: sidecar_path.clone(),
        ..Default::default()
    };

    for item in &plan.items {
        if item.dst_rom.exists() && !overwrite {
            report.roms_skipped += 1;
        } else {
            if let Some(parent) = item.dst_rom.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
            }
            fs::copy(&item.src_rom, &item.dst_rom).map_err(|e| {
                format!(
                    "复制 ROM {} -> {} 失败: {e}",
                    item.src_rom.display(),
                    item.dst_rom.display()
                )
            })?;
            report.roms_copied += 1;
        }

        if let (Some(src_c), Some(dst_c)) = (&item.src_cover, &item.dst_cover) {
            if dst_c.exists() && !overwrite {
                report.covers_skipped += 1;
            } else {
                if let Some(parent) = dst_c.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("创建封面目录 {} 失败: {e}", parent.display()))?;
                }
                fs::copy(src_c, dst_c).map_err(|e| {
                    format!(
                        "复制封面 {} -> {} 失败: {e}",
                        src_c.display(),
                        dst_c.display()
                    )
                })?;
                report.covers_copied += 1;
            }
        }

        meta_map.insert(
            item.rom_stem.clone(),
            PegasusMetaEntry {
                title: item.title.clone(),
                description: item.description.clone(),
                developer: item.developer.clone(),
                genre: item.genre.clone(),
                release: item.release.clone(),
            },
        );
    }

    let json = serde_json::to_string_pretty(&meta_map)
        .map_err(|e| format!("序列化 pegasus_meta.json 失败: {e}"))?;
    fs::write(&sidecar_path, json)
        .map_err(|e| format!("写入 {} 失败: {e}", sidecar_path.display()))?;
    report.metadata_entries_written = meta_map.len();

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pegasus_g_chinese_metadata_with_multiline_description_and_bom() {
        let src = "\u{feff}# 天马 G 示例\r\ncollection: Game Boy Advance\r\nshortname: gba\r\nextensions: gba, zip\r\n\r\ngame: 塞尔达传说 缩小帽\r\nfile: zelda_minish.gba\r\ndeveloper: Capcom\r\ngenre: 动作冒险\r\nrelease: 2004-11-04\r\ndescription: 经典掌机神作。\r\n  .\r\n  林克戴上会说话的帽子展开冒险。\r\n\r\ngame: 逆转裁判\r\nfiles:\r\n  gyakuten.gba\r\nassets.boxFront: custom/gyakuten.jpg\r\n";
        let col = parse_pegasus_metadata(src);
        assert_eq!(col.collection.as_deref(), Some("Game Boy Advance"));
        assert_eq!(col.shortname.as_deref(), Some("gba"));
        assert_eq!(col.extensions, vec!["gba", "zip"]);
        assert_eq!(col.games.len(), 2);

        let g0 = &col.games[0];
        assert_eq!(g0.title, "塞尔达传说 缩小帽");
        assert_eq!(g0.files, vec!["zelda_minish.gba"]);
        assert_eq!(g0.developer.as_deref(), Some("Capcom"));
        assert_eq!(
            g0.description.as_deref(),
            Some("经典掌机神作。\n\n林克戴上会说话的帽子展开冒险。")
        );

        let g1 = &col.games[1];
        assert_eq!(g1.title, "逆转裁判");
        assert_eq!(g1.files, vec!["gyakuten.gba"]);
        assert_eq!(g1.box_front.as_deref(), Some("custom/gyakuten.jpg"));
    }

    #[test]
    fn plan_and_execute_pegasus_import_copies_roms_covers_and_meta_sidecar() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("fluxui_pegasus_test_{nanos}"));
        let src = root.join("pack_gba");
        let roms = root.join("Roms");

        fs::create_dir_all(src.join("media/zelda_minish")).unwrap();
        fs::write(src.join("zelda_minish.gba"), b"ROMDATA").unwrap();
        fs::write(src.join("media/zelda_minish/boxFront.png"), b"PNGDATA").unwrap();
        fs::write(
            src.join("metadata.pegasus.txt"),
            "collection: GBA\nshortname: gba\n\ngame: 塞尔达传说 缩小帽\nfile: zelda_minish.gba\ndescription: 经典佳作\n\ngame: 缺失游戏\nfile: missing.gba\n",
        )
        .unwrap();

        let plan = plan_pegasus_import(&src, "gba", "GBA", &roms).unwrap();
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.missing_roms, vec!["missing.gba"]);
        assert!(plan.items[0].src_cover.is_some());

        let rep = execute_pegasus_import(&plan, &roms, false).unwrap();
        assert_eq!(rep.roms_copied, 1);
        assert_eq!(rep.covers_copied, 1);
        assert_eq!(rep.metadata_entries_written, 1);
        assert!(roms.join("GBA/zelda_minish.gba").is_file());
        assert!(roms.join("GBA/Imgs/zelda_minish.png").is_file());
        let sidecar = fs::read_to_string(&rep.metadata_sidecar_path).unwrap();
        assert!(sidecar.contains("塞尔达传说 缩小帽"));

        // Second run with overwrite = false skips existing files
        let rep2 = execute_pegasus_import(&plan, &roms, false).unwrap();
        assert_eq!(rep2.roms_copied, 0);
        assert_eq!(rep2.roms_skipped, 1);
        assert_eq!(rep2.covers_skipped, 1);

        let _ = fs::remove_dir_all(&root);
    }
}
