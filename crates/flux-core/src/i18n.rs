//! Bilingual (`zh-CN` / `en-US`) i18n dictionary + external `.fxp` locale pack loader.
//!
//! External language packs are installed under `<mods_dir>/i18n/<locale>.json` (or
//! `<mods_dir>/<pack_id>/locale.json`) via `.fxp` packages with `"kind": "locale"`.
//! Lookup always falls back cleanly: external pack -> built-in `en-US` -> built-in `zh-CN`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_LOCALE: &str = "zh-CN";
pub const EN_LOCALE: &str = "en-US";

/// Metadata for a built-in or external language pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalePackInfo {
    pub code: String,
    pub name: String,
    pub native_name: String,
    pub author: String,
    pub version: String,
    pub builtin: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_file: Option<String>,
    pub key_count: usize,
    pub coverage_pct: u8,
}

/// On-disk JSON format for an external language pack (`Mods/i18n/<code_or_name>.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExternalLocaleFile {
    pub code: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub native_name: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub font_file: Option<String>,
    #[serde(default)]
    pub strings: BTreeMap<String, String>,
}

/// Normalize user-provided locale codes (e.g. `zh`, `zh_cn` -> `zh-CN`; `en`, `en_us` -> `en-US`).
pub fn normalize_locale_code(raw: &str) -> String {
    let trimmed = raw.trim().replace('_', "-");
    if trimmed.is_empty() {
        return DEFAULT_LOCALE.to_string();
    }
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "zh" | "zh-cn" | "zh-hans" | "cn" => DEFAULT_LOCALE.to_string(),
        "en" | "en-us" | "en-gb" => EN_LOCALE.to_string(),
        _ => {
            let mut parts = trimmed.split('-').filter(|s| !s.is_empty());
            let Some(lang) = parts.next() else {
                return DEFAULT_LOCALE.to_string();
            };
            let mut out = lang.to_ascii_lowercase();
            if let Some(region) = parts.next() {
                out.push('-');
                if region.len() == 2 {
                    out.push_str(&region.to_ascii_uppercase());
                } else {
                    let mut chars = region.chars();
                    if let Some(first) = chars.next() {
                        out.extend(first.to_uppercase());
                        out.push_str(&chars.as_str().to_ascii_lowercase());
                    }
                }
            }
            out
        }
    }
}

/// Built-in string catalog `(key, zh-CN, en-US)`.
pub const BUILTIN_I18N_ENTRIES: &[(&str, &str, &str)] = &[
    // Topbar & navigation
    ("brand.title", "FluxOS 管理台", "FluxOS Console"),
    ("topbar.addr", "地址", "Address"),
    ("topbar.led", "摇杆灯", "Stick LED"),
    ("topbar.suspended", "挂起", "Suspended"),
    ("topbar.none", "无", "None"),
    ("nav.group.workspace", "工作台", "Workspace"),
    ("nav.group.personal", "个性化与硬件", "Appearance & Hardware"),
    ("nav.group.ecosystem", "生态与运维", "Ecosystem & Ops"),
    ("nav.overview", "概览", "Overview"),
    ("nav.library", "游戏库", "Library"),
    ("nav.appearance", "外观与交互", "Appearance"),
    ("nav.hardware", "硬件与显示", "Hardware"),
    ("nav.platforms", "平台与扩展", "Platforms & Extensions"),
    ("nav.cloud", "云同步与联机", "Cloud & Netplay"),
    ("nav.ops", "文件与维护", "Files & System"),
    // Section headers
    ("sec.overview.title", "掌机状态概览", "System Overview"),
    (
        "sec.overview.desc",
        "实时汇总 Pocket AIS 游戏库、存储、温控与云端状态，提供常用硬件与远程服务快捷控制。",
        "Live summary of Pocket AIS library, storage, thermals, and cloud sync with quick hardware & remote service toggles.",
    ),
    ("sec.overview.refresh", "刷新全部状态", "Refresh All"),
    ("sec.library.title", "游戏库与资源", "Game Library & Assets"),
    ("sec.appearance.title", "外观与交互", "Appearance & Controls"),
    ("sec.hardware.title", "硬件与显示", "Hardware & Display"),
    ("sec.platforms.title", "平台、核心与扩展中心", "Platforms, Cores & Extensions"),
    ("sec.cloud.title", "云存档与联机", "Cloud Saves & Netplay"),
    ("sec.ops.title", "文件与系统维护", "Files & Maintenance"),
    // Extension center & official catalog
    ("ext.tab.title", "扩展中心", "Extension Center"),
    ("ext.repo.refresh", "刷新官方目录", "Refresh Catalog"),
    ("ext.repo.open_releases", "打开 GitHub Releases", "Open GitHub Releases"),
    ("ext.repo.col.name", "核心 / 扩展与简介", "Core / Extension & Description"),
    ("ext.repo.col.kind", "类型", "Type"),
    ("ext.repo.col.version", "版本", "Version"),
    ("ext.repo.col.size", "大小", "Size"),
    ("ext.repo.col.action", "操作", "Action"),
    ("ext.repo.kind.core", "核心", "Core"),
    ("ext.repo.kind.ext", "扩展", "Extension"),
    ("ext.repo.kind.locale", "语言包", "Locale"),
    ("ext.repo.installed", "已安装", "Installed"),
    ("ext.repo.install", "安装", "Install"),
    ("ext.repo.reinstall", "重装/更新", "Reinstall"),
    ("ext.repo.install_all_cores", "一键安装全部未装核心", "Install All Missing Cores"),
    ("ext.repo.select_uninstalled", "全选未装核心", "Select Missing Cores"),
    ("ext.repo.select_none", "取消全选", "Clear Selection"),
    // Handheld categories & settings
    ("cat.all", "全部游戏", "All Games"),
    ("cat.recent", "最近游玩", "Recent"),
    ("cat.favorite", "收藏夹", "Favorites"),
    ("cat.handheld", "掌机", "Handhelds"),
    ("cat.cart_console", "卡带主机", "Cartridge Consoles"),
    ("cat.disc_console", "光盘主机", "Disc Consoles"),
    ("cat.arcade", "街机", "Arcade"),
    ("cat.ports", "移植游戏", "Ports"),
    ("settings.title", "系统设置", "System Settings"),
    ("settings.language", "界面语言", "Language"),
    ("settings.language_saved", "语言已切换", "Language updated"),
];

