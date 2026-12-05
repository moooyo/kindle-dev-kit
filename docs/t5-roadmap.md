# T5 Roadmap: App Shell UI Kit, System/Wake Primitives, Query Helpers, and Accelerated Imaging

Following T1 (lock/packaging/hot-pages/D-Bus/linker), T2 (unified `kindle-hw`,
`kindle-fonts`, `slint-backend-kindle`), T3 (`@kindle-ui` four-layer reader UI
kit), and T4 (`kindle-ime`, `DeviceProfile`/`powerd`/`otf`, `kindle-imaging`,
C/POSIX launcher primitives, and `kindle-ui-harness`), T5 targets the next tier
of cross-app duplication across `aidokuForKindle`, `weread`, and `bilicomics`.

## Priority Order

1. **T5-A (done): Shared App Shell & E-Ink Widget Layer (`@kindle-ui/shell`)**
   - Pure-Slint, tree-shaken app-chrome and screen building blocks under
     `ui/shell/`:
     - Chrome & navigation: `KindlePageHeader`, `KindlePageBar`,
       `KindleBottomNav` (`KindleNavTab`), `KindleStartupSplash`.
     - Controls & settings: `KindleFilterChip`, `KindleRadioRow`,
       `KindleChoiceTile`, `KindleSettingsSection`, `KindleSettingsRow`,
       `KindleSwipeArea`.
     - Content & dialogs: `KindleCoverCard`, `KindleEmptyState`,
       `KindleModalDialog`.
   - Verified across KSC (`930x1240`) and KPW6 (`632x840`) light/dark profiles
     in `crates/kindle-ui-check` via `kindle-ui-harness`.
   - Eliminates ~1,800–2,200 lines of duplicated `ui/widgets.slint` and
     `ui/startup.slint` code across all three apps while keeping each app's
     bookshelf, store, account, and business screens independent.

2. **T5-B (done): System Status, `WakeGuard`, and Pre-Sleep Network Helpers (`kindle-hw`)**
   - `kindle-hw::system`: `format_local_hhmm()`, `filesystem_free_bytes()`,
     non-blocking deadline/cancellable `bounded_command()`, and FD-safe
     `abort_own_outbound_tcp()` / `abort_tcp_descriptors()`.
   - `kindle-hw::wake_guard`: RAII periodic keep-awake worker (`WakeGuard`,
     `WakeGuardConfig`) shared by WeRead and BiliComics.

3. **T5-C (done): Unified Native Query Helper & `powerd` Observer Core (`c/native_query/` + `kindle-hw::dbus_powerd`)**
   - `c/native_query/kindle_native_query.{h,c}`: static C11 single-roundtrip
     pipelined device status query (powerd state, Wi-Fi, battery, charging,
     frontlight brightness/warmth, epdcMode), typed `com.lab126.powerd`
     signal subscription/polling, and 160-byte `/dev/fb0` ABI probe.
   - `kindle-hw::dbus_powerd`: zero-dependency pure-Rust direct Unix-socket
     D-Bus 1.0 `PowerdObserver` (SASL EXTERNAL, `Hello`, `AddMatch`,
     interleaved signal queuing, `poll_signal`).

4. **T5-D (done): Optional ARMv7 NEON Kernels & Fast Q15 Triangle Resizer (`kindle-imaging` + `c/imaging_neon/`)**
   - `kindle-imaging::triangle_q15`: zero-dependency exact-sum Q15 (`32768`)
     fixed-point separable Triangle grayscale resizer with crop support,
     cooperative cancellation, and L1-cache row-fused streaming (`<= 1 LSB` vs
     `f32`, exact uniform-level invariance).
   - `c/imaging_neon/kindle_imaging_neon.{h,c}`: C11 ARMv7 NEON kernels (with
     bit-identical scalar fallback) for Rec.709 & exact `image` RGB8 luma,
     strided f32 & Q8 vertical row accumulation, white-border margin scanning,
     and Gray8->RGB8 expansion.

5. **T5-E (done): App Tail Cleanups & T5-D NEON Pilot**
   - Aidoku delegates `DeviceProfile` geometry/capabilities to
     `kindle-hw::profile::DeviceProfile` and all 8 shared NEON imaging kernels
     in `src/imaging/cover_neon.c` to `c/imaging_neon/kindle_imaging_neon.c`.
   - Native home-screen catalog entry hooks remain app-local until more than
     one app converges on a single catalog-entry protocol.
