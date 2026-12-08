#!/usr/bin/env python3
"""Repository invariant linter enforcing architectural rules previously kept in prose.

Zero external dependencies (Python 3.9+ stdlib only). Checks:
  1. Crate dependency budgets (`Cargo.toml` per workspace crate).
  2. Exact `slint` / `slint-build` version pinning (`=1.17.1`) and software renderer flags.
  3. `@kindle-ui` four-layer import isolation and animation-free E-ink UI rules.
  4. Python stdlib-only imports for `tools/*.py`.
  5. Starter template build-profile settings (`release` fat LTO vs `release-fast` thin LTO cgu=1).
  6. Required packaging notice files (`LICENSE`, `README.md`, `THIRD_PARTY_NOTICES.md`).
  7. Optional relative markdown link verification (`--check-doc-links`).
"""

from __future__ import annotations

import argparse
import ast
import importlib.util
from pathlib import Path
import re
import subprocess
import sys
import sysconfig

SLINT_PIN = "=1.17.1"

# Allowed `[dependencies]` keys per crate (crate dir name -> (required_allowed, optional_allowed)).
CRATE_DEP_BUDGETS: dict[str, tuple[set[str], set[str]]] = {
    "kindle-diag": (set(), set()),
    "kindle-ime": (set(), set()),
    "kindle-local-import": ({"kindle-hw"}, set()),
    "kindle-text-layout": (set(), set()),
    "kindle-fonts": ({"libc"}, set()),
    "kindle-hot-pages": ({"libc"}, set()),
    "kindle-hw": ({"libc", "log"}, set()),
    "kindle-imaging": (set(), {"image-webp", "png", "zune-core", "zune-jpeg"}),
    "kindle-eink-ui": (
        {"kindle-hw", "kindle-imaging", "kindle-ime", "kindle-text-layout", "libc"},
        {"skrifa"},
    ),
    "kindle-ui-harness": ({"kindle-hw", "slint"}, set()),
    "kindle-ui-check": ({"kindle-ui-harness", "slint"}, set()),
    "kindle-bench": (
        {
            "kindle-fonts",
            "kindle-hot-pages",
            "kindle-hw",
            "kindle-imaging",
            "kindle-local-import",
            "kindle-text-layout",
        },
        {"image-webp", "png", "slint-backend-kindle"},
    ),
}

# `@kindle-ui` layer -> allowed imported layers (relative to `ui/`).
UI_LAYER_IMPORTS: dict[str, set[str]] = {
    "base": {"base"},
    "keyboard": {"base", "keyboard"},
    "shell": {"base", "shell"},
    "reader/common": {"base", "reader/common"},
    "reader/comic": {"base", "reader/common", "reader/comic"},
    "reader/text": {"base", "reader/common", "reader/text"},
}

_SECTION_RE = re.compile(r"^\s*\[([^\[\]]+)\]\s*(?:#.*)?$")
_KV_RE = re.compile(r"^\s*([A-Za-z0-9_.-]+)\s*=\s*(.+?)\s*$")
_SLINT_IMPORT_RE = re.compile(r'\bimport\b[\s\S]*?\bfrom\s*"([^"]+)"\s*;')
_SLINT_ANIMATE_RE = re.compile(r"(?m)^\s*animate\s+[A-Za-z0-9_.-]")
_MD_LINK_RE = re.compile(r"!?\[[^\]]*\]\(([^)\s]+)(?:\s+[^)]*)?\)")


def _strip_toml_comment(line: str) -> str:
    in_quote: str | None = None
    escaped = False
    for idx, ch in enumerate(line):
        if escaped:
            escaped = False
            continue
        if in_quote == '"' and ch == "\\":
            escaped = True
            continue
        if ch in ('"', "'"):
            if in_quote is None:
                in_quote = ch
            elif in_quote == ch:
                in_quote = None
        elif ch == "#" and in_quote is None:
            return line[:idx]
    return line


