#!/usr/bin/env python3
"""Fetch and prepare bundled open-license runtime assets for FluxUI Pocket AIS builds:

1. Vanamo Online Game Museum (Evan-Amos, Public Domain / CC0) real console PNG icons
   from Wikimedia Commons + open-license icons for arcade/computer/fantasy/port platforms
   (Libretro retroarch-assets CC-BY 4.0, PortMaster MIT, Ruffle MIT/Apache-2.0)
   -> <out>/platform_icons/<platform_id>.png (max 180x120 RGBA).
2. Non-4:3 handheld bezels from llj503/dArkOS4RK3562 (libretro console-border shaders)
   cropped & calibrated to 1024x768 (4:3) AspectFit viewports -> <out>/bezels/<platform_id>.png.
"""

from __future__ import annotations

import argparse
import collections
import io
import os
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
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

DARKOS_BEZEL_BASE = (
    "https://raw.githubusercontent.com/llj503/dArkOS4RK3562/main/"
    "rootfs/home/ark/.config/retroarch/shaders/shaders_slang/"
    "handheld/console-border/resources/"
)

# (platform_id, filename, native_aspect_ratio, dual_screen_nds)
DARKOS_BEZELS: list[tuple[str, str, float, bool]] = [
    ("gb", "dmg-border-square-4x.png", 160.0 / 144.0, False),
    ("gbc", "color-border-square-4x.png", 160.0 / 144.0, False),
    ("gba", "gba-border-square-4x.png", 240.0 / 160.0, False),
    ("ngp", "ngpc-border-square-4x.png", 160.0 / 152.0, False),
    ("psp", "psp border.png", 480.0 / 272.0, False),
    ("nds", "nds-border-4x.png", 256.0 / 384.0, True),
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


def detect_bezel_hole(im: Image.Image, dual_nds: bool) -> tuple[int, int, int, int]:
    w, h = im.size
    px = im.load()
    if dual_nds:
        xs: list[int] = []
        ys: list[int] = []
        for y in range(int(h * 0.05), int(h * 0.95)):
            for x in range(int(w * 0.20), int(w * 0.80)):
                if px[x, y][3] < 128:
                    xs.append(x)
                    ys.append(y)
        return min(xs), min(ys), max(xs), max(ys)

    cx, cy = w // 2, h // 2
    left = cx
    while left > 0 and px[left, cy][3] < 200:
        left -= 1
    right = cx
    while right < w - 1 and px[right, cy][3] < 200:
        right += 1
    top = cy
    while top > 0 and px[cx, top][3] < 200:
        top -= 1
    bot = cy
    while bot < h - 1 and px[cx, bot][3] < 200:
        bot += 1
    return left + 1, top + 1, right - 1, bot - 1


def calibrate_bezel_to_4_3(im: Image.Image, native_ar: float, dual_nds: bool) -> Image.Image:
    w, h = im.size
    hx0, hy0, hx1, hy1 = detect_bezel_hole(im, dual_nds)
    hw = max(1, hx1 - hx0 + 1)
    hh = max(1, hy1 - hy0 + 1)
    cx = (hx0 + hx1) / 2.0
    cy = (hy0 + hy1) / 2.0

    screen_ar = SCREEN_W / SCREEN_H  # 4/3 = 1.3333
    if native_ar < screen_ar:
        # Pillarboxed on 4:3 (GB, GBC, NGP, NDS): match crop height to hole height
        crop_h = float(hh)
        crop_w = crop_h * screen_ar
    else:
        # Letterboxed on 4:3 (GBA, PSP): match crop width to hole width
        crop_w = float(hw)
        crop_h = crop_w / screen_ar

    x0 = int(round(cx - crop_w / 2.0))
    y0 = int(round(cy - crop_h / 2.0))
    x1 = int(round(cx + crop_w / 2.0))
    y1 = int(round(cy + crop_h / 2.0))
    x0 = max(0, x0)
    y0 = max(0, y0)
    x1 = min(w, x1)
    y1 = min(h, y1)

    cropped = im.crop((x0, y0, x1, y1)).resize((SCREEN_W, SCREEN_H), Image.Resampling.LANCZOS)

    # Guarantee 0px occlusion of FluxUI's centered AspectFit game viewport
    if native_ar < screen_ar:
        game_h = SCREEN_H
        game_w = min(SCREEN_W, int(round(SCREEN_H * native_ar)))
    else:
        game_w = SCREEN_W
        game_h = min(SCREEN_H, int(round(SCREEN_W / native_ar)))
    gx0 = (SCREEN_W - game_w) // 2
    gy0 = (SCREEN_H - game_h) // 2
    gx1 = gx0 + game_w
    gy1 = gy0 + game_h
    clear_box = Image.new("RGBA", (gx1 - gx0, gy1 - gy0), (0, 0, 0, 0))
    cropped.paste(clear_box, (gx0, gy0))
    return cropped


def fetch_darkos_bezels(out_dir: Path) -> int:
    out_dir.mkdir(parents=True, exist_ok=True)
    ok = 0
    for plat_id, filename, native_ar, dual_nds in DARKOS_BEZELS:
        url = DARKOS_BEZEL_BASE + urllib.parse.quote(filename)
        try:
            raw = download_bytes(url)
            im = Image.open(io.BytesIO(raw)).convert("RGBA")
            bezel = calibrate_bezel_to_4_3(im, native_ar, dual_nds)
            dest = out_dir / f"{plat_id}.png"
            bezel.save(dest, format="PNG", optimize=True)
            ok += 1
            print(f"[bezel] {plat_id:6s} <- {filename} ({bezel.size[0]}x{bezel.size[1]})")
        except Exception as e:  # noqa: BLE001
            print(f"[bezel] WARN {plat_id}: {e}", file=sys.stderr)

    (out_dir / "ATTRIBUTION.txt").write_text(
        "Handheld console-border bezels sourced from dArkOS4RK3562\n"
        "(https://github.com/llj503/dArkOS4RK3562, libretro slang-shaders console-border),\n"
        "calibrated to 1024x768 (4:3) AspectFit viewports for Pocket AIS.\n",
        encoding="utf-8",
    )
    return ok


def main() -> int:
    parser = argparse.ArgumentParser(description="Fetch bundled FluxUI icons & bezels")
    parser.add_argument("--out", required=True, help="Output directory")
    args = parser.parse_args()

    out_root = Path(args.out)
    total_icons = len(VANAMO_ICONS) + len(EXTRA_OPEN_ICONS)
    icon_ok = fetch_vanamo_icons(out_root / "platform_icons")
    bezel_ok = fetch_darkos_bezels(out_root / "bezels")
    print(f"Bundled assets summary: {icon_ok}/{total_icons} icons, {bezel_ok}/{len(DARKOS_BEZELS)} bezels")

    if icon_ok < 38:
        print(f"ERROR: too few platform icons fetched ({icon_ok})", file=sys.stderr)
        return 1
    if bezel_ok < 5:
        print(f"ERROR: too few dArkOS bezels fetched ({bezel_ok})", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
