//! Curated Pocket AIS core guide catalog and per-platform effective-core resolver
//! for the Web management console (`GET /api/cores`).
//!
//! Resolution precedence for core guides:
//! 1. Optional `guide` embedded in an installed `.fxp` package's `pack.json` (persisted in `installed.json`)
//! 2. Built-in curated Pocket AIS core guide table below (used as fallback or to fill blank fields)

use crate::fxp::{FxpCoreGuide, InstalledFxpRecord, InstalledFxpStore};
use flux_core::PlatformCatalog;
use flux_mod::{
    BUILTIN_ALT_CORE_MOD_ID, BUILTIN_PSP_STANDALONE_CORE_ID, BUILTIN_SS_STANDALONE_CORE_ID,
    DiscoveredCoreMod, TF_EXTENSION_CORE_MOD_ID, UserPrefs,
};
use serde::Serialize;
use std::path::Path;

struct BuiltinCoreGuide {
    key: &'static str,
    name: &'static str,
    tagline: &'static str,
    summary: &'static str,
    pros: &'static [&'static str],
    cons: &'static [&'static str],
    recommended_settings: &'static [&'static str],
    bios_note: &'static str,
    recommended_perf: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoreGuideEntry {
    pub key: String,
    pub name: String,
    pub tagline: String,
    pub summary: String,
    pub pros: Vec<String>,
    pub cons: Vec<String>,
    pub recommended_settings: Vec<String>,
    pub bios_note: String,
    pub recommended_perf: String,
    /// `"fxp"` when supplied (or overridden) by an installed `.fxp` manifest; `"builtin"` otherwise.
    pub source: String,
}

