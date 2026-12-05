# T3 Specification: Shared Kindle E-Ink UI Kit (`@kindle-ui`)

This document specifies the four-layer shared Slint UI kit in `kindle-dev-kit/ui/`
for `aidokuForKindle`, `weread`, and `bilicomics`.

## Goals

1. **Unified Kindle E-ink look, feel, and ergonomics** across Kindle Scribe (KSC,
   primary profile) and Kindle Paperwhite 6 (KPW6) without duplicating atomic
   controls, frontlight/refresh drawers, or catalog chrome across three apps.
2. **Strict separation between comic/manga and plain-text reader semantics** so
   comic-only controls (cropping, spread/cover-alone, fit mode, dithering,
   thumbnail grids) never bleed into text readers, and text-only controls
   (typography, indentation, bookmarks/notes tabs) never bleed into comic
   readers.
3. **Zero extra runtime crates and zero cold-startup regression**:
   - Consumed at compile time via `slint-build = "=1.17.1"`
     `CompilerConfiguration::with_library_paths`.
   - Slint compiles only imported components (compile-time tree-shaking).
   - All reader HUD chrome and panels remain lazily mounted behind `if menu:`.
4. **Full i18n and hardware compatibility**:
   - No hard-coded locale strings inside shared UI components; every visible
     label is an `in property <string>` with an English default.
   - Dual night-mode model via `KindleTheme.dark-surface` (software dark
     palette for apps like Aidoku; `false` when using hardware EPDC inversion
     such as WeRead MTK `GCK16`/`GLKW16`/`DUNM`).

## Four-Layer Architecture

```text
kindle-dev-kit/ui/
  index.slint                     # Convenience re-exports of base + reader/common
  base/                           # Layer 1 (T3-A): Design tokens & E-ink primitives
    index.slint
    theme.slint                   # KindleTheme global (KSC/KPW6 + light/dark surface)
    widgets.slint                 # Typography, buttons, segmented control, toggles, rules, status bar, pager
    slider.slint                  # Commit-on-release E-ink slider with +/- steppers, RTL, keyboard, input-epoch
    sleep-screen.slint            # Shared cover / framed typography / optional cover banner sleep screen
  reader/
    common/                       # Layer 2 (T3-A): Mode-agnostic reader HUD, settings primitives & shells
      index.slint
      chrome.slint                # ReaderHeader, ReaderToolbar, ReaderBottomSheet, ReaderProgressBar, TapZoneOverlay
      settings-primitives.slint   # Responsive KSC/KPW6 setting rows, groups, section labels, subsheet header, scale row
      catalog-shell.slint         # Full-screen catalog shell (header, book summary, locate, pager, tabs) & row template
      panels.slint                # FrontlightPanel (0..24 + night + @children slot), RefreshPolicyPanel
      overlays.slint              # ReaderToast, ReaderStateOverlay (loading/error), ReaderDialogCard
    comic/                        # Layer 3a (T3-B): Manga/comic-only settings & chapter/thumbnail catalog
      index.slint
      reading-panel.slint         # ComicReadingPanel (direction/mode/fit/crop/spread/cover-alone) & ComicPicturePanel (refresh/dither/contrast)
      catalog.slint               # ComicChapterCatalog (sort/filter/badges) & ComicThumbnailGrid
    text/                         # Layer 3b (T3-B): Plain-text typography & TOC/bookmarks/notes catalog
      index.slint
      typography-panel.slint      # TextTypographyPanel (root + font/indent/turn subsheets), TextFontPicker, TextTapZonePicker
      catalog.slint               # TextContentsOverlay (TOC / Bookmarks / My Notes 3-tab catalog)
```

### Layer 1: `@kindle-ui/base` (T3-A)

Provides high-contrast, sharp-cornered (0 px radius), animation-free E-ink design
tokens and atomic widgets:

- `KindleTheme` global:
  - `in-out property <bool> scribe: false` — switches spacing, typography, and
    touch sizing between KSC (`true`) and KPW6 (`false`).
  - `in-out property <bool> dark-surface: false` — flips ink/paper/secondary/
    line/fill tokens for software night mode while staying light-paper when
    hardware EPDC night mode handles inversion.
  - `callback refresh(string)` — optional E-ink feedback hook (`"press"`,
    `"release"`, `"fast"`, `"full"`).
