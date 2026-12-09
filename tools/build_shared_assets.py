#!/usr/bin/env python3
"""Deterministic shared Kindle asset pack builder for `/var/local/kindle-shared`.

Zero external dependencies (Python 3.9+ stdlib only).

Packages shared CJK OpenType fonts (optional NotoSansSC / NotoSerifSC OTF paths
plus any additional font files) and the offline Pinyin dictionary
(`assets/pinyin/dictionary.tsv`, automatically compiled to `pinyin/dict.kime`)
into a reproducible `mtime=0` `.tar.gz`, `.tar`, or `.zip` bundle containing:
  - `fonts/<stem>.<fnv1a64>.<ext>` (matching `kindle-fonts::SharedAssetStore`)
  - `pinyin/dictionary.tsv`
  - `pinyin/dict.kime` (compiled zero-sort `KIME0001` binary dictionary)
  - `manifest.json` (schema version, bundle version, total bytes, per-asset sizes,
    SHA-256, and 64-bit FNV-1a fingerprints)
  - `install-shared-assets.sh` (idempotent POSIX `/bin/sh` installer for BusyBox
    ash that installs into `/var/local/kindle-shared/{fonts,pinyin}` atomically
    without overwriting matching files, preserving inodes and page cache).
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import gzip
import hashlib
import io
import json
from pathlib import Path
import re
import struct
import sys
import tarfile
import zipfile

DEFAULT_TARGET_ROOT = "/var/local/kindle-shared"
DEFAULT_VERSION = "1.0.0"
SCHEMA_VERSION = 1
KIME_MAGIC = b"KIME0001"

_FNV1A_64_OFFSET_BASIS = 0xCBF29CE484222325
_FNV1A_64_PRIME = 0x00000100000001B3
_FNV1A_64_MASK = 0xFFFFFFFFFFFFFFFF
_VERSIONED_NAME_RE = re.compile(r"^([A-Za-z0-9._-]+)\.([0-9a-f]{16})\.([A-Za-z0-9_-]+)$")
_SAFE_STEM_RE = re.compile(r"[^A-Za-z0-9._-]")
_ZIP_FIXED_TIME = (1980, 1, 1, 0, 0, 0)


@dataclass(frozen=True)
class AssetSpec:
    category: str
    relpath: str
    source_name: str
    source_path: Path
    size: int
    sha256: str
    fnv1a64: str
    payload: bytes | None = None


def compile_kime_bytes(tsv_bytes: bytes) -> bytes | None:
    """Compile a UTF-8 `key\\tword\\trank` Pinyin TSV into the `KIME0001` binary format.

    Produces byte-for-byte identical output to `kindle_ime::Dictionary::to_kime_bytes`.
    Returns `None` when the input contains no valid 3-column `key\\tword\\trank` rows.
    """
    try:
        raw = tsv_bytes.decode("utf-8")
    except UnicodeDecodeError:
        return None
    if raw.startswith(chr(0xFEFF)):
        raw = raw[1:]

    rows: list[tuple[str, int, str]] = []
    for line in raw.split("\n"):
        if line.endswith("\r"):
            line = line[:-1]
        tab1 = line.find("\t")
        if tab1 < 0:
            continue
        rest1 = line[tab1 + 1 :]
        tab2 = rest1.find("\t")
        if tab2 < 0:
            continue
        key = line[:tab1]
        word = rest1[:tab2]
        rank_field = rest1[tab2 + 1 :].split("\t", 1)[0]
        if not key or not word or not all("a" <= ch <= "z" for ch in key):
            continue
        if not rank_field or not all("0" <= ch <= "9" for ch in rank_field):
            continue
        rank = int(rank_field)
        if rank > 0xFFFFFFFF:
            continue
        rows.append((key, rank, word))

    if not rows:
        return None

    rows.sort(key=lambda item: (item[0], item[1]))

    string_table = bytearray()
    group_records: list[tuple[int, int, int, int]] = []
    entry_records: list[tuple[int, int, int]] = []

    idx = 0
    total_rows = len(rows)
    while idx < total_rows:
        key = rows[idx][0]
        key_bytes = key.encode("utf-8")
        key_off = len(string_table)
        key_len = len(key_bytes)
        string_table.extend(key_bytes)

        entry_start = len(entry_records)
        seen_words: set[str] = set()
        while idx < total_rows and rows[idx][0] == key:
            _, rank, word = rows[idx]
            if word not in seen_words:
                seen_words.add(word)
                word_bytes = word.encode("utf-8")
                word_off = len(string_table)
                word_len = len(word_bytes)
                string_table.extend(word_bytes)
                entry_records.append((word_off, word_len, rank))
            idx += 1

        entry_len = len(entry_records) - entry_start
        group_records.append((key_off, key_len, entry_start, entry_len))

    out = bytearray(
        20 + len(group_records) * 16 + len(entry_records) * 12 + len(string_table)
    )
    struct.pack_into(
        "<8sIII",
        out,
        0,
        KIME_MAGIC,
        len(group_records),
        len(entry_records),
        len(string_table),
    )
    pos = 20
    for key_off, key_len, entry_start, entry_len in group_records:
        struct.pack_into("<IIII", out, pos, key_off, key_len, entry_start, entry_len)
        pos += 16
    for word_off, word_len, rank in entry_records:
        struct.pack_into("<III", out, pos, word_off, word_len, rank)
        pos += 12
    out[pos:] = string_table
    return bytes(out)


def build_derived_assets(assets: list[AssetSpec]) -> list[AssetSpec]:
    """Build deterministic derived assets (such as `pinyin/dict.kime` from `pinyin/dictionary.tsv`)."""
    derived: list[AssetSpec] = []
    for item in assets:
        if item.relpath == "pinyin/dictionary.tsv":
            tsv_bytes = item.payload if item.payload is not None else item.source_path.read_bytes()
            kime_bytes = compile_kime_bytes(tsv_bytes)
            if kime_bytes is not None:
                derived.append(
                    AssetSpec(
                        category="pinyin",
                        relpath="pinyin/dict.kime",
                        source_name="dict.kime",
                        source_path=item.source_path,
                        size=len(kime_bytes),
                        sha256=hashlib.sha256(kime_bytes).hexdigest(),
                        fnv1a64=format_fnv1a_64(kime_bytes),
                        payload=kime_bytes,
                    )
                )
    derived.sort(key=lambda item: item.relpath)
    return derived


def fnv1a_64(data: bytes) -> int:
    """Compute the 64-bit FNV-1a hash matching `kindle_fonts::shared_store::content_hash64`."""
    h = _FNV1A_64_OFFSET_BASIS
    for byte in data:
        h ^= byte
        h = (h * _FNV1A_64_PRIME) & _FNV1A_64_MASK
    return h


def format_fnv1a_64(data: bytes) -> str:
    return f"{fnv1a_64(data):016x}"


def _sanitize_stem(stem: str) -> str:
    if not stem or stem in (".", "..") or ".." in stem or stem.startswith(".") or stem.endswith("."):
        raise ValueError(f"invalid asset stem: {stem!r}")
    sanitized = _SAFE_STEM_RE.sub("_", stem)
    if not sanitized or all(ch == "_" for ch in sanitized):
        raise ValueError(f"asset stem contains no safe identifier characters: {stem!r}")
    return sanitized


def _versioned_font_filename(source_path: Path, data: bytes, *, versioned: bool) -> str:
    name = source_path.name
    if not versioned:
        return name
    existing = _VERSIONED_NAME_RE.match(name)
    if existing:
        stem, _old_hash, ext = existing.groups()
    else:
        stem = source_path.stem
        ext = source_path.suffix.lstrip(".")
    if not ext or not re.fullmatch(r"[A-Za-z0-9_-]+", ext):
        raise ValueError(f"invalid font file extension in {name!r}")
    safe_stem = _sanitize_stem(stem)
    return f"{safe_stem}.{format_fnv1a_64(data)}.{ext.lower()}"


def _read_regular_asset(path: Path, *, label: str) -> bytes:
    if not path.exists():
        raise FileNotFoundError(f"{label} does not exist: {path}")
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"{label} must be a regular non-symlink file: {path}")
    data = path.read_bytes()
    if not data:
        raise ValueError(f"{label} must not be empty: {path}")
    return data


def collect_assets(
    *,
    sans_font: Path | None = None,
    serif_font: Path | None = None,
    extra_fonts: list[Path] | None = None,
    pinyin_dict: Path | None = None,
    ca_bundle: Path | None = None,
    versioned_font_names: bool = True,
) -> list[AssetSpec]:
    """Read and fingerprint all requested shared assets."""
    specs: list[AssetSpec] = []
    seen_relpaths: set[str] = set()

    font_inputs: list[tuple[str, Path]] = []
    if sans_font is not None:
        font_inputs.append(("sans font", sans_font))
    if serif_font is not None:
        font_inputs.append(("serif font", serif_font))
    for path in extra_fonts or []:
        font_inputs.append(("font", path))

    for label, path in font_inputs:
        data = _read_regular_asset(path, label=label)
        dst_name = _versioned_font_filename(path, data, versioned=versioned_font_names)
        relpath = f"fonts/{dst_name}"
        if relpath in seen_relpaths:
            raise ValueError(f"duplicate staged asset path: {relpath}")
        seen_relpaths.add(relpath)
        specs.append(
            AssetSpec(
                category="fonts",
                relpath=relpath,
                source_name=path.name,
                source_path=path.resolve(),
                size=len(data),
                sha256=hashlib.sha256(data).hexdigest(),
                fnv1a64=format_fnv1a_64(data),
            )
        )

    if pinyin_dict is not None:
        data = _read_regular_asset(pinyin_dict, label="pinyin dictionary")
        relpath = "pinyin/dictionary.tsv"
        seen_relpaths.add(relpath)
        specs.append(
            AssetSpec(
                category="pinyin",
                relpath=relpath,
                source_name=pinyin_dict.name,
                source_path=pinyin_dict.resolve(),
                size=len(data),
                sha256=hashlib.sha256(data).hexdigest(),
                fnv1a64=format_fnv1a_64(data),
            )
        )

    if ca_bundle is not None:
        data = _read_regular_asset(ca_bundle, label="CA bundle")
        relpath = "certs/ca-bundle.pem"
        seen_relpaths.add(relpath)
        specs.append(
            AssetSpec(
                category="certs",
                relpath=relpath,
                source_name=ca_bundle.name,
                source_path=ca_bundle.resolve(),
                size=len(data),
                sha256=hashlib.sha256(data).hexdigest(),
                fnv1a64=format_fnv1a_64(data),
            )
        )

    if not specs:
        raise ValueError("at least one font, pinyin dictionary, or CA bundle asset must be supplied")

    specs.sort(key=lambda item: item.relpath)
    return specs


def build_manifest(
    assets: list[AssetSpec],
    *,
    version: str = DEFAULT_VERSION,
    target_root: str = DEFAULT_TARGET_ROOT,
    derived_assets: list[AssetSpec] | None = None,
) -> dict[str, object]:
    """Construct the deterministic JSON manifest structure for the asset pack."""
    manifest: dict[str, object] = {
        "schema_version": SCHEMA_VERSION,
        "version": version,
        "target_root": target_root,
        "total_bytes": sum(item.size for item in assets),
        "assets": [
            {
                "category": item.category,
                "relpath": item.relpath,
                "source_name": item.source_name,
                "size": item.size,
                "sha256": item.sha256,
                "fnv1a64": item.fnv1a64,
            }
            for item in assets
        ],
    }
    if derived_assets:
        manifest["derived_assets"] = [
            {
                "category": item.category,
                "relpath": item.relpath,
                "source_name": item.source_name,
                "size": item.size,
                "sha256": item.sha256,
                "fnv1a64": item.fnv1a64,
            }
            for item in derived_assets
        ]
    return manifest


def render_manifest_json(manifest: dict[str, object]) -> bytes:
    return (json.dumps(manifest, indent=2, sort_keys=False) + "\n").encode("utf-8")


def render_install_script(
    assets: list[AssetSpec],
    *,
    target_root: str = DEFAULT_TARGET_ROOT,
    derived_assets: list[AssetSpec] | None = None,
) -> bytes:
    """Render an idempotent, BusyBox-ash-compatible POSIX `/bin/sh` installer."""
    lines: list[str] = [
        "#!/bin/sh",
        "# Idempotent POSIX installer for shared Kindle assets (/var/local/kindle-shared).",
        "# Generated by tools/build_shared_assets.py; BusyBox ash safe (no bashisms).",
        "set -eu",
        "",
        'SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)',
        f'TARGET_ROOT="${{1:-${{KINDLE_SHARED_ROOT:-{target_root}}}}}"',
        "",
        "reject_symlink() {",
        '    if [ -L "$1" ]; then',
        '        printf "install-shared-assets: refusing symlink path: %s\\n" "$1" >&2',
        "        exit 1",
        "    fi",
        "}",
        "",
        "ensure_dir() {",
        '    reject_symlink "$1"',
        '    if [ ! -d "$1" ]; then',
        '        mkdir -p "$1"',
        "    fi",
        '    reject_symlink "$1"',
        "}",
        "",
        "file_size_bytes() {",
        '    wc -c <"$1" | tr -d " \\t\\r\\n"',
        "}",
        "",
        "install_if_changed() {",
        '    _src="$SCRIPT_DIR/$1"',
        '    _dst="$TARGET_ROOT/$1"',
        '    _expected_size="$2"',
        '    _expected_sha256="$3"',
        '    if [ ! -f "$_src" ] || [ -L "$_src" ]; then',
        '        printf "install-shared-assets: missing staged asset: %s\\n" "$_src" >&2',
        "        exit 1",
        "    fi",
        '    reject_symlink "$_dst"',
        '    if [ -f "$_dst" ]; then',
        '        _cur_size=$(file_size_bytes "$_dst")',
        '        if [ "$_cur_size" = "$_expected_size" ] && cmp -s "$_src" "$_dst"; then',
        "            SKIPPED=$((SKIPPED + 1))",
        "            return 0",
        "        fi",
        "    fi",
        '    _tmp="$_dst.pending.$$"',
        '    reject_symlink "$_tmp"',
        '    cp "$_src" "$_tmp"',
        '    chmod 644 "$_tmp"',
        '    if command -v sha256sum >/dev/null 2>&1 && [ -n "$_expected_sha256" ]; then',
        '        _got_sha256=$(sha256sum "$_tmp" | awk \'{print $1}\')',
        '        if [ "$_got_sha256" != "$_expected_sha256" ]; then',
        '            rm -f "$_tmp"',
        '            printf "install-shared-assets: sha256 mismatch for %s\\n" "$1" >&2',
        "            exit 1",
        "        fi",
        "    fi",
        '    mv "$_tmp" "$_dst"',
        "    INSTALLED=$((INSTALLED + 1))",
        "}",
        "",
        'ensure_dir "$TARGET_ROOT"',
        'ensure_dir "$TARGET_ROOT/fonts"',
        'ensure_dir "$TARGET_ROOT/pinyin"',
        'ensure_dir "$TARGET_ROOT/certs"',
        "",
        "INSTALLED=0",
        "SKIPPED=0",
        "",
    ]

    all_install_items = list(assets)
    if derived_assets:
        all_install_items.extend(derived_assets)
        all_install_items.sort(key=lambda item: item.relpath)

    for item in all_install_items:
        lines.append(
            f'install_if_changed "{item.relpath}" "{item.size}" "{item.sha256}"'
        )

    lines.extend(
        [
            "",
            'if [ -f "$SCRIPT_DIR/manifest.json" ] && [ ! -L "$SCRIPT_DIR/manifest.json" ]; then',
            '    _m_dst="$TARGET_ROOT/manifest.json"',
            '    reject_symlink "$_m_dst"',
            '    if [ ! -f "$_m_dst" ] || ! cmp -s "$SCRIPT_DIR/manifest.json" "$_m_dst"; then',
            '        _m_tmp="$_m_dst.pending.$$"',
            '        reject_symlink "$_m_tmp"',
            '        cp "$SCRIPT_DIR/manifest.json" "$_m_tmp"',
            '        chmod 644 "$_m_tmp"',
            '        mv "$_m_tmp" "$_m_dst"',
            "    fi",
            "fi",
            "",
            'printf "install-shared-assets: target=%s installed=%d skipped=%d\\n" "$TARGET_ROOT" "$INSTALLED" "$SKIPPED"',
            "",
        ]
    )
    return "\n".join(lines).encode("utf-8")


def _build_bundle_entries(
    assets: list[AssetSpec],
    manifest_bytes: bytes,
    installer_bytes: bytes,
    *,
    derived_assets: list[AssetSpec] | None = None,
) -> list[tuple[str, bytes, int]]:
    entries: list[tuple[str, bytes, int]] = [
        ("install-shared-assets.sh", installer_bytes, 0o755),
        ("manifest.json", manifest_bytes, 0o644),
    ]
    for item in assets:
        data = item.payload if item.payload is not None else item.source_path.read_bytes()
        entries.append((item.relpath, data, 0o644))
    for item in derived_assets or []:
        data = item.payload if item.payload is not None else item.source_path.read_bytes()
        entries.append((item.relpath, data, 0o644))
    entries.sort(key=lambda e: e[0])
    return entries


def _write_deterministic_tar(
    output_path: Path,
    entries: list[tuple[str, bytes, int]],
    *,
    compress_gzip: bool,
) -> None:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.USTAR_FORMAT) as tf:
        for arcname, payload, mode in entries:
            info = tarfile.TarInfo(name=arcname)
            info.size = len(payload)
            info.mtime = 0
            info.uid = 0
            info.gid = 0
            info.uname = ""
            info.gname = ""
            info.mode = mode
            tf.addfile(info, io.BytesIO(payload))
    tar_bytes = buf.getvalue()

    output_path.parent.mkdir(parents=True, exist_ok=True)
    if compress_gzip:
        gz_buf = io.BytesIO()
        with gzip.GzipFile(filename="", mode="wb", fileobj=gz_buf, mtime=0) as gz:
            gz.write(tar_bytes)
        output_path.write_bytes(gz_buf.getvalue())
    else:
        output_path.write_bytes(tar_bytes)


def _write_deterministic_zip(
    output_path: Path,
    entries: list[tuple[str, bytes, int]],
) -> None:
    output_path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(output_path, mode="w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        for arcname, payload, mode in entries:
            zi = zipfile.ZipInfo(filename=arcname, date_time=_ZIP_FIXED_TIME)
            zi.compress_type = zipfile.ZIP_DEFLATED
            zi.create_system = 3  # Unix
            zi.external_attr = (0o100000 | mode) << 16
            zf.writestr(zi, payload)


def build_shared_asset_bundle(
    output_path: Path,
    *,
    sans_font: Path | None = None,
    serif_font: Path | None = None,
    extra_fonts: list[Path] | None = None,
    pinyin_dict: Path | None = None,
    ca_bundle: Path | None = None,
    version: str = DEFAULT_VERSION,
    target_root: str = DEFAULT_TARGET_ROOT,
    versioned_font_names: bool = True,
    manifest_out: Path | None = None,
    installer_out: Path | None = None,
) -> dict[str, object]:
    """Build a deterministic shared-assets bundle and return its manifest dict."""
    assets = collect_assets(
        sans_font=sans_font,
        serif_font=serif_font,
        extra_fonts=extra_fonts,
        pinyin_dict=pinyin_dict,
        ca_bundle=ca_bundle,
        versioned_font_names=versioned_font_names,
    )
    derived_assets = build_derived_assets(assets)
    manifest = build_manifest(
        assets,
        version=version,
        target_root=target_root,
        derived_assets=derived_assets,
    )
    manifest_bytes = render_manifest_json(manifest)
    installer_bytes = render_install_script(
        assets,
        target_root=target_root,
        derived_assets=derived_assets,
    )
    entries = _build_bundle_entries(
        assets,
        manifest_bytes,
        installer_bytes,
        derived_assets=derived_assets,
    )

    lower_name = output_path.name.lower()
    if lower_name.endswith(".zip"):
        _write_deterministic_zip(output_path, entries)
    elif lower_name.endswith((".tar.gz", ".tgz")):
        _write_deterministic_tar(output_path, entries, compress_gzip=True)
    elif lower_name.endswith(".tar"):
        _write_deterministic_tar(output_path, entries, compress_gzip=False)
    else:
        raise ValueError(
            f"unsupported bundle extension for {output_path.name!r} "
            "(expected .tar.gz, .tgz, .tar, or .zip)"
        )

    if manifest_out is not None:
        manifest_out.parent.mkdir(parents=True, exist_ok=True)
        manifest_out.write_bytes(manifest_bytes)
    if installer_out is not None:
        installer_out.parent.mkdir(parents=True, exist_ok=True)
        installer_out.write_bytes(installer_bytes)
        installer_out.chmod(0o755)

    return manifest


def _default_pinyin_dict() -> Path:
    return Path(__file__).resolve().parent.parent / "assets" / "pinyin" / "dictionary.tsv"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--output",
        "-o",
        type=Path,
        required=True,
        help="Output deterministic archive path (.tar.gz, .tgz, .tar, or .zip)",
    )
    parser.add_argument(
        "--sans-font",
        type=Path,
        default=None,
        help="Optional NotoSansSC OTF font path",
    )
    parser.add_argument(
        "--serif-font",
        type=Path,
        default=None,
        help="Optional NotoSerifSC OTF font path",
    )
    parser.add_argument(
        "--font",
        dest="extra_fonts",
        action="append",
        type=Path,
        default=[],
        help="Additional font file to include under fonts/ (repeatable)",
    )
    parser.add_argument(
        "--pinyin-dict",
        type=Path,
        default=None,
        help="Path to pinyin dictionary.tsv (defaults to assets/pinyin/dictionary.tsv when present)",
    )
    parser.add_argument(
        "--no-pinyin",
        action="store_true",
        help="Omit pinyin/dictionary.tsv from the shared asset pack",
    )
    parser.add_argument(
        "--ca-bundle",
        type=Path,
        default=None,
        help="Optional PEM CA certificate bundle staged to certs/ca-bundle.pem",
    )
    parser.add_argument(
        "--version",
        default=DEFAULT_VERSION,
        help=f"Asset pack version string embedded in manifest.json (default: {DEFAULT_VERSION})",
    )
    parser.add_argument(
        "--target-root",
        default=DEFAULT_TARGET_ROOT,
        help=f"Target Kindle shared root (default: {DEFAULT_TARGET_ROOT})",
    )
    parser.add_argument(
        "--raw-font-names",
        action="store_true",
        help="Keep original font filenames instead of <stem>.<fnv1a16>.<ext>",
    )
    parser.add_argument(
        "--manifest-out",
        type=Path,
        default=None,
        help="Optional standalone output path for manifest.json",
    )
    parser.add_argument(
        "--installer-out",
        type=Path,
        default=None,
        help="Optional standalone output path for install-shared-assets.sh",
    )
    args = parser.parse_args(argv)

    pinyin_path: Path | None = None
    if not args.no_pinyin:
        candidate = args.pinyin_dict if args.pinyin_dict is not None else _default_pinyin_dict()
        if args.pinyin_dict is not None or candidate.is_file():
            pinyin_path = candidate

    try:
        manifest = build_shared_asset_bundle(
            args.output,
            sans_font=args.sans_font,
            serif_font=args.serif_font,
            extra_fonts=args.extra_fonts,
            pinyin_dict=pinyin_path,
            ca_bundle=args.ca_bundle,
            version=args.version,
            target_root=args.target_root,
            versioned_font_names=not args.raw_font_names,
            manifest_out=args.manifest_out,
            installer_out=args.installer_out,
        )
    except (OSError, ValueError) as exc:
        print(f"build_shared_assets: error: {exc}", file=sys.stderr)
        return 1

    asset_count = len(manifest["assets"])  # type: ignore[arg-type]
    print(
        f"build_shared_assets: wrote {args.output} "
        f"(version={manifest['version']}, assets={asset_count}, total_bytes={manifest['total_bytes']})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
