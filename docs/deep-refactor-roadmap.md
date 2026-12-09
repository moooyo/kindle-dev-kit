# Deep Architectural Refactoring Roadmap

This document defines the multi-wave technical overhaul spanning `kindle-dev-kit` and its four independent downstream Kindle applications: `weread`, `legado-kindle`, `bilicomics`, and `aidokuForKindle`.

---

## 1. Architectural Invariants

1. **Five Independent Repositories, Four Independent Releases, One Shared Submodule**
   - `weread`, `legado-kindle`, `bilicomics`, and `aidokuForKindle` remain independent Git repositories and ship independent release ELFs and installation packages.
   - All shared platform runtimes, daemons, UI/rendering/layout/imaging engines, unified reader components, build/packaging/lint tooling, and shared assets live in the single shared submodule `third_party/kindle-dev-kit`.
   - Any single app must install and run standalone; when multiple apps are installed on the same Kindle, they idempotently share `/var/local/kindle-shared` (fonts, binary IME dictionary, CA bundle, and the resident `kindled` platform daemon).

2. **Zero Legacy Compatibility Burden**
   - Because the suite is pre-release, caches, IPC frames, directory layouts, manifests, and dead historical code are redesigned cleanly without backward-compatibility shims.

3. **Unified Reader Rendering & Control Plane (`kindle-reader-kit`)**
   - All four apps share **one rendering substrate (`PageScene`), one media/zoom pipeline (`kindle-imaging`), one Layer Compositor, one `ReaderView` + `ReaderController`, and one `ReaderControlPanel` component**.
   - Text pages (pure novels as well as illustrated EPUB/HTML chapters with inline images) and comic pages render through the same pipeline without duplicating UI or image infrastructure:
     - `PageScene::FullBleedRaster` preserves a zero-copy direct-scanout fast path straight to `/dev/fb0` for full-screen comic pages.
     - `PageScene::Composite` renders shaped text runs, inline/block raster images, vector decorations, and EMR ink strokes on one page, sharing per-tile E-ink waveform arbitration (`UiGray` + `PhotoRaw`) and tap-to-zoom lightbox (`ZoomPan`) across books and comics.
   - Only the upper document flow (`TextFlow` vs. `ComicFlow`) and the declarative control-panel configuration (`ControlProfile::Text` vs. `ControlProfile::Comic`) branch by mode; app-specific business actions attach via typed `ReaderExtensionSlot`s instead of forking reader UI.

4. **Two Performance North Stars Only**
   - **First-screen time**: from launch trigger to actual first-screen display (excluding any loading/splash screen).
   - **Reading page-turn time**: from page-turn trigger to stable next-page display (excluding full-screen refreshes).

5. **Dual-Device Coverage & Verification Discipline**
   - Primary target: **Kindle Scribe (KSC, 1860×2480, Wacom EMR)**. Compatible target: **Kindle Paperwhite 6 (KPW6, 1264×1680 / 1272×1696)**.
   - Every wave passes all automated checks on `test-env` (Linux, ARMv7 cross-build, QEMU-arm NEON tests, golden-frame visual regression, soak tests) before acquiring the exclusive physical Kindle lock for on-device verification and release deployment.

---

## 2. Target System Architecture

