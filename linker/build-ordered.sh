#!/usr/bin/env sh
# Generic ARMv7l Kindle release build using rust-lld --symbol-ordering-file.
#
# Pass 1 links with an empty symbol ordering file and --Map to record exact
# post-LTO mangled symbol names (keeping crate metadata hashes identical).
# Pass 2 generates the chronological startup hot-symbol order via
# `generate_symbol_order.py` + Slint's generated `app.rs`, touches `src/main.rs`,
# and relinks with `--symbol-ordering-file` so cold-startup functions pack
# contiguously at the front of `.text`.
#
# Environment configuration:
#   KINDLE_WORK_DIR        Repository root (default: $1 or current directory)
#   KINDLE_TARGET          Rust target triple (default: armv7-unknown-linux-musleabihf)
#   KINDLE_APP_FEATURES    Comma-separated Cargo features (default: kindle)
#   KINDLE_CARGO_PROFILE   Cargo profile name (default: release)
#   CARGO_TARGET_DIR       Cargo target directory (default: ${WORK_DIR}/target)
#   KINDLE_CARGO_OFFLINE   1 to pass --offline (default: 1); 0 to omit --offline
#   KINDLE_CARGO_EXTRA_ARGS Optional extra arguments passed to cargo zigbuild (e.g. --bins)
#   KINDLE_SYMBOL_ORDERING 1 for two-pass symbol ordering (default: 1); 0 for single pass
#   KINDLE_ORDER_PROFILE   Optional path to app ordering profile JSON
#   KINDLE_TRACE_SYMBOLS   Optional path to real-device cold-start canonical symbol trace
#   KINDLE_ORDER_SCRIPT    Optional custom symbol-order generator script
#   KINDLE_RODATA_SCRIPT   Linker script (default: <kit>/linker/kindle-rodata-buckets.ld)
#   KINDLE_EXTRA_RUSTFLAGS Additional RUSTFLAGS appended to the standard set

set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
WORK_DIR="${1:-${KINDLE_WORK_DIR:-$(pwd)}}"
TARGET="${KINDLE_TARGET:-armv7-unknown-linux-musleabihf}"
FEATURES="${KINDLE_APP_FEATURES:-kindle}"
CARGO_PROFILE="${KINDLE_CARGO_PROFILE:-release}"
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${WORK_DIR}/target}"
CARGO_OFFLINE="${KINDLE_CARGO_OFFLINE:-1}"
CARGO_EXTRA_ARGS="${KINDLE_CARGO_EXTRA_ARGS:-}"
SYMBOL_ORDERING="${KINDLE_SYMBOL_ORDERING:-1}"
RODATA_SCRIPT="${KINDLE_RODATA_SCRIPT:-${SCRIPT_DIR}/kindle-rodata-buckets.ld}"
ORDER_SCRIPT="${KINDLE_ORDER_SCRIPT:-${SCRIPT_DIR}/generate_symbol_order.py}"
ORDER_PROFILE="${KINDLE_ORDER_PROFILE:-}"
TRACE_SYMBOLS="${KINDLE_TRACE_SYMBOLS:-}"

export CARGO_TARGET_DIR

PROFILE_SUBDIR="${CARGO_PROFILE}"
PROFILE_DIR="${CARGO_TARGET_DIR}/${TARGET}/${PROFILE_SUBDIR}"

run_cargo_zigbuild() {
    set -- zigbuild --locked
    if [ "${CARGO_OFFLINE}" != "0" ]; then
        set -- "$@" --offline
    fi
    if [ "${CARGO_PROFILE}" = "release" ]; then
        set -- "$@" --release
    else
        set -- "$@" --profile "${CARGO_PROFILE}"
    fi
    set -- "$@" --no-default-features --features "${FEATURES}" --target "${TARGET}"
    if [ -n "${CARGO_EXTRA_ARGS}" ]; then
        # Intentionally word-split optional extra cargo flags (e.g. "--bins").
        # shellcheck disable=SC2086
        set -- "$@" ${CARGO_EXTRA_ARGS}
    fi
    cargo "$@"
}

cd "${WORK_DIR}"

if [ "${SYMBOL_ORDERING}" = "0" ]; then
    export RUSTFLAGS="-C target-feature=+neon -C link-arg=-Wl,-T,${RODATA_SCRIPT} ${KINDLE_EXTRA_RUSTFLAGS:-}"
    run_cargo_zigbuild
    exit 0
fi

STUB_DIR="${CARGO_TARGET_DIR}/${TARGET}/musl-stubs"
MAP_FILE="${PROFILE_DIR}/kindle-lld.map"
ORDER_FILE="${PROFILE_DIR}/startup-symbol-order.txt"

mkdir -p "${STUB_DIR}" "$(dirname "${ORDER_FILE}")"
if [ ! -f "${STUB_DIR}/libdl.a" ]; then
    zig ar rcs "${STUB_DIR}/libdl.a"
fi
if [ ! -f "${STUB_DIR}/libm.a" ]; then
    zig ar rcs "${STUB_DIR}/libm.a"
fi
: > "${ORDER_FILE}"

export RUSTFLAGS="-C target-feature=+neon -C linker=rust-lld -C linker-flavor=ld.lld -C link-arg=-L${STUB_DIR} -C link-arg=-T${RODATA_SCRIPT} -C link-arg=--icf=safe -C link-arg=--symbol-ordering-file=${ORDER_FILE} -C link-arg=--no-warn-symbol-ordering -C link-arg=--Map=${MAP_FILE} ${KINDLE_EXTRA_RUSTFLAGS:-}"

run_cargo_zigbuild

APP_RS="$(find "${PROFILE_DIR}/build" -path '*/out/app.rs' 2>/dev/null | head -n 1 || true)"

set -- "${ORDER_SCRIPT}" --map "${MAP_FILE}" --output "${ORDER_FILE}"
if [ -n "${ORDER_PROFILE}" ]; then
    set -- "$@" --profile "${ORDER_PROFILE}"
    if [ -n "${APP_RS}" ]; then
        set -- "$@" --slint-app-rs "${APP_RS}"
    fi
    set -- "$@" --summary
elif [ "${ORDER_SCRIPT}" = "${SCRIPT_DIR}/generate_symbol_order.py" ]; then
    if [ -n "${APP_RS}" ]; then
        set -- "$@" --slint-app-rs "${APP_RS}"
    fi
    set -- "$@" --summary
else
    if [ -z "${APP_RS}" ]; then
        echo "error: could not locate generated app.rs" >&2
        exit 1
    fi
    set -- "$@" --app-rs "${APP_RS}"
fi
if [ -n "${TRACE_SYMBOLS}" ] && [ -f "${TRACE_SYMBOLS}" ]; then
    set -- "$@" --trace-symbols "${TRACE_SYMBOLS}"
fi
python3 "$@"

touch "${WORK_DIR}/src/main.rs"
run_cargo_zigbuild
