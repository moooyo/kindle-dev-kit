#!/bin/sh
set -eu

ROOT=$(CDPATH= cd "$(dirname "$0")/../.." && pwd)
. "$ROOT/sh/kindle-cross-build-lib.sh"

TMP=$(mktemp -d "${TMPDIR:-/tmp}/kindle-cross-build-test.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

[ "$KINDLE_RUST_TARGET" = "armv7-unknown-linux-musleabihf" ]
[ "$(CARGO_BUILD_JOBS= kindle_cargo_build_jobs)" = "10" ]
[ "$(CARGO_BUILD_JOBS=4 kindle_cargo_build_jobs)" = "4" ]
[ "$(KINDLE_CARGO_PROFILE= kindle_cargo_profile)" = "release" ]
[ "$(KINDLE_CARGO_PROFILE=release-fast kindle_cargo_profile)" = "release-fast" ]
[ "$(kindle_cargo_profile release-fast)" = "release-fast" ]
if kindle_cargo_profile invalid-profile 2>/dev/null; then
    echo "FAIL: invalid Kindle Cargo profile unexpectedly succeeded" >&2
    exit 1
fi

KINDLE_OFFICIAL_BUNDLE=1 kindle_guard_official_bundle release
KINDLE_OFFICIAL_BUNDLE=0 kindle_guard_official_bundle release-fast
_guard_rc=0
(KINDLE_OFFICIAL_BUNDLE=1 kindle_guard_official_bundle release-fast 2>/dev/null) || _guard_rc=$?
[ "$_guard_rc" -eq 64 ]

kindle_write_build_profile_marker "$TMP/marked-stage" release-fast
[ "$(cat "$TMP/marked-stage/.kindle-build-profile")" = "release-fast" ]
kindle_write_build_profile_marker "$TMP/marked-stage" release
[ "$(cat "$TMP/marked-stage/.kindle-build-profile")" = "release" ]

mkdir -p "$TMP/real-parent"
ln -s "$TMP/real-parent" "$TMP/sym-parent"
if kindle_write_build_profile_marker "$TMP/sym-parent/nested-stage" release 2>/dev/null; then
    echo "FAIL: symlinked ancestor directory unexpectedly accepted" >&2
    exit 1
fi
[ ! -e "$TMP/real-parent/nested-stage" ]

KINDLE_OFFICIAL_BUNDLE=1 kindle_prepare_stage_dir "$TMP/official-stage" release
[ "$(cat "$TMP/official-stage/.kindle-build-profile")" = "release" ]
KINDLE_OFFICIAL_BUNDLE=0 kindle_prepare_stage_dir "$TMP/dev/kindle-fast" release-fast
[ "$(cat "$TMP/dev/kindle-fast/.kindle-build-profile")" = "release-fast" ]

_prep_rc=0
(KINDLE_OFFICIAL_BUNDLE=1 kindle_prepare_stage_dir "$TMP/official-bad-prof" release-fast 2>/dev/null) || _prep_rc=$?
[ "$_prep_rc" -eq 64 ]
[ ! -e "$TMP/official-bad-prof" ]

_prep_rc=0
(KINDLE_OFFICIAL_BUNDLE=1 kindle_prepare_stage_dir "$TMP/official/kindle-fast" release 2>/dev/null) || _prep_rc=$?
[ "$_prep_rc" -eq 64 ]
[ ! -e "$TMP/official/kindle-fast" ]

_prep_rc=0
(KINDLE_OFFICIAL_BUNDLE=1 kindle_prepare_stage_dir "$TMP/official/release-fast-out" release 2>/dev/null) || _prep_rc=$?
[ "$_prep_rc" -eq 64 ]
[ ! -e "$TMP/official/release-fast-out" ]

if kindle_prepare_stage_dir "$TMP/sym-parent/stage" release 2>/dev/null; then
    echo "FAIL: kindle_prepare_stage_dir accepted symlink ancestor" >&2
    exit 1
fi
[ ! -e "$TMP/real-parent/stage" ]

kindle_require_cmd sh
if kindle_require_cmd __definitely_missing_kindle_cmd__ 2>/dev/null; then
    echo "FAIL: missing command unexpectedly succeeded" >&2
    exit 1
fi

printf '#!/bin/sh\nexit 0\n' >"$TMP/fake-zig"
chmod 0755 "$TMP/fake-zig"
mkdir -p "$TMP/zigdir"
cp "$TMP/fake-zig" "$TMP/zigdir/zig"
FOUND_ZIG=$(ZIG_BIN_DIR="$TMP/zigdir" kindle_find_zig)
[ "$FOUND_ZIG" = "$TMP/zigdir/zig" ]

printf 'bin-bytes' >"$TMP/src-bin"
kindle_stage_binary "$TMP/src-bin" "$TMP/stage/app/demo"
[ -x "$TMP/stage/app/demo" ]
[ "$(cat "$TMP/stage/app/demo")" = "bin-bytes" ]

ln -s "$TMP/src-bin" "$TMP/sym-bin"
if kindle_stage_binary "$TMP/sym-bin" "$TMP/stage/app/bad" 2>/dev/null; then
    echo "FAIL: symlink binary unexpectedly staged" >&2
    exit 1
fi

kindle_stage_notices "$ROOT" "$TMP/stage/licenses/kindle-dev-kit"
[ -f "$TMP/stage/licenses/kindle-dev-kit/README.md" ]

RF1=$(RUSTFLAGS= kindle_rustflags_neon "-C link-arg=-Wl,-T,/tmp/order.ld")
[ "$RF1" = "-C target-feature=+neon -C link-arg=-Wl,-T,/tmp/order.ld" ]

RF2=$(RUSTFLAGS="-C target-feature=+neon -C opt-level=3" kindle_rustflags_neon "-C link-arg=-Wl,-T,/tmp/order.ld")
[ "$RF2" = "-C target-feature=+neon -C opt-level=3 -C link-arg=-Wl,-T,/tmp/order.ld" ]

RF3=$(RUSTFLAGS="-C opt-level=3" kindle_rustflags_neon)
[ "$RF3" = "-C opt-level=3 -C target-feature=+neon" ]

cat >"$TMP/record-zig" <<'EOF'
#!/bin/sh
printf '%s\n' "$@" >"$RECORD_OUT"
EOF
chmod 0755 "$TMP/record-zig"

RECORD_OUT="$TMP/musl.args" kindle_cc_musl_static "$TMP/record-zig" -Os helper.c -o helper
grep -qx 'cc' "$TMP/musl.args"
grep -qx 'arm-linux-musleabihf' "$TMP/musl.args"
grep -qx -- '-static' "$TMP/musl.args"
grep -qx -- '-fstack-protector-strong' "$TMP/musl.args"
grep -qx -- '-Os' "$TMP/musl.args"

RECORD_OUT="$TMP/glibc.args" kindle_cc_glibc_pie "$TMP/record-zig" helper.c -ldl -o helper
grep -qx 'arm-linux-gnueabihf.2.4' "$TMP/glibc.args"
grep -qx -- '-fPIE' "$TMP/glibc.args"
grep -qx -- '-pie' "$TMP/glibc.args"
grep -qx -- '-Wl,-z,relro,-z,now' "$TMP/glibc.args"

echo "kindle-cross-build-lib.sh tests passed"
