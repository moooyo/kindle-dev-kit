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
- `release-fast` (`cgu=1`, unified default across template and all four apps): `inherits = "release"`, `lto = "thin"`, `codegen-units = 1`
- `release-fast` (`cgu=16`, evaluated variant): `inherits = "release"`, `lto = "thin"`, `codegen-units = 16`

| Metric | `release` (`fat`, `cgu=1`) | `release-fast` (`thin`, `cgu=1`) | `release-fast` (`thin`, `cgu=16`) |
| --- | --- | --- | --- |
| Cold full build (`build-kindle.sh`) | 148.08 s (incl. ZIP) | **115.52 s** (stage only) | 85.99 s (stage) / 93.84 s (incl. ZIP) |
| Incremental rebuild (`touch src/main.rs`) | 57.78 s (incl. ZIP) | **23.52 s** (stage only) | 20.67 s (stage) / 22.73 s (incl. ZIP) |
| ARMv7 ELF `legado` size | 29.59 MiB (31,028,696 B) | **30.68 MiB (32,172,120 B, +3.7%)** | 32.51 MiB (34,087,288 B, +9.9%) |
| `.text` section size | 10.10 MiB (10,586,768 B) | **10.88 MiB (11,410,448 B, +7.8%)** | 12.27 MiB (12,862,816 B, +21.5%) |
| `.rodata` section size | 4.14 MiB (4,338,568 B) | **4.26 MiB (4,468,584 B, +3.0%)** | 4.31 MiB (4,519,784 B, +4.2%) |

### Why `codegen-units = 1` Won for `release-fast`

- **Nearly identical incremental rebuild speed**: `cgu=1` (23.52 s) is within
  **2.85 s** of `cgu=16` (20.67 s) — still ~2.46x faster than `release` (57.78 s).
- **Nearly 3x less `.text` bloat**: `+0.79 MiB (+7.8%)` vs `+2.17 MiB (+21.5%)`,
  and only `+1.09 MiB (+3.7%)` total ELF overhead over `release`.
- **No object-file FD explosion**: emits ~1 object per crate instead of ~2,100+,
  avoiding `ProcessFdQuotaExceeded` even when `ulimit -n` is left at `1024`.
- All four consuming repos (`aidokuForKindle`, `bilicomics`, `legado-kindle`,
  `weread`) and `templates/new-kindle-app/Cargo.toml.example` are unified on
  `lto = "thin"` + `codegen-units = 1`.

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

### Paired A/B 1: `release` (`fat`, `cgu=1`) vs `release-fast` (`thin`, `cgu=16`)

| Run | `release` (29.6 MiB) | `release-fast cgu=16` (32.5 MiB) | Delta (`cgu=16` - `release`) |
| --- | --- | --- | --- |
| Cold 1 (before `hot-pages.v1` prefetch) | 900.4 ms (pre-`main` 77.0 + frame 823.4) | 973.6 ms (pre-`main` 74.9 + frame 898.6) | **+73.2 ms (+8.1%)** |
| Cold 2 (with `hot-pages.v1` prefetch) | 767.2 ms (prefetch+boot 285.9 + frame 481.3) | 829.0 ms (prefetch+boot 340.6 + frame 488.5) | **+61.8 ms (+8.1%)** |
| Cold 3 (with `hot-pages.v1` prefetch) | 785.6 ms (prefetch+boot 299.4 + frame 486.2) | 828.5 ms (prefetch+boot 333.1 + frame 495.4) | **+42.9 ms (+5.5%)** |
| **Cold first-screen median / mean** | **785.6 ms / 817.7 ms** | **829.0 ms / 877.0 ms** | **+43.4 ms (+5.5%) / +59.3 ms (+7.3%)** |
| Reader page turn (Normal, non-full median) | 315.4 ms (render 4.3 ms) | 316.5 ms (render 4.4 ms) | +1.1 ms (+0.4%) |
| Reader page turn (Fast, non-full median) | 233.8 ms (render 4.5 ms) | 232.9 ms (render 4.5 ms) | -0.9 ms (-0.4%) |

### Paired A/B 2: `release` (`fat`, `cgu=1`) vs `release-fast` (`thin`, `cgu=1`, unified)

