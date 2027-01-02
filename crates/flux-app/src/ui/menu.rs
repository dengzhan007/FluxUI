//! Handheld UI Settings Menu (6 top-level categories + Level-3 subpages) and Long-Press Power Menu.
//!
//! Design contract:
//! - Main UI settings menu is summoned/closed by physical `BACK` (`InputAction::Menu`).
//! - Inside the settings menu, `B` (`InputAction::Back`) navigates up one level
//!   (Level-3 subpage -> Level-2 category -> Level-1 category list -> close), while
//!   `HOME` (`InputAction::Home`) exits all open menus directly back to the pre-menu UI.
//! - Inside Level-2, `L1 / R1` (`InputAction::PrevCat` / `InputAction::NextCat`) switches
//!   directly to the previous / next category.
//! - Long-press Power (`>= 900ms`, `InputAction::PowerLongPress`) opens the 4-item Power Menu
//!   with default selection on `关机` (index `1`).

/// The 6 top-level categories of the main UI settings menu (1 page, zero scroll on 1024×768).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SysCategory {
    Appearance,
    DisplayAudio,
    GameVideo,
    Controls,
    Network,
    System,
}

impl SysCategory {
    pub const ALL: [SysCategory; 6] = [
        SysCategory::Appearance,
        SysCategory::DisplayAudio,
        SysCategory::GameVideo,
        SysCategory::Controls,
        SysCategory::Network,
        SysCategory::System,
    ];

    pub fn title(self) -> &'static str {
        match self {
            SysCategory::Appearance => "界面与外观",
            SysCategory::DisplayAudio => "屏幕与声音",
            SysCategory::GameVideo => "游戏与画面",
            SysCategory::Controls => "按键与操控",
            SysCategory::Network => "网络与共享",
            SysCategory::System => "硬件与系统",
        }
    }

    pub fn title_key(self) -> &'static str {
        match self {
            SysCategory::Appearance => "sys.cat.appearance",
            SysCategory::DisplayAudio => "sys.cat.display_audio",
            SysCategory::GameVideo => "sys.cat.game_video",
            SysCategory::Controls => "sys.cat.controls",
            SysCategory::Network => "sys.cat.network",
            SysCategory::System => "sys.cat.system",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            SysCategory::Appearance => "语言 · 主题 · 强调色 · 壁纸 · 字号 · 封面 · 动效",
            SysCategory::DisplayAudio => "亮度 · 蓝光 · 刷新率 · 音量 · 音效与背景音乐",
            SysCategory::GameVideo => "快进 · FPS · 回溯 · 自动存档 · 着色器 · 遮罩",
            SysCategory::Controls => "按键映射 · 按键与快捷键说明 · 防抖 · 霍尔扳机",
            SysCategory::Network => "Wi-Fi · 网络服务 · 云存档",
            SysCategory::System => "性能 · 风扇 · 息屏 · 摇杆灯效 · Mod · 扫描 · 关于",
        }
    }

    pub fn subtitle_key(self) -> &'static str {
        match self {
            SysCategory::Appearance => "sys.cat.appearance.sub",
            SysCategory::DisplayAudio => "sys.cat.display_audio.sub",
            SysCategory::GameVideo => "sys.cat.game_video.sub",
            SysCategory::Controls => "sys.cat.controls.sub",
            SysCategory::Network => "sys.cat.network.sub",
            SysCategory::System => "sys.cat.system.sub",
        }
    }

    pub fn from_index(idx: usize) -> Self {
        Self::ALL
            .get(idx)
            .copied()
            .unwrap_or(SysCategory::Appearance)
    }

    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|&c| c == self)
            .unwrap_or(0)
    }

    pub fn step(self, dir: i8) -> Self {
        let n = Self::ALL.len();
        let idx = self.index();
        let next = if dir < 0 {
            if idx == 0 {
                n - 1
            } else {
                idx - 1
            }
        } else {
            (idx + 1) % n
        };
        Self::ALL[next]
    }
}

/// Level-3 subpages nested under a Level-2 `SysCategory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SysSubPage {
    Led,
}

