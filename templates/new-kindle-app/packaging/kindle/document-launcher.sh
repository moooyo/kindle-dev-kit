#!/bin/sh
# Name: <APP_TITLE>
# DontUseFBInk
# Icon: /mnt/us/<APP_ID>/assets/cover.png
#
# Canonical Kindle Library Scriptlet entrypoint.
# Prefers the cached ext3 native C launcher for fast cold start and falls back
# cleanly to the POSIX shell launcher.
set -eu

APP_DIR="/mnt/us/<APP_ID>"
NATIVE_BIN="$APP_DIR/app/<APP_ID>-launcher"
EXT3_CACHE="/var/local/cache/<APP_ID>/<APP_ID>-launcher"

if [ -x "$EXT3_CACHE" ]; then
    exec "$EXT3_CACHE" --library "$@"
fi
if [ -x "$NATIVE_BIN" ]; then
    exec "$NATIVE_BIN" --library "$@"
fi
exec /bin/sh "$APP_DIR/launch.sh" --library "$@"