| Run | `release` (29.6 MiB) | `release-fast cgu=1` (30.7 MiB) | Delta (`cgu=1` - `release`) |
| --- | --- | --- | --- |
| Cold 1 (before `hot-pages.v1` prefetch) | 913.5 ms (pre-`main` 93.1 + frame 820.5) | 984.9 ms (pre-`main` 93.6 + frame 891.3) | **+71.4 ms (+7.8%)** |
| Cold 2 (with `hot-pages.v1` prefetch) | 761.5 ms (prefetch+boot 281.9 + frame 479.6) | 845.5 ms (prefetch+boot 346.6 + frame 498.9) | **+84.0 ms (+11.0%)** |
| Cold 3 (with `hot-pages.v1` prefetch) | 766.4 ms (prefetch+boot 283.3 + frame 483.2) | 831.0 ms (prefetch+boot 346.1 + frame 484.8) | **+64.6 ms (+8.4%)** |
| **Cold first-screen median / mean** | **766.4 ms / 813.8 ms** | **845.5 ms / 887.1 ms** | **+79.0 ms (+10.3%) / +73.3 ms (+9.0%)** |
| Reader page turn (Normal, non-full median) | 317.2 ms (render 4.4 ms) | 317.5 ms (render 4.3 ms) | +0.2 ms (+0.1%) |
| Reader page turn (Fast, non-full median) | 234.6 ms (render 4.4 ms) | 234.8 ms (render 4.5 ms) | +0.2 ms (+0.1%) |

### Paired A/B 3: Static Two-Pass Symbol Ordering on `legado-kindle` (`release`)

We also evaluated adding two-pass `rust-lld --symbol-ordering-file` (via
`linker/generate_symbol_order.py`, classifying 10,628 startup symbols across
Slint/SQLite/boot phases) to `legado-kindle` `release` (`fat` LTO, `cgu=1`,
29.6 MiB ELF, 10.1 MiB `.text`), paired across 4 cold runs with `hot-pages.v1`
plus 1 pure-cold seed run:

| Run | Unordered `release` (baseline) | Two-pass symbol-ordered `release` | Delta (ordered - unordered) |
| --- | --- | --- | --- |
| Seed (pure cold, no `hot-pages.v1`) | 921.2 ms | 967.5 ms | **+46.3 ms (+5.0%)** |
| Cold 1–4 median (with `hot-pages.v1`) | **779.8 ms** (Cold 2–4: 777.7 ms) | 792.1 ms (Cold 2–4: 791.9 ms) | **+12.3 ms (+1.6%)** |
| `hot-pages.v1` file size | 2.0 KiB | 1.8 KiB | -10% |
| Reader page turn (Normal / Fast med) | 316.6 ms / 233.5 ms | 316.2 ms / 233.6 ms | -0.4 ms / +0.1 ms |

**Decision**: Not merged into `legado-kindle`. Unlike larger apps such as
`weread` (80+ MiB binary, where static ordering saved ~61–67 ms), `legado-kindle`
already has a compact 10.1 MiB `.text` whose single-module `fat` LTO layout
preserves strong caller/callee locality; broad static phase bucketing (10,628
symbols) fragmented that locality (+5.9 ms Frame #1 CPU render, +8.8 ms
pre-`main` prefetch). Any future layout optimization for compact binaries should
use profile-guided / sampled cold-start traces rather than broad static phase
heuristics.

### `legado-kindle` Everyday Cold-Start Stage Breakdown (`release`, Kindle 5.19.5)

Measured in `--demo` mode (in-memory DB seeded per launch):

| Stage | Pure Cold (no `hot-pages.v1`) | Everyday Cold Median (`cold1–4`) | Share |
| --- | --- | --- | --- |
| Launcher snapshot + `hot-pages.v1` prefetch + `execve` -> `main` | 94.0 ms | 292.5 ms | 37.5% |
| Slint Kindle backend install + portrait orientation | 39.5 ms | 1.4 ms | 0.2% |
| `App::new` (in-memory SQLite + demo seed) | 149.6 ms | 51.9 ms | 6.7% |
| `AppWindow::new` (Slint component tree init) | 33.5 ms | 4.7 ms | 0.6% |
| Stage-1 startup subset font registration | 3.9 ms | 0.2 ms | 0.0% |
| Initial `sync_ui` + callbacks -> `event_loop_run` | 7.9 ms | 11.5 ms | 1.5% |
| Backend loop enter + portrait open -> `render_begin` | 15.9 ms | 3.5 ms | 0.4% |
| Frame #1 CPU software render (text shaping + raster) | 190.5 ms | 34.7 ms | 4.5% |
| Frame #1 Gray8 -> framebuffer write + EPDC submit | 8.5 ms | 7.1 ms | 0.9% |
| E-ink EPDC hardware refresh wait (submit -> complete) | 363.8 ms | 365.6 ms | 46.9% |
| **Total launch -> first screen displayed (`--demo`)** | **921.2 ms** | **779.8 ms** | **100.0%** |