impl SysSubPage {
    pub fn title(self) -> &'static str {
        match self {
            SysSubPage::Led => "摇杆灯效",
        }
    }

    pub fn title_key(self) -> &'static str {
        match self {
            SysSubPage::Led => "sys.sub.led",
        }
    }

    pub fn parent_category(self) -> SysCategory {
        match self {
            SysSubPage::Led => SysCategory::System,
        }
    }

    pub fn items(self, vis: SysMenuVisibility) -> Vec<SysMenuItem> {
        match self {
            SysSubPage::Led => {
                let mut v = vec![SysMenuItem::LedControl];
                if vis.led_enabled {
                    v.push(SysMenuItem::LedBgmMode);
                    if !vis.led_effect_disabled {
                        v.push(SysMenuItem::LedEffect);
                    }
                    if !vis.led_color_source_disabled {
                        v.push(SysMenuItem::LedColorSource);
                    }
                    if !vis.led_custom_color_disabled {
                        v.push(SysMenuItem::LedCustomColor);
                    }
                    v.push(SysMenuItem::LedOffInGame);
                }
                v
            }
        }
    }
}

/// Dynamic visibility flags controlling true conditional hiding of dependent menu rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SysMenuVisibility {
    pub has_custom_wallpaper: bool,
    pub bezel_enabled: bool,
    pub cloud_enabled: bool,
    pub led_enabled: bool,
    pub led_effect_disabled: bool,
    pub led_color_source_disabled: bool,
    pub led_custom_color_disabled: bool,
}

impl Default for SysMenuVisibility {
    fn default() -> Self {
        Self {
            has_custom_wallpaper: false,
            bezel_enabled: true,
            cloud_enabled: false,
            led_enabled: true,
            led_effect_disabled: false,
            led_color_source_disabled: false,
            led_custom_color_disabled: true,
        }
    }
}

/// Concrete settings items inside each `SysCategory` and `SysSubPage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysMenuItem {
    // 1. 界面与外观 (Appearance)
    Language,
    ThemeSelect,
    AccentMode,
    Wallpaper,
    WallpaperDim,
    FontScale,
    CoverPresentation,
    ListLayout,
    ShowRecentTab,
    AnimationSpeed,

    // 2. 屏幕与声音 (DisplayAudio)
    Brightness,
    BlueLight,
    AutoRefreshRate,
    SystemVolume,
    UiSfx,
    BgmToggle,

    // 3. 游戏与画面 (GameVideo)
    FastForwardRate,
    ShowFps,
    RewindMode,
    AutoSaveLoad,
    BiosBootAnim,
    AspectRatio,
    ShaderFilter,
    FrameBlend,
    HandheldColor,
    GbPalette,
    BezelOverlay,
    DynamicBezel,
    Screenshots,

    // 4. 按键与操控 (Controls)
    HotkeyRemap,
    ControlsGuide,
    DpadDebounce,
    TriggerMode,
    TriggerTest,

    // 5. 网络与共享 (Network)
    WifiManager,
    NetworkServices,
    CloudSyncProfile,
    CloudSyncContent,

    // 6. 硬件与系统 (System)
    PowerProfile,
    FanMode,
    AutoSleep,
    SleepToPoweroff,
    LedSubmenu,
    UsbOtgMode,
    ModsManager,
    RescanLibrary,
    EmmcRomsHook,
    DateTime,
    About,

    // Level-3: 摇杆灯效 (SysSubPage::Led)
    LedControl,
    LedBgmMode,
    LedEffect,
    LedColorSource,
    LedCustomColor,
    LedOffInGame,
}

