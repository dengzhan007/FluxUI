//! linkSlot-aligned UI Settings Menu (6 top-level categories) and Long-Press Power Menu (4 items).
//!
//! Design contract:
//! - Main UI settings menu is summoned/closed by physical `BACK` (`InputAction::Menu`).
//! - Inside the settings menu, `B` (`InputAction::Back`) navigates up one level (sub-items ->
//!   top-level categories -> close), while `HOME` (`InputAction::Home`) exits all open menus
//!   directly back to the pre-menu UI position.
//! - Long-press Power (`>= 900ms`, `InputAction::PowerLongPress`) opens the 4-item Power Menu
//!   with default selection on `关机` (index `1`).

/// The 6 top-level categories of the main UI settings menu (linkSlot-aligned, 1 page, zero scroll).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysCategory {
    Display,
    MainUi,
    Game,
    Controls,
    Network,
    System,
}

impl SysCategory {
    pub const ALL: [SysCategory; 6] = [
        SysCategory::Display,
        SysCategory::MainUi,
        SysCategory::Game,
        SysCategory::Controls,
        SysCategory::Network,
        SysCategory::System,
    ];

    pub fn title(self) -> &'static str {
        match self {
            SysCategory::Display => "画面",
            SysCategory::MainUi => "主界面",
            SysCategory::Game => "游戏",
            SysCategory::Controls => "按键与快捷键",
            SysCategory::Network => "网络",
            SysCategory::System => "系统",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            SysCategory::Display => "亮度 · 滤镜 · 校色 · 边框 · 主题与动效",
            SysCategory::MainUi => "字号 · 封面样式 · 列表模式 · 音量与音效",
            SysCategory::Game => "快进倍率 · FPS · 自动存档 · BIOS 开机动画",
            SysCategory::Controls => "快捷键一览 · 按键映射 · 十字键防抖",
            SysCategory::Network => "Wi-Fi · 云存档方式 · Web/SMB/FTP/SSH · 蓝牙",
            SysCategory::System => "性能 · 息屏 · 灯效 · Mod · 扫描 · 关于",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&c| c == self).unwrap_or(0)
    }

    pub fn from_index(idx: usize) -> Self {
        Self::ALL.get(idx).copied().unwrap_or(SysCategory::Display)
    }
}

/// Concrete settings items inside each `SysCategory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysMenuItem {
    // 1. 画面 (Display)
    Brightness,
    BlueLight,
    AutoRefreshRate,
    AspectRatio,
    ShaderFilter,
    FrameBlend,
    HandheldColor,
    GbPalette,
    BezelOverlay,
    PlatformBezel,
    DynamicBezel,
    ThemeSelect,
    AccentMode,
    DynamicBg,
    Wallpaper,
    WallpaperDim,
    AnimationSpeed,

    // 2. 主界面 (MainUi)
    FontScale,
    CoverPresentation,
    ListLayout,
    ShowRecentTab,
    SystemVolume,
    UiSfx,
    BgmToggle,
    MainControlsHelp,

    // 3. 游戏 (Game)
    FastForwardRate,
    ShowFps,
    AutoSaveLoad,
    BiosBootAnim,
    BiosBootFile,

    // 4. 按键与快捷键 (Controls)
    HotkeyOverview,
    HotkeyRemap,
    DpadDebounce,
    TriggerMode,
    TriggerTest,

    // 5. 网络 (Network)
    WifiManager,
    CloudSyncProfile,
    CloudSyncContent,
    NetworkServices,
    BluetoothManager,

    // 6. 系统 (System)
    PowerProfile,
    AutoSleep,
    LedControl,
    LedBgmMode,
    LedEffect,
    LedColorSource,
    LedCustomColor,
    LedOffInGame,
    ModsManager,
    RescanLibrary,
    EmmcRomsHook,
    DateTime,
    About,
}

