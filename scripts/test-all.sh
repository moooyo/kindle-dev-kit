#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMP_BIN="$(mktemp -d "${TMPDIR:-/tmp}/kindle-dev-kit-test.XXXXXX")"
trap 'rm -rf "$TMP_BIN"' EXIT

CC_BIN="${CC:-cc}"
CFLAGS=(-std=c11 -O2 -Wall -Wextra -Werror)

echo "==> Repository invariant lint"
python3 "$ROOT/tools/repo_lint.py"

echo "==> Schema-first KIPC v2 wire codegen drift check"
python3 "$ROOT/tools/gen_kipc.py" --check

echo "==> Python tool tests"
python3 -m unittest discover -s "$ROOT/tools/tests" -v

echo "==> Linker tool tests"
python3 -m unittest discover -s "$ROOT/linker/tests" -v

echo "==> C hot_pages host tests"
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/hot_pages/kindle_hot_pages.c" \
    "$ROOT/c/hot_pages/tests/test_hot_pages.c" \
    -o "$TMP_BIN/test_hot_pages"
"$TMP_BIN/test_hot_pages"

echo "==> C imaging_neon host parity tests"
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/imaging_neon/kindle_imaging_neon.c" \
    "$ROOT/c/imaging_neon/tests/test_imaging_neon.c" \
    -lm -o "$TMP_BIN/test_imaging_neon"
"$TMP_BIN/test_imaging_neon"

echo "==> C launcher primitives host tests"
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/launcher/kindle_launcher.c" \
    "$ROOT/c/launcher/tests/test_launcher.c" \
    -o "$TMP_BIN/test_launcher"
"$TMP_BIN/test_launcher"

echo "==> C launcher supervisor host tests"
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/hot_pages/kindle_hot_pages.c" \
    "$ROOT/c/launcher/kindle_launcher.c" \
    "$ROOT/c/launcher/kindle_supervisor.c" \
    "$ROOT/c/launcher/tests/test_supervisor.c" \
    -o "$TMP_BIN/test_supervisor"
"$TMP_BIN/test_supervisor"

echo "==> C launcher IPC socket host tests"
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/launcher/kindle_ipc_sock.c" \
    "$ROOT/c/launcher/tests/test_ipc_sock.c" \
    -o "$TMP_BIN/test_ipc_sock"
"$TMP_BIN/test_ipc_sock"

echo "==> C launcher display_ctl + cover_sleep host tests"
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/dbus_lipc/kindle_dbus.c" \
    "$ROOT/c/dbus_lipc/kindle_upstart_dbus.c" \
    "$ROOT/c/launcher/kindle_launcher.c" \
    "$ROOT/c/launcher/kindle_display_ctl.c" \
    "$ROOT/c/launcher/tests/test_display_ctl.c" \
    -o "$TMP_BIN/test_display_ctl"
"$TMP_BIN/test_display_ctl"
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/dbus_lipc/kindle_dbus.c" \
    "$ROOT/c/dbus_lipc/kindle_upstart_dbus.c" \
    "$ROOT/c/launcher/kindle_launcher.c" \
    "$ROOT/c/launcher/kindle_display_ctl.c" \
    "$ROOT/c/launcher/kindle_cover_sleep.c" \
    "$ROOT/c/launcher/tests/test_cover_sleep.c" \
    -o "$TMP_BIN/test_cover_sleep"
"$TMP_BIN/test_cover_sleep"

