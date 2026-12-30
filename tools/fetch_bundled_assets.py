#!/usr/bin/env python3
"""Fetch and prepare bundled open-license runtime assets for FluxUI Pocket AIS builds:

1. Vanamo Online Game Museum (Evan-Amos, Public Domain / CC0) real console PNG icons
   from Wikimedia Commons + open-license icons for arcade/computer/fantasy/port platforms
   (Libretro retroarch-assets CC-BY 4.0, PortMaster MIT, Ruffle MIT/Apache-2.0)
   -> <out>/platform_icons/<platform_id>.png (max 180x120 RGBA).
2. Dual-mode 1024x768 (4:3) platform bezels from AveyondFly/bezels (ROCKNIX) and
   curated 1024x768 community repositories (LoveRetro/nextui-community-overlays
   [KrutzOtrem, SkyWalker541], mugwomp93/1024x768_overlays, chrizzo-hb/knulli-bezels,
   svera/vertical-bezels-4-3), validated for FluxUI transparent-hole auto-alignment:
   - <out>/bezels/integer/<platform_id>.png            (Integer-scale default)
   - <out>/bezels/integer/<platform_id>/<style>.png    (Integer-scale multi-styles)
   - <out>/bezels/fit/<platform_id>.png                (AspectFit default)
   - <out>/bezels/fit/<platform_id>/<style>.png        (AspectFit multi-styles)
"""

from __future__ import annotations

import argparse
import collections
import concurrent.futures
import io
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from pathlib import Path

from PIL import Image

USER_AGENT = "FluxUI-CI/1.0 (+https://github.com/dengzhan007/FluxUI)"

# 28 transparent PNGs + 5 white-backdrop studio JPGs from Evan-Amos / Vanamo Online Game Museum (PD)
VANAMO_ICONS: list[tuple[str, str, bool]] = [
    # (platform_id, wikimedia_filename, remove_white_bg)
    ("gb", "Game-Boy-FL.png", False),
    ("gbc", "Nintendo-Game-Boy-Color-FL.png", False),
    ("gba", "Nintendo-Game-Boy-Advance-Purple-FL.png", False),
    ("nds", "Nintendo-DS-Lite-Black-Open.png", False),
    ("psp", "PSP-1000.png", False),
    ("gg", "Sega-Game-Gear-WB.png", False),
    ("ngp", "Neo-Geo-Pocket-Color-Blue-Left.png", False),
    ("wsc", "WonderSwan-Color-Blue-Left.png", False),
    ("lynx", "Atari-Lynx-I-Handheld.png", False),
    ("vb", "Virtual-Boy-Set.png", False),
    ("fc", "Nintendo-Famicom-Console-Set-FL.png", False),
    ("sfc", "Nintendo-Super-Famicom-Set-FL.png", False),
    ("md", "Sega-Mega-Drive-JP-Mk1-Console-Set.png", False),
    ("pce", "PC-Engine-Console-Set.png", False),
    ("supergrafx", "SuperGrafx-Console-Set.png", False),
    ("n64", "N64-Console-Set.png", False),
    ("ps1", "PSX-Console-wController.png", False),
    ("ss", "Sega-Saturn-Console-Set-Mk1.png", False),
    ("dc", "Dreamcast-Console-Set.png", False),
    ("pcecd", "TurboDuo-Console-Set.png", False),
    ("segacd", "Sega-CD-Model2-Set.png", False),
    ("sega32x", "Sega-Genesis-Model2-32X.png", False),
    ("sms", "Sega-Master-System-Set.png", False),
    ("neogeo", "Neo-Geo-AES-Console-Set.png", False),
    ("neogeocd", "Neo-Geo-CD-TopLoader-wController-FL.png", False),
    ("atari2600", "Atari-2600-Wood-4Sw-Set.png", False),
    ("atari7800", "Atari-7800-Console-Set.png", False),
    ("3do", "3DO-FZ1-Console-Set.png", False),
    # White-backdrop studio JPGs (convert via border white flood-fill)
    ("ws", "WonderSwan-Black-Left.jpg", True),
    ("fds", "Nintendo-Famicom-Disk-System.jpg", True),
    ("sg1000", "Sega-SG-1000-Console-Set.jpg", True),
    ("atari5200", "Atari-5200-4-Port-wController-L.jpg", True),
    ("pcfx", "PC-FX-Console-Set.jpg", True),
]

RA_SYSTEMATIC_BASE = (
    "https://raw.githubusercontent.com/libretro/retroarch-assets/master/xmb/systematic/png/"
)

# 13 remaining FluxUI catalog platforms + Atomiswave (supported by Flycast core)
EXTRA_OPEN_ICONS: list[tuple[str, str]] = [
    ("fbneo", RA_SYSTEMATIC_BASE + "FBNeo%20-%20Arcade%20Games.png"),
    ("mame", RA_SYSTEMATIC_BASE + "MAME%202003-Plus.png"),
    ("cps1", RA_SYSTEMATIC_BASE + "Capcom%20-%20CP%20System%20I.png"),
    ("cps2", RA_SYSTEMATIC_BASE + "Capcom%20-%20CP%20System%20II%20(J).png"),
    ("cps3", RA_SYSTEMATIC_BASE + "Capcom%20-%20CP%20System%20III.png"),
    ("naomi", RA_SYSTEMATIC_BASE + "Sega%20-%20Naomi.png"),
    ("atomiswave", RA_SYSTEMATIC_BASE + "Atomiswave.png"),
    ("dos", RA_SYSTEMATIC_BASE + "DOSBox.png"),
    ("msx", RA_SYSTEMATIC_BASE + "Microsoft%20-%20MSX.png"),
    ("scummvm", RA_SYSTEMATIC_BASE + "ScummVM.png"),
    ("pokemini", RA_SYSTEMATIC_BASE + "Nintendo%20-%20Pokemon%20Mini.png"),
    ("pico8", RA_SYSTEMATIC_BASE + "TIC-80.png"),
    ("ports", "https://raw.githubusercontent.com/PortsMaster/PortMaster-GUI/main/PortMaster/trimui/icon.png"),
    ("flash", "https://raw.githubusercontent.com/ruffle-rs/ruffle/master/web/packages/extension/assets/images/icon128.png"),
]

