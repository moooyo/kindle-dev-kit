from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import build_shared_assets  # noqa: E402

REPO_ROOT = Path(__file__).resolve().parents[2]
_BASHISM_RE = re.compile(
    r"(?m)^\s*local\s+|\[\[|\bfunction\s+[A-Za-z_][A-Za-z0-9_]*|\[[^\]]*\s==\s[^\]]*\]"
)


class BuildSharedAssetsTests(unittest.TestCase):
    def test_fnv1a_64_matches_kindle_fonts_vectors(self) -> None:
        self.assertEqual(build_shared_assets.fnv1a_64(b""), 0xCBF29CE484222325)
        self.assertEqual(build_shared_assets.fnv1a_64(b"a"), 0xAF63DC4C8601EC8C)
        self.assertEqual(build_shared_assets.fnv1a_64(b"foobar"), 0x85944171F73967E8)
        self.assertEqual(build_shared_assets.format_fnv1a_64(b"foobar"), "85944171f73967e8")

    def test_deterministic_targz_and_zip_bundles_with_mtime_zero(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sans = root / "NotoSansSC-Regular.otf"
            serif = root / "NotoSerifSC-Regular.otf"
            pinyin = root / "dictionary.tsv"
            sans_bytes = b"OTTO" + b"sans-font-payload" * 64
            serif_bytes = b"OTTO" + b"serif-font-payload" * 64
            pinyin_bytes = b"ni\t\xe4\xbd\xa0\nhao\t\xe5\xa5\xbd\n"
            sans.write_bytes(sans_bytes)
            serif.write_bytes(serif_bytes)
            pinyin.write_bytes(pinyin_bytes)

            # Set distinct non-zero mtimes before first build.
            os.utime(sans, (1_700_000_111, 1_700_000_111))
            os.utime(serif, (1_700_000_222, 1_700_000_222))
            os.utime(pinyin, (1_700_000_333, 1_700_000_333))

            tgz1 = root / "out1" / "shared-assets.tar.gz"
            zip1 = root / "out1" / "shared-assets.zip"
            manifest1 = build_shared_assets.build_shared_asset_bundle(
                tgz1,
                sans_font=sans,
                serif_font=serif,
                pinyin_dict=pinyin,
                version="2026.12.09",
            )
            build_shared_assets.build_shared_asset_bundle(
                zip1,
                sans_font=sans,
                serif_font=serif,
                pinyin_dict=pinyin,
                version="2026.12.09",
            )

            # Mutate source mtimes and rebuild -> must be byte-identical.
            os.utime(sans, (1_800_000_111, 1_800_000_111))
            os.utime(serif, (1_800_000_222, 1_800_000_222))
            os.utime(pinyin, (1_800_000_333, 1_800_000_333))

            tgz2 = root / "out2" / "shared-assets.tar.gz"
            zip2 = root / "out2" / "shared-assets.zip"
            build_shared_assets.build_shared_asset_bundle(
                tgz2,
                sans_font=sans,
                serif_font=serif,
                pinyin_dict=pinyin,
                version="2026.12.09",
            )
            build_shared_assets.build_shared_asset_bundle(
                zip2,
                sans_font=sans,
                serif_font=serif,
                pinyin_dict=pinyin,
                version="2026.12.09",
            )

            self.assertEqual(tgz1.read_bytes(), tgz2.read_bytes())
            self.assertEqual(zip1.read_bytes(), zip2.read_bytes())

            # Inspect tarball metadata: mtime=0, uid=0, gid=0, sorted members.
            with tarfile.open(tgz1, mode="r:gz") as tf:
                members = tf.getmembers()
                names = [m.name for m in members]
                self.assertEqual(names, sorted(names))
                self.assertIn("install-shared-assets.sh", names)
                self.assertIn("manifest.json", names)
                self.assertIn("pinyin/dictionary.tsv", names)
                for m in members:
                    self.assertEqual(m.mtime, 0)
                    self.assertEqual(m.uid, 0)
                    self.assertEqual(m.gid, 0)
                    self.assertEqual(m.uname, "")
                    self.assertEqual(m.gname, "")
                installer_info = tf.getmember("install-shared-assets.sh")
                self.assertEqual(installer_info.mode & 0o777, 0o755)
                manifest_raw = tf.extractfile("manifest.json")
                assert manifest_raw is not None
                parsed_manifest = json.loads(manifest_raw.read().decode("utf-8"))

            self.assertEqual(parsed_manifest, manifest1)
            self.assertEqual(parsed_manifest["version"], "2026.12.09")
            self.assertEqual(
                parsed_manifest["total_bytes"],
                len(sans_bytes) + len(serif_bytes) + len(pinyin_bytes),
            )
            by_source = {a["source_name"]: a for a in parsed_manifest["assets"]}
            self.assertEqual(
                by_source["NotoSansSC-Regular.otf"]["sha256"],
                hashlib.sha256(sans_bytes).hexdigest(),
            )
            self.assertEqual(
                by_source["dictionary.tsv"]["sha256"],
                hashlib.sha256(pinyin_bytes).hexdigest(),
            )
            expected_sans_rel = (
                f"fonts/NotoSansSC-Regular.{build_shared_assets.format_fnv1a_64(sans_bytes)}.otf"
            )
            self.assertEqual(by_source["NotoSansSC-Regular.otf"]["relpath"], expected_sans_rel)

            # Inspect zip timestamps and contents.
            with zipfile.ZipFile(zip1, mode="r") as zf:
                self.assertEqual(zf.namelist(), sorted(zf.namelist()))
                for zi in zf.infolist():
                    self.assertEqual(zi.date_time, (1980, 1, 1, 0, 0, 0))

    def test_installer_is_posix_idempotent_preserves_inodes_and_rejects_symlinks(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sans = root / "NotoSansSC-Regular.otf"
            pinyin = root / "dictionary.tsv"
            sans.write_bytes(b"OTTOsans-v1")
            pinyin.write_bytes(b"zhong\t\xe4\xb8\xad\n")

            bundle = root / "shared-assets.tar.gz"
            manifest = build_shared_assets.build_shared_asset_bundle(
                bundle,
                sans_font=sans,
                pinyin_dict=pinyin,
                version="1.2.3",
            )

            extract_dir = root / "extracted"
            extract_dir.mkdir()
            with tarfile.open(bundle, mode="r:gz") as tf:
                if sys.version_info >= (3, 12):
                    tf.extractall(extract_dir, filter="data")
                else:
                    tf.extractall(extract_dir)

            installer = extract_dir / "install-shared-assets.sh"
            syn = subprocess.run(["sh", "-n", str(installer)], capture_output=True, text=True)
            self.assertEqual(syn.returncode, 0, syn.stderr)
            code_lines = [
                ln
                for ln in installer.read_text(encoding="utf-8").splitlines()
                if not ln.lstrip().startswith("#")
            ]
            self.assertIsNone(_BASHISM_RE.search("\n".join(code_lines)))

            target = root / "kindle-shared"
            first = subprocess.run(
                ["sh", str(installer), str(target)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(first.returncode, 0, first.stderr)
            self.assertIn("installed=2 skipped=0", first.stdout)

            assets = manifest["assets"]
            assert isinstance(assets, list)
            installed_paths = [target / a["relpath"] for a in assets]
            for p in installed_paths:
                self.assertTrue(p.is_file())
            self.assertTrue((target / "manifest.json").is_file())
            inodes_first = {p: p.stat().st_ino for p in installed_paths}

            # Second run must skip all matching files and preserve exact inodes.
            second = subprocess.run(
                ["sh", str(installer), str(target)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(second.returncode, 0, second.stderr)
            self.assertIn("installed=0 skipped=2", second.stdout)
            inodes_second = {p: p.stat().st_ino for p in installed_paths}
            self.assertEqual(inodes_first, inodes_second)

            # Corrupting one installed file causes only that file to be atomically replaced.
            pinyin_dst = target / "pinyin" / "dictionary.tsv"
            pinyin_dst.write_bytes(b"corrupted")
            third = subprocess.run(
                ["sh", str(installer), str(target)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(third.returncode, 0, third.stderr)
            self.assertIn("installed=1 skipped=1", third.stdout)
            self.assertEqual(pinyin_dst.read_bytes(), b"zhong\t\xe4\xb8\xad\n")

            # Replacing target with a symlink must be refused.
            decoy = root / "decoy.tsv"
            decoy.write_bytes(b"decoy")
            pinyin_dst.unlink()
            pinyin_dst.symlink_to(decoy)
            fourth = subprocess.run(
                ["sh", str(installer), str(target)],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(fourth.returncode, 0)
            self.assertIn("refusing symlink", fourth.stderr)

    def test_validation_rejects_empty_symlink_and_bad_extension(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            empty = root / "empty.otf"
            empty.write_bytes(b"")
            with self.assertRaises(ValueError):
                build_shared_assets.build_shared_asset_bundle(
                    root / "out.tar.gz", sans_font=empty
                )

            real = root / "real.otf"
            real.write_bytes(b"OTTOdata")
            sym = root / "sym.otf"
            sym.symlink_to(real)
            with self.assertRaises(ValueError):
                build_shared_assets.build_shared_asset_bundle(
                    root / "out.tar.gz", sans_font=sym
                )

            with self.assertRaises(ValueError):
                build_shared_assets.build_shared_asset_bundle(
                    root / "out.rar", sans_font=real
                )

            with self.assertRaises(ValueError):
                build_shared_assets.build_shared_asset_bundle(root / "out.tar.gz")

    def test_cli_builds_from_live_repo_assets(self) -> None:
        live_dict = REPO_ROOT / "assets/pinyin/dictionary.tsv"
        live_font = REPO_ROOT / "assets/fonts/StartupSansSC.otf"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out_tgz = root / "pack.tar.gz"
            manifest_out = root / "manifest.json"
            installer_out = root / "install-shared-assets.sh"
            rc = build_shared_assets.main(
                [
                    "--output",
                    str(out_tgz),
                    "--sans-font",
                    str(live_font),
                    "--pinyin-dict",
                    str(live_dict),
                    "--manifest-out",
                    str(manifest_out),
                    "--installer-out",
                    str(installer_out),
                ]
            )
            self.assertEqual(rc, 0)
            self.assertTrue(out_tgz.is_file())
            self.assertTrue(manifest_out.is_file())
            self.assertTrue(installer_out.is_file())
            parsed = json.loads(manifest_out.read_text(encoding="utf-8"))
            self.assertEqual(len(parsed["assets"]), 2)


if __name__ == "__main__":
    unittest.main()