impl SysMenuItem {
    pub fn label(self) -> &'static str {
        match self {
            Self::Language => "界面语言",
            Self::ThemeSelect => "切换主题",
            Self::AccentMode => "强调色模式",
            Self::Wallpaper => "背景壁纸",
            Self::WallpaperDim => "背景暗化遮罩",
            Self::FontScale => "界面字号",
            Self::CoverPresentation => "封面展示样式",
            Self::ListLayout => "列表浏览模式",
            Self::ShowRecentTab => "显示最近游玩",
            Self::AnimationSpeed => "动画速度",

            Self::Brightness => "屏幕亮度",
            Self::BlueLight => "护眼蓝光过滤",
            Self::AutoRefreshRate => "自动切换刷新率",
            Self::SystemVolume => "系统音量",
            Self::UiSfx => "界面音效",
            Self::BgmToggle => "背景音乐",

            Self::FastForwardRate => "快进倍率",
            Self::ShowFps => "FPS 显示",
            Self::RewindMode => "时光回溯",
            Self::AutoSaveLoad => "自动读档 / 退出自动保存",
            Self::BiosBootAnim => "BIOS 开机动画",
            Self::AspectRatio => "画面比例",
            Self::ShaderFilter => "画面着色器",
            Self::FrameBlend => "GPU 帧混合",
            Self::HandheldColor => "掌机校色",
            Self::GbPalette => "GB 调色板",
            Self::BezelOverlay => "遮罩总开关",
            Self::DynamicBezel => "动态反射遮罩",
            Self::Screenshots => "游戏截图相册",

            Self::HotkeyRemap => "按键与快捷键映射",
            Self::ControlsGuide => "按键与快捷键说明",
            Self::DpadDebounce => "十字键防抖",
            Self::TriggerMode => "霍尔扳机模式",
            Self::TriggerTest => "摇杆与扳机校准",

            Self::WifiManager => "Wi-Fi 网络",
            Self::NetworkServices => "网络服务 (Web/SMB/FTP/SSH)",
            Self::CloudSyncProfile => "云存档方式",
            Self::CloudSyncContent => "云同步内容",

            Self::PowerProfile => "性能模式",
            Self::FanMode => "风扇模式",
            Self::AutoSleep => "自动息屏",
            Self::SleepToPoweroff => "休眠转关机",
            Self::LedSubmenu => "摇杆灯效",
            Self::UsbOtgMode => "USB 模式",
            Self::ModsManager => "Mod 与扩展包",
            Self::RescanLibrary => "重新扫描游戏库",
            Self::EmmcRomsHook => "原厂 eMMC 游戏库兼容",
            Self::DateTime => "日期与时间",
            Self::About => "关于 FluxOS",

            Self::LedControl => "摇杆灯开关与亮度",
            Self::LedBgmMode => "BGM 节拍律动",
            Self::LedEffect => "灯效模式",
            Self::LedColorSource => "灯色来源",
            Self::LedCustomColor => "固定灯色",
            Self::LedOffInGame => "游戏内摇杆灯",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Language => "sys.item.language",
            Self::ThemeSelect => "sys.item.theme_select",
            Self::AccentMode => "sys.item.accent_mode",
            Self::Wallpaper => "sys.item.wallpaper",
            Self::WallpaperDim => "sys.item.wallpaper_dim",
            Self::FontScale => "sys.item.font_scale",
            Self::CoverPresentation => "sys.item.cover_presentation",
            Self::ListLayout => "sys.item.list_layout",
            Self::ShowRecentTab => "sys.item.show_recent_tab",
            Self::AnimationSpeed => "sys.item.animation_speed",

            Self::Brightness => "sys.item.brightness",
            Self::BlueLight => "sys.item.blue_light",
            Self::AutoRefreshRate => "sys.item.auto_refresh_rate",
            Self::SystemVolume => "sys.item.system_volume",
            Self::UiSfx => "sys.item.ui_sfx",
            Self::BgmToggle => "sys.item.bgm_toggle",

            Self::FastForwardRate => "sys.item.fast_forward_rate",
            Self::ShowFps => "sys.item.show_fps",
            Self::RewindMode => "sys.item.rewind_mode",
            Self::AutoSaveLoad => "sys.item.auto_save_load",
            Self::BiosBootAnim => "sys.item.bios_boot_anim",
            Self::AspectRatio => "sys.item.aspect_ratio",
            Self::ShaderFilter => "sys.item.shader_filter",
            Self::FrameBlend => "sys.item.frame_blend",
            Self::HandheldColor => "sys.item.handheld_color",
            Self::GbPalette => "sys.item.gb_palette",
            Self::BezelOverlay => "sys.item.bezel_overlay",
            Self::DynamicBezel => "sys.item.dynamic_bezel",
            Self::Screenshots => "sys.item.screenshots",

            Self::HotkeyRemap => "sys.item.hotkey_remap",
            Self::ControlsGuide => "sys.item.controls_guide",
            Self::DpadDebounce => "sys.item.dpad_debounce",
            Self::TriggerMode => "sys.item.trigger_mode",
            Self::TriggerTest => "sys.item.trigger_test",

            Self::WifiManager => "sys.item.wifi_manager",
            Self::NetworkServices => "sys.item.network_services",
            Self::CloudSyncProfile => "sys.item.cloud_sync_profile",
            Self::CloudSyncContent => "sys.item.cloud_sync_content",

            Self::PowerProfile => "sys.item.power_profile",
            Self::FanMode => "sys.item.fan_mode",
            Self::AutoSleep => "sys.item.auto_sleep",
            Self::SleepToPoweroff => "sys.item.sleep_to_poweroff",
            Self::LedSubmenu => "sys.item.led_submenu",
            Self::UsbOtgMode => "sys.item.usb_otg_mode",
            Self::ModsManager => "sys.item.mods_manager",
            Self::RescanLibrary => "sys.item.rescan_library",
            Self::EmmcRomsHook => "sys.item.emmc_roms_hook",
            Self::DateTime => "sys.item.date_time",
            Self::About => "sys.item.about",

            Self::LedControl => "sys.item.led_control",
            Self::LedBgmMode => "sys.item.led_bgm_mode",
            Self::LedEffect => "sys.item.led_effect",
            Self::LedColorSource => "sys.item.led_color_source",
            Self::LedCustomColor => "sys.item.led_custom_color",
            Self::LedOffInGame => "sys.item.led_off_in_game",
        }
    }

    /// Optional section group label shown as a compact strip above the first item of each sub-group.
    pub fn group_header(self) -> Option<&'static str> {
        match self {
            Self::Language => Some("语言与主题"),
            Self::FontScale => Some("布局与动效"),
            Self::Brightness => Some("屏幕显示"),
            Self::SystemVolume => Some("声音与音效"),
            Self::FastForwardRate => Some("游玩体验"),
            Self::AspectRatio => Some("画面与滤镜"),
            Self::BezelOverlay => Some("遮罩"),
            Self::HotkeyRemap => Some("按键与帮助"),
            Self::DpadDebounce => Some("硬件输入"),
            Self::WifiManager => Some("无线与服务"),
            Self::CloudSyncProfile => Some("云存档 (手动同步)"),
            Self::PowerProfile => Some("性能与散热"),
            Self::ModsManager => Some("系统管理"),
            _ => None,
        }
    }

    pub fn group_header_key(self) -> Option<&'static str> {
        match self {
            Self::Language => Some("sys.group.theme_wallpaper"),
            Self::FontScale => Some("sys.group.layout_anim"),
            Self::Brightness => Some("sys.group.display"),
            Self::SystemVolume => Some("sys.group.audio"),
            Self::FastForwardRate => Some("sys.group.gameplay"),
            Self::AspectRatio => Some("sys.group.video_filter"),
            Self::BezelOverlay => Some("sys.group.bezel"),
            Self::HotkeyRemap => Some("sys.group.keys_help"),
            Self::DpadDebounce => Some("sys.group.hw_input"),
            Self::WifiManager => Some("sys.group.wifi_svc"),
            Self::CloudSyncProfile => Some("sys.group.cloud"),
            Self::PowerProfile => Some("sys.group.perf_thermal"),
            Self::ModsManager => Some("sys.group.sys_mgmt"),
            _ => None,
        }
    }

    /// Return the visible items for a category with true conditional hiding applied.
    pub fn items_for_category(cat: SysCategory, vis: SysMenuVisibility) -> Vec<SysMenuItem> {
        match cat {
            SysCategory::Appearance => {
                let mut v = vec![Self::Language, Self::ThemeSelect, Self::AccentMode, Self::Wallpaper];
                if vis.has_custom_wallpaper {
                    v.push(Self::WallpaperDim);
                }
                v.extend([
                    Self::FontScale,
                    Self::CoverPresentation,
                    Self::ListLayout,
                    Self::ShowRecentTab,
                    Self::AnimationSpeed,
                ]);
                v
            }
            SysCategory::DisplayAudio => vec![
                Self::Brightness,
                Self::BlueLight,
                Self::AutoRefreshRate,
                Self::SystemVolume,
                Self::UiSfx,
                Self::BgmToggle,
            ],
            SysCategory::GameVideo => {
                let mut v = vec![
                    Self::FastForwardRate,
                    Self::ShowFps,
                    Self::RewindMode,
                    Self::AutoSaveLoad,
                    Self::BiosBootAnim,
                    Self::AspectRatio,
                    Self::ShaderFilter,
                    Self::FrameBlend,
                    Self::HandheldColor,
                    Self::GbPalette,
                    Self::BezelOverlay,
                ];
                if vis.bezel_enabled {
                    v.push(Self::DynamicBezel);
                }
                v.push(Self::Screenshots);
                v
            }
            SysCategory::Controls => vec![
                Self::HotkeyRemap,
                Self::ControlsGuide,
                Self::DpadDebounce,
                Self::TriggerMode,
                Self::TriggerTest,
            ],
            SysCategory::Network => {
                let mut v = vec![Self::WifiManager];
                v.push(Self::NetworkServices);
                v.push(Self::CloudSyncProfile);
                if vis.cloud_enabled {
                    v.push(Self::CloudSyncContent);
                }
                v
            }
            SysCategory::System => vec![
                Self::PowerProfile,
                Self::FanMode,
                Self::AutoSleep,
                Self::SleepToPoweroff,
                Self::LedSubmenu,
                Self::UsbOtgMode,
                Self::ModsManager,
                Self::RescanLibrary,
                Self::EmmcRomsHook,
                Self::DateTime,
                Self::About,
            ],
        }
    }
}