```text
+-----------------------------------------------------------------------------+
|  4 Independent App Repos (Thin Business Layer + Declarative kindle-app.toml)|
|  weread          | legado-kindle      | bilicomics        | aidokuForKindle |
|  WeRead API/sync | QuickJS + 5-stage  | Batch ImageToken  | Pooled WASM +   |
|  thoughts/OTP    | rules + relay      | signing pool/pay  | repo + cookies  |
+-----------------------------------------------------------------------------+
                                      |
                         third_party/kindle-dev-kit
                                      v
+-----------------------------------------------------------------------------+
|  kindle-reader-kit (Single Shared Reader Component & Control Plane)         |
|  - ReaderController: chrome, gestures, progress debounce, bookmarks, ink    |
|  - ReaderControlPanel: shared tabs + ControlProfile::{Text,Comic} + slots   |
|  - PageScene::{FullBleedRaster, Composite} + shared ZoomPan lightbox        |
+-----------------------------------------------------------------------------+
|  Core Engines                                                               |
|  - kindle-eink-ui: 4-layer compositor, constraint Flexbox/Grid, focus/a11y  |
|  - kindle-text-layout: rustybuzz + BiDi + hyphenation + CSS-subset boxes    |
|  - kindle-imaging: fused L1 streaming NEON pipeline + strip/spread/panel    |
|  - kindle-local-import: safe ZIP/EPUB3/CBZ, GBK/Shift-JIS, offset chapters  |
+-----------------------------------------------------------------------------+
|  Platform Runtime & Shared Tooling                                          |
|  - KindleAppRunner: CLI, fonts/IME, panic/log bridge, preview, benchmarks   |
|  - kindled (C11 resident daemon, <150 KiB RSS): D-Bus/Upstart/power/USB/fb  |
|  - EPDC pipeline: UPDATE_SUBMISSION fence, direct scanout, EMR A2 fast path |
|  - Zero-copy assets: dict.kime (mmap trie), ext3 mmap glyph cache, CA cert  |
|  - Unified build/package/launcher/lint + QEMU/golden/soak verification      |
+-----------------------------------------------------------------------------+
```

---

## 3. Wave-by-Wave Execution Plan

Waves are designed for incremental delivery and high parallelism. **Wave 2 and Wave 3 are decoupled and can execute concurrently after Wave 1.**

| Wave | Theme | Parallelism | Key Deliverables | Physical Device Gate |
|---|---|---|---|---|
| **Wave 0** | Critical bug fixes, dead-code removal & observability | 5 repos in parallel (SDK first) | Fix confirmed regressions/bugs, remove ~100k LOC dead code & repo bloat, enable panic/log telemetry and `--check-app` | Baseline re-measure |
| **Wave 1** | Submodule platformization, declarative builds & test parity | SDK first -> 4 apps parallel | `kindle-app.toml`, unified build/package/launcher, ELF slimming, versioned shared assets, QEMU/golden/soak/full `--preview` | Optional smoke |
| **Wave 2** | Resident `kindled` daemon, `<100 ms` submit & low-latency turns | 3 SDK tracks parallel | `kindled`, overlapped first-screen + takeover, `UPDATE_SUBMISSION` + direct scanout, EMR non-degrading fast path, zero-copy assets | Mandatory perf verify |
| **Wave 3** | Layer compositor, publication typography/imaging & `kindle-reader-kit` | 3 SDK tracks parallel | 4-layer compositor, Flexbox, `rustybuzz` rich boxes, fused streaming imaging, single unified `PageScene` reader & control panel | Dual-device golden + Scribe UX |
| **Wave 4** | Deep per-app domain refactors & unified reader migration | 4 apps fully parallel | Delete 4 forked reader UIs; overhaul Legado QuickJS/rules, Aidoku WASM/sources, WeRead sync/HTML, BiliComics streaming/signing | End-to-end 4-app verify |
| **Wave 5** | Full-matrix dual-device soak & 4 independent release bundles | Full stack | Complete KSC+KPW6 matrix, build & deploy 4 official Fat-LTO release bundles + shared assets to physical Scribe | Official release deploy |

---

### Wave 0: Critical Fixes, Dead-Code Removal & Observability Baseline

**Execution order:** Complete Track 0A in `kindle-dev-kit` and merge to `main`, then execute Tracks 0B–0E in parallel across all four app repositories.

