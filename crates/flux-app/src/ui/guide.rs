//! In-game & frontend TXT / EPUB strategy guide reader.
//!
//! Features:
//! - Auto-discovery in `/mnt/sdcard/Guides/<platform>/<stem>.{epub,txt}` and beside ROMs.
//! - Automatic text encoding detection (UTF-8, UTF-16 LE/BE, GB18030/GBK).
//! - EPUB container/OPF/spine/NCX/XHTML parsing via pure Rust `zip` + `roxmltree`.
//! - Heuristic chapter/TOC extraction for plain-text Chinese & English guides.
//! - Font scaling, TOC drawer, persistent reading progress, and bookmarks.

use super::state::visible_window;
use crate::canvas::{Canvas, SCREEN_H, SCREEN_W, parse_hex_color, with_alpha};
use crate::sdl2::InputAction;
use flux_mod::{ThemeScheme, ThemeVariant};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const GUIDE_FONT_SIZES: [u16; 4] = [18, 22, 26, 30];

pub fn default_guides_dir() -> PathBuf {
    std::env::var_os("FLUXUI_GUIDES_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Guides"))
}

pub fn default_guide_progress_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("FLUXUI_INSTANCE_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("guide_progress.toml");
    }
    default_guides_dir().join(".fluxui_progress.toml")
}

/// Decode raw text bytes with BOM / UTF-8 / UTF-16 / GB18030 auto-detection.
pub fn decode_text_bytes(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(rest);
        return cow.into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let (cow, _, _) = encoding_rs::UTF_16BE.decode(rest);
        return cow.into_owned();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let (cow, _, _) = encoding_rs::GB18030.decode(bytes);
    cow.into_owned()
}