/// Three-level state for the main UI settings menu.
#[derive(Debug, Clone)]
pub struct SysMenuState {
    pub open: bool,
    /// Selected top-level category index (`0..6`).
    pub category_idx: usize,
    /// `None` = Level-1 (6 top-level categories); `Some(cat)` = Level-2 category item list.
    pub active_category: Option<SysCategory>,
    /// `Some(sub)` = Level-3 subpage nested under `active_category`.
    pub sub_page: Option<SysSubPage>,
    /// Selected item index inside the active Level-2 or Level-3 list.
    pub item_idx: usize,
    /// Scroll offset inside the active Level-2 or Level-3 list.
    pub item_scroll: usize,
    /// Saved Level-2 cursor position restored when exiting a Level-3 subpage.
    pub saved_parent_item_idx: usize,
    pub saved_parent_item_scroll: usize,
}

impl Default for SysMenuState {
    fn default() -> Self {
        Self {
            open: false,
            category_idx: 0,
            active_category: None,
            sub_page: None,
            item_idx: 0,
            item_scroll: 0,
            saved_parent_item_idx: 0,
            saved_parent_item_scroll: 0,
        }
    }
}

impl SysMenuState {
    pub fn open_menu(&mut self) {
        self.open = true;
        self.active_category = None;
        self.sub_page = None;
        self.item_idx = 0;
        self.item_scroll = 0;
        self.saved_parent_item_idx = 0;
        self.saved_parent_item_scroll = 0;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.active_category = None;
        self.sub_page = None;
        self.item_idx = 0;
        self.item_scroll = 0;
        self.saved_parent_item_idx = 0;
        self.saved_parent_item_scroll = 0;
    }

