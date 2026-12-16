#!/usr/bin/env python3
"""Repository invariant linter enforcing architectural rules previously kept in prose.

Zero external dependencies (Python 3.9+ stdlib only). Checks:
  1. Crate dependency budgets (`Cargo.toml` per workspace crate).
  2. Zero-Slint invariant across all workspace crates and the starter template.
  3. Python stdlib-only imports for `tools/*.py`.
  4. Starter template build-profile settings (`release` fat LTO vs `release-fast` thin LTO cgu=1).
  5. Required packaging notice files (`LICENSE`, `README.md`, `THIRD_PARTY_NOTICES.md`).
  6. POSIX sh compatibility (no bashisms) in `sh/*.sh`.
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

FORBIDDEN_SLINT_DEPS: tuple[str, ...] = (
    "slint",
    "slint-build",
    "slint-backend-kindle",
)
FORBIDDEN_LEGACY_APP_DEPS: tuple[str, ...] = (
    "owned_ttf_parser",
)
REQUIRED_HOT_OPT3_CRATES: tuple[str, ...] = (
    "kindle-eink-ui",
    "kindle-hw",
    "kindle-imaging",
    "kindle-reader-kit",
    "kindle-text-layout",
    "bili-crypto",
    "wasmi",
)

# Allowed `[dependencies]` keys per crate (crate dir name -> (required_allowed, optional_allowed)).
CRATE_DEP_BUDGETS: dict[str, tuple[set[str], set[str]]] = {
    "kindle-diag": (set(), {"log"}),
    "kindle-ime": (set(), set()),
    "kindle-local-import": ({"kindle-hw"}, set()),
    "kindle-text-layout": (set(), set()),
    "kindle-fonts": ({"libc"}, set()),
    "kindle-hot-pages": ({"libc"}, set()),
    "kindle-storage": ({"libc"}, set()),
    "kindle-epdc": ({"kindle-storage", "libc"}, set()),
    "kindle-ipc": ({"kindle-epdc", "kindle-storage", "libc"}, set()),
    "kindle-os": ({"kindle-ipc", "kindle-storage", "libc", "log"}, set()),
    "kindle-hw": (
        {"kindle-epdc", "kindle-ipc", "kindle-os", "kindle-storage"},
        set(),
    ),
    "kindle-imaging": (set(), {"image-webp", "png", "zune-core", "zune-jpeg"}),
    "kindle-eink-ui": (
        {"kindle-fonts", "kindle-hw", "kindle-imaging", "kindle-ime", "kindle-text-layout", "libc"},
        {"skrifa"},
    ),
    "kindle-app-shell": (
        {"kindle-eink-ui", "kindle-hw"},
        set(),
    ),
    "kindle-book-kit": (
        {"kindle-eink-ui", "kindle-hw", "kindle-text-layout"},
        set(),
    ),
    "kindle-comic-kit": (
        {"kindle-eink-ui", "kindle-hw", "kindle-imaging"},
        set(),
    ),
    "kindle-reader-kit": (
        {
            "kindle-book-kit",
            "kindle-comic-kit",
            "kindle-eink-ui",
            "kindle-hw",
            "kindle-imaging",
            "kindle-text-layout",
        },
        set(),
    ),
    "kindle-bench": (
        {
            "kindle-fonts",
            "kindle-hot-pages",
            "kindle-hw",
            "kindle-imaging",
            "kindle-local-import",
            "kindle-text-layout",
        },
        {"image-webp", "png"},
    ),
}

MAX_APP_LAUNCH_SH_LINES = 300
MAX_STAGED_APP_FONT_BYTES = 2 * 1024 * 1024
_APP_SKIP_DIRS: frozenset[str] = frozenset(
    {".git", "target", "third_party", "upstream", "vendor", "node_modules"}
)
_APP_STAGING_FONT_DIRS: frozenset[str] = frozenset({"packaging", "dist", "release"})
_FONT_EXTS: frozenset[str] = frozenset({".otf", ".ttf", ".ttc"})
_CLAP_REF_RE = re.compile(r"\bclap::|\buse\s+clap\b")
_HOT_PAGES_REF_RE = re.compile(r"\b(?:kindle_hot_pages|record_hot_pages)\b")
_LOCAL_FONT_FP_RE = re.compile(r"\bfn\s+compute_font_fingerprint\b")
_LOCAL_KTHM_RE = re.compile(
    r'b"KTHM"|\bconst\s+KTHM_MAGIC\b|\bfn\s+(?:encode_kthm|decode_kthm)\b|\bstruct\s+CoverThumbStore\b'
)
_FRONTLIGHT_NAME_BUG_RE = re.compile(r"LightCapabilities::from_profile\([^)]*\.name\(\)")
_LOCAL_INK_RASTER_RE = re.compile(r"\bfn\s+(?:rasterize_saved_strokes|rasterize_persisted_stroke)\b")
_RAW_APP_SHELL_CALL_RE = re.compile(
    r"(?<![A-Za-z0-9_:.])(?:kindle_eink_ui::(?:widgets::)?)?(bottom_nav|sleep_screen|popover_menu|toast)\s*\("
)
_LOCAL_CLAMP_CHIP_RE = re.compile(r"\bfn\s+clamp_chip_label\b")
_DUPLICATED_COMIC_ENGINE_RE = re.compile(
    r"\bfn\s+(try_render_double_spread|render_vertical_strip_window|render_vertical_slice)\b"
)
_DUPLICATED_TEXT_ENGINE_RE = re.compile(r"\bstruct\s+ArcMeasurer\b")
_SHARED_FONT_STAGE_RE = re.compile(r"\b(?:NotoSansSC|NotoSerifSC)\b")
_FONT_STAGE_VERB_RE = re.compile(r"\b(?:gunzip|gzip\s+-d|zcat|cp|install|unzip)\b")

_SECTION_RE = re.compile(r"^\s*\[([^\[\]]+)\]\s*(?:#.*)?$")
_KV_RE = re.compile(r"^\s*([A-Za-z0-9_.-]+)\s*=\s*(.+?)\s*$")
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


def check_no_slint_dependencies(root: Path) -> list[str]:
    """Enforce that no workspace crate or starter template depends on Slint."""
    errors: list[str] = []
    manifests = sorted((root / "crates").glob("*/Cargo.toml"))
    template_manifest = root / "templates/new-kindle-app/Cargo.toml.example"
    if template_manifest.is_file():
        manifests.append(template_manifest)

    for manifest in manifests:
        rel = manifest.relative_to(root)
        sections = _parse_simple_toml(manifest.read_text(encoding="utf-8"))
        for sec_name, deps in sorted(sections.items()):
            if sec_name in ("dependencies", "build-dependencies", "dev-dependencies") or sec_name.endswith(
                (".dependencies", ".build-dependencies", ".dev-dependencies")
            ):
                for pkg in FORBIDDEN_SLINT_DEPS:
                    if pkg in deps:
                        errors.append(
                            f"{rel}: [{sec_name}] forbidden Slint dependency {pkg!r}"
                        )
    return errors


def _is_stdlib_module(name: str) -> bool:
    if name in sys.builtin_module_names or name == "tomllib":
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


def _strip_rust_comments(text: str) -> str:
    """Strip `//` and `/* ... */` comments while preserving string literals."""
    out: list[str] = []
    i = 0
    n = len(text)
    in_string = False
    block_depth = 0
    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""
        if block_depth > 0:
            if ch == "/" and nxt == "*":
                block_depth += 1
                i += 2
            elif ch == "*" and nxt == "/":
                block_depth -= 1
                i += 2
            else:
                if ch == "\n":
                    out.append("\n")
                i += 1
            continue
        if in_string:
            out.append(ch)
            if ch == "\\" and i + 1 < n:
                out.append(nxt)
                i += 2
                continue
            if ch == '"':
                in_string = False
            i += 1
            continue
        if ch == "/" and nxt == "/":
            while i < n and text[i] != "\n":
                i += 1
            continue
        if ch == "/" and nxt == "*":
            block_depth = 1
            i += 2
            continue
        if ch == '"':
            in_string = True
        out.append(ch)
        i += 1
    return "".join(out)


def _iter_app_rust_sources(app_root: Path) -> list[Path]:
    files: list[Path] = []
    src_dir = app_root / "src"
    if src_dir.is_dir():
        files.extend(sorted(src_dir.rglob("*.rs")))
    crates_dir = app_root / "crates"
    if crates_dir.is_dir():
        for crate_src in sorted(crates_dir.glob("*/src")):
            if crate_src.is_dir():
                files.extend(sorted(crate_src.rglob("*.rs")))
    return files


def _iter_app_manifests(app_root: Path) -> list[Path]:
    manifests: list[Path] = []
    root_manifest = app_root / "Cargo.toml"
    if root_manifest.is_file():
        manifests.append(root_manifest)
    crates_dir = app_root / "crates"
    if crates_dir.is_dir():
        manifests.extend(sorted(crates_dir.glob("*/Cargo.toml")))
    return manifests


def _is_dep_section(sec_name: str) -> bool:
    return sec_name in ("dependencies", "build-dependencies", "dev-dependencies") or sec_name.endswith(
        (".dependencies", ".build-dependencies", ".dev-dependencies")
    )


def _is_runtime_dep_section(sec_name: str) -> bool:
    return sec_name == "dependencies" or sec_name.endswith(".dependencies")


def check_app(app_root: Path) -> list[str]:
    """Audit a Kindle application repository against Stage 5 architectural invariants.

    Checks:
      1. Zero Slint dependencies in `Cargo.toml` (and workspace member manifests).
      2. No unused `clap` in `[dependencies]` (fails when declared but never
         referenced in `src/`).
      3. Lean `launch.sh` (`<= 300` lines).
      4. `hot-pages` recording wired (`kindle_hot_pages` / `record_hot_pages` in `src/`).
      5. No copy-pasted `compute_font_fingerprint` or `KTHM` thumbnail codec in `src/`.
      6. No raw >2 MiB font files directly staged into per-app release ZIPs in
         `scripts/build-kindle.sh` (or `packaging/`/`dist/`/`release/`).
    """
    errors: list[str] = []
    root = app_root.resolve()
    if not root.is_dir():
        return [f"app directory does not exist: {app_root}"]

    manifests = _iter_app_manifests(root)
    if not manifests:
        errors.append(f"{root.name}: missing Cargo.toml")

    rust_files = _iter_app_rust_sources(root)
    stripped_sources: list[tuple[Path, str]] = [
        (rs, _strip_rust_comments(rs.read_text(encoding="utf-8"))) for rs in rust_files
    ]
    combined_rust = "\n".join(src for _, src in stripped_sources)

    # 1. Zero Slint / forbidden legacy dependencies + 2. No unused clap in [dependencies].
    clap_declared_in: list[Path] = []
    uses_app_shell = False
    uses_reader_kit = False
    for manifest in manifests:
        rel = manifest.relative_to(root)
        sections = _parse_simple_toml(manifest.read_text(encoding="utf-8"))
        for sec_name, deps in sorted(sections.items()):
            if _is_dep_section(sec_name):
                for pkg in FORBIDDEN_SLINT_DEPS:
                    if pkg in deps:
                        errors.append(f"{rel}: [{sec_name}] forbidden Slint dependency {pkg!r}")
                for pkg in FORBIDDEN_LEGACY_APP_DEPS:
                    if pkg in deps:
                        errors.append(f"{rel}: [{sec_name}] forbidden legacy dependency {pkg!r}")
            if _is_runtime_dep_section(sec_name) and "clap" in deps:
                clap_declared_in.append(manifest)
            if _is_runtime_dep_section(sec_name) and "kindle-app-shell" in deps:
                uses_app_shell = True
            if _is_runtime_dep_section(sec_name) and "kindle-reader-kit" in deps:
                uses_reader_kit = True

        # 7. Root release profile & hot-crate -O3 governance (when [profile.release] exists).
        if manifest == root / "Cargo.toml" and "profile.release" in sections:
            rel_prof = sections["profile.release"]
            if rel_prof.get("lto") != '"fat"':
                errors.append(f"{rel}: [profile.release] must set lto = \"fat\"")
            if rel_prof.get("codegen-units") != "1":
                errors.append(f"{rel}: [profile.release] must set codegen-units = 1")
            if rel_prof.get("panic") != '"abort"':
                errors.append(f"{rel}: [profile.release] must set panic = \"abort\"")
            runtime_deps = sections.get("dependencies", {})
            for hot in REQUIRED_HOT_OPT3_CRATES:
                if hot in runtime_deps:
                    pkg_sec = sections.get(f"profile.release.package.{hot}", {})
                    if pkg_sec.get("opt-level") != "3":
                        errors.append(
                            f"{rel}: [profile.release.package.{hot}] must set opt-level = 3"
                        )

    # 8. Declarative kindle-app.toml schema validation (when present).
    app_toml = root / "kindle-app.toml"
    if app_toml.is_file() and not app_toml.is_symlink():
        try:
            import build_app as _build_app  # type: ignore[import-not-found]
        except ImportError:
            _build_app = None
        if _build_app is not None:
            try:
                manifest = _build_app.load_app_manifest(app_toml)
                for rule in manifest.staging.files:
                    if _SHARED_FONT_STAGE_RE.search(rule.src) and "/var/local/kindle-shared" not in rule.src:
                        errors.append(
                            f"kindle-app.toml: staging.files rule {rule.src!r} stages shared Noto CJK font directly "
                            "(use /var/local/kindle-shared instead of per-app release ZIP)"
                        )
            except Exception as exc:
                errors.append(f"kindle-app.toml: {exc}")
        else:
            app_sections = _parse_simple_toml(app_toml.read_text(encoding="utf-8"))
            app_sec = app_sections.get("app", {})
            for req_key in ("id", "name", "version"):
                if not app_sec.get(req_key):
                    errors.append(f"kindle-app.toml: [app] missing required key {req_key!r}")

    if clap_declared_in and not _CLAP_REF_RE.search(combined_rust):
        for manifest in clap_declared_in:
            errors.append(
                f"{manifest.relative_to(root)}: unused 'clap' dependency in [dependencies] "
                "(no `clap::` reference found in src/)"
            )

    # 3. Lean launch.sh (<= 300 lines).
    for launch_sh in sorted(root.rglob("launch.sh")):
        rel = launch_sh.relative_to(root)
        if any(part in _APP_SKIP_DIRS for part in rel.parts):
            continue
        if launch_sh.is_symlink() or not launch_sh.is_file():
            continue
        line_count = len(launch_sh.read_text(encoding="utf-8").splitlines())
        if line_count > MAX_APP_LAUNCH_SH_LINES:
            errors.append(
                f"{rel}: launch.sh is {line_count} lines (max {MAX_APP_LAUNCH_SH_LINES}; "
                "delegate supervision to kindle_supervisor_run / kindle-launcher-lib.sh)"
            )

    # 4. hot-pages recording wired in src/.
    if not rust_files or not _HOT_PAGES_REF_RE.search(combined_rust):
        errors.append(
            "src/: missing hot-pages recording hook "
            "(expected `kindle_hot_pages` or `record_hot_pages` reference in startup/exit path)"
        )

    # 5. No copy-pasted compute_font_fingerprint or KTHM thumbnail codec inside src/.
    for rs_path, stripped in stripped_sources:
        rel = rs_path.relative_to(root)
        if _LOCAL_FONT_FP_RE.search(stripped):
            errors.append(
                f"{rel}: local `compute_font_fingerprint` definition detected "
                "(use `kindle_eink_ui::compute_font_fingerprint`)"
            )
        if _LOCAL_KTHM_RE.search(stripped):
            errors.append(
                f"{rel}: local `KTHM` thumbnail codec / CoverThumbStore detected "
                "(use `kindle_comic_kit::CoverThumbStore`)"
            )
        if _FRONTLIGHT_NAME_BUG_RE.search(stripped):
            errors.append(
                f"{rel}: `LightCapabilities::from_profile(...name())` passes display name instead of profile id "
                "(use `kindle_eink_ui::app_runner::resolve_frontlight_capabilities`)"
            )
        if _LOCAL_INK_RASTER_RE.search(stripped):
            errors.append(
                f"{rel}: duplicated app-local EMR ink rasterizer detected "
                "(use `kindle_eink_ui::stylus::replay_saved_strokes`)"
            )
        if uses_app_shell:
            if _LOCAL_CLAMP_CHIP_RE.search(stripped):
                errors.append(
                    f"{rel}: duplicated app-local `clamp_chip_label` detected "
                    "(use `kindle_app_shell::clamp_chip_label`)"
                )
            for match in _RAW_APP_SHELL_CALL_RE.finditer(stripped):
                # Ignore function declarations (e.g. `fn toast(...)`).
                line_start = stripped.rfind("\n", 0, match.start()) + 1
                prefix = stripped[line_start : match.start()]
                if re.search(r"\bfn\s+$", prefix):
                    continue
                widget = match.group(1)
                errors.append(
                    f"{rel}: raw `{widget}(...)` call bypasses `kindle-app-shell` "
                    "(use `kindle_app_shell::{render_shell_bottom_nav, render_sleep_cover, "
                    "render_popover_overlay, render_toast_overlay, render_toast_overlay_at}`)"
                )
                break
        if uses_reader_kit:
            m_comic = _DUPLICATED_COMIC_ENGINE_RE.search(stripped)
            if m_comic:
                errors.append(
                    f"{rel}: duplicated app-local comic viewport helper `{m_comic.group(1)}` detected "
                    "(use `kindle_reader_kit::compose_comic_viewport`)"
                )
            if _DUPLICATED_TEXT_ENGINE_RE.search(stripped):
                errors.append(
                    f"{rel}: duplicated app-local `struct ArcMeasurer` detected "
                    "(use `kindle_reader_kit::ArcGlyphMeasurer`)"
                )

    # 6. No raw >2 MiB fonts staged into per-app release ZIPs in scripts/build-kindle.sh.
    build_script = root / "scripts" / "build-kindle.sh"
    if build_script.is_file() and not build_script.is_symlink():
        rel_script = build_script.relative_to(root)
        for lineno, raw_line in enumerate(
            build_script.read_text(encoding="utf-8").splitlines(), start=1
        ):
            code_line = raw_line.split("#", 1)[0]
            if not code_line.strip():
                continue
            if (
                _SHARED_FONT_STAGE_RE.search(code_line)
                and _FONT_STAGE_VERB_RE.search(code_line)
                and "/var/local/kindle-shared" not in code_line
            ):
                errors.append(
                    f"{rel_script}:{lineno}: stages shared Noto CJK font directly into app dist "
                    "(use /var/local/kindle-shared instead of per-app release ZIP)"
                )

    for stage_dir_name in sorted(_APP_STAGING_FONT_DIRS):
        stage_dir = root / stage_dir_name
        if not stage_dir.is_dir() or stage_dir.is_symlink():
            continue
        for candidate in sorted(stage_dir.rglob("*")):
            if candidate.is_symlink() or not candidate.is_file():
                continue
            if candidate.suffix.lower() not in _FONT_EXTS:
                continue
            size = candidate.stat().st_size
            if size > MAX_STAGED_APP_FONT_BYTES:
                errors.append(
                    f"{candidate.relative_to(root)}: raw staged font is {size} bytes "
                    f"(> {MAX_STAGED_APP_FONT_BYTES}; install via /var/local/kindle-shared)"
                )

    return errors


_CJK_CHAR_RE = re.compile(r"[一-鿿]")


def check_design_handoff_i18n(root: Path) -> list[str]:
    """Validate canonical docs/design-handoff/i18n-zh-CN.json and enforce D1=C
    (zero hardcoded CJK UI strings in production kindle-eink-ui widget modules)."""
    errors: list[str] = []
    catalog_path = root / "docs" / "design-handoff" / "i18n-zh-CN.json"
    if catalog_path.is_file():
        import json

        try:
            data = json.loads(catalog_path.read_text(encoding="utf-8"))
        except Exception as exc:
            errors.append(f"docs/design-handoff/i18n-zh-CN.json: invalid JSON ({exc})")
        else:
            if not isinstance(data, dict) or not data:
                errors.append("docs/design-handoff/i18n-zh-CN.json: must be a non-empty JSON object")
            else:
                for key, val in data.items():
                    if not isinstance(key, str) or not key.startswith("suite."):
                        errors.append(
                            f"docs/design-handoff/i18n-zh-CN.json: key {key!r} must start with 'suite.'"
                        )
                    if not isinstance(val, str) or not val.strip():
                        errors.append(
                            f"docs/design-handoff/i18n-zh-CN.json: key {key!r} must map to a non-empty string"
                        )

    # Enforce D1=C: zero hardcoded CJK characters in production UI kit crates
    # (`kindle-eink-ui/src/widgets/`, `kindle-app-shell/src/`, `kindle-reader-kit/src/`).
    ui_prod_dirs = [
        root / "crates" / "kindle-eink-ui" / "src" / "widgets",
        root / "crates" / "kindle-app-shell" / "src",
        root / "crates" / "kindle-reader-kit" / "src",
    ]
    for prod_dir in ui_prod_dirs:
        if not prod_dir.is_dir():
            continue
        for rs in sorted(prod_dir.glob("*.rs")):
            if rs.name == "tests.rs":
                continue
            in_cfg_test = False
            for lineno, line in enumerate(rs.read_text(encoding="utf-8").splitlines(), start=1):
                stripped = line.lstrip()
                if stripped.startswith("#[cfg(test)]"):
                    in_cfg_test = True
                    continue
                if in_cfg_test or stripped.startswith("//"):
                    continue
                if _CJK_CHAR_RE.search(line):
                    errors.append(
                        f"{rs.relative_to(root)}:{lineno}: hardcoded CJK character in production kit UI code (violates D1=C App-injected i18n)"
                    )
    return errors


def run_all_checks(root: Path, *, check_doc_links: bool = True) -> list[str]:
    errors: list[str] = []
    errors.extend(check_crate_dependency_budgets(root))
    errors.extend(check_no_slint_dependencies(root))
    errors.extend(check_tools_stdlib_only(root))
    errors.extend(check_template_build_profiles(root))
    errors.extend(check_required_notices(root))
    errors.extend(check_posix_shell_scripts(root))
    errors.extend(check_design_handoff_i18n(root))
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
    parser.add_argument(
        "--check-app",
        type=Path,
        default=None,
        help="Audit a Kindle app repository against Stage 5 architectural invariants",
    )
    args = parser.parse_args(argv)
    if args.check_app is not None:
        errors = check_app(args.check_app)
    else:
        errors = run_all_checks(args.root.resolve(), check_doc_links=not args.skip_doc_links)
    if errors:
        for err in errors:
            print(f"repo_lint: {err}", file=sys.stderr)
        return 1
    print("repo_lint: OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