### Pre-`main` Launcher Sub-Stages & Real Non-Demo SQLite Cold Start

Instrumenting `legado-launcher` (`KINDLE_STARTUP_TIMING=1`) against a real
WAL-mode `legado.sqlite` on ext3 flash (6 books + 12 chapters, non-demo boot
with `hot-pages.v1`, `drop_caches` before every run) gave the exact launcher
breakdown and real everyday cold-start timing:

| Sub-stage / Metric | Measured (`release`, non-demo) | Notes |
| --- | --- | --- |
| Launcher spawn -> `launcher_entry` | 3.6–3.9 ms | `execv` into `legado-launcher` |
| D-Bus/LIPC startup snapshot (`kindle_startup_snapshot_run`) | 38.1–40.4 ms | Portrait orientation + WM PID scan |
| Pause `awesome` / `KPPMainApp` (`SIGSTOP`) | 8.8–9.8 ms | Display takeover |
| Sync `hot-pages.v1` + `legado.sqlite` prefetch | **223.7–227.3 ms** | 99 runs, **7.97 MiB** sequential flash read |
| `fork` + `execve(legado)` -> `main_entry` | 1.3–1.4 ms | Entry into Rust `main()` |
| `App::new` (real WAL `legado.sqlite` open + shelf load) | **9.9–10.0 ms** | Prefetched into page cache before `execve` |
| `main` -> Frame #1 render / EPDC complete | 53.3–63.6 ms / 423.8–439.2 ms | Includes ~365 ms E-ink hardware refresh |
| **Total real non-demo cold start (median / best)** | **706.8 ms / 695.3 ms** | `legado-kindle` `main` (`e7c24b2`) |

> Note on async `RT0` prefetch contention: Spawning `kindle_sup_prefetch_spawn`
> at `KINDLE_HP_IOPRIO_RT0` **before** `kindle_startup_snapshot_run` regressed
> real cold start by **+56 ms** (D-Bus snapshot jumped from ~40 ms to
> 274–292 ms because `RT0` flash I/O starved `dbus-daemon`/`winmgr` cold
> page-ins and contended with `legado` Frame #1). Keeping synchronous prefetch
> **after** WM pause avoids I/O starvation and remains the fastest ordering.

### Key Takeaways

1. **Cold first-screen display**: `release` (`fat` LTO) beat both `release-fast`
   variants in every paired run — by **43–73 ms** against `cgu=16` and
   **65–84 ms** against `cgu=1`. Even though `cgu=1` cuts `.text` bloat nearly
   3x, ThinLTO still emits per-crate object files rather than merging the whole
   dependency graph into a single module, so without `--symbol-ordering-file`
   cold startup code remains spread across more flash pages during `hot-pages.v1`
   prefetch (+63–65 ms pre-`main` in Cold 2/3).
2. **Static symbol ordering depends on binary scale**: Static phase ordering
   helps large binaries (`weread`, 80+ MiB) but slightly regressed compact
   `legado-kindle` (29.6 MiB, +12.3 ms). Always verify with paired physical
   Kindle measurements before keeping linker ordering changes.
3. **Warm reader page turns**: Normal and Fast non-full-refresh page turns are
   indistinguishable across all profiles (within ~1 ms, dominated by E-ink EPDC
   waveform latency).
4. **Operational rule**: Keep `release` (`fat` LTO, `codegen-units = 1`)
   mandatory for official bundles and cold-start timing; use `release-fast`
   (`thin` LTO, `codegen-units = 1`) strictly for rapid day-to-day iteration.