/// Discover `.epub` / `.txt` strategy guides for a ROM across standard directories.
pub fn find_guide_files(platform_id: &str, rom_path: &Path) -> Vec<PathBuf> {
    let stem = rom_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    if stem.is_empty() {
        return Vec::new();
    }
    let guides_root = default_guides_dir();
    let rom_dir = rom_path.parent().unwrap_or_else(|| Path::new("."));
    let plat_lower = platform_id.to_ascii_lowercase();
    let plat_upper = platform_id.to_ascii_uppercase();

    let dirs = [
        guides_root.join(&plat_lower),
        guides_root.join(&plat_upper),
        guides_root.clone(),
        rom_dir.join("Guides"),
        rom_dir.join("guides"),
        rom_dir.to_path_buf(),
    ];
    let suffixes = [
        format!("{stem}.epub"),
        format!("{stem}.EPUB"),
        format!("{stem}.guide.epub"),
        format!("{stem}.txt"),
        format!("{stem}.TXT"),
        format!("{stem}.guide.txt"),
    ];

    let mut out = Vec::new();
    for dir in &dirs {
        if !dir.is_dir() {
            continue;
        }
        for name in &suffixes {
            let candidate = dir.join(name);
            if candidate.is_file() && !out.contains(&candidate) {
                out.push(candidate);
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuideChapter {
    pub title: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuideBook {
    pub path: PathBuf,
    pub title: String,
    pub chapters: Vec<GuideChapter>,
}

fn is_txt_chapter_heading(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() || t.chars().count() > 48 {
        return false;
    }
    if t.starts_with('第')
        && (t.contains('章')
            || t.contains('回')
            || t.contains('节')
            || t.contains('话')
            || t.contains('幕')
            || t.contains("部分"))
    {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("chapter ")
        || lower.starts_with("part ")
        || lower.starts_with("section ")
        || lower.starts_with("stage ")
    {
        return true;
    }
    if (t.starts_with("===") && t.ends_with("==="))
        || (t.starts_with("【") && t.ends_with('】') && t.chars().count() <= 24)
        || (t.starts_with("## ") && t.chars().count() <= 40)
    {
        return true;
    }
    false
}

pub fn load_txt_guide(path: &Path) -> Result<GuideBook, String> {
    let bytes =
        fs::read(path).map_err(|e| format!("读取攻略文件失败 {}: {e}", path.display()))?;
    let text = decode_text_bytes(&bytes).replace("\r\n", "\n").replace('\r', "\n");
    let book_title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("游戏攻略")
        .to_string();

    let mut chapters: Vec<GuideChapter> = Vec::new();
    let mut cur_title = "序言 / 正文".to_string();
    let mut cur_buf = String::new();

    for line in text.lines() {
        if is_txt_chapter_heading(line) {
            if !cur_buf.trim().is_empty() {
                chapters.push(GuideChapter {
                    title: cur_title,
                    text: cur_buf.trim_end().to_string(),
                });
                cur_buf.clear();
            }
            cur_title = line.trim().trim_start_matches("## ").trim().to_string();
        } else {
            cur_buf.push_str(line);
            cur_buf.push('\n');
        }
    }
    if !cur_buf.trim().is_empty() || chapters.is_empty() {
        chapters.push(GuideChapter {
            title: if chapters.is_empty() {
                "全文".to_string()
            } else {
                cur_title
            },
            text: cur_buf.trim_end().to_string(),
        });
    }

    Ok(GuideBook {
        path: path.to_path_buf(),
        title: book_title,
        chapters,
    })
}

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '&' {
            out.push(ch);
            continue;
        }
        let mut ent = String::new();
        let mut closed = false;
        while let Some(&next) = chars.peek() {
            if next == ';' {
                chars.next();
                closed = true;
                break;
            }
            if next.is_whitespace() || ent.len() >= 10 {
                break;
            }
            ent.push(next);
            chars.next();
        }
        if !closed {
            out.push('&');
            out.push_str(&ent);
            continue;
        }
        match ent.as_str() {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            "nbsp" => out.push(' '),
            "mdash" => out.push('—'),
            "ndash" => out.push('–'),
            "hellip" => out.push('…'),
            s if s.starts_with("#x") || s.starts_with("#X") => {
                if let Ok(cp) = u32::from_str_radix(&s[2..], 16) {
                    if let Some(c) = char::from_u32(cp) {
                        out.push(c);
                    }
                }
            }
            s if s.starts_with('#') => {
                if let Ok(cp) = s[1..].parse::<u32>() {
                    if let Some(c) = char::from_u32(cp) {
                        out.push(c);
                    }
                }
            }
            _ => {
                out.push('&');
                out.push_str(&ent);
                out.push(';');
            }
        }
    }
    out
}

/// Extract clean readable plain text from XHTML/HTML content.
pub fn html_to_plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    let mut tag_buf = String::new();
    let mut skip_depth: usize = 0;

    for ch in html.chars() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let tag_lower = tag_buf.trim().to_ascii_lowercase();
                let is_end = tag_lower.starts_with('/');
                let name = tag_lower
                    .trim_start_matches('/')
                    .split(|c: char| c.is_whitespace() || c == '/')
                    .next()
                    .unwrap_or("");
                if matches!(name, "script" | "style" | "head" | "title") {
                    if is_end {
                        skip_depth = skip_depth.saturating_sub(1);
                    } else if !tag_lower.ends_with('/') {
                        skip_depth += 1;
                    }
                } else if skip_depth == 0
                    && matches!(
                        name,
                        "p" | "div" | "br" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr"
                    )
                {
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                    if is_end && matches!(name, "p" | "h1" | "h2" | "h3" | "h4") {
                        out.push('\n');
                    }
                }
                tag_buf.clear();
            } else {
                tag_buf.push(ch);
            }
        } else if ch == '<' {
            in_tag = true;
            tag_buf.clear();
        } else if skip_depth == 0 {
            out.push(ch);
        }
    }

    let decoded = decode_html_entities(&out);
    let mut cleaned = String::with_capacity(decoded.len());
    let mut blank_run = 0u8;
    for raw_line in decoded.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !cleaned.is_empty() {
                cleaned.push('\n');
            }
        } else {
            blank_run = 0;
            cleaned.push_str(trimmed);
            cleaned.push('\n');
        }
    }
    cleaned.trim().to_string()
}

