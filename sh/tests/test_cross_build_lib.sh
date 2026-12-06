#!/bin/sh
set -eu

ROOT=$(CDPATH= cd "$(dirname "$0")/../.." && pwd)
. "$ROOT/sh/kindle-cross-build-lib.sh"

TMP=$(mktemp -d "${TMPDIR:-/tmp}/kindle-cross-build-test.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

[ "$KINDLE_RUST_TARGET" = "armv7-unknown-linux-musleabihf" ]
[ "$(CARGO_BUILD_JOBS= kindle_cargo_build_jobs)" = "6" ]
[ "$(CARGO_BUILD_JOBS=4 kindle_cargo_build_jobs)" = "4" ]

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

echo "kindle-cross-build-lib.sh tests passed"
