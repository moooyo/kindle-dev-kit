# T4 Roadmap: Shared IME, Device/Power Policies, Imaging, and Launcher Infrastructure

Following T1 (lock/packaging/hot-pages/D-Bus/linker), T2 (unified `kindle-hw`,
`kindle-fonts`, `slint-backend-kindle`), and T3 (`@kindle-ui` four-layer E-ink
UI kit), T4 extracts the remaining high-duplication modules shared across
`aidokuForKindle`, `weread`, and `bilicomics`.

## Priority Order

1. **T4-A (done): Offline Pinyin IME & Touch Keyboard (`crates/kindle-ime` + `@kindle-ui/keyboard`)**
   - Zero-dependency Rust Pinyin engine (`Dictionary::from_tsv`, 12-wide beam
     search, prefix completion, partial-prefix commit, configurable page size,
     optional atomic Unicode scalar limits).
   - Shared Slint `KindleTouchKeyboard` (KSC/KPW6 responsive, 0 px sharp E-ink
     keys, optional modal input preview, Pinyin/English/Numeric/Symbols,
     candidate bar with pagination, vector Shift/Backspace icons).
   - Eliminates ~2,900 lines of duplicated `src/input.rs` and keyboard `.slint`
     code across all three apps.

2. **T4-B (done): Device Profiles, `powerd` Lifecycle/Sleep Cover Protocol & Font Repack Tooling**
   - Canonical KSC / KPW6 / PW5 / Scribe 2024–2025 device profiles & capability
     tables (`kindle-hw::profile::DeviceProfile`).
   - Shared `powerd` D-Bus lifecycle signal grammar (`PowerdEvent`) and pinned
     `0700` `O_NOFOLLOW` sleep-cover protocol records (`CoverRequest`,
     `CoverReply`, `PrivateRecordDir` in `kindle-hw::powerd`).
   - Build-time OTF fast-startup repacker (`repack_otf_for_fast_startup`) and
     `cmap` Unicode range extractor (`extract_otf_cmap_ranges`) in
     `kindle-fonts::otf`.

3. **T4-C (done): Shared E-Ink Imaging Pipeline (`crates/kindle-imaging`)**
   - Zero-dependency integer Rec.709 RGB/RGBA/LumaA grayscale conversion with
     white-paper alpha compositing (`grayscale`), memory-bounded separable
     row-by-row `Triangle` & `Lanczos3` grayscale resizers (`resize`), and
     versioned 16-level spatial dithering (`Off`, `Bayer8`, serpentine Q8
     `FloydSteinberg`) with ARMv7 NEON-vectorizable 16-lane row quantization
     (`spatial_dither`).

4. **T4-D (done): Shared Native Launcher & `launch.sh` Shell Library + Headless UI Harness**
   - Static C11 launcher primitives (`c/launcher/kindle_launcher.{h,c}`):
     monotonic timing, strict integer/PID parsing, atomic record writes,
     `/mnt/base-us` read-only VFAT probe shortcut, `/proc/<pid>/stat` snapshots,
     PID-reuse-safe child signaling, WM `SIGSTOP`/`SIGCONT` tracking,
     `prettyversion.txt` + allowlist parser, and atomic `0700` lock-directory
     protocol.
   - BusyBox `ash`-safe POSIX shell library (`sh/kindle-launcher-lib.sh`).
   - Reusable KSC/KPW6 headless Slint replay, Gray8 frame diffing, and
     zero-dependency PNG capture crate (`crates/kindle-ui-harness/`).
