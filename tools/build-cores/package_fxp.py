#!/usr/bin/env python3
"""Package built aarch64 libretro `.so` cores into a FluxUI `.fxp` Core Mod bundle.

Matches the exact runtime contract of:
  - `crates/flux-web/src/fxp.rs` (`pack.json`, `FxpManifest`, `schema_version = 1`, `kind = "core"`)
  - `crates/flux-web/src/modzip.rs` (path validation, entry count, uncompressed size limits)
  - `crates/flux-mod/src/lib.rs` (`mod.toml`, `ModManifest`, `[[cores]]` `CoreModEntry`)

Uses only Python 3 standard library modules.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import shutil
import stat
import subprocess
import sys
import zipfile
from pathlib import Path, PurePosixPath
from typing import Any

FXP_MANIFEST_NAME = "pack.json"
FXP_SCHEMA_VERSION = 1
MAX_FXP_UPLOAD_BYTES = 256 * 1024 * 1024
MAX_ZIP_UNCOMPRESSED_BYTES = 256 * 1024 * 1024
MAX_ZIP_ENTRY_COUNT = 2000

VALID_PACK_ID_RE = re.compile(r"^[A-Za-z0-9_-]{1,64}$")
VALID_RUNNERS = {"direct", "retroarch", "standalone", "emmc_bridge"}
FORBIDDEN_FIRST = {
    "games",
    "roms",
    "saves",
    "user.toml",
    "cloud_sync.toml",
    "play_stats.toml",
    "mod_permissions.toml",
}
FORBIDDEN_LAST = {
    "user.toml",
    "cloud_sync.toml",
    "play_stats.toml",
    "mod_permissions.toml",
}
GLIBC_VER_RE = re.compile(r"GLIBC_(\d+)\.(\d+)")


def sha256_file(path: Path) -> tuple[int, str]:
    h = hashlib.sha256()
    size = 0
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(64 * 1024)
            if not chunk:
                break
            size += len(chunk)
            h.update(chunk)
    return size, h.hexdigest()


def sha256_bytes(data: bytes) -> tuple[int, str]:
    return len(data), hashlib.sha256(data).hexdigest()


def validate_zip_entry_path(raw_name: str) -> list[str]:
    if not raw_name or "\x00" in raw_name:
        raise ValueError(f"invalid empty or NUL zip entry path: {raw_name!r}")
    if raw_name.startswith("/") or raw_name.startswith("\\"):
        raise ValueError(f"Zip Slip blocked (absolute path): {raw_name}")
    if len(raw_name) >= 2 and raw_name[1] == ":" and raw_name[0].isascii() and raw_name[0].isalpha():
        raise ValueError(f"Zip Slip blocked (drive prefix): {raw_name}")
    normalized = raw_name.replace("\\", "/")
    parts: list[str] = []
    for seg in normalized.split("/"):
        if not seg or seg == ".":
            continue
        if seg == "..":
            raise ValueError(f"Zip Slip blocked (parent traversal): {raw_name}")
        parts.append(seg)
    return parts


def validate_fxp_dest(kind: str, pack_id: str, raw_dest: str) -> str:
    parts = validate_zip_entry_path(raw_dest)
    if len(parts) < 2:
        raise ValueError(f"fxp dest must be inside an allowed folder: {raw_dest}")
    if parts[0].lower() in FORBIDDEN_FIRST or parts[-1].lower() in FORBIDDEN_LAST:
        raise ValueError(f"fxp dest is forbidden: {raw_dest}")
    head = parts[0]
    if kind == "core":
        if head == "Cores":
            return "/".join(parts)
        if head == "Mods" and len(parts) >= 3 and parts[1] == pack_id:
            return "/".join(parts)
    raise ValueError(f"fxp dest {raw_dest!r} is not permitted for kind {kind!r}")


def toml_quote(value: str) -> str:
    escaped = value.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n").replace("\r", "\\r")
    return f'"{escaped}"'


def render_mod_toml(
    pack_id: str,
    pack_name: str,
    version: str,
    mod_cores: list[dict[str, Any]],
) -> bytes:
    lines = [
        f"id = {toml_quote(pack_id)}",
        f"name = {toml_quote(pack_name)}",
        f"version = {toml_quote(version)}",
        "enabled = true",
    ]
    for entry in mod_cores:
        runner = entry.get("runner", "direct")
        if runner not in VALID_RUNNERS:
            raise ValueError(f"unsupported runner {runner!r} for core {entry.get('id')!r}")
        plats = ", ".join(toml_quote(str(p)) for p in entry.get("platforms", []))
        lines.extend(
            [
                "",
                "[[cores]]",
                f"id = {toml_quote(str(entry['id']))}",
                f"name = {toml_quote(str(entry['name']))}",
                f"platforms = [{plats}]",
                f"core_so = {toml_quote('cores/' + str(entry['so_file']))}",
                f"runner = {toml_quote(runner)}",
                f"priority = {int(entry.get('priority', 0))}",
            ]
        )
    return ("\n".join(lines) + "\n").encode("utf-8")


def verify_elf_glibc(so_path: Path, max_minor: int = 39) -> None:
    readelf = shutil.which("aarch64-linux-gnu-readelf") or shutil.which("readelf")
    if not readelf:
        raise RuntimeError("readelf / aarch64-linux-gnu-readelf not found in PATH")
    hdr = subprocess.run([readelf, "-h", str(so_path)], capture_output=True, text=True, check=True).stdout
    if "AArch64" not in hdr:
        raise ValueError(f"{so_path.name}: not an ARM AArch64 ELF binary")
    vers = subprocess.run([readelf, "-V", str(so_path)], capture_output=True, text=True, check=True).stdout
    bad: list[str] = []
    for match in GLIBC_VER_RE.finditer(vers):
        major, minor = int(match.group(1)), int(match.group(2))
        if (major, minor) > (2, max_minor):
            bad.append(match.group(0))
    if bad:
        unique = ", ".join(sorted(set(bad)))
        raise ValueError(f"{so_path.name}: requires GLIBC > 2.{max_minor}: {unique}")


def build_fxp(
    catalog_path: Path,
    group: str,
    cores_dir: Path,
    output_path: Path,
    version_override: str | None = None,
    dest_mode_override: str | None = None,
    allow_missing: bool = False,
    check_elf: bool = False,
    max_glibc_minor: int = 39,
) -> dict[str, Any]:
    catalog = json.loads(catalog_path.read_text(encoding="utf-8"))
    if group not in catalog.get("packs", {}):
        raise ValueError(f"unknown pack group {group!r} in {catalog_path}")
    pack_meta = catalog["packs"][group]
    pack_id = str(pack_meta["id"])
    if not VALID_PACK_ID_RE.match(pack_id):
        raise ValueError(f"invalid pack id: {pack_id!r}")
    pack_name = str(pack_meta["name"])
    version = str(version_override or pack_meta["version"])
    description = str(pack_meta.get("description", ""))

    selected = [c for c in catalog.get("cores", []) if c.get("pack_group") == group]
    if not selected:
        raise ValueError(f"no cores configured for pack group {group!r}")

    payloads: list[tuple[str, str, bytes | Path, int, str, bool]] = []
    mod_cores: list[dict[str, Any]] = []
    total_uncompressed = 0
    missing: list[str] = []

    for core in selected:
        so_file = str(core["so_file"])
        if "/" in so_file or "\\" in so_file or not so_file.endswith("_libretro.so"):
            raise ValueError(f"invalid core filename {so_file!r}")
        so_path = cores_dir / so_file
        if not so_path.is_file():
            missing.append(so_file)
            if allow_missing:
                continue
            raise FileNotFoundError(f"missing core binary: {so_path}")

        if check_elf:
            verify_elf_glibc(so_path, max_minor=max_glibc_minor)

        dest_mode = dest_mode_override or str(core.get("dest_mode", "mod"))
        size, digest = sha256_file(so_path)
        if dest_mode == "mod":
            dest = f"Mods/{pack_id}/cores/{so_file}"
            mod_cores.append(core)
        elif dest_mode == "cores":
            dest = f"Cores/{so_file}"
        else:
            raise ValueError(f"unsupported dest_mode {dest_mode!r} for {so_file}")

        dest_norm = validate_fxp_dest("core", pack_id, dest)
        src_norm = f"payload/{dest_norm}"
        validate_zip_entry_path(src_norm)
        total_uncompressed += size
        payloads.append((src_norm, dest_norm, so_path, size, digest, False))

    if not payloads:
        raise ValueError(f"no payload files found for pack group {group!r} (missing: {missing})")

    if mod_cores:
        mod_toml_bytes = render_mod_toml(pack_id, pack_name, version, mod_cores)
        mt_size, mt_sha = sha256_bytes(mod_toml_bytes)
        mt_dest = validate_fxp_dest("core", pack_id, f"Mods/{pack_id}/mod.toml")
        mt_src = f"payload/{mt_dest}"
        validate_zip_entry_path(mt_src)
        total_uncompressed += mt_size
        payloads.insert(0, (mt_src, mt_dest, mod_toml_bytes, mt_size, mt_sha, False))

    if total_uncompressed > MAX_ZIP_UNCOMPRESSED_BYTES:
        raise ValueError(
            f"uncompressed payload size {total_uncompressed} exceeds limit {MAX_ZIP_UNCOMPRESSED_BYTES}"
        )

    files_manifest = [
        {
            "src": src,
            "dest": dest,
            "size": size,
            "sha256": digest,
            "no_overwrite": no_overwrite,
        }
        for (src, dest, _data, size, digest, no_overwrite) in payloads
    ]
    manifest = {
        "schema_version": FXP_SCHEMA_VERSION,
        "id": pack_id,
        "name": pack_name,
        "version": version,
        "kind": "core",
        "description": description,
        "files": files_manifest,
    }
    manifest_bytes = (json.dumps(manifest, indent=2, ensure_ascii=False) + "\n").encode("utf-8")
    if len(payloads) + 1 > MAX_ZIP_ENTRY_COUNT:
        raise ValueError(f"entry count {len(payloads) + 1} exceeds {MAX_ZIP_ENTRY_COUNT}")

    output_path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(output_path, mode="w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        zf.writestr(FXP_MANIFEST_NAME, manifest_bytes)
        for src, _dest, data, _size, _digest, _no_overwrite in payloads:
            if isinstance(data, bytes):
                zf.writestr(src, data)
            else:
                zf.write(data, arcname=src)

    archive_size = output_path.stat().st_size
    if archive_size > MAX_FXP_UPLOAD_BYTES:
        raise ValueError(f"archive size {archive_size} exceeds limit {MAX_FXP_UPLOAD_BYTES}")

    return {
        "output": str(output_path),
        "id": pack_id,
        "version": version,
        "files_count": len(files_manifest),
        "uncompressed_bytes": total_uncompressed,
        "archive_bytes": archive_size,
        "missing": missing,
    }


def verify_fxp(fxp_path: Path) -> dict[str, Any]:
    archive_size = fxp_path.stat().st_size
    if archive_size > MAX_FXP_UPLOAD_BYTES:
        raise ValueError(f"archive size {archive_size} exceeds upload limit {MAX_FXP_UPLOAD_BYTES}")

    with zipfile.ZipFile(fxp_path, mode="r") as zf:
        infos = zf.infolist()
        if len(infos) > MAX_ZIP_ENTRY_COUNT:
            raise ValueError(f"too many entries in .fxp: {len(infos)}")

        entry_map: dict[str, zipfile.ZipInfo] = {}
        declared_total = 0
        for info in infos:
            # Check Unix symlink mode bits (matches crates/flux-web/src/fxp.rs)
            unix_mode = (info.external_attr >> 16) & 0o170000
            if unix_mode == stat.S_IFLNK:
                raise ValueError(f"Zip Slip blocked (symlink): {info.filename}")
            parts = validate_zip_entry_path(info.filename)
            if info.is_dir() or not parts:
                continue
            declared_total += info.file_size
            if declared_total > MAX_ZIP_UNCOMPRESSED_BYTES:
                raise ValueError("Zip Bomb blocked: uncompressed size exceeds limit")
            entry_map["/".join(parts)] = info

        if FXP_MANIFEST_NAME not in entry_map:
            raise ValueError(f"missing {FXP_MANIFEST_NAME} at root of .fxp")

        manifest = json.loads(zf.read(entry_map[FXP_MANIFEST_NAME]).decode("utf-8"))
        if manifest.get("schema_version") != FXP_SCHEMA_VERSION:
            raise ValueError(f"unsupported schema_version: {manifest.get('schema_version')!r}")
        pack_id = str(manifest.get("id", ""))
        if not VALID_PACK_ID_RE.match(pack_id):
            raise ValueError(f"invalid pack id: {pack_id!r}")
        kind = str(manifest.get("kind", ""))
        if kind != "core":
            raise ValueError(f"expected kind 'core', got {kind!r}")
        files = manifest.get("files")
        if not isinstance(files, list) or not files:
            raise ValueError("pack.json contains no files")

        actual_total = 0
        mod_toml_parsed = False
        for item in files:
            src = "/".join(validate_zip_entry_path(str(item["src"])))
            if src not in entry_map:
                raise ValueError(f"missing payload file in .fxp: {item['src']}")
            dest_norm = validate_fxp_dest(kind, pack_id, str(item["dest"]))

            h = hashlib.sha256()
            actual_size = 0
            with zf.open(entry_map[src], "r") as stream:
                chunks: list[bytes] = []
                collect_toml = PurePosixPath(dest_norm).name == "mod.toml"
                while True:
                    buf = stream.read(32 * 1024)
                    if not buf:
                        break
                    actual_size += len(buf)
                    actual_total += len(buf)
                    if actual_total > MAX_ZIP_UNCOMPRESSED_BYTES:
                        raise ValueError("Zip Bomb blocked: decompressed bytes exceed limit")
                    h.update(buf)
                    if collect_toml:
                        chunks.append(buf)
            if actual_size != int(item["size"]):
                raise ValueError(
                    f"size mismatch for {src}: expected {item['size']}, got {actual_size}"
                )
            digest = h.hexdigest()
            if digest.lower() != str(item["sha256"]).strip().lower():
                raise ValueError(
                    f"sha256 mismatch for {src}: expected {item['sha256']}, got {digest}"
                )
            if PurePosixPath(dest_norm).name == "mod.toml":
                _validate_mod_toml_bytes(b"".join(chunks), pack_id)
                mod_toml_parsed = True

        return {
            "ok": True,
            "path": str(fxp_path),
            "id": pack_id,
            "version": manifest.get("version"),
            "kind": kind,
            "files_count": len(files),
            "uncompressed_bytes": actual_total,
            "archive_bytes": archive_size,
            "has_valid_mod_toml": mod_toml_parsed,
        }


def _validate_mod_toml_bytes(raw: bytes, expected_id: str) -> None:
    try:
        import tomllib
    except ImportError:
        text = raw.decode("utf-8")
        if f'id = "{expected_id}"' not in text or "[[cores]]" not in text:
            raise ValueError("mod.toml missing expected id or [[cores]] section")
        return
    data = tomllib.loads(raw.decode("utf-8"))
    if data.get("id") != expected_id:
        raise ValueError(f"mod.toml id {data.get('id')!r} != pack id {expected_id!r}")
    for key in ("name", "version"):
        if not isinstance(data.get(key), str) or not data[key]:
            raise ValueError(f"mod.toml missing non-empty string field {key!r}")
    cores = data.get("cores", [])
    if not isinstance(cores, list) or not cores:
        raise ValueError("mod.toml must declare at least one [[cores]] entry")
    for c in cores:
        for req in ("id", "name", "core_so"):
            if not isinstance(c.get(req), str) or not c[req]:
                raise ValueError(f"[[cores]] entry missing {req!r}")
        if c.get("runner", "direct") not in VALID_RUNNERS:
            raise ValueError(f"[[cores]] entry has invalid runner: {c.get('runner')!r}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Package and verify FluxUI .fxp Core Mod bundles.")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_build = sub.add_parser("build", help="Build a .fxp Core Mod bundle from built .so cores.")
    p_build.add_argument(
        "--catalog",
        type=Path,
        default=Path(__file__).with_name("cores-manifest.json"),
        help="Path to cores-manifest.json",
    )
    p_build.add_argument("--group", required=True, help="Pack group key in catalog (modern | override)")
    p_build.add_argument("--cores-dir", type=Path, required=True, help="Directory containing *_libretro.so")
    p_build.add_argument("--output", type=Path, required=True, help="Output .fxp file path")
    p_build.add_argument("--version", default=None, help="Override pack version string")
    p_build.add_argument(
        "--dest-mode",
        choices=["mod", "cores"],
        default=None,
        help="Override destination mode for all cores in the group",
    )
    p_build.add_argument(
        "--allow-missing",
        action="store_true",
        help="Package whichever cores from the group are present instead of failing on missing ones",
    )
    p_build.add_argument(
        "--check-elf",
        action="store_true",
        help="Verify each .so is ARM aarch64 and GLIBC <= 2.39 via readelf",
    )
    p_build.add_argument(
        "--max-glibc-minor",
        type=int,
        default=39,
        help="Maximum allowed GLIBC minor version for 2.x (default: 39)",
    )

    p_verify = sub.add_parser("verify", help="Verify an existing .fxp Core Mod bundle.")
    p_verify.add_argument("fxp", type=Path, help="Path to .fxp archive")

    args = parser.parse_args(argv)
    if args.cmd == "build":
        summary = build_fxp(
            catalog_path=args.catalog,
            group=args.group,
            cores_dir=args.cores_dir,
            output_path=args.output,
            version_override=args.version,
            dest_mode_override=args.dest_mode,
            allow_missing=args.allow_missing,
            check_elf=args.check_elf,
            max_glibc_minor=args.max_glibc_minor,
        )
        print(json.dumps(summary, indent=2, ensure_ascii=False))
        return 0
    if args.cmd == "verify":
        summary = verify_fxp(args.fxp)
        print(json.dumps(summary, indent=2, ensure_ascii=False))
        return 0
    return 2


if __name__ == "__main__":
    sys.exit(main())