# AveyondFly/distribution_rocknix packages bezels from AveyondFly/bezels
# (projects/ROCKNIX/packages/emulators/libretro/retroarch-bezels/package.mk).
ROCKNIX_BEZELS_ZIP_URL = (
    "https://github.com/AveyondFly/bezels/releases/latest/download/bezels_1024x768.zip"
)
ROCKNIX_BEZELS_RAW_BASE = "https://raw.githubusercontent.com/AveyondFly/bezels/main/"

# Native 1024x768 bezels inside bezels_1024x768.zip: (fluxui_platform_id, zip_member)
ROCKNIX_ZIP_BEZELS: list[tuple[str, str]] = [
    ("gb", "gb/default.png"),
    ("gbc", "gbc/default.png"),
    ("gba", "gba/default.png"),
    ("ngp", "ngp/default.png"),
    ("nds", "nds/bg_vertical.png"),
    ("fc", "nes/default.png"),
    ("sfc", "sfc/default.png"),
    ("wsc", "wonderswancolor/default.png"),
    ("ws", "wonderswancolor/default.png"),
]

# 4:3 bezels from other folders in AveyondFly/bezels scaled cleanly to 1024x768
ROCKNIX_SCALED_BEZELS: list[tuple[str, str]] = [
    ("psp", "bezels_640x480/psp/default.png"),
]

# AspectFit (full-screen aspect-preserved) target viewports on 1024x768 for non-4:3 handhelds.
# 4:3 consoles (fc, sfc) intentionally omit fit/*.png so AspectFit renders uncropped full-screen.
ASPECT_FIT_VIEWPORTS: dict[str, tuple[int, int]] = {
    "gb": (853, 768),
    "gbc": (853, 768),
    "gba": (1024, 683),
    "ngp": (808, 768),
    "nds": (512, 768),
    "wsc": (1024, 658),
    "ws": (1024, 658),
    "psp": (1024, 580),
}

NEXTUI_BASE = "https://raw.githubusercontent.com/LoveRetro/nextui-community-overlays/main/"
MUGWOMP_BASE = "https://raw.githubusercontent.com/mugwomp93/1024x768_overlays/main/"
KNULLI_BASE = "https://raw.githubusercontent.com/chrizzo-hb/knulli-bezels/main/"
SVERA_BASE = "https://raw.githubusercontent.com/svera/vertical-bezels-4-3/master/"

