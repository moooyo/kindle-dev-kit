#!/bin/sh
set -eu

ROOT=$(CDPATH= cd "$(dirname "$0")/../.." && pwd)
. "$ROOT/sh/kindle-launcher-lib.sh"

TMP_DIR=$(mktemp -d "${TMPDIR:-/tmp}/kindle-sh-lib-test.XXXXXX")
trap 'rm -rf "$TMP_DIR"' EXIT

# 1. valid_pid
kindle_valid_pid 42
! kindle_valid_pid 0
! kindle_valid_pid 1
! kindle_valid_pid ""
! kindle_valid_pid "12a"

# 2. kindle_read_process & kindle_owned_pid with parens/spaces in comm
STAT_FILE="$TMP_DIR/stat"
printf '%s\n' "4321 (kpp (main) app) S 100 101 102 0 -1 0 1 2 3 4 5 6 7 8 20 0 1 0 555666 0" >"$STAT_FILE"
kindle_read_process 4321 "$STAT_FILE"
[ "$KINDLE_PROC_STATE" = "S" ]
[ "$KINDLE_PROC_PPID" = "100" ]
[ "$KINDLE_PROC_PGRP" = "101" ]
[ "$KINDLE_PROC_SESSION" = "102" ]
[ "$KINDLE_PROC_BIRTH" = "555666" ]

kindle_owned_pid 4321 100 "$STAT_FILE"
! kindle_owned_pid 4321 999 "$STAT_FILE"

printf '%s\n' "4321 (zombie) Z 100 101 102 0 -1 0 1 2 3 4 5 6 7 8 20 0 1 0 555666 0" >"$STAT_FILE"
! kindle_owned_pid 4321 100 "$STAT_FILE"

# 3. kindle_write_record
kindle_write_record "$TMP_DIR" "nonce" "abc123"
[ "$(cat "$TMP_DIR/nonce")" = "abc123" ]
[ ! -e "$TMP_DIR/nonce.pending" ]

# 4. kindle_parse_prettyversion & kindle_check_allowlist
printf 'Kindle 5.18.6 (4419900017)\r\n' >"$TMP_DIR/prettyversion.txt"
kindle_parse_prettyversion "$TMP_DIR/prettyversion.txt"
[ "$KINDLE_FIRMWARE" = "5.18.6" ]

cat >"$TMP_DIR/allowlist" <<'EOF'
# comment
  scribe   5.18.6
pw6 5.18.1
EOF
kindle_check_allowlist scribe 5.18.6 "$TMP_DIR/allowlist"
kindle_check_allowlist pw6 5.18.1 "$TMP_DIR/allowlist"
! kindle_check_allowlist pw5 5.18.6 "$TMP_DIR/allowlist"

printf 'test_launcher_lib.sh: PASS\n'
