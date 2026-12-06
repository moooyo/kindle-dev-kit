# T7 Roadmap: Design Token Completion, High-Leverage UI Gaps, and Native/Build Consolidation

Following T1–T6 across `aidokuForKindle`, `weread`, `bilicomics`, and
`legado-kindle`, a read-only cross-app audit showed that the highest-return
sharing opportunities are (1) closing concrete API gaps in existing
`@kindle-ui` widgets and tokens, (2) extracting a small set of proven
multi-app primitives (`KindleGlyph`, `KindleStorageMeter`, `c/catalog_client`),
and (3) consolidating build-time font/packaging mechanics and hardware
adapters without adding external Cargo dependencies or breaking frozen app
UI baselines.

## Priority Order

1. **T7-A (done): Design Tokens, `KindleGlyph`, `KindleStorageMeter`, and Base Widget Gap Closures**
   - `ui/base/theme.slint` (`KindleTheme`): expose shared structural height
     tokens (`bottom-nav-height`, `tab-strip-height`, `page-bar-height`,
     `keyboard-height`), weak divider role (`weak-line`), common inner gaps
     (`gap-sm`, `gap-md`), and default icon geometry (`icon-size`,
     `icon-stroke`, `icon-stroke-active`), wiring existing shell/keyboard
     components to these tokens while letting apps keep their own page
     margins, palettes, and typography scales.
   - `ui/base/glyphs.slint` (`KindleGlyph`): standalone monochrome E-ink glyph
     component covering the common cross-app icon set (`back`, `close`,
     `search`, `check`, `bookmark`, `toc`, `more`, `refresh`, `light`,
     `settings`, `download`, `prev`, `next`, `sliders`, `trash`, `plus`,
     `wifi`, `wifi-off`, `battery`, `library`, `browse`, `history`,
     `account`, `menu`, `grid`, `list`) with optional pre-raster `image`
     override.
   - `ui/base/widgets.slint`:
     - `KindleActionButton` / `KindleIconButton`: persistent `selected` /
       `selected-fill` state, optional leading `icon` / `icon-source`,
       opt-in `dashed-disabled` outline, and opt-in `focused` ring.
     - `KindleSegmentedControl`: optional multi-column grid (`columns`),
       per-option `disabled-items`, and `locked-selected` visual fill.
     - `KindleStatusBar`: opt-in `show-icons` mode with `wifi-connected`,
       percentage-filled `battery-level`, and trailing `notice`.
     - `KindleHeaderPager`: `hide-when-single`, independent
       `can-previous`/`can-next` overrides, and `jump-enabled`.
   - `ui/shell/content.slint`: `KindleStorageSegment` and `KindleStorageMeter`
     bounded multi-segment E-ink usage bar + 2-column swatch legend.

2. **T7-B (done): Native Catalog Client, Build/Packaging Consolidation, and `powerd` Property Adapter**
   - `c/catalog_client/`: parameterized Kindle native catalog entry client
     (`kindle_catalog_client.c`, per-app `KINDLE_CATALOG_DOCUMENT_PATH`
     supplied at compile time) with mock HTTP + `dlopen` integration tests
     and ARMv7 glibc cross-compile verification.
   - Build & packaging helpers: `tools/arm_elf_check.py` (stdlib 32-bit LE
     ARM ELF admission check), `sh/kindle-cross-build-lib.sh` (POSIX
     cross-build prelude), and `templates/new-kindle-app/build_fonts_helper.rs`
     (zero-runtime-dependency `build.rs` bounded read / `write_if_changed` /
     Unicode range constant generator).
   - `kindle-hw::powerd_props`: thin typed `com.lab126.powerd` integer LIPC
     property adapter (`PowerdLipcTransport` + `PowerdProps`) with caller-
     injected transport and strict hardware range validation.

3. **T7-C (planned): List Row Extensions and Strict-Contract Native Primitives**
   - `@kindle-ui/shell` & `@kindle-ui/reader/common`: extend
     `KindleSearchBar` (IME preedit/underline/caret), `KindleCatalogRow`
     (leading ordinal, multi-select, trailing action slot),
     `KindleBookListRow` / `KindleDownloadRow` (optional cover, sizing,
     trailing slot), `KindleModalDialog` (PW6 bottom-sheet placement,
     confirm-enabled), and `KindleWaitingIndicator` (independent cell
     width/height and true idle state).
   - `kindle-hw`: extend `PrivateRecordDir` (non-blocking fd-relative read
     and no-replace atomic publication) and `bounded_command` (opt-in
     oversize rejection and descendant process cleanup).
