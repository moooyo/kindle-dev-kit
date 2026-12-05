# T6 Roadmap: Sleep/Launcher Coordination, Text Pagination, and New-App Onboarding

Following T1–T5 (shared across `aidokuForKindle`, `weread`, and `bilicomics`,
and now onboarding `legado-kindle`), T6 consolidates the remaining lifecycle
coordination layers and pure-text reading infrastructure.

## Priority Order

1. **T6-A (done): Unified Sleep & Launcher Coordinator Layer + T5 Feedback Polish**
   - `kindle-hw::sleep_runtime`: generic `SleepCoverRuntime<Request>`
     (`CoverProgress::{Stock, Pending, Presented}`) and deterministic
     `ManagedSleepCoordinator` (`SleepPhase` / `SleepAction`) for cooperative
     launcher–app suspend/cover/resume handshakes.
   - `kindle-hw::wake_guard`: added non-blocking timed `WakeGuard::shutdown(timeout)`
     retaining the worker handle on timeout (addressing WeRead's lifecycle test
     requirement).
   - `kindle-hw::dbus_powerd` & `kindle-hw::powerd`: added
     `PowerdEvent::{ExitingScreenSaver, UsbConfigured}`, non-blocking
     `poll_signal_nonblocking()`, and single-connection interleaved
     `lipc_get_string()` (addressing BiliComics' single-socket D-Bus observer
     requirement).
   - `c/launcher/kindle_supervisor.{h,c}`: parameterized static C11 supervisor
     lifecycle helpers (ext3 mirror + `KHOT0001` prefetch, atomic lock + WM
     pause/resume, and `SIGUSR1`/`SIGUSR2` sleep-cycle timeout state machine).
   - `kindle-fonts::bootstrap`: two-stage startup/deferred font orchestrator
     (`FontBootstrap`, `FontFaceSpec`, `FontFaceRole`) with on-demand coverage
     promotion.

2. **T6-B (done): Shared CJK Pure-Text Pagination Engine (`crates/kindle-text-layout`)**
   - Zero-dependency pure-`std` CJK/Latin line-breaking and pagination crate
     (`kinsoku` 避头尾 punctuation + combining-mark clustering, pluggable
     `GlyphMeasurer` + `EstimateMeasurer`, first-line indent, paragraph
     spacing, justification flags, and $O(\log P)$ UTF-8 byte-offset lookup).

3. **T6-C (done): E-Ink QR Pairing Card & New-App Starter Template**
   - Crisp non-antialiased `@kindle-ui/shell` `KindleQrCard` (always-white quiet
     zone for reliable scanning in dark mode, `image-rendering: pixelated`) +
     `kindle-imaging::render_qr_matrix_gray8` integer-scaled binary QR bitmap
     renderer.
   - Lightweight new-app starter template under `templates/new-kindle-app/`
     (`Cargo.toml.example`, `build.rs.example`, `scripts/kindle_device_lock.py`,
     KUAL `menu.json`/`config.xml`, and setup README).

4. **T6-D (done): Additional `@kindle-ui/shell` Universal App Controls**
   - `ui/shell/extras.slint`: `KindleSearchBar`, `KindleTabStrip`
     (`KindleTabItem`), `KindleBookListRow`, `KindleDownloadRow`,
     `KindleWaitingIndicator`, `KindleActionSheet` (`KindleActionSheetItem`),
     `KindleBanner`, and app-level `KindleToast`, all compile- and
     software-render verified across KSC/KPW6 light/dark profiles (96 total
     smoke render states).
