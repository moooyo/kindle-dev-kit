#!/usr/bin/env bash
# Generic two-pass ARMv7l Kindle release build using rust-lld --symbol-ordering-file.
#
# Pass 1 links with an empty symbol ordering file and --Map to record exact
# post-LTO mangled symbol names (keeping crate metadata hashes identical).
# Pass 2 generates the chronological startup hot-symbol order via
# `generate_symbol_order.py` + Slint's generated `app.rs`, touches `src/main.rs`,
# and relinks with `--symbol-ordering-file` so cold-startup functions pack
# contiguously at the front of `.text`.
#
# Environment configuration:
#   KINDLE_WORK_DIR       Repository root (default: $1 or current directory)
#   KINDLE_TARGET         Rust target triple (default: armv7-unknown-linux-musleabihf)
#   KINDLE_APP_FEATURES   Comma-separated Cargo features (default: kindle)
#   KINDLE_ORDER_PROFILE  Path to app ordering profile JSON (required unless
#                         KINDLE_ORDER_SCRIPT is provided)
#   KINDLE_ORDER_SCRIPT   Optional custom symbol-order generator script
#   KINDLE_RODATA_SCRIPT  Linker script (default: <kit>/linker/kindle-rodata-buckets.ld)
#   KINDLE_EXTRA_RUSTFLAGS Additional RUSTFLAGS appended to the standard set

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WORK_DIR="${1:-${KINDLE_WORK_DIR:-$(pwd)}}"
TARGET="${KINDLE_TARGET:-armv7-unknown-linux-musleabihf}"
FEATURES="${KINDLE_APP_FEATURES:-kindle}"
RODATA_SCRIPT="${KINDLE_RODATA_SCRIPT:-${SCRIPT_DIR}/kindle-rodata-buckets.ld}"
ORDER_SCRIPT="${KINDLE_ORDER_SCRIPT:-${SCRIPT_DIR}/generate_symbol_order.py}"
ORDER_PROFILE="${KINDLE_ORDER_PROFILE:-}"

STUB_DIR="${WORK_DIR}/target/${TARGET}/musl-stubs"
MAP_FILE="${WORK_DIR}/target/${TARGET}/release/kindle-lld.map"
ORDER_FILE="${WORK_DIR}/target/${TARGET}/release/startup-symbol-order.txt"

mkdir -p "${STUB_DIR}" "$(dirname "${ORDER_FILE}")"
if [ ! -f "${STUB_DIR}/libdl.a" ]; then
    zig ar rcs "${STUB_DIR}/libdl.a"
fi
: > "${ORDER_FILE}"

export RUSTFLAGS="-C target-feature=+neon -C linker=rust-lld -C linker-flavor=ld.lld -C link-arg=-L${STUB_DIR} -C link-arg=-T${RODATA_SCRIPT} -C link-arg=--symbol-ordering-file=${ORDER_FILE} -C link-arg=--no-warn-symbol-ordering -C link-arg=--Map=${MAP_FILE} ${KINDLE_EXTRA_RUSTFLAGS:-}"

cd "${WORK_DIR}"
cargo zigbuild --offline --locked --release \
    --no-default-features --features "${FEATURES}" \
    --target "${TARGET}"

APP_RS="$(find "${WORK_DIR}/target/${TARGET}/release/build" -path '*/out/app.rs' | head -n 1 || true)"

if [ -n "${ORDER_PROFILE}" ]; then
    EXTRA_APP_RS=()
    if [ -n "${APP_RS}" ]; then
        EXTRA_APP_RS=(--slint-app-rs "${APP_RS}")
    fi
    python3 "${ORDER_SCRIPT}" \
        --map "${MAP_FILE}" \
        --profile "${ORDER_PROFILE}" \
        "${EXTRA_APP_RS[@]}" \
        --output "${ORDER_FILE}" \
        --summary
else
    if [ -z "${APP_RS}" ]; then
        echo "error: could not locate generated app.rs" >&2
        exit 1
    fi
    python3 "${ORDER_SCRIPT}" \
        --app-rs "${APP_RS}" \
        --map "${MAP_FILE}" \
        --output "${ORDER_FILE}"
fi

touch "${WORK_DIR}/src/main.rs"
cargo zigbuild --offline --locked --release \
    --no-default-features --features "${FEATURES}" \
    --target "${TARGET}"
