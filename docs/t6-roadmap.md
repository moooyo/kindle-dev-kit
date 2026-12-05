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

2. **T6-B: Shared CJK Pure-Text Pagination Engine (`crates/kindle-text-layout`)**
   - Callback-measured CJK line breaking (禁则/避头尾 punctuation), first-line
     indent, paragraph spacing, and responsive viewport pagination shared by
     `weread` and `legado-kindle`.

3. **T6-C: E-Ink QR Pairing Card & New-App Starter Template**
   - Crisp non-antialiased `@kindle-ui/shell` `KindleQrCard` and a lightweight
     starter template for new Kindle apps.
