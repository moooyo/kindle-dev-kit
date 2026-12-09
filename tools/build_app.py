#!/usr/bin/env python3
"""Declarative Kindle app builder & packager driven by `<app>/kindle-app.toml`.

Zero external dependencies (Python 3.11+ stdlib only, uses `tomllib`).

Eliminates duplicated per-app `build-kindle.sh`, `launch.sh`, KUAL `menu.json` /
`set-profile.sh`, and custom C launchers by compiling the shared parameterized
`c/launcher/kindle_generic_launcher.c`, generating lean BusyBox-compatible KUAL
and launcher shims, and delegating bundle verification to `package_dev_bundle.py`.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tomllib

DEFAULT_TARGET = "armv7-unknown-linux-musleabihf"
VALID_PROFILES = ("scribe", "pw6", "paperwhite", "pw5", "scribe2", "scribe3", "scribe3-nofrontlight")


@dataclass(frozen=True)
class AppManifest:
    app_id: str
    display_name: str
    bin_name: str
    version: str
    description: str
    author: str
    cargo_features: tuple[str, ...]
    kual_enabled: bool
    kual_name: str
    default_app_args: tuple[str, ...]
    symbol_order_file: str | None


def load_app_manifest(manifest_path: Path) -> AppManifest:
    raw = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
    app = raw.get("app")
    if not isinstance(app, dict):
        raise ValueError(f"{manifest_path}: missing [app] table")

    def _req_str(tbl: dict, key: str) -> str:
        val = tbl.get(key)
        if not isinstance(val, str) or not val.strip():
            raise ValueError(f"{manifest_path}: missing non-empty string key '{key}'")
        return val.strip()

    app_id = _req_str(app, "id")
    display_name = _req_str(app, "name")
    bin_name = str(app.get("bin", app_id)).strip()
    version = _req_str(app, "version")
    description = str(app.get("description", display_name)).strip()
    author = str(app.get("author", "Kindle Dev Kit")).strip()

    build = raw.get("build", {})
    if not isinstance(build, dict):
        raise ValueError(f"{manifest_path}: [build] must be a table")
    features_raw = build.get("features", [])
    if not isinstance(features_raw, list) or not all(isinstance(x, str) for x in features_raw):
        raise ValueError(f"{manifest_path}: build.features must be a list of strings")
    default_args_raw = build.get("default_args", [])
    if not isinstance(default_args_raw, list) or not all(isinstance(x, str) for x in default_args_raw):
        raise ValueError(f"{manifest_path}: build.default_args must be a list of strings")
    symbol_order_file = build.get("symbol_order_file")
    if symbol_order_file is not None and not isinstance(symbol_order_file, str):
        raise ValueError(f"{manifest_path}: build.symbol_order_file must be a string")

    kual = raw.get("kual", {})
    if not isinstance(kual, dict):
        raise ValueError(f"{manifest_path}: [kual] must be a table")
    kual_enabled = bool(kual.get("enabled", True))
    kual_name = str(kual.get("name", display_name)).strip()

    return AppManifest(
        app_id=app_id,
        display_name=display_name,
        bin_name=bin_name,
        version=version,
        description=description,
        author=author,
        cargo_features=tuple(features_raw),
        kual_enabled=kual_enabled,
        kual_name=kual_name,
        default_app_args=tuple(default_args_raw),
        symbol_order_file=symbol_order_file,
    )


def render_launch_sh(manifest: AppManifest) -> str:
    app_id = manifest.app_id
    bin_name = manifest.bin_name
    launcher_name = f"{app_id}-launcher"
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
    launch_path = app_root / "launch.sh"
    launch_path.write_text(render_launch_sh(manifest), encoding="utf-8")
    launch_path.chmod(0o755)

    if manifest.kual_enabled:
        ext_dir = staging_root / "extensions" / manifest.app_id
        ext_dir.mkdir(parents=True, exist_ok=True)
        (ext_dir / "config.xml").write_text(render_kual_config_xml(manifest), encoding="utf-8")
        (ext_dir / "menu.json").write_text(render_kual_menu_json(manifest), encoding="utf-8")
        set_prof = ext_dir / "set-profile.sh"
        set_prof.write_text(render_kual_set_profile_sh(manifest), encoding="utf-8")
        set_prof.chmod(0o755)


def compile_generic_launcher(kdk_root: Path, manifest: AppManifest, out_bin: Path) -> None:
    """Cross-compile `c/launcher/kindle_generic_launcher.c` as an ARMv7 musl static ELF."""
    out_bin.parent.mkdir(parents=True, exist_ok=True)
    c_sources = [
        kdk_root / "c/hot_pages/kindle_hot_pages.c",
        kdk_root / "c/dbus_lipc/kindle_dbus.c",
        kdk_root / "c/dbus_lipc/kindle_upstart_dbus.c",
        kdk_root / "c/dbus_lipc/kindle_power_observer.c",
        kdk_root / "c/native_query/kindle_evdev_probe.c",
        kdk_root / "c/native_query/kindle_native_query.c",
        kdk_root / "c/native_query/kindle_startup_snapshot.c",
        kdk_root / "c/launcher/kindle_launcher.c",
        kdk_root / "c/launcher/kindle_ipc_sock.c",
        kdk_root / "c/launcher/kindle_display_ctl.c",
        kdk_root / "c/launcher/kindle_cover_sleep.c",
        kdk_root / "c/launcher/kindle_supervisor.c",
        kdk_root / "c/launcher/kindle_supervisor_runner.c",
        kdk_root / "c/launcher/kindle_generic_launcher.c",
    ]
    cmd = [
        "zig",
        "cc",
        "-target",
        "arm-linux-musleabihf",
        "-mcpu=cortex_a7",
        "-static",
        "-std=c11",
        "-Os",
        "-s",
        "-ffunction-sections",
        "-fdata-sections",
        "-Wl,--gc-sections",
        f'-DAPP_ID="{manifest.app_id}"',
        f'-DAPP_BIN_LEAF="{manifest.bin_name}"',
        f'-DAPP_LAUNCHER_LEAF="{manifest.app_id}-launcher"',
        f"-I{kdk_root / 'c/hot_pages'}",
        f"-I{kdk_root / 'c/dbus_lipc'}",
        f"-I{kdk_root / 'c/native_query'}",
        f"-I{kdk_root / 'c/launcher'}",
        *[str(s) for s in c_sources],
        "-o",
        str(out_bin),
    ]
    subprocess.run(cmd, check=True)


def build_and_package(
    app_root: Path,
    kdk_root: Path,
    *,
    profile: str = "release",
    output_zip: Path | None = None,
    stage_only: bool = False,
) -> Path:
    manifest_path = app_root / "kindle-app.toml"
    manifest = load_app_manifest(manifest_path)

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
    if manifest.cargo_features:
        cargo_cmd.extend(["--features", ",".join(manifest.cargo_features)])

    env = os.environ.copy()
    env.setdefault("RUSTFLAGS", "-C target-feature=+neon")
    subprocess.run(cargo_cmd, cwd=app_root, env=env, check=True)

    target_dir = app_root / "target" / DEFAULT_TARGET / profile
    built_bin = target_dir / manifest.bin_name
    if not built_bin.is_file():
        raise FileNotFoundError(f"built ARM binary missing: {built_bin}")

    staging = app_root / "target" / f"staging-{manifest.app_id}-{profile}"
    if staging.exists():
        shutil.rmtree(staging)
    app_bin_dir = staging / manifest.app_id / "app"
    app_bin_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(built_bin, app_bin_dir / manifest.bin_name)
    (app_bin_dir / manifest.bin_name).chmod(0o755)

    launcher_out = app_bin_dir / f"{manifest.app_id}-launcher"
    compile_generic_launcher(kdk_root, manifest, launcher_out)
    stage_declarative_files(manifest, staging)

    for notice in ("LICENSE", "THIRD_PARTY_NOTICES.md"):
        src = app_root / notice
        if src.is_file():
            shutil.copy2(src, staging / manifest.app_id / notice)

    if stage_only:
        return staging

    out = output_zip or (app_root / "dist" / f"{manifest.app_id}-{manifest.version}-{profile}.zip")
    out.parent.mkdir(parents=True, exist_ok=True)
    pkg_script = kdk_root / "tools" / "package_dev_bundle.py"
    pkg_cmd = [
        sys.executable,
        str(pkg_script),
        "--staging",
        str(staging),
        "--output",
        str(out),
        "--app",
        manifest.app_id,
        "--static-arm",
        f"{manifest.app_id}/app/{manifest.bin_name}",
        "--static-arm",
        f"{manifest.app_id}/app/{manifest.app_id}-launcher",
    ]
    subprocess.run(pkg_cmd, check=True)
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
    parser.add_argument("--profile", default="release", choices=("release", "release-fast"))
    parser.add_argument("--output", "-o", type=Path, default=None)
    parser.add_argument("--stage-only", action="store_true")
    parser.add_argument("--validate-manifest", action="store_true")
    args = parser.parse_args(argv)

    manifest_path = args.app_root.resolve() / "kindle-app.toml"
    manifest = load_app_manifest(manifest_path)
    if args.validate_manifest:
        print(f"kindle-app.toml OK: {manifest.app_id} {manifest.version} (bin={manifest.bin_name})")
        return 0

    result = build_and_package(
        args.app_root.resolve(),
        args.kdk_root.resolve(),
        profile=args.profile,
        output_zip=args.output,
        stage_only=args.stage_only,
    )
    print(f"built: {result}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