echo "==> C unified supervisor_runner host + mock D-Bus integration tests"
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/hot_pages/kindle_hot_pages.c" \
    "$ROOT/c/dbus_lipc/kindle_dbus.c" \
    "$ROOT/c/dbus_lipc/kindle_upstart_dbus.c" \
    "$ROOT/c/dbus_lipc/kindle_power_observer.c" \
    "$ROOT/c/native_query/kindle_evdev_probe.c" \
    "$ROOT/c/native_query/kindle_native_query.c" \
    "$ROOT/c/native_query/kindle_startup_snapshot.c" \
    "$ROOT/c/launcher/kindle_launcher.c" \
    "$ROOT/c/launcher/kindle_ipc_sock.c" \
    "$ROOT/c/launcher/kindle_display_ctl.c" \
    "$ROOT/c/launcher/kindle_cover_sleep.c" \
    "$ROOT/c/launcher/kindle_supervisor.c" \
    "$ROOT/c/launcher/kindle_supervisor_runner.c" \
    "$ROOT/c/launcher/tests/test_supervisor_runner_cli.c" \
    -o "$TMP_BIN/test_supervisor_runner_cli"
KINDLE_SUP_RUNNER_TEST_CLI="$TMP_BIN/test_supervisor_runner_cli" \
    python3 -m unittest "$ROOT/c/launcher/tests/test_supervisor_runner.py" -v

echo "==> Starter app template C launcher host compile + POSIX launch.sh check"
"$CC_BIN" "${CFLAGS[@]}" \
    -I "$ROOT/c/launcher" \
    "$ROOT/c/hot_pages/kindle_hot_pages.c" \
    "$ROOT/c/dbus_lipc/kindle_dbus.c" \
    "$ROOT/c/dbus_lipc/kindle_upstart_dbus.c" \
    "$ROOT/c/dbus_lipc/kindle_power_observer.c" \
    "$ROOT/c/native_query/kindle_evdev_probe.c" \
    "$ROOT/c/native_query/kindle_native_query.c" \
    "$ROOT/c/native_query/kindle_startup_snapshot.c" \
    "$ROOT/c/launcher/kindle_launcher.c" \
    "$ROOT/c/launcher/kindle_ipc_sock.c" \
    "$ROOT/c/launcher/kindle_display_ctl.c" \
    "$ROOT/c/launcher/kindle_cover_sleep.c" \
    "$ROOT/c/launcher/kindle_supervisor.c" \
    "$ROOT/c/launcher/kindle_supervisor_runner.c" \
    "$ROOT/templates/new-kindle-app/packaging/kindle/app_launcher.c" \
    -o "$TMP_BIN/starter_app_launcher"
sh -n "$ROOT/templates/new-kindle-app/packaging/kindle/launch.sh"

echo "==> Generic C launcher host compile + execv argv[0] verification"
"$CC_BIN" "${CFLAGS[@]}" \
    -I "$ROOT/c/launcher" \
    -I "$ROOT/c/kindled" \
    -DAPP_ID=\"testapp\" \
    -DAPP_BIN_LEAF=\"testapp\" \
    -DAPP_LAUNCHER_LEAF=\"testapp-launcher\" \
    "$ROOT/c/hot_pages/kindle_hot_pages.c" \
    "$ROOT/c/dbus_lipc/kindle_dbus.c" \
    "$ROOT/c/dbus_lipc/kindle_upstart_dbus.c" \
    "$ROOT/c/dbus_lipc/kindle_power_observer.c" \
    "$ROOT/c/native_query/kindle_evdev_probe.c" \
    "$ROOT/c/native_query/kindle_native_query.c" \
    "$ROOT/c/native_query/kindle_startup_snapshot.c" \
    "$ROOT/c/launcher/kindle_launcher.c" \
    "$ROOT/c/launcher/kindle_ipc_sock.c" \
    "$ROOT/c/launcher/kindle_display_ctl.c" \
    "$ROOT/c/launcher/kindle_cover_sleep.c" \
    "$ROOT/c/launcher/kindle_supervisor.c" \
    "$ROOT/c/launcher/kindle_supervisor_runner.c" \
    "$ROOT/c/launcher/kindle_generic_launcher.c" \
    -o "$TMP_BIN/generic_app_launcher"
