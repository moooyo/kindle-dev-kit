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

    def test_check_staging_cli_and_validation_edge_cases(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            staging = root / "official-stage"
            (staging / "demo/app").mkdir(parents=True)
            (staging / "demo/app/demo").write_bytes(_make_arm_elf(hard_float=True, dynamic=False))
            (staging / "demo/app/helper").write_bytes(_make_arm_elf(hard_float=True, dynamic=True))
            notices = staging / "licenses/kindle-dev-kit"
            notices.mkdir(parents=True)
            for name in package_dev_bundle.REQUIRED_NOTICE_FILES:
                (notices / name).write_text(f"{name}\n", encoding="utf-8")
            (staging / ".kindle-build-profile").write_text("release\n", encoding="utf-8")

            clean_env = {k: v for k, v in os.environ.items() if k != "KINDLE_CARGO_PROFILE"}
            with mock.patch.dict(os.environ, clean_env, clear=True):
                rc = package_dev_bundle.main(
                    [
                        "--check-staging",
                        "--staging",
                        str(staging),
                        "--require-notices-dir",
                        "licenses/kindle-dev-kit",
                        "--static-arm",
                        "demo/app/demo",
                        "--dynamic-arm",
                        "demo/app/helper",
                    ]
                )
            self.assertEqual(rc, 0)
            self.assertEqual(list(root.rglob("*.zip")), [])

            # Normal packaging mode still requires --output.
            with self.assertRaises(SystemExit) as ctx:
                package_dev_bundle.main(["--staging", str(staging)])
            self.assertEqual(ctx.exception.code, 2)

            # Reject path traversal in --require-notices-dir.
            outside = root / "outside-notices"
            outside.mkdir()
            for name in package_dev_bundle.REQUIRED_NOTICE_FILES:
                (outside / name).write_text("ok\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                package_dev_bundle.validate_staging_dir(
                    staging, require_notices_dir="../outside-notices", env={}
                )

            # Reject missing required notice file.
            (notices / "THIRD_PARTY_NOTICES.md").unlink()
            with self.assertRaises(ValueError):
                package_dev_bundle.validate_staging_dir(
                    staging, require_notices_dir="licenses/kindle-dev-kit", env={}
                )
            (notices / "THIRD_PARTY_NOTICES.md").write_text("restored\n", encoding="utf-8")

            # Reject nested runtime data/ directory by default; accept when --allow-data-dir is set.
            (staging / "demo/data").mkdir()
            (staging / "demo/data/state.db").write_text("x", encoding="utf-8")
            with self.assertRaises(ValueError):
                package_dev_bundle.validate_staging_dir(staging, env={})
            with mock.patch.dict(os.environ, clean_env, clear=True):
                rc_data = package_dev_bundle.main(
                    ["--check-staging", "--allow-data-dir", "--staging", str(staging)]
                )
            self.assertEqual(rc_data, 0)
            (staging / "demo/data/state.db").unlink()
            (staging / "demo/data").rmdir()

            # Reject nested symlink.
            (staging / "demo/link").symlink_to(staging / "demo/app/demo")
            with self.assertRaises(ValueError):
                package_dev_bundle.validate_staging_dir(staging, env={})
            (staging / "demo/link").unlink()

            # Reject wrong ARM ELF type on --static-arm.
            with self.assertRaises(ValueError):
                package_dev_bundle.validate_staging_dir(
                    staging, static_arm_bins=["demo/app/helper"], env={}
                )


if __name__ == "__main__":
    unittest.main()