#### Track 0A (`kindle-dev-kit`)
- Fix KPW6 default dimensions (`1236x1648` -> KPW6 native geometry) and `FrameRenderSpec.rotation` unit mismatch (`0..=3` enum index vs. degrees) in [crates/kindle-comic-kit/src/prefetch.rs](../crates/kindle-comic-kit/src/prefetch.rs).
- Fix `LightCapabilities::from_profile` call in [crates/kindle-eink-ui/src/kindle_loop.rs](../crates/kindle-eink-ui/src/kindle_loop.rs) passing `profile.name()` instead of `profile.id()`, which caused `Scribe3NoFrontlight` to falsely advertise frontlight support.
- Fix hot-page prefetch target path in [templates/new-kindle-app/packaging/kindle/app_launcher.c](../templates/new-kindle-app/packaging/kindle/app_launcher.c) to warm the mirrored ext3 cache executable instead of the `/mnt/us` FUSE inode, and move `record_hot_pages` to immediately after Frame #0 instead of process exit.
- Add unified observability in `kindle-diag`: install a `log::Log` bridge into the rolling diagnostic log and a `std::panic::set_hook` that atomically writes `last-crash.json` (version, Git SHA, active screen, panic message/location, `/proc/self/status` VmRSS) prior to abort; log child exit status/signals in [c/launcher/kindle_supervisor_runner.c](../c/launcher/kindle_supervisor_runner.c).
- Harden `SharedFontBundle` fallback loading: store embedded startup subsets strictly under the `"StartupSansSC"` stem (never `"NotoSansSC-Regular"`) and prefer full font families over subsets by priority + `mtime` rather than lexicographical filename ordering.

#### Track 0B (`bilicomics`)
- Migrate `src/eink_ui/fonts.rs` to the hardened shared-font fallback API, eliminating `/var/local/kindle-shared` subset poisoning across apps.
- Remove dead `vendor/bili-protocol/legacy_v5` (~50k LOC unused Mbed TLS), `vendor/bili-protocol/portable`, and ~5,500 LOC of orphaned pre-SDK modules (`src/platform/` except profile, `src/power_events/`, `src/native_presentation.rs`, `src/app_cache.rs`, legacy `src/reader.rs`).
- Wire `repo_lint.py --check-app .` into verification scripts and enable unified panic/log initialization.

#### Track 0C (`aidokuForKindle`)
- Remove UI-thread synchronous re-encoding in `src/eink_ui/imaging_bridge.rs` (`pack_prepared_page_to_fb` allocating ~13.8 MiB and discarding `prepared.image` on every warm hit) and cache active-chapter bookmarks in memory instead of querying SQLite on every page turn (~50 ms page-turn win on Scribe).
- Add `wasmi`, `wasmi_core`, and `wasmi_ir` to `[profile.release.package.*] opt-level = 3` in `Cargo.toml`.
- Add stale ext3 launcher detection to `src/native_launcher/launcher.c` and `/var/local/aidoku-app-cache` invalidation to KPM `install.sh`/`uninstall.sh`.
- Delete orphaned legacy modules (`reader.rs`, `reader_timing.rs`, `gestures.rs`, `native_query.rs`, `startup_*`), wire `repo_lint.py --check-app .`, and enable panic/log initialization.

#### Track 0D (`weread`)
- Remove ~35k LOC of dead Slint-era code (`src/reader.rs`, `src/reader/layout_budget.rs`, `src/reader_caret_font.rs`, `src/book_assets.rs`, `src/store_chapter_state.rs`, `src/input.rs`, `src/diagnostics.rs`, unused 99% of `src/jobs.rs` / `src/jobs_download_scheduler.rs`, and 2,094 LOC of custom C supervisor/frame-guard/native-query helpers).
- Drop `owned_ttf_parser`, remove the duplicate 1.3 MB embedded `dictionary.tsv` in `src/input.rs`, and purge unused 51 MB font archives and 95 MB legacy Slint ZIP from the repo tree.
- Fix EMR saved-stroke disappearance in `src/main.rs` when drawing a new stroke on a page with existing saved annotations; wire `repo_lint.py --check-app .` and panic/log initialization.

#### Track 0E (`legado-kindle`)
- Fix `packaging/kual/set-profile.sh` to accept `pw6` alongside `scribe`/`paperwhite`.
- Defer `request_visible_shelf_covers()` out of `set_proxy()` into a post-Frame-1 hook so Tokio/`reqwest`/`rustls` never initialize on the cold-start critical path.
- Add `kindle-book-kit`, `png`, `image-webp`, `miniz_oxide`, and `fdeflate` to `[profile.release.package.*] opt-level = 3`; fix saved EMR stroke replay when revisiting pages in `src/main.rs`; wire `repo_lint.py --check-app .` and panic/log initialization.

**Wave 0 Exit Gate:** All 5 repos pass full `test-env` test suites and `repo_lint.py --check-app`; merged & pushed to `main`; physical Scribe baseline re-measured and recorded.