- Atomic widgets (`widgets.slint`):
  - `KindleText`, `KindleCaption`, `KindleTitle`, `KindleChevron`
  - `KindleDashedRule`, `KindleDashedOutline`, `KindleProgressTrack`
  - `KindleActionButton`, `KindleIconButton`, `KindleInlineAction`
  - `KindleSegmentedOption`, `KindleSegmentedControl`
  - `KindleToggleRow`, `KindleStatusBar`, `KindleHeaderPager`
- `KindleSlider` (`slider.slint`):
  - Drag updates only the local preview (`shown-value`) and fires `committed(int)`
    strictly on pointer release, stepper click, or keyboard navigation
    (Arrows/Home/End), avoiding costly E-ink re-renders mid-drag.
  - Supports `rtl: bool`, `enabled: bool`, `show-label`, `show-value`,
    `show-buttons`, `commit-unchanged`, and `input-epoch` suspend cancellation.
- `KindleSleepScreen` + `KindleSleepModel` (`sleep-screen.slint`):
  - Covers all three apps' sleep presentations: full-bleed contained cover,
    optional bottom title banner over cover (`show-cover-title-banner`), and
    framed serif title + author fallback.

### Layer 2: `@kindle-ui/reader/common` (T3-A)

Captures every reader control and layout shell shared by both comic and text
readers without coupling to either content canvas:

- **HUD Chrome (`chrome.slint`)**:
  - `KindleReaderHeader`: back button, book title + chapter subtitle, and an
    `@children` trailing-actions slot (e.g., Aidoku bookmark, WeRead bookmark +
    detail, BiliComics download + shelf).
  - `KindleReaderToolbar`: equal-width bottom tool buttons driven by a
    `[KindleReaderToolItem]` model so comic and text modes supply their own tool
    sets (e.g., `toc/mode/picture/brightness` vs `toc/progress/notes/light/type`).
  - `KindleReaderBottomSheet`: crisp top-bordered bottom drawer consuming blank
    taps and hosting any panel via `@children`.
  - `KindleReaderProgressBar`: current/total counter, previous/next chapter
    buttons, and integrated `KindleSlider` with optional RTL direction.
  - `KindleTapZoneOverlay`: dashed tap-zone guidance overlay aligned with
    `kindle-hw::gestures` (`default`, `reversed`, `l-shaped`, `swipe-only`,
    vertical/horizontal).
- **Settings Primitives (`settings-primitives.slint`)**:
  - `KindleSettingSectionLabel`, `KindleSettingRow`, `KindleSettingGroup`,
    `KindleSubsheetHeader`, `KindleScaleRow`.
  - Automatically adapts between KSC stacked/spacious layout and KPW6 compact
    inline rows, including muted dashed `paused` mutex styling (for example
    disabling spread layout while in vertical strip mode).