fn join_zip_rel(base_dir: &str, href: &str) -> String {
    let clean_href = href.split('#').next().unwrap_or(href);
    let combined = if base_dir.is_empty() {
        clean_href.to_string()
    } else {
        format!("{base_dir}/{clean_href}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn read_zip_entry_string<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    name: &str,
) -> Option<String> {
    let mut file = archive.by_name(name).ok()?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    Some(decode_text_bytes(&buf))
}

pub fn load_epub_guide(path: &Path) -> Result<GuideBook, String> {
    let file =
        fs::File::open(path).map_err(|e| format!("打开 EPUB 失败 {}: {e}", path.display()))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("无效的 EPUB 压缩包: {e}"))?;

    let container_xml = read_zip_entry_string(&mut archive, "META-INF/container.xml")
        .ok_or_else(|| "EPUB 缺少 META-INF/container.xml".to_string())?;
    let container_doc = roxmltree::Document::parse(&container_xml)
        .map_err(|e| format!("解析 container.xml 失败: {e}"))?;
    let opf_path = container_doc
        .descendants()
        .find(|n| n.tag_name().name() == "rootfile")
        .and_then(|n| n.attribute("full-path"))
        .ok_or_else(|| "container.xml 未找到 OPF 路径".to_string())?
        .to_string();

    let opf_dir = opf_path
        .rsplit_once('/')
        .map(|(d, _)| d.to_string())
        .unwrap_or_default();
    let opf_xml = read_zip_entry_string(&mut archive, &opf_path)
        .ok_or_else(|| format!("EPUB 缺少 OPF 文件: {opf_path}"))?;
    let opf_doc =
        roxmltree::Document::parse(&opf_xml).map_err(|e| format!("解析 OPF 失败: {e}"))?;

    let book_title = opf_doc
        .descendants()
        .find(|n| n.tag_name().name() == "title")
        .and_then(|n| n.text())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("EPUB 攻略")
                .to_string()
        });

    let mut manifest: HashMap<String, String> = HashMap::new();
    let mut ncx_href: Option<String> = None;
    for node in opf_doc.descendants().filter(|n| n.tag_name().name() == "item") {
        if let (Some(id), Some(href)) = (node.attribute("id"), node.attribute("href")) {
            let full = join_zip_rel(&opf_dir, href);
            if node
                .attribute("media-type")
                .is_some_and(|m| m.contains("dtbncx"))
            {
                ncx_href = Some(full.clone());
            }
            manifest.insert(id.to_string(), full);
        }
    }

    // Optional TOC titles from toc.ncx
    let mut toc_titles: HashMap<String, String> = HashMap::new();
    if let Some(ncx_path) = ncx_href {
        let ncx_dir = ncx_path
            .rsplit_once('/')
            .map(|(d, _)| d.to_string())
            .unwrap_or_default();
        if let Some(ncx_xml) = read_zip_entry_string(&mut archive, &ncx_path) {
            if let Ok(ncx_doc) = roxmltree::Document::parse(&ncx_xml) {
                for nav_point in ncx_doc
                    .descendants()
                    .filter(|n| n.tag_name().name() == "navPoint")
                {
                    let label = nav_point
                        .descendants()
                        .find(|n| n.tag_name().name() == "text")
                        .and_then(|n| n.text())
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    let src = nav_point
                        .descendants()
                        .find(|n| n.tag_name().name() == "content")
                        .and_then(|n| n.attribute("src"))
                        .map(|s| join_zip_rel(&ncx_dir, s));
                    if let (Some(l), Some(s)) = (label, src) {
                        toc_titles.entry(s).or_insert(l);
                    }
                }
            }
        }
    }

    let spine_ids: Vec<String> = opf_doc
        .descendants()
        .filter(|n| n.tag_name().name() == "itemref")
        .filter_map(|n| n.attribute("idref").map(str::to_string))
        .collect();

    let mut chapters = Vec::new();
    for (idx, idref) in spine_ids.iter().enumerate() {
        let Some(entry_path) = manifest.get(idref) else {
            continue;
        };
        let Some(raw_html) = read_zip_entry_string(&mut archive, entry_path) else {
            continue;
        };
        let plain = html_to_plain_text(&raw_html);
        if plain.is_empty() {
            continue;
        }
        let ch_title = toc_titles
            .get(entry_path)
            .cloned()
            .or_else(|| {
                plain
                    .lines()
                    .next()
                    .map(|l| l.trim().chars().take(28).collect::<String>())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| format!("第 {} 章", idx + 1));
        chapters.push(GuideChapter {
            title: ch_title,
            text: plain,
        });
    }

    if chapters.is_empty() {
        return Err("EPUB 中未提取到可读文本章节".to_string());
    }

    Ok(GuideBook {
        path: path.to_path_buf(),
        title: book_title,
        chapters,
    })
}

