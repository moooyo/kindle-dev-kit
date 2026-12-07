#!/bin/sh
# POSIX sh cross-build prelude shared by Kindle app build-kindle.sh scripts.
#
# Provides common target/toolchain discovery, Cargo job defaults, binary staging,
# and third-party notice installation without dictating app-specific linker
# flags, manifests, or glibc/musl helper recipes.

KINDLE_RUST_TARGET="${KINDLE_RUST_TARGET:-armv7-unknown-linux-musleabihf}"

kindle_cargo_build_jobs() {
    printf '%s\n' "${CARGO_BUILD_JOBS:-10}"
}

# Resolve the Cargo build profile for Kindle cross-builds (`release` by default;
# set `KINDLE_CARGO_PROFILE=release-fast` for faster parallel ThinLTO iteration).
kindle_cargo_profile() {
    _kcb_profile="${1:-${KINDLE_CARGO_PROFILE:-release}}"
    case "$_kcb_profile" in
        release|release-fast)
            printf '%s\n' "$_kcb_profile"
            ;;
        *)
            printf 'error: unsupported Kindle Cargo profile: %s (expected release or release-fast)\n' "$_kcb_profile" >&2
            return 1
            ;;
    esac
}

# Guard official bundle flows against `release-fast` (exits 64 on misuse).
kindle_guard_official_bundle() {
    _kcb_profile=$(kindle_cargo_profile "${1:-}") || return $?
    if [ "${KINDLE_OFFICIAL_BUNDLE:-0}" = "1" ] && [ "$_kcb_profile" != "release" ]; then
        printf 'error: KINDLE_OFFICIAL_BUNDLE=1 forbids profile %s (must use release)\n' "$_kcb_profile" >&2
        return 64
    fi
}

# Reject symlinks at the target path or any non-system ancestor component.
_kindle_reject_symlink_path() {
    _kcb_check="$1"
    while [ "$_kcb_check" != "/" ] && [ "$_kcb_check" != "." ] && [ -n "$_kcb_check" ]; do
        _kcb_check="${_kcb_check%/}"
        [ -n "$_kcb_check" ] || break
        case "$_kcb_check" in
            /tmp|/var|/etc)
                break
                ;;
        esac
        if [ -L "$_kcb_check" ]; then
            printf 'error: staging path must not traverse a symlink: %s\n' "$_kcb_check" >&2
            return 1
        fi
        _kcb_parent=$(dirname "$_kcb_check")
        [ "$_kcb_parent" != "$_kcb_check" ] || break
        _kcb_check="$_kcb_parent"
    done
}

# Write `.kindle-build-profile` inside a staging tree for downstream packager guards.
kindle_write_build_profile_marker() {
    _kcb_dir="$1"
    _kcb_profile=$(kindle_cargo_profile "${2:-}") || return $?
    _kindle_reject_symlink_path "$_kcb_dir" || return 1
    mkdir -p "$_kcb_dir"
    _kcb_marker="$_kcb_dir/.kindle-build-profile"
    if [ -L "$_kcb_marker" ]; then
        printf 'error: build profile marker must not be a symlink: %s\n' "$_kcb_marker" >&2
        return 1
    fi
    printf '%s\n' "$_kcb_profile" >"$_kcb_marker"
    chmod 0644 "$_kcb_marker"
}

# Prepare a staging directory while enforcing official-bundle profile/path guards
# and symlink rejection, then write `.kindle-build-profile`.
kindle_prepare_stage_dir() {
    _kcb_stage_dir="${1:-}"
    if [ -z "$_kcb_stage_dir" ]; then
        printf 'error: staging directory path is required\n' >&2
        return 1
    fi
    _kcb_stage_profile=$(kindle_cargo_profile "${2:-}") || return $?
    kindle_guard_official_bundle "$_kcb_stage_profile" || return $?
    if [ "${KINDLE_OFFICIAL_BUNDLE:-0}" = "1" ]; then
        case "$_kcb_stage_dir" in
            *release-fast*|*kindle-fast*)
                printf 'error: KINDLE_OFFICIAL_BUNDLE=1 forbids fast staging path: %s\n' "$_kcb_stage_dir" >&2
                return 64
                ;;
        esac
    fi
    _kindle_reject_symlink_path "$_kcb_stage_dir" || return 1
    if [ -e "$_kcb_stage_dir" ] && [ ! -d "$_kcb_stage_dir" ]; then
        printf 'error: staging path exists and is not a directory: %s\n' "$_kcb_stage_dir" >&2
        return 1
    fi
    kindle_write_build_profile_marker "$_kcb_stage_dir" "$_kcb_stage_profile"
}