mkdir -p "$TMP_BIN/fakeapp/app" "$TMP_BIN/fakeapp/data" "$TMP_BIN/fakecache"
cat > "$TMP_BIN/fakeapp/app/testapp" <<'EOF'
#!/bin/sh
sleep 0.2
printf '%s|%s|%s|%s\n' "$0" "${1:-}" "${2:-}" "${3:-}" > "$TESTAPP_ARGV_OUT"
exit 0
EOF
chmod +x "$TMP_BIN/fakeapp/app/testapp"
TESTAPP_ARGV_OUT="$TMP_BIN/argv_out.txt" \
    KINDLED_SOCKET="$TMP_BIN/nonexistent-kindled.sock" \
    "$TMP_BIN/generic_app_launcher" \
    --app-dir "$TMP_BIN/fakeapp" \
    --cache-dir "$TMP_BIN/fakecache" \
    --lock-dir "$TMP_BIN/fake.lock" \
    --no-cover-sleep \
    --no-wait-display-ready \
    --library
grep -Fq "|--kindle|--data-dir|$TMP_BIN/fakeapp/data" "$TMP_BIN/argv_out.txt"

echo "==> POSIX shell launcher library tests"
sh "$ROOT/sh/tests/test_launcher_lib.sh"

echo "==> POSIX shell cross-build prelude tests"
sh "$ROOT/sh/tests/test_cross_build_lib.sh"

echo "==> C catalog_client mock HTTP + dlopen + sha256 tests"
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/catalog_client/kindle_entry_sha256.c" \
    "$ROOT/c/catalog_client/tests/test_entry_sha256.c" \
    -o "$TMP_BIN/test_entry_sha256"
"$TMP_BIN/test_entry_sha256"
python3 -m unittest "$ROOT/c/catalog_client/tests/test_catalog_client.py" -v

echo "==> C dbus_lipc host + mock D-Bus tests"
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/dbus_lipc/kindle_dbus.c" \
    "$ROOT/c/dbus_lipc/tests/test_dbus_cli.c" \
    -o "$TMP_BIN/test_dbus_cli"
KINDLE_DBUS_TEST_CLI="$TMP_BIN/test_dbus_cli" \
    python3 -m unittest "$ROOT/c/dbus_lipc/tests/test_dbus_lipc.py" -v
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/dbus_lipc/kindle_dbus.c" \
    "$ROOT/c/dbus_lipc/kindle_power_observer.c" \
    "$ROOT/c/dbus_lipc/tests/test_power_observer_cli.c" \
    -o "$TMP_BIN/test_power_observer_cli"
KINDLE_POWER_OBS_TEST_CLI="$TMP_BIN/test_power_observer_cli" \
    python3 -m unittest "$ROOT/c/dbus_lipc/tests/test_power_observer.py" -v
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/dbus_lipc/kindle_dbus.c" \
    "$ROOT/c/dbus_lipc/kindle_upstart_dbus.c" \
    "$ROOT/c/dbus_lipc/tests/test_upstart_dbus_cli.c" \
    -o "$TMP_BIN/test_upstart_dbus_cli"
KINDLE_UPSTART_TEST_CLI="$TMP_BIN/test_upstart_dbus_cli" \
    python3 -m unittest "$ROOT/c/dbus_lipc/tests/test_upstart_dbus.py" -v

echo "==> C trace_order_rt host compile check"
"$CC_BIN" "${CFLAGS[@]}" \
    -c "$ROOT/tools/physical/trace_order_rt.c" \
    -o "$TMP_BIN/trace_order_rt.o"

echo "==> C native_query host + mock D-Bus tests"
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/dbus_lipc/kindle_dbus.c" \
    "$ROOT/c/native_query/kindle_native_query.c" \
    "$ROOT/c/native_query/tests/test_native_query_cli.c" \
    -o "$TMP_BIN/test_native_query_cli"
KINDLE_NQ_TEST_CLI="$TMP_BIN/test_native_query_cli" \
    python3 -m unittest "$ROOT/c/native_query/tests/test_native_query.py" -v

