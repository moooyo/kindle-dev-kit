#!/usr/bin/env python3
"""Map chronological `-fsanitize-coverage=trace-pc-guard` PC traces back to
exact LLD `--Map` symbols and emit a rebuild-stable chronological trace file.

Zero external dependencies (Python 3.9+ stdlib only).

Inputs:
  - `--map`: LLD `--Map=<map>` produced when linking the instrumented binary.
  - `--pcs`: PC trace emitted by `tools/physical/trace_order_rt.c`
    (comment header + one hex VMA per line in exact first-execution order).
  - `--output`: Output canonical symbol trace file (`# trace-order: chronological`
    followed by one rebuild-stable key per line in true execution order).
  - `--elf`: Optional ELF32/ELF64 binary matching `--map` to restrict PCs to
    executable `PT_LOAD` (`PF_X`) VMA intervals.
  - `--include-unlikely`: Optional flag to keep `.text.unlikely.*` cold splits.
"""

from __future__ import annotations

import argparse
from bisect import bisect_right
from pathlib import Path
import sys

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import extract_mincore_trace as ext_mc  # noqa: E402
import generate_symbol_order as sym_ord  # noqa: E402

VmaEntry = tuple[int, int, str, bool, int]


def parse_trace_pcs(pcs_path: Path) -> list[int]:
    """Parse hex PC/VMA lines in exact chronological order, skipping comments."""
    pcs: list[int] = []
    for line in pcs_path.read_text(encoding="utf-8", errors="replace").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        token = stripped.split()[0]
        pcs.append(int(token, 16))
    return pcs


def build_vma_index(
    entries: list[tuple[int, int, str, str, str, bool]],
) -> tuple[list[int], list[VmaEntry]]:
    """Build a sorted `(vma_start, vma_end, canonical_key, is_unlikely, size)` index."""
    records: list[VmaEntry] = []
    for vma, size, _obj, mangled, demangled, is_unlikely in entries:
        key = sym_ord.canonical_trace_key(demangled, mangled)
        if not key:
            continue
        vma_end = vma + max(size, 1)
        records.append((vma, vma_end, key, is_unlikely, size))
    records.sort(key=lambda row: (row[0], row[1]))
    starts = [row[0] for row in records]
    return starts, records


def _addr_in_exec_vma_ranges(addr: int, vma_ranges: list[tuple[int, int]]) -> bool:
    for lo, hi in vma_ranges:
        if lo <= addr <= hi:
            return True
    return False


def resolve_pc(
    raw_pc: int,
    starts: list[int],
    index: list[VmaEntry],
) -> VmaEntry | None:
    """Resolve a recorded PC (return address) to its `(vma_start, vma_end, key, ...)` entry.

    Clears ARM Thumb interworking bit (`raw_pc & ~1`) and handles return
    addresses that point to the exact `vma_end` boundary right past a 2-byte
    or 4-byte call at the end of a function.
    """
    addr = raw_pc & ~1
    if not index or addr == 0:
        return None

    idx = bisect_right(starts, addr) - 1
    if idx >= 0:
        row = index[idx]
        if row[0] <= addr < row[1]:
            return row

    for delta in (2, 4):
        if addr < delta:
            continue
        probe = addr - delta
        p_idx = bisect_right(starts, probe) - 1
        if p_idx >= 0:
            row = index[p_idx]
            if row[0] <= probe < row[1] and addr == row[1]:
                return row

    return None


def extract_chronological_symbol_keys(
    map_path: Path,
    pcs_path: Path,
    *,
    elf_path: Path | None = None,
    exclude_unlikely: bool = True,
) -> tuple[list[str], dict[str, int]]:
    """Resolve chronological PCs to deduplicated canonical symbol keys in exact execution order."""
    entries = sym_ord.parse_lld_text_symbols_with_vma(map_path)
    total_text_bytes = sum(sz for _, sz, _, _, _, _ in entries)
    starts, index = build_vma_index(entries)

    exec_vma_ranges: list[tuple[int, int]] | None = None
    if elf_path is not None:
        exec_segments = ext_mc.parse_elf_exec_segments(elf_path)
        exec_vma_ranges = sorted(
            (seg_vaddr, seg_vaddr + seg_sz) for _off, seg_vaddr, seg_sz in exec_segments
        )

    pcs = parse_trace_pcs(pcs_path)
    ordered_keys: list[str] = []
    seen_keys: set[str] = set()
    resolved_pcs = 0
    unresolved_pcs = 0
    skipped_unlikely_pcs = 0
    matched_bytes = 0

    for raw_pc in pcs:
        addr = raw_pc & ~1
        if exec_vma_ranges is not None and not _addr_in_exec_vma_ranges(addr, exec_vma_ranges):
            unresolved_pcs += 1
            continue
        row = resolve_pc(raw_pc, starts, index)
        if row is None:
            unresolved_pcs += 1
            continue
        _vma_start, _vma_end, key, is_unlikely, size = row
        if exclude_unlikely and is_unlikely:
            skipped_unlikely_pcs += 1
            continue
        resolved_pcs += 1
        if key not in seen_keys:
            seen_keys.add(key)
            ordered_keys.append(key)
            matched_bytes += size

    stats = {
        "total_pcs": len(pcs),
        "resolved_pcs": resolved_pcs,
        "unresolved_pcs": unresolved_pcs,
        "skipped_unlikely_pcs": skipped_unlikely_pcs,
        "unique_keys": len(ordered_keys),
        "matched_bytes": matched_bytes,
        "total_text_bytes": total_text_bytes,
    }
    return ordered_keys, stats


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--map", type=Path, required=True, help="LLD --Map file")
    parser.add_argument(
        "--pcs",
        type=Path,
        required=True,
        help="Chronological hex PC trace from trace_order_rt.c",
    )
    parser.add_argument(
        "--output",
        type=Path,
        required=True,
        help="Output chronological canonical symbol trace file",
    )
    parser.add_argument(
        "--elf",
        type=Path,
        help="Optional ELF binary matching --map to filter PCs to executable PT_LOAD VMAs",
    )
    parser.add_argument(
        "--include-unlikely",
        action="store_true",
        help="Include .text.unlikely.* splits resolved from traced PCs",
    )
    args = parser.parse_args(argv)

    keys, stats = extract_chronological_symbol_keys(
        args.map,
        args.pcs,
        elf_path=args.elf,
        exclude_unlikely=not args.include_unlikely,
    )
    args.output.parent.mkdir(parents=True, exist_ok=True)
    header = (
        "# trace-order: chronological\n"
        f"# kindle-dev-kit chronological PC trace "
        f"(unique_keys={stats['unique_keys']}, "
        f"resolved_pcs={stats['resolved_pcs']}/{stats['total_pcs']}, "
        f"matched={stats['matched_bytes'] / 1048576:.2f}MB/{stats['total_text_bytes'] / 1048576:.2f}MB)\n"
    )
    args.output.write_text(
        header + "".join(f"{k}\n" for k in keys),
        encoding="utf-8",
    )
    print(
        f"extracted {stats['unique_keys']} chronological keys "
        f"(resolved_pcs={stats['resolved_pcs']}/{stats['total_pcs']}, "
        f"matched={stats['matched_bytes'] / 1048576:.2f} MB / "
        f"{stats['total_text_bytes'] / 1048576:.2f} MB) -> {args.output}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
