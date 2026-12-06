# Kindle Cross-Build Parallelism & Profile Benchmark (`release` vs `release-fast`)

This note summarizes the measured build-time, binary-size, and physical Kindle
cold-start trade-offs between the official `--release` profile and the
`--profile release-fast` iteration profile across `test-env` (12-core x86_64,
15.4 GiB RAM) and Kindle firmware `5.19.5` (`armv7l`).

## Summary & Policy

- **Cargo job concurrency (`CARGO_BUILD_JOBS=10`)**: Raising Cargo crate-level
  parallelism from `6` to `10` (in `sh/kindle-cross-build-lib.sh`,
  `scripts/test-all.sh`, `scripts/bench.sh`, and `/opt/kindle-toolchain/env.sh`)
  has **zero effect** on generated machine code or Kindle cold-start latency.
- **File descriptor limit for ThinLTO (`ulimit -n 65536`)**: Multi-CGU ThinLTO
  (`codegen-units = 16`) emits ~2,100+ `.rcgu.o` objects across a full Slint app
  dependency graph, which exceeds Linux's default `1024` soft FD limit during
  `zig cc` linking (`ProcessFdQuotaExceeded`). Both `/opt/kindle-toolchain/env.sh`
  and app `scripts/build-kindle.sh` raise `ulimit -n 65536` for `release-fast`.
- **When to use `release-fast` vs `release`**:
  - Use `sh scripts/build-kindle.sh --release-fast` (or
    `KINDLE_CARGO_PROFILE=release-fast`) for day-to-day UI and feature iteration.
  - Always use the default `release` (`lto = "fat"`, `codegen-units = 1`) for
    cold-start benchmarks and official development/release bundles.
- **Anti-misuse packaging guards**:
  - `scripts/build-kindle.sh --release-fast` stages into an isolated directory
    (`dist/kindle-fast` or `kindle-package-fast`), writes a
    `.kindle-build-profile` marker (`release-fast`), and skips official ZIP
    packaging.
  - Passing `KINDLE_OFFICIAL_BUNDLE=1` (or `--byte-verified` in `bilicomics`)
    with `release-fast` exits with status `64`.
  - Official packaging scripts (`package-kindle.py`, `package-kpm.py`,
    `package-development.py`) reject `KINDLE_CARGO_PROFILE=release-fast`, paths
    containing `release-fast`/`kindle-fast`, and staging trees marked with a
    non-`release` `.kindle-build-profile`.

## Build-Time & Binary-Size Benchmark (`legado-kindle` on `test-env`)

Measured on `test-env` (`CARGO_BUILD_JOBS=10`, Rust `1.99.1`, `zig 0.15.2`,
`armv7-unknown-linux-musleabihf`) running the full `scripts/build-kindle.sh`
pipeline (Cargo cross-build, static C11 launcher, staging, and `--byte-verified`
ZIP) with fresh isolated `CARGO_TARGET_DIR`s. Incremental rebuild touches
`src/main.rs` to model a typical app/UI edit.

Config compared:
- `release`: `opt-level = "z"` (hot crates `-O3`), `lto = "fat"`, `codegen-units = 1`, `strip = true`
- `release-fast` (app repos): `inherits = "release"`, `lto = "thin"`, `codegen-units = 16`

| Metric | `release` | `release-fast` (`cgu=16`) | Delta (`release-fast` vs `release`) |
| --- | --- | --- | --- |
| Cold full build (`build-kindle.sh` + ZIP) | 148.08 s | 93.84 s | **-54.24 s (-36.6%, 1.58x faster)** |
| Incremental rebuild (`touch src/main.rs` + ZIP) | 57.78 s | 22.73 s | **-35.05 s (-60.7%, 2.54x faster)** |
| ARMv7 ELF `legado` size | 29.59 MiB (31,028,696 B) | 32.50 MiB (34,080,504 B) | **+2.91 MiB (+9.8%)** |
| `.text` section size | 10.10 MiB (10,586,768 B) | 12.26 MiB (12,857,696 B) | **+2.17 MiB (+21.5%)** |
| `.rodata` section size | 4.14 MiB (4,338,568 B) | 4.31 MiB (4,519,208 B) | **+0.17 MiB (+4.2%)** |
| ZIP bundle size | 19.35 MiB (20,292,143 B) | 19.81 MiB (20,771,032 B) | **+0.46 MiB (+2.4%)** |