def _parse_simple_toml(text: str) -> dict[str, dict[str, str]]:
    """Minimal zero-dependency TOML table parser sufficient for Cargo.toml rules."""
    sections: dict[str, dict[str, str]] = {"": {}}
    current = ""
    pending_key: str | None = None
    pending_val: list[str] = []
    bracket_depth = 0

    for raw_line in text.splitlines():
        line = _strip_toml_comment(raw_line).strip()
        if not line:
            continue
        if pending_key is not None:
            pending_val.append(line)
            bracket_depth += line.count("[") + line.count("{") - line.count("]") - line.count("}")
            if bracket_depth <= 0:
                sections[current][pending_key] = " ".join(pending_val)
                pending_key = None
                pending_val = []
                bracket_depth = 0
            continue

        sec = _SECTION_RE.match(line)
        if sec:
            current = sec.group(1).strip()
            sections.setdefault(current, {})
            continue

        kv = _KV_RE.match(line)
        if kv:
            key, val = kv.group(1).strip(), kv.group(2).strip()
            depth = val.count("[") + val.count("{") - val.count("]") - val.count("}")
            if depth > 0:
                pending_key = key
                pending_val = [val]
                bracket_depth = depth
            else:
                sections[current][key] = val
    return sections


def _is_optional_dep(raw_value: str) -> bool:
    return bool(re.search(r"\boptional\s*=\s*true\b", raw_value))


def check_crate_dependency_budgets(root: Path) -> list[str]:
    errors: list[str] = []
    for crate_name, (allowed_req, allowed_opt) in sorted(CRATE_DEP_BUDGETS.items()):
        manifest = root / "crates" / crate_name / "Cargo.toml"
        if not manifest.is_file():
            errors.append(f"missing expected crate manifest: {manifest.relative_to(root)}")
            continue
        sections = _parse_simple_toml(manifest.read_text(encoding="utf-8"))
        deps = sections.get("dependencies", {})
        for dep, val in sorted(deps.items()):
            if _is_optional_dep(val):
                if dep not in allowed_opt:
                    errors.append(
                        f"{manifest.relative_to(root)}: disallowed optional dependency {dep!r} "
                        f"(allowed optional: {sorted(allowed_opt)})"
                    )
            else:
                if dep not in allowed_req:
                    errors.append(
                        f"{manifest.relative_to(root)}: disallowed dependency {dep!r} "
                        f"(allowed required: {sorted(allowed_req)})"
                    )
    return errors


def check_slint_version_pins(root: Path) -> list[str]:
    errors: list[str] = []
    manifests = sorted((root / "crates").glob("*/Cargo.toml"))
    template_manifest = root / "templates/new-kindle-app/Cargo.toml.example"
    if template_manifest.is_file():
        manifests.append(template_manifest)

    for manifest in manifests:
        rel = manifest.relative_to(root)
        sections = _parse_simple_toml(manifest.read_text(encoding="utf-8"))
        for sec_name in ("dependencies", "build-dependencies"):
            deps = sections.get(sec_name, {})
            for pkg in ("slint", "slint-build"):
                if pkg not in deps:
                    continue
                val = deps[pkg]
                if f'"{SLINT_PIN}"' not in val:
                    errors.append(f"{rel}: [{sec_name}] {pkg} must pin {SLINT_PIN!r} (got {val})")
                if pkg == "slint":
                    if not re.search(r"\bdefault-features\s*=\s*false\b", val):
                        errors.append(f"{rel}: [{sec_name}] slint must set default-features = false")
                    if '"renderer-software"' not in val:
                        errors.append(f"{rel}: [{sec_name}] slint must enable renderer-software")
    return errors


def _ui_layer(rel_path: Path) -> str | None:
    parts = rel_path.parts
    if len(parts) < 2:
        return None
    if parts[0] == "reader" and len(parts) >= 3:
        return f"reader/{parts[1]}"
    return parts[0]


def _strip_slint_comments(text: str) -> str:
    text = re.sub(r"/\*[\s\S]*?\*/", "", text)
    text = re.sub(r"//[^\n]*", "", text)
    return text