# Curated 1024x768 community bezels across platforms & styles (all distinct variants retained
# under integer/<plat>/<style>.png & fit/<plat>/<style>.png for live preview on real hardware).
# Tuple: (mode, platform_id, style_name, base_url, rel_path, adapt_viewport_or_None, set_as_default)
COMMUNITY_BEZELS: list[tuple[str, str, str, str, str, tuple[int, int] | None, bool]] = [
    # --- GB (integer: 5x 800x720, fit: 853x768) ---
    ("integer", "gb", "sky_red_led", NEXTUI_BASE, "GB/768p/SkyWalker541/native/BRICK_GB_NATIVE_RED_LED.png", None, True),
    ("integer", "gb", "sky_blue_led", NEXTUI_BASE, "GB/768p/SkyWalker541/native/BRICK_GB_NATIVE_BLUE_LED.png", None, False),
    ("integer", "gb", "sky_dmg_stn", NEXTUI_BASE, "GB/768p/SkyWalker541/native/BRICK_DMG_NATIVE_STN.png", None, False),
    ("integer", "gb", "mugwomp_gbp", MUGWOMP_BASE, "GB-GBP/GBP_1024x768_noshader_version.png", None, False),
    ("integer", "gb", "krutz_vanilla", NEXTUI_BASE, "GB/768p/KrutzOtrem/native/Native - Vanilla - Blank.png", None, False),
    ("integer", "gb", "krutz_deep_space", NEXTUI_BASE, "GB/768p/KrutzOtrem/native/Native - Deep Space - Blank.png", None, False),
    ("integer", "gb", "krutz_pearly_gate", NEXTUI_BASE, "GB/768p/KrutzOtrem/native/Native - Pearly Gate - Blank.png", None, False),
    ("integer", "gb", "krutz_bottomless_ocean", NEXTUI_BASE, "GB/768p/KrutzOtrem/native/Native - Bottomless Ocean - Blank.png", None, False),
    ("integer", "gb", "krutz_next_pixel", NEXTUI_BASE, "GB/768p/KrutzOtrem/native/Native - Next Pixel - Blank.png", None, False),
    ("integer", "gb", "krutz_pokemon", NEXTUI_BASE, "GB/768p/KrutzOtrem/native/Native - Special Pokemon E. - Blank.png", None, False),
    ("integer", "gb", "krutz_pokemon_light", NEXTUI_BASE, "GB/768p/KrutzOtrem/native/Native - Special Pokemon E. Light - Blank.png", None, False),

    ("fit", "gb", "mugwomp_dmg", MUGWOMP_BASE, "GB-DMG/dmg-1024x768.png", None, True),
    ("fit", "gb", "mugwomp_dmg_nolight", MUGWOMP_BASE, "GB-DMG/dmg-1024x768-nolight.png", None, False),
    ("fit", "gb", "sky_red_led", NEXTUI_BASE, "GB/768p/SkyWalker541/aspect/BRICK_GB_ASPECT_RED_LED.png", None, False),
    ("fit", "gb", "sky_blue_led", NEXTUI_BASE, "GB/768p/SkyWalker541/aspect/BRICK_GB_ASPECT_BLUE_LED.png", None, False),
    ("fit", "gb", "krutz_vanilla", NEXTUI_BASE, "GB/768p/KrutzOtrem/aspect/Aspect - Vanilla - Blank.png", None, False),
    ("fit", "gb", "krutz_deep_space", NEXTUI_BASE, "GB/768p/KrutzOtrem/aspect/Aspect - Deep Space - Blank.png", None, False),
    ("fit", "gb", "krutz_pearly_gate", NEXTUI_BASE, "GB/768p/KrutzOtrem/aspect/Aspect - Pearly Gate - Blank.png", None, False),
    ("fit", "gb", "knulli_gb", KNULLI_BASE, "default-knulli/systems/gb-4_3.png", None, False),

    # --- GBC (integer: 5x 800x720, fit: 853x768) ---
    ("integer", "gbc", "sky_red_led", NEXTUI_BASE, "GBC/768p/SkyWalker541/native/BRICK_GBC_NATIVE_RED_LED.png", None, True),
    ("integer", "gbc", "sky_blue_led", NEXTUI_BASE, "GBC/768p/SkyWalker541/native/BRICK_GBC_NATIVE_BLUE_LED.png", None, False),
    ("integer", "gbc", "sky_red_led_jp", NEXTUI_BASE, "GBC/768p/SkyWalker541/native/BRICK_GBC_NATIVE_RED_LED_JAPANESE.png", None, False),
    ("integer", "gbc", "sky_og", NEXTUI_BASE, "GBC/768p/SkyWalker541/native/BRICK_NATIVE_GBC_OG.png", None, False),
    ("integer", "gbc", "sky_pokemon", NEXTUI_BASE, "GBC/768p/SkyWalker541/native/BRICK_GBC_NATIVE_POKEMON.png", None, False),
    ("integer", "gbc", "krutz_vanilla", NEXTUI_BASE, "GBC/768p/KrutzOtrem/native/Native - Vanilla - Blank.png", None, False),
    ("integer", "gbc", "krutz_deep_space", NEXTUI_BASE, "GBC/768p/KrutzOtrem/native/Native - Deep Space - Black.png", None, False),
    ("integer", "gbc", "krutz_pearly_gate", NEXTUI_BASE, "GBC/768p/KrutzOtrem/native/Native - Pearly Gate - Blank.png", None, False),
    ("integer", "gbc", "krutz_bottomless_ocean", NEXTUI_BASE, "GBC/768p/KrutzOtrem/native/Native - Bottomless Ocean - Blank.png", None, False),
    ("integer", "gbc", "krutz_next_pixel", NEXTUI_BASE, "GBC/768p/KrutzOtrem/native/Native - Next Pixel - Blank.png", None, False),
    ("integer", "gbc", "krutz_jusco_mario", NEXTUI_BASE, "GBC/768p/KrutzOtrem/native/Native - Jusco Mario Special E. - Blank.png", None, False),
    ("integer", "gbc", "krutz_pokemon", NEXTUI_BASE, "GBC/768p/KrutzOtrem/native/Native - Pokémon Special E. - Blank.png", None, False),
    ("integer", "gbc", "krutz_pokemon_gs", NEXTUI_BASE, "GBC/768p/KrutzOtrem/native/Native - Pokémon GS Special E. - Blank.png", None, False),
    ("integer", "gbc", "krutz_pokemon_yellow", NEXTUI_BASE, "GBC/768p/KrutzOtrem/native/Native - Pokémon Yellow Special E. - Blank.png", None, False),

    ("fit", "gbc", "mugwomp_gbc", MUGWOMP_BASE, "GBC/gbc-1024x768.png", None, True),
    ("fit", "gbc", "mugwomp_gbc_nolight", MUGWOMP_BASE, "GBC/gbc-1024x768-nolight.png", None, False),
    ("fit", "gbc", "sky_red_led", NEXTUI_BASE, "GBC/768p/SkyWalker541/aspect/BRICK_GBC_ASPECT_RED_LED.png", None, False),
    ("fit", "gbc", "sky_blue_led", NEXTUI_BASE, "GBC/768p/SkyWalker541/aspect/BRICK_GBC_ASPECT_BLUE_LED.png", None, False),
    ("fit", "gbc", "sky_red_led_jp", NEXTUI_BASE, "GBC/768p/SkyWalker541/aspect/BRICK_GBC_ASPECT_RED_LED_JAPANESE.png", None, False),
    ("fit", "gbc", "krutz_vanilla", NEXTUI_BASE, "GBC/768p/KrutzOtrem/aspect/Aspect - Vanilla - Blank.png", None, False),
    ("fit", "gbc", "krutz_deep_space", NEXTUI_BASE, "GBC/768p/KrutzOtrem/aspect/Aspect - Deep Space - Blank.png", None, False),
    ("fit", "gbc", "krutz_pearly_gate", NEXTUI_BASE, "GBC/768p/KrutzOtrem/aspect/Aspect - Pearly Gate - Blank.png", None, False),
    ("fit", "gbc", "krutz_jusco_mario", NEXTUI_BASE, "GBC/768p/KrutzOtrem/aspect/Aspect - Jusco Mario Special E. - Blank.png", None, False),
    ("fit", "gbc", "krutz_pokemon", NEXTUI_BASE, "GBC/768p/KrutzOtrem/aspect/Aspect - Pokémon Special E. - Blank.png", None, False),
    ("fit", "gbc", "knulli_gbc", KNULLI_BASE, "default-knulli/systems/gbc-4_3.png", None, False),

    # --- GBA (integer: 4x 960x640, fit: 1024x683) ---
    ("integer", "gba", "sky_og", NEXTUI_BASE, "GBA/768p/SkyWalker541/native/BRICK_GBA_NATIVE_OG.png", None, True),
    ("integer", "gba", "sky_holographic", NEXTUI_BASE, "GBA/768p/SkyWalker541/native/BRICK_GBA_NATIVE_HOLOGRAPHIC.png", None, False),
    ("integer", "gba", "sky_og_pokemon", NEXTUI_BASE, "GBA/768p/SkyWalker541/native/BRICK_GBA_NATIVE_OG_POKEMON.png", None, False),
    ("integer", "gba", "sky_holographic_pokemon", NEXTUI_BASE, "GBA/768p/SkyWalker541/native/BRICK_GBA_NATIVE_HOLOGRAPHIC_POKEMON.png", None, False),
    ("integer", "gba", "krutz_vanilla", NEXTUI_BASE, "GBA/768p/KrutzOtrem/native/Native - Vanilla - Blank.png", None, False),
    ("integer", "gba", "krutz_deep_space", NEXTUI_BASE, "GBA/768p/KrutzOtrem/native/Native - Deep Space - Blank.png", None, False),
    ("integer", "gba", "krutz_pearly_gate", NEXTUI_BASE, "GBA/768p/KrutzOtrem/native/Native - Pearly Gate - Blank.png", None, False),
    ("integer", "gba", "krutz_bottomless_ocean", NEXTUI_BASE, "GBA/768p/KrutzOtrem/native/Native - Bottomless Ocean - Blank.png", None, False),
    ("integer", "gba", "krutz_next_pixel", NEXTUI_BASE, "GBA/768p/KrutzOtrem/native/Native - Next Pixel - Blank.png", None, False),
    ("integer", "gba", "krutz_celebi", NEXTUI_BASE, "GBA/768p/KrutzOtrem/native/Native - Celebi Special E. - Blank (20 Y).png", None, False),
    ("integer", "gba", "krutz_latios_latias", NEXTUI_BASE, "GBA/768p/KrutzOtrem/native/Native - Latios and Latias Special E. - Blank (20 Y).png", None, False),
    ("integer", "gba", "krutz_mario_luigi", NEXTUI_BASE, "GBA/768p/KrutzOtrem/native/Native - Mario & Luigi Special E. - Blank (20 Y).png", None, False),

    ("fit", "gba", "sky_og", NEXTUI_BASE, "GBA/768p/SkyWalker541/aspect/BRICK_GBA_ASPECT_OG.png", None, True),
    ("fit", "gba", "sky_holographic", NEXTUI_BASE, "GBA/768p/SkyWalker541/aspect/BRICK_GBA_ASPECT_HOLOGRAPHIC.png", None, False),
    ("fit", "gba", "krutz_vanilla", NEXTUI_BASE, "GBA/768p/KrutzOtrem/aspect/Aspect - Vanilla - Blank.png", None, False),
    ("fit", "gba", "krutz_deep_space", NEXTUI_BASE, "GBA/768p/KrutzOtrem/aspect/Aspect - Deep Space - Blank.png", None, False),
    ("fit", "gba", "krutz_pearly_gate", NEXTUI_BASE, "GBA/768p/KrutzOtrem/aspect/Aspect - Pearly Gate - Blank.png", None, False),
    ("fit", "gba", "mugwomp_gba", MUGWOMP_BASE, "GBA/GBA_logo_centered_1024x768.png", (1024, 683), False),
    ("fit", "gba", "mugwomp_gba_sp", MUGWOMP_BASE, "GBA/GBA_SP_1024x768.png", (1024, 683), False),

    # --- GG (integer: 5x 800x720, fit: 853x768) ---
    ("integer", "gg", "krutz_deep_space", NEXTUI_BASE, "GG/768p/KrutzOtrem/native/Native - Deep Space - Blank.png", None, True),
    ("integer", "gg", "krutz_vanilla", NEXTUI_BASE, "GG/768p/KrutzOtrem/native/Native - Vanilla - Blank.png", None, False),
    ("integer", "gg", "krutz_pearly_gate", NEXTUI_BASE, "GG/768p/KrutzOtrem/native/Native - Pearly Gate - Blank.png", None, False),
    ("integer", "gg", "krutz_bottomless_ocean", NEXTUI_BASE, "GG/768p/KrutzOtrem/native/Native - Bottomless Ocean - Blank.png", None, False),
    ("integer", "gg", "krutz_next_pixel", NEXTUI_BASE, "GG/768p/KrutzOtrem/native/Native - Next Pixel - Blank.png", None, False),

    ("fit", "gg", "krutz_deep_space", NEXTUI_BASE, "GG/768p/KrutzOtrem/aspect/Aspect - Deep Space - Blank.png", None, True),
    ("fit", "gg", "krutz_vanilla", NEXTUI_BASE, "GG/768p/KrutzOtrem/aspect/Aspect - Vanilla - Blank.png", None, False),
    ("fit", "gg", "krutz_pearly_gate", NEXTUI_BASE, "GG/768p/KrutzOtrem/aspect/Aspect - Pearly Gate - Blank.png", None, False),

    # --- LYNX (integer: 6x 960x612, fit: 1024x652) ---
    ("integer", "lynx", "krutz_deep_space", NEXTUI_BASE, "LYNX/768p/KrutzOtrem/native/Native - Deep Space - Blank.png", None, True),
    ("integer", "lynx", "krutz_vanilla", NEXTUI_BASE, "LYNX/768p/KrutzOtrem/native/Native - Vanilla - Blank.png", None, False),
    ("integer", "lynx", "krutz_pearly_gate", NEXTUI_BASE, "LYNX/768p/KrutzOtrem/native/Native - Pearly Gate - Blank.png", None, False),
    ("integer", "lynx", "krutz_bottomless_ocean", NEXTUI_BASE, "LYNX/768p/KrutzOtrem/native/Native - Bottomless Ocean - Blank.png", None, False),
    ("integer", "lynx", "krutz_next_pixel", NEXTUI_BASE, "LYNX/768p/KrutzOtrem/native/Native - Next Pixel - Blank.png", None, False),

    ("fit", "lynx", "knulli_lynx", KNULLI_BASE, "default-knulli/systems/lynx-4_3.png", None, True),
    ("fit", "lynx", "krutz_deep_space", NEXTUI_BASE, "LYNX/768p/KrutzOtrem/aspect/Aspect - Deep Space - Blank.png", None, False),
    ("fit", "lynx", "krutz_vanilla", NEXTUI_BASE, "LYNX/768p/KrutzOtrem/aspect/Aspect - Vanilla - Blank.png", None, False),
    ("fit", "lynx", "krutz_pearly_gate", NEXTUI_BASE, "LYNX/768p/KrutzOtrem/aspect/Aspect - Pearly Gate - Blank.png", None, False),

    # --- NGP / NGPC (integer: 5x 800x760, fit: 808x768) ---
    ("integer", "ngp", "mugwomp_ngpc", MUGWOMP_BASE, "NGP_NGPC/ngpc-1024x768-integer.png", None, True),
    ("integer", "ngp", "mugwomp_ngp", MUGWOMP_BASE, "NGP_NGPC/ngp-1024x768-integer.png", None, False),
    ("integer", "ngp", "krutz_deep_space", NEXTUI_BASE, "NGPC/768p/KrutzOtrem/native/Native - Deep Space - Blank.png", None, False),
    ("integer", "ngp", "krutz_vanilla", NEXTUI_BASE, "NGPC/768p/KrutzOtrem/native/Native - Vanilla - Blank.png", None, False),
    ("integer", "ngp", "krutz_pearly_gate", NEXTUI_BASE, "NGPC/768p/KrutzOtrem/native/Native - Pearly Gate - Blank.png", None, False),
    ("integer", "ngp", "krutz_bottomless_ocean", NEXTUI_BASE, "NGPC/768p/KrutzOtrem/native/Native - Bottomless Ocean - Blank.png", None, False),
    ("integer", "ngp", "krutz_next_pixel", NEXTUI_BASE, "NGPC/768p/KrutzOtrem/native/Native - Next Pixel - Blank.png", None, False),

    ("fit", "ngp", "mugwomp_ngpc", MUGWOMP_BASE, "NGP_NGPC/ngpc-1024x768-noninteger.png", None, True),
    ("fit", "ngp", "mugwomp_ngp", MUGWOMP_BASE, "NGP_NGPC/ngp-1024x768-noninteger.png", None, False),
    ("fit", "ngp", "knulli_ngpc", KNULLI_BASE, "default-knulli/systems/ngpc-4_3.png", None, False),
    ("fit", "ngp", "krutz_deep_space", NEXTUI_BASE, "NGPC/768p/KrutzOtrem/aspect/Aspect (Native) - Deep Space - Blank.png", None, False),
    ("fit", "ngp", "krutz_vanilla", NEXTUI_BASE, "NGPC/768p/KrutzOtrem/aspect/Aspect (Native) - Vanilla - Blank.png", None, False),

    # --- WS / WSC / PSP / PICO8 / VB / POKEMINI ---
    ("fit", "ws", "knulli_ws", KNULLI_BASE, "default-knulli/systems/wswan-4_3.png", None, True),
    ("fit", "wsc", "knulli_wsc", KNULLI_BASE, "default-knulli/systems/wswanc-4_3.png", None, True),
    ("integer", "psp", "knulli_psp", KNULLI_BASE, "default-knulli/systems/psp-4_3.png", None, True),
    ("fit", "psp", "knulli_psp", KNULLI_BASE, "default-knulli/systems/psp-4_3.png", None, True),
    ("integer", "pico8", "sky_pico8", NEXTUI_BASE, "P8/768p/SkyWalker541/Native/Pico8.png", None, True),
    ("integer", "pico8", "knulli_pico8", KNULLI_BASE, "default-knulli/systems/pico8-4_3.png", None, False),
    ("fit", "pico8", "sky_pico8", NEXTUI_BASE, "P8/768p/SkyWalker541/Native/Pico8.png", None, True),
    ("fit", "pico8", "knulli_pico8", KNULLI_BASE, "default-knulli/systems/pico8-4_3.png", None, False),
    ("integer", "vb", "knulli_vb", KNULLI_BASE, "default-knulli/systems/virtualboy-4_3.png", None, True),
    ("fit", "vb", "knulli_vb", KNULLI_BASE, "default-knulli/systems/virtualboy-4_3.png", None, True),
    ("integer", "pokemini", "knulli_pokemini", KNULLI_BASE, "default-knulli/systems/pokemini-4_3.png", None, True),
    ("fit", "pokemini", "knulli_pokemini", KNULLI_BASE, "default-knulli/systems/pokemini-4_3.png", None, True),

    # --- Arcade Vertical (opt-in styles; do NOT override horizontal 4:3 default) ---
    ("integer", "fbneo", "svera_vertical", SVERA_BASE, "1024/generic.png", None, False),
    ("fit", "fbneo", "svera_vertical", SVERA_BASE, "1024/generic.png", None, False),
    ("integer", "mame", "svera_vertical", SVERA_BASE, "1024/generic.png", None, False),
    ("fit", "mame", "svera_vertical", SVERA_BASE, "1024/generic.png", None, False),
    ("integer", "mame", "knulli_vertical", KNULLI_BASE, "default-knulli/systems/mame-90-4_3.png", None, False),
    ("fit", "mame", "knulli_vertical", KNULLI_BASE, "default-knulli/systems/mame-90-4_3.png", None, False),
    ("integer", "fbneo", "knulli_vertical", KNULLI_BASE, "default-knulli/systems/fbneo-90-4_3.png", None, False),
    ("fit", "fbneo", "knulli_vertical", KNULLI_BASE, "default-knulli/systems/fbneo-90-4_3.png", None, False),
]