> Note on template `codegen-units = 1`: `templates/new-kindle-app/Cargo.toml.example`
> (commit `71c4d86`) sets `lto = "thin"` with `codegen-units = 1` for new apps
> to avoid the ~21.5% `.text` growth while still parallelizing ThinLTO across
> dependency crates. The four existing app repos currently use
> `codegen-units = 16` for fastest single-crate incremental rebuilds.

## Physical Kindle Cold-Start & Page-Turn Comparison (`legado-kindle`, Firmware 5.19.5)

Measured on physical Kindle (`Linux 4.9.77-lab126 armv7l`, firmware `5.19.5`)
under `/var/lib/kindle-physical/device.lock` in an isolated ext3 flash directory
(`/var/local/legado-ab-profile`, removed before lock release). Three alternating
paired cold runs (`release` / `release-fast`) were executed after a seed run
per binary; `sync; echo 3 > /proc/sys/vm/drop_caches` ran before every launch.

First-screen time is measured via `CLOCK_MONOTONIC` from immediately before
`execv(legado-launcher)` (`KINDLE_LAUNCH_START`) through EPDC-confirmed Frame #1
completion (`first_screen_complete_ms`, no loading screen). Reader page turns
report non-full-refresh medians from `--bench-perf`.

| Run | `release` (29.6 MiB) | `release-fast` (32.5 MiB) | Delta (`release-fast` - `release`) |
| --- | --- | --- | --- |
| Cold 1 (before `hot-pages.v1` prefetch) | 900.4 ms (pre-`main` 77.0 + frame 823.4) | 973.6 ms (pre-`main` 74.9 + frame 898.6) | **+73.2 ms (+8.1%)** |
| Cold 2 (with `hot-pages.v1` prefetch) | 767.2 ms (prefetch+boot 285.9 + frame 481.3) | 829.0 ms (prefetch+boot 340.6 + frame 488.5) | **+61.8 ms (+8.1%)** |
| Cold 3 (with `hot-pages.v1` prefetch) | 785.6 ms (prefetch+boot 299.4 + frame 486.2) | 828.5 ms (prefetch+boot 333.1 + frame 495.4) | **+42.9 ms (+5.5%)** |
| **Cold first-screen median / mean** | **785.6 ms / 817.7 ms** | **829.0 ms / 877.0 ms** | **+43.4 ms (+5.5%) / +59.3 ms (+7.3%)** |
| Reader page turn (Normal, non-full median) | 315.4 ms (render 4.3 ms) | 316.5 ms (render 4.4 ms) | +1.1 ms (+0.4%) |
| Reader page turn (Fast, non-full median) | 233.8 ms (render 4.5 ms) | 232.9 ms (render 4.5 ms) | -0.9 ms (-0.4%) |

### Key Takeaways

1. **Cold first-screen display**: `release` beat `release-fast` (`cgu=16`) in
   3/3 paired runs by **43–73 ms (5.5%–8.1%)**, driven primarily by extra flash
   read/prefetch time (+34–55 ms) from the +2.17 MiB larger `.text` section plus
   +7–9 ms slower Frame #1 CPU render.
2. **Warm reader page turns**: Normal and Fast non-full-refresh page turns are
   indistinguishable (within ~1 ms, dominated by E-ink EPDC waveform latency).
3. **Operational rule**: Keep `release` mandatory for official bundles and
   cold-start timing; use `release-fast` strictly for rapid iteration.
