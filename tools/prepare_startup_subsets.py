#!/usr/bin/env python3
"""Generate compact, frequency-reordered CJK startup font subsets for Kindle apps.

Preserves glyph outlines and horizontal metrics verbatim from an already-licensed
OpenType/TrueType source face while:
  1. Dropping vertical writing tables (`vhea`, `vmtx`, `VORG`) and hinting.
  2. Desubroutinizing CFF (`desubroutinize = True`) to eliminate random LocalSubr
     cold page faults on Kindle's 4 KiB readahead.
  3. Reordering glyph IDs so Frame #1 UI characters and high-frequency CJK
     characters sit in the lowest 4 KiB pages of the font file.
  4. Writing either raw `.otf`/`.ttf` or deterministic `.gz` (`mtime=0`) output
     plus an optional JSON manifest recording provenance and inclusive Unicode
     codepoint ranges for runtime coverage gates.
"""

from __future__ import annotations

import argparse
from collections.abc import Iterable
import gzip
import hashlib
import io
import json
from pathlib import Path


DEFAULT_PUNCTUATION_RANGES = (
    (0x20, 0x7F),     # Basic ASCII
    (0x2010, 0x2030), # General punctuation (dashes, quotes, ellipsis)
    (0x2190, 0x2200), # Arrows
    (0x3000, 0x3040), # CJK symbols and punctuation
    (0xFF00, 0xFF60), # Fullwidth ASCII / punctuation
)


def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def collect_kana() -> set[int]:
    return set(range(0x3041, 0x3097)) | set(range(0x30A1, 0x30FD))


def collect_base_punctuation() -> set[int]:
    points: set[int] = set()
    for first, last in DEFAULT_PUNCTUATION_RANGES:
        points.update(range(first, last))
    return points


def collect_codepoints_from_files(root: Path, globs: Iterable[str]) -> set[int]:
    points: set[int] = set()
    for pattern in globs:
        for path in sorted(root.glob(pattern)):
            if path.is_file():
                points.update(map(ord, path.read_text(encoding="utf-8", errors="ignore")))
    return points


def collect_pinyin_frequency_ranks(dictionary_path: Path) -> dict[int, int]:
    """Load single-character corpus frequency ranks from an AOSP Pinyin TSV."""
    ranks: dict[int, int] = {}
    for line in dictionary_path.read_text(encoding="utf-8").splitlines():
        parts = line.split("\t")
        if len(parts) >= 3 and len(parts[1]) == 1:
            cp = ord(parts[1])
            try:
                score = int(parts[2])
            except ValueError:
                continue
            if cp not in ranks or score < ranks[cp]:
                ranks[cp] = score
    return ranks


def compress_ranges(codepoints: Iterable[int]) -> list[list[int]]:
    ordered = sorted(set(codepoints))
    if not ordered:
        return []
    ranges: list[list[int]] = []
    start = prev = ordered[0]
    for cp in ordered[1:]:
        if cp == prev + 1:
            prev = cp
        else:
            ranges.append([start, prev])
            start = prev = cp
    ranges.append([start, prev])
    return ranges


def build_glyph_order(
    cmap: dict[int, str],
    old_order: list[str],
    frame1_chars: str,
    freq_ranks: dict[int, int],
    ui_codepoints: set[int],
    kana_codepoints: set[int],
) -> list[str]:
    """Compute a glyph order placing Frame #1 UI glyphs and top CJK first."""
    seen: set[str] = {".notdef"}
    new_order: list[str] = [".notdef"]
    frame1_cps = sorted(ord(ch) for ch in set(frame1_chars))
    freq_cps = [
        cp
        for cp, _ in sorted(freq_ranks.items(), key=lambda kv: (kv[1], kv[0]))
        if cp in cmap
    ]
    for bucket in (frame1_cps, freq_cps, sorted(ui_codepoints), sorted(kana_codepoints)):
        for cp in bucket:
            glyph = cmap.get(cp)
            if glyph and glyph not in seen:
                seen.add(glyph)
                new_order.append(glyph)
    for glyph in old_order:
        if glyph not in seen:
            seen.add(glyph)
            new_order.append(glyph)
    return new_order


def _rename_family(font, family: str, style: str, postscript: str) -> None:
    name_table = font["name"]
    full_name = family if style == "Regular" else f"{family} {style}"
    updates = {
        1: family,
        2: style,
        4: full_name,
        6: postscript,
        16: family,
        17: style,
    }
    for record in list(name_table.names):
        if record.nameID in updates:
            name_table.setName(
                updates[record.nameID],
                record.nameID,
                record.platformID,
                record.platEncID,
                record.langID,
            )


