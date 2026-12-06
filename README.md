# kindle-dev-kit

Shared Kindle infrastructure referenced by `aidokuForKindle`, `weread`, and
`bilicomics` as a pinned Git submodule for reproducible offline builds.

## Layout

- `assets/pinyin/` — Canonical 65,105-entry AOSP PinyinIME `dictionary.tsv`,
  deterministic `generate_dictionary.py`, and verbatim `LICENSE-AOSP.txt`.
- `assets/fonts/` — Canonical shared Noto CJK OFL-1.1 license notices
  (`NotoSansCJK-LICENSE.txt`, `NotoSerifCJK-LICENSE.txt`) and the shared 22 KB
  `StartupSansSC.otf` bootstrap face.
- `tools/device_lock.py` — Canonical OS-level exclusive physical Kindle lock
  (`/var/lib/kindle-physical/device.lock` via `fcntl.flock`, fork/symlink/owner
  verified).
- `tools/byte_verified_zip.py` — Deterministic ZIP packager and `--byte-verified`
  reopen/CRC-32/byte-for-byte staging verifier with `.byte-verification.json`
  receipts.
- `tools/prepare_startup_subsets.py` — Config-driven, frequency-reordered,
  desubroutinized CJK startup font subset generator with Unicode coverage
  manifests.
- `tools/prepare_startup_splash.py` — Config-driven pre-rasterized `.gray`
  startup splash generator matching `slint-backend-kindle::StartupImage`.
- `tools/package_dev_bundle.py` — Unified deterministic Kindle development
  packager combining `arm_elf_check`, `byte_verified_zip`, and SHA-256 JSON
  manifests.
- `linker/` — Shared three-bucket `.rodata` linker fragment
  (`kindle-rodata-buckets.ld`), parameterized `.text`/`.rodata` linker script
  generator (`generate_linker_script.py`), and LLD `--symbol-ordering-file`
  generator (`generate_symbol_order.py`).
- `c/hot_pages/` — Static C11 `KHOT0001` sequential `pread(2)` prefetcher,
  FAT32-tolerant ext3 mirror, Kindle `/mnt/us` FUSE `stat`-based executable
  check, `mincore(2)` cold filtering, and `ioprio` control.
- `crates/kindle-bench/` — Zero-external-dependency release benchmark harness
  (`scripts/bench.sh`) covering startup (`Paginator`, font coverage, `KHOT0001`)
  and reader page-turn (grayscale conversion, resizing, spatial dithering,
  software Bayer scanout, `GrayMode`, pagination) hot paths with JSON snapshot
  export (`--out`), baseline diffing (`--compare`), regression gates
  (`--fail-regression-pct`), optional `--c-neon`, and ARMv7 NEON codegen check
  (`--arm-asm`).
- `crates/kindle-fonts/` — Shared two-stage startup/deferred font loading and
  OTF build helpers (`libc`-only): Unicode coverage range gates, read-only
  `O_NOFOLLOW` `mmap` font backing (`MappedFont`), zero-read metadata-checked
  default font staging, bitmask-tracked `DeferredFontPlan`, two-stage
  startup/deferred font orchestrator (`bootstrap::FontBootstrap`), `.rodata`
  section embedding macros, fast-startup OTF table repacker
  (`repack_otf_for_fast_startup`), and `cmap` Unicode range extraction
  (`extract_otf_cmap_ranges`).
- `crates/kindle-hot-pages/` — Zero-bloat Rust (`libc`-only) `KHOT0001` encoder,
  decoder, and `mincore(2)` cold-start recorder with `r-xp` (`.text`) priority,
  cold-start residency gate, and flag-bitmask upgrade semantics.