def check_ui_layer_isolation_and_eink_rules(root: Path) -> list[str]:
    errors: list[str] = []
    ui_root = root / "ui"
    if not ui_root.is_dir():
        return ["missing ui/ directory"]

    for slint_file in sorted(ui_root.rglob("*.slint")):
        rel = slint_file.relative_to(ui_root)
        layer = _ui_layer(rel)
        text = _strip_slint_comments(slint_file.read_text(encoding="utf-8"))

        if _SLINT_ANIMATE_RE.search(text):
            errors.append(
                f"ui/{rel}: forbidden `animate` declaration in animation-free E-ink UI kit"
            )

        if layer is None or layer not in UI_LAYER_IMPORTS:
            continue
        allowed_layers = UI_LAYER_IMPORTS[layer]
        for match in _SLINT_IMPORT_RE.finditer(text):
            target = match.group(1)
            if target.startswith("std-widgets"):
                errors.append(f"ui/{rel}: shared @kindle-ui must not import {target!r}")
                continue
            if target.startswith("@"):
                errors.append(f"ui/{rel}: internal @kindle-ui files must use relative imports, not {target!r}")
                continue
            resolved = (slint_file.parent / target).resolve()
            try:
                target_rel = resolved.relative_to(ui_root.resolve())
            except ValueError:
                errors.append(f"ui/{rel}: import escapes ui/: {target!r}")
                continue
            if not resolved.is_file():
                errors.append(f"ui/{rel}: broken import target {target!r}")
                continue
            target_layer = _ui_layer(target_rel)
            if target_layer not in allowed_layers:
                errors.append(
                    f"ui/{rel} (layer {layer!r}): forbidden cross-layer import of "
                    f"ui/{target_rel} (layer {target_layer!r}; allowed: {sorted(allowed_layers)})"
                )
    return errors


def _is_stdlib_module(name: str) -> bool:
    if name in sys.builtin_module_names:
        return True
    if hasattr(sys, "stdlib_module_names") and name in sys.stdlib_module_names:
        return True
    spec = importlib.util.find_spec(name)
    if spec is None:
        return False
    origin = spec.origin
    if origin in (None, "built-in", "frozen"):
        return True
    stdlib_dirs = {
        Path(p).resolve()
        for p in (sysconfig.get_path("stdlib"), sysconfig.get_path("platstdlib"))
        if p
    }
    origin_path = Path(origin).resolve()
    if any("site-packages" in part or "dist-packages" in part for part in origin_path.parts):
        return False
    return any(
        origin_path == stdlib_dir or stdlib_dir in origin_path.parents
        for stdlib_dir in stdlib_dirs
    )


# Offline asset generators with explicit allowlisted external packages; all other
# `tools/*.py` runtime/CI/packaging scripts must remain Python 3 stdlib-only.
TOOL_ALLOWED_EXTERNAL_IMPORTS: dict[str, set[str]] = {
    "prepare_startup_splash.py": {"PIL"},
    "prepare_startup_subsets.py": {"fontTools"},
}


def check_tools_stdlib_only(root: Path) -> list[str]:
    errors: list[str] = []
    tools_dir = root / "tools"
    if not tools_dir.is_dir():
        return ["missing tools/ directory"]
    sibling_modules = {p.stem for p in tools_dir.glob("*.py")}

    for py_file in sorted(tools_dir.glob("*.py")):
        allowed_ext = TOOL_ALLOWED_EXTERNAL_IMPORTS.get(py_file.name, set())
        tree = ast.parse(py_file.read_text(encoding="utf-8"), filename=str(py_file))
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                for alias in node.names:
                    top = alias.name.split(".", 1)[0]
                    if (
                        top not in sibling_modules
                        and top not in allowed_ext
                        and not _is_stdlib_module(top)
                    ):
                        errors.append(
                            f"{py_file.relative_to(root)}: non-stdlib import {top!r}"
                        )
            elif isinstance(node, ast.ImportFrom):
                if node.level > 0 or not node.module:
                    continue
                top = node.module.split(".", 1)[0]
                if (
                    top not in sibling_modules
                    and top not in allowed_ext
                    and not _is_stdlib_module(top)
                ):
                    errors.append(
                        f"{py_file.relative_to(root)}: non-stdlib import {top!r}"
                    )
    return errors


