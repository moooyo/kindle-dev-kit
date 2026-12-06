from __future__ import annotations

from pathlib import Path
import struct
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import arm_elf_check  # noqa: E402


def make_elf(
    ei_class: int,
    ei_data: int,
    e_machine: int,
    *,
    e_flags: int = 0x05000400,
    dynamic_interp: bytes | None = None,
) -> bytes:
    header = bytearray(52)
    header[0:4] = b"\x7fELF"
    header[4] = ei_class
    header[5] = ei_data
    endian = "<" if ei_data == 1 else ">"
    struct.pack_into(endian + "H", header, 16, 2)  # ET_EXEC
    struct.pack_into(endian + "H", header, 18, e_machine)
    struct.pack_into(endian + "I", header, 36, e_flags)
    if dynamic_interp is None:
        return bytes(header)
    phoff = 52
    phnum = 2
    phentsize = 32
    interp_off = phoff + phnum * phentsize
    interp_bytes = dynamic_interp + b"\x00"
    struct.pack_into(endian + "I", header, 28, phoff)
    struct.pack_into(endian + "H", header, 42, phentsize)
    struct.pack_into(endian + "H", header, 44, phnum)
    ph_interp = struct.pack(
        endian + "8I", 3, interp_off, 0, 0, len(interp_bytes), len(interp_bytes), 4, 1
    )
    ph_dyn = struct.pack(endian + "8I", 2, 0, 0, 0, 0, 0, 6, 4)
    return bytes(header) + ph_interp + ph_dyn + interp_bytes


class ArmElfCheckTests(unittest.TestCase):
    def test_accepts_valid_arm32_le_elf_and_rejects_others(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            arm_bin = root / "app"
            arm_bin.write_bytes(make_elf(1, 1, 40))
            x86_bin = root / "x86"
            x86_bin.write_bytes(make_elf(2, 1, 62))
            be_bin = root / "armeb"
            be_bin.write_bytes(make_elf(1, 2, 40))
            short_bin = root / "short"
            short_bin.write_bytes(b"\x7fELF\x01\x01")
            link = root / "link"
            link.symlink_to(arm_bin)

            self.assertTrue(arm_elf_check.is_arm32_le_elf(arm_bin))
            arm_elf_check.assert_staged_arm_binaries(
                root, ["app"], require_hard_float=True, require_static=True
            )
            self.assertEqual(
                arm_elf_check.main(["--require-hard-float", "--require-static", str(arm_bin)]),
                0,
            )

            for bad in (x86_bin, be_bin, short_bin, link, root / "missing"):
                self.assertFalse(arm_elf_check.is_arm32_le_elf(bad))
                with self.assertRaises(ValueError):
                    arm_elf_check.assert_arm32_le_elf(bad)

    def test_enforces_hard_float_and_static_vs_dynamic_policies(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            soft_bin = root / "soft"
            soft_bin.write_bytes(make_elf(1, 1, 40, e_flags=0x05000200))
            dyn_bin = root / "dyn"
            dyn_bin.write_bytes(
                make_elf(1, 1, 40, e_flags=0x05000400, dynamic_interp=b"/lib/ld-linux-armhf.so.3")
            )

            with self.assertRaises(ValueError):
                arm_elf_check.assert_arm32_le_elf(soft_bin, require_hard_float=True)
            with self.assertRaises(ValueError):
                arm_elf_check.assert_arm32_le_elf(dyn_bin, require_static=True)

            info = arm_elf_check.assert_arm32_le_elf(
                dyn_bin, require_hard_float=True, require_dynamic=True
            )
            self.assertIsNotNone(info)
            assert info is not None
            self.assertEqual(info.interpreter, "/lib/ld-linux-armhf.so.3")
            self.assertEqual(info.eabi_version, 5)

    def test_in_memory_bytes_inspection_matches_file_policies(self) -> None:
        static_arm = make_elf(1, 1, 40)
        soft_arm = make_elf(1, 1, 40, e_flags=0x05000200)
        dyn_arm = make_elf(
            1, 1, 40, e_flags=0x05000400, dynamic_interp=b"/lib/ld-linux-armhf.so.3"
        )
        x86_bin = make_elf(2, 1, 62)

        self.assertTrue(arm_elf_check.is_arm32_le_elf_bytes(static_arm))
        self.assertFalse(arm_elf_check.is_arm32_le_elf_bytes(x86_bin))
        self.assertFalse(arm_elf_check.is_arm32_le_elf_bytes(b"\x7fELF\x01\x01"))

        static_info = arm_elf_check.assert_arm32_le_elf_bytes(
            static_arm, label="archive:app", require_hard_float=True, require_static=True
        )
        assert static_info is not None
        self.assertTrue(static_info.hard_float)
        self.assertFalse(static_info.has_dynamic)

        dyn_info = arm_elf_check.assert_arm32_le_elf_bytes(
            memoryview(dyn_arm),
            label="archive:helper",
            require_hard_float=True,
            require_dynamic=True,
        )
        assert dyn_info is not None
        self.assertEqual(dyn_info.interpreter, "/lib/ld-linux-armhf.so.3")

        with self.assertRaises(ValueError):
            arm_elf_check.assert_arm32_le_elf_bytes(soft_arm, require_hard_float=True)
        with self.assertRaises(ValueError):
            arm_elf_check.assert_arm32_le_elf_bytes(dyn_arm, require_static=True)
        with self.assertRaises(ValueError):
            arm_elf_check.inspect_arm32_le_elf_bytes(dyn_arm[:60], label="truncated-phdr")
        with self.assertRaises(ValueError):
            arm_elf_check.inspect_arm32_le_elf_bytes(dyn_arm[:-4], label="truncated-interp")


if __name__ == "__main__":
    unittest.main()