---

### Wave 1: Submodule Platformization, Declarative Builds & Test Parity

**Execution order:** Build declarative infrastructure & test harnesses in `kindle-dev-kit`, then migrate all 4 app repos in parallel.

- **Declarative App Manifest & Unified Build/Package/Launcher:** Provide unified `tools/build_app.py`, `tools/package_app.py`, and one parameterized C launcher (`kindle-launcher`) inside `kindle-dev-kit`. Each app repo keeps only a concise declarative `kindle-app.toml` (app ID, metadata, KUAL/KPM fields, Cargo features) and deletes its custom `build-kindle.sh`, `launch.sh`, and `*_launcher.c`.
- **Shared `KindleAppRunner` & Independent ELF Slimming:** Extract duplicated CLI parsing, runtime setup, font/IME discovery, hot-page recording, and `--bench-perf` harnesses into `kindle-dev-kit`. Slim each independent ARMv7 ELF by **30–40%** by dropping the `image` crate in favor of `kindle-imaging` direct-luma decoders, eliminating dual JPEG and triple Deflate stacks, externalizing `webpki-roots` (~300 KB/app) to `/var/local/kindle-shared/certs/ca-bundle.pem`, and removing unnecessary multi-thread Tokio instances.
- **Cross-Repo Dependency & Submodule Governance:** Maintain a canonical `Cargo.lock` in `kindle-dev-kit`, extend [tools/repo_lint.py](../tools/repo_lint.py) `--check-app` to detect version drift, forbidden/duplicate dependencies, and missing `-O3` overrides on hot crates, and add `tools/sync_apps.py` to audit and bump the submodule across sibling repos deterministically.
- **Versioned Shared Assets & Capability Probing:** Add a schema-versioned `/var/local/kindle-shared/manifest.json` checked at app startup with clear in-app degraded-mode notices if full CJK fonts or IME dictionaries are absent. Replace static exact-firmware allowlist lockouts with runtime `/dev/fb0` and D-Bus capability probes so Kindle OS updates do not brick installed apps.
- **Close Testing & Preview Gaps:**
  - Run ARMv7 `c-neon` unit tests under `qemu-arm` in CI.
  - Add automated **golden-frame visual regression** (`HeadlessBackend::encode_png`) across `(4 apps x {KSC, KPW6} x {light, dark} x {portrait, landscape})`.
  - Upgrade `--preview` ([crates/kindle-eink-ui/src/preview.rs](../crates/kindle-eink-ui/src/preview.rs)) to run on real `EventLoopCore` + `AppProxy` + `TimerQueue` + stylus simulation across all 6 `DeviceProfile`s.
  - Add a Linux-host **soak harness** (500 page turns + 100 sleep/wake cycles) asserting bounded RSS and zero FD leaks.

**Wave 1 Exit Gate:** All 4 apps build independent release packages solely via `kindle-app.toml`; QEMU-arm NEON, KSC+KPW6 golden regression, and soak tests pass in CI; `--preview` drives real async flows end-to-end.

---

### Wave 2: Shared Resident `kindled` & `<100 ms` Submit / Low-Latency Turns

**Goal:** Drive first-screen submission under `100 ms` (panel complete ~180–220 ms), bring non-flashing comic turns near hardware waveform floors (`GL16` ~240–270 ms), and achieve zero-downgrade low-latency EMR handwriting. Runs in **3 parallel SDK tracks** (concurrently with Wave 3).

#### Track 2A: Idempotent Resident Daemon (`kindled`) & Overlapped Cold Start
- Implement a tiny static C11 resident daemon `kindled` (`<150 KiB` RSS) in `kindle-dev-kit`, idempotently provisioned with version checks to `/var/local/kindle-shared/bin/kindled` by any app's standalone installer.
- `kindled` owns persistent authenticated D-Bus & Upstart P2P connections (with auto-reconnect and cached Upstart object paths), queued sleep/wake/USB-unmount state handling, frontlight/WiFi/battery RPCs (eliminating all periodic `lipc-get-prop`/`lipc-set-prop` subprocess forks and duplicate Rust D-Bus/evdev/hot-pages code), and crash recovery of `/dev/fb0` `grayscale`/rotation state.
- Launch apps via an abstract Unix socket `@kindled`; spawn the Rust binary immediately before display takeover, overlap Frame #0 layout + rasterization with `statusbar`/`awesome` quiesce (gating only the final blit + ioctl on `DISPLAY_READY`), and defer Serif font, touch/stylus, frontlight, and worker/Tokio startup into the ~110 ms EPDC panel-drive window.
- Store active runtime SQLite (`WAL + NORMAL`) and warm glyph caches on `/var/local/` ext3, flushing durable snapshots back to `/mnt/us` on sleep, exit, or `usbConfigured`.

