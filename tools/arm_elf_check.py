#!/usr/bin/env python3
"""Verify 32-bit little-endian ARM ELF headers and optional release ABI policies.

Pure Python standard-library helper shared by app packaging and verification
scripts so every Kindle bundle enforces the same ELF admission contract.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from pathlib import Path
import struct
import sys
from typing import Iterable

ELF_ARM32_LE_PREFIX = b"\x7fELF\x01\x01"
EM_ARM = 40
ELF_HEADER_PROBE_BYTES = 20
ELF32_EHDR_SIZE = 52
EF_ARM_ABIMASK = 0xFF000000
EF_ARM_EABI_VER5 = 0x05000000
EF_ARM_ABI_FLOAT_HARD = 0x00000400
PT_DYNAMIC = 2
PT_INTERP = 3


@dataclass(frozen=True)
class ArmElfInfo:
    e_type: int
    e_flags: int
    eabi_version: int
    hard_float: bool
    has_dynamic: bool
    has_interp: bool
    interpreter: str | None


def is_arm32_le_elf_bytes(data: bytes | bytearray | memoryview) -> bool:
    """Return True iff `data` starts with a 32-bit LE ARM ELF header."""
    buf = memoryview(data)
    return (
        len(buf) >= ELF_HEADER_PROBE_BYTES
        and buf[:6].tobytes() == ELF_ARM32_LE_PREFIX
        and int.from_bytes(buf[18:20], "little") == EM_ARM
    )


def is_arm32_le_elf(path: Path) -> bool:
    """Return True iff `path` is a regular non-symlink 32-bit LE ARM ELF."""
    if path.is_symlink() or not path.is_file():
        return False
    try:
        with path.open("rb") as handle:
            header = handle.read(ELF_HEADER_PROBE_BYTES)
    except OSError:
        return False
    return is_arm32_le_elf_bytes(header)


def inspect_arm32_le_elf_bytes(
    data: bytes | bytearray | memoryview,
    label: str = "<bytes>",
) -> ArmElfInfo:
    """Parse ELF32 header flags and program headers from an in-memory buffer."""
    buf = memoryview(data)
    if (
        len(buf) < ELF32_EHDR_SIZE
        or buf[:6].tobytes() != ELF_ARM32_LE_PREFIX
        or int.from_bytes(buf[18:20], "little") != EM_ARM
    ):
        raise ValueError(f"Not a 32-bit little-endian ARM ELF: {label}")
    e_type = struct.unpack_from("<H", buf, 16)[0]
    e_phoff = struct.unpack_from("<I", buf, 28)[0]
    e_flags = struct.unpack_from("<I", buf, 36)[0]
    e_phentsize = struct.unpack_from("<H", buf, 42)[0]
    e_phnum = struct.unpack_from("<H", buf, 44)[0]

    has_dynamic = False
    has_interp = False
    interpreter: str | None = None
    if e_phoff > 0 and e_phnum > 0 and e_phentsize >= 32:
        table_end = e_phoff + e_phnum * e_phentsize
        if table_end > len(buf):
            raise ValueError(f"Truncated ELF program header table: {label}")
        for idx in range(e_phnum):
            off = e_phoff + idx * e_phentsize
            p_type, p_offset, _vaddr, _paddr, p_filesz = struct.unpack_from(
                "<5I", buf, off
            )
            if p_type == PT_DYNAMIC:
                has_dynamic = True
            elif p_type == PT_INTERP:
                has_interp = True
                if 0 < p_filesz <= 4096:
                    interp_end = p_offset + p_filesz
                    if interp_end > len(buf):
                        raise ValueError(f"Truncated ELF PT_INTERP segment: {label}")
                    raw_interp = buf[p_offset:interp_end].tobytes()
                    interpreter = raw_interp.split(b"\x00", 1)[0].decode(
                        "utf-8", errors="replace"
                    )

    return ArmElfInfo(
        e_type=e_type,
        e_flags=e_flags,
        eabi_version=(e_flags & EF_ARM_ABIMASK) >> 24,
        hard_float=(e_flags & EF_ARM_ABI_FLOAT_HARD) != 0,
        has_dynamic=has_dynamic,
        has_interp=has_interp,
        interpreter=interpreter,
    )


def inspect_arm32_le_elf(path: Path) -> ArmElfInfo:
    """Parse ELF32 header flags and program headers (PT_DYNAMIC / PT_INTERP)."""
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"Expected a regular non-symlink file: {path}")
    with path.open("rb") as handle:
        ehdr = handle.read(ELF32_EHDR_SIZE)
        if (
            len(ehdr) != ELF32_EHDR_SIZE
            or ehdr[:6] != ELF_ARM32_LE_PREFIX
            or int.from_bytes(ehdr[18:20], "little") != EM_ARM
        ):
            raise ValueError(f"Not a 32-bit little-endian ARM ELF: {path}")
        e_type = struct.unpack_from("<H", ehdr, 16)[0]
        e_phoff = struct.unpack_from("<I", ehdr, 28)[0]
        e_flags = struct.unpack_from("<I", ehdr, 36)[0]
        e_phentsize = struct.unpack_from("<H", ehdr, 42)[0]
        e_phnum = struct.unpack_from("<H", ehdr, 44)[0]

        has_dynamic = False
        has_interp = False
        interpreter: str | None = None
        if e_phoff > 0 and e_phnum > 0 and e_phentsize >= 32:
            handle.seek(e_phoff)
            for _ in range(e_phnum):
                phdr = handle.read(e_phentsize)
                if len(phdr) < 32:
                    raise ValueError(f"Truncated ELF program header table: {path}")
                p_type, p_offset, _vaddr, _paddr, p_filesz = struct.unpack_from(
                    "<5I", phdr, 0
                )
                if p_type == PT_DYNAMIC:
                    has_dynamic = True
                elif p_type == PT_INTERP:
                    has_interp = True
                    if 0 < p_filesz <= 4096:
                        pos = handle.tell()
                        handle.seek(p_offset)
                        raw_interp = handle.read(p_filesz)
                        handle.seek(pos)
                        interpreter = raw_interp.split(b"\x00", 1)[0].decode(
                            "utf-8", errors="replace"
                        )

    return ArmElfInfo(
        e_type=e_type,
        e_flags=e_flags,
        eabi_version=(e_flags & EF_ARM_ABIMASK) >> 24,
        hard_float=(e_flags & EF_ARM_ABI_FLOAT_HARD) != 0,
        has_dynamic=has_dynamic,
        has_interp=has_interp,
        interpreter=interpreter,
    )


def _validate_arm_elf_policy(
    info: ArmElfInfo,
    target: str,
    source: str,
    *,
    require_hard_float: bool,
    require_static: bool,
    require_dynamic: bool,
) -> ArmElfInfo:
    if require_hard_float:
        if (info.e_flags & EF_ARM_ABIMASK) != EF_ARM_EABI_VER5 or not info.hard_float:
            raise ValueError(
                f"Expected ARM EABI v5 hard-float ELF for {target} (flags=0x{info.e_flags:08x}): {source}"
            )
    if require_static and (info.has_dynamic or info.has_interp):
        raise ValueError(
            f"Expected static ELF (no PT_DYNAMIC/PT_INTERP) for {target}: {source}"
        )
    if require_dynamic and not (info.has_dynamic and info.has_interp):
        raise ValueError(
            f"Expected dynamic ELF (with PT_DYNAMIC and PT_INTERP) for {target}: {source}"
        )
    return info


def assert_arm32_le_elf_bytes(
    data: bytes | bytearray | memoryview,
    label: str = "<bytes>",
    *,
    require_hard_float: bool = False,
    require_static: bool = False,
    require_dynamic: bool = False,
) -> ArmElfInfo | None:
    """Validate an in-memory 32-bit LE ARM ELF and optional ABI/linkage policies."""
    if not require_hard_float and not require_static and not require_dynamic:
        if not is_arm32_le_elf_bytes(data):
            raise ValueError(f"Expected a 32-bit little-endian ARM ELF for {label}")
        return None
    if require_static and require_dynamic:
        raise ValueError("require_static and require_dynamic are mutually exclusive")
    info = inspect_arm32_le_elf_bytes(data, label=label)
    return _validate_arm_elf_policy(
        info,
        label,
        label,
        require_hard_float=require_hard_float,
        require_static=require_static,
        require_dynamic=require_dynamic,
    )


def assert_arm32_le_elf(
    path: Path,
    label: str | None = None,
    *,
    require_hard_float: bool = False,
    require_static: bool = False,
    require_dynamic: bool = False,
) -> ArmElfInfo | None:
    """Validate 32-bit LE ARM ELF and optional hard-float / linkage constraints."""
    target = label or str(path)
    if not require_hard_float and not require_static and not require_dynamic:
        if not is_arm32_le_elf(path):
            raise ValueError(
                f"Expected a 32-bit little-endian ARM ELF for {target}: {path}"
            )
        return None
    if require_static and require_dynamic:
        raise ValueError("require_static and require_dynamic are mutually exclusive")
    info = inspect_arm32_le_elf(path)
    return _validate_arm_elf_policy(
        info,
        target,
        str(path),
        require_hard_float=require_hard_float,
        require_static=require_static,
        require_dynamic=require_dynamic,
    )


def assert_staged_arm_binaries(
    staging: Path,
    relative_paths: Iterable[str],
    *,
    require_hard_float: bool = False,
    require_static: bool = False,
) -> None:
    """Validate every listed relative path under `staging` as a 32-bit ARM ELF."""
    root = staging.resolve(strict=True)
    for rel in relative_paths:
        assert_arm32_le_elf(
            root / rel,
            label=rel,
            require_hard_float=require_hard_float,
            require_static=require_static,
        )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--require-hard-float",
        action="store_true",
        help="Require ARM EABI v5 hard-float flags (EF_ARM_ABI_FLOAT_HARD)",
    )
    parser.add_argument(
        "--require-static",
        action="store_true",
        help="Require static linkage (reject PT_DYNAMIC / PT_INTERP)",
    )
    parser.add_argument(
        "--require-dynamic",
        action="store_true",
        help="Require dynamic linkage (require PT_DYNAMIC and PT_INTERP)",
    )
    parser.add_argument(
        "paths", nargs="+", type=Path, help="ELF binary paths to verify"
    )
    args = parser.parse_args(argv)
    for path in args.paths:
        try:
            assert_arm32_le_elf(
                path,
                require_hard_float=args.require_hard_float,
                require_static=args.require_static,
                require_dynamic=args.require_dynamic,
            )
        except ValueError as err:
            print(f"error: {err}", file=sys.stderr)
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
