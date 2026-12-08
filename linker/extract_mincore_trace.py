#!/usr/bin/env python3
"""Map real-device cold-start mincore(2) / KHOT0001 resident `.text` page runs
back to exact LLD `--Map` symbols and emit a rebuild-stable canonical trace file.

Zero external dependencies (Python 3.9+ stdlib only).

Inputs:
  - `--elf`: Unstripped or stripped ELF32/ELF64 binary corresponding to `--map`
    (used solely to read `PT_LOAD` `PF_X` `(p_offset, p_vaddr, p_filesz)` mapping).
  - `--map`: LLD `--Map=<map>` produced when linking `--elf`.
  - `--mincore`: Text output from `tools/physical/mincore_dump` (`<off_hex> <len_hex>`
    per line) OR a binary `KHOT0001` hot-pages file.
  - `--output`: Output canonical symbol trace file (one rebuild-stable key per line).
"""

from __future__ import annotations

import argparse
from bisect import bisect_right
from pathlib import Path
import struct
import sys

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import generate_symbol_order as sym_ord  # noqa: E402

PT_LOAD = 1
PF_X = 1
HOT_MAGIC = b"KHOT0001"
HOT_HEADER_BYTES = 40
HOT_RUN_BYTES = 12


def parse_elf_exec_segments(elf_path: Path) -> list[tuple[int, int, int]]:
    """Return `(p_offset, p_vaddr, p_filesz)` for every executable `PT_LOAD` segment."""
    data = elf_path.read_bytes()
    if len(data) < 52 or data[:4] != b"\x7fELF":
        raise ValueError(f"Not an ELF file: {elf_path}")
    ei_class = data[4]
    ei_data = data[5]
    endian = "<" if ei_data == 1 else ">"
    segments: list[tuple[int, int, int]] = []
    if ei_class == 1:  # ELF32
        e_phoff, = struct.unpack_from(f"{endian}I", data, 28)
        e_phentsize, e_phnum = struct.unpack_from(f"{endian}HH", data, 42)
        for i in range(e_phnum):
            pos = e_phoff + i * e_phentsize
            p_type, p_offset, p_vaddr, _p_paddr, p_filesz, _p_memsz, p_flags, _p_align = (
                struct.unpack_from(f"{endian}IIIIIIII", data, pos)
            )
            if p_type == PT_LOAD and (p_flags & PF_X) and p_filesz > 0:
                segments.append((p_offset, p_vaddr, p_filesz))
    elif ei_class == 2:  # ELF64
        e_phoff, = struct.unpack_from(f"{endian}Q", data, 32)
        e_phentsize, e_phnum = struct.unpack_from(f"{endian}HH", data, 54)
        for i in range(e_phnum):
            pos = e_phoff + i * e_phentsize
            p_type, p_flags, p_offset, p_vaddr, _p_paddr, p_filesz, _p_memsz, _p_align = (
                struct.unpack_from(f"{endian}IIQQQQQQ", data, pos)
            )
            if p_type == PT_LOAD and (p_flags & PF_X) and p_filesz > 0:
                segments.append((p_offset, p_vaddr, p_filesz))
    else:
        raise ValueError(f"Unsupported ELF class {ei_class}: {elf_path}")
    if not segments:
        raise ValueError(f"No executable PT_LOAD segments found in {elf_path}")
    return segments


def parse_mincore_runs(trace_path: Path) -> list[tuple[int, int]]:
    """Parse resident `(file_offset, length)` runs from `mincore_dump` text or `KHOT0001`."""
    raw = trace_path.read_bytes()
    if raw.startswith(HOT_MAGIC):
        if len(raw) < HOT_HEADER_BYTES:
            raise ValueError(f"Truncated KHOT0001 header: {trace_path}")
        run_count, = struct.unpack_from("<I", raw, 36)
        runs: list[tuple[int, int]] = []
        pos = HOT_HEADER_BYTES
        for _ in range(run_count):
            if pos + HOT_RUN_BYTES > len(raw):
                break
            off, length = struct.unpack_from("<QI", raw, pos)
            pos += HOT_RUN_BYTES
            if length > 0:
                runs.append((off, length))
        return runs

    runs = []
    for line in raw.decode("utf-8", errors="replace").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        parts = stripped.split()
        if len(parts) < 2:
            continue
        off = int(parts[0], 16)
        length = int(parts[1], 16)
        if length > 0:
            runs.append((off, length))
    return runs


