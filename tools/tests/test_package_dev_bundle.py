from __future__ import annotations

import json
import os
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import package_dev_bundle  # noqa: E402


def _make_arm_elf(*, hard_float: bool = True, dynamic: bool = False) -> bytes:
    header = bytearray(52)
    header[0:4] = b"\x7fELF"
    header[4] = 1  # ELF32
    header[5] = 1  # little-endian
    struct.pack_into("<H", header, 16, 2)
    struct.pack_into("<H", header, 18, 40)  # EM_ARM
    struct.pack_into("<I", header, 36, 0x05000400 if hard_float else 0x05000200)
    if not dynamic:
        return bytes(header)
    phoff = 52
    interp = b"/lib/ld-linux-armhf.so.3\x00"
    interp_off = phoff + 64
    struct.pack_into("<I", header, 28, phoff)
    struct.pack_into("<H", header, 42, 32)
    struct.pack_into("<H", header, 44, 2)
    ph_interp = struct.pack("<8I", 3, interp_off, 0, 0, len(interp), len(interp), 4, 1)
    ph_dyn = struct.pack("<8I", 2, 0, 0, 0, 0, 0, 6, 4)
    return bytes(header) + ph_interp + ph_dyn + interp


class PackageDevBundleTests(unittest.TestCase):
    def test_packages_verified_bundle_and_rejects_bad_elf(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            staging = root / "staging"
            (staging / "demo/app").mkdir(parents=True)
            (staging / "demo/app/demo").write_bytes(_make_arm_elf(hard_float=True, dynamic=False))
            (staging / "demo/app/helper").write_bytes(_make_arm_elf(hard_float=True, dynamic=True))
            (staging / "demo/launch.sh").write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")

            out_zip = root / "dist/demo-dev.zip"
            manifest_path = root / "dist/demo-dev.manifest.json"
            clean_env = {k: v for k, v in os.environ.items() if k != "KINDLE_CARGO_PROFILE"}
            with mock.patch.dict(os.environ, clean_env, clear=True):
                rc = package_dev_bundle.main(
                    [
                        "--staging",
                        str(staging),
                        "--output",
                        str(out_zip),
                        "--manifest",
                        str(manifest_path),
                        "--app",
                        "demo",
                        "--static-arm",
                        "demo/app/demo",
                        "--dynamic-arm",
                        "demo/app/helper",
                        "--executable",
                        "demo/launch.sh",
                    ]
                )
            self.assertEqual(rc, 0)
            self.assertTrue(out_zip.is_file())
            self.assertTrue((root / "dist/demo-dev.byte-verification.json").is_file())
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            self.assertEqual(manifest["app"], "demo")
            self.assertEqual(len(manifest["files"]), 3)

            # Soft-float ARM ELF must be rejected.
            (staging / "demo/app/demo").write_bytes(_make_arm_elf(hard_float=False))
            with self.assertRaises(ValueError):
                package_dev_bundle.package_bundle(
                    staging, out_zip, static_arm_bins=["demo/app/demo"]
                )

    def test_official_release_staging_guards_reject_release_fast(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            staging = root / "staging"
            staging.mkdir()
            (staging / "demo.txt").write_text("ok\n", encoding="utf-8")
            out_zip = root / "dist/demo-dev.zip"

            with self.assertRaises(ValueError):
                package_dev_bundle.assert_official_release_staging(
                    staging, out_zip, env={"KINDLE_CARGO_PROFILE": "release-fast"}
                )

            fast_staging = root / "kindle-fast"
            fast_staging.mkdir()
            with self.assertRaises(ValueError):
                package_dev_bundle.assert_official_release_staging(
                    fast_staging, out_zip, env={}
                )

            with self.assertRaises(ValueError):
                package_dev_bundle.assert_official_release_staging(
                    staging, root / "dist/demo-release-fast.zip", env={}
                )

            marker = staging / ".kindle-build-profile"
            marker.write_text("release-fast\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                package_dev_bundle.package_bundle(staging, out_zip)

            marker.write_text("release\n", encoding="utf-8")
            package_dev_bundle.assert_official_release_staging(staging, out_zip, env={})


if __name__ == "__main__":
    unittest.main()