#### Track 2B: EPDC Concurrency Pipeline & Direct Scanout
- Separate `MXCFB_WAIT_FOR_UPDATE_SUBMISSION` (buffer ownership fence, ~5–15 ms) from `MXCFB_WAIT_FOR_UPDATE_COMPLETE` (visual completion fence) in [crates/kindle-eink-ui/src/runtime.rs](../crates/kindle-eink-ui/src/runtime.rs), inspect `UpdateMarkerData.collision_test`, and leverage `FBIOPAN_DISPLAY` where virtual framebuffer double-buffering is available.
- Add a **Direct Scanout bypass** for `PageScene::FullBleedRaster`: copy directly into `/dev/fb0`, skipping the 4.61 MiB `shadow` intermediate copy and 1,170-tile hashing.
- Provide a dedicated non-blocking `A2`/Pen submission path for Wacom EMR strokes that cannot be silently downgraded to 260 ms `GL16` by `is_fb_rect_binary`.
- Automatically schedule a silent post-Frame-0 `GL16` text refinement pass after `FastFirstScreen { fast_text: true }`.

#### Track 2C: Zero-Copy Binary Assets & Lock-Free Metrics
- Compile Pinyin `dictionary.tsv` offline into a `MAP_SHARED` read-only binary trie (`dict.kime` -> 0 ms parse, ~0 KiB private heap, shared across all apps).
- Replace heap-fragmenting `eink-glyph-cache.bin` deserialization with an ext3 `mmap`-backed fixed open-addressed hash table.
- Cache parsed SFNT table offsets inside `SkrifaFace` with thread-local advance/kerning caches (eliminating per-character `Mutex` contention); switch `Ui::text_page` / `rich_text_page` end-to-end to `Arc<LaidOutPage>`.

**Wave 2 Exit Gate:** 100-cycle sleep/wake + crash-recovery soak tests pass; physical Scribe benchmarks confirm material reductions in first-screen and page-turn latency vs. Wave 0 baseline.

---

### Wave 3: Core Engines & Unified `kindle-reader-kit`

Runs in **3 parallel SDK tracks** (concurrently with Wave 2).

#### Track 3A: `kindle-eink-ui` Layer Compositor & Responsive Core
- Introduce an explicit **4-layer compositor** (`ContentLayer`, `InkVectorLayer`, `ChromeOverlayLayer`, `ModalLayer`) compositing dirty tiles in a single pass—eliminating UI-over-ink flash/erasure and removing the 4.6 MiB `ink_clean_snapshot` RAM tax.
- Replace the 2-pass layout engine with a constraint-based Flexbox/Grid engine (fixing `Flex` + `Fit` collapse and post-flex text re-measurement), reconcile KPW6 native `(1272, 1696)` geometry, and add `dp`-based responsive layouts (KSC split/side panels vs. KPW6 compact bottom sheets).
- Add a first-class Focus Tree, hardware button routing, multi-line text editing, and semantic accessibility tree.

#### Track 3B: `kindle-text-layout` & `kindle-local-import`
- Upgrade `kindle-text-layout` to a real OpenType **Shaped-Run** engine (`rustybuzz` + `unicode-bidi` + `unicode-linebreak` + `hyphenation`) keyed by `(FontId, weight, style, size)`, fixing bold/italic/code width overflow, combining mark placement, hyphenation, and Japanese small-kana kinsoku.
- Retire the dead `rich.rs` split in favor of a single **Block/Inline CSS-subset box model** supporting inline/block images, vertical text (`tategaki`), ruby/furigana, lists, tables, footnotes, and persistent chapter pagination indexes.
- Upgrade `kindle-local-import` to own bounded ZIP/EPUB3/CBZ reading (`vendor/zip` + zip-bomb guards), `encoding_rs` GBK/GB18030/Shift-JIS detection, proper XML/NCX/NAV/cover/RTL parsing, and zero-copy byte-offset chapter indexing.

