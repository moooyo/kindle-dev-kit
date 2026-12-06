# Shared POSIX /bin/sh launcher library for Kindle apps (BusyBox ash safe).
#
# Source this file from app-specific `launch.sh` scripts. No bashisms, no
# external subshells for /proc/<pid>/stat parsing, and no `eval` of user data.

kindle_valid_pid() {
    case "${1:-}" in
        ''|*[!0-9]*) return 1 ;;
        *) [ "$1" -gt 1 ] ;;
    esac
}

# Parse /proc/<pid>/stat safely even when `comm` contains spaces or `)`.
# Populates: KINDLE_PROC_STATE, KINDLE_PROC_PPID, KINDLE_PROC_PGRP,
#            KINDLE_PROC_SESSION, KINDLE_PROC_BIRTH.
kindle_read_process() {
    kindle_valid_pid "${1:-}" || return 1
    _kp_stat=''
    { IFS= read -r _kp_stat <"${2:-/proc/$1/stat}"; } 2>/dev/null || return 1
    case "$_kp_stat" in
        "$1 ("*') '*) ;;
        *) return 1 ;;
    esac
    _kp_tail=${_kp_stat##*) }
    [ "$_kp_tail" != "$_kp_stat" ] || return 1
    set -- $_kp_tail
    [ "$#" -ge 20 ] || return 1
    KINDLE_PROC_STATE=$1
    KINDLE_PROC_PPID=$2
    KINDLE_PROC_PGRP=$3
    KINDLE_PROC_SESSION=$4
    shift 19
    case "$1" in ''|*[!0-9]*) return 1 ;; esac
    KINDLE_PROC_BIRTH=$1
}

# Return 0 iff child ($1) is live (not zombie/dead) and directly parented by $2.
kindle_owned_pid() {
    kindle_read_process "${1:-}" "${3:-}" || return 1
    [ "$KINDLE_PROC_PPID" = "${2:-}" ] || return 1
    case "$KINDLE_PROC_STATE" in ''|Z*|X*|x*) return 1 ;; esac
    if [ -z "${3:-}" ]; then
        kill -0 "$1" 2>/dev/null || return 1
    fi
}

kindle_signal_child() {
    kindle_owned_pid "$1" "$2" || return 1
    kill "-$3" "$1" 2>/dev/null
}

kindle_write_record() {
    printf '%s\n' "$3" >"$1/$2.pending" && mv "$1/$2.pending" "$1/$2"
}

# Parse firmware version from /etc/prettyversion.txt (or custom $1) into
# KINDLE_FIRMWARE.
kindle_parse_prettyversion() {
    _kpv_file=${1:-/etc/prettyversion.txt}
    [ -r "$_kpv_file" ] || return 1
    _kpv_cr=$(printf '\r')
    KINDLE_FIRMWARE=''
    while IFS= read -r _kpv_line || [ -n "$_kpv_line" ]; do
        _kpv_line=${_kpv_line%"$_kpv_cr"}
        case "$_kpv_line" in
            Kindle*)
                _kpv_rest=${_kpv_line#Kindle}
                while :; do
                    case "$_kpv_rest" in
                        ' '*|'	'*) _kpv_rest=${_kpv_rest#?} ;;
                        *) break ;;
                    esac
                done
                case "$_kpv_rest" in
                    [0-9]*)
                        KINDLE_FIRMWARE=${_kpv_rest%%[!0-9.]*}
                        break
                        ;;
                esac
                ;;
        esac
    done <"$_kpv_file"
    [ -n "$KINDLE_FIRMWARE" ]
}

# Strict two-column literal check against device-allowlist ($3).
kindle_check_allowlist() {
    _kal_profile=$1
    _kal_firmware=$2
    _kal_file=$3
    [ -r "$_kal_file" ] || return 1
    _kal_cr=$(printf '\r')
    _kal_found=0
    while IFS= read -r _kal_line || [ -n "$_kal_line" ]; do
        _kal_line=${_kal_line%"$_kal_cr"}
        _kal_trim=$_kal_line
        while :; do
            case "$_kal_trim" in
                ' '*|'	'*) _kal_trim=${_kal_trim#?} ;;
                *) break ;;
            esac
        done
        case "$_kal_trim" in ''|'#'*) continue ;; esac
        set -f
        # shellcheck disable=SC2086
        set -- $_kal_trim
        set +f
        if [ "$#" -eq 2 ] && [ "$1" = "$_kal_profile" ] && [ "$2" = "$_kal_firmware" ]; then
            _kal_found=1
            break
        fi
    done <"$_kal_file"
    [ "$_kal_found" -eq 1 ]
}

# Exec the ext3-cached or app-dir native launcher when mode != shell.
# Usage: kindle_maybe_exec_native <mode> <use_cache> <cache_bin> <app_bin> [args...]
kindle_maybe_exec_native() {
    _kmn_mode=$1
    _kmn_cache=$2
    _kmn_cache_bin=$3
    _kmn_app_bin=$4
    shift 4
    [ "$_kmn_mode" != shell ] || return 0
    if [ "$_kmn_cache" != 0 ] && [ -x "$_kmn_cache_bin" ] && [ ! -L "$_kmn_cache_bin" ]; then
        exec "$_kmn_cache_bin" "$@"
    elif [ -x "$_kmn_app_bin" ] && [ ! -L "$_kmn_app_bin" ]; then
        exec "$_kmn_app_bin" "$@"
    fi
}

# Upstart `statusbar` ownership helpers.
# Override KINDLE_UPSTART_STATUS / KINDLE_UPSTART_STOP / KINDLE_UPSTART_START
# in host unit tests.

kindle_statusbar_running() {
    _ksb_status_cmd="${KINDLE_UPSTART_STATUS:-status}"
    command -v "$_ksb_status_cmd" >/dev/null 2>&1 || return 1
    case "$("$_ksb_status_cmd" statusbar 2>/dev/null || true)" in
        *start/running*) return 0 ;;
        *) return 1 ;;
    esac
}

# Stop Upstart `statusbar` only if it is currently running, recording ownership
# into KINDLE_STATUSBAR_OWNED (1 = stopped by this session, 0 = already stopped
# or failed to stop).
kindle_statusbar_stop_owned() {
    KINDLE_STATUSBAR_OWNED=0
    _ksb_stop_cmd="${KINDLE_UPSTART_STOP:-stop}"
    kindle_statusbar_running || return 0
    command -v "$_ksb_stop_cmd" >/dev/null 2>&1 || return 1
    if "$_ksb_stop_cmd" statusbar >/dev/null 2>&1 && ! kindle_statusbar_running; then
        KINDLE_STATUSBAR_OWNED=1
        return 0
    fi
    return 1
}

# Restore Upstart `statusbar` iff this session recorded ownership (owned=1).
# Usage: kindle_statusbar_restore_owned [owned_flag]
kindle_statusbar_restore_owned() {
    _ksb_owned="${1:-${KINDLE_STATUSBAR_OWNED:-0}}"
    _ksb_start_cmd="${KINDLE_UPSTART_START:-start}"
    [ "$_ksb_owned" = "1" ] || return 0
    KINDLE_STATUSBAR_OWNED=0
    if kindle_statusbar_running; then
        return 0
    fi
    command -v "$_ksb_start_cmd" >/dev/null 2>&1 || return 1
    "$_ksb_start_cmd" statusbar >/dev/null 2>&1
}
