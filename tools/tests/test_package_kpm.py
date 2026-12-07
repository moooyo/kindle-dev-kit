import json
import struct
import tarfile
import tempfile
import unittest
from pathlib import Path

import sys

TOOLS_DIR = Path(__file__).resolve().parents[1]
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

import package_kpm


def fake_arm32_hf_elf() -> bytes:
    """Minimal valid 52-byte ARM32 little-endian hard-float ELF header."""
    e_ident = b"\x7fELF\x01\x01\x01" + b"\x00" * 9
    # e_type=ET_EXEC(2), e_machine=EM_ARM(40), e_version=1, e_entry=0,
    # e_phoff=0, e_shoff=0, e_flags=EF_ARM_ABI_FLOAT_HARD(0x05000400),
    # e_ehsize=52, e_phentsize=32, e_phnum=0, e_shentsize=40, e_shnum=0, e_shstrndx=0
    header = struct.pack(
        "<HHIIIIIHHHHHH",
        2,
        40,
        1,
        0,
        0,
        0,
        0x05000400,
        52,
        32,
        0,
        40,
        0,
        0,
    )
    return e_ident + header


class PackageKpmTests(unittest.TestCase):
    def test_checked_relative_rejects_traversal_and_data_dir(self) -> None:
        package_kpm.checked_relative("demo/app/bin", ("demo/",))
        package_kpm.checked_relative("documents/Demo.sh", ("demo/",), ("documents/Demo.sh",))
        for bad in ("/etc/passwd", "../demo/a", "demo/data/db.sqlite", "other/file", "demo/a b"):
            with self.assertRaises(ValueError):
                package_kpm.checked_relative(bad, ("demo/",))

    def test_build_kpm_package_is_deterministic_and_verified(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            hooks = root / "hooks"
            hooks.mkdir()
            for hook in ("install.sh", "launch.sh", "uninstall.sh"):
                (hooks / hook).write_bytes(b"#!/bin/sh\necho ok\n")
            app_bin = root / "app"
            app_bin.write_bytes(fake_arm32_hf_elf())
            readme = root / "README.md"
            readme.write_text("demo\n", encoding="utf-8")

            manifest = {
                "manifest_version": 2,
                "id": "demo",
                "name": "Demo",
                "author": "test",
                "description": "Demo KPM package",
                "version": [1, 2, 3],
                "dependencies": [],
                "supported_platforms": ["kindlehf"],
            }
            out1 = root / "demo-1.kpkg"
            out2 = root / "demo-2.kpkg"
            for out in (out1, out2):
                report = package_kpm.build_kpm_package(
                    output=out,
                    manifest=manifest,
                    inputs={"demo/app/demo": app_bin, "demo/README.md": readme},
                    hooks_dir=hooks,
                    allowed_prefixes=("demo/",),
                    executable_paths={"demo/app/demo"},
                    elf_checks={"demo/app/demo": True},
                    application_payload_path="demo/app/demo",
                )
                self.assertEqual(report["artifact"], out.name)

            self.assertEqual(out1.read_bytes(), out2.read_bytes())
            with tarfile.open(out1, "r:gz") as tf:
                names = tf.getnames()
                self.assertIn("manifest.json", names)
                self.assertIn("payload.tsv", names)
                self.assertIn("payload/demo/app/demo", names)
                parsed = json.loads(tf.extractfile("manifest.json").read().decode("utf-8"))
                self.assertEqual(parsed["version"], [1, 2, 3])


if __name__ == "__main__":
    unittest.main()