SCREEN_W = 1024
SCREEN_H = 768


def download_bytes(url: str, retries: int = 4) -> bytes:
    last_err: Exception | None = None
    for attempt in range(retries):
        req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
        try:
            with urllib.request.urlopen(req, timeout=25) as resp:
                return resp.read()
        except urllib.error.HTTPError as e:
            last_err = e
            wait = 2.0 * (attempt + 1)
            if e.code == 429:
                retry_after = e.headers.get("Retry-After")
                if retry_after and retry_after.isdigit():
                    wait = min(int(retry_after), 15)
            time.sleep(wait)
        except Exception as e:  # noqa: BLE001
            last_err = e
            time.sleep(1.5 * (attempt + 1))
    raise RuntimeError(f"failed to download {url}: {last_err}")


def flood_fill_white_bg(im: Image.Image, threshold: int = 238) -> Image.Image:
    im = im.convert("RGBA")
    w, h = im.size
    px = im.load()
    visited = bytearray(w * h)
    q: collections.deque[tuple[int, int]] = collections.deque()

    def is_bg(r: int, g: int, b: int) -> bool:
        return r >= threshold and g >= threshold and b >= threshold

    for x in range(w):
        for y in (0, h - 1):
            r, g, b, _ = px[x, y]
            if is_bg(r, g, b):
                visited[y * w + x] = 1
                q.append((x, y))
    for y in range(h):
        for x in (0, w - 1):
            idx = y * w + x
            if not visited[idx]:
                r, g, b, _ = px[x, y]
                if is_bg(r, g, b):
                    visited[idx] = 1
                    q.append((x, y))

    while q:
        x, y = q.popleft()
        px[x, y] = (255, 255, 255, 0)
        for nx, ny in ((x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)):
            if 0 <= nx < w and 0 <= ny < h:
                idx = ny * w + nx
                if not visited[idx]:
                    r, g, b, _ = px[nx, ny]
                    if is_bg(r, g, b):
                        visited[idx] = 1
                        q.append((nx, ny))
    return im