    /// `B` button behavior: pop one level (Level-3 -> Level-2 -> Level-1 -> close).
    /// Returns `true` if the menu is now closed.
    pub fn go_back(&mut self) -> bool {
        if let Some(sub) = self.sub_page.take() {
            self.active_category = Some(sub.parent_category());
            self.category_idx = sub.parent_category().index();
            self.item_idx = self.saved_parent_item_idx;
            self.item_scroll = self.saved_parent_item_scroll;
            false
        } else if self.active_category.is_some() {
            self.active_category = None;
            self.item_idx = 0;
            self.item_scroll = 0;
            false
        } else {
            self.close();
            true
        }
    }

    pub fn enter_selected_category(&mut self) {
        let cat = SysCategory::from_index(self.category_idx);
        self.active_category = Some(cat);
        self.sub_page = None;
        self.item_idx = 0;
        self.item_scroll = 0;
    }

    pub fn enter_sub_page(&mut self, sub: SysSubPage) {
        self.saved_parent_item_idx = self.item_idx;
        self.saved_parent_item_scroll = self.item_scroll;
        self.active_category = Some(sub.parent_category());
        self.category_idx = sub.parent_category().index();
        self.sub_page = Some(sub);
        self.item_idx = 0;
        self.item_scroll = 0;
    }

