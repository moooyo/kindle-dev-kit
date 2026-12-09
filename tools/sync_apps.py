#!/usr/bin/env python3
"""Cross-repo submodule auditor & synchronization helper for sibling Kindle apps.

Zero external dependencies (Python 3.9+ stdlib only).

Checks that sibling app repositories (`weread`, `legado-kindle`, `bilicomics`,
`aidokuForKindle`) pin the expected `kindle-dev-kit` commit and pass
`repo_lint.py --check-app`. Optionally updates submodule pointers in place.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from pathlib import Path
import subprocess
import sys

DEFAULT_APPS: tuple[str, ...] = (
    "weread",
    "legado-kindle",
    "bilicomics",
    "aidokuForKindle",
)


@dataclass(frozen=True)
class AppAuditRow:
    name: str
    path: Path
    submodule_sha: str | None
    aligned: bool
    lint_errors: tuple[str, ...]


def _git_output(repo: Path, *args: str) -> str:
    res = subprocess.run(
        ["git", "-C", str(repo), *args],
        check=True,
        capture_output=True,
        text=True,
    )
    return res.stdout.strip()


def read_submodule_sha(app_root: Path, submodule_rel: str = "third_party/kindle-dev-kit") -> str | None:
    sub = app_root / submodule_rel
    if not sub.exists():
        return None
    try:
        return _git_output(sub, "rev-parse", "HEAD")
    except subprocess.CalledProcessError:
        return None


def sync_submodule(app_root: Path, target_sha: str, submodule_rel: str = "third_party/kindle-dev-kit") -> None:
    sub = app_root / submodule_rel
    subprocess.run(["git", "-C", str(sub), "fetch", "origin"], check=True)
    subprocess.run(["git", "-C", str(sub), "checkout", target_sha], check=True)


def audit_apps(
    kdk_root: Path,
    workspace_root: Path,
    apps: tuple[str, ...] = DEFAULT_APPS,
    *,
    target_sha: str | None = None,
    do_sync: bool = False,
) -> list[AppAuditRow]:
    sys.path.insert(0, str(kdk_root / "tools"))
    import repo_lint  # type: ignore[import-not-found]

    expected = target_sha or _git_output(kdk_root, "rev-parse", "HEAD")
    rows: list[AppAuditRow] = []
    for name in apps:
        app_path = workspace_root / name
        if not app_path.is_dir():
            rows.append(
                AppAuditRow(
                    name=name,
                    path=app_path,
                    submodule_sha=None,
                    aligned=False,
                    lint_errors=(f"repository directory missing: {app_path}",),
                )
            )
            continue
        if do_sync:
            sync_submodule(app_path, expected)
        sha = read_submodule_sha(app_path)
        aligned = sha == expected
        errs = tuple(repo_lint.check_app(app_path))
        rows.append(
            AppAuditRow(
                name=name,
                path=app_path,
                submodule_sha=sha,
                aligned=aligned,
                lint_errors=errs,
            )
        )
    return rows


def main(argv: list[str] | None = None) -> int:
    kdk_root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--workspace",
        type=Path,
        default=kdk_root.parent,
        help="Parent directory containing sibling app repositories",
    )
    parser.add_argument("--apps", nargs="*", default=list(DEFAULT_APPS))
    parser.add_argument("--target-sha", default=None, help="Expected kindle-dev-kit SHA (default: HEAD)")
    parser.add_argument("--sync", action="store_true", help="Checkout target SHA inside each app submodule")
    args = parser.parse_args(argv)

    rows = audit_apps(
        kdk_root,
        args.workspace.resolve(),
        tuple(args.apps),
        target_sha=args.target_sha,
        do_sync=args.sync,
    )
    failed = False
    for row in rows:
        short = row.submodule_sha[:10] if row.submodule_sha else "MISSING"
        status = "OK" if (row.aligned and not row.lint_errors) else "DRIFT/ERR"
        print(f"[{status}] {row.name}: submodule={short} aligned={row.aligned} lint_errors={len(row.lint_errors)}")
        for err in row.lint_errors:
            print(f"    - {err}")
        if not row.aligned or row.lint_errors:
            failed = True
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
