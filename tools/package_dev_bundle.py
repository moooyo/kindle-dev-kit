#!/usr/bin/env python3
"""Unified deterministic Kindle development bundle packager.

Combines `arm_elf_check` (hard-float + static/dynamic ELF policies) with
`byte_verified_zip` (deterministic ZIP creation, symlink/`data/` rejection,
optional `--byte-verified` receipt) and emits a SHA-256 JSON manifest.
"""

from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import sys

_TOOLS_DIR = Path(__file__).resolve().parent
if str(_TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(_TOOLS_DIR))

import arm_elf_check  # noqa: E402
import byte_verified_zip  # noqa: E402


def _sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(65536)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def package_bundle(
    staging: Path,
    output_zip: Path,
    *,
    static_arm_bins: list[str] | None = None,
    dynamic_arm_bins: list[str] | None = None,
    any_arm_bins: list[str] | None = None,
    executable_paths: set[str] | None = None,
    allowed_paths: set[str] | None = None,
    date_time: tuple[int, int, int, int, int, int] = byte_verified_zip.DEFAULT_ZIP_DATE_TIME,
    byte_verified: bool = True,
    manifest_path: Path | None = None,
    app_name: str | None = None,
) -> dict[str, object]:
    """Validate staged binaries, build a deterministic ZIP, and emit a manifest."""
    root = staging.resolve(strict=True)
    for rel in static_arm_bins or []:
        arm_elf_check.assert_arm32_le_elf(
            root / rel, label=rel, require_hard_float=True, require_static=True
        )
    for rel in dynamic_arm_bins or []:
        arm_elf_check.assert_arm32_le_elf(
            root / rel, label=rel, require_hard_float=True, require_dynamic=True
        )
    for rel in any_arm_bins or []:
        arm_elf_check.assert_arm32_le_elf(
            root / rel, label=rel, require_hard_float=True
        )

    execs = set(executable_paths or set())
    for rel in (static_arm_bins or []) + (dynamic_arm_bins or []) + (any_arm_bins or []):
        execs.add(rel)

    members = byte_verified_zip.build_deterministic_zip(
        root,
        output_zip,
        executable_paths=execs,
        allowed_paths=allowed_paths,
        date_time=date_time,
    )

    receipt_path: Path | None = None
    if byte_verified:
        receipt_path = output_zip.with_suffix(".byte-verification.json")
        byte_verified_zip.verify_zip_against_staging(
            output_zip,
            root,
            expected_paths=members,
            allowed_paths=allowed_paths,
            receipt_path=receipt_path,
        )

    file_records = [
        {
            "path": rel,
            "bytes": (root / rel).stat().st_size,
            "sha256": _sha256_file(root / rel),
        }
        for rel in members
    ]
    manifest: dict[str, object] = {
        "app": app_name or output_zip.stem,
        "archive": output_zip.name,
        "archive_bytes": output_zip.stat().st_size,
        "archive_sha256": _sha256_file(output_zip),
        "byte_verified": byte_verified,
        "receipt": receipt_path.name if receipt_path else None,
        "files": file_records,
    }
    if manifest_path is not None:
        manifest_path.parent.mkdir(parents=True, exist_ok=True)
        manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    return manifest


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--staging", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--app", type=str, default=None)
    parser.add_argument("--manifest", type=Path, default=None)
    parser.add_argument("--static-arm", action="append", default=[])
    parser.add_argument("--dynamic-arm", action="append", default=[])
    parser.add_argument("--arm-elf", action="append", default=[])
    parser.add_argument("--executable", action="append", default=[])
    parser.add_argument("--allow-path", action="append", default=[])
    parser.add_argument("--no-byte-verified", action="store_true")
    args = parser.parse_args(argv)
    try:
        manifest = package_bundle(
            args.staging,
            args.output,
            static_arm_bins=args.static_arm,
            dynamic_arm_bins=args.dynamic_arm,
            any_arm_bins=args.arm_elf,
            executable_paths=set(args.executable),
            allowed_paths=set(args.allow_path) if args.allow_path else None,
            byte_verified=not args.no_byte_verified,
            manifest_path=args.manifest,
            app_name=args.app,
        )
    except Exception as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    print(
        f"Packaged {manifest['archive']} ({len(manifest['files'])} files, "
        f"byte_verified={manifest['byte_verified']})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