- `crates/kindle-hw/` — Slint-independent Kindle hardware primitives (`libc` +
  `log` only): EPDC ABI & layout probing, hardware/software `NightModeState`,
  branchless `GrayMode` / `Y8INV` transforms, update marker fences, unified
  refresh policy & scheduler (`RefreshPreset`, `ReaderSceneMode`,
  `RefreshScheduler`), frontlight brightness/warmth coalescing controller &
  async worker (`frontlight`), pointer-swipe pagination & tap-zone engine
  (`gestures`), canonical Kindle `DeviceProfile` (`profile`), `powerd`
  lifecycle signals & pinned private sleep-cover protocol records (`powerd`),
  local clock / `statvfs` free-space / bounded device command / pre-sleep
  outbound TCP abort helpers (`system`), RAII keep-awake worker with timed
  shutdown (`wake_guard`), unified sleep-cover runtime & managed-sleep
  coordinator (`sleep_runtime`), pure-Rust direct Unix-socket D-Bus `powerd`
  observer with non-blocking drain & interleaved LIPC queries (`dbus_powerd`),
  sysfs-first `evdev` discovery (KPW6 zero-evdev early exit),
  hardware Y4 / Bayer dithering, sleep presentation tokens, RTC suspend, and
  non-blocking wake pipe + `poll(0)` touch preemption guard.
- `crates/kindle-imaging/` — Zero-dependency E-ink imaging pipeline: Rec.709
  and exact `image` 0.25 grayscale + white-paper alpha compositing, Gray8->RGB8
  expansion, margin-crop threshold scans, bounded `PixelBufferPool`, viewport-
  clamped `plan_reader_fit`, memory-bounded row-by-row `Triangle` / `Lanczos3`
  grayscale resizers, fast exact-sum Q15 fixed-point Triangle resizer with crop,
  L1 row-fused streaming & parallel row-fused striping (`triangle_q15`),
  versioned 16-level spatial dithering (`Off`, `Bayer8`, serpentine Q8
  `FloydSteinberg`, `BAYER4_TONE_TABLES`, fast-mode NEON Bayer4 binary
  thresholding), and optional direct Y-plane JPEG luma decoding (`jpeg-luma`).
- `c/imaging_neon/` — C11 ARMv7 NEON imaging kernels (`kindle_imaging_neon.h`,
  with bit-identical scalar fallback) for Rec.709 / exact RGB8 luma, strided
  f32 & Q8 row accumulation, margin-crop scanning, and Gray8->RGB8 expansion.
- `crates/kindle-ime/` — Zero-dependency offline Pinyin IME and soft-keyboard
  state machine (`Dictionary::from_tsv`, 12-wide beam search, prefix
  completion, partial-prefix commit, configurable page size, optional atomic
  Unicode scalar limits; see `docs/t4-roadmap.md`).
- `crates/kindle-text-layout/` — Zero-dependency CJK/Latin pure-text line
  breaking (`kinsoku` 避头尾 rules, combining-mark clustering, Latin word wrap)
  and responsive pagination engine (`paginate`, `paginate_paragraphs`,
  pluggable `GlyphMeasurer`, `page_for_byte_offset`; see `docs/t6-roadmap.md`).
- `crates/slint-backend-kindle/` — Unified Slint 1.17.1 Kindle platform backend
  built on `kindle-hw` (direct Gray8 reader frames, `PrerenderedFrameCache`
  with automatic offscreen buffer recycling, CRC32-checked persistent software
  `glyph_cache`, `configure_window_geometry`, frame-first event-loop scheduling,
  `poll(0)` touch preemption, optional `fontdb-stage` / `startup-draw-diagnostics`
  / `static-default-font` / orientation features, and `FrameObserver` trait).
- `ui/` — Shared four-layer Slint E-ink UI kit (`@kindle-ui`, see
  `docs/t3-ui-kit-spec.md`): Layer 1 `ui/base/` (`KindleTheme`, atomic widgets,
  commit-on-release `KindleSlider`, `KindleSleepScreen`), Layer 2
  `ui/reader/common/` (mode-agnostic reader HUD chrome, responsive settings
  primitives, `KindleFrontlightPanel`, `KindleRefreshPolicyPanel`,
  `KindleCatalogShell`, overlays), Layer 3a `ui/reader/comic/`
  (`ComicReadingPanel`, `ComicPicturePanel`, `ComicChapterCatalog`,
  `ComicThumbnailGrid`), Layer 3b `ui/reader/text/` (`TextTypographyPanel`,
  `TextFontPicker`, `TextTapZonePicker`, `TextContentsOverlay`), `ui/keyboard/`
  (`KindleTouchKeyboard` paired with `kindle-ime`), and `ui/shell/` (T5-A &
  T6-C/D shared app chrome, navigation, tabs, search bar, book list & download
  rows, settings, cover cards, empty states, QR card, action sheet, modal
  dialogs, banner, toast, 4-step waiting indicator, and startup splash; see
  `docs/t5-roadmap.md` and `docs/t6-roadmap.md`), all compile- and
  software-render verified across KSC/KPW6 light/dark profiles by
  `crates/kindle-ui-check`.
