#!/usr/bin/env python3
"""Deterministic KPM `.kpkg` packager for prebuilt Kindle ARMv7hf applications.

Packages prebuilt production binaries, launcher scripts, and license/notice
files into a reproducible gzipped GNU tar `.kpkg` archive alongside a
`.manifest.json` report. Enforces:
- Cargo release profile (rejects `release-fast` / `kindle-fast` artifacts),
- ARM32 little-endian ELF validation via `arm_elf_check`,
- Portable `#!/bin/sh` + LF-only shell scripts,
- Strict payload path allowlist (no absolute paths, symlinks, `..`, or `data/`),
- Deterministic `mtime=0` GNU tar + gzip header.
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import sys
import tarfile
import tomllib

TOOLS_DIR = Path(__file__).resolve().parent
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))
import arm_elf_check  # noqa: E402


def sha256(content: bytes) -> str:
    return hashlib.sha256(content).hexdigest()


def read_file(path: Path) -> bytes:
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"A package input must be a regular file: {path}")
    return path.read_bytes()


def shell_file(path: Path) -> bytes:
    content = read_file(path).replace(b"\r\n", b"\n")
    if not content.startswith(b"#!/bin/sh\n") or b"\r" in content:
        raise ValueError(f"A shell input must have a portable shebang and LF lines: {path}")
    return content


def parse_version(root: Path, explicit: str | None = None) -> list[int]:
    value = explicit or os.environ.get("CARGO_PKG_VERSION")
    if value is None:
        value = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8-sig"))["package"]["version"]
    if not isinstance(value, str) or re.fullmatch(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)", value) is None:
        raise ValueError("KPM requires an explicit three-part numeric version (major.minor.patch)")
    return [int(part) for part in value.split(".")]


def assert_release_binary_path(application: Path) -> None:
    if os.environ.get("KINDLE_CARGO_PROFILE", "release") != "release":
        raise ValueError("KPM packaging requires Cargo profile 'release', not 'release-fast'")
    app_resolved = application.resolve(strict=True)
    if any(part in ("release-fast", "kindle-fast") for part in app_resolved.parts):
        raise ValueError(f"Refusing to package non-release binary into KPM: {app_resolved}")
    for parent in app_resolved.parents[:4]:
        marker = parent / ".kindle-build-profile"
        if marker.exists():
            marked = marker.read_text(encoding="utf-8", errors="replace").strip()
            if marked != "release":
                raise ValueError(f"Refusing to package binary from non-release profile '{marked}'")


def checked_relative(
    name: str,
    allowed_prefixes: tuple[str, ...],
    allowed_exact: tuple[str, ...] = (),
) -> None:
    path = PurePosixPath(name)
    if (
        path.is_absolute()
        or not name
        or "\\" in name
        or any(part in ("", ".", "..", "data") for part in name.split("/"))
        or re.fullmatch(r"[A-Za-z0-9_./-]+", name) is None
        or not (any(name.startswith(prefix) for prefix in allowed_prefixes) or name in allowed_exact)
    ):
        raise ValueError(f"A payload path is outside the production allowlist: {name}")


def write_archive(output: Path, members: dict[str, tuple[bytes, int]]) -> None:
    directories: set[str] = set()
    for name in members:
        directories.update(str(parent) for parent in PurePosixPath(name).parents if str(parent) != ".")
    with output.open("xb") as destination:
        with gzip.GzipFile(filename="", mode="wb", fileobj=destination, mtime=0) as compressed:
            with tarfile.open(fileobj=compressed, mode="w", format=tarfile.GNU_FORMAT) as archive:
                for name in sorted(directories):
                    entry = tarfile.TarInfo(name + "/")
                    entry.type = tarfile.DIRTYPE
                    entry.mode = 0o755
                    entry.mtime = 0
                    archive.addfile(entry)
                for name, (content, mode) in sorted(members.items()):
                    entry = tarfile.TarInfo(name)
                    entry.mode = mode
                    entry.size = len(content)
                    entry.mtime = 0
                    archive.addfile(entry, io.BytesIO(content))


def build_kpm_package(
    *,
    output: Path,
    manifest: dict[str, object],
    inputs: dict[str, Path],
    hooks_dir: Path,
    allowed_prefixes: tuple[str, ...],
    allowed_exact: tuple[str, ...] = (),
    executable_paths: set[str] | None = None,
    elf_checks: dict[str, bool] | None = None,
    application_payload_path: str | None = None,
) -> dict[str, object]:
    """Build a `.kpkg` archive and adjacent `.manifest.json` report."""
    output = output.resolve()
    report_path = output.with_name(output.name + ".manifest.json")
    if output.exists() or report_path.exists():
        raise ValueError("Use a fresh output path to preserve earlier package evidence")

    executables = set(executable_paths or ())
    payload: dict[str, tuple[bytes, int]] = {}
    payload_hashes: dict[str, str] = {}
    records: list[dict[str, object]] = []

    for name, path in sorted(inputs.items()):
        checked_relative(name, allowed_prefixes, allowed_exact)
        is_exec = name.endswith(".sh") or name in executables
        content = shell_file(path) if name.endswith(".sh") else read_file(path)
        mode = 0o755 if is_exec else 0o644
        digest = sha256(content)
        payload[name] = (content, mode)
        payload_hashes[name] = digest
        records.append({"path": name, "bytes": len(content), "mode": f"{mode:o}", "sha256": digest})

    for elf_path, require_hf in (elf_checks or {}).items():
        if elf_path not in payload:
            raise ValueError(f"Missing required ELF payload entry: {elf_path}")
        arm_elf_check.assert_arm32_le_elf_bytes(
            payload[elf_path][0], elf_path, require_hard_float=require_hf
        )

    payload_manifest = "".join(
        f"{item['sha256']}|{item['bytes']}|{item['mode']}|{item['path']}\n" for item in records
    ).encode("ascii")
    payload_manifest_sha256 = sha256(payload_manifest)

    members: dict[str, tuple[bytes, int]] = {f"payload/{name}": value for name, value in payload.items()}
    member_hashes: dict[str, str] = {f"payload/{name}": digest for name, digest in payload_hashes.items()}
    manifest_bytes = (json.dumps(manifest, indent=2) + "\n").encode("utf-8")
    members["manifest.json"] = (manifest_bytes, 0o644)
    member_hashes["manifest.json"] = sha256(manifest_bytes)
    members["payload.tsv"] = (payload_manifest, 0o644)
    member_hashes["payload.tsv"] = payload_manifest_sha256

    for hook in ("install.sh", "launch.sh", "uninstall.sh"):
        hook_bytes = shell_file(hooks_dir / hook)
        members[hook] = (hook_bytes, 0o755)
        member_hashes[hook] = sha256(hook_bytes)

    output.parent.mkdir(parents=True, exist_ok=True)
    write_archive(output, members)
    with output.open("rb") as handle:
        archive_sha256 = hashlib.file_digest(handle, "sha256").hexdigest()

    report: dict[str, object] = {
        "artifact": output.name,
        "sha256": archive_sha256,
        "payload_manifest_sha256": payload_manifest_sha256,
        "manifest": manifest,
        "payload": records,
        "files": [
            {"path": name, "bytes": len(content), "mode": f"{mode:o}", "sha256": member_hashes[name]}
            for name, (content, mode) in sorted(members.items())
        ],
        "evidence": "Static KPM packaging of prebuilt inputs; device acceptance is recorded separately.",
    }
    if application_payload_path is not None:
        report["application_sha256"] = payload_hashes[application_payload_path]

    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return report


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, required=True, help="JSON KPM package spec")
    parser.add_argument("--application", type=Path, required=True, help="Prebuilt release ARMv7 ELF binary")
    parser.add_argument("--output", type=Path, required=True, help="Output .kpkg path")
    parser.add_argument("--source-root", type=Path, required=True, help="Application repository root")
    parser.add_argument("--version", help="Override CARGO_PKG_VERSION or Cargo.toml version")
    parser.add_argument("--allow-non-linux", action="store_true", help="Allow running outside Linux (testing only)")
    args = parser.parse_args(argv)

    if not args.allow_non_linux and (os.name == "nt" or platform.system() != "Linux"):
        parser.error("Run KPM packaging on the designated Linux worker through ssh test-env")

    root = args.source_root.resolve(strict=True)
    spec = json.loads(args.config.read_text(encoding="utf-8"))
    assert_release_binary_path(args.application)
    version = parse_version(root, args.version)

    app_payload_path = str(spec["application_payload_path"])
    inputs: dict[str, Path] = {app_payload_path: args.application}
    for rel_dest, rel_src in spec.get("inputs", {}).items():
        inputs[str(rel_dest)] = root / str(rel_src)

    manifest = {
        "manifest_version": 2,
        "id": spec["id"],
        "name": spec["name"],
        "author": spec["author"],
        "description": spec["description"],
        "version": version,
        "dependencies": list(spec.get("dependencies", [])),
        "supported_platforms": list(spec.get("supported_platforms", ["kindlehf"])),
    }

    elf_checks = {app_payload_path: bool(spec.get("require_hard_float", False))}
    for extra_elf in spec.get("extra_elf_checks", []):
        elf_checks[str(extra_elf)] = True

    executables = {app_payload_path, *(str(p) for p in spec.get("executables", []))}
    build_kpm_package(
        output=args.output,
        manifest=manifest,
        inputs=inputs,
        hooks_dir=root / str(spec.get("hooks_dir", "packaging/kpm")),
        allowed_prefixes=tuple(spec["allowed_prefixes"]),
        allowed_exact=tuple(spec.get("allowed_exact", [])),
        executable_paths=executables,
        elf_checks=elf_checks,
        application_payload_path=app_payload_path,
    )
    print(args.output.resolve())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