impl BuiltinCoreGuide {
    fn to_entry(&self) -> CoreGuideEntry {
        CoreGuideEntry {
            key: self.key.to_string(),
            name: self.name.to_string(),
            tagline: self.tagline.to_string(),
            summary: self.summary.to_string(),
            pros: self.pros.iter().map(|s| (*s).to_string()).collect(),
            cons: self.cons.iter().map(|s| (*s).to_string()).collect(),
            recommended_settings: self
                .recommended_settings
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            bios_note: self.bios_note.to_string(),
            recommended_perf: self.recommended_perf.to_string(),
            source: "builtin".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PlatformCoreOption {
    pub id: String,
    pub name: String,
    pub core_so: String,
    pub origin: String,
    pub origin_label: String,
    pub runner_label: String,
    pub wayland: bool,
    pub guide: Option<CoreGuideEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlatformCoreOverview {
    pub platform_id: String,
    pub platform_name: String,
    pub default_core: String,
    pub configured_core: String,
    pub effective_core_id: String,
    pub effective_core_name: String,
    pub effective_core_so: String,
    pub effective_source: String,
    pub effective_source_label: String,
    pub default_resolved_label: String,
    pub tf_shadow_installed: bool,
    pub guide: Option<CoreGuideEntry>,
    pub options: Vec<PlatformCoreOption>,
}

const CORE_GUIDES: &[BuiltinCoreGuide] = &[
    BuiltinCoreGuide {
        key: "mgba",
        name: "mGBA",
        tagline: "GBA 默认主力 · 兼容性与精度最均衡",
        summary: "Pocket AIS 默认 GBA 核心，支持绝大多数商业游戏与中文改版 ROM，直启模式支持即时存档、快进与倒带。",
        pros: &["兼容性极佳，改版/汉化 ROM 稳定", "音画同步与硬件特性还原度高", "内置直启支持倒带与滤镜"],
        cons: &["比 gpSP 略耗电，极少数高负载改版可切换省电核心"],
        recommended_settings: &["性能模式：省电 (PowerSave) 即可满帧", "画面：开启 GBA 液晶校色 + 智能整数缩放"],
        bios_note: "可选 gba_bios.bin（放入 BIOS/ 可启用原机开机动画与更高兼容性）",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "arq_gba",
        name: "arQ GBA",
        tagline: "高精度 GBA 备选 · ARM64 直启优化",
        summary: "基于现代高精度架构的 GBA 扩展核心，适合对时序、音频和部分特殊卡带特性要求更高的玩家。",
        pros: &["高精度硬件模拟与干净音频", "支持 FluxUI 直启菜单、热键与即时存档"],
        cons: &["负载略高于 gpSP，需从 .fxp 扩展包安装"],
        recommended_settings: &["性能模式：省电或均衡 (Balanced)", "画面：推荐配合 GBA 液晶校色使用"],
        bios_note: "可选 gba_bios.bin",
        recommended_perf: "省电 / 均衡",
    },
    BuiltinCoreGuide {
        key: "gpsp",
        name: "gpSP",
        tagline: "极速省电 GBA · Dynarec 动态重编译",
        summary: "搭载 ARM64 动态重编译引擎的轻量 GBA 核心，功耗极低、快进倍率高，适合续航优先或刷级党。",
        pros: &["CPU 占用极低，续航表现最佳", "4×/6× 快进极其流畅"],
        cons: &["极少数特殊芯片或冷门改版兼容性不如 mGBA"],
        recommended_settings: &["性能模式：省电 (PowerSave)", "适合长时间 RPG 练级开启 4×/6× 快进"],
        bios_note: "建议放置 gba_bios.bin 以获得最佳兼容性",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "vba_next",
        name: "VBA Next",
        tagline: "轻量高速 GBA · eMMC 内置备选",
        summary: "精简版 VisualBoyAdvance 核心，开箱即用，速度比 mGBA 略快，适合作为 eMMC 轻量备选。",
        pros: &["无需额外安装，速度轻快", "支持直启与即时存档"],
        cons: &["精度与新改版兼容性不如 mGBA"],
        recommended_settings: &["性能模式：省电 (PowerSave)"],
        bios_note: "无需 BIOS",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "beetle_gba",
        name: "Beetle GBA",
        tagline: "精准兼容 GBA · eMMC 内置备选",
        summary: "基于 Mednafen 的保守精准型 GBA 核心，适合排查个别游戏在 mGBA 下的贴图或存档异常。",
        pros: &["传统准确度高，适合疑难排查"],
        cons: &["性能开销略高，快进速度不及 gpSP"],
        recommended_settings: &["性能模式：均衡 (Balanced)"],
        bios_note: "可选 gba_bios.bin",
        recommended_perf: "均衡 (Balanced)",
    },
    BuiltinCoreGuide {
        key: "drastic",
        name: "DraStic 独立版",
        tagline: "NDS 默认主力 · RK3562 满帧首选",
        summary: "针对 ARM 深度优化的独立 NDS 模拟器，在 RK3562 上可轻松满帧运行绝大多数 3D/2D NDS 作品。",
        pros: &["性能最强，几乎全库 60fps 满帧", "低功耗、低发热，支持双屏布局切换"],
        cons: &["独立模拟器，不共用 FluxUI 统一直启菜单与倒带"],
        recommended_settings: &["性能模式：均衡 (Balanced)", "热键：使用 DraStic 内置菜单切换上下屏/单屏布局"],
        bios_note: "无需外部 BIOS（内置 HLE）",
        recommended_perf: "均衡 (Balanced)",
    },
    BuiltinCoreGuide {
        key: "melondsds",
        name: "melonDS DS",
        tagline: "NDS 高精度直启 · 统一菜单与存档",
        summary: "开源高精度 NDS libretro 核心，安装 .fxp 后可直接纳入 FluxUI 统一直启、热键、即时存档与滤镜体系。",
        pros: &["高精度模拟，支持 DSi/联机特性", "完全融入 FluxUI 直启菜单、热键与着色器"],
        cons: &["RK3562 上重度 3D 游戏帧率不如 DraStic"],
        recommended_settings: &["性能模式：建议性能 (Performance)", "适合 2D RPG / 策略类游戏，重度 3D 推荐切回 DraStic"],
        bios_note: "建议放入 bios7.bin、bios9.bin、firmware.bin 到 BIOS/ 目录",
        recommended_perf: "性能 (Performance)",
    },
    BuiltinCoreGuide {
        key: "ppsspp_libretro",
        name: "PPSSPP (libretro 直启)",
        tagline: "PSP 统一直启 · 热键与菜单无缝整合",
        summary: "安装 PPSSPP .fxp 且补齐 ppge_atlas.zim 后自动接管 PSP 直启，可直接使用 FluxUI 暂停菜单、即时存档与性能切换。",
        pros: &["与 FluxUI 菜单、即时存档、热键完全统一", "2D 与中轻度 3D PSP 游戏表现出色"],
        cons: &["战神等极限重度 3D 游戏略逊于独立版 PPSSPP"],
        recommended_settings: &["性能模式：性能 (Performance) 或满血 (Max)", "渲染倍率：默认 1x，2D 游戏可开 2x；关闭倒带"],
        bios_note: "必需 BIOS/PPSSPP/ppge_atlas.zim（否则自动回退独立版 PPSSPP）",
        recommended_perf: "性能 / 满血",
    },
    BuiltinCoreGuide {
        key: "ppsspp",
        name: "PPSSPP 独立版",
        tagline: "PSP 重度 3D 性能兜底 · eMMC 桥接",
        summary: "通过 eMMC Wayland 桥接运行的独立版 PPSSPP，在《战神》等极高负载 3D 大作上具备更好的帧率余量。",
        pros: &["极限 3D 游戏性能与跳帧控制更强", "可细调独立版跳帧/缓冲渲染选项"],
        cons: &["不使用 FluxUI 统一直启菜单"],
        recommended_settings: &["性能模式：性能 (Performance) 或满血 (Max)", "重度 3D 建议保持 1x 分辨率并开启自动跳帧"],
        bios_note: "无需额外 BIOS",
        recommended_perf: "性能 / 满血",
    },
    BuiltinCoreGuide {
        key: "yabasanshiro_libretro",
        name: "YabaSanshiro (libretro 直启)",
        tagline: "世嘉土星直启 · 统一热键与菜单",
        summary: "安装 YabaSanshiro .fxp 后自动接管土星直启，统一支持 FluxUI 菜单、即时存档与画面比例切换。",
        pros: &["支持 FluxUI 统一直启菜单与即时存档", "自带 GLES3 硬件加速渲染"],
        cons: &["个别 3D 复杂场景贴图或帧率可与独立版互为备选"],
        recommended_settings: &["性能模式：性能 (Performance) 或满血 (Max)", "保持 1x 原生分辨率并关闭倒带"],
        bios_note: "建议放入 saturn_bios.bin（不放也可使用内置 HLE BIOS）",
        recommended_perf: "性能 / 满血",
    },
    BuiltinCoreGuide {
        key: "yabasanshiro",
        name: "YabaSanshiro 独立版",
        tagline: "世嘉土星独立版 · eMMC 桥接备选",
        summary: "系统原厂 eMMC 桥接独立版土星模拟器，适合在个别游戏与 libretro 直启存在兼容差异时切换。",
        pros: &["原厂独立运行环境，兼容部分特殊光盘镜像"],
        cons: &["不使用 FluxUI 统一直启菜单"],
        recommended_settings: &["性能模式：性能 (Performance) 或满血 (Max)"],
        bios_note: "可选 saturn_bios.bin",
        recommended_perf: "性能 / 满血",
    },
    BuiltinCoreGuide {
        key: "mupen64plus_next",
        name: "Mupen64Plus-Next",
        tagline: "N64 主力核心 · GLideN64 硬件渲染",
        summary: "N64 现代主力核心，内置 GLideN64 插件，在 RK3562 Mali-G52 上提供良好的 3D 兼容性与画质。",
        pros: &["N64 商业游戏综合兼容性最好", "支持宽泛的贴图与模拟特性"],
        cons: &["走 RetroArch 通道运行，部分高负载游戏需性能档位"],
        recommended_settings: &["性能模式：性能 (Performance) 或满血 (Max)", "渲染倍率：推荐 1x 原生，关闭倒带"],
        bios_note: "无需 BIOS",
        recommended_perf: "性能 (Performance)",
    },
    BuiltinCoreGuide {
        key: "parallel_n64",
        name: "ParaLLEl N64",
        tagline: "N64 备选核心 · 兼容排查",
        summary: "作为 Mupen64Plus-Next 的备选 N64 核心，适用于个别贴图错误或无法进游戏的特定 N64 ROM。",
        pros: &["可作为部分冷门 N64 游戏的备选方案"],
        cons: &["在 Mali-G52 上整体稳定性不如 Mupen64Plus-Next"],
        recommended_settings: &["性能模式：性能 (Performance) 或满血 (Max)"],
        bios_note: "无需 BIOS",
        recommended_perf: "性能 / 满血",
    },
    BuiltinCoreGuide {
        key: "fbneo",
        name: "FinalBurn Neo (FBNeo)",
        tagline: "街机 / CPS / NeoGeo 推荐核心",
        summary: "现代活跃维护的街机核心，覆盖 CPS1/2/3、NeoGeo、PGM 及大量经典清版与弹幕射击游戏，延迟低、音频准。",
        pros: &["支持 CPS1/2/3、NeoGeo、PGM 全家桶", "支持局域网 Netplay、低延迟与 TATE 竖屏"],
        cons: &["对 ROMSet 版本校验严格（需匹配较新 FBNeo ROMSet）"],
        recommended_settings: &["性能模式：均衡 (Balanced)", "竖屏弹幕游戏可在暂停菜单开启 TATE 旋转"],
        bios_note: "NeoGeo 需 neogeo.zip，PGM 需 pgm.zip（放入 BIOS/ 或 ROM 同目录）",
        recommended_perf: "均衡 (Balanced)",
    },
    BuiltinCoreGuide {
        key: "mame2003_plus",
        name: "MAME 2003-Plus",
        tagline: "经典街机兜底 · 轻量兼容旧 ROMSet",
        summary: "轻量级街机核心，对老旧 MAME 0.78 ROMSet 兼容性极佳，适合 FBNeo 未收录或版本不匹配的街机游戏。",
        pros: &["对旧版街机 ROM 包宽容度高", "占用极低，老街机轻松满帧"],
        cons: &["部分音频与新基板精度不如 FBNeo"],
        recommended_settings: &["性能模式：省电或均衡"],
        bios_note: "部分基板需对应 BIOS zip 放在 ROM 同目录",
        recommended_perf: "省电 / 均衡",
    },
    BuiltinCoreGuide {
        key: "pcsx_rearmed",
        name: "PCSX ReARMed",
        tagline: "PS1 默认主力 · ARM 专属高速优化",
        summary: "专为 ARM 平台打造的 PS1 核心，内置 NEON 渲染与动态重编译，在 Pocket AIS 上几乎全库满帧且省电。",
        pros: &["ARM 平台效率极高，支持 2× 增强分辨率", "支持多盘 .m3u 换盘与震动"],
        cons: &["极少数冷门光盘游戏需真实 BIOS 避免卡死"],
        recommended_settings: &["性能模式：均衡 (Balanced)", "轻中度游戏可开启 2× 分辨率；建议关闭倒带"],
        bios_note: "强烈建议放入 scph5501.bin / scph1001.bin（支持开机动画与高兼容）",
        recommended_perf: "均衡 (Balanced)",
    },
    BuiltinCoreGuide {
        key: "flycast",
        name: "Flycast",
        tagline: "Dreamcast / NAOMI / Atomiswave 主力",
        summary: "支持 Dreamcast 及街机 NAOMI / Atomiswave 基板的硬件加速核心，兼容 CHD 压缩镜像。",
        pros: &["同时覆盖 DC、NAOMI、Atomiswave", "支持 .chd 镜像节省 TF 卡空间"],
        cons: &["3D 负载较高，建议保持风扇温控自动开启"],
        recommended_settings: &["性能模式：性能 (Performance) 或满血 (Max)", "保持 1× 分辨率，关闭倒带"],
        bios_note: "建议放入 BIOS/dc/dc_boot.bin 与 dc_flash.bin（可播 DC 开机动画）",
        recommended_perf: "性能 (Performance)",
    },
    BuiltinCoreGuide {
        key: "snes9x2010",
        name: "Snes9x 2010",
        tagline: "SFC 默认主力 · 精度与速度平衡",
        summary: "SFC/SNES 综合体验最佳的核心，特殊芯片（SuperFX / SA-1 / CX4）支持完善。",
        pros: &["兼容性全面，支持几乎全部特殊芯片与汉化版", "支持直启倒带与 4× 快进"],
        cons: &["极少数极限加速场景略重于 Snes9x 2005+"],
        recommended_settings: &["性能模式：省电或均衡", "画面：推荐 4:3 智能整数缩放"],
        bios_note: "无需 BIOS",
        recommended_perf: "省电 / 均衡",
    },
    BuiltinCoreGuide {
        key: "snes9x2005_plus",
        name: "Snes9x 2005+",
        tagline: "SFC 高速省电备选",
        summary: "更轻量的 Snes9x 分支，保留改进音频的同时显著降低 CPU 占用。",
        pros: &["省电、快进速度极快"],
        cons: &["少数特殊芯片精度略低于 Snes9x 2010"],
        recommended_settings: &["性能模式：省电 (PowerSave)"],
        bios_note: "无需 BIOS",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "snes9x2002",
        name: "Snes9x 2002",
        tagline: "SFC 极速轻量备选",
        summary: "超轻量 SFC 核心，主打极限省电与高速快进。",
        pros: &["极致轻量省电"],
        cons: &["部分特殊芯片与音效准确度较低"],
        recommended_settings: &["性能模式：省电 (PowerSave)"],
        bios_note: "无需 BIOS",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "beetle_supafaust",
        name: "Supafaust",
        tagline: "SFC 低延迟高精度备选",
        summary: "面向 ARM64 优化的多线程低延迟 SFC 核心，操作手感干脆。",
        pros: &["输入延迟低、画面还原准确"],
        cons: &["耗电略高于 Snes9x 2005+"],
        recommended_settings: &["性能模式：均衡 (Balanced)"],
        bios_note: "无需 BIOS",
        recommended_perf: "均衡 (Balanced)",
    },
    BuiltinCoreGuide {
        key: "genesis_plus_gx",
        name: "Genesis Plus GX",
        tagline: "MD / Sega CD / GG 默认主力",
        summary: "世嘉 8/16 位主机公认精度最高的核心，兼容 MD、Sega CD、SMS 与 Game Gear。",
        pros: &["音画与 FM 芯片还原度极高", "兼容 Sega CD 与绝大多数改版"],
        cons: &["不支持 Sega 32X（32X 请用 PicoDrive）"],
        recommended_settings: &["性能模式：省电 (PowerSave)"],
        bios_note: "MD 无需 BIOS；Sega CD 需 bios_CD_U/E/J.bin",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "picodrive",
        name: "PicoDrive",
        tagline: "MD 轻量高速 · 支持 Sega 32X",
        summary: "针对 ARM 深度优化的世嘉核心，速度极快且原生支持 Sega 32X。",
        pros: &["功耗极低，支持 32X 游戏"],
        cons: &["FM 音频精度略逊于 Genesis Plus GX"],
        recommended_settings: &["性能模式：省电 (PowerSave)"],
        bios_note: "无需 BIOS（Sega CD 需对应 BIOS）",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "genesis_plus_gx_wide",
        name: "Genesis Plus GX Wide",
        tagline: "MD 宽屏增强备选",
        summary: "在 Genesis Plus GX 基础上扩展水平视角的宽屏增强分支。",
        pros: &["部分卷轴动作游戏可获得更广视野"],
        cons: &["4:3 屏幕上可能导致左右裁剪或 HUD 偏移"],
        recommended_settings: &["性能模式：省电 (PowerSave)"],
        bios_note: "无需 BIOS",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "gambatte",
        name: "Gambatte",
        tagline: "GB / GBC 默认主力 · 低延迟高兼容",
        summary: "GB/GBC 经典高精度核心，配合 FluxUI 内置 6 种 DMG 调色板与液晶校色体验极佳。",
        pros: &["兼容性极佳、极低功耗", "完美配合内置 GB 经典绿/琥珀调色板"],
        cons: &["不支持双机同屏联机（联机请切 TGB Dual）"],
        recommended_settings: &["性能模式：省电 (PowerSave)", "画面：推荐配合 GB 调色板或 GBC 液晶校色"],
        bios_note: "可选 gb_bios.bin / gbc_bios.bin（可播原机开机动画）",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "sameboy",
        name: "SameBoy",
        tagline: "GB / GBC 极致精度",
        summary: "以循环级准确度著称的 GB/GBC 模拟器，对 SGB 边框与特殊硬件特性还原最彻底。",
        pros: &["最高硬件精度与音频保真度"],
        cons: &["CPU 占用高于 Gambatte"],
        recommended_settings: &["性能模式：省电或均衡"],
        bios_note: "内置开源 Boot ROM，也支持原机 BIOS",
        recommended_perf: "省电 / 均衡",
    },
    BuiltinCoreGuide {
        key: "gearboy",
        name: "Gearboy",
        tagline: "GB / GBC 精准轻量备选",
        summary: "轻量级 GB/GBC 核心，代码简洁稳定，适合作为轻量替代。",
        pros: &["轻量快速、易于排查兼容问题"],
        cons: &["进阶特性不如 Gambatte / SameBoy 丰富"],
        recommended_settings: &["性能模式：省电 (PowerSave)"],
        bios_note: "无需 BIOS",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "tgbdual",
        name: "TGB Dual",
        tagline: "GB / GBC 双机同屏联机",
        summary: "支持在单机上同时运行两台 GB/GBC 并模拟联机线交换精灵/对战的专用核心。",
        pros: &["支持宝可梦等游戏本地双机通信交换"],
        cons: &["日常单人游玩推荐用 Gambatte"],
        recommended_settings: &["性能模式：省电 (PowerSave)"],
        bios_note: "无需 BIOS",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "fceumm",
        name: "FCEUmm",
        tagline: "FC / NES 默认主力 · Mapper 兼容之王",
        summary: "FC/NES 默认主力核心，对国内常见多合一卡带、汉化版与冷门 Mapper 支持最全面。",
        pros: &["中文改版与特殊 Mapper 兼容性极强", "支持实时倒带、联机与光枪"],
        cons: &["几乎无明显短板"],
        recommended_settings: &["性能模式：省电 (PowerSave)", "画面：4:3 智能整数缩放"],
        bios_note: "FDS 磁碟机游戏需 disksys.rom",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "nestopia",
        name: "Nestopia UE",
        tagline: "FC / NES 高精度备选",
        summary: "准确度极高的传统 NES 核心，色板与音频表现干净。",
        pros: &["官方正版游戏还原精度极高"],
        cons: &["部分非标准国内改版 Mapper 不如 FCEUmm"],
        recommended_settings: &["性能模式：省电 (PowerSave)"],
        bios_note: "FDS 磁碟机需 disksys.rom",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "quicknes",
        name: "QuickNES",
        tagline: "FC / NES 极速省电备选",
        summary: "超轻量 NES 核心，功耗极低、快进倍率极高。",
        pros: &["极低 CPU 占用，续航最佳"],
        cons: &["冷门 Mapper 兼容性不及 FCEUmm"],
        recommended_settings: &["性能模式：省电 (PowerSave)"],
        bios_note: "无需 BIOS",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "dosbox_pure",
        name: "DOSBox Pure",
        tagline: "DOS 经典 PC 游戏整合核心",
        summary: "专为手柄与压缩包设计的 DOS 核心，可直接加载 .zip 游戏包，支持手柄映射键鼠与即时存档。",
        pros: &["直接读取 .zip DOS 游戏，免繁琐命令行挂载", "内置手柄映射与虚拟键盘"],
        cons: &["部分后期高需求 DOS 3D 游戏需切性能模式"],
        recommended_settings: &["性能模式：均衡或性能", "关闭倒带以避免大内存占用"],
        bios_note: "无需 BIOS（如需 MIDI 音色可放 SoundFont）",
        recommended_perf: "均衡 / 性能",
    },
    BuiltinCoreGuide {
        key: "fake08",
        name: "FAKE-08",
        tagline: "PICO-8 幻想主机直启核心",
        summary: "开源 PICO-8 兼容运行时，直接读取 .p8 / .p8.png 卡带文件并在 Pocket AIS 4:3 屏清晰点对点呈现。",
        pros: &["无需购买官方 Linux 二进制即可游玩绝大多数 PICO-8 卡带", "体积极小、即点即开"],
        cons: &["少数依赖最新官方特性的 PICO-8 卡带可能存在差异"],
        recommended_settings: &["性能模式：省电 (PowerSave)", "画面：推荐 1:1 整数缩放"],
        bios_note: "无需 BIOS",
        recommended_perf: "省电 (PowerSave)",
    },
    BuiltinCoreGuide {
        key: "scummvm",
        name: "ScummVM",
        tagline: "经典点击式文字冒险引擎",
        summary: "支持《猴岛小英雄》《断剑》等大量经典 PC 冒险游戏的现代原生重实现引擎。",
        pros: &["原生引擎运行效率极高，支持左摇杆模拟鼠标"],
        cons: &["游戏需按目录结构放置并使用 .scummvm 引导文件"],
        recommended_settings: &["性能模式：均衡 (Balanced)", "关闭倒带"],
        bios_note: "无需 BIOS",
        recommended_perf: "均衡 (Balanced)",
    },
    BuiltinCoreGuide {
        key: "easyrpg",
        name: "EasyRPG Player",
        tagline: "RPG Maker 2000 / 2003 原生运行",
        summary: "开源 RPG Maker 2000/2003 引擎，可在掌机上流畅游玩《梦日记》《魔女之家》等经典同人 RPG。",
        pros: &["原生 ARM64 高效运行，手柄操作友好"],
        cons: &["需要完整游戏资源与对应 RTP 素材包"],
        recommended_settings: &["性能模式：省电 (PowerSave)"],
        bios_note: "部分游戏需 RTP 2000/2003 资源包",
        recommended_perf: "省电 (PowerSave)",
    },
];

/// Return the full curated Pocket AIS built-in core guide catalog.
#[allow(dead_code)]
pub fn all_core_guides() -> Vec<CoreGuideEntry> {
    CORE_GUIDES.iter().map(BuiltinCoreGuide::to_entry).collect()
}

/// Return the full core guide catalog with installed `.fxp` manifest `guide` entries
/// taking precedence over built-in guides and brand-new `.fxp` cores appended.
pub fn all_core_guides_with_fxp(fxp_store: &InstalledFxpStore) -> Vec<CoreGuideEntry> {
    let mut out: Vec<CoreGuideEntry> = Vec::with_capacity(CORE_GUIDES.len() + fxp_store.packages.len());
    let mut matched_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

    for builtin in CORE_GUIDES {
        let mut entry = builtin.to_entry();
        for rec in fxp_store.packages.iter().rev() {
            let Some(ref g) = rec.guide else {
                continue;
            };
            if g.is_empty() {
                continue;
            }
            if fxp_record_matches_core(rec, builtin.key) {
                entry = merge_fxp_guide(rec, g, Some(entry));
                matched_ids.insert(rec.id.clone());
                break;
            }
        }
        out.push(entry);
    }

    for rec in &fxp_store.packages {
        let Some(ref g) = rec.guide else {
            continue;
        };
        if g.is_empty() || matched_ids.contains(&rec.id) {
            continue;
        }
        if out.iter().any(|e| e.key == rec.id) {
            continue;
        }
        out.push(merge_fxp_guide(rec, g, None));
    }

    out
}

fn normalize_core_stem(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    let basename = Path::new(&lower)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&lower);
    basename
        .strip_suffix("_libretro.so")
        .or_else(|| basename.strip_suffix(".so"))
        .unwrap_or(basename)
        .replace('-', "_")
}

/// Match a core filename, core ID, or runner name to its built-in curated guide entry.
pub fn lookup_core_guide(core_id_or_so: &str) -> Option<CoreGuideEntry> {
    let raw = core_id_or_so.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return None;
    }
    if raw == BUILTIN_PSP_STANDALONE_CORE_ID || raw == "ppsspp" {
        return CORE_GUIDES
            .iter()
            .find(|g| g.key == "ppsspp")
            .map(BuiltinCoreGuide::to_entry);
    }
    if raw == BUILTIN_SS_STANDALONE_CORE_ID || raw == "yabasanshiro" {
        return CORE_GUIDES
            .iter()
            .find(|g| g.key == "yabasanshiro")
            .map(BuiltinCoreGuide::to_entry);
    }
    if raw.contains("ppsspp_libretro") || raw == "tf-psp-ppsspp" {
        return CORE_GUIDES
            .iter()
            .find(|g| g.key == "ppsspp_libretro")
            .map(BuiltinCoreGuide::to_entry);
    }
    if raw.contains("yabasanshiro_libretro") || raw == "tf-ss-yabasanshiro" {
        return CORE_GUIDES
            .iter()
            .find(|g| g.key == "yabasanshiro_libretro")
            .map(BuiltinCoreGuide::to_entry);
    }

    let stem = normalize_core_stem(&raw);
    if let Some(exact) = CORE_GUIDES.iter().find(|g| g.key == stem) {
        return Some(exact.to_entry());
    }
    CORE_GUIDES
        .iter()
        .find(|g| stem.contains(g.key) || raw.contains(g.key))
        .map(BuiltinCoreGuide::to_entry)
}

fn fxp_record_matches_core(rec: &InstalledFxpRecord, core_id_or_so: &str) -> bool {
    let raw = core_id_or_so.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return false;
    }
    // Never let an installed `.fxp` libretro core override standalone eMMC bridge guides.
    if raw == BUILTIN_PSP_STANDALONE_CORE_ID
        || raw == BUILTIN_SS_STANDALONE_CORE_ID
        || raw == "ppsspp"
        || raw == "yabasanshiro"
    {
        return false;
    }
    if rec.id.eq_ignore_ascii_case(&raw) {
        return true;
    }
    let needle_stem = normalize_core_stem(&raw);
    for rel in &rec.files_installed {
        let lower_rel = rel.to_ascii_lowercase();
        if !lower_rel.starts_with("cores/") || !lower_rel.ends_with(".so") {
            continue;
        }
        let file_name = Path::new(&lower_rel)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if file_name == raw {
            return true;
        }
        let installed_stem = normalize_core_stem(file_name);
        if !installed_stem.is_empty()
            && (installed_stem == needle_stem || needle_stem.ends_with(&installed_stem))
        {
            return true;
        }
    }
    false
}

fn merge_fxp_guide(
    rec: &InstalledFxpRecord,
    fxp_guide: &FxpCoreGuide,
    fallback: Option<CoreGuideEntry>,
) -> CoreGuideEntry {
    let fb = fallback;
    let pick_str = |primary: &str, fb_val: Option<&str>| -> String {
        let t = primary.trim();
        if !t.is_empty() {
            t.to_string()
        } else {
            fb_val.unwrap_or("").to_string()
        }
    };
    let pick_vec = |primary: &[String], fb_val: Option<&[String]>| -> Vec<String> {
        if !primary.is_empty() {
            primary.to_vec()
        } else {
            fb_val.map(|v| v.to_vec()).unwrap_or_default()
        }
    };

    CoreGuideEntry {
        key: fb
            .as_ref()
            .map(|f| f.key.clone())
            .unwrap_or_else(|| rec.id.clone()),
        name: if !rec.name.trim().is_empty() {
            rec.name.clone()
        } else {
            fb.as_ref()
                .map(|f| f.name.clone())
                .unwrap_or_else(|| rec.id.clone())
        },
        tagline: pick_str(
            &fxp_guide.tagline,
            fb.as_ref().map(|f| f.tagline.as_str()),
        ),
        summary: pick_str(
            &fxp_guide.summary,
            if !rec.description.trim().is_empty() {
                Some(rec.description.as_str())
            } else {
                fb.as_ref().map(|f| f.summary.as_str())
            },
        ),
        pros: pick_vec(&fxp_guide.pros, fb.as_ref().map(|f| f.pros.as_slice())),
        cons: pick_vec(&fxp_guide.cons, fb.as_ref().map(|f| f.cons.as_slice())),
        recommended_settings: pick_vec(
            &fxp_guide.recommended_settings,
            fb.as_ref().map(|f| f.recommended_settings.as_slice()),
        ),
        bios_note: pick_str(
            &fxp_guide.bios_note,
            fb.as_ref().map(|f| f.bios_note.as_str()),
        ),
        recommended_perf: pick_str(
            &fxp_guide.recommended_perf,
            fb.as_ref().map(|f| f.recommended_perf.as_str()),
        ),
        source: "fxp".to_string(),
    }
}

/// Resolve a core guide with `.fxp` manifest `guide` taking precedence over built-in guides.
pub fn lookup_core_guide_with_fxp(
    core_id_or_so: &str,
    fxp_store: &InstalledFxpStore,
) -> Option<CoreGuideEntry> {
    let builtin = lookup_core_guide(core_id_or_so);
    for rec in fxp_store.packages.iter().rev() {
        let Some(ref g) = rec.guide else {
            continue;
        };
        if g.is_empty() {
            continue;
        }
        if fxp_record_matches_core(rec, core_id_or_so) {
            return Some(merge_fxp_guide(rec, g, builtin));
        }
    }
    builtin
}

fn core_mod_origin(m: &DiscoveredCoreMod) -> (&'static str, &'static str) {
    if m.mod_id == TF_EXTENSION_CORE_MOD_ID {
        ("tf_fxp", "TF .fxp 扩展")
    } else if m.mod_id == BUILTIN_ALT_CORE_MOD_ID {
        if m.entry.id == BUILTIN_PSP_STANDALONE_CORE_ID
            || m.entry.id == BUILTIN_SS_STANDALONE_CORE_ID
        {
            ("standalone", "独立模拟器")
        } else {
            ("emmc_builtin", "eMMC 内置备选")
        }
    } else {
        ("user_mod", "自定义 Mod")
    }
}

fn friendly_core_name(core_so: &str, fxp_store: &InstalledFxpStore) -> String {
    if let Some(g) = lookup_core_guide_with_fxp(core_so, fxp_store) {
        return g.name;
    }
    let basename = Path::new(core_so)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(core_so);
    basename
        .strip_suffix("_libretro.so")
        .or_else(|| basename.strip_suffix(".so"))
        .unwrap_or(basename)
        .to_string()
}

/// Build per-platform effective default core status and selectable options with guides.
pub fn build_platform_core_overviews(
    catalog: &PlatformCatalog,
    prefs: &UserPrefs,
    core_mods: &[DiscoveredCoreMod],
    tf_cores_dir: &Path,
    bios_dir: &Path,
    fxp_store: &InstalledFxpStore,
) -> Vec<PlatformCoreOverview> {
    let mut out = Vec::with_capacity(catalog.platforms.len());
    for plat in &catalog.platforms {
        let pid_lower = plat.id.trim().to_ascii_lowercase();
        let matching_mods: Vec<&DiscoveredCoreMod> = core_mods
            .iter()
            .filter(|m| {
                m.entry
                    .platforms
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(&plat.id))
            })
            .collect();

        // Determine what "default" resolves to at runtime (mirroring flux-core launcher.rs).
        let (def_so, def_source, def_source_label, tf_shadow_installed) =
            if pid_lower == "psp"
                && tf_cores_dir.join("ppsspp_libretro.so").is_file()
                && bios_dir.join("PPSSPP/ppge_atlas.zim").is_file()
            {
                (
                    "ppsspp_libretro.so".to_string(),
                    "tf_direct_takeover".to_string(),
                    "TF 直连接管".to_string(),
                    true,
                )
            } else if pid_lower == "ss" && tf_cores_dir.join("yabasanshiro_libretro.so").is_file() {
                (
                    "yabasanshiro_libretro.so".to_string(),
                    "tf_direct_takeover".to_string(),
                    "TF 直连接管".to_string(),
                    true,
                )
            } else if plat.core.ends_with(".so") && tf_cores_dir.join(&plat.core).is_file() {
                (
                    plat.core.clone(),
                    "tf_shadow".to_string(),
                    "TF 扩展覆盖".to_string(),
                    true,
                )
            } else if !plat.core.ends_with(".so") {
                (
                    plat.core.clone(),
                    "standalone".to_string(),
                    "独立模拟器".to_string(),
                    false,
                )
            } else {
                (
                    plat.core.clone(),
                    "emmc_builtin".to_string(),
                    "eMMC 内置".to_string(),
                    false,
                )
            };

        let def_name = friendly_core_name(&def_so, fxp_store);
        let default_resolved_label = format!("自动默认 · {def_name} ({def_source_label})");

        let configured_raw = prefs
            .platform_cores
            .get(&plat.id)
            .or_else(|| prefs.platform_cores.get(&pid_lower))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        let configured_core = if configured_raw.is_empty() || configured_raw == "default" {
            "default".to_string()
        } else {
            configured_raw
        };

        let selected_mod = if configured_core != "default" {
            matching_mods
                .iter()
                .copied()
                .find(|m| m.entry.id == configured_core)
        } else {
            None
        };

        let (eff_id, eff_name, eff_so, eff_source, eff_source_label) =
            if let Some(m) = selected_mod {
                (
                    m.entry.id.clone(),
                    m.entry.name.clone(),
                    m.entry.core_so.clone(),
                    "user_override".to_string(),
                    "手动指定".to_string(),
                )
            } else {
                (
                    "default".to_string(),
                    def_name.clone(),
                    def_so.clone(),
                    def_source,
                    def_source_label,
                )
            };

        let guide = lookup_core_guide_with_fxp(&eff_id, fxp_store)
            .or_else(|| lookup_core_guide_with_fxp(&eff_so, fxp_store));

        let mut options = Vec::with_capacity(matching_mods.len() + 1);
        options.push(PlatformCoreOption {
            id: "default".to_string(),
            name: default_resolved_label.clone(),
            core_so: def_so.clone(),
            origin: if tf_shadow_installed {
                "tf_fxp".to_string()
            } else {
                "default".to_string()
            },
            origin_label: if tf_shadow_installed {
                "TF 扩展默认".to_string()
            } else {
                "系统默认".to_string()
            },
            runner_label: if def_so.ends_with(".so") {
                "直启核心".to_string()
            } else {
                "独立模拟器".to_string()
            },
            wayland: false,
            guide: lookup_core_guide_with_fxp(&def_so, fxp_store),
        });

        for m in matching_mods {
            let (origin, origin_label) = core_mod_origin(m);
            let opt_guide = lookup_core_guide_with_fxp(&m.entry.id, fxp_store)
                .or_else(|| lookup_core_guide_with_fxp(&m.entry.core_so, fxp_store));
            options.push(PlatformCoreOption {
                id: m.entry.id.clone(),
                name: m.entry.name.clone(),
                core_so: m.entry.core_so.clone(),
                origin: origin.to_string(),
                origin_label: origin_label.to_string(),
                runner_label: m.entry.runner.label().to_string(),
                wayland: m.entry.wayland,
                guide: opt_guide,
            });
        }

        out.push(PlatformCoreOverview {
            platform_id: plat.id.clone(),
            platform_name: plat.name.clone(),
            default_core: plat.core.clone(),
            configured_core,
            effective_core_id: eff_id,
            effective_core_name: eff_name,
            effective_core_so: eff_so,
            effective_source: eff_source,
            effective_source_label: eff_source_label,
            default_resolved_label,
            tf_shadow_installed,
            guide,
            options,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fxp::FxpKind;
    use flux_mod::discover_tf_extension_cores_in;
    use std::fs;

    #[test]
    fn lookup_core_guide_matches_so_filenames_and_standalone_ids() {
        assert_eq!(lookup_core_guide("mgba_libretro.so").unwrap().key, "mgba");
        assert_eq!(lookup_core_guide("arq_gba_libretro.so").unwrap().key, "arq_gba");
        assert_eq!(
            lookup_core_guide("melondsds_libretro.so").unwrap().key,
            "melondsds"
        );
        assert_eq!(
            lookup_core_guide("ppsspp_libretro.so").unwrap().key,
            "ppsspp_libretro"
        );
        assert_eq!(
            lookup_core_guide(BUILTIN_PSP_STANDALONE_CORE_ID).unwrap().key,
            "ppsspp"
        );
        assert_eq!(
            lookup_core_guide(BUILTIN_SS_STANDALONE_CORE_ID).unwrap().key,
            "yabasanshiro"
        );
        assert_eq!(lookup_core_guide("drastic").unwrap().key, "drastic");
        assert!(lookup_core_guide("totally_unknown_core").is_none());
    }

    #[test]
    fn fxp_guide_overrides_builtin_and_supports_brand_new_cores() {
        let store = InstalledFxpStore {
            packages: vec![
                InstalledFxpRecord {
                    id: "core-arq-gba".into(),
                    name: "arQ GBA (FXP v2)".into(),
                    version: "2.0.0".into(),
                    kind: FxpKind::Core,
                    description: "FXP desc".into(),
                    guide: Some(FxpCoreGuide {
                        tagline: "FXP 自定义标签".into(),
                        summary: "来自 pack.json 的最新说明".into(),
                        pros: vec!["自定义优势 A".into()],
                        cons: vec![],
                        recommended_settings: vec!["建议开启省电模式".into()],
                        bios_note: "".into(),
                        recommended_perf: "省电".into(),
                    }),
                    sync_provider: None,
                    installed_at_unix: 1,
                    files_installed: vec!["Cores/arq_gba_libretro.so".into()],
                },
                InstalledFxpRecord {
                    id: "core-brand-new".into(),
                    name: "BrandNew Core".into(),
                    version: "1.0.0".into(),
                    kind: FxpKind::Core,
                    description: "全新第三方核心".into(),
                    guide: Some(FxpCoreGuide {
                        tagline: "社区扩展核心".into(),
                        summary: "无需更新 FluxUI 即可显示".into(),
                        pros: vec!["即装即用".into()],
                        cons: vec!["实验性".into()],
                        recommended_settings: vec!["均衡模式".into()],
                        bios_note: "无需 BIOS".into(),
                        recommended_perf: "均衡".into(),
                    }),
                    sync_provider: None,
                    installed_at_unix: 2,
                    files_installed: vec!["Cores/brand_new_libretro.so".into()],
                },
            ],
        };

        let arq = lookup_core_guide_with_fxp("arq_gba_libretro.so", &store).unwrap();
        assert_eq!(arq.source, "fxp");
        assert_eq!(arq.tagline, "FXP 自定义标签");
        assert_eq!(arq.summary, "来自 pack.json 的最新说明");
        assert_eq!(arq.pros, vec!["自定义优势 A"]);
        // Blank fields in FXP guide fall back to built-in guide:
        assert!(!arq.cons.is_empty());
        assert_eq!(arq.bios_note, "可选 gba_bios.bin");

        let custom = lookup_core_guide_with_fxp("brand_new_libretro.so", &store).unwrap();
        assert_eq!(custom.source, "fxp");
        assert_eq!(custom.name, "BrandNew Core");
        assert_eq!(custom.tagline, "社区扩展核心");

        // Uninstalled core still falls back cleanly to builtin:
        let mgba = lookup_core_guide_with_fxp("mgba_libretro.so", &store).unwrap();
        assert_eq!(mgba.source, "builtin");

        // Top-level catalog (`GET /api/cores` -> `core_guides`) must also merge FXP guides:
        let catalog = all_core_guides_with_fxp(&store);
        let cat_arq = catalog.iter().find(|e| e.key == "arq_gba").unwrap();
        assert_eq!(cat_arq.source, "fxp");
        assert_eq!(cat_arq.tagline, "FXP 自定义标签");
        let cat_new = catalog.iter().find(|e| e.key == "core-brand-new").unwrap();
        assert_eq!(cat_new.source, "fxp");
        assert_eq!(cat_new.name, "BrandNew Core");
        let cat_mgba = catalog.iter().find(|e| e.key == "mgba").unwrap();
        assert_eq!(cat_mgba.source, "builtin");
    }

    #[test]
    fn overview_detects_tf_shadow_direct_takeover_and_manual_override() {
        let root = std::env::temp_dir().join(format!(
            "fluxui_core_guide_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let cores_dir = root.join("Cores");
        let bios_dir = root.join("BIOS");
        fs::create_dir_all(&cores_dir).unwrap();
        fs::create_dir_all(bios_dir.join("PPSSPP")).unwrap();

        fs::write(cores_dir.join("mgba_libretro.so"), b"elf").unwrap();
        fs::write(cores_dir.join("arq_gba_libretro.so"), b"elf").unwrap();
        fs::write(cores_dir.join("ppsspp_libretro.so"), b"elf").unwrap();
        fs::write(bios_dir.join("PPSSPP/ppge_atlas.zim"), b"zim").unwrap();
        fs::write(cores_dir.join("yabasanshiro_libretro.so"), b"elf").unwrap();

        let tf_mods = discover_tf_extension_cores_in(&cores_dir);
        let catalog = PlatformCatalog::default();
        let mut prefs = UserPrefs::default();
        prefs
            .platform_cores
            .insert("gba".to_string(), "tf-gba-arq".to_string());
        let fxp_store = InstalledFxpStore::default();

        let overviews = build_platform_core_overviews(
            &catalog,
            &prefs,
            &tf_mods,
            &cores_dir,
            &bios_dir,
            &fxp_store,
        );

        if let Some(gba) = overviews.iter().find(|o| o.platform_id == "gba") {
            assert_eq!(gba.effective_source, "user_override");
            assert_eq!(gba.effective_core_id, "tf-gba-arq");
            assert!(gba.tf_shadow_installed);
            assert!(gba.options.iter().any(|opt| opt.id == "tf-gba-arq"));
        }
        if let Some(psp) = overviews.iter().find(|o| o.platform_id == "psp") {
            assert_eq!(psp.effective_source, "tf_direct_takeover");
            assert_eq!(psp.effective_core_so, "ppsspp_libretro.so");
        }
        if let Some(ss) = overviews.iter().find(|o| o.platform_id == "ss") {
            assert_eq!(ss.effective_source, "tf_direct_takeover");
            assert_eq!(ss.effective_core_so, "yabasanshiro_libretro.so");
        }

        let _ = fs::remove_dir_all(&root);
    }
}