def check_template_build_profiles(root: Path) -> list[str]:
    errors: list[str] = []
    template = root / "templates/new-kindle-app/Cargo.toml.example"
    if not template.is_file():
        return [f"missing template Cargo manifest: {template.relative_to(root)}"]
    sections = _parse_simple_toml(template.read_text(encoding="utf-8"))
    rel = sections.get("profile.release", {})
    if rel.get("lto") != '"fat"':
        errors.append('templates/new-kindle-app/Cargo.toml.example: [profile.release] must set lto = "fat"')
    if rel.get("codegen-units") != "1":
        errors.append("templates/new-kindle-app/Cargo.toml.example: [profile.release] must set codegen-units = 1")

    fast = sections.get("profile.release-fast", {})
    if fast.get("inherits") != '"release"':
        errors.append('templates/new-kindle-app/Cargo.toml.example: [profile.release-fast] must set inherits = "release"')
    if fast.get("lto") != '"thin"':
        errors.append('templates/new-kindle-app/Cargo.toml.example: [profile.release-fast] must set lto = "thin"')
    if fast.get("codegen-units") != "1":
        errors.append("templates/new-kindle-app/Cargo.toml.example: [profile.release-fast] must set codegen-units = 1")
    return errors


def check_required_notices(root: Path) -> list[str]:
    errors: list[str] = []
    for name in ("LICENSE", "README.md", "THIRD_PARTY_NOTICES.md"):
        path = root / name
        if path.is_symlink() or not path.is_file():
            errors.append(f"required notice file missing or symlink: {name}")
    return errors


def check_project_markdown_links(root: Path) -> list[str]:
    errors: list[str] = []
    for md in sorted(root.rglob("*.md")):
        rel = md.relative_to(root)
        if any(part in {".git", "target", "vendor", "node_modules"} for part in rel.parts):
            continue
        text = md.read_text(encoding="utf-8")
        for match in _MD_LINK_RE.finditer(text):
            raw_target = match.group(1)
            if raw_target.startswith(("http://", "https://", "mailto:", "#")):
                continue
            target_path = raw_target.split("#", 1)[0]
            if not target_path:
                continue
            resolved = (md.parent / target_path).resolve()
            if not resolved.exists():
                errors.append(f"{rel}: broken relative markdown link {raw_target!r}")
    return errors


_POSIX_BASHISM_RE = re.compile(
    r"(?m)^\s*local\s+|\[\[|\bfunction\s+[A-Za-z_][A-Za-z0-9_]*|\[[^\]]*\s==\s[^\]]*\]"
)


def check_posix_shell_scripts(root: Path) -> list[str]:
    """Enforce POSIX sh (BusyBox ash) syntax and absence of bashisms in `sh/*.sh`."""
    errors: list[str] = []
    sh_dir = root / "sh"
    if not sh_dir.is_dir():
        return []
    for sh_file in sorted(sh_dir.glob("*.sh")):
        rel = sh_file.relative_to(root)
        syn = subprocess.run(
            ["sh", "-n", str(sh_file)],
            text=True,
            capture_output=True,
        )
        if syn.returncode != 0:
            errors.append(f"{rel}: sh -n failed: {syn.stderr.strip()}")
        code_lines = [
            ln for ln in sh_file.read_text(encoding="utf-8").splitlines()
            if not ln.lstrip().startswith("#")
        ]
        if _POSIX_BASHISM_RE.search("\n".join(code_lines)):
            errors.append(f"{rel}: bashism detected in POSIX sh library")
    return errors


def run_all_checks(root: Path, *, check_doc_links: bool = True) -> list[str]:
    errors: list[str] = []
    errors.extend(check_crate_dependency_budgets(root))
    errors.extend(check_slint_version_pins(root))
    errors.extend(check_ui_layer_isolation_and_eink_rules(root))
    errors.extend(check_tools_stdlib_only(root))
    errors.extend(check_template_build_profiles(root))
    errors.extend(check_required_notices(root))
    errors.extend(check_posix_shell_scripts(root))
    if check_doc_links:
        errors.extend(check_project_markdown_links(root))
    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parent.parent,
        help="Repository root directory",
    )
    parser.add_argument(
        "--skip-doc-links",
        action="store_true",
        help="Skip verifying relative markdown links in project-owned docs",
    )
    args = parser.parse_args(argv)
    errors = run_all_checks(args.root.resolve(), check_doc_links=not args.skip_doc_links)
    if errors:
        for err in errors:
            print(f"repo_lint: {err}", file=sys.stderr)
        return 1
    print("repo_lint: OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
