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

# 5. Upstart statusbar ownership helpers
SB_STATE="$TMP_DIR/sb.state"
printf 'running\n' >"$SB_STATE"
cat >"$TMP_DIR/mock-status" <<EOF
#!/bin/sh
if [ "\$(cat "$SB_STATE")" = "running" ]; then
    echo "statusbar start/running, process 1234"
else
    echo "statusbar stop/waiting"
fi
EOF
cat >"$TMP_DIR/mock-stop" <<EOF
#!/bin/sh
printf 'stopped\n' >"$SB_STATE"
EOF
cat >"$TMP_DIR/mock-start" <<EOF
#!/bin/sh
printf 'running\n' >"$SB_STATE"
EOF
chmod 0755 "$TMP_DIR/mock-status" "$TMP_DIR/mock-stop" "$TMP_DIR/mock-start"
KINDLE_UPSTART_STATUS="$TMP_DIR/mock-status"
KINDLE_UPSTART_STOP="$TMP_DIR/mock-stop"
KINDLE_UPSTART_START="$TMP_DIR/mock-start"
export KINDLE_UPSTART_STATUS KINDLE_UPSTART_STOP KINDLE_UPSTART_START

kindle_statusbar_running
kindle_statusbar_stop_owned
[ "$KINDLE_STATUSBAR_OWNED" = "1" ]
! kindle_statusbar_running

# Already stopped -> must NOT claim ownership
kindle_statusbar_stop_owned
[ "$KINDLE_STATUSBAR_OWNED" = "0" ]
kindle_statusbar_restore_owned 0
! kindle_statusbar_running

# Restoring with owned=1 restarts statusbar
kindle_statusbar_restore_owned 1
kindle_statusbar_running

# Record matching, bounded line read, atomic lock dir, and bounded command
kindle_acquire_lock_dir "$TMP_DIR/run.lock" "tok-123"
! kindle_acquire_lock_dir "$TMP_DIR/run.lock" "tok-456"
kindle_matches_record "$TMP_DIR/run.lock" owner "tok-123"
! kindle_matches_record "$TMP_DIR/run.lock" owner "tok-456"
! kindle_release_lock_dir "$TMP_DIR/run.lock" "tok-456"
kindle_release_lock_dir "$TMP_DIR/run.lock" "tok-123"
[ ! -d "$TMP_DIR/run.lock" ]

printf 'hello-world\nsecond-line\n' >"$TMP_DIR/lines.txt"
kindle_read_bounded_line "$TMP_DIR/lines.txt" 5
[ "$KINDLE_LINE" = "hello" ]
kindle_read_bounded_line "$TMP_DIR/lines.txt" 64
[ "$KINDLE_LINE" = "hello-world" ]

kindle_run_bounded 2 true
if kindle_run_bounded 1 sleep 5; then
    printf 'expected timeout failure\n' >&2
    exit 1
else
    [ "$?" -eq 124 ]
fi

printf 'test_launcher_lib.sh: PASS\n'