def trim_and_fit(im: Image.Image, max_w: int = 180, max_h: int = 120) -> Image.Image:
    im = im.convert("RGBA")
    bbox = im.getbbox()
    if bbox:
        im = im.crop(bbox)
    w, h = im.size
    scale = min(max_w / max(w, 1), max_h / max(h, 1), 1.0)
    nw = max(1, int(round(w * scale)))
    nh = max(1, int(round(h * scale)))
    if (nw, nh) != (w, h):
        im = im.resize((nw, nh), Image.Resampling.LANCZOS)
    return im


def fetch_vanamo_icons(out_dir: Path) -> int:
    out_dir.mkdir(parents=True, exist_ok=True)
    ok = 0
    for plat_id, filename, remove_bg in VANAMO_ICONS:
        url = (
            "https://commons.wikimedia.org/wiki/Special:FilePath/"
            + urllib.parse.quote(filename)
            + "?width=240"
        )
        try:
            raw = download_bytes(url)
            im = Image.open(io.BytesIO(raw)).convert("RGBA")
            if remove_bg:
                im = flood_fill_white_bg(im)
            im = trim_and_fit(im, 180, 120)
            dest = out_dir / f"{plat_id}.png"
            im.save(dest, format="PNG", optimize=True)
            ok += 1
            print(f"[icon] {plat_id:10s} <- {filename} ({im.size[0]}x{im.size[1]})")
        except Exception as e:  # noqa: BLE001
            print(f"[icon] WARN {plat_id}: {e}", file=sys.stderr)
        time.sleep(0.15)

    for plat_id, url in EXTRA_OPEN_ICONS:
        try:
            raw = download_bytes(url)
            im = Image.open(io.BytesIO(raw)).convert("RGBA")
            im = trim_and_fit(im, 180, 120)
            dest = out_dir / f"{plat_id}.png"
            im.save(dest, format="PNG", optimize=True)
            ok += 1
            print(f"[icon] {plat_id:10s} <- {url.rsplit('/', 1)[-1]} ({im.size[0]}x{im.size[1]})")
        except Exception as e:  # noqa: BLE001
            print(f"[icon] WARN {plat_id}: {e}", file=sys.stderr)

    (out_dir / "ATTRIBUTION.txt").write_text(
        "Platform icons bundled in FluxUI:\n"
        "- Console hardware photographs by Evan-Amos (The Vanamo Online Game Museum),\n"
        "  released into the Public Domain (CC0) on Wikimedia Commons.\n"
        "  https://commons.wikimedia.org/wiki/User:Evan-Amos\n"
        "- Arcade / computer / fantasy console icons from libretro/retroarch-assets (xmb/systematic),\n"
        "  licensed under CC-BY 4.0 (https://github.com/libretro/retroarch-assets).\n"
        "- PortMaster icon from PortsMaster/PortMaster-GUI (MIT License).\n"
        "- Flash / Ruffle icon from ruffle-rs/ruffle (MIT / Apache-2.0 License).\n",
        encoding="utf-8",
    )
    return ok


