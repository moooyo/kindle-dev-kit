#!/usr/bin/env python3
"""Unit tests for tools/byte_verified_zip.py."""

from __future__ import annotations

import json
from pathlib import Path
import sys
import tempfile
import unittest
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import byte_verified_zip  # noqa: E402


class ByteVerifiedZipTests(unittest.TestCase):
    def test_build_verify_and_receipt(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            staging = root / "staging"
            (staging / "app/bin").mkdir(parents=True)
            (staging / "app/launch.sh").write_text("#!/bin/sh\necho ok\n", encoding="utf-8")
            (staging / "app/bin/demo").write_bytes(b"\x7fELF" + bytes(range(256)) * 600)
            (staging / "app/README.txt").write_text("hello\n", encoding="utf-8")
            out = root / "dist/demo.zip"
            receipt_path = out.with_suffix(".byte-verification.json")

            members = byte_verified_zip.build_deterministic_zip(
                staging,
                out,
                executable_paths=["app/bin/demo"],
                allowed_paths={"app/launch.sh", "app/bin/demo", "app/README.txt"},
            )
            self.assertEqual(members, ["app/README.txt", "app/bin/demo", "app/launch.sh"])

            receipt = byte_verified_zip.verify_zip_against_staging(
                out, staging, expected_paths=members, receipt_path=receipt_path
            )
            self.assertTrue(receipt["byte_verified"])
            self.assertEqual(receipt["member_count"], 3)
            self.assertTrue(receipt_path.is_file())
            loaded = json.loads(receipt_path.read_text(encoding="utf-8"))
            self.assertEqual(loaded["members"][0]["path"], "app/README.txt")

            with zipfile.ZipFile(out, "r") as zf:
                self.assertEqual((zf.getinfo("app/bin/demo").external_attr >> 16) & 0o777, 0o755)
                self.assertEqual((zf.getinfo("app/launch.sh").external_attr >> 16) & 0o777, 0o755)
                self.assertEqual((zf.getinfo("app/README.txt").external_attr >> 16) & 0o777, 0o644)

    def test_detects_staging_mutation_and_member_mismatch(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            staging = root / "staging"
            staging.mkdir()
            (staging / "a.bin").write_bytes(b"original-bytes")
            out = root / "out.zip"
            byte_verified_zip.build_deterministic_zip(staging, out)

            (staging / "a.bin").write_bytes(b"tampered-bytes")
            with self.assertRaisesRegex(ValueError, "Byte-for-byte mismatch"):
                byte_verified_zip.verify_zip_against_staging(out, staging)

            (staging / "a.bin").write_bytes(b"original-bytes")
            (staging / "extra.txt").write_text("unexpected", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "member list differs"):
                byte_verified_zip.verify_zip_against_staging(out, staging)

    def test_rejects_symlinks_runtime_data_and_allowlist_violations(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            staging = root / "staging"
            (staging / "app").mkdir(parents=True)
            (staging / "app/a.txt").write_text("a", encoding="utf-8")
            (staging / "app/data").mkdir()
            (staging / "app/data/state.sqlite3").write_bytes(b"db")
            with self.assertRaisesRegex(ValueError, "Runtime state"):
                byte_verified_zip.collect_staging_files(staging)

            (staging / "app/data/state.sqlite3").unlink()
            (staging / "app/data").rmdir()
            (staging / "app/link").symlink_to(staging / "app/a.txt")
            with self.assertRaisesRegex(ValueError, "Symlink"):
                byte_verified_zip.collect_staging_files(staging)

            (staging / "app/link").unlink()
            with self.assertRaisesRegex(ValueError, "allowlist"):
                byte_verified_zip.collect_staging_files(staging, allowed_paths={"app/other.txt"})


if __name__ == "__main__":
    unittest.main()