- **Shared Hardware & Display Panels (`panels.slint`)**:
  - `KindleFrontlightPanel`: 0–24 brightness and warmth rows mapped to
    `kindle-hw::frontlight`, optional night-mode toggle, and an `@children` extra
    slot (for app-specific rows such as Aidoku's image contrast slider).
  - `KindleRefreshPolicyPanel`: full-refresh interval selector mapped to
    `kindle-hw::refresh_policy`, immediate full-refresh action, optional
    display-mode selector (e.g., fast/normal/high-quality/kindle), and an
    `@children` extra slot.
- **Catalog Shell (`catalog-shell.slint`)**:
  - `KindleCatalogShell`: full-screen overlay containing optional status bar,
    return-to-reading header, book summary strip with locate-current action and
    `KindleHeaderPager`, optional tab/filter bar (`[KindleCatalogTab]`), and an
    `@children` body slot for the mode-specific list or grid.
  - `KindleCatalogRow`: unified chapter/entry row with current-item indicator,
    read/muted styling, trailing badge, and subtitle metadata.
- **In-Reader Overlays (`overlays.slint`)**:
  - `KindleReaderToast`, `KindleReaderStateOverlay` (loading / error with retry),
    and `KindleReaderDialogCard` (centered confirmation/choice card with
    `@children` body).

### Layer 3a & 3b: Mode-Specific Reader Suites (T3-B)

- **`@kindle-ui/reader/comic`** (used by Aidoku and BiliComics):
  - `ComicReadingPanel`: direction (LTR/RTL/vertical), optional reading mode
    (page/panel/strip), fit mode (original/screen/height/width), spread &
    cover-alone (automatically disabled in vertical/strip mode),
    capability-gated `show-crop-borders`, plus `@children` for app-specific
    switches (e.g., BiliComics strip overlap).
  - `ComicPicturePanel`: composes `KindleRefreshPolicyPanel` with
    capability-gated `show-dither` (automatically paused in fast mode) and
    `show-contrast` (`-2..+2`).
  - `ComicChapterCatalog` & `ComicThumbnailGrid`: built on `KindleCatalogShell`,
    adding sort direction toggle, all/downloaded/pages tabs, chapter
    order/storage/lock badges, and a responsive 4-col (KSC) / 3-col (KPW6)
    thumbnail grid view.
- **`@kindle-ui/reader/text`** (used by WeRead and future text readers):
  - `TextTypographyPanel`, `TextFontPicker`, `TextTapZonePicker`,
    `TextSubtoolLink`: built on `KindleSettingRow` / `KindleScaleRow` /
    `KindleSubsheetHeader` / `KindleRefreshPolicyPanel` for font size scale,
    book-only toggle, paginated font family picker, font weight, margins, line
    spacing, indentation, paragraph gap, justification, and tap-zone/refresh
    subsheets.
  - `TextContentsOverlay`: built on `KindleCatalogShell` with TOC / Bookmarks /
    My Notes tabs and bookmark/underlined-note rows.

### What Stays in Each App

- **Reader content canvas**: Slint rendering of text lines/highlights/thoughts
  (WeRead) vs manga pages/double-spread/webtoon/zoom/transition cards (Aidoku,
  BiliComics).
- **Business-only modals & workflows**: WeRead thought popups, selection menu,
  and cloud sync conflict resolution; BiliComics episode purchase/unlock cards;
  Aidoku source settings and page-action menus.

## Consuming `@kindle-ui` from an App

In each application's `build.rs` (zero new dependencies; uses existing
`slint-build = "=1.17.1"`):

```rust
use std::{collections::HashMap, path::PathBuf};

let ui_kit = PathBuf::from("third_party/kindle-dev-kit/ui");
let config = slint_build::CompilerConfiguration::new()
    .with_library_paths(HashMap::from([("kindle-ui".into(), ui_kit)]));
slint_build::compile_with_config("ui/app.slint", config)?;
```

Then import only the layers the application needs:

```slint
import { KindleTheme, KindleSleepScreen } from "@kindle-ui/base/index.slint";
import {
    KindleReaderHeader,
    KindleReaderToolbar,
    KindleReaderBottomSheet,
    KindleReaderProgressBar,
    KindleFrontlightPanel,
    KindleRefreshPolicyPanel,
    KindleCatalogShell,
} from "@kindle-ui/reader/common/index.slint";
```

## Verification & Rollout Plan

1. **T3-A (done)**: `docs/t3-ui-kit-spec.md`, `ui/base/`, `ui/reader/common/`,
   and `crates/kindle-ui-check` in `scripts/test-all.sh`.
2. **T3-B (done)**: `ui/reader/comic/` and `ui/reader/text/` with full
   KSC/KPW6 light/dark compile + software-render smoke coverage (60 profile ×
   state combinations).
3. **T3-C (next)**: Adopt `@kindle-ui` in `aidokuForKindle`, capture fresh KSC
   and KPW6 UI/UX baselines under a new dated baseline directory, and verify
   zero startup or page-turn regression on Kindle Scribe.
4. **T3-D**: Adopt `@kindle-ui` in `weread` (`common` + `text`) and `bilicomics`
   (`common` + `comic`) after T2-D completion.