def validate_fluxui_bezel_hole(im: Image.Image) -> tuple[int, int, int, int]:
    """Validate that a 1024x768 RGBA bezel passes FluxUI's detect_bezel_transparent_hole."""
    w, h = im.size
    if (w, h) != (SCREEN_W, SCREEN_H):
        raise ValueError(f"expected {SCREEN_W}x{SCREEN_H}, got {w}x{h}")
    px = im.load()
    min_x, min_y, max_x, max_y = w, h, -1, -1
    count = 0
    for y in range(h):
        for x in range(w):
            if px[x, y][3] < 64:
                count += 1
                if x < min_x:
                    min_x = x
                if x > max_x:
                    max_x = x
                if y < min_y:
                    min_y = y
                if y > max_y:
                    max_y = y
    if count < 64 * 64 or min_x >= max_x or min_y >= max_y:
        raise ValueError(f"no valid transparent hole (count={count})")
    bw = max_x - min_x + 1
    bh = max_y - min_y + 1
    if bw < 64 or bh < 64 or (bw == w and bh == h):
        raise ValueError(f"invalid transparent hole bbox ({min_x},{min_y}) {bw}x{bh}")
    return min_x, min_y, bw, bh


def build_aspect_fit_bezel(
    src_im: Image.Image, src_hole: tuple[int, int, int, int], target_w: int, target_h: int
) -> Image.Image:
    """Adapt an integer-scale 1024x768 bezel into an AspectFit 1024x768 bezel
    whose transparent viewport matches (target_w, target_h) centered on 1024x768
    with 0px game occlusion, by rescaling the outer border strips."""
    hx, hy, hw, hh = src_hole
    tx = (SCREEN_W - target_w) // 2
    ty = (SCREEN_H - target_h) // 2
    out = Image.new("RGBA", (SCREEN_W, SCREEN_H), (0, 0, 0, 0))

    if tx > 0 and hx > 0:
        left_src = src_im.crop((0, 0, hx, SCREEN_H))
        out.paste(left_src.resize((tx, SCREEN_H), Image.Resampling.LANCZOS), (0, 0))
    right_dst_w = SCREEN_W - (tx + target_w)
    right_src_x = hx + hw
    if right_dst_w > 0 and right_src_x < SCREEN_W:
        right_src = src_im.crop((right_src_x, 0, SCREEN_W, SCREEN_H))
        out.paste(
            right_src.resize((right_dst_w, SCREEN_H), Image.Resampling.LANCZOS),
            (tx + target_w, 0),
        )

    if ty > 0 and hy > 0:
        top_src = src_im.crop((0, 0, SCREEN_W, hy))
        out.paste(top_src.resize((SCREEN_W, ty), Image.Resampling.LANCZOS), (0, 0))
    bot_dst_h = SCREEN_H - (ty + target_h)
    bot_src_y = hy + hh
    if bot_dst_h > 0 and bot_src_y < SCREEN_H:
        bot_src = src_im.crop((0, bot_src_y, SCREEN_W, SCREEN_H))
        out.paste(
            bot_src.resize((SCREEN_W, bot_dst_h), Image.Resampling.LANCZOS),
            (0, ty + target_h),
        )

    out.paste(Image.new("RGBA", (target_w, target_h), (0, 0, 0, 0)), (tx, ty))
    return out


