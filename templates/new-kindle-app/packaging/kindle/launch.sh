#!/bin/sh
# Canonical lean POSIX /bin/sh Kindle launcher (BusyBox ash safe).
#
# Prefers the static native C supervisor launcher (with ext3 mirroring,
# KIPC v2 SCM_RIGHTS FD passing, cover-sleep, and FIFO log rotation) and keeps
# the shell fallback minimal by delegating shared primitives to
# `kindle-launcher-lib.sh`.
set -eu

APP_ID="${APP_ID:-my-kindle-app}"
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
APP_DIR="${APP_DIR:-$SCRIPT_DIR}"
DATA_DIR="${KINDLE_APP_DATA_DIR:-$APP_DIR/data}"
CACHE_DIR="${KINDLE_APP_CACHE_DIR:-/var/local/cache/$APP_ID}"
NATIVE_BIN="$APP_DIR/app/$APP_ID-launcher"
CACHE_BIN="$CACHE_DIR/$APP_ID-launcher"
APP_BIN="$APP_DIR/app/$APP_ID"
LOCK_DIR="/tmp/$APP_ID-shell-launcher.lock"
LAUNCHER_MODE="${KINDLE_LAUNCHER_MODE:-auto}"
USE_EXT3_CACHE="${KINDLE_USE_EXT3_CACHE:-1}"
DEVICE_PROFILE="${KINDLE_DEVICE_PROFILE:-}"
ALLOWLIST_FILE="$APP_DIR/device-allowlist.txt"

LAUNCHER_LIB=''
for _cand in \
    "$APP_DIR/sh/kindle-launcher-lib.sh" \
    "$APP_DIR/third_party/kindle-dev-kit/sh/kindle-launcher-lib.sh" \
    "$SCRIPT_DIR/../../sh/kindle-launcher-lib.sh"
do
    if [ -r "$_cand" ] && [ ! -L "$_cand" ]; then
        LAUNCHER_LIB=$_cand
        break
    fi
done

if [ -z "$LAUNCHER_LIB" ]; then
    printf '%s: missing kindle-launcher-lib.sh\n' "$APP_ID" >&2
    exit 1
fi
# shellcheck source=../../../sh/kindle-launcher-lib.sh
. "$LAUNCHER_LIB"

# Fast path: hand off immediately to the static C supervisor launcher.
kindle_maybe_exec_native "$LAUNCHER_MODE" "$USE_EXT3_CACHE" "$CACHE_BIN" "$NATIVE_BIN" \
    --app-id "$APP_ID" \
    --app-dir "$APP_DIR" \
    --data-dir "$DATA_DIR" \
    --cache-dir "$CACHE_DIR" \
    "$@"

# Optional firmware allowlist check before shell fallback execution.
if [ -n "$DEVICE_PROFILE" ] && [ -r "$ALLOWLIST_FILE" ]; then
    if ! kindle_parse_prettyversion || ! kindle_check_allowlist "$DEVICE_PROFILE" "$KINDLE_FIRMWARE" "$ALLOWLIST_FILE"; then
        printf '%s: unsupported device/firmware (%s / %s)\n' \
            "$APP_ID" "$DEVICE_PROFILE" "${KINDLE_FIRMWARE:-unknown}" >&2
        exit 1
    fi
fi

if [ ! -x "$APP_BIN" ] || [ -L "$APP_BIN" ]; then
    printf '%s: application binary missing or symlinked: %s\n' "$APP_ID" "$APP_BIN" >&2
    exit 1
fi

LOCK_OWNER="$$"
if ! kindle_acquire_lock_dir "$LOCK_DIR" "$LOCK_OWNER"; then
    printf '%s: another launcher instance holds %s\n' "$APP_ID" "$LOCK_DIR" >&2
    exit 0
fi

cleanup() {
    kindle_statusbar_restore_owned "${KINDLE_STATUSBAR_OWNED:-0}" || true
    kindle_release_lock_dir "$LOCK_DIR" "$LOCK_OWNER" || true
}
trap cleanup EXIT INT TERM HUP

mkdir -p "$DATA_DIR"
export KINDLE_APP_DATA_DIR="$DATA_DIR"

kindle_statusbar_stop_owned || true

APP_RC=0
"$APP_BIN" --data-dir "$DATA_DIR" "$@" || APP_RC=$?
exit "$APP_RC"
