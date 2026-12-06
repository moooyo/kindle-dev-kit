#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
FEATURES=()
ARM_ASM=0
PASS_ARGS=()

while [ $# -gt 0 ]; do
    case "$1" in
        --c-neon)
            FEATURES=(--features c-neon)
            shift
            ;;
        --arm-asm)
            ARM_ASM=1
            shift
            ;;
        --)
            shift
            PASS_ARGS+=("$@")
            break
            ;;
        *)
            PASS_ARGS+=("$1")
            shift
            ;;
    esac
done

CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-10}" \
    cargo run --release --manifest-path "$ROOT/Cargo.toml" \
    -p kindle-bench "${FEATURES[@]}" -- "${PASS_ARGS[@]}"

if [ "$ARM_ASM" -eq 1 ]; then
    if ! command -v zig >/dev/null 2>&1; then
        echo "warning: zig not found; skipping ARMv7 NEON assembly audit" >&2
        exit 0
    fi
    TMP_ASM="$(mktemp -d "${TMPDIR:-/tmp}/kindle-bench-asm.XXXXXX")"
    trap 'rm -rf "$TMP_ASM"' EXIT
    zig cc -target arm-linux-musleabihf -mcpu=cortex_a7 -mfpu=neon -O2 -S \
        "$ROOT/c/imaging_neon/kindle_imaging_neon.c" \
        -o "$TMP_ASM/imaging_neon.s"
    echo ""
    echo "==> ARMv7 Cortex-A7 NEON codegen check (c/imaging_neon/kindle_imaging_neon.c)"
    for fn in \
        kindle_neon_rgb8_luma_rec709 \
        kindle_neon_vert_q15_to_q7_strided \
        kindle_neon_pack4_u16 \
        kindle_neon_horiz_q15_4rows
    do
        body="$(awk "/^${fn}:/,/^\t\.size\t${fn}/" "$TMP_ASM/imaging_neon.s")"
        vmov_cnt="$(printf '%s\n' "$body" | grep -cE '\bvmov(\.|[[:space:]]|$)' || true)"
        vst1_byte_cnt="$(printf '%s\n' "$body" | grep -cE 'vst1\.8[[:space:]]+\{d[0-9]+\[[0-9]+\]\}' || true)"
        insn_cnt="$(printf '%s\n' "$body" | grep -cE '^[[:space:]]+[a-z]' || true)"
        printf '  %-38s insns=%3d  vmov=%2d  scalar_vst1_8=%2d\n' \
            "$fn" "$insn_cnt" "$vmov_cnt" "$vst1_byte_cnt"
    done
fi
