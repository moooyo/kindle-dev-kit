#!/usr/bin/env python3
"""Deterministic ZIP builder and `--byte-verified` staging verifier.

Verifies generated Kindle release/development archives without adding redundant
SHA-256 passes over the payload:
  1. Reopens the generated archive and asserts exact member list equality.
  2. Runs `ZipFile.testzip()` to check every member's CRC-32.
  3. Compares every archived member byte-for-byte against the staged file on disk
     using bounded streaming chunks.
  4. Writes a `.byte-verification.json` receipt with member sizes and CRC-32s.
"""

from __future__ import annotations

import argparse
from collections.abc import Iterable
import json
from pathlib import Path
import stat
import zipfile


DEFAULT_ZIP_DATE_TIME = (2026, 1, 1, 0, 0, 0)
VERIFY_CHUNK_BYTES = 64 * 1024


def collect_staging_files(
    staging: Path,
    *,
    allowed_paths: set[str] | None = None,
    forbidden_dir_names: Iterable[str] = ("data",),
) -> list[str]:
    """Return sorted POSIX-relative file paths under `staging`, rejecting symlinks/runtime dirs."""
    staging = staging.resolve(strict=True)
    forbidden = set(forbidden_dir_names)
    members: list[str] = []
    for path in sorted(staging.rglob("*")):
        rel = path.relative_to(staging)
        rel_posix = rel.as_posix()
        if path.is_symlink():
            raise ValueError(f"Symlink is not a valid package input: {rel_posix}")
        if any(part in forbidden for part in rel.parts):
            raise ValueError(f"Runtime state directory is not a package input: {rel_posix}")
        if not path.is_file():
            continue
        if allowed_paths is not None and rel_posix not in allowed_paths:
            raise ValueError(f"Staging file is not in the explicit allowlist: {rel_posix}")
        members.append(rel_posix)
    if allowed_paths is not None:
        missing = sorted(allowed_paths - set(members))
        if missing:
            raise ValueError(f"Missing required allowlisted files in staging: {', '.join(missing)}")
    return members


def build_deterministic_zip(
    staging: Path,
    output: Path,
    *,
    executable_paths: Iterable[str] = (),
    executable_suffixes: Iterable[str] = (".sh",),
    allowed_paths: set[str] | None = None,
    forbidden_dir_names: Iterable[str] = ("data",),
    date_time: tuple[int, int, int, int, int, int] = DEFAULT_ZIP_DATE_TIME,
    compresslevel: int = 6,
) -> list[str]:
    """Create a deterministic ZIP from `staging` preserving UNIX permissions."""
    staging = staging.resolve(strict=True)
    output = output.resolve()
    if output.is_relative_to(staging):
        raise ValueError("The output archive must be outside the staging directory")
    output.parent.mkdir(parents=True, exist_ok=True)

    exec_set = set(executable_paths)
    exec_exts = set(executable_suffixes)
    members = collect_staging_files(
        staging,
        allowed_paths=allowed_paths,
        forbidden_dir_names=forbidden_dir_names,
    )

    with zipfile.ZipFile(output, "w", zipfile.ZIP_DEFLATED, compresslevel=compresslevel) as archive:
        for relative in members:
            src = staging / relative
            is_exec = src.suffix in exec_exts or relative in exec_set
            info = zipfile.ZipInfo(relative, date_time=date_time)
            info.create_system = 3
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = (stat.S_IFREG | (0o755 if is_exec else 0o644)) << 16
            archive.writestr(info, src.read_bytes())
    return members


def _stream_equal(zip_stream, disk_path: Path) -> int:
    total = 0
    with disk_path.open("rb") as disk:
        while True:
            a = zip_stream.read(VERIFY_CHUNK_BYTES)
            b = disk.read(VERIFY_CHUNK_BYTES)
            if a != b:
                raise ValueError(f"Byte-for-byte mismatch between staging and archive for {disk_path.name}")
            if not a:
                return total
            total += len(a)


def verify_zip_against_staging(
    archive_path: Path,
    staging: Path,
    *,
    expected_paths: list[str] | None = None,
    allowed_paths: set[str] | None = None,
    forbidden_dir_names: Iterable[str] = ("data",),
    receipt_path: Path | None = None,
) -> dict[str, object]:
    """Reopen `archive_path` and verify exact member list, CRC-32, and byte-for-byte parity."""
    staging = staging.resolve(strict=True)
    archive_path = archive_path.resolve(strict=True)
    if expected_paths is None:
        expected_paths = collect_staging_files(
            staging,
            allowed_paths=allowed_paths,
            forbidden_dir_names=forbidden_dir_names,
        )

    verified_members: list[dict[str, object]] = []
    with zipfile.ZipFile(archive_path, "r") as archive:
        actual_names = archive.namelist()
        if actual_names != expected_paths:
            raise ValueError("Archive member list differs from staging inventory")
        bad = archive.testzip()
        if bad is not None:
            raise ValueError(f"Archive CRC verification failed on member: {bad}")
        for relative in expected_paths:
            info = archive.getinfo(relative)
            disk_path = staging / relative
            with archive.open(info, "r") as member_stream:
                try:
                    size = _stream_equal(member_stream, disk_path)
                except ValueError as exc:
                    raise ValueError(
                        f"Byte-for-byte mismatch between staging and archive for {relative}"
                    ) from exc
            verified_members.append(
                {
                    "path": relative,
                    "bytes": size,
                    "crc32": f"{info.CRC:08x}",
                }
            )

    receipt: dict[str, object] = {
        "artifact": archive_path.name,
        "member_count": len(verified_members),
        "byte_verified": True,
        "members": verified_members,
    }
    if receipt_path is not None:
        receipt_path.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    return receipt


def _load_allowlist(path: Path | None) -> set[str] | None:
    if path is None:
        return None
    raw = path.read_text(encoding="utf-8")
    if path.suffix == ".json":
        parsed = json.loads(raw)
        if not isinstance(parsed, list) or not all(isinstance(x, str) for x in parsed):
            raise ValueError("JSON allowlist must be a list of POSIX relative paths")
        return set(parsed)
    return {line.strip() for line in raw.splitlines() if line.strip() and not line.strip().startswith("#")}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--staging", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--verify-only", action="store_true", help="Skip creating the archive and only verify it")
    parser.add_argument("--byte-verified", action="store_true", help="Verify the archive and write receipt")
    parser.add_argument("--receipt", type=Path, help="Override output .byte-verification.json receipt path")
    parser.add_argument("--allowlist", type=Path, help="Optional newline-delimited or JSON list of exact allowed paths")
    parser.add_argument("--executable", action="append", default=[], help="Relative path to mark 0o755")
    parser.add_argument("--executable-ext", action="append", default=[".sh"], help="Suffix to mark 0o755")
    args = parser.parse_args(argv)

    allowed = _load_allowlist(args.allowlist)
    expected: list[str] | None = None
    if not args.verify_only:
        expected = build_deterministic_zip(
            args.staging,
            args.output,
            executable_paths=args.executable,
            executable_suffixes=args.executable_ext,
            allowed_paths=allowed,
        )
    if args.verify_only or args.byte_verified:
        receipt_path = args.receipt or args.output.with_suffix(".byte-verification.json")
        verify_zip_against_staging(
            args.output,
            args.staging,
            expected_paths=expected,
            allowed_paths=allowed,
            receipt_path=receipt_path,
        )
    print(args.output.resolve())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