- `c/launcher/` — Static C11 native launcher primitives (`kindle_launcher.h`)
  and parameterized supervisor lifecycle core (`kindle_supervisor.h`):
  `/proc/<pid>/stat` kernel snapshots, PID-reuse-safe child signaling, WM
  (`awesome` / `KPPMainApp`) `SIGSTOP`/`SIGCONT` tracking, `/mnt/base-us`
  read-only VFAT probes, `prettyversion.txt` + allowlist parsing, atomic
  `0700` lock-directory acquisition/release, ext3 mirror + `KHOT0001` prefetch,
  and cooperative `SIGUSR1`/`SIGUSR2` sleep-cycle timeout tracking (see
  `docs/t6-roadmap.md`).
- `sh/kindle-launcher-lib.sh` — BusyBox `ash`-compatible POSIX shell library
  mirroring the `/proc` snapshot, allowlist, record, and native-launcher exec
  helpers for app `launch.sh` scripts.
- `sh/kindle-cross-build-lib.sh` — POSIX shell cross-build prelude providing
  toolchain discovery, `kindle_cargo_build_jobs` (default `10`),
  `kindle_cargo_profile`, `kindle_rustflags_neon`, hardened ARMv7 `zig cc` musl
  static / glibc PIE helpers, binary staging, and notice installation (see
  `docs/build-profiles-benchmark.md`).
- `crates/kindle-ui-harness/` — Zero-extra-dependency KSC/KPW6 headless Slint
  pointer-replay, Gray8 frame diffing, and PNG screenshot capture crate.
- `c/native_query/` — Static C11 Kindle device status batch query helper
  (powerd/Wi-Fi/battery/charging/frontlight/epdcMode via `c/dbus_lipc`),
  typed `com.lab126.powerd` signal subscriber, 160-byte `/dev/fb0` ABI
  probe (`kindle_native_query.h`), evdev/sysfs portrait-sensor discovery
  (`kindle_evdev_probe.h`), and in-process startup snapshot combining `/proc`
  WM scanning, cover-sleep/EPDC D-Bus batching, and double-checked portrait
  calibration (`kindle_startup_snapshot.h`).
- `templates/new-kindle-app/` — Lightweight starter template for onboarding new
  Kindle apps (`Cargo.toml.example`, `build.rs.example`, canonical
  `kindle_device_lock.py` CLI wrapper, and KUAL `menu.json`/`config.xml`).
- `c/dbus_lipc/` — Static C11 direct Unix-socket D-Bus 1.0 client (`AUTH
  EXTERNAL`, pipelined `BEGIN + Hello`, out-of-order `reply_serial` batch LIPC
  queries, and `AddMatch` signal polling with interleaved-signal queueing).

## Verification

Run the full test suite (Rust, Python, native C tests, and optional ARMv7 musl
static cross-compile check) via:

```sh
scripts/test-all.sh
```

Run the release performance regression suite (save/compare JSON baselines or
check ARMv7 NEON codegen) via:

```sh
scripts/bench.sh --out baseline.json --arm-asm
scripts/bench.sh --compare baseline.json --fail-regression-pct 10
```

## Submodule Integration

Consuming repositories pin `kindle-dev-kit` to an explicit commit SHA (for
example under `third_party/kindle-dev-kit`) so offline `--locked --offline`
builds on `test-env` remain deterministic and auditable.