#### Track 3C: `kindle-imaging` & Unified `kindle-reader-kit`
- **Fused L1 Streaming `kindle-imaging` Pipeline:** Fuse `decode -> crop -> Q15 Lanczos/Triangle resize -> contrast/unsharp LUT -> blue-noise/Bayer8 dither -> NEON 8x8 transpose` into pooled full-frame scanout buffers in a single pass; split worker threads into dedicated foreground-turn workers vs. background-prefetch workers; add seamless multi-image tiled `VerticalStrip` compositing, `DoubleSpread` pairing/auto-split, background `PanelSplit` detection, and shared `ZoomPan`.
- **Unified `kindle-reader-kit`** (consolidating and replacing separate `kindle-book-kit` and `kindle-comic-kit`):
  - **Unified Rendering Model (`PageScene`):** `PageScene::FullBleedRaster` (direct scanout) and `PageScene::Composite` (shaped text + `kindle-imaging` inline images + vectors + EMR ink), sharing one media cache, one per-tile waveform arbiter, and one `ZoomPan` lightbox for both comics and book illustrations.
  - **Unified Reader Component (`ReaderController` + `ReaderView` + `ReaderControlPanel`):** Single chrome/panel component across all 4 apps; common tabs (TOC/Bookmarks, Display/Frontlight/Refresh/Orientation, Progress) are identical everywhere; mode-specific settings switch declaratively via `ControlProfile::Text` vs. `ControlProfile::Comic`; app-specific actions plug in via typed `ReaderExtensionSlot`s; built-in text-anchored reflowable EMR ink and thread-local prelayout metric caching.

**Wave 3 Exit Gate:** Standalone `kindle-reader-kit` showcase passes full KSC + KPW6 golden-frame suites (pure text, illustrated text, vertical text, single/spread/vertical-strip/panel comics, ink overlays) and interactive Scribe verification.

---

### Wave 4: Deep Domain Refactors Across All Four Apps

All four app repos execute **fully in parallel**, deleting ~3,500+ LOC of duplicated reader UI and migrating onto `kindle-reader-kit` and `KindleAppRunner`:

#### Track 4A (`legado-kindle`)
- Replace the 4,000-line hand-rolled `src/js_engine.rs` with embedded **QuickJS** (memory-capped and interrupt-sandboxed) + complete Legado host bridge (AES/DES/3DES/SM4, SHA/HMAC, SQLite-persisted `cache.*` and `cookie.*`, `jsLib`, `book`/`chapter` globals, lightweight `Jsoup` shim) + bounded `fancy-regex` fallback.
- Complete the 5-stage rule pipeline: streaming `Search/Explore` -> `BookInfo` (`init`, `tocUrl`) -> `TOC` (`nextTocUrl`, `-` reverse, volumes) -> `Content` (`nextContentUrl`, purify, fix `@html` to preserve raw inner HTML) -> `ChangeSource` (fetch new TOC + fuzzy title alignment), full JSONPath, per-source rate limiting, and 4 MiB response caps.
- Decompose the 2,513-line `App` god-object, move batch-cache writes to a single background DB writer, add an optional **LAN/companion relay protocol** for Tier-4 `webView`/Cloudflare sources, and attach `ChangeSource`/`Purify`/`OfflineCache` via `ReaderExtensionSlot`s.

#### Track 4B (`aidokuForKindle`)
- Pool live `WasmSource` instances with persistent `SourceManager` and cross-call rate limiters; wire `process_page_image` into fetch/download pipelines to support tile-scrambled sources.
- Complete the Aidoku v0.7/v0.8 host contract: `get_filters`/`get_home` + filter UI, mutable `html.*` DOM ops, non-UTF-8 decoding (`encoding_rs`), IANA timezones (`chrono-tz`), concurrent `net.send_all`, safe cross-origin redirects, realistic User-Agent, and a persistent per-source Cookie Jar with companion-device cookie import for Cloudflare-gated sources.
- Wire repository browser/installer and download queue into UI (pruning unreachable legacy branches), remove single-purpose multi-thread Tokio (`http_body.rs`), and attach `SourceSettings`/`Download`/`Tracking` via `ReaderExtensionSlot`s.