def fetch_rocknix_bezels(out_dir: Path) -> int:
    out_dir.mkdir(parents=True, exist_ok=True)
    int_dir = out_dir / "integer"
    fit_dir = out_dir / "fit"
    int_dir.mkdir(parents=True, exist_ok=True)
    fit_dir.mkdir(parents=True, exist_ok=True)
    ok = 0

    zf: zipfile.ZipFile | None = None
    try:
        zip_raw = download_bytes(ROCKNIX_BEZELS_ZIP_URL)
        zf = zipfile.ZipFile(io.BytesIO(zip_raw))
    except Exception as e:  # noqa: BLE001
        print(f"[bezel] WARN zip download failed ({e}), falling back to raw files", file=sys.stderr)

    def save_dual(plat_id: str, im: Image.Image, src_label: str) -> None:
        nonlocal ok
        if im.size != (SCREEN_W, SCREEN_H):
            im = im.resize((SCREEN_W, SCREEN_H), Image.Resampling.LANCZOS)
        hole = validate_fluxui_bezel_hole(im)
        im.save(int_dir / f"{plat_id}.png", format="PNG", optimize=True)
        int_style_dir = int_dir / plat_id
        int_style_dir.mkdir(parents=True, exist_ok=True)
        im.save(int_style_dir / "rocknix.png", format="PNG", optimize=True)
        ok += 1
        print(f"[bezel] {plat_id:6s} <- {src_label} (int hole={hole[2]}x{hole[3]}@{hole[0]},{hole[1]})")
        if plat_id in ASPECT_FIT_VIEWPORTS:
            tw, th = ASPECT_FIT_VIEWPORTS[plat_id]
            fit_im = build_aspect_fit_bezel(im, hole, tw, th)
            fit_hole = validate_fluxui_bezel_hole(fit_im)
            fit_im.save(fit_dir / f"{plat_id}.png", format="PNG", optimize=True)
            fit_style_dir = fit_dir / plat_id
            fit_style_dir.mkdir(parents=True, exist_ok=True)
            fit_im.save(fit_style_dir / "rocknix.png", format="PNG", optimize=True)
            print(f"[bezel] fit/{plat_id:6s} (fit hole={fit_hole[2]}x{fit_hole[3]}@{fit_hole[0]},{fit_hole[1]})")

    for plat_id, member in ROCKNIX_ZIP_BEZELS:
        try:
            if zf is not None:
                raw = zf.read(member)
            else:
                raw = download_bytes(ROCKNIX_BEZELS_RAW_BASE + "bezels_1024x768/" + member)
            im = Image.open(io.BytesIO(raw)).convert("RGBA")
            save_dual(plat_id, im, member)
        except Exception as e:  # noqa: BLE001
            print(f"[bezel] WARN {plat_id}: {e}", file=sys.stderr)

    for plat_id, rel_path in ROCKNIX_SCALED_BEZELS:
        try:
            raw = download_bytes(ROCKNIX_BEZELS_RAW_BASE + rel_path)
            im = Image.open(io.BytesIO(raw)).convert("RGBA")
            save_dual(plat_id, im, rel_path)
        except Exception as e:  # noqa: BLE001
            print(f"[bezel] WARN {plat_id}: {e}", file=sys.stderr)

    return ok


