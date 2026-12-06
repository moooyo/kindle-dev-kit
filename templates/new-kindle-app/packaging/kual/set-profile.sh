#!/bin/sh
# Canonical KUAL profile selector template (atomic write + profile allowlist).
# Replace <APP_ID> with your installation folder under /mnt/us/.
set -eu

APP_DIR="/mnt/us/<APP_ID>"
PROFILE="${1:-}"

case "$PROFILE" in
    scribe|paperwhite) ;;
    *)
        printf 'error: unsupported device profile: %s (expected scribe or paperwhite)\n' "$PROFILE" >&2
        exit 1
        ;;
esac

mkdir -p "$APP_DIR"
TMP_FILE="$APP_DIR/.device-profile.tmp.$$"
printf '%s\n' "$PROFILE" >"$TMP_FILE"
mv -f "$TMP_FILE" "$APP_DIR/device-profile"