    /// Switch directly to previous/next category while in Level-2 (`L1 / R1`).
    /// No-op in Level-1 or Level-3. Returns the new category if switched.
    pub fn switch_category(&mut self, dir: i8) -> Option<SysCategory> {
        if self.sub_page.is_some() {
            return None;
        }
        let cat = self.active_category?;
        let next = cat.step(dir);
        self.active_category = Some(next);
        self.category_idx = next.index();
        self.item_idx = 0;
        self.item_scroll = 0;
        Some(next)
    }

    pub fn visible_items(&self, vis: SysMenuVisibility) -> Vec<SysMenuItem> {
        if let Some(sub) = self.sub_page {
            sub.items(vis)
        } else if let Some(cat) = self.active_category {
            SysMenuItem::items_for_category(cat, vis)
        } else {
            Vec::new()
        }
    }

    pub fn clamp_selection(&mut self, vis: SysMenuVisibility, visible_rows: usize) {
        if self.active_category.is_none() && self.sub_page.is_none() {
            return;
        }
        let count = self.visible_items(vis).len();
        if count == 0 {
            self.item_idx = 0;
            self.item_scroll = 0;
            return;
        }
        if self.item_idx >= count {
            self.item_idx = count - 1;
        }
        let rows = visible_rows.max(1);
        let max_scroll = count.saturating_sub(rows);
        if self.item_scroll > max_scroll {
            self.item_scroll = max_scroll;
        }
        self.ensure_item_visible(rows);
    }

    pub fn move_up(&mut self, vis: SysMenuVisibility, visible_rows: usize) {
        if self.active_category.is_some() || self.sub_page.is_some() {
            let count = self.visible_items(vis).len();
            if count == 0 {
                return;
            }
            self.item_idx = if self.item_idx == 0 {
                count - 1
            } else {
                self.item_idx - 1
            };
            self.ensure_item_visible(visible_rows);
        } else {
            let count = SysCategory::ALL.len();
            self.category_idx = if self.category_idx == 0 {
                count - 1
            } else {
                self.category_idx - 1
            };
        }
    }

    pub fn move_down(&mut self, vis: SysMenuVisibility, visible_rows: usize) {
        if self.active_category.is_some() || self.sub_page.is_some() {
            let count = self.visible_items(vis).len();
            if count == 0 {
                return;
            }
            self.item_idx = (self.item_idx + 1) % count;
            self.ensure_item_visible(visible_rows);
        } else {
            let count = SysCategory::ALL.len();
            self.category_idx = (self.category_idx + 1) % count;
        }
    }

    pub fn current_item(&self, vis: SysMenuVisibility) -> Option<SysMenuItem> {
        let items = self.visible_items(vis);
        items.get(self.item_idx).copied()
    }

    pub fn ensure_item_visible(&mut self, visible_rows: usize) {
        let rows = visible_rows.max(1);
        if self.item_idx < self.item_scroll {
            self.item_scroll = self.item_idx;
        } else if self.item_idx >= self.item_scroll + rows {
            self.item_scroll = self.item_idx + 1 - rows;
        }
    }
}

/// The 4 actions in the long-press Power Menu (default on `PowerOff`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Reboot,
    PowerOff,
    Sleep,
    UsbStorage,
}

impl PowerAction {
    pub const ALL: [PowerAction; 4] = [
        PowerAction::Reboot,
        PowerAction::PowerOff,
        PowerAction::Sleep,
        PowerAction::UsbStorage,
    ];

    pub const DEFAULT_INDEX: usize = 1; // 关机