#### Track 4C (`weread`)
- Refactor the 10,596-line `src/store.rs` into a clean ~1,200-line single-writer WAL repository eliminating N+1 queries; replace 2,347-line `src/import.rs` with `kindle-local-import`.
- Wire 4-digit OTP QR login (`QrLoginState::NeedCode`), add web-cookie-only fallback when Skills API key is absent, persist `ChapterReadHints` across chapters, and move cover decoding off the UI thread.
- Connect inline chapter illustrations (`PageScene::Composite` + shared `ZoomPan` lightbox), cloud highlights/thoughts/reviews, and real reading-duration (`elapsed_seconds`) sync; attach `Thoughts`/`Highlights`/`Stats` via `ReaderExtensionSlot`s.

#### Track 4D (`bilicomics`)
- Overhaul online reading to batch `ImageToken` calls (8–20 pages/batch), route through quota-bounded caching (removing unbounded `online-pages/`), insert completed pages incrementally without clearing `ComicPrefetchPipeline`, and eliminate decode-and-discard validation + double scaling.
- Migrate webtoons to `kindle-reader-kit`'s native multi-image tiled `VerticalStrip` engine.
- Rewrite the Go signing WASM pool (pointer/generation cache keys replacing double multi-MB `memcmp`, slab recycling in `finalizeRef`, hash-table string interning, `getrandom`), replace `-Oz` hand-rolled `crypto_primitives.rs` with `-O3` constant-time RustCrypto crates, wire cookie renewal, reading-history sync, categories, and episode unlock/wallet, and attach `Unlock`/`Download` via `ReaderExtensionSlot`s.

**Wave 4 Exit Gate:** All 4 apps pass unit/integration suites, live-source smoke verification, KSC+KPW6 golden regression, and `repo_lint.py --check-app`.

---

### Wave 5: Full-Matrix Verification & Official Independent Release Delivery

- Run the full `test-env` verification matrix across all 5 repositories (Rust, C, Python, ARMv7 Fat-LTO cross-builds, QEMU-arm NEON, KSC+KPW6 golden regression, and 500-turn / 100-sleep soak tests).
- Merge and push `main` in dependency order (`kindle-dev-kit` -> 4 apps), then build 4 independent official Fat-LTO release bundles plus the updated `/var/local/kindle-shared` asset pack (`kindled`, `dict.kime`, full Noto fonts, CA bundle, `manifest.json`).
- Acquire the physical Kindle exclusive lock, deploy shared assets and all 4 official bundles to physical Kindle Scribe (preserving `/mnt/us/*/data`), verify end-to-end online/offline flows, record final first-screen and page-turn performance metrics, clean temporary artifacts, and release the lock.

---

## 4. Governance & Risk Controls

- **Submodule Synchronization Cadence:** Every wave closes with a clean `kindle-dev-kit` `main` anchor commit followed immediately by synchronized bumps across all 4 app repos, preventing long-lived SDK skew.
- **Physical Device Lock Discipline:** Never hold the exclusive Kindle lock while debugging, editing code, or waiting on builds; run `test-env` first, acquire the lock only when artifacts and scripts are ready, clean temporary files on device, and release immediately.
- **Key Risk Mitigations:**
  - *Kindle 5.19+ firmware drift:* Capability probing replaces exact-firmware lockouts (Wave 1), and all OS/D-Bus/Upstart coupling is isolated inside `kindled` (Wave 2).
  - *512 MiB KPW6 memory ceiling:* Enforced by 500-page soak tests (Wave 1), `MAP_SHARED` `dict.kime` & glyph tables (Wave 2), and streaming tiled strips + bounded media budgets (Wave 3).
  - *Anti-bot / Cloudflare sources:* Handled pragmatically via optional companion relay (`legado-kindle`) and companion cookie import (`aidokuForKindle`) in Wave 4 rather than attempting to run a browser engine on Kindle hardware.