def subset_face(
    *,
    source_path: Path,
    output_path: Path,
    family: str,
    style: str,
    postscript: str,
    weight: int | None,
    target_points: set[int] | None,
    frame1_chars: str = "",
    ui_codepoints: set[int] | None = None,
    freq_ranks: dict[int, int] | None = None,
    kana_codepoints: set[int] | None = None,
    horizontal_desubr_freq_order: bool = True,
    hinting: bool | None = None,
    license_name: str = "",
    license_file: str = "",
) -> dict[str, object]:
    """Subset, optionally desubroutinize, and optionally frequency-reorder one font face."""
    from fontTools import subset
    from fontTools.ttLib import TTFont
    from fontTools.ttLib.reorderGlyphs import reorderGlyphs

    src_bytes = source_path.read_bytes()
    src_raw = gzip.decompress(src_bytes) if source_path.suffix == ".gz" else src_bytes
    font = TTFont(io.BytesIO(src_raw))
    font.recalcTimestamp = False

    options = subset.Options()
    options.name_IDs = ["*"]
    options.name_languages = ["*"]
    options.name_legacy = True
    if horizontal_desubr_freq_order:
        options.layout_features = ["kern", "liga", "ccmp", "palt", "halt"]
        options.drop_tables += ["vhea", "vmtx", "VORG"]
        options.desubroutinize = True
    else:
        options.layout_features = ["*"]
    options.notdef_glyph = True
    options.notdef_outline = True
    options.recommended_glyphs = True
    if hinting is None:
        options.hinting = (
            False
            if horizontal_desubr_freq_order
            else (source_path.name.endswith(".ttf.gz") or source_path.suffix == ".ttf")
        )
    else:
        options.hinting = hinting

    subsetter = subset.Subsetter(options=options)
    avail = set(font.getBestCmap())
    selected = avail if target_points is None else (target_points & avail)
    subsetter.populate(unicodes=selected)
    subsetter.subset(font)

    if horizontal_desubr_freq_order:
        new_order = build_glyph_order(
            font.getBestCmap(),
            font.getGlyphOrder(),
            frame1_chars,
            freq_ranks or {},
            ui_codepoints or set(),
            kana_codepoints or set(),
        )
        reorderGlyphs(font, new_order)
    _rename_family(font, family, style, postscript)
    if weight is not None and "OS/2" in font:
        actual = int(font["OS/2"].usWeightClass)
        if actual != weight:
            raise ValueError(f"Expected weight {weight}, got {actual} for {source_path.name}")

    out_buf = io.BytesIO()
    font.save(out_buf, reorderTables=True)
    raw_bytes = out_buf.getvalue()
    output_path.parent.mkdir(parents=True, exist_ok=True)
    if output_path.suffix == ".gz":
        final_bytes = gzip.compress(raw_bytes, compresslevel=9, mtime=0)
    else:
        final_bytes = raw_bytes
    output_path.write_bytes(final_bytes)

    cmap_points = sorted(font.getBestCmap().keys())
    entry: dict[str, object] = {
        "file": output_path.name,
        "source_file": source_path.name,
        "source_sha256": sha256_hex(src_bytes),
        "family": family,
        "style": style,
        "weight": weight,
        "bytes": len(final_bytes),
        "uncompressed_bytes": len(raw_bytes),
        "sha256": sha256_hex(final_bytes),
        "uncompressed_sha256": sha256_hex(raw_bytes),
        "codepoints": len(cmap_points),
        "ranges": compress_ranges(cmap_points),
    }
    if license_name:
        entry["license"] = license_name
    if license_file:
        entry["license_file"] = license_file
    return entry


def run_config(config_path: Path) -> dict[str, object]:
    config = json.loads(config_path.read_text(encoding="utf-8"))
    root = (config_path.parent / config.get("root", ".")).resolve()
    frame1_chars = str(config.get("frame1_chars", ""))
    ui = collect_base_punctuation() | set(map(ord, frame1_chars))
    ui |= collect_codepoints_from_files(root, config.get("scan_globs", ()))

    freq_ranks: dict[int, int] = {}
    if config.get("frequency_tsv"):
        freq_ranks = collect_pinyin_frequency_ranks(root / config["frequency_tsv"])
    freq_ordered = [cp for cp, _ in sorted(freq_ranks.items(), key=lambda kv: (kv[1], kv[0]))]
    kana = collect_kana() if config.get("include_kana", True) else set()

    entries = []
    for face in config["faces"]:
        top_cjk = int(face.get("top_cjk_count", 0))
        extra_chars = str(face.get("extra_chars", ""))
        target = ui | kana | set(map(ord, extra_chars)) | set(freq_ordered[:top_cjk])
        entries.append(
            subset_face(
                source_path=root / face["source"],
                output_path=root / face["output"],
                family=face["family"],
                style=face["style"],
                postscript=face["postscript"],
                weight=face.get("weight"),
                target_points=target,
                frame1_chars=frame1_chars + extra_chars,
                ui_codepoints=ui,
                freq_ranks=freq_ranks,
                kana_codepoints=kana,
                license_name=face.get("license", ""),
                license_file=face.get("license_file", ""),
            )
        )

    manifest: dict[str, object] = {"version": 1, "faces": entries}
    if config.get("manifest"):
        manifest_path = root / config["manifest"]
        manifest_path.parent.mkdir(parents=True, exist_ok=True)
        manifest_path.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    return manifest


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, required=True, help="JSON subset specification")
    args = parser.parse_args(argv)
    manifest = run_config(args.config)
    print(json.dumps({"faces": len(manifest["faces"])}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