def file_runs_to_vma_ranges(
    runs: list[tuple[int, int]],
    exec_segments: list[tuple[int, int, int]],
) -> list[tuple[int, int]]:
    """Convert resident file byte runs into sorted, merged `[vma_start, vma_end)` intervals."""
    intervals: list[tuple[int, int]] = []
    for r_off, r_len in runs:
        r_end = r_off + r_len
        for seg_off, seg_vaddr, seg_sz in exec_segments:
            lo = max(r_off, seg_off)
            hi = min(r_end, seg_off + seg_sz)
            if hi > lo:
                v_lo = seg_vaddr + (lo - seg_off)
                v_hi = seg_vaddr + (hi - seg_off)
                intervals.append((v_lo, v_hi))
    if not intervals:
        return []
    intervals.sort()
    merged: list[tuple[int, int]] = [intervals[0]]
    for lo, hi in intervals[1:]:
        prev_lo, prev_hi = merged[-1]
        if lo <= prev_hi:
            merged[-1] = (prev_lo, max(prev_hi, hi))
        else:
            merged.append((lo, hi))
    return merged


def overlaps_any(lo: int, hi: int, merged_starts: list[int], merged: list[tuple[int, int]]) -> bool:
    """Return True if `[lo, hi)` overlaps any interval in sorted disjoint `merged`."""
    if hi <= lo or not merged:
        return False
    idx = bisect_right(merged_starts, lo) - 1
    if idx >= 0 and merged[idx][1] > lo:
        return True
    nxt = idx + 1
    if nxt < len(merged) and merged[nxt][0] < hi:
        return True
    return False


def extract_traced_symbol_keys(
    elf_path: Path,
    map_path: Path,
    mincore_path: Path,
    *,
    exclude_unlikely: bool = True,
) -> tuple[list[str], dict[str, int]]:
    """Extract sorted canonical symbol keys overlapping resident `.text` pages."""
    exec_segments = parse_elf_exec_segments(elf_path)
    runs = parse_mincore_runs(mincore_path)
    vma_ranges = file_runs_to_vma_ranges(runs, exec_segments)
    starts = [lo for lo, _ in vma_ranges]

    entries = sym_ord.parse_lld_text_symbols_with_vma(map_path)
    total_text_bytes = sum(sz for _, sz, _, _, _, _ in entries)
    resident_vma_bytes = sum(hi - lo for lo, hi in vma_ranges)

    keys: set[str] = set()
    matched_bytes = 0
    matched_symbols = 0
    for vma, size, _obj, mangled, demangled, is_unlikely in entries:
        if exclude_unlikely and is_unlikely:
            continue
        sym_end = vma + max(size, 1)
        if overlaps_any(vma, sym_end, starts, vma_ranges):
            key = sym_ord.canonical_trace_key(demangled, mangled)
            if key:
                keys.add(key)
                matched_symbols += 1
                matched_bytes += size

    sorted_keys = sorted(keys)
    stats = {
        "unique_keys": len(sorted_keys),
        "matched_symbols": matched_symbols,
        "matched_bytes": matched_bytes,
        "resident_vma_bytes": resident_vma_bytes,
        "total_text_bytes": total_text_bytes,
    }
    return sorted_keys, stats


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--elf", type=Path, required=True, help="ELF binary matching --map")
    parser.add_argument("--map", type=Path, required=True, help="LLD --Map file")
    parser.add_argument(
        "--mincore",
        type=Path,
        required=True,
        help="Resident page runs from mincore_dump or KHOT0001 hot-pages file",
    )
    parser.add_argument("--output", type=Path, required=True, help="Output canonical symbol trace file")
    parser.add_argument(
        "--include-unlikely",
        action="store_true",
        help="Include .text.unlikely.* splits overlapping resident pages",
    )
    args = parser.parse_args(argv)

    keys, stats = extract_traced_symbol_keys(
        args.elf,
        args.map,
        args.mincore,
        exclude_unlikely=not args.include_unlikely,
    )
    args.output.parent.mkdir(parents=True, exist_ok=True)
    header = (
        f"# kindle-dev-kit cold-start symbol trace "
        f"(unique_keys={stats['unique_keys']}, "
        f"matched={stats['matched_bytes'] / 1048576:.2f}MB/{stats['total_text_bytes'] / 1048576:.2f}MB, "
        f"resident={stats['resident_vma_bytes'] / 1048576:.2f}MB)\n"
    )
    args.output.write_text(
        header + "".join(f"{k}\n" for k in keys),
        encoding="utf-8",
    )
    print(
        f"extracted {stats['unique_keys']} canonical keys "
        f"({stats['matched_bytes'] / 1048576:.2f} MB / {stats['total_text_bytes'] / 1048576:.2f} MB, "
        f"resident={stats['resident_vma_bytes'] / 1048576:.2f} MB) -> {args.output}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