impl SysMenuItem {
    pub fn label(self) -> &'static str {
        match self {
            Self::Brightness => "屏幕亮度",
            Self::BlueLight => "护眼蓝光过滤",
            Self::AutoRefreshRate => "自动切换刷新率",
            Self::AspectRatio => "画面比例",
            Self::ShaderFilter => "画面着色器",
            Self::FrameBlend => "GPU 帧混合",
            Self::HandheldColor => "掌机校色",
            Self::GbPalette => "GB 调色板",
            Self::BezelOverlay => "遮罩总开关",
            Self::PlatformBezel => "平台遮罩",
            Self::DynamicBezel => "动态反射遮罩",
            Self::ThemeSelect => "切换主题",
            Self::AccentMode => "强调色模式",
            Self::DynamicBg => "动态壁纸",
            Self::Wallpaper => "背景壁纸",
            Self::WallpaperDim => "壁纸暗化遮罩",
            Self::AnimationSpeed => "动画速度",

            Self::FontScale => "界面字号",
            Self::CoverPresentation => "封面展示样式",
            Self::ListLayout => "列表浏览模式",
            Self::ShowRecentTab => "显示最近游玩",
            Self::SystemVolume => "系统音量",
            Self::UiSfx => "界面音效",
            Self::BgmToggle => "背景音乐",
            Self::MainControlsHelp => "主界面按键说明",

            Self::FastForwardRate => "快进倍率",
            Self::ShowFps => "FPS 显示",
            Self::AutoSaveLoad => "自动读档 / 退出自动保存",
            Self::BiosBootAnim => "BIOS 开机动画",
            Self::BiosBootFile => "当前平台 BIOS 文件",

            Self::HotkeyOverview => "快捷键一览",
            Self::HotkeyRemap => "按键与快捷键映射",
            Self::DpadDebounce => "十字键防抖",
            Self::TriggerMode => "霍尔扳机模式",
            Self::TriggerTest => "霍尔扳机实时测试",

            Self::WifiManager => "Wi-Fi 网络",
            Self::CloudSyncProfile => "云存档方式",
            Self::CloudSyncContent => "云同步内容",
            Self::NetworkServices => "网络服务 (Web/SMB/FTP/SSH)",
            Self::BluetoothManager => "蓝牙设备",

            Self::PowerProfile => "性能模式",
            Self::AutoSleep => "自动息屏",
            Self::LedControl => "摇杆灯开关与亮度",
            Self::LedBgmMode => "BGM 节拍律动",
            Self::LedEffect => "灯效模式",
            Self::LedColorSource => "灯色来源",
            Self::LedCustomColor => "固定灯色",
            Self::LedOffInGame => "游戏内摇杆灯",
            Self::ModsManager => "Mod 与扩展包",
            Self::RescanLibrary => "重新扫描游戏库",
            Self::EmmcRomsHook => "原厂 eMMC 游戏库兼容",
            Self::DateTime => "日期与时间",
            Self::About => "关于 FluxOS",
        }
    }

    /// Optional section group label shown above the first item of each sub-group.
    pub fn group_header(self) -> Option<&'static str> {
        match self {
            Self::Brightness => Some("屏幕与亮度"),
            Self::AspectRatio => Some("画面效果"),
            Self::BezelOverlay => Some("遮罩"),
            Self::ThemeSelect => Some("主题与动效"),
            Self::FontScale => Some("外观与显示"),
            Self::SystemVolume => Some("声音与音效"),
            Self::MainControlsHelp => Some("主界面按键"),
            Self::WifiManager => Some("无线连接"),
            Self::CloudSyncProfile => Some("云存档 (手动同步)"),
            Self::NetworkServices => Some("共享与外部设备"),
            Self::PowerProfile => Some("性能与电源"),
            Self::LedControl => Some("摇杆灯效"),
            Self::ModsManager => Some("系统管理"),
            _ => None,
        }
    }

    /// Return the visible items for a category. Bluetooth is hidden when `!bt_available`.
    pub fn items_for_category(cat: SysCategory, bt_available: bool) -> Vec<SysMenuItem> {
        match cat {
            SysCategory::Display => vec![
                Self::Brightness,
                Self::BlueLight,
                Self::AutoRefreshRate,
                Self::AspectRatio,
                Self::ShaderFilter,
                Self::FrameBlend,
                Self::HandheldColor,
                Self::GbPalette,
                Self::BezelOverlay,
                Self::PlatformBezel,
                Self::DynamicBezel,
                Self::ThemeSelect,
                Self::AccentMode,
                Self::DynamicBg,
                Self::Wallpaper,
                Self::WallpaperDim,
                Self::AnimationSpeed,
            ],
            SysCategory::MainUi => vec![
                Self::FontScale,
                Self::CoverPresentation,
                Self::ListLayout,
                Self::ShowRecentTab,
                Self::SystemVolume,
                Self::UiSfx,
                Self::BgmToggle,
                Self::MainControlsHelp,
            ],
            SysCategory::Game => vec![
                Self::FastForwardRate,
                Self::ShowFps,
                Self::AutoSaveLoad,
                Self::BiosBootAnim,
                Self::BiosBootFile,
            ],
            SysCategory::Controls => vec![
                Self::HotkeyOverview,
                Self::HotkeyRemap,
                Self::DpadDebounce,
                Self::TriggerMode,
                Self::TriggerTest,
            ],
            SysCategory::Network => {
                let mut v = vec![
                    Self::WifiManager,
                    Self::CloudSyncProfile,
                    Self::CloudSyncContent,
                    Self::NetworkServices,
                ];
                if bt_available {
                    v.push(Self::BluetoothManager);
                }
                v
            }
            SysCategory::System => vec![
                Self::PowerProfile,
                Self::AutoSleep,
                Self::LedControl,
                Self::LedBgmMode,
                Self::LedEffect,
                Self::LedColorSource,
                Self::LedCustomColor,
                Self::LedOffInGame,
                Self::ModsManager,
                Self::RescanLibrary,
                Self::EmmcRomsHook,
                Self::DateTime,
                Self::About,
            ],
        }
    }
}

