#!/usr/bin/env python3
"""Unit tests for tools/build-cores/package_fxp.py."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPT_DIR))

import package_fxp as pkg  # noqa: E402


class PackageFxpTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        self.catalog = SCRIPT_DIR / "cores-manifest.json"
        self.cores_dir = self.root / "cores"
        self.cores_dir.mkdir(parents=True, exist_ok=True)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def _write_fake_so(self, name: str, data: bytes = b"\x7fELFfake-aarch64") -> Path:
        p = self.cores_dir / name
        p.write_bytes(data)
        return p

    def test_build_and_verify_modern_mod_pack(self) -> None:
        manifest = json.loads(self.catalog.read_text(encoding="utf-8"))
        for c in manifest["cores"]:
            if c["pack_group"] == "modern":
                self._write_fake_so(c["so_file"], f"ELF:{c['id']}".encode("utf-8"))

        out = self.root / "fluxui-modern-cores-v1.0.0.fxp"
        summary = pkg.build_fxp(self.catalog, "modern", self.cores_dir, out)
        self.assertEqual(summary["id"], "fluxui-modern-cores")
        self.assertEqual(summary["missing"], [])
        self.assertGreater(summary["files_count"], 1)

        report = pkg.verify_fxp(out)
        self.assertTrue(report["ok"])
        self.assertTrue(report["has_valid_mod_toml"])
        self.assertEqual(report["kind"], "core")

    def test_build_and_verify_override_cores_pack(self) -> None:
        manifest = json.loads(self.catalog.read_text(encoding="utf-8"))
        for c in manifest["cores"]:
            if c["pack_group"] == "override":
                self._write_fake_so(c["so_file"], f"ELF:{c['id']}".encode("utf-8"))

        out = self.root / "fluxui-override-cores-v1.0.0.fxp"
        summary = pkg.build_fxp(self.catalog, "override", self.cores_dir, out)
        self.assertEqual(summary["id"], "fluxui-override-cores")

        report = pkg.verify_fxp(out)
        self.assertTrue(report["ok"])
        self.assertFalse(report["has_valid_mod_toml"])

        with zipfile.ZipFile(out, "r") as zf:
            pack = json.loads(zf.read("pack.json").decode("utf-8"))
            for item in pack["files"]:
                self.assertTrue(item["dest"].startswith("Cores/"))

    def test_allow_missing_partial_pack(self) -> None:
        self._write_fake_so("arq_gba_libretro.so", b"ELF:arq_gba")
        out = self.root / "partial.fxp"
        summary = pkg.build_fxp(
            self.catalog, "modern", self.cores_dir, out, allow_missing=True
        )
        self.assertEqual(summary["files_count"], 2)  # mod.toml + 1 core
        self.assertIn("gpsp_libretro.so", summary["missing"])
        self.assertTrue(pkg.verify_fxp(out)["ok"])

    def test_tampered_payload_fails_verify(self) -> None:
        self._write_fake_so("arq_gba_libretro.so", b"GOOD_CORE")
        out = self.root / "good.fxp"
        pkg.build_fxp(self.catalog, "modern", self.cores_dir, out, allow_missing=True)

        tampered = self.root / "tampered.fxp"
        with zipfile.ZipFile(out, "r") as src, zipfile.ZipFile(tampered, "w") as dst:
            for info in src.infolist():
                data = src.read(info.filename)
                if info.filename.endswith("arq_gba_libretro.so"):
                    data = b"BAD__CORE"
                dst.writestr(info.filename, data)

        with self.assertRaisesRegex(ValueError, "sha256 mismatch"):
            pkg.verify_fxp(tampered)

    def test_forbidden_dest_and_zip_slip_rejected(self) -> None:
        for bad in (
            "../evil_libretro.so",
            "/etc/passwd",
            "C:\\Windows\\x.so",
            "Games/GBA/test.gba",
            "Saves/GBA/test.srm",
            "config/user.toml",
            "Mods/other-pack/cores/x_libretro.so",
            "Themes/fluxui-modern-cores/scheme.toml",
        ):
            with self.assertRaises(ValueError, msg=f"should reject {bad}"):
                pkg.validate_fxp_dest("core", "fluxui-modern-cores", bad)

    def test_catalog_schema_consistency(self) -> None:
        data = json.loads(self.catalog.read_text(encoding="utf-8"))
        self.assertEqual(data["schema_version"], 1)
        seen_ids: set[str] = set()
        seen_files: set[tuple[str, str]] = set()
        for core in data["cores"]:
            self.assertNotIn(core["id"], seen_ids)
            seen_ids.add(core["id"])
            key = (core["pack_group"], core["so_file"])
            self.assertNotIn(key, seen_files)
            seen_files.add(key)
            self.assertIn(core["pack_group"], data["packs"])
            self.assertIn(core["runner"], pkg.VALID_RUNNERS)
            self.assertTrue(core["so_file"].endswith("_libretro.so"))
            self.assertEqual(core["priority"], 0)


if __name__ == "__main__":
    unittest.main()