    pub fn label(self) -> &'static str {
        match self {
            PowerAction::Reboot => "重启",
            PowerAction::PowerOff => "关机",
            PowerAction::Sleep => "休眠",
            PowerAction::UsbStorage => "USB 存储模式",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            PowerAction::Reboot => "power.reboot",
            PowerAction::PowerOff => "power.poweroff",
            PowerAction::Sleep => "power.sleep",
            PowerAction::UsbStorage => "power.usb_storage",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            PowerAction::Reboot => "保存数据并重新启动设备",
            PowerAction::PowerOff => "安全保存并关闭电源",
            PowerAction::Sleep => "进入低功耗深度休眠，短按电源唤醒",
            PowerAction::UsbStorage => "重启进入 U 盘模式读写 TF 卡",
        }
    }

    pub fn subtitle_key(self) -> &'static str {
        match self {
            PowerAction::Reboot => "power.reboot.sub",
            PowerAction::PowerOff => "power.poweroff.sub",
            PowerAction::Sleep => "power.sleep.sub",
            PowerAction::UsbStorage => "power.usb_storage.sub",
        }
    }

    pub fn is_destructive(self) -> bool {
        matches!(self, PowerAction::PowerOff)
    }

    pub fn from_index(idx: usize) -> Self {
        Self::ALL.get(idx).copied().unwrap_or(PowerAction::PowerOff)
    }
}

/// Modal state for the long-press Power Menu (shared by main UI and in-game).
#[derive(Debug, Clone)]
pub struct PowerMenuState {
    pub open: bool,
    pub selected_idx: usize,
}

impl Default for PowerMenuState {
    fn default() -> Self {
        Self {
            open: false,
            selected_idx: PowerAction::DEFAULT_INDEX,
        }
    }
}

impl PowerMenuState {
    pub fn open_default(&mut self) {
        self.open = true;
        self.selected_idx = PowerAction::DEFAULT_INDEX;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.selected_idx = PowerAction::DEFAULT_INDEX;
    }

    pub fn move_up(&mut self) {
        let n = PowerAction::ALL.len();
        self.selected_idx = if self.selected_idx == 0 {
            n - 1
        } else {
            self.selected_idx - 1
        };
    }

    pub fn move_down(&mut self) {
        let n = PowerAction::ALL.len();
        self.selected_idx = (self.selected_idx + 1) % n;
    }