/// Two-level state for the main UI settings menu.
#[derive(Debug, Clone)]
pub struct SysMenuState {
    pub open: bool,
    /// Selected top-level category index (`0..6`).
    pub category_idx: usize,
    /// `None` = viewing the 6 top-level categories; `Some(cat)` = inside a category's item list.
    pub active_category: Option<SysCategory>,
    /// Selected item index inside `active_category`.
    pub item_idx: usize,
    /// Scroll offset inside `active_category` when items exceed visible rows.
    pub item_scroll: usize,
}

impl Default for SysMenuState {
    fn default() -> Self {
        Self {
            open: false,
            category_idx: 0,
            active_category: None,
            item_idx: 0,
            item_scroll: 0,
        }
    }
}

impl SysMenuState {
    pub fn open_menu(&mut self) {
        self.open = true;
        self.active_category = None;
        self.item_idx = 0;
        self.item_scroll = 0;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.active_category = None;
        self.item_idx = 0;
        self.item_scroll = 0;
    }

    /// `B` button behavior: go up one level (sub-items -> category list -> close).
    /// Returns `true` if the menu is now closed.
    pub fn go_back(&mut self) -> bool {
        if self.active_category.is_some() {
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
        self.item_idx = 0;
        self.item_scroll = 0;
    }

    pub fn move_up(&mut self, bt_available: bool, visible_rows: usize) {
        if let Some(cat) = self.active_category {
            let count = SysMenuItem::items_for_category(cat, bt_available).len();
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

    pub fn move_down(&mut self, bt_available: bool, visible_rows: usize) {
        if let Some(cat) = self.active_category {
            let count = SysMenuItem::items_for_category(cat, bt_available).len();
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

    pub fn current_item(&self, bt_available: bool) -> Option<SysMenuItem> {
        let cat = self.active_category?;
        let items = SysMenuItem::items_for_category(cat, bt_available);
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

    pub fn subtitle(self) -> &'static str {
        match self {
            PowerAction::Reboot => "保存数据并重新启动设备",
            PowerAction::PowerOff => "安全保存并关闭电源",
            PowerAction::Sleep => "进入低功耗深度休眠，短按电源唤醒",
            PowerAction::UsbStorage => "重启进入 U 盘模式读写 TF 卡",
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
    fn sys_menu_has_six_linkslot_categories() {
        assert_eq!(SysCategory::ALL.len(), 6);
        assert_eq!(SysCategory::Display.title(), "画面");
        assert_eq!(SysCategory::MainUi.title(), "主界面");
        assert_eq!(SysCategory::Game.title(), "游戏");
        assert_eq!(SysCategory::Controls.title(), "按键与快捷键");
        assert_eq!(SysCategory::Network.title(), "网络");
        assert_eq!(SysCategory::System.title(), "系统");
    }

    #[test]
    fn animation_speed_lives_in_display_and_bgm_volume_is_hidden() {
        let display = SysMenuItem::items_for_category(SysCategory::Display, false);
        let main_ui = SysMenuItem::items_for_category(SysCategory::MainUi, false);
        assert!(display.contains(&SysMenuItem::AnimationSpeed));
        assert!(!main_ui.contains(&SysMenuItem::AnimationSpeed));
        assert!(main_ui.contains(&SysMenuItem::BgmToggle));
        assert!(main_ui.iter().all(|item| item.label() != "BGM 音量"));
    }

    #[test]
    fn bluetooth_item_hides_when_unavailable() {
        let with_bt = SysMenuItem::items_for_category(SysCategory::Network, true);
        let without_bt = SysMenuItem::items_for_category(SysCategory::Network, false);
        assert!(with_bt.contains(&SysMenuItem::BluetoothManager));
        assert!(!without_bt.contains(&SysMenuItem::BluetoothManager));
        assert!(without_bt.contains(&SysMenuItem::CloudSyncProfile));
        assert!(without_bt.contains(&SysMenuItem::CloudSyncContent));
        assert_eq!(without_bt.len(), 4);
    }

    #[test]
    fn sys_menu_back_navigates_two_levels() {
        let mut m = SysMenuState::default();
        m.open_menu();
        assert!(m.open);
        assert!(m.active_category.is_none());

        m.enter_selected_category();
        assert_eq!(m.active_category, Some(SysCategory::Display));

        // First B returns to category list
        assert!(!m.go_back());
        assert!(m.open);
        assert!(m.active_category.is_none());

        // Second B closes menu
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
