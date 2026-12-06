from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import arm_elf_check  # noqa: E402


def make_elf_header(ei_class: int, ei_data: int, e_machine: int) -> bytes:
    header = bytearray(20)
    header[0:4] = b"\x7fELF"
    header[4] = ei_class
    header[5] = ei_data
    header[18:20] = e_machine.to_bytes(2, "little" if ei_data == 1 else "big")
    return bytes(header) + b"\x00" * 32


class ArmElfCheckTests(unittest.TestCase):
    def test_accepts_valid_arm32_le_elf_and_rejects_others(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            arm_bin = root / "app"
            arm_bin.write_bytes(make_elf_header(1, 1, 40))
            x86_bin = root / "x86"
            x86_bin.write_bytes(make_elf_header(2, 1, 62))
            be_bin = root / "armeb"
            be_bin.write_bytes(make_elf_header(1, 2, 40))
            short_bin = root / "short"
            short_bin.write_bytes(b"\x7fELF\x01\x01")
            link = root / "link"
            link.symlink_to(arm_bin)

            self.assertTrue(arm_elf_check.is_arm32_le_elf(arm_bin))
            arm_elf_check.assert_staged_arm_binaries(root, ["app"])
            self.assertEqual(arm_elf_check.main([str(arm_bin)]), 0)

            for bad in (x86_bin, be_bin, short_bin, link, root / "missing"):
                self.assertFalse(arm_elf_check.is_arm32_le_elf(bad))
                with self.assertRaises(ValueError):
                    arm_elf_check.assert_arm32_le_elf(bad)


if __name__ == "__main__":
    unittest.main()
