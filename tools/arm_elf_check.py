#!/usr/bin/env python3
"""Verify 32-bit little-endian ARM ELF headers for staged Kindle binaries.

Pure Python standard-library helper shared by app packaging scripts so every
Kindle release/development bundle enforces the same ELF admission contract.
"""

from __future__ import annotations

import argparse
from pathlib import Path
import sys
from typing import Iterable

ELF_ARM32_LE_PREFIX = b"\x7fELF\x01\x01"
EM_ARM = 40
ELF_HEADER_PROBE_BYTES = 20


def is_arm32_le_elf(path: Path) -> bool:
    """Return True iff `path` is a regular non-symlink 32-bit LE ARM ELF."""
    if path.is_symlink() or not path.is_file():
        return False
    try:
        with path.open("rb") as handle:
            header = handle.read(ELF_HEADER_PROBE_BYTES)
    except OSError:
        return False
    return (
        len(header) == ELF_HEADER_PROBE_BYTES
        and header[:6] == ELF_ARM32_LE_PREFIX
        and int.from_bytes(header[18:20], "little") == EM_ARM
    )


def assert_arm32_le_elf(path: Path, label: str | None = None) -> None:
    """Raise ValueError if `path` is not a 32-bit little-endian ARM ELF."""
    if not is_arm32_le_elf(path):
        target = label or str(path)
        raise ValueError(
            f"Expected a 32-bit little-endian ARM ELF for {target}: {path}"
        )


def assert_staged_arm_binaries(
    staging: Path, relative_paths: Iterable[str]
) -> None:
    """Validate every listed relative path under `staging` as a 32-bit ARM ELF."""
    root = staging.resolve(strict=True)
    for rel in relative_paths:
        assert_arm32_le_elf(root / rel, label=rel)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "paths", nargs="+", type=Path, help="ELF binary paths to verify"
    )
    args = parser.parse_args(argv)
    for path in args.paths:
        try:
            assert_arm32_le_elf(path)
        except ValueError as err:
            print(f"error: {err}", file=sys.stderr)
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
