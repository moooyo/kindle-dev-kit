#!/usr/bin/env sh
# Generic ARMv7l Kindle release build using rust-lld --symbol-ordering-file.
#
# Pass 1 links with an empty symbol ordering file and --Map to record exact
# post-LTO mangled symbol names (keeping crate metadata hashes identical).
# Pass 2 generates the chronological startup hot-symbol order via
# `generate_symbol_order.py`, invalidates only the linked binary artifacts
# (without mutating tracked source mtimes), and relinks with
# `--symbol-ordering-file` so cold-startup functions pack contiguously at
# the front of `.text`.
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
#   KINDLE_INSTRUMENT_TRACE 1 to build a single-pass `-fsanitize-coverage=trace-pc-guard`
#                          instrumented binary linked with `trace_order_rt.c` + LLD `--Map`
#                          for real-device chronological PC-order capture (default: 0)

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
INSTRUMENT_TRACE="${KINDLE_INSTRUMENT_TRACE:-0}"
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

if [ "${INSTRUMENT_TRACE}" = "1" ]; then
    STUB_DIR="${CARGO_TARGET_DIR}/${TARGET}/musl-stubs"
    MAP_FILE="${PROFILE_DIR}/kindle-trace-lld.map"
    TRACE_RT_SRC="${SCRIPT_DIR}/../tools/physical/trace_order_rt.c"
    TRACE_RT_OBJ="${STUB_DIR}/trace_order_rt.arm.o"
    TRACE_RT_LIB="${STUB_DIR}/libkindle_trace_rt.a"

    mkdir -p "${STUB_DIR}" "${PROFILE_DIR}"
    if [ ! -f "${STUB_DIR}/libdl.a" ]; then
        zig ar rcs "${STUB_DIR}/libdl.a"
    fi
    if [ ! -f "${STUB_DIR}/libm.a" ]; then
        zig ar rcs "${STUB_DIR}/libm.a"
    fi
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -static -std=c11 -O2 -Wall -Wextra -Werror \
        -c "${TRACE_RT_SRC}" -o "${TRACE_RT_OBJ}"
    rm -f "${TRACE_RT_LIB}"
    zig ar rcs "${TRACE_RT_LIB}" "${TRACE_RT_OBJ}"

    export RUSTFLAGS="-C target-feature=+neon -C passes=sancov-module -C llvm-args=-sanitizer-coverage-level=1 -C llvm-args=-sanitizer-coverage-trace-pc-guard -C linker=rust-lld -C linker-flavor=ld.lld -C link-arg=-L${STUB_DIR} -C link-arg=-T${RODATA_SCRIPT} -C link-arg=--whole-archive -C link-arg=${TRACE_RT_LIB} -C link-arg=--no-whole-archive -C link-arg=--Map=${MAP_FILE} ${KINDLE_EXTRA_RUSTFLAGS:-}"
    run_cargo_zigbuild
    exit 0
fi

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

set -- "${ORDER_SCRIPT}" --map "${MAP_FILE}" --output "${ORDER_FILE}"
if [ -n "${ORDER_PROFILE}" ]; then
    set -- "$@" --profile "${ORDER_PROFILE}"
fi
if [ "${ORDER_SCRIPT}" = "${SCRIPT_DIR}/generate_symbol_order.py" ]; then
    set -- "$@" --summary
fi
if [ -n "${TRACE_SYMBOLS}" ] && [ -f "${TRACE_SYMBOLS}" ]; then
    set -- "$@" --trace-symbols "${TRACE_SYMBOLS}"
fi
python3 "$@"

if [ ! -s "${ORDER_FILE}" ]; then
    exit 0
fi

# Invalidate only the final linked binary artifacts so Cargo relinks with the
# generated symbol ordering file without mutating tracked source file mtimes.
RELINK_TRIGGERED=0
for dep_file in "${PROFILE_DIR}"/*.d; do
    [ -f "${dep_file}" ] || continue
    bin_path="${dep_file%.d}"
    if [ -f "${bin_path}" ] && [ -x "${bin_path}" ]; then
        bin_name="$(basename "${bin_path}")"
        rm -f "${bin_path}"
        for dep_bin in "${PROFILE_DIR}/deps/${bin_name}"-*; do
            if [ -f "${dep_bin}" ] && [ -x "${dep_bin}" ]; then
                rm -f "${dep_bin}"
            fi
        done
        RELINK_TRIGGERED=1
    fi
done
if [ "${RELINK_TRIGGERED}" = "0" ] && [ -f "${WORK_DIR}/src/main.rs" ]; then
    touch "${WORK_DIR}/src/main.rs"
fi

run_cargo_zigbuild