/// Zero-allocation lookup for built-in `zh-CN` / `en-US` strings.
pub fn tr(locale: &str, key: &str) -> &'static str {
    let is_en = locale.trim().to_ascii_lowercase().starts_with("en");
    for &(k, zh, en) in BUILTIN_I18N_ENTRIES {
        if k == key {
            return if is_en { en } else { zh };
        }
    }
    ""
}

pub fn builtin_zh_strings() -> BTreeMap<String, String> {
    BUILTIN_I18N_ENTRIES
        .iter()
        .map(|&(k, zh, _)| (k.to_string(), zh.to_string()))
        .collect()
}

pub fn builtin_en_strings() -> BTreeMap<String, String> {
    BUILTIN_I18N_ENTRIES
        .iter()
        .map(|&(k, _, en)| (k.to_string(), en.to_string()))
        .collect()
}

fn discover_external_locale_files(mods_dir: &Path) -> Vec<(PathBuf, ExternalLocaleFile)> {
    let mut found = Vec::new();
    let i18n_dir = mods_dir.join("i18n");
    if let Ok(rd) = fs::read_dir(&i18n_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file()
                && p.extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            {
                if let Ok(raw) = fs::read_to_string(&p) {
                    if let Ok(mut parsed) = serde_json::from_str::<ExternalLocaleFile>(&raw) {
                        if parsed.code.trim().is_empty() {
                            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                                parsed.code = stem.to_string();
                            }
                        }
                        if !parsed.code.trim().is_empty() {
                            found.push((p, parsed));
                        }
                    }
                }
            }
        }
    }
    if let Ok(rd) = fs::read_dir(mods_dir) {
        for entry in rd.flatten() {
            let dir = entry.path();
            if !dir.is_dir() || dir.file_name().and_then(|s| s.to_str()) == Some("i18n") {
                continue;
            }
            let cand = dir.join("locale.json");
            if cand.is_file() {
                if let Ok(raw) = fs::read_to_string(&cand) {
                    if let Ok(parsed) = serde_json::from_str::<ExternalLocaleFile>(&raw) {
                        if !parsed.code.trim().is_empty() {
                            found.push((cand, parsed));
                        }
                    }
                }
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// List built-in (`zh-CN`, `en-US`) plus any external `.fxp` locale packs under `mods_dir`.
pub fn list_available_locales(mods_dir: Option<&Path>) -> Vec<LocalePackInfo> {
    let total_keys = BUILTIN_I18N_ENTRIES.len().max(1);
    let mut out = vec![
        LocalePackInfo {
            code: DEFAULT_LOCALE.to_string(),
            name: "Chinese (Simplified)".to_string(),
            native_name: "简体中文".to_string(),
            author: "FluxOS".to_string(),
            version: "builtin".to_string(),
            builtin: true,
            file_path: None,
            font_file: None,
            key_count: BUILTIN_I18N_ENTRIES.len(),
            coverage_pct: 100,
        },
        LocalePackInfo {
            code: EN_LOCALE.to_string(),
            name: "English".to_string(),
            native_name: "English".to_string(),
            author: "FluxOS".to_string(),
            version: "builtin".to_string(),
            builtin: true,
            file_path: None,
            font_file: None,
            key_count: BUILTIN_I18N_ENTRIES.len(),
            coverage_pct: 100,
        },
    ];

    let Some(dir) = mods_dir.filter(|d| d.is_dir()) else {
        return out;
    };

    for (path, pack) in discover_external_locale_files(dir) {
        let code = normalize_locale_code(&pack.code);
        let matched_keys = BUILTIN_I18N_ENTRIES
            .iter()
            .filter(|&&(k, _, _)| pack.strings.get(k).is_some_and(|v| !v.trim().is_empty()))
            .count();
        let coverage_pct = ((matched_keys * 100) / total_keys).min(100) as u8;
        let info = LocalePackInfo {
            code: code.clone(),
            name: if pack.name.trim().is_empty() {
                code.clone()
            } else {
                pack.name.trim().to_string()
            },
            native_name: if pack.native_name.trim().is_empty() {
                if pack.name.trim().is_empty() {
                    code.clone()
                } else {
                    pack.name.trim().to_string()
                }
            } else {
                pack.native_name.trim().to_string()
            },
            author: if pack.author.trim().is_empty() {
                "Community".to_string()
            } else {
                pack.author.trim().to_string()
            },
            version: if pack.version.trim().is_empty() {
                "1.0.0".to_string()
            } else {
                pack.version.trim().to_string()
            },
            builtin: false,
            file_path: Some(path.to_string_lossy().into_owned()),
            font_file: pack
                .font_file
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            key_count: pack.strings.len(),
            coverage_pct,
        };
        if let Some(existing) = out.iter_mut().find(|x| x.code.eq_ignore_ascii_case(&code)) {
            if !existing.builtin {
                *existing = info;
            }
        } else {
            out.push(info);
        }
    }

    out
}

/// Load effective string table for `code` with fallback chain:
/// external locale pack -> built-in `en-US` (for non-zh) -> built-in `zh-CN`.
pub fn load_locale_strings(code: &str, mods_dir: Option<&Path>) -> BTreeMap<String, String> {
    let norm = normalize_locale_code(code);
    let mut map = builtin_zh_strings();
    if norm != DEFAULT_LOCALE {
        for (k, v) in builtin_en_strings() {
            map.insert(k, v);
        }
    }
    if let Some(dir) = mods_dir.filter(|d| d.is_dir()) {
        for (_path, pack) in discover_external_locale_files(dir) {
            if normalize_locale_code(&pack.code).eq_ignore_ascii_case(&norm) {
                for (k, v) in pack.strings {
                    if !v.trim().is_empty() {
                        map.insert(k, v);
                    }
                }
            }
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_locale_handles_aliases() {
        assert_eq!(normalize_locale_code(""), "zh-CN");
        assert_eq!(normalize_locale_code("zh_cn"), "zh-CN");
        assert_eq!(normalize_locale_code("en"), "en-US");
        assert_eq!(normalize_locale_code("en_US"), "en-US");
        assert_eq!(normalize_locale_code("ja_jp"), "ja-JP");
        assert_eq!(normalize_locale_code("zh_tw"), "zh-TW");
    }

    #[test]
    fn builtin_catalog_has_non_empty_zh_and_en() {
        assert!(BUILTIN_I18N_ENTRIES.len() >= 40);
        for &(k, zh, en) in BUILTIN_I18N_ENTRIES {
            assert!(!k.is_empty());
            assert!(!zh.is_empty(), "missing zh for {k}");
            assert!(!en.is_empty(), "missing en for {k}");
        }
        assert_eq!(tr("zh-CN", "nav.overview"), "概览");
        assert_eq!(tr("en-US", "nav.overview"), "Overview");
    }

    #[test]
    fn external_locale_pack_discovers_and_falls_back() {
        let root = std::env::temp_dir().join(format!("flux_i18n_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let i18n_dir = root.join("i18n");
        fs::create_dir_all(&i18n_dir).unwrap();
        fs::write(
            i18n_dir.join("ja-JP.json"),
            r#"{
              "code": "ja-JP",
              "name": "Japanese",
              "native_name": "日本語",
              "author": "Community",
              "version": "1.0.0",
              "strings": {
                "nav.overview": "概要",
                "nav.library": "ライブラリ"
              }
            }"#,
        )
        .unwrap();

        let locales = list_available_locales(Some(&root));
        assert_eq!(locales.len(), 3);
        let ja = locales.iter().find(|l| l.code == "ja-JP").unwrap();
        assert_eq!(ja.native_name, "日本語");
        assert!(!ja.builtin);
        assert_eq!(ja.key_count, 2);

        let strings = load_locale_strings("ja-JP", Some(&root));
        assert_eq!(strings.get("nav.overview").map(String::as_str), Some("概要"));
        // Unspecified keys fall back to built-in en-US
        assert_eq!(
            strings.get("nav.hardware").map(String::as_str),
            Some("Hardware")
        );

        let _ = fs::remove_dir_all(&root);
    }
}
