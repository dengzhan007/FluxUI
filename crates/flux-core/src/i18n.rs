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
    // Handheld HUD compact category tabs & main screen
    ("hud.cat.all", "全部", "All"),
    ("hud.cat.recent", "最近", "Recent"),
    ("hud.cat.favorite", "收藏", "Fav"),
    ("hud.cat.handheld", "掌机", "Handheld"),
    ("hud.cat.cart_console", "卡带", "Cart"),
    ("hud.cat.disc_console", "光盘", "Disc"),
    ("hud.cat.arcade", "街机", "Arcade"),
    ("hud.cat.ports", "移植", "Ports"),
    ("hud.recent_title", "最近游玩", "Recent"),
    ("hud.favorite_title", "我的收藏", "Favorites"),
    ("hud.no_games", "暂无游戏", "No Games"),
    ("hud.empty_recent", "暂无游玩记录，启动任意游戏后自动记录", "No recent games yet — launch a game to track it"),
    ("hud.empty_favorite", "暂无收藏游戏，在列表按 SELECT 一键收藏", "No favorites yet — press SELECT on any game"),
    ("hud.suspended", "挂起中", "Suspended"),
    ("hud.suspended_short", "挂起", "Susp"),
    ("hud.badge_home_resume", "● HOME 秒回", "● HOME Resume"),
    ("hud.badge_continue", "● 续玩", "● Resume"),
    ("hud.play_time", "游玩时长", "Play Time"),
    ("hud.play_count", "游玩次数", "Play Count"),
    ("hud.core", "运行核心", "Core"),
    ("hud.unplayed", "未游玩", "Unplayed"),
    ("hud.osd_brightness", "亮度", "Brightness"),
    ("hud.ready_title", "准备好装入游戏", "Ready for Games"),
    ("hud.ready_sub", "将 ROM 放入对应平台目录即可自动识别：", "Place ROMs into platform folders to auto-detect:"),
    // Footer keycap hints
    ("footer.enter", "进入", "Open"),
    ("footer.resume", "继续", "Resume"),
    ("footer.launch", "启动", "Launch"),
    ("footer.all", "全部", "All"),
    ("footer.parent", "上级", "Up"),
    ("footer.back", "返回", "Back"),
    ("footer.search", "搜索", "Search"),
    ("footer.platform", "平台", "Systems"),
    ("footer.favorite", "收藏", "Fav"),
    ("footer.core_cloud", "核心/云", "Core/Cloud"),
    ("footer.menu", "菜单", "Menu"),
    // Handheld Settings Menu: categories, subpages, group headers, items & hints
    ("sys.title", "系统设置", "System Settings"),
    ("sys.breadcrumb_root", "设置", "Settings"),
    ("sys.cat.appearance", "界面与外观", "Appearance"),
    ("sys.cat.appearance.sub", "语言 · 主题 · 强调色 · 壁纸 · 字号 · 封面 · 动效", "Language · Theme · Accent · Wallpaper · Font · Cover"),
    ("sys.cat.display_audio", "屏幕与声音", "Display & Audio"),
    ("sys.cat.display_audio.sub", "亮度 · 蓝光 · 刷新率 · 音量 · 音效与背景音乐", "Brightness · Blue Light · Refresh · Volume · SFX & BGM"),
    ("sys.cat.game_video", "游戏与画面", "Game & Video"),
    ("sys.cat.game_video.sub", "快进 · FPS · 回溯 · 自动存档 · 着色器 · 遮罩", "Fast Forward · FPS · Rewind · Auto Save · Shaders · Bezels"),
    ("sys.cat.controls", "按键与操控", "Controls"),
    ("sys.cat.controls.sub", "按键映射 · 按键与快捷键说明 · 防抖 · 霍尔扳机", "Key Mapping · Controls Guide · Debounce · Hall Triggers"),
    ("sys.cat.network", "网络与共享", "Network & Sync"),
    ("sys.cat.network.sub", "Wi-Fi · 网络服务 · 云存档", "Wi-Fi · Network Services · Cloud Saves"),
    ("sys.cat.system", "硬件与系统", "Hardware & System"),
    ("sys.cat.system.sub", "性能 · 风扇 · 息屏 · 摇杆灯效 · Mod · 扫描 · 关于", "Performance · Fan · Sleep · Stick LED · Mods · Rescan · About"),
    ("sys.sub.led", "摇杆灯效", "Stick LED"),
    ("sys.group.theme_wallpaper", "语言与主题", "Language & Theme"),
    ("sys.group.layout_anim", "布局与动效", "Layout & Motion"),
    ("sys.group.display", "屏幕显示", "Display"),
    ("sys.group.audio", "声音与音效", "Audio"),
    ("sys.group.gameplay", "游玩体验", "Gameplay"),
    ("sys.group.video_filter", "画面与滤镜", "Video & Filters"),
    ("sys.group.bezel", "遮罩", "Bezels"),
    ("sys.group.keys_help", "按键与帮助", "Keys & Help"),
    ("sys.group.hw_input", "硬件输入", "Hardware Input"),
    ("sys.group.wifi_svc", "无线与服务", "Wi-Fi & Services"),
    ("sys.group.cloud", "云存档 (手动同步)", "Cloud Saves (Manual Sync)"),
    ("sys.group.perf_thermal", "性能与散热", "Performance & Thermal"),
    ("sys.group.sys_mgmt", "系统管理", "System Management"),
    ("sys.item.language", "界面语言", "Language"),
    ("sys.item.theme_select", "切换主题", "Theme"),
    ("sys.item.accent_mode", "强调色模式", "Accent Color"),
    ("sys.item.wallpaper", "背景壁纸", "Wallpaper"),
    ("sys.item.wallpaper_dim", "背景暗化遮罩", "Wallpaper Dim"),
    ("sys.item.font_scale", "界面字号", "Font Scale"),
    ("sys.item.cover_presentation", "封面展示样式", "Cover Style"),
    ("sys.item.list_layout", "列表浏览模式", "Browse Mode"),
    ("sys.item.show_recent_tab", "显示最近游玩", "Show Recent Tab"),
    ("sys.item.animation_speed", "动画速度", "Animation Speed"),
    ("sys.item.brightness", "屏幕亮度", "Brightness"),
    ("sys.item.blue_light", "护眼蓝光过滤", "Blue Light Filter"),
    ("sys.item.auto_refresh_rate", "自动切换刷新率", "Auto Refresh Rate"),
    ("sys.item.system_volume", "系统音量", "System Volume"),
    ("sys.item.ui_sfx", "界面音效", "UI Sound Effects"),
    ("sys.item.bgm_toggle", "背景音乐", "Background Music"),
    ("sys.item.fast_forward_rate", "快进倍率", "Fast Forward"),
    ("sys.item.show_fps", "FPS 显示", "Show FPS"),
    ("sys.item.rewind_mode", "时光回溯", "Rewind"),
    ("sys.item.auto_save_load", "自动读档 / 退出自动保存", "Auto Save / Load State"),
    ("sys.item.bios_boot_anim", "BIOS 开机动画", "BIOS Boot Animation"),
    ("sys.item.aspect_ratio", "画面比例", "Aspect Ratio"),
    ("sys.item.shader_filter", "画面着色器", "Video Shader"),
    ("sys.item.frame_blend", "GPU 帧混合", "GPU Frame Blending"),
    ("sys.item.handheld_color", "掌机校色", "Handheld Color"),
    ("sys.item.gb_palette", "GB 调色板", "GB Palette"),
    ("sys.item.bezel_overlay", "遮罩总开关", "Bezel Overlay"),
    ("sys.item.dynamic_bezel", "动态反射遮罩", "Dynamic Reflective Bezel"),
    ("sys.item.screenshots", "游戏截图相册", "Screenshot Gallery"),
    ("sys.item.hotkey_remap", "按键与快捷键映射", "Key & Hotkey Mapping"),
    ("sys.item.controls_guide", "按键与快捷键说明", "Controls Guide"),
    ("sys.item.dpad_debounce", "十字键防抖", "D-Pad Debounce"),
    ("sys.item.trigger_mode", "霍尔扳机模式", "Hall Trigger Mode"),
    ("sys.item.trigger_test", "摇杆与扳机校准", "Stick & Trigger Calibration"),
    ("sys.item.wifi_manager", "Wi-Fi 网络", "Wi-Fi Network"),
    ("sys.item.network_services", "网络服务 (Web/SMB/FTP/SSH)", "Network Services (Web/SMB/FTP/SSH)"),
    ("sys.item.cloud_sync_profile", "云存档方式", "Cloud Save Profile"),
    ("sys.item.cloud_sync_content", "云同步内容", "Cloud Sync Scope"),
    ("sys.item.power_profile", "性能模式", "Performance Profile"),
    ("sys.item.fan_mode", "风扇模式", "Fan Mode"),
    ("sys.item.auto_sleep", "自动息屏", "Auto Sleep"),
    ("sys.item.sleep_to_poweroff", "休眠转关机", "Sleep to Power Off"),
    ("sys.item.led_submenu", "摇杆灯效", "Stick LED Effects"),
    ("sys.item.usb_otg_mode", "USB 模式", "USB Mode"),
    ("sys.item.mods_manager", "Mod 与扩展包", "Mods & Extensions"),
    ("sys.item.rescan_library", "重新扫描游戏库", "Rescan Game Library"),
    ("sys.item.emmc_roms_hook", "原厂 eMMC 游戏库兼容", "Stock eMMC Library Bridge"),
    ("sys.item.date_time", "日期与时间", "Date & Time"),
    ("sys.item.about", "关于 FluxOS", "About FluxOS"),
    ("sys.item.led_control", "摇杆灯开关与亮度", "LED Power & Brightness"),
    ("sys.item.led_bgm_mode", "BGM 节拍律动", "BGM Audio Reactive"),
    ("sys.item.led_effect", "灯效模式", "LED Effect"),
    ("sys.item.led_color_source", "灯色来源", "LED Color Source"),
    ("sys.item.led_custom_color", "固定灯色", "Fixed LED Color"),
    ("sys.item.led_off_in_game", "游戏内摇杆灯", "LED In-Game"),
    ("sys.hint.level1", "[A] 进入分类   ·   [B / BACK] 关闭设置", "[A] Open   ·   [B / BACK] Close"),
    ("sys.hint.level2", "[◀▶ / A] 调整  ·  [L1/R1] 切分类  ·  [B] 返回  ·  [BACK] 关闭", "[◀▶ / A] Change  ·  [L1/R1] Switch  ·  [B] Back  ·  [BACK] Close"),
    ("sys.hint.level3_prefix", "[◀▶ / A] 调整   ·   [B] 返回", "[◀▶ / A] Change   ·   [B] Back to "),
    ("sys.hint.close_back", "   ·   [BACK] 关闭", "   ·   [BACK] Close"),
    ("sys.web_offline", "Web 管理: 未联网", "Web Console: Offline"),
    ("sys.web_prefix", "Web 管理: ", "Web Console: "),
    ("sys.items_unit", "项", "items"),
    ("common.on", "开启", "On"),
    ("common.off", "关闭", "Off"),
    ("common.show", "显示", "Show"),
    ("common.hide", "隐藏", "Hide"),
    // Power Menu
    ("power.title", "电源", "Power"),
    ("power.options", "电源选项", "Power Options"),
    ("power.battery", "电量", "Battery"),
    ("power.reboot", "重启", "Reboot"),
    ("power.reboot.sub", "保存数据并重新启动设备", "Save data and restart the device"),
    ("power.poweroff", "关机", "Power Off"),
    ("power.poweroff.sub", "安全保存并关闭电源", "Safely save and power off"),
    ("power.sleep", "休眠", "Sleep"),
    ("power.sleep.sub", "进入低功耗深度休眠，短按电源唤醒", "Low-power sleep; press Power to wake"),
    ("power.usb_storage", "USB 存储模式", "USB Storage Mode"),
    ("power.usb_storage.sub", "重启进入 U 盘模式读写 TF 卡", "Reboot into USB mass storage for SD card"),
    ("power.hint", "[A] 确认执行   ·   [B / BACK] 取消", "[A] Confirm   ·   [B / BACK] Cancel"),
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
        assert!(BUILTIN_I18N_ENTRIES.len() >= 100);
        for &(k, zh, en) in BUILTIN_I18N_ENTRIES {
            assert!(!k.is_empty());
            assert!(!zh.is_empty(), "missing zh for {k}");
            assert!(!en.is_empty(), "missing en for {k}");
        }
        assert_eq!(tr("zh-CN", "nav.overview"), "概览");
        assert_eq!(tr("en-US", "nav.overview"), "Overview");
        assert_eq!(tr("en-US", "sys.item.language"), "Language");
        assert_eq!(tr("en-US", "power.poweroff"), "Power Off");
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