echo "==> C native_query evdev probe host tests"
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/native_query/kindle_evdev_probe.c" \
    "$ROOT/c/native_query/tests/test_evdev_probe.c" \
    -o "$TMP_BIN/test_evdev_probe"
"$TMP_BIN/test_evdev_probe"

echo "==> C native_query startup snapshot host + mock D-Bus tests"
python3 -m unittest "$ROOT/c/native_query/tests/test_startup_snapshot.py" -v

echo "==> Rust workspace tests (kindle-bench + kindle-diag + kindle-eink-ui + kindle-fonts + kindle-hot-pages + kindle-hw + kindle-imaging + kindle-ime + kindle-local-import + kindle-text-layout)"
CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-10}" cargo test --workspace --manifest-path "$ROOT/Cargo.toml"

echo "==> Rust kindle-imaging c-neon + jpeg-luma + png-luma + turbo-jpeg FFI parity tests"
CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-10}" cargo test -p kindle-imaging --features c-neon,jpeg-luma,png-luma,turbo-jpeg --manifest-path "$ROOT/Cargo.toml"

echo "==> C kindled resident daemon host tests"
"$CC_BIN" "${CFLAGS[@]}" \
    "$ROOT/c/kindled/kindled.c" \
    -o "$TMP_BIN/kindled"
"$CC_BIN" "${CFLAGS[@]}" \
    -I "$ROOT/c/kindled" \
    "$ROOT/c/kindled/tests/test_kindled.c" \
    -o "$TMP_BIN/test_kindled"
"$TMP_BIN/test_kindled" "$TMP_BIN/kindled"
python3 "$ROOT/c/kindled/tests/test_kindled_dbus.py" "$TMP_BIN/kindled"

echo "==> Rust kindle-eink-ui zero-skrifa feature check"
CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-10}" cargo test -p kindle-eink-ui --no-default-features --manifest-path "$ROOT/Cargo.toml"

echo "==> Rust starter app template cargo check"
STARTER_TMP="$TMP_BIN/starter-app-check"
mkdir -p "$STARTER_TMP/src"
cp "$ROOT/templates/new-kindle-app/src/main.rs" "$STARTER_TMP/src/main.rs"
python3 - "$ROOT" "$STARTER_TMP/Cargo.toml" <<'PY'
from pathlib import Path
import sys

root = Path(sys.argv[1]).resolve()
out_manifest = Path(sys.argv[2])
raw = (root / "templates/new-kindle-app/Cargo.toml.example").read_text(encoding="utf-8")
rewritten = raw.replace("third_party/kindle-dev-kit/", f"{root}/")
out_manifest.write_text(rewritten, encoding="utf-8")
PY
if [ -f "$ROOT/Cargo.lock" ]; then
    cp "$ROOT/Cargo.lock" "$STARTER_TMP/Cargo.lock"
fi
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}" \
CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-10}" \
    cargo check --manifest-path "$STARTER_TMP/Cargo.toml"