kindle_require_cmd() {
    _kcb_cmd="$1"
    _kcb_hint="${2:-}"
    if ! command -v "$_kcb_cmd" >/dev/null 2>&1; then
        if [ -n "$_kcb_hint" ]; then
            printf 'error: required command not found: %s (%s)\n' "$_kcb_cmd" "$_kcb_hint" >&2
        else
            printf 'error: required command not found: %s\n' "$_kcb_cmd" >&2
        fi
        return 1
    fi
}

kindle_find_zig() {
    if [ -n "${ZIG_BIN_DIR:-}" ] && [ -x "$ZIG_BIN_DIR/zig" ]; then
        printf '%s\n' "$ZIG_BIN_DIR/zig"
        return 0
    fi
    if command -v zig >/dev/null 2>&1; then
        command -v zig
        return 0
    fi
    printf 'error: zig not found (set ZIG_BIN_DIR or add zig to PATH)\n' >&2
    return 1
}

kindle_stage_binary() {
    _kcb_src="$1"
    _kcb_dst="$2"
    if [ ! -f "$_kcb_src" ] || [ -L "$_kcb_src" ]; then
        printf 'error: staged binary must be a regular file: %s\n' "$_kcb_src" >&2
        return 1
    fi
    mkdir -p "$(dirname "$_kcb_dst")"
    cp "$_kcb_src" "$_kcb_dst"
    chmod 0755 "$_kcb_dst"
}

kindle_stage_notices() {
    _kcb_kit_root="$1"
    _kcb_dst_dir="$2"
    mkdir -p "$_kcb_dst_dir"
    for _kcb_doc in LICENSE README.md THIRD_PARTY_NOTICES.md; do
        if [ -f "$_kcb_kit_root/$_kcb_doc" ] && [ ! -L "$_kcb_kit_root/$_kcb_doc" ]; then
            cp "$_kcb_kit_root/$_kcb_doc" "$_kcb_dst_dir/$_kcb_doc"
            chmod 0644 "$_kcb_dst_dir/$_kcb_doc"
        fi
    done
}

# Compose RUSTFLAGS for ARMv7 Kindle builds while guaranteeing `-C target-feature=+neon`.
# Setting RUSTFLAGS in build scripts overrides `.cargo/config.toml`, so callers should
# always pass linker arguments through this helper instead of concatenating raw strings.
kindle_rustflags_neon() {
    _kcb_flags="${RUSTFLAGS:-}"
    case " $_kcb_flags " in
        *" -C target-feature=+neon "*|*" -Ctarget-feature=+neon "*) ;;
        *)
            _kcb_flags="${_kcb_flags:+$_kcb_flags }-C target-feature=+neon"
            ;;
    esac
    for _kcb_arg in "$@"; do
        if [ -n "$_kcb_arg" ]; then
            _kcb_flags="${_kcb_flags:+$_kcb_flags }$_kcb_arg"
        fi
    done
    printf '%s\n' "$_kcb_flags"
}

# Compile a hardened static ARMv7 musl C11 helper using zig cc.
kindle_cc_musl_static() {
    _kcb_zig="$1"
    shift
    "$_kcb_zig" cc \
        -target arm-linux-musleabihf \
        -mcpu=cortex_a8 -mfpu=vfpv3-d16 -mfloat-abi=hard \
        -std=c11 -O2 -Wall -Wextra -Werror -fstack-protector-strong \
        -static -s "$@"
}

# Compile a hardened PIE ARMv7 glibc 2.4 C11 helper (firmware ABI) using zig cc.
kindle_cc_glibc_pie() {
    _kcb_zig="$1"
    shift
    "$_kcb_zig" cc \
        -target arm-linux-gnueabihf.2.4 \
        -mcpu=cortex_a8 -mfpu=vfpv3-d16 -mfloat-abi=hard \
        -std=c11 -O2 -Wall -Wextra -Werror -fstack-protector-strong \
        -fPIE -pie -Wl,-z,relro,-z,now -s "$@"
}
