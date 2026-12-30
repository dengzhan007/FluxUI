#!/usr/bin/env python3
"""Fetch and prepare bundled open-license runtime assets for FluxUI Pocket AIS builds:

1. Vanamo Online Game Museum (Evan-Amos, Public Domain / CC0) real console PNG icons
   from Wikimedia Commons + open-license icons for arcade/computer/fantasy/port platforms
   (Libretro retroarch-assets CC-BY 4.0, PortMaster MIT, Ruffle MIT/Apache-2.0)
   -> <out>/platform_icons/<platform_id>.png (max 180x120 RGBA).
2. Platform bezels from AveyondFly/bezels (AveyondFly/distribution_rocknix retroarch-bezels)
   for Pocket AIS 1024x768 (4:3), validated for FluxUI transparent-hole auto-alignment
   -> <out>/bezels/<platform_id>.png.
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
        ok += 1
        print(f"[bezel] {plat_id:6s} <- {src_label} (int hole={hole[2]}x{hole[3]}@{hole[0]},{hole[1]})")
        if plat_id in ASPECT_FIT_VIEWPORTS:
            tw, th = ASPECT_FIT_VIEWPORTS[plat_id]
            fit_im = build_aspect_fit_bezel(im, hole, tw, th)
            fit_hole = validate_fluxui_bezel_hole(fit_im)
            fit_im.save(fit_dir / f"{plat_id}.png", format="PNG", optimize=True)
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

    (out_dir / "ATTRIBUTION.txt").write_text(
        "Platform bezels sourced from AveyondFly/bezels (used by AveyondFly/distribution_rocknix\n"
        "retroarch-bezels package: https://github.com/AveyondFly/bezels),\n"
        "packaged for Pocket AIS 1024x768 (4:3) in dual sets: integer root (*.png) and AspectFit (fit/*.png).\n",
        encoding="utf-8",
    )
    return ok


def main() -> int:
    parser = argparse.ArgumentParser(description="Fetch bundled FluxUI icons & bezels")
    parser.add_argument("--out", required=True, help="Output directory")
    args = parser.parse_args()

    out_root = Path(args.out)
    total_icons = len(VANAMO_ICONS) + len(EXTRA_OPEN_ICONS)
    total_bezels = len(ROCKNIX_ZIP_BEZELS) + len(ROCKNIX_SCALED_BEZELS)
    icon_ok = fetch_vanamo_icons(out_root / "platform_icons")
    bezel_ok = fetch_rocknix_bezels(out_root / "bezels")
    print(f"Bundled assets summary: {icon_ok}/{total_icons} icons, {bezel_ok}/{total_bezels} bezels")

    if icon_ok < 38:
        print(f"ERROR: too few platform icons fetched ({icon_ok})", file=sys.stderr)
        return 1
    if bezel_ok < 8:
        print(f"ERROR: too few ROCKNIX bezels fetched ({bezel_ok})", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