if command -v zig >/dev/null 2>&1; then
    echo "==> ARMv7 musl static cross-compile check (C libraries)"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -c "$ROOT/c/hot_pages/kindle_hot_pages.c" -o "$TMP_BIN/kindle_hot_pages.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -mfpu=neon -static "${CFLAGS[@]}" \
        -c "$ROOT/c/imaging_neon/kindle_imaging_neon.c" -o "$TMP_BIN/kindle_imaging_neon.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -c "$ROOT/c/launcher/kindle_launcher.c" -o "$TMP_BIN/kindle_launcher.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -c "$ROOT/c/launcher/kindle_supervisor.c" -o "$TMP_BIN/kindle_supervisor.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -c "$ROOT/c/launcher/kindle_display_ctl.c" -o "$TMP_BIN/kindle_display_ctl.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -c "$ROOT/c/launcher/kindle_cover_sleep.c" -o "$TMP_BIN/kindle_cover_sleep.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -c "$ROOT/c/dbus_lipc/kindle_dbus.c" -o "$TMP_BIN/kindle_dbus.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -c "$ROOT/c/dbus_lipc/kindle_power_observer.c" -o "$TMP_BIN/kindle_power_observer.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        "$TMP_BIN/kindle_dbus.arm.o" "$TMP_BIN/kindle_power_observer.arm.o" \
        "$ROOT/c/dbus_lipc/tests/test_power_observer_cli.c" \
        -o "$TMP_BIN/test_power_observer_cli.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-static "$TMP_BIN/test_power_observer_cli.arm"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -c "$ROOT/c/native_query/kindle_native_query.c" -o "$TMP_BIN/kindle_native_query.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -c "$ROOT/c/native_query/kindle_evdev_probe.c" -o "$TMP_BIN/kindle_evdev_probe.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -I "$ROOT/c/dbus_lipc" -I "$ROOT/c/native_query" \
        -c "$ROOT/c/native_query/kindle_startup_snapshot.c" -o "$TMP_BIN/kindle_startup_snapshot.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        "$TMP_BIN/kindle_dbus.arm.o" "$TMP_BIN/kindle_native_query.arm.o" \
        "$TMP_BIN/kindle_evdev_probe.arm.o" "$TMP_BIN/kindle_startup_snapshot.arm.o" \
        -I "$ROOT/c/dbus_lipc" -I "$ROOT/c/native_query" \
        "$ROOT/c/native_query/tests/test_startup_snapshot_cli.c" \
        -o "$TMP_BIN/test_startup_snapshot_cli.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-static "$TMP_BIN/test_startup_snapshot_cli.arm"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        "$TMP_BIN/kindle_dbus.arm.o" "$TMP_BIN/kindle_native_query.arm.o" \
        "$ROOT/c/native_query/tests/test_native_query_cli.c" \
        -o "$TMP_BIN/test_native_query_cli.arm"
    echo "ARMv7 musl static link OK: $(ls -lh "$TMP_BIN/test_native_query_cli.arm" | awk '{print $5}')"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -c "$ROOT/c/dbus_lipc/kindle_upstart_dbus.c" -o "$TMP_BIN/kindle_upstart_dbus.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -c "$ROOT/c/launcher/kindle_ipc_sock.c" -o "$TMP_BIN/kindle_ipc_sock.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -c "$ROOT/c/launcher/kindle_supervisor_runner.c" -o "$TMP_BIN/kindle_supervisor_runner.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        "$TMP_BIN/kindle_hot_pages.arm.o" \
        "$TMP_BIN/kindle_dbus.arm.o" "$TMP_BIN/kindle_upstart_dbus.arm.o" \
        "$TMP_BIN/kindle_power_observer.arm.o" \
        "$TMP_BIN/kindle_evdev_probe.arm.o" "$TMP_BIN/kindle_native_query.arm.o" \
        "$TMP_BIN/kindle_startup_snapshot.arm.o" \
        "$TMP_BIN/kindle_launcher.arm.o" "$TMP_BIN/kindle_ipc_sock.arm.o" \
        "$TMP_BIN/kindle_display_ctl.arm.o" \
        "$TMP_BIN/kindle_cover_sleep.arm.o" "$TMP_BIN/kindle_supervisor.arm.o" \
        "$TMP_BIN/kindle_supervisor_runner.arm.o" \
        "$ROOT/c/launcher/tests/test_supervisor_runner_cli.c" \
        -o "$TMP_BIN/test_supervisor_runner_cli.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-static "$TMP_BIN/test_supervisor_runner_cli.arm"
    echo "ARMv7 musl static supervisor_runner link + ELF check OK: $(ls -lh "$TMP_BIN/test_supervisor_runner_cli.arm" | awk '{print $5}')"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -I "$ROOT/c/launcher" \
        "$TMP_BIN/kindle_hot_pages.arm.o" \
        "$TMP_BIN/kindle_dbus.arm.o" "$TMP_BIN/kindle_upstart_dbus.arm.o" \
        "$TMP_BIN/kindle_power_observer.arm.o" \
        "$TMP_BIN/kindle_evdev_probe.arm.o" "$TMP_BIN/kindle_native_query.arm.o" \
        "$TMP_BIN/kindle_startup_snapshot.arm.o" \
        "$TMP_BIN/kindle_launcher.arm.o" "$TMP_BIN/kindle_ipc_sock.arm.o" \
        "$TMP_BIN/kindle_display_ctl.arm.o" \
        "$TMP_BIN/kindle_cover_sleep.arm.o" "$TMP_BIN/kindle_supervisor.arm.o" \
        "$TMP_BIN/kindle_supervisor_runner.arm.o" \
        "$ROOT/templates/new-kindle-app/packaging/kindle/app_launcher.c" \
        -o "$TMP_BIN/starter_app_launcher.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-static "$TMP_BIN/starter_app_launcher.arm"
    echo "ARMv7 musl static starter app_launcher link + ELF check OK: $(ls -lh "$TMP_BIN/starter_app_launcher.arm" | awk '{print $5}')"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -I "$ROOT/c/launcher" \
        "$TMP_BIN/kindle_hot_pages.arm.o" \
        "$TMP_BIN/kindle_dbus.arm.o" "$TMP_BIN/kindle_upstart_dbus.arm.o" \
        "$TMP_BIN/kindle_power_observer.arm.o" \
        "$TMP_BIN/kindle_evdev_probe.arm.o" "$TMP_BIN/kindle_native_query.arm.o" \
        "$TMP_BIN/kindle_startup_snapshot.arm.o" \
        "$TMP_BIN/kindle_launcher.arm.o" "$TMP_BIN/kindle_ipc_sock.arm.o" \
        "$TMP_BIN/kindle_display_ctl.arm.o" \
        "$TMP_BIN/kindle_cover_sleep.arm.o" "$TMP_BIN/kindle_supervisor.arm.o" \
        "$TMP_BIN/kindle_supervisor_runner.arm.o" \
        "$ROOT/c/launcher/kindle_generic_launcher.c" \
        -o "$TMP_BIN/kindle_generic_launcher.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-static "$TMP_BIN/kindle_generic_launcher.arm"
    echo "ARMv7 musl static kindle_generic_launcher link + ELF check OK: $(ls -lh "$TMP_BIN/kindle_generic_launcher.arm" | awk '{print $5}')"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static -Os -s -ffunction-sections -fdata-sections -Wl,--gc-sections "${CFLAGS[@]}" \
        "$ROOT/c/kindled/kindled.c" \
        -o "$TMP_BIN/kindled.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-static "$TMP_BIN/kindled.arm"
    echo "ARMv7 musl static kindled link + ELF check OK: $(ls -lh "$TMP_BIN/kindled.arm" | awk '{print $5}')"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -mfpu=neon -static -UNDEBUG "${CFLAGS[@]}" \
        "$ROOT/c/imaging_neon/kindle_imaging_neon.c" \
        "$ROOT/c/imaging_neon/tests/test_imaging_neon.c" \
        -lm -o "$TMP_BIN/test_imaging_neon.arm"
    QEMU_ARM="$(command -v qemu-arm || true)"
    if [ -z "$QEMU_ARM" ] && [ -x /opt/kindle-toolchain/ubuntu/usr/bin/qemu-arm ]; then
        QEMU_ARM=/opt/kindle-toolchain/ubuntu/usr/bin/qemu-arm
    fi
    if [ -n "$QEMU_ARM" ]; then
        echo "==> QEMU ARMv7 NEON parity tests ($QEMU_ARM)"
        "$QEMU_ARM" "$TMP_BIN/test_imaging_neon.arm"
    elif [ "${KINDLE_REQUIRE_QEMU:-0}" = "1" ]; then
        echo "ERROR: KINDLE_REQUIRE_QEMU=1 but qemu-arm not found" >&2
        exit 1
    fi
    zig cc -target arm-linux-gnueabihf.2.4 -mcpu=cortex_a8 -mfpu=vfpv3-d16 -mfloat-abi=hard \
        "${CFLAGS[@]}" -fPIE -pie \
        '-DKINDLE_CATALOG_DOCUMENT_PATH="/mnt/us/documents/Sample.sh"' \
        "$ROOT/c/catalog_client/kindle_catalog_client.c" \
        -ldl -lrt -o "$TMP_BIN/kindle_catalog_client.arm"
    zig cc -target arm-linux-gnueabihf.2.4 -mcpu=cortex_a8 -mfpu=vfpv3-d16 -mfloat-abi=hard \
        "${CFLAGS[@]}" -fPIE -pie \
        "$ROOT/c/launcher/kindle_frame_guard.c" \
        -ldl -lrt -o "$TMP_BIN/kindle_frame_guard.arm"
    zig cc -target arm-linux-gnueabihf.2.4 -mcpu=cortex_a8 -mfpu=vfpv3-d16 -mfloat-abi=hard \
        "${CFLAGS[@]}" -fPIE -pie \
        "$ROOT/c/catalog_client/kindle_entry_dispatch.c" \
        "$ROOT/c/catalog_client/kindle_entry_sha256.c" \
        -lrt -o "$TMP_BIN/kindle_entry_dispatch.arm"
    zig cc -target arm-linux-gnueabihf.2.4 -mcpu=cortex_a8 -mfpu=vfpv3-d16 -mfloat-abi=hard \
        "${CFLAGS[@]}" -shared -fPIC \
        "$ROOT/c/catalog_client/kindle_entry_hooks.c" \
        -ldl -lrt -o "$TMP_BIN/kindle_entry_hooks.arm.so"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        "$ROOT/tools/emulator/firmware_touch_probe.c" \
        -o "$TMP_BIN/firmware_touch_probe.arm"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        "$ROOT/tools/physical/physical_framebuffer.c" \
        -o "$TMP_BIN/physical_framebuffer.arm"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        "$ROOT/tools/physical/mincore_dump.c" \
        -o "$TMP_BIN/mincore_dump.arm"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        "$ROOT/tools/physical/emr_stylus_probe.c" \
        -o "$TMP_BIN/emr_stylus_probe.arm"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        -c "$ROOT/tools/physical/trace_order_rt.c" \
        -o "$TMP_BIN/trace_order_rt.arm.o"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        "$TMP_BIN/kindle_ipc_sock.arm.o" \
        "$ROOT/c/launcher/tests/test_ipc_sock.c" \
        -o "$TMP_BIN/test_ipc_sock.arm"
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static "${CFLAGS[@]}" \
        "$TMP_BIN/kindle_dbus.arm.o" \
        "$TMP_BIN/kindle_upstart_dbus.arm.o" \
        "$ROOT/c/dbus_lipc/tests/test_upstart_dbus_cli.c" \
        -o "$TMP_BIN/test_upstart_dbus_cli.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-static "$TMP_BIN/test_ipc_sock.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-static "$TMP_BIN/test_upstart_dbus_cli.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-static "$TMP_BIN/firmware_touch_probe.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-static "$TMP_BIN/physical_framebuffer.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-static "$TMP_BIN/mincore_dump.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-static "$TMP_BIN/emr_stylus_probe.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-static "$TMP_BIN/test_native_query_cli.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-dynamic "$TMP_BIN/kindle_catalog_client.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-dynamic "$TMP_BIN/kindle_frame_guard.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float --require-dynamic "$TMP_BIN/kindle_entry_dispatch.arm"
    python3 "$ROOT/tools/arm_elf_check.py" --require-hard-float "$TMP_BIN/kindle_entry_hooks.arm.so"
    echo "ARMv7 glibc catalog_client + frame_guard + native_catalog_entry link + ELF check OK: $(ls -lh "$TMP_BIN/kindle_catalog_client.arm" | awk '{print $5}')"
fi

echo "==> All kindle-dev-kit tests passed"