pub fn load_guide_book(path: &Path) -> Result<GuideBook, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "epub" {
        load_epub_guide(path)
    } else {
        load_txt_guide(path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideBookmark {
    pub chapter_idx: usize,
    pub line_idx: usize,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuideProgress {
    pub chapter_idx: usize,
    pub scroll_line: usize,
    pub font_size: u16,
    pub bookmarks: Vec<GuideBookmark>,
}

impl Default for GuideProgress {
    fn default() -> Self {
        Self {
            chapter_idx: 0,
            scroll_line: 0,
            font_size: 22,
            bookmarks: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuideProgressStore {
    pub guides: BTreeMap<String, GuideProgress>,
}

impl GuideProgressStore {
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|raw| toml::from_str::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create guide progress dir: {e}"))?;
            }
        }
        let raw = toml::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize guide progress: {e}"))?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, &raw).map_err(|e| format!("failed to write guide progress tmp: {e}"))?;
        if fs::rename(&tmp, path).is_err() {
            fs::write(path, raw).map_err(|e| format!("failed to write guide progress: {e}"))?;
            let _ = fs::remove_file(&tmp);
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct GuideReaderState {
    pub book: GuideBook,
    pub chapter_idx: usize,
    pub scroll_line: usize,
    pub font_size: u16,
    pub bookmarks: Vec<GuideBookmark>,
    pub toc_open: bool,
    pub toc_idx: usize,
    pub progress_path: PathBuf,
    wrapped_lines: Vec<String>,
    wrap_cache_key: (usize, u16, i32),
    pub status_hint: Option<String>,
}

impl GuideReaderState {
    pub fn open(guide_path: &Path) -> Result<Self, String> {
        let book = load_guide_book(guide_path)?;
        let progress_path = default_guide_progress_path();
        let store = GuideProgressStore::load(&progress_path);
        let key = guide_path.to_string_lossy();
        let saved = store.guides.get(key.as_ref()).cloned().unwrap_or_default();
        let chapter_idx = saved.chapter_idx.min(book.chapters.len().saturating_sub(1));
        let font_size = if GUIDE_FONT_SIZES.contains(&saved.font_size) {
            saved.font_size
        } else {
            22
        };
        Ok(Self {
            book,
            chapter_idx,
            scroll_line: saved.scroll_line,
            font_size,
            bookmarks: saved.bookmarks,
            toc_open: false,
            toc_idx: chapter_idx,
            progress_path,
            wrapped_lines: Vec::new(),
            wrap_cache_key: (usize::MAX, 0, 0),
            status_hint: None,
        })
    }

    pub fn save_progress(&self) {
        let mut store = GuideProgressStore::load(&self.progress_path);
        let key = self.book.path.to_string_lossy().into_owned();
        store.guides.insert(
            key,
            GuideProgress {
                chapter_idx: self.chapter_idx,
                scroll_line: self.scroll_line,
                font_size: self.font_size,
                bookmarks: self.bookmarks.clone(),
            },
        );
        let _ = store.save(&self.progress_path);
    }

    pub fn ensure_wrapped(&mut self, canvas: &mut Canvas, max_w: i32) {
        let key = (self.chapter_idx, self.font_size, max_w);
        if self.wrap_cache_key == key {
            return;
        }
        let mut lines = Vec::new();
        if let Some(ch) = self.book.chapters.get(self.chapter_idx) {
            for para in ch.text.lines() {
                let t = para.trim_end();
                if t.is_empty() {
                    lines.push(String::new());
                } else {
                    let wrapped = canvas.wrap_text_lines(self.font_size, max_w, 2000, t);
                    if wrapped.is_empty() {
                        lines.push(String::new());
                    } else {
                        lines.extend(wrapped);
                    }
                }
            }
        }
        if lines.is_empty() {
            lines.push("(本章无文本内容)".to_string());
        }
        self.wrapped_lines = lines;
        self.wrap_cache_key = key;
        if self.scroll_line >= self.wrapped_lines.len() {
            self.scroll_line = self.wrapped_lines.len().saturating_sub(1);
        }
    }

    fn visible_line_capacity(&self) -> usize {
        let line_step = self.font_size as i32 + 10;
        (520 / line_step.max(16)).clamp(8, 26) as usize
    }

    /// Handle one UI `InputAction`. Returns `true` when the reader should close.
    pub fn handle_action(&mut self, action: InputAction) -> bool {
        self.status_hint = None;
        if self.toc_open {
            let total = self.book.chapters.len().max(1);
            match action {
                InputAction::Back | InputAction::PlatformMenu => {
                    self.toc_open = false;
                }
                InputAction::Up => {
                    self.toc_idx = if self.toc_idx == 0 {
                        total - 1
                    } else {
                        self.toc_idx - 1
                    };
                }
                InputAction::Down => {
                    self.toc_idx = (self.toc_idx + 1) % total;
                }
                InputAction::Confirm => {
                    self.chapter_idx = self.toc_idx.min(total - 1);
                    self.scroll_line = 0;
                    self.toc_open = false;
                    self.save_progress();
                }
                _ => {}
            }
            return false;
        }

        let page_step = self.visible_line_capacity().saturating_sub(2).max(4);
        let max_scroll = self.wrapped_lines.len().saturating_sub(1);

        match action {
            InputAction::Back => {
                self.save_progress();
                return true;
            }
            InputAction::Up => {
                self.scroll_line = self.scroll_line.saturating_sub(1);
            }
            InputAction::Down => {
                if self.scroll_line < max_scroll {
                    self.scroll_line += 1;
                }
            }
            InputAction::Left => {
                if self.scroll_line > 0 {
                    self.scroll_line = self.scroll_line.saturating_sub(page_step);
                } else if self.chapter_idx > 0 {
                    self.chapter_idx -= 1;
                    self.scroll_line = 0;
                }
            }
            InputAction::Right => {
                if self.scroll_line + page_step <= max_scroll {
                    self.scroll_line += page_step;
                } else if self.scroll_line < max_scroll {
                    self.scroll_line = max_scroll;
                } else if self.chapter_idx + 1 < self.book.chapters.len() {
                    self.chapter_idx += 1;
                    self.scroll_line = 0;
                }
            }
            InputAction::PrevCat => {
                // L1: smaller font
                let idx = GUIDE_FONT_SIZES
                    .iter()
                    .position(|&s| s == self.font_size)
                    .unwrap_or(1);
                if idx > 0 {
                    self.font_size = GUIDE_FONT_SIZES[idx - 1];
                    self.status_hint = Some(format!("字号: {}px", self.font_size));
                    self.save_progress();
                }
            }
            InputAction::NextCat => {
                // R1: larger font
                let idx = GUIDE_FONT_SIZES
                    .iter()
                    .position(|&s| s == self.font_size)
                    .unwrap_or(1);
                if idx + 1 < GUIDE_FONT_SIZES.len() {
                    self.font_size = GUIDE_FONT_SIZES[idx + 1];
                    self.status_hint = Some(format!("字号: {}px", self.font_size));
                    self.save_progress();
                }
            }
            InputAction::ToggleTheme => {
                // X: toggle bookmark at current chapter & line
                if let Some(pos) = self.bookmarks.iter().position(|b| {
                    b.chapter_idx == self.chapter_idx
                        && b.line_idx.abs_diff(self.scroll_line) <= 2
                }) {
                    self.bookmarks.remove(pos);
                    self.status_hint = Some("已移除当前书签".to_string());
                } else {
                    let preview = self
                        .wrapped_lines
                        .get(self.scroll_line)
                        .map(|s| s.trim().chars().take(18).collect::<String>())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| format!("第 {} 行", self.scroll_line + 1));
                    self.bookmarks.push(GuideBookmark {
                        chapter_idx: self.chapter_idx,
                        line_idx: self.scroll_line,
                        label: preview,
                    });
                    self.status_hint = Some(format!("已添加书签 (共 {} 个)", self.bookmarks.len()));
                }
                self.save_progress();
            }
            InputAction::JumpPrev | InputAction::JumpNext => {
                // L2 / R2: cycle bookmarks if any, otherwise switch chapter
                if !self.bookmarks.is_empty() {
                    let cur_pos = self
                        .bookmarks
                        .iter()
                        .position(|b| {
                            b.chapter_idx == self.chapter_idx && b.line_idx == self.scroll_line
                        })
                        .unwrap_or(0);
                    let next_pos = if action == InputAction::JumpPrev {
                        if cur_pos == 0 {
                            self.bookmarks.len() - 1
                        } else {
                            cur_pos - 1
                        }
                    } else {
                        (cur_pos + 1) % self.bookmarks.len()
                    };
                    let bm = self.bookmarks[next_pos].clone();
                    self.chapter_idx = bm.chapter_idx.min(self.book.chapters.len().saturating_sub(1));
                    self.scroll_line = bm.line_idx;
                    self.status_hint = Some(format!("书签 {}: {}", next_pos + 1, bm.label));
                } else if action == InputAction::JumpPrev && self.chapter_idx > 0 {
                    self.chapter_idx -= 1;
                    self.scroll_line = 0;
                } else if action == InputAction::JumpNext
                    && self.chapter_idx + 1 < self.book.chapters.len()
                {
                    self.chapter_idx += 1;
                    self.scroll_line = 0;
                }
            }
            InputAction::PlatformMenu => {
                // Y: toggle TOC drawer
                self.toc_open = true;
                self.toc_idx = self.chapter_idx;
            }
            _ => {}
        }
        false
    }
}

pub fn render_guide_reader(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    reader: &mut GuideReaderState,
    accent: u32,
) {
    let is_light = theme.variant == ThemeVariant::Light;
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_subtle = if is_light { 0xFF4B_5563 } else { 0xFF9B_A5B7 };
    let divider = parse_hex_color(&theme.divider_color, 0xFF26_2E3F);
    let hairline = with_alpha(
        if is_light { 0x0000_0000 } else { 0x00FF_FFFF },
        (theme.hairline_alpha.clamp(0.0, 1.0) * 255.0) as u8,
    );

    let scrim = if is_light { 0xD4F0_ECE4 } else { 0xDC07_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mw = 944;
    let mh = 692;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, with_alpha(card_bg, 250));
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let text_x = mx + 36;
    let text_w = mw - 86;
    reader.ensure_wrapped(canvas, text_w);

    // Header
    let title_sz = theme.scaled_font(23);
    let sub_sz = theme.scaled_font(16);
    let ch_title = reader
        .book
        .chapters
        .get(reader.chapter_idx)
        .map(|c| c.title.as_str())
        .unwrap_or("全文");
    let hdr = format!("{}  ·  {}", reader.book.title, ch_title);
    canvas.draw_text_ellipsis(mx + 28, my + 18, title_sz, txt_main, mw - 230, &hdr);

    let total_lines = reader.wrapped_lines.len().max(1);
    let pct = ((reader.scroll_line + 1) * 100 / total_lines).min(100);
    let meta = format!(
        "章 {}/{} · {}% · {}px",
        reader.chapter_idx + 1,
        reader.book.chapters.len().max(1),
        pct,
        reader.font_size
    );
    let mw_meta = canvas.measure_text(sub_sz, &meta);
    canvas.draw_text(
        mx + mw - 28 - mw_meta,
        my + 22,
        sub_sz,
        accent,
        mw_meta + 8,
        &meta,
    );
    canvas.fill_rect(mx + 28, my + 56, mw - 56, 1, with_alpha(divider, 160));

    // Body viewport
    let body_y = my + 70;
    let body_h = mh - 128;
    let line_step = reader.font_size as i32 + 10;
    let vis_lines = (body_h / line_step.max(16)).max(1) as usize;
    let start = reader.scroll_line.min(total_lines.saturating_sub(1));
    let end = (start + vis_lines).min(reader.wrapped_lines.len());

    let has_bookmark_here = reader.bookmarks.iter().any(|b| {
        b.chapter_idx == reader.chapter_idx && b.line_idx >= start && b.line_idx < end
    });
    if has_bookmark_here {
        canvas.fill_round_rect(mx + mw - 42, body_y, 8, 22, 3, 0xFFFA_CC15);
    }

    for (slot, line_idx) in (start..end).enumerate() {
        let ly = body_y + slot as i32 * line_step;
        let line = &reader.wrapped_lines[line_idx];
        if !line.is_empty() {
            canvas.draw_text_ellipsis(text_x, ly, reader.font_size, txt_main, text_w, line);
        }
    }

    // Scrollbar
    if total_lines > vis_lines {
        let track_x = mx + mw - 18;
        let track_y = body_y + 4;
        let track_h = body_h - 8;
        canvas.fill_round_rect(track_x, track_y, 4, track_h, 2, with_alpha(txt_subtle, 50));
        let thumb_h = ((track_h as usize * vis_lines) / total_lines).max(28) as i32;
        let max_s = total_lines.saturating_sub(vis_lines).max(1);
        let thumb_y = track_y + ((track_h - thumb_h) * start.min(max_s) as i32) / max_s as i32;
        canvas.fill_round_rect(track_x, thumb_y, 4, thumb_h, 2, with_alpha(accent, 210));
    }

    // Footer bar
    canvas.fill_rect(mx + 28, my + mh - 46, mw - 56, 1, with_alpha(divider, 140));
    let foot = reader.status_hint.as_deref().unwrap_or(
        "↑↓ 逐行  ·  ◀▶ 翻页  ·  Y 目录  ·  L1/R1 字号  ·  X 书签  ·  L2/R2 跳书签/章节  ·  B 保存退出",
    );
    canvas.draw_text_ellipsis(mx + 28, my + mh - 34, sub_sz, txt_subtle, mw - 56, foot);

    // TOC Drawer overlay
    if reader.toc_open {
        let tw = 460;
        let th = mh - 40;
        let tx = mx + 20;
        let ty = my + 20;
        canvas.draw_drop_shadow(tx, ty, tw, th, 14, theme.shadow_strength);
        canvas.fill_round_rect(tx, ty, tw, th, 14, surface);
        canvas.stroke_round_rect(tx, ty, tw, th, 14, with_alpha(accent, 190));

        canvas.draw_text(
            tx + 22,
            ty + 18,
            theme.scaled_font(22),
            txt_main,
            tw - 44,
            "章节目录 (A 跳转 · Y/B 关闭)",
        );
        canvas.fill_rect(tx + 20, ty + 52, tw - 40, 1, with_alpha(divider, 160));

        let toc_vis = 12usize;
        let row_h = 46;
        let (ws, we) = visible_window(reader.book.chapters.len(), reader.toc_idx, toc_vis);
        let row_sz = theme.scaled_font(18);
        for (slot, idx) in (ws..we).enumerate() {
            let ry = ty + 62 + slot as i32 * row_h;
            let sel = idx == reader.toc_idx;
            if sel {
                canvas.fill_round_rect(tx + 14, ry, tw - 28, row_h - 4, 8, card_bg);
                canvas.fill_round_rect(tx + 18, ry + 8, 4, row_h - 20, 2, accent);
            }
            let ch = &reader.book.chapters[idx];
            let lbl = format!("{:02}. {}", idx + 1, ch.title);
            let col = if sel { txt_main } else { txt_subtle };
            canvas.draw_text_ellipsis(
                tx + 30,
                ry + (row_h - 4 - row_sz as i32) / 2,
                row_sz,
                col,
                tw - 48,
                &lbl,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn decodes_utf8_utf16_and_gbk_text() {
        let utf8 = "第一章 恶魔城攻略".as_bytes();
        assert_eq!(decode_text_bytes(utf8), "第一章 恶魔城攻略");

        let (gbk_bytes, _, _) = encoding_rs::GB18030.encode("第二章 隐藏房间与真结局");
        assert_eq!(decode_text_bytes(&gbk_bytes), "第二章 隐藏房间与真结局");

        let mut utf16le = vec![0xFFu8, 0xFEu8];
        for cu in "攻略测试".encode_utf16() {
            utf16le.extend_from_slice(&cu.to_le_bytes());
        }
        assert_eq!(decode_text_bytes(&utf16le), "攻略测试");
    }

    #[test]
    fn parses_txt_chapters_and_synthetic_epub_with_progress_persistence() {
        let root = std::env::temp_dir().join(format!("fluxui_guide_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        // 1. TXT guide with GBK encoding & chapters
        let txt_path = root.join("aria.txt");
        let txt_src = "序言内容\n第一章 城门\n拿到短剑。\n第二章 礼拜堂\n击败 Boss。\n";
        let (gbk, _, _) = encoding_rs::GB18030.encode(txt_src);
        fs::write(&txt_path, &gbk).unwrap();
        let txt_book = load_guide_book(&txt_path).expect("load txt");
        assert_eq!(txt_book.chapters.len(), 3);
        assert_eq!(txt_book.chapters[1].title, "第一章 城门");
        assert!(txt_book.chapters[2].text.contains("击败 Boss"));

        // 2. Synthetic EPUB ZIP
        let epub_path = root.join("aria.epub");
        {
            let f = fs::File::create(&epub_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("META-INF/container.xml", opts).unwrap();
            zw.write_all(
                r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#
                    .as_bytes(),
            )
            .unwrap();
            zw.start_file("OEBPS/content.opf", opts).unwrap();
            zw.write_all(
                r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>晓月圆舞曲完全攻略</dc:title>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch2" href="ch2.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
  </spine>
</package>"#
                    .as_bytes(),
            )
            .unwrap();
            zw.start_file("OEBPS/toc.ncx", opts).unwrap();
            zw.write_all(
                r#"<?xml version="1.0" encoding="utf-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/">
  <navMap>
    <navPoint id="n1"><navLabel><text>序章 起始</text></navLabel><content src="ch1.xhtml"/></navPoint>
    <navPoint id="n2"><navLabel><text>终章 真结局</text></navLabel><content src="ch2.xhtml"/></navPoint>
  </navMap>
</ncx>"#
                    .as_bytes(),
            )
            .unwrap();
            zw.start_file("OEBPS/ch1.xhtml", opts).unwrap();
            zw.write_all(
                "<html><body><h1>序章</h1><p>装备&amp;魂收集指南。</p></body></html>".as_bytes(),
            )
            .unwrap();
            zw.start_file("OEBPS/ch2.xhtml", opts).unwrap();
            zw.write_all(
                "<html><body><p>装备三个指定魂进入混沌。</p></body></html>".as_bytes(),
            )
            .unwrap();
            zw.finish().unwrap();
        }

        let epub_book = load_guide_book(&epub_path).expect("load epub");
        assert_eq!(epub_book.title, "晓月圆舞曲完全攻略");
        assert_eq!(epub_book.chapters.len(), 2);
        assert_eq!(epub_book.chapters[0].title, "序章 起始");
        assert!(epub_book.chapters[0].text.contains("装备&魂收集指南"));
        assert_eq!(epub_book.chapters[1].title, "终章 真结局");

        // 3. Reader state + render + progress/bookmark save
        let mut reader = GuideReaderState::open(&epub_path).unwrap();
        reader.progress_path = root.join("progress.toml");
        let mut canvas = Canvas::new();
        let theme = ThemeScheme::editorial_dark();
        render_guide_reader(&mut canvas, &theme, &mut reader, 0xFF38_BDF8);
        assert!(!reader.handle_action(InputAction::ToggleTheme)); // add bookmark
        assert_eq!(reader.bookmarks.len(), 1);
        assert!(reader.handle_action(InputAction::Back)); // close & save

        let reloaded = GuideProgressStore::load(&reader.progress_path);
        let key = epub_path.to_string_lossy();
        assert_eq!(reloaded.guides[key.as_ref()].bookmarks.len(), 1);

        let _ = fs::remove_dir_all(&root);
    }
}