    pub fn selected_action(&self) -> PowerAction {
        PowerAction::from_index(self.selected_idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sys_menu_has_six_redesigned_categories() {
        assert_eq!(SysCategory::ALL.len(), 6);
        assert_eq!(SysCategory::Appearance.title(), "界面与外观");
        assert_eq!(SysCategory::DisplayAudio.title(), "屏幕与声音");
        assert_eq!(SysCategory::GameVideo.title(), "游戏与画面");
        assert_eq!(SysCategory::Controls.title(), "按键与操控");
        assert_eq!(SysCategory::Network.title(), "网络与共享");
        assert_eq!(SysCategory::System.title(), "硬件与系统");
    }

    #[test]
    fn items_match_redesigned_ia_and_conditional_hiding() {
        let vis_min = SysMenuVisibility {
            has_custom_wallpaper: false,
            bezel_enabled: false,
            cloud_enabled: false,
            led_enabled: false,
            led_effect_disabled: true,
            led_color_source_disabled: true,
            led_custom_color_disabled: true,
        };
        let vis_max = SysMenuVisibility {
            has_custom_wallpaper: true,
            bezel_enabled: true,
            cloud_enabled: true,
            led_enabled: true,
            led_effect_disabled: false,
            led_color_source_disabled: false,
            led_custom_color_disabled: false,
        };

        let app_min = SysMenuItem::items_for_category(SysCategory::Appearance, vis_min);
        let app_max = SysMenuItem::items_for_category(SysCategory::Appearance, vis_max);
        assert_eq!(app_min.first(), Some(&SysMenuItem::Language));
        assert!(!app_min.contains(&SysMenuItem::WallpaperDim));
        assert!(app_max.contains(&SysMenuItem::WallpaperDim));
        assert!(app_max.contains(&SysMenuItem::AnimationSpeed));

        let gv_min = SysMenuItem::items_for_category(SysCategory::GameVideo, vis_min);
        let gv_max = SysMenuItem::items_for_category(SysCategory::GameVideo, vis_max);
        assert!(gv_min.contains(&SysMenuItem::RewindMode));
        assert!(!gv_min.contains(&SysMenuItem::DynamicBezel));
        assert!(gv_max.contains(&SysMenuItem::DynamicBezel));

        let ctrl = SysMenuItem::items_for_category(SysCategory::Controls, vis_max);
        assert!(ctrl.contains(&SysMenuItem::ControlsGuide));
        assert_eq!(ctrl.len(), 5);

        let net_min = SysMenuItem::items_for_category(SysCategory::Network, vis_min);
        let net_max = SysMenuItem::items_for_category(SysCategory::Network, vis_max);
        assert!(!net_min.contains(&SysMenuItem::CloudSyncContent));
        assert!(net_max.contains(&SysMenuItem::CloudSyncContent));

        let sys = SysMenuItem::items_for_category(SysCategory::System, vis_max);
        assert!(sys.contains(&SysMenuItem::FanMode));
        assert!(sys.contains(&SysMenuItem::LedSubmenu));
        assert!(!sys.contains(&SysMenuItem::LedControl));
    }

    #[test]
    fn sys_menu_l1_r1_switches_categories_in_level2_only() {
        let mut m = SysMenuState::default();
        m.open_menu();
        assert_eq!(m.switch_category(1), None);

        m.enter_selected_category();
        assert_eq!(m.active_category, Some(SysCategory::Appearance));
        m.item_idx = 3;
        m.item_scroll = 1;

        assert_eq!(m.switch_category(1), Some(SysCategory::DisplayAudio));
        assert_eq!(m.item_idx, 0);
        assert_eq!(m.item_scroll, 0);

        assert_eq!(m.switch_category(-1), Some(SysCategory::Appearance));
        assert_eq!(m.switch_category(-1), Some(SysCategory::System));
        assert_eq!(m.category_idx, 5);

        // No-op inside Level-3 LED subpage
        m.enter_sub_page(SysSubPage::Led);
        assert_eq!(m.switch_category(1), None);
        assert_eq!(m.sub_page, Some(SysSubPage::Led));
    }

    #[test]
    fn sys_menu_three_level_led_subpage_and_clamping() {
        let vis_on = SysMenuVisibility {
            led_enabled: true,
            led_effect_disabled: false,
            led_color_source_disabled: false,
            led_custom_color_disabled: false,
            ..SysMenuVisibility::default()
        };
        let vis_off = SysMenuVisibility {
            led_enabled: false,
            ..vis_on
        };

        let mut m = SysMenuState::default();
        m.open_menu();
        m.category_idx = SysCategory::System.index();
        m.enter_selected_category();
        m.item_idx = 4; // LedSubmenu
        m.item_scroll = 1;

        m.enter_sub_page(SysSubPage::Led);
        assert_eq!(m.sub_page, Some(SysSubPage::Led));
        assert_eq!(m.visible_items(vis_on).len(), 6);
        assert_eq!(m.visible_items(vis_off), vec![SysMenuItem::LedControl]);

        m.item_idx = 5;
        m.clamp_selection(vis_off, 7);
        assert_eq!(m.item_idx, 0);
        assert_eq!(m.item_scroll, 0);

        // First B pops Level-3 -> Level-2 (restoring LedSubmenu position)
        assert!(!m.go_back());
        assert_eq!(m.sub_page, None);
        assert_eq!(m.active_category, Some(SysCategory::System));
        assert_eq!(m.item_idx, 4);
        assert_eq!(m.item_scroll, 1);

        // Second B pops Level-2 -> Level-1
        assert!(!m.go_back());
        assert!(m.open);
        assert_eq!(m.active_category, None);

        // Third B closes menu
        assert!(m.go_back());
        assert!(!m.open);
    }

    #[test]
    fn power_menu_defaults_to_poweroff_and_has_four_items() {
        assert_eq!(PowerAction::ALL.len(), 4);
        let mut p = PowerMenuState::default();
        p.open_default();
        assert!(p.open);
        assert_eq!(p.selected_idx, 1);
        assert_eq!(p.selected_action(), PowerAction::PowerOff);
        assert_eq!(p.selected_action().label(), "关机");

        p.move_up();
        assert_eq!(p.selected_action(), PowerAction::Reboot);
        p.move_down();
        p.move_down();
        assert_eq!(p.selected_action(), PowerAction::Sleep);
        p.move_down();
        assert_eq!(p.selected_action(), PowerAction::UsbStorage);
        assert_eq!(p.selected_action().label(), "USB 存储模式");
        p.move_down();
        assert_eq!(p.selected_action(), PowerAction::Reboot);
    }
}