def fetch_community_bezels(out_dir: Path) -> int:
    """Download curated 1024x768 community bezels (deduplicated by URL), validate transparent
    holes, save every distinct style under <mode>/<plat>/<style>.png, and promote chosen
    defaults to <mode>/<plat>.png."""
    unique_urls = sorted({base + urllib.parse.quote(rel, safe="/") for _, _, _, base, rel, _, _ in COMMUNITY_BEZELS})
    url_cache: dict[str, bytes] = {}

    def fetch_url(url: str) -> tuple[str, bytes | None, str | None]:
        try:
            return url, download_bytes(url), None
        except Exception as e:  # noqa: BLE001
            return url, None, str(e)

    with concurrent.futures.ThreadPoolExecutor(max_workers=6) as pool:
        for url, data, err in pool.map(fetch_url, unique_urls):
            if data is not None:
                url_cache[url] = data
            else:
                print(f"[community] WARN download {url}: {err}", file=sys.stderr)

    ok = 0
    for mode, plat_id, style_name, base_url, rel_path, adapt_vp, set_default in COMMUNITY_BEZELS:
        url = base_url + urllib.parse.quote(rel_path, safe="/")
        raw = url_cache.get(url)
        if raw is None:
            continue
        try:
            im = Image.open(io.BytesIO(raw)).convert("RGBA")
            if im.size != (SCREEN_W, SCREEN_H):
                im = im.resize((SCREEN_W, SCREEN_H), Image.Resampling.LANCZOS)
            hole = validate_fluxui_bezel_hole(im)
            if adapt_vp is not None:
                im = build_aspect_fit_bezel(im, hole, adapt_vp[0], adapt_vp[1])
                hole = validate_fluxui_bezel_hole(im)

            mode_dir = out_dir / mode
            style_dir = mode_dir / plat_id
            style_dir.mkdir(parents=True, exist_ok=True)
            im.save(style_dir / f"{style_name}.png", format="PNG", optimize=True)
            if set_default:
                im.save(mode_dir / f"{plat_id}.png", format="PNG", optimize=True)
            ok += 1
            tag = " [DEFAULT]" if set_default else ""
            print(
                f"[community] {mode}/{plat_id}/{style_name} "
                f"(hole={hole[2]}x{hole[3]}@{hole[0]},{hole[1]}){tag}"
            )
        except Exception as e:  # noqa: BLE001
            print(f"[community] WARN {mode}/{plat_id}/{style_name}: {e}", file=sys.stderr)

    (out_dir / "ATTRIBUTION.txt").write_text(
        "Platform bezels bundled in FluxUI (1024x768 4:3, dual-mode integer/ & fit/ + multi-style):\n"
        "- LoveRetro/nextui-community-overlays (KrutzOtrem & SkyWalker541 768p overlays):\n"
        "  https://github.com/LoveRetro/nextui-community-overlays\n"
        "- mugwomp93/1024x768_overlays (DMG, GBP, GBC, GBA, NGP/NGPC):\n"
        "  https://github.com/mugwomp93/1024x768_overlays\n"
        "- chrizzo-hb/knulli-bezels (default-knulli 4:3 system bezels):\n"
        "  https://github.com/chrizzo-hb/knulli-bezels\n"
        "- svera/vertical-bezels-4-3 (1024x768 vertical arcade generic bezel):\n"
        "  https://github.com/svera/vertical-bezels-4-3\n"
        "- AveyondFly/bezels (ROCKNIX retroarch-bezels baseline):\n"
        "  https://github.com/AveyondFly/bezels\n",
        encoding="utf-8",
    )
    return ok


def main() -> int:
    parser = argparse.ArgumentParser(description="Fetch bundled FluxUI icons & bezels")
    parser.add_argument("--out", required=True, help="Output directory")
    parser.add_argument("--skip-icons", action="store_true", help="Skip downloading platform icons")
    args = parser.parse_args()

    out_root = Path(args.out)
    total_icons = len(VANAMO_ICONS) + len(EXTRA_OPEN_ICONS)
    total_rocknix = len(ROCKNIX_ZIP_BEZELS) + len(ROCKNIX_SCALED_BEZELS)
    total_community = len(COMMUNITY_BEZELS)

    icon_ok = total_icons if args.skip_icons else fetch_vanamo_icons(out_root / "platform_icons")
    rocknix_ok = fetch_rocknix_bezels(out_root / "bezels")
    community_ok = fetch_community_bezels(out_root / "bezels")
    print(
        f"Bundled assets summary: {icon_ok}/{total_icons} icons, "
        f"{rocknix_ok}/{total_rocknix} ROCKNIX bezels, "
        f"{community_ok}/{total_community} community bezels"
    )

    if not args.skip_icons and icon_ok < 38:
        print(f"ERROR: too few platform icons fetched ({icon_ok})", file=sys.stderr)
        return 1
    if rocknix_ok < 8:
        print(f"ERROR: too few ROCKNIX bezels fetched ({rocknix_ok})", file=sys.stderr)
        return 1
    if community_ok < 105:
        print(f"ERROR: too few community bezels fetched ({community_ok})", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
