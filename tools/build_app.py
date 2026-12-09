#!/usr/bin/env python3
"""Declarative Kindle app builder & packager driven by `<app>/kindle-app.toml`.

Zero external dependencies (Python 3.11+ stdlib only, uses `tomllib`).

Unifies cross-compilation (including optional two-pass symbol-ordered linking
via `linker/build-ordered.sh`), ARMv7 static C launcher & extra native helper
compilation, declarative file/notice/KUAL staging, ELF architecture checks, and
development bundle packaging across all Kindle applications.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import glob as glob_mod
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tomllib

DEFAULT_TARGET = "armv7-unknown-linux-musleabihf"
VALID_PROFILES = (
    "scribe",
    "pw6",
    "paperwhite",
    "pw5",
    "scribe2",
    "scribe3",
    "scribe3-nofrontlight",
)

COMMON_LAUNCHER_SOURCES = (
    "c/hot_pages/kindle_hot_pages.c",
    "c/dbus_lipc/kindle_dbus.c",
    "c/dbus_lipc/kindle_upstart_dbus.c",
    "c/dbus_lipc/kindle_power_observer.c",
    "c/native_query/kindle_evdev_probe.c",
    "c/native_query/kindle_native_query.c",
    "c/native_query/kindle_startup_snapshot.c",
    "c/launcher/kindle_launcher.c",
    "c/launcher/kindle_ipc_sock.c",
    "c/launcher/kindle_display_ctl.c",
    "c/launcher/kindle_cover_sleep.c",
    "c/launcher/kindle_supervisor.c",
    "c/launcher/kindle_supervisor_runner.c",
)

COMMON_LAUNCHER_INCLUDES = (
    "c/hot_pages",
    "c/dbus_lipc",
    "c/native_query",
    "c/launcher",
    "c/kindled",
)


@dataclass(frozen=True)
class HelperBuildSpec:
    name: str
    target: str
    sources: tuple[str, ...]
    include_dirs: tuple[str, ...]
    cflags: tuple[str, ...]
    ldflags: tuple[str, ...]
    x11_header_root: bool


@dataclass(frozen=True)
class HelperScriptSpec:
    script: str
    args: tuple[str, ...]


@dataclass(frozen=True)
class LauncherSpec:
    sources: tuple[str, ...]
    cpu: str
    cflags: tuple[str, ...]
    defines: tuple[tuple[str, str], ...]
    out_leaf: str
    out_subdir: str


@dataclass(frozen=True)
class StageFileRule:
    src: str
    dst: str
    mode: int
    is_glob: bool
    optional: bool


@dataclass(frozen=True)
class StagingSpec:
    staging_dir: str
    fast_staging_dir: str
    clean_all: bool
    clean_dirs: tuple[str, ...]
    notices_dir: str | None
    use_declarative_launch_sh: bool
    use_declarative_kual: bool
    files: tuple[StageFileRule, ...]


@dataclass(frozen=True)
class PackageSpec:
    mode: str  # "dev_bundle" | "check_staging" | "custom"
    output: str | None
    manifest: str | None
    bundle_app_name: str
    require_notices_dir: str | None
    static_arm: tuple[str, ...]
    dynamic_arm: tuple[str, ...]
    packager_cmd: tuple[str, ...]


@dataclass(frozen=True)
class AppManifest:
    app_id: str
    display_name: str
    bin_name: str
    version: str
    description: str
    author: str
    cargo_features: tuple[str, ...]
    cargo_features_env: str | None
    kual_enabled: bool
    kual_name: str
    default_app_args: tuple[str, ...]
    symbol_order_file: str | None
    symbol_order_profile: str | None
    symbol_ordering_env: str | None
    rodata_script: str | None
    cargo_offline_default: bool
    build_log_file: str | None
    helpers: tuple[HelperBuildSpec, ...]
    helper_scripts: tuple[HelperScriptSpec, ...]
    launcher: LauncherSpec
    staging: StagingSpec
    package: PackageSpec


def _resolve_cargo_version(app_root: Path) -> str:
    cargo_toml = app_root / "Cargo.toml"
    if not cargo_toml.is_file():
        raise ValueError(f"{cargo_toml}: required for version = '@cargo'")
    raw = tomllib.loads(cargo_toml.read_text(encoding="utf-8"))
    ver = raw.get("package", {}).get("version")
    if not isinstance(ver, str) or not ver.strip():
        raise ValueError(f"{cargo_toml}: missing [package].version")
    return ver.strip()


def _parse_mode(raw_mode: object, manifest_path: Path) -> int:
    if isinstance(raw_mode, int):
        return raw_mode
    if isinstance(raw_mode, str) and raw_mode.strip():
        return int(raw_mode.strip(), 8)
    raise ValueError(f"{manifest_path}: invalid file mode {raw_mode!r}")


def _req_str_list(tbl: dict, key: str, manifest_path: Path, default: list[str] | None = None) -> tuple[str, ...]:
    raw = tbl.get(key, default if default is not None else [])
    if not isinstance(raw, list) or not all(isinstance(x, str) for x in raw):
        raise ValueError(f"{manifest_path}: '{key}' must be a list of strings")
    return tuple(raw)


def load_app_manifest(manifest_path: Path) -> AppManifest:
    raw = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
    app_root = manifest_path.resolve().parent
    app = raw.get("app")
    if not isinstance(app, dict):
        raise ValueError(f"{manifest_path}: missing [app] table")

    def _req_str(tbl: dict, key: str) -> str:
        val = tbl.get(key)
        if not isinstance(val, str) or not val.strip():
            raise ValueError(f"{manifest_path}: missing non-empty string key '{key}'")
        return val.strip()

    def _opt_str(tbl: dict, key: str) -> str | None:
        val = tbl.get(key)
        if val is None:
            return None
        if not isinstance(val, str) or not val.strip():
            raise ValueError(f"{manifest_path}: '{key}' must be a non-empty string")
        return val.strip()

    app_id = _req_str(app, "id")
    display_name = _req_str(app, "name")
    bin_name = str(app.get("bin", app_id)).strip()
    version_raw = _req_str(app, "version")
    version = _resolve_cargo_version(app_root) if version_raw == "@cargo" else version_raw
    description = str(app.get("description", display_name)).strip()
    author = str(app.get("author", "Kindle Dev Kit")).strip()

    build = raw.get("build", {})
    if not isinstance(build, dict):
        raise ValueError(f"{manifest_path}: [build] must be a table")
    features = _req_str_list(build, "features", manifest_path)
    default_args = _req_str_list(build, "default_args", manifest_path)
    symbol_order_file = _opt_str(build, "symbol_order_file")
    symbol_order_profile = _opt_str(build, "symbol_order_profile")
    symbol_ordering_env = _opt_str(build, "symbol_ordering_env")
    cargo_features_env = _opt_str(build, "features_env")
    rodata_script = _opt_str(build, "rodata_script")
    cargo_offline_default = bool(build.get("offline", False))
    build_log_file = _opt_str(build, "log_file")

    helpers_list: list[HelperBuildSpec] = []
    for item in build.get("helpers", []):
        if not isinstance(item, dict):
            raise ValueError(f"{manifest_path}: [[build.helpers]] entries must be tables")
        helpers_list.append(
            HelperBuildSpec(
                name=_req_str(item, "name"),
                target=_req_str(item, "target"),
                sources=_req_str_list(item, "sources", manifest_path),
                include_dirs=_req_str_list(item, "include_dirs", manifest_path),
                cflags=_req_str_list(item, "cflags", manifest_path),
                ldflags=_req_str_list(item, "ldflags", manifest_path),
                x11_header_root=bool(item.get("x11_header_root", False)),
            )
        )

    helper_scripts_list: list[HelperScriptSpec] = []
    for item in build.get("helper_scripts", []):
        if not isinstance(item, dict):
            raise ValueError(f"{manifest_path}: [[build.helper_scripts]] entries must be tables")
        helper_scripts_list.append(
            HelperScriptSpec(
                script=_req_str(item, "script"),
                args=_req_str_list(item, "args", manifest_path),
            )
        )

    kual = raw.get("kual", {})
    if not isinstance(kual, dict):
        raise ValueError(f"{manifest_path}: [kual] must be a table")
    kual_enabled = bool(kual.get("enabled", True))
    kual_name = str(kual.get("name", display_name)).strip()

    launcher_raw = raw.get("launcher", {})
    if not isinstance(launcher_raw, dict):
        raise ValueError(f"{manifest_path}: [launcher] must be a table")
    defines_raw = launcher_raw.get("defines", {})
    if not isinstance(defines_raw, dict):
        raise ValueError(f"{manifest_path}: [launcher.defines] must be a table")
    launcher_defines: list[tuple[str, str]] = []
    for k, v in sorted(defines_raw.items()):
        if isinstance(v, bool):
            launcher_defines.append((str(k), "1" if v else "0"))
        elif isinstance(v, int):
            launcher_defines.append((str(k), str(v)))
        elif isinstance(v, str):
            launcher_defines.append((str(k), json.dumps(v)))
        else:
            raise ValueError(f"{manifest_path}: launcher.defines.{k} must be str, int, or bool")
    launcher_spec = LauncherSpec(
        sources=_req_str_list(launcher_raw, "sources", manifest_path),
        cpu=str(launcher_raw.get("cpu", "cortex_a7")).strip(),
        cflags=_req_str_list(
            launcher_raw,
            "cflags",
            manifest_path,
            default=["-Os", "-s", "-ffunction-sections", "-fdata-sections", "-Wl,--gc-sections"],
        ),
        defines=tuple(launcher_defines),
        out_leaf=str(launcher_raw.get("out_leaf", f"{app_id}-launcher")).strip(),
        out_subdir=str(launcher_raw.get("out_subdir", "")).strip(),
    )

    staging_raw = raw.get("staging", {})
    if not isinstance(staging_raw, dict):
        raise ValueError(f"{manifest_path}: [staging] must be a table")
    stage_rules: list[StageFileRule] = []
    explicit_launch_sh = False
    explicit_kual = False
    for entry in staging_raw.get("files", []):
        if not isinstance(entry, dict):
            raise ValueError(f"{manifest_path}: [[staging.files]] entries must be tables")
        src = _req_str(entry, "src")
        dst = _req_str(entry, "dst")
        mode = _parse_mode(entry.get("mode", "0644"), manifest_path)
        is_glob = bool(entry.get("glob", False))
        optional = bool(entry.get("optional", False))
        if dst == f"{app_id}/launch.sh":
            explicit_launch_sh = True
        if dst.startswith(f"extensions/{app_id}/"):
            explicit_kual = True
        stage_rules.append(
            StageFileRule(src=src, dst=dst, mode=mode, is_glob=is_glob, optional=optional)
        )

    staging_spec = StagingSpec(
        staging_dir=str(staging_raw.get("dir", f"target/staging-{app_id}-release")).strip(),
        fast_staging_dir=str(
            staging_raw.get("fast_dir", f"target/staging-{app_id}-release-fast")
        ).strip(),
        clean_all=bool(staging_raw.get("clean_all", True)),
        clean_dirs=_req_str_list(staging_raw, "clean_dirs", manifest_path),
        notices_dir=_opt_str(staging_raw, "notices_dir"),
        use_declarative_launch_sh=bool(
            staging_raw.get("use_declarative_launch_sh", not explicit_launch_sh)
        ),
        use_declarative_kual=bool(
            staging_raw.get("use_declarative_kual", kual_enabled and not explicit_kual)
        ),
        files=tuple(stage_rules),
    )

    pkg_raw = raw.get("package", {})
    if not isinstance(pkg_raw, dict):
        raise ValueError(f"{manifest_path}: [package] must be a table")
    pkg_mode = str(pkg_raw.get("mode", "dev_bundle")).strip()
    if pkg_mode not in ("dev_bundle", "check_staging", "custom"):
        raise ValueError(
            f"{manifest_path}: package.mode must be 'dev_bundle', 'check_staging', or 'custom'"
        )
    default_static_arm = [f"{app_id}/app/{bin_name}", f"{app_id}/app/{launcher_spec.out_leaf}"]
    static_arm = _req_str_list(pkg_raw, "static_arm", manifest_path, default=default_static_arm)
    dynamic_arm = _req_str_list(pkg_raw, "dynamic_arm", manifest_path)
    packager_cmd = _req_str_list(pkg_raw, "packager_cmd", manifest_path)
    req_notices = pkg_raw.get("require_notices_dir", staging_spec.notices_dir)
    if req_notices is False:
        req_notices = None
    elif req_notices is not None and not isinstance(req_notices, str):
        raise ValueError(f"{manifest_path}: package.require_notices_dir must be a string or false")

    package_spec = PackageSpec(
        mode=pkg_mode,
        output=_opt_str(pkg_raw, "output"),
        manifest=_opt_str(pkg_raw, "manifest"),
        bundle_app_name=str(pkg_raw.get("bundle_app_name", app_id)).strip(),
        require_notices_dir=req_notices,
        static_arm=static_arm,
        dynamic_arm=dynamic_arm,
        packager_cmd=packager_cmd,
    )

    return AppManifest(
        app_id=app_id,
        display_name=display_name,
        bin_name=bin_name,
        version=version,
        description=description,
        author=author,
        cargo_features=features,
        cargo_features_env=cargo_features_env,
        kual_enabled=kual_enabled,
        kual_name=kual_name,
        default_app_args=default_args,
        symbol_order_file=symbol_order_file,
        symbol_order_profile=symbol_order_profile,
        symbol_ordering_env=symbol_ordering_env,
        rodata_script=rodata_script,
        cargo_offline_default=cargo_offline_default,
        build_log_file=build_log_file,
        helpers=tuple(helpers_list),
        helper_scripts=tuple(helper_scripts_list),
        launcher=launcher_spec,
        staging=staging_spec,
        package=package_spec,
    )


def render_launch_sh(manifest: AppManifest) -> str:
    app_id = manifest.app_id
    bin_name = manifest.bin_name
    launcher_name = manifest.launcher.out_leaf
    default_args = " ".join(manifest.default_app_args)
    return (
        "#!/bin/sh\n"
        "set -eu\n"
        f'APP_DIR="${{{app_id.upper().replace("-", "_")}_HOME:-/mnt/us/{app_id}}}"\n'
        f'CACHE_LAUNCHER="/var/local/{app_id}-app-cache/{launcher_name}"\n'
        f'SRC_LAUNCHER="$APP_DIR/app/{launcher_name}"\n'
        f'BIN="$APP_DIR/app/{bin_name}"\n'
        'if [ -x "$CACHE_LAUNCHER" ]; then\n'
        f'  exec "$CACHE_LAUNCHER" --app-id "{app_id}" --app-dir "$APP_DIR" --bin-leaf "{bin_name}" --launcher-leaf "{launcher_name}" -- {default_args} "$@"\n'
        "fi\n"
        'if [ -x "$SRC_LAUNCHER" ]; then\n'
        f'  exec "$SRC_LAUNCHER" --app-id "{app_id}" --app-dir "$APP_DIR" --bin-leaf "{bin_name}" --launcher-leaf "{launcher_name}" -- {default_args} "$@"\n'
        "fi\n"
        f'exec "$BIN" --data-dir "$APP_DIR/data" {default_args} "$@"\n'
    )


def render_kual_config_xml(manifest: AppManifest) -> str:
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        "<extension>\n"
        "  <information>\n"
        f"    <name>{manifest.kual_name}</name>\n"
        f"    <version>{manifest.version}</version>\n"
        f"    <author>{manifest.author}</author>\n"
        f"    <id>{manifest.app_id}</id>\n"
        "  </information>\n"
        "  <menus>\n"
        '    <menu type="json" dynamic="true">menu.json</menu>\n'
        "  </menus>\n"
        "</extension>\n"
    )


def render_kual_menu_json(manifest: AppManifest) -> str:
    app_id = manifest.app_id
    payload = {
        "items": [
            {
                "name": manifest.kual_name,
                "priority": 0,
                "items": [
                    {
                        "name": f"Launch {manifest.display_name}",
                        "priority": 1,
                        "action": f"/mnt/us/{app_id}/launch.sh",
                    },
                    {
                        "name": "Device Profile: Kindle Scribe (KSC)",
                        "priority": 2,
                        "action": f"/mnt/us/extensions/{app_id}/set-profile.sh scribe",
                    },
                    {
                        "name": "Device Profile: Paperwhite 6 (KPW6)",
                        "priority": 3,
                        "action": f"/mnt/us/extensions/{app_id}/set-profile.sh pw6",
                    },
                ],
            }
        ]
    }
    return json.dumps(payload, indent=2) + "\n"


def render_kual_set_profile_sh(manifest: AppManifest) -> str:
    app_id = manifest.app_id
    env_var = f"{app_id.upper().replace('-', '_')}_HOME"
    return (
        "#!/bin/sh\n"
        "set -eu\n"
        'PROFILE="${1:-scribe}"\n'
        'case "$PROFILE" in\n'
        "  scribe|pw6|pw5|scribe2|scribe3|scribe3-nofrontlight) ;;\n"
        '  paperwhite) PROFILE="pw6" ;;\n'
        "  *)\n"
        '    printf \'error: unsupported device profile: %s\\n\' "$PROFILE" >&2\n'
        "    exit 1\n"
        "    ;;\n"
        "esac\n"
        f'APP_DIR="${{{env_var}:-/mnt/us/{app_id}}}"\n'
        'DATA_DIR="$APP_DIR/data"\n'
        'mkdir -p "$DATA_DIR"\n'
        'TMP_FILE="$DATA_DIR/.device-profile.tmp.$$"\n'
        'printf \'%s\\n\' "$PROFILE" >"$TMP_FILE"\n'
        'mv -f "$TMP_FILE" "$DATA_DIR/device-profile"\n'
    )


def stage_declarative_files(manifest: AppManifest, staging_root: Path) -> None:
    """Emit standard `launch.sh` and KUAL extension files into `staging_root`."""
    app_root = staging_root / manifest.app_id
    app_root.mkdir(parents=True, exist_ok=True)
    if manifest.staging.use_declarative_launch_sh:
        launch_path = app_root / "launch.sh"
        launch_path.write_text(render_launch_sh(manifest), encoding="utf-8")
        launch_path.chmod(0o755)

    if manifest.kual_enabled and manifest.staging.use_declarative_kual:
        ext_dir = staging_root / "extensions" / manifest.app_id
        ext_dir.mkdir(parents=True, exist_ok=True)
        (ext_dir / "config.xml").write_text(render_kual_config_xml(manifest), encoding="utf-8")
        (ext_dir / "menu.json").write_text(render_kual_menu_json(manifest), encoding="utf-8")
        set_prof = ext_dir / "set-profile.sh"
        set_prof.write_text(render_kual_set_profile_sh(manifest), encoding="utf-8")
        set_prof.chmod(0o755)


def _find_zig_bin() -> str:
    zig_dir = os.environ.get("ZIG_BIN_DIR")
    if zig_dir:
        candidate = Path(zig_dir) / "zig"
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return str(candidate)
        raise FileNotFoundError(f"ZIG_BIN_DIR must contain an executable zig: {candidate}")
    found = shutil.which("zig")
    if found:
        return found
    for fallback in ("/opt/kindle-toolchain/zig/zig", "/usr/local/bin/zig"):
        if Path(fallback).is_file() and os.access(fallback, os.X_OK):
            return fallback
    raise FileNotFoundError("zig compiler not found in PATH or ZIG_BIN_DIR")


def _expand_placeholders(template: str, variables: dict[str, str]) -> str:
    result = template
    for key, value in variables.items():
        result = result.replace("{" + key + "}", value)
    return result


def compile_generic_launcher(
    kdk_root: Path,
    manifest: AppManifest,
    out_bin: Path,
    *,
    app_root: Path | None = None,
    zig_bin: str | None = None,
) -> None:
    """Cross-compile the static ARMv7 musl launcher from `[launcher]` or generic C11 launcher."""
    out_bin.parent.mkdir(parents=True, exist_ok=True)
    zig = zig_bin or _find_zig_bin()
    c_sources = [kdk_root / rel for rel in COMMON_LAUNCHER_SOURCES]
    if manifest.launcher.sources:
        if app_root is None:
            raise ValueError("app_root is required when [launcher].sources is configured")
        c_sources = [app_root / rel for rel in manifest.launcher.sources] + c_sources
        defines: list[str] = []
    else:
        c_sources.append(kdk_root / "c/launcher/kindle_generic_launcher.c")
        defines = [
            f'-DAPP_ID="{manifest.app_id}"',
            f'-DAPP_BIN_LEAF="{manifest.bin_name}"',
            f'-DAPP_LAUNCHER_LEAF="{manifest.launcher.out_leaf}"',
        ]
        for dk, dv in manifest.launcher.defines:
            defines.append(f"-D{dk}={dv}")
    cmd = [
        zig,
        "cc",
        "-target",
        "arm-linux-musleabihf",
        f"-mcpu={manifest.launcher.cpu}",
        "-static",
        "-std=c11",
        "-Wall",
        "-Wextra",
        "-Werror",
        *manifest.launcher.cflags,
        *defines,
        *[f"-I{kdk_root / inc}" for inc in COMMON_LAUNCHER_INCLUDES],
        *[str(s) for s in c_sources],
        "-o",
        str(out_bin),
    ]
    subprocess.run(cmd, check=True)


def _compile_extra_helpers(
    manifest: AppManifest,
    app_root: Path,
    kdk_root: Path,
    target_dir: Path,
    profile_dir: Path,
    zig_bin: str,
) -> None:
    variables = {
        "app_root": str(app_root),
        "kdk": str(kdk_root),
        "target_dir": str(target_dir),
        "profile_dir": str(profile_dir),
        "version": manifest.version,
    }
    x11_root = Path(os.environ.get("X11_HEADER_ROOT", "/usr/include"))
    for helper in manifest.helpers:
        out_path = profile_dir / helper.name
        out_path.parent.mkdir(parents=True, exist_ok=True)
        cmd = [zig_bin, "cc", "-target", helper.target, *helper.cflags]
        if helper.x11_header_root:
            if (x11_root / "X11/Xlib.h").is_file() and (x11_root / "X11/Xutil.h").is_file():
                cmd.extend(["-idirafter", str(x11_root)])
        for inc in helper.include_dirs:
            cmd.extend(["-I", _expand_placeholders(inc, variables)])
        for src in helper.sources:
            cmd.append(_expand_placeholders(src, variables))
        cmd.extend(helper.ldflags)
        cmd.extend(["-o", str(out_path)])
        subprocess.run(cmd, cwd=app_root, check=True)

    for script_spec in manifest.helper_scripts:
        script_path = app_root / script_spec.script
        args = [_expand_placeholders(a, variables) for a in script_spec.args]
        env = os.environ.copy()
        env["ZIG_BIN_DIR"] = str(Path(zig_bin).parent)
        env["CARGO_TARGET_DIR"] = str(target_dir)
        subprocess.run(["sh", str(script_path), *args], cwd=app_root, env=env, check=True)


def _stage_explicit_rules(
    manifest: AppManifest,
    app_root: Path,
    kdk_root: Path,
    target_dir: Path,
    profile_dir: Path,
    staging: Path,
) -> None:
    variables = {
        "app_root": str(app_root),
        "kdk": str(kdk_root),
        "target_dir": str(target_dir),
        "profile_dir": str(profile_dir),
        "version": manifest.version,
    }
    for rule in manifest.staging.files:
        expanded_src = _expand_placeholders(rule.src, variables)
        src_path = Path(expanded_src)
        if not src_path.is_absolute():
            src_path = app_root / src_path
        if rule.is_glob:
            matches = sorted(Path(p) for p in glob_mod.glob(str(src_path)) if Path(p).is_file())
            if not matches and not rule.optional:
                raise FileNotFoundError(f"staging glob matched no files: {rule.src}")
            dst_dir = staging / rule.dst
            dst_dir.mkdir(parents=True, exist_ok=True)
            for match in matches:
                out_file = dst_dir / match.name
                shutil.copy2(match, out_file)
                out_file.chmod(rule.mode)
        else:
            if not src_path.is_file():
                if rule.optional:
                    continue
                raise FileNotFoundError(f"staging input missing: {src_path}")
            if rule.dst.endswith("/"):
                dst_path = staging / rule.dst / src_path.name
            else:
                dst_path = staging / rule.dst
            dst_path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src_path, dst_path)
            dst_path.chmod(rule.mode)


def _resolve_symbol_ordering(manifest: AppManifest, profile: str) -> bool:
    if manifest.symbol_order_file is None:
        return False
    env_override = None
    if manifest.symbol_ordering_env and manifest.symbol_ordering_env in os.environ:
        env_override = os.environ[manifest.symbol_ordering_env]
    elif "KINDLE_SYMBOL_ORDERING" in os.environ:
        env_override = os.environ["KINDLE_SYMBOL_ORDERING"]
    if env_override is not None:
        return env_override == "1"
    return profile == "release"


def _build_rust_binary(
    manifest: AppManifest,
    app_root: Path,
    kdk_root: Path,
    *,
    profile: str,
    target_dir: Path,
    zig_bin: str,
) -> Path:
    env = os.environ.copy()
    zig_parent = str(Path(zig_bin).parent)
    env["PATH"] = f"{zig_parent}:{env.get('PATH', '')}"
    env["CARGO_TARGET_DIR"] = str(target_dir)

    features = list(manifest.cargo_features)
    if manifest.cargo_features_env and os.environ.get(manifest.cargo_features_env):
        features = [
            f.strip()
            for f in os.environ[manifest.cargo_features_env].split(",")
            if f.strip()
        ]

    use_ordered = manifest.symbol_order_file is not None
    if use_ordered:
        ordered_sh = kdk_root / "linker/build-ordered.sh"
        env["KINDLE_WORK_DIR"] = str(app_root)
        env["KINDLE_TARGET"] = DEFAULT_TARGET
        env["KINDLE_APP_FEATURES"] = ",".join(features)
        env["KINDLE_CARGO_PROFILE"] = profile
        env["KINDLE_CARGO_EXTRA_ARGS"] = f"--bin {manifest.bin_name}"
        env["KINDLE_CARGO_OFFLINE"] = env.get(
            "KINDLE_CARGO_OFFLINE", "1" if manifest.cargo_offline_default else "0"
        )
        env["KINDLE_SYMBOL_ORDERING"] = "1" if _resolve_symbol_ordering(manifest, profile) else "0"
        env["KINDLE_TRACE_SYMBOLS"] = str(app_root / manifest.symbol_order_file)
        if manifest.symbol_order_profile:
            env["KINDLE_ORDER_PROFILE"] = str(app_root / manifest.symbol_order_profile)
        rodata = (
            app_root / manifest.rodata_script
            if manifest.rodata_script
            else kdk_root / "linker/kindle-rodata-buckets.ld"
        )
        env["KINDLE_RODATA_SCRIPT"] = str(rodata)

        if manifest.build_log_file:
            log_path = app_root / manifest.build_log_file
            log_path.parent.mkdir(parents=True, exist_ok=True)
            with log_path.open("wb") as log_fp:
                proc = subprocess.run(
                    ["sh", str(ordered_sh), str(app_root)],
                    cwd=app_root,
                    env=env,
                    stdout=log_fp,
                    stderr=subprocess.STDOUT,
                )
            if proc.returncode != 0:
                sys.stderr.write(log_path.read_text(encoding="utf-8", errors="replace"))
                raise subprocess.CalledProcessError(proc.returncode, ["sh", str(ordered_sh)])
        else:
            subprocess.run(["sh", str(ordered_sh), str(app_root)], cwd=app_root, env=env, check=True)
    else:
        cargo_cmd = [
            "cargo",
            "zigbuild",
            "--target",
            DEFAULT_TARGET,
            "--profile",
            profile,
            "--bin",
            manifest.bin_name,
        ]
        if features:
            cargo_cmd.extend(["--features", ",".join(features)])
        if env.get("KINDLE_CARGO_OFFLINE", "1" if manifest.cargo_offline_default else "0") == "1":
            cargo_cmd.append("--offline")
        env.setdefault("RUSTFLAGS", "-C target-feature=+neon")
        subprocess.run(cargo_cmd, cwd=app_root, env=env, check=True)

    built_bin = target_dir / DEFAULT_TARGET / profile / manifest.bin_name
    if not built_bin.is_file():
        raise FileNotFoundError(f"built ARM binary missing: {built_bin}")
    return built_bin


def build_and_package(
    app_root: Path,
    kdk_root: Path,
    *,
    profile: str = "release",
    output_zip: Path | None = None,
    staging_dir: Path | None = None,
    stage_only: bool = False,
    byte_verified: bool = False,
) -> Path:
    if profile == "release-fast" and (
        byte_verified or os.environ.get("KINDLE_OFFICIAL_BUNDLE") == "1"
    ):
        raise ValueError("official / --byte-verified bundle cannot be built with profile release-fast")

    manifest_path = app_root / "kindle-app.toml"
    manifest = load_app_manifest(manifest_path)
    zig_bin = _find_zig_bin()
    target_dir = Path(os.environ.get("CARGO_TARGET_DIR", str(app_root / "target"))).resolve()
    profile_dir = target_dir / DEFAULT_TARGET / profile

    built_bin = _build_rust_binary(
        manifest,
        app_root,
        kdk_root,
        profile=profile,
        target_dir=target_dir,
        zig_bin=zig_bin,
    )

    if manifest.launcher.out_subdir:
        launcher_build_out = target_dir / manifest.launcher.out_subdir / manifest.launcher.out_leaf
    else:
        launcher_build_out = profile_dir / manifest.launcher.out_leaf
    compile_generic_launcher(
        kdk_root,
        manifest,
        launcher_build_out,
        app_root=app_root,
        zig_bin=zig_bin,
    )
    _compile_extra_helpers(manifest, app_root, kdk_root, target_dir, profile_dir, zig_bin)

    if staging_dir is not None:
        staging = staging_dir.resolve()
    else:
        raw_dir = manifest.staging.staging_dir if profile == "release" else manifest.staging.fast_staging_dir
        staging = (app_root / raw_dir).resolve()

    if byte_verified and staging.exists() and manifest.package.mode == "custom":
        # Respect fresh-staging invariant when a custom byte-verified flow expects clean output.
        shutil.rmtree(staging)
    elif manifest.staging.clean_all and staging.exists():
        shutil.rmtree(staging)
    else:
        for rel_clean in manifest.staging.clean_dirs:
            target_clean = staging / rel_clean
            if target_clean.is_dir():
                shutil.rmtree(target_clean)
            elif target_clean.exists() or target_clean.is_symlink():
                target_clean.unlink()

    app_bin_dir = staging / manifest.app_id / "app"
    app_bin_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(built_bin, app_bin_dir / manifest.bin_name)
    (app_bin_dir / manifest.bin_name).chmod(0o755)
    shutil.copy2(launcher_build_out, app_bin_dir / manifest.launcher.out_leaf)
    (app_bin_dir / manifest.launcher.out_leaf).chmod(0o755)

    stage_declarative_files(manifest, staging)
    _stage_explicit_rules(manifest, app_root, kdk_root, target_dir, profile_dir, staging)

    if manifest.staging.notices_dir:
        notices_dst = staging / manifest.staging.notices_dir
        notices_dst.mkdir(parents=True, exist_ok=True)
        for notice_name in ("LICENSE", "README.md", "THIRD_PARTY_NOTICES.md"):
            src = kdk_root / notice_name
            if src.is_file():
                dst = notices_dst / notice_name
                shutil.copy2(src, dst)
                dst.chmod(0o644)
    elif not manifest.staging.files:
        for notice in ("LICENSE", "THIRD_PARTY_NOTICES.md"):
            src = app_root / notice
            if src.is_file():
                shutil.copy2(src, staging / manifest.app_id / notice)

    marker = staging / ".kindle-build-profile"
    if profile != "release":
        marker.write_text(f"{profile}\n", encoding="utf-8")
        return staging
    if marker.exists():
        marker.unlink()

    if stage_only:
        return staging

    pkg_script = kdk_root / "tools" / "package_dev_bundle.py"
    base_check_cmd = [
        sys.executable,
        "-B",
        str(pkg_script),
        "--staging",
        str(staging),
    ]
    if manifest.package.require_notices_dir:
        base_check_cmd.extend(["--require-notices-dir", manifest.package.require_notices_dir])
    for rel in manifest.package.static_arm:
        base_check_cmd.extend(["--static-arm", rel])
    for rel in manifest.package.dynamic_arm:
        base_check_cmd.extend(["--dynamic-arm", rel])

    if manifest.package.mode == "check_staging":
        subprocess.run([*base_check_cmd, "--check-staging"], cwd=app_root, check=True)
        return staging

    variables = {
        "app_root": str(app_root),
        "kdk": str(kdk_root),
        "target_dir": str(target_dir),
        "profile_dir": str(profile_dir),
        "staging": str(staging),
        "version": manifest.version,
        "mode": "byte-verified" if byte_verified else "manifest",
    }
    if output_zip is not None:
        out = output_zip.resolve()
    elif manifest.package.output:
        out = (app_root / _expand_placeholders(manifest.package.output, variables)).resolve()
    else:
        out = (app_root / "dist" / f"{manifest.app_id}-{manifest.version}-{profile}.zip").resolve()
    out.parent.mkdir(parents=True, exist_ok=True)
    variables["output"] = str(out)

    if manifest.package.mode == "custom":
        subprocess.run([*base_check_cmd, "--check-staging"], cwd=app_root, check=True)
        if not manifest.package.packager_cmd:
            raise ValueError("package.mode = 'custom' requires package.packager_cmd")
        cmd = [_expand_placeholders(part, variables) for part in manifest.package.packager_cmd]
        if cmd[0] == "python3":
            cmd[0] = sys.executable
        subprocess.run(cmd, cwd=app_root, check=True)
        return out

    pkg_cmd = [
        *base_check_cmd,
        "--output",
        str(out),
        "--app",
        manifest.package.bundle_app_name,
    ]
    if manifest.package.manifest:
        mf_path = (app_root / _expand_placeholders(manifest.package.manifest, variables)).resolve()
        pkg_cmd.extend(["--manifest", str(mf_path)])
    subprocess.run(pkg_cmd, cwd=app_root, check=True)
    return out


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app-root", type=Path, required=True, help="Path to app repository root")
    parser.add_argument(
        "--kdk-root",
        type=Path,
        default=Path(__file__).resolve().parent.parent,
        help="Path to kindle-dev-kit root",
    )
    parser.add_argument(
        "--profile",
        default=os.environ.get("KINDLE_CARGO_PROFILE", "release"),
        choices=("release", "release-fast"),
    )
    parser.add_argument("--release-fast", action="store_true", help="Alias for --profile release-fast")
    parser.add_argument("--staging-dir", type=Path, default=None, help="Override staging root directory")
    parser.add_argument("--output", "-o", type=Path, default=None)
    parser.add_argument("--stage-only", action="store_true")
    parser.add_argument(
        "--byte-verified",
        action="store_true",
        help="Enable byte-verified packaging mode (release profile only)",
    )
    parser.add_argument("--validate-manifest", action="store_true")
    args = parser.parse_args(argv)

    profile = "release-fast" if args.release_fast else args.profile
    manifest_path = args.app_root.resolve() / "kindle-app.toml"
    manifest = load_app_manifest(manifest_path)
    if args.validate_manifest:
        print(
            f"kindle-app.toml OK: {manifest.app_id} {manifest.version} "
            f"(bin={manifest.bin_name}, mode={manifest.package.mode})"
        )
        return 0

    result = build_and_package(
        args.app_root.resolve(),
        args.kdk_root.resolve(),
        profile=profile,
        output_zip=args.output,
        staging_dir=args.staging_dir,
        stage_only=args.stage_only,
        byte_verified=args.byte_verified,
    )
    print(f"built: {result}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
