# Kindle Suite UI/UX Design Specification (KS1 & KPW6)

> **Superseded (2026-12-17):** The authoritative UI/UX source of truth is now [`docs/design-handoff/README.md`](design-handoff/README.md) (see [`docs/design-handoff/08-spec-delta.md`](design-handoff/08-spec-delta.md) for every token, widget, shell, and reader delta against this original brief, and [`docs/design-handoff/i18n-zh-CN.json`](design-handoff/i18n-zh-CN.json) for the canonical App-injected `suite.*` string keys).

This document is the original UI/UX design brief for the four independent Kindle E-ink applications powered by `kindle-dev-kit`:

- **WeRead (`weread`)**: Chinese e-book reader with cloud highlights, thoughts, reading statistics, and local EPUB import.
- **Legado (`legado-kindle`)**: Multi-source web novel & local book reader with source management, text purification, and Wi-Fi transfer.
- **BiliComics (`bilicomics`)**: Official manga client with episode purchase/unlocking, wallet balance, and offline download queue.
- **Aidoku (`aidokuForKindle`)**: Multi-source plugin manga reader with repository browsing, advanced source filters, history, and per-source configuration.

All four applications share **one monochrome E-ink design system**, **one shared component library (`kindle-eink-ui`)**, and **one unified reader view and control panel (`kindle-reader-kit`)** that branches internally into **Text** and **Comic** modes while exposing typed extension slots for app-specific features.

Designers must deliver **two complete device-calibrated design sets** referenced to:

1. **KS1 — Kindle Scribe 1 (2022, primary canvas)**: `10.2"`, `300 PPI`, `3:4` aspect ratio, physical `1860 × 2480`, logical `930 × 1240` (`@2x`). Design tokens also scale cleanly to Scribe 3 (`1980 × 2640` / logical `990 × 1320`).
2. **KPW6 — Kindle Paperwhite 6 (compatible canvas)**: `7.0"`, `300 PPI`, `3:4` aspect ratio, physical `1272 × 1696`, logical `636 × 848` (`@2x`).

---

## 1. Kindle Hardware & E-Ink Non-Negotiable Constraints

Every screen, component, and interaction must obey these hardware rules:

1. **Portrait-Only UI (`0°` / `180°`, No Landscape)**
   - Do **not** design landscape layouts.
   - KS1 supports live portrait `0° / 180°` flipping (for left-hand vs. right-hand holding of the wide side bezel). KPW6 is fixed portrait (`0°`).
2. **Strict Monochrome Palette (Light & Dark, 9 Semantic Grays)**
   - **No color, no gradients, no drop shadows, no backdrop blur, no opacity-based layering.**
   - Hierarchy must be built exclusively through border weight (`1px` / `2px`), spacing, typography weight, and high-contrast monochrome fills.
3. **Pure Binary Accent & Press Feedback (`#000000` / `#FFFFFF`)**
   - Every tap-down feedback state (`PressStyle::InvertBinary`) and primary/active highlight fill must invert strictly between pure black `#000000` and pure white `#FFFFFF` so E-ink fast partial updates (`DU` 16→2 LUT) stay razor-sharp without mid-gray tearing or ghosting.
4. **Sharp Geometry (`0px` Corner Radius)**
   - List dividers: `1px`. Control borders and popup/panel frames: `2px`. Default corner radius: `0px` (crisp right angles prevent E-ink anti-aliasing haloing).
5. **Zero Motion & Pagination-First Navigation**
   - **No animations, no slide-in transitions, no inertial smooth scrolling, no rotating loading spinners.**
   - All multi-item lists (bookshelves, catalogs, search results, chapters, bookmarks, sources, downloads) use **discrete page-by-page navigation** (`Prev / Page X of Y / Next`).
   - Loading states use a static dashed-border **Waiting Indicator**.
   - Continuous drag sliders are replaced by **Stepped Sliders** (`-` / quantized tap track / `+`).
6. **Minimum Touch Target Floor**
   - KS1: `56 × 56` logical px (`112 × 112` physical px).
   - KPW6: `48 × 48` logical px (`96 × 96` physical px).
   - No interactive control may fall below this floor in either dimension.
7. **2px Logical / 4px Physical Alignment for Raster Images (`PhotoRaw`)**
   - Every raster image container (book covers, inline book illustrations, manga canvas, lightbox image box) must align `x`, `y`, `width`, and `height` to **even logical pixels** (`4px` physical alignment required by MTK EPDC `GL16` / `GC16` regions).
8. **QR Code White-Background Invariant**
   - All QR codes (WeRead login, BiliComics login, Legado Wi-Fi transfer) must **always render pure black modules on a pure white `#FFFFFF` background with ≥ 16 logical px white quiet zone**, even when Dark Mode is enabled. Never invert QR codes.
9. **First-Screen Fast-DU Clarity**
   - App launch draws Frame 0 using fast binary `DU` (~212 ms) followed by silent `GL16` grayscale refinement. Shelf frames, titles, and primary affordances must remain legible in pure 1-bit contrast without relying on subtle pale gray backgrounds alone.
10. **KPW6 Reader Chrome Dirty-Area Ceiling**
    - On KPW6, the combined height of the Reader Top Bar (`60px`) + Reader Bottom Bar (`≤ 112px`) must stay strictly under **25% of screen height** (`< 212px` logical) to minimize partial-refresh area when toggling overlays.
11. **Hardware Capability Adaptation**
    - **Frontlight / Warmth**: Automatically hide the Warmth row on devices without warm LEDs, and hide both Brightness & Warmth on frontlight-free models (e.g., Scribe No-Frontlight).
    - **Wacom EMR Stylus**: Show EMR Ink toggle and Undo/Clear page ink controls **only on Scribe (KS1)**; hide them on KPW6.
12. **System Status Bar Refresh Safety**
    - Clock displays **hours and minutes only (`HH:MM`) — never seconds**, preventing per-second E-ink refreshes.

---

## 2. Complete Design Tokens: KS1 vs. KPW6

All spatial and typographic sizes below are in **logical pixels (`@2x`, 1 logical px = 2 physical px ≈ 0.17 mm at 300 PPI)**.

### 2.1 Monochrome Color Tokens (Light & Dark)

| Semantic Token | Usage | Light Mode | Dark Mode |
| --- | --- | --- | --- |
| `paper` | Page / card / panel background | `#FFFFFF` (`0xFF`) | `#111111` (`0x11`) |
| `pale` | Subtle fill, input box fill, current-row tint, inactive track | `#EEEEEE` (`0xEE`) | `#1A1A1A` (`0x1A`) |
| `fill` | Secondary surface / bar fill | `#DDDDDD` (`0xDD`) | `#222222` (`0x22`) |
| `weak_line` | Hairline row separators, card outer border | `#D9D9D9` (`0xD9`) | `#333333` (`0x33`) |
| `line` | Standard divider, input border, placeholder frame | `#BBBBBB` (`0xBB`) | `#555555` (`0x55`) |
| `disabled` | Disabled label / icon foreground | `#999999` (`0x99`) | `#777777` (`0x77`) |
| `muted` | Metadata, progress captions, hints, empty-state icons | `#666666` (`0x66`) | `#999999` (`0x99`) |
| `secondary` | Subtitles, secondary body copy, page numbers | `#444444` (`0x44`) | `#BBBBBB` (`0xBB`) |
| `ink` | Primary text, primary icons, active control borders | `#111111` (`0x11`) | `#EEEEEE` (`0xEE`) |
| `accent_bg` | Primary button, active chip/segment, ON pill, toast bg, press invert | `#000000` (`0x00`) | `#FFFFFF` (`0xFF`) |
| `accent_fg` | Foreground text/icon on `accent_bg` | `#FFFFFF` (`0xFF`) | `#000000` (`0x00`) |

### 2.2 Canvas, Layout & Chrome Metrics

| Parameter | KS1 (Kindle Scribe 1) | KPW6 (Kindle Paperwhite 6) | Notes |
| --- | --- | --- | --- |
| Physical Screen | `10.2"`, `1860 × 2480` | `7.0"`, `1272 × 1696` | Both `3:4`, `300 PPI`, `@2x` |
| Logical Design Canvas | `930 × 1240` | `636 × 848` | Portrait only (`0°` / `180°` on KS1) |
| Density Scale (`dp(48)`) | `56` (`7/6×`) | `48` (`1.0×`) | Scribe 3 scales to `60` (`5/4×`) |
| Page Outer Margin (`margin`) | `36` | `20` | Horizontal safe padding |
| Min Touch Target (`touch`) | `56 × 56` | `48 × 48` | Strict lower bound for all hit boxes |
| Status Bar Height | `32` | `28` | Time (`HH:MM`), Wi-Fi, Battery `%` |
| Page Header / Reader Header Height | `72` | `60` | `2px` border on Reader Header, `1px` on Page Header |
| Reader Toolbar Base Height | `74` | `64` | Total bottom bar adapts for scrub row |
| Bottom Navigation Bar Height | `76` | `64` | Top active bar `4px`, inactive `1px` |
| Tab Strip Height | `52` | `48` | Bottom active bar `3px`, inactive `1px` |
| List Pagination Bar Height (`page_bar`) | `68` | `58` | Prev / `page / total` / Next |
| Standard List Row Height (`row_height`) | `60` | `52` | Single-line list item |
| Two-Line List Row Height (with desc) | `80` | `72` | `row_height + 20` |
| Touch Keyboard Total Height | `406` | `344` | Preview + 6 candidates + 4 key rows |
| Small Gap (`gap_sm`) | `10` | `8` | Compact spacing inside controls |
| Medium Gap (`gap_md`) | `16` | `12` | Section & card spacing |
| Divider Width (`rule_width`) | `1` | `1` | Hairline separators |
| Control & Popup Border Width | `2` | `2` | Crisp outer edges |
| Corner Radius (`control_radius`) | `0` | `0` | Sharp E-ink corners |

### 2.3 Typography Scale, Font Families & Truncation Rules

- **UI Font Family**: `Noto Sans CJK SC` — strictly **two weights only: Regular (`400`) and Bold (`700`)**. No thin/light weights, no italics.
- **Reader Body Font Choices**: Songti (`Noto Serif CJK`), Kaiti, Heiti, System Sans (`Noto Sans CJK SC`), plus extensible Custom font slot.

| Text Role | KS1 Size | KPW6 Size | Default Weight & Usage |
| --- | --- | --- | --- |
| `title_size` | `28` | `22` | Bold — Page headers, Sleep screen title |
| `heading_size` | `22` | `18` | Bold — Section titles, Reader header title, Dialog titles, Stepper `+/-` |
| `body_size` | `20` | `17` | Regular / Bold — List items, Buttons, Book titles, Keyboard keys |
| `caption_size` | `17` | `15` | Regular / Bold — Chips, Segmented labels, Toast, Subtitles, Slider value |
| `meta_size` | `15` | `13` | Regular — Nav labels, Chapter meta, Progress captions, ON/OFF pill |

- **Truncation & Line-Clamp Rules**:
  - `1 line` (ellipsis): Page/Reader headers, chapter titles, TOC rows, bookmark rows, popover items, card subtitle, card progress, extension pills.
  - `2 lines` max: Cover Card title.
  - `4 lines` max: Empty State description.
  - `6 lines` max: Modal Dialog message body.
- **Reader Body Typography Defaults & Bounds**:
  - Default font size: **KS1 `24px` / KPW6 `22px`** (range `14–48px`, step `±2px`).
  - Default line height: **`1.6×`** (range `1.2×–2.4×`, step `±0.1×`).
  - Paragraph spacing: `12px`; First-line indent: `2.0em`; Letter spacing: `0em`; Justify: `ON`; CJK print-grade typography (punctuation compression, CJK-Latin spacing, hanging punctuation, optimal line break): `ON`.
  - Page margin presets (`top / right / bottom / left`):
    - Compact: `36 / 24 / 36 / 24`
    - Standard (**KPW6 default**): `48 / 40 / 48 / 40`
    - Wide (**KS1 default**): `56 / 64 / 56 / 64`

### 2.4 Component-Specific Dimensions

| Component / Element | KS1 | KPW6 | Notes |
| --- | --- | --- | --- |
| Vector Icon Size | `24 × 24` | `22 × 22` | Canonical `24×24` grid; stroke `1.9px` normal / `2.2px` active |
| Empty State Hero Icon | `48 × 48` | `44 × 44` | `2 × icon_size` |
| Sleep Screen Fallback Icon | `64 × 64` | `64 × 64` | `Power` icon when no cover |
| Shelf Cover Card Image Height | `240` | `148` | Card inner padding `10 / 6` |
| Detail Page Cover (`W × H`) | `180 × 248` (comic `180 × 250`) | `132 × 184` (comic `136 × 188`) | Even px aligned |
| QR Code Container (`W × H`) | `340 × 340` | `250 × 250` | Always white bg + `≥16px` quiet zone |
| Toggle Row `ON/OFF` Pill (`W × H`) | `68 × 34` | `58 × 30` | Bold `meta_size`, inverted when `ON` |
| Radio Row Indicator Box | `26 × 26` | `22 × 22` | Square box, inverted + check when selected |
| Progress Bar Track Height | `8` | `8` | `ink` fill on `pale` track with `line` border |
| Stepped Slider Track Buckets | Up to `9` segments | Up to `5` segments | Flanked by `touch × touch` `-` and `+` buttons |
| Modal Dialog Width | `560` | `460` | Inner padding `32 / 24` (`2 × gap_md`) |
| Popover Menu Width | `340` | `280` | Crisp `2px` border, zero shadow |
| Toast Padding (`V × H`) | `10 × 32` | `8 × 24` | Inverted binary banner centered above bottom bar |
| Touch Keyboard Key Height & Gap | `56`, gap `4` | `48`, gap `4` | Preview & candidate bars also `56 / 48` |
| Touch Keyboard Bottom Row Ratios | `Lang(2) : 123(2) : Space(5) : Done(3)` | Same | `Done` key inverted primary |
| Reader Top Bar Extension Pills | Up to `3` pills, width `116` each | Up to `1` pill, width `104` | Overflow stays in Extensions tab |
| Reader Bottom Bar Chapter Buttons | `104` wide (`Prev Ch` / `Next Ch`) | `72` wide (`Prev` / `Next`) | Disabled at first/last chapter |
| Reader Bottom Bar Progress Area | Full Stepped Slider (step `5%`) | 5 compact tactile buckets (`0/25/50/75/100%`) | Keeps KPW6 bottom bar `≤ 112px` |
| Reader Control Panel Geometry | Side/docked panel `420` wide (max half width `465`) | Full-width bottom sheet (`636` wide) | KS1 keeps ≥50% of page visible live |
| Catalog Current-Chapter Marker | `6px` wide vertical bar | `6px` wide vertical bar | Solid `accent_bg` + bold title + check icon |
| Lightbox Canvas Padding | `16` | `12` | Top bar height `72 / 60`, zoom label width `64` |

### 2.5 Per-Page Pagination Density (Keyboard Collapsed vs. Open)

Because the Touch Keyboard consumes `406px` (KS1) / `344px` (KPW6) of vertical space, designers must account for reduced row counts when the keyboard is open:

| View / List | KS1 (Keyboard Closed) | KS1 (Keyboard Open) | KPW6 (Keyboard Closed) | KPW6 (Keyboard Open) |
| --- | --- | --- | --- | --- |
| Shelf Grid (Cols × Rows) | `4 × 2` (`8/page`, Legado up to `4 × 3`) | N/A | `3 × 2` (`6/page`) | N/A |
| Shelf List | `10 rows` | N/A | `6 rows` | N/A |
| Search Results | `8 rows` | `4 rows` | `5 rows` | `2 rows` |
| Source Management List | `10 rows` | `4 rows` | `6 rows` | `2 rows` |
| Detail Page TOC | `12 rows` | N/A | `8 rows` | N/A |
| Detail Page Bookmarks | `11 rows` | N/A | `5 rows` | N/A |
| Offline Cache / Downloads | `12 rows` | N/A | `7 rows` | N/A |
| Reader Panel (TOC / Bookmarks / Extensions) | `6 rows` | N/A | `4 rows` | N/A |
| Explore Category Chips (Cols) | `4 cols` | N/A | `3 cols` | N/A |
| WeRead Statistics KPI Grid | `4 cols` | N/A | `2 cols` | N/A |

---

## 3. Complete Shared Component Library (`kindle-eink-ui`)

Every primitive control must be designed in **4 states**: `Default`, `Active / Selected`, `Disabled`, and `Pressed (Binary Invert)`.

### 3.1 Primitive Controls (9)

1. **Action Button**: Primary (inverted `accent_bg` fill + bold `accent_fg`) and Secondary (`paper` bg + `2px ink` border). Supports text-only or `icon + text`. Height `touch`, min width `touch`, horizontal padding `gap_md`.
2. **Icon Button**: Square `touch × touch` container with centered `icon_size` glyph. Active state uses heavier stroke (`2.2px`) or filled variant (e.g., Bookmark).
3. **Segmented Control**: Full-width `touch`-height mutually exclusive selector (`2–4` segments) inside a `2px ink` outer frame; selected segment fills solid `accent_bg` with bold `accent_fg`.
4. **Toggle Row**: Full-width settings row (`row_height` or `+20` with description), left title + optional muted description, right `ON / OFF` bordered pill (`ON` inverted).
5. **Radio Row**: Full-width single-select row, left title (bold when selected) + optional description, right square checkbox indicator (inverted + check icon when selected).
6. **Filter Chip**: `touch`-height toggleable tag (`2px` border); active state fills `accent_bg` with leading `Check` icon and bold `accent_fg`.
7. **Stepped Slider**: Stacked `label + bold value` header over a `touch`-height control row: `-` stepper button + `2px`-bordered quantized tap track (`5–9` clickable segments with filled progress and thumb highlight) + `+` stepper button.
8. **Text Input**: Single-line bordered input field (`touch` height) with placeholder text (`muted`), active cursor bar, byte/character limit feedback, and trailing clear icon button.
9. **Progress Bar**: `8px`-tall monochrome bar with `line` border, `pale` track, and `ink` fill, paired with percentage or `page/total` text.

### 3.2 Navigation & Shell Components (6)

10. **Page Header**: Full-width top bar (`72 / 60`) with optional left icon button (`Back` / `Menu`), single-line bold title (`title_size`), and optional right icon action(s).
11. **Bottom Navigation (`bottom_nav`)**: Full-width `3–4` tab bar (`76 / 64`, Aidoku may use up to 5) with `4px` solid top indicator bar on active tab (`1px weak_line` on inactive), icon + `meta_size` label.
12. **Tab Strip (`tab_strip`)**: Full-width secondary tab bar (`52 / 48`) with centered text and `3px` solid bottom underline on active tab (`1px weak_line` on inactive).
13. **Page Bar (`page_bar`)**: Bottom pagination footer (`68 / 58`) with `Prev` secondary button, centered `current / total` indicator, and `Next` secondary button.
14. **Cover Card (`cover_card`)**: Two variants — **Grid Card** (cover image `240 / 148` tall or dashed `Book`-icon placeholder, bold 2-line title, 1-line subtitle, 1-line progress meta) and **List Row Card** (compact thumbnail + right metadata stack).
15. **Catalog Shell (`catalog_shell`)**: Full-screen paged TOC view (`Page Header` + paged chapter list with `6px` left current-chapter marker, bold title, right status meta, check icon + `Page Bar`).

### 3.3 Unified Reader Composite Components (4)

16. **Reader Header**: Overlay top bar (`72 / 60`, `2px ink` border) with `Back`, stacked Book Title (`heading_size`) + Chapter Title (`meta_size`), up to `3` (KS1) / `1` (KPW6) fixed-width business extension pills, and `Bookmark` toggle icon.
17. **Reader Toolbar**: Overlay bottom bar containing two rows:
    - Row 1 (Progress & Chapters): `Prev Ch` + Stepped Slider (KS1) or 5-bucket compact scrub strip (KPW6) + `Next Ch`.
    - Row 2 (Fixed 5-Tab Bar): `TOC`, `Bookmarks`, `Display`, `Text` or `Comic`, `More (Extensions)`.
18. **Reader Control Panel**: Docked panel (`2px ink` border) hosting the 5 tab views (`TOC`, `Bookmarks`, `Display`, `Mode Settings [Text | Comic]`, `Extensions`). Full-width above toolbar on KPW6; side/docked panel (`≤ 50%` width) on KS1.
19. **Image Lightbox**: Full-screen modal viewer with `72 / 60` top bar (caption, zoom `%`, `-`, `1:1`, `+`, `Close`) and padded image viewport supporting `100%–300%` zoom and pan. Shared by both **inline book illustrations** and **comic page zoom**.

### 3.4 Overlays & System Components (9)

20. **Modal Dialog & Backdrop**: Full-viewport touch-blocking backdrop + centered `560 / 460` sharp-bordered card (`2px ink`), bold title, up to 6-line body copy, right-aligned optional Cancel (secondary) + Confirm (primary) buttons.
21. **Popover Menu**: Anchored `340 / 280` crisp card (`2px ink`), optional `pale`-filled header strip, `row_height` items with optional leading icon, 1-line label, disabled state, and trailing `Check` icon.
22. **Toast**: Compact inverted-binary banner floating centered above the bottom bar for non-blocking confirmations.
23. **Waiting Indicator**: Static `2px` dashed-border card with `Refresh` icon, bold status title, and optional detail line (strictly non-animated).
24. **Empty State**: Centered full-area placeholder with `2×` muted icon, bold heading, optional 4-line message, and optional primary CTA button.
25. **Touch Keyboard (`touch_keyboard`)**: Full-width offline IME (`406 / 344` tall) with (a) Input preview field + Close button, (b) 6-item Pinyin candidate row + Prev/Next candidate pagination buttons, (c) 3 character rows (QWERTY or Numeric/Symbol) with Shift & Backspace, (d) bottom row (`EN/中`, `123/ABC`, `Space`, inverted `Done`).
26. **Frontlight Panel**: Standalone or embedded panel with header + Close, Brightness stepped slider (`0–24`), conditional Warmth stepped slider (`0–24`), and 4 preset filter chips: `Off (0/0)`, `Day (12/4)`, `Warm (10/16)`, `Night (4/20)`.
27. **Refresh Policy Panel**: Header + Close, 3-way segmented selector (`Quality` / `Balanced` / `Fast`), Full Refresh Cadence stepped slider (`0–20`: `Off`, `Every page`, `Every N pages`), and `Full Refresh Now` button.
28. **Sleep Screen**: Full-viewport centered book/comic cover (or `64×64` `Power` icon fallback) + bold title + optional subtitle.

### 3.5 Complete Icon Set (27 Monochrome Vector Glyphs)

All icons are drawn on a `24 × 24` canonical grid with uniform rounded/crisp strokes (`1.9px` regular, `2.2px` active):

`Back`, `Close`, `Search`, `Check`, `Bookmark` (outline + filled active), `Toc`, `More`, `Refresh`, `Light`, `Settings`, `Download`, `Prev`, `Next`, `Sliders`, `Trash`, `Plus`, `Menu`, `Grid`, `List`, `Lock`, `Warning`, `Book`, `Power`, `Wifi`, `Battery`, `Shift`, `Backspace`.

---

## 4. Shared Page Templates (6 Templates × KS1 & KPW6)

Designers create these 6 canonical templates once (for both KS1 and KPW6) and reuse them across all 4 apps:

1. **Bookshelf / Library Home**: Status Bar + Page Header (Search, Grid/List toggle, Sort/Options Popover) + Filter Chips row + Cover Card Grid/List (with Empty State) + Page Bar + Bottom Navigation.
2. **Work Detail Page**: Page Header (`Back`, title, optional bookmark/more) + Hero section (Detail Cover left + Title, Author, Status tags, Synopsis, Primary/Secondary CTAs: Start/Continue Reading, Add/Remove Shelf, Offline Cache) + Chapter List or Episode Grid + Page Bar.
3. **Unified Reader Page (Text & Comic)**:
   - **Immersive Reading State**: Chrome hidden. Text renders with user margins, rich text, inline images, and optional KS1 EMR ink layer. Comic renders full-bleed edge-to-edge.
   - **Chrome Overlay State**: Top Reader Header + dismissible reading backdrop + Bottom Reader Toolbar.
   - **Active Panel States**: Expanded views for all 5 tabs (`TOC`, `Bookmarks`, `Display`, `Text Settings`, `Comic Settings`, `Extensions`).
4. **Unified Image Lightbox**: Full-screen image zoom/pan modal (invoked by tapping an inline illustration in Text mode or zooming in Comic mode).
5. **General Settings Page**: Page Header + grouped Toggle/Radio/Action rows linking to Frontlight Panel, Refresh Policy Panel, Tap Zone selector, Cache Clear dialog, and About info.
6. **Sleep Cover Screen**: Full-screen standby cover state (with cover artwork & without cover artwork).

---

## 5. Unified Reader Layout, Controls & Text vs. Comic Differences

### 5.1 Gestures, 5 Tap-Zone Presets & KS1 EMR Stylus

- **Swipe Threshold**: Distance `≥ 33` logical px within `≤ 900 ms` triggers page turn (horizontal swipe auto-reverses for RTL manga).
- **Tap-Zone Presets** (provide an interaction overlay diagram for designers/QA):
  - **Standard Three-Zone (default)**: Left `30%` = Prev, Center `40%` = Toggle Menu, Right `30%` = Next (Left/Right swap in RTL).
  - **Asymmetric Right-Handed**: Center box (`x: 30–70%`, `y: 25–75%`) = Menu, Left `25%` = Prev, remaining area = Next.
  - **Full-Screen Advance**: Top-center band (`x: 25–75%`, `y: 0–30%`) = Menu, anywhere else = Next.
  - **L-Shaped**: Bottom third (`y > 66.7%`) = Next; upper two-thirds follow Standard Three-Zone.
  - **Swipe Only**: Center `40%` = Menu; side taps disabled.
  - **Vertical Mode (Vertical Strip comics)**: Top `1/3` = Prev, Middle `1/3` = Menu, Bottom `1/3` = Next.
- **KS1 Wacom EMR Stylus (Hidden on KPW6)**:
  - Pressure-sensitive black ink strokes drawn directly onto the reading page with low-latency fast refresh, followed by `300 ms` idle anti-aliased refinement.
  - Tail-end rubber eraser supported natively; `150 ms` automatic palm-rejection cooldown after pen lift (no UI indicator needed).
  - UI controls: `EMR Ink` toggle chip in Text Settings, plus `Undo Stroke` and `Clear Page Ink` actions.

### 5.2 Control Panel Tabs: Shared vs. Mode-Specific

| Tab | Shared or Mode-Specific | Controls & Exact Options |
| --- | --- | --- |
| **1. TOC** | Shared | Chapter list (`6 / 4` rows/page), current-chapter bold + `Check` indicator, right-aligned status meta (e.g., locked/cached), Prev/Next TOC pagination, empty state. |
| **2. Bookmarks** | Shared | Saved bookmarks (`6 / 4` rows/page), tap row to jump, trailing `Trash` icon button to delete, empty state with `Add Bookmark` CTA. |
| **3. Display** | Shared | `Dark Mode` toggle row; `Frontlight` slider (`0–24`, step `2`); conditional `Warmth` slider (`0–24`, step `2`); Refresh preset segmented control (`Quality` / `Balanced` / `Fast`); `Rotate (0°/180°)` button (KS1) & `Full Refresh` button. |
| **4A. Text Settings** | **Text Mode Only** (WeRead, Legado) | Font segmented control (`Song` / `Kai` / `Hei` / `Sans`); inline Font Size (`A-` / `24px` / `A+`, `14–48px`) + Line Height (`LH-` / `1.6x` / `LH+`, `1.2–2.4x`); Margins segmented control (`Compact` / `Standard` / `Wide`); Filter chips (`Justify`, `CJK Squeeze`, `Horiz/Vertical`, KS1-only `EMR Ink`); Chinese Script segmented control (`Original` / `Simplified` / `Traditional`). |
| **4B. Comic Settings** | **Comic Mode Only** (BiliComics, Aidoku) | Layout segmented control (`Single` / `Spread` / `Strip` / `Panel`); Direction segmented control (`RTL` / `LTR` / `Vertical`); Spatial Dither segmented control (`Off` / `Bayer8` / `BlueNoise` / `Floyd`); `Contrast` slider (`-60` to `+60`, step `10`); bottom action row (`Smart Crop` chip, `Sharpen` chip `0.0 / 0.8`, `Zoom 1:1` button). |
| **5. Extensions (`More`)** | Shared shell, App-injected | Up to `6 / 4` toggle/action rows supplied by each host app (top-bar pills also mirrored here). |

---

## 6. Shared Features Summary

- **Across All 4 Apps**: Bookshelf management (filter chips, sort popover, grid/list toggle, pagination), offline Pinyin keyboard search, work detail & chapter catalog, unified reader (gestures, 5 tap-zone presets, progress scrub, bookmarks, dark mode, frontlight/warmth, E-ink refresh policy + manual clean flash, KS1 `0°/180°` flip, Image Lightbox, Sleep Cover screen).
- **Across Text Apps (WeRead + Legado)**: Full Chinese print-grade typography engine (fonts, size, line height, margins, alignment, punctuation compression, horizontal/vertical writing, Simplified/Traditional conversion), inline illustration tap-to-zoom lightbox, KS1 EMR stylus annotations with persistence.
- **Across Comic Apps (BiliComics + Aidoku)**: Multi-layout comic engine (Single, Double Spread, Vertical Strip, Panel Split), RTL/LTR/Vertical direction, E-ink spatial dithering, contrast/sharpen/smart-crop pipeline, 1:1 zoom reset & lightbox zoom/pan, offline chapter downloads.

---

## 7. App-Specific Features, Differentiated Pages & User Scenarios

### 7.1 WeRead (`weread`) — Text Reader + Social Notes & Stats

- **Bottom Navigation (4 Tabs)**: `Library (书架)`, `Bookstore (书城)`, `Notes (笔记)`, `Profile (我的)`.
- **Shelf Filters & Sort**: Filters `All / Reading / Unread / Local`; Sort `Recent / Title / Progress`.
- **Reader Extension Slots**: Top Bar — `Thoughts (想法)`; Panel — `Highlights (划线)`, `Statistics (统计)`.
- **Differentiated Pages (4)**:
  1. **QR & OTP Login Screen**: Centered white-backed QR code (`340×340 / 250×250`), status caption, refresh QR button, and 4-digit OTP numeric keypad entry state.
  2. **Bookstore & Local Import Screen**: Search bar with Pinyin keyboard, ranked recommendation lists, and local EPUB import trigger + status feedback.
  3. **Notes & Highlights Screen** (Auxiliary Tab 1): Paginated cards aggregating cloud underlines and user thoughts by book title, chapter location, and excerpt, with tap-to-jump back into the book.
  4. **Reading Statistics Screen** (Auxiliary Tab 2): `Day / Week / Month / Year` Tab Strip + high-contrast monochrome KPI cards (`4 cols` on KS1 / `2 cols` on KPW6) + monochrome bar/progress charts (no color charts).
- **Core User Scenarios**:
  - *S1 — First-Time Login*: Unauthenticated user opens app → scans WeRead QR code with phone (or enters 4-digit OTP code) → refreshes expired QR if needed → lands on synced Library.
  - *S2 — Discover & Local Import*: User searches Bookstore with offline Pinyin keyboard or imports local EPUB files into the `Local` shelf filter.
  - *S3 — Reading with Highlights & Thoughts*: While reading text, user opens chrome → taps top-bar `想法` or panel `划线` to browse peer thoughts/highlights; later reviews all excerpts in the `Notes` tab and jumps directly to the source passage.
  - *S4 — Reviewing Reading Stats*: User opens `Profile → Statistics`, switches `Day / Week / Month / Year` tabs, and reads monochrome duration totals and daily bars.
  - *S5 — KS1 Stylus Annotation*: On Scribe, user enables `EMR Ink` in Text Settings, hand-annotates directly over margins/text, and uses Undo/Clear when needed.

### 7.2 Legado (`legado-kindle`) — Multi-Source Novel Reader & Power Tools

- **Bottom Navigation (4 Tabs)**: `Shelf (书架)`, `Explore (发现)`, `Search (搜索)`, `Me (我的)`.
- **Reader Extension Slots**: `Change Source (换源)`, `Purify Text (净化)` toggle, `Offline Cache (缓存)`, `In-Book Search (书内搜索)`.
- **Differentiated Pages & Overlays (4 groups)**:
  1. **Explore Screen**: Source list with expandable category chip grids (`4 cols` KS1 / `3 cols` KPW6) leading into paged category book lists.
  2. **Aggregated Multi-Source Search Screen**: Text Input + Pinyin keyboard, static Waiting Indicator during concurrent search, recent/hot keyword chips, and aggregated result rows displaying book title, author, latest chapter, and `N sources` badge.
  3. **Reader-Exclusive Overlays (2)**:
     - **Change Source Overlay**: Paged candidate source rows showing source name, latest chapter, active indicator, and one-tap switch.
     - **In-Book Full-Text Search Overlay**: Keyword input + Pinyin keyboard + paged matching context snippet rows that jump straight to the matching chapter/offset.
  4. **Me Tool Center (6 Sub-Tabs via Tab Strip)**:
     - `Sources (书源)`: Paged source list with search, enable/disable toggles, and import.
     - `Wi-Fi (传书/Web)`: Web service toggle, LAN URL text, and white-backed QR code (`340 / 250`).
     - `Cache (缓存)`: Paged per-book offline cache management list.
     - `Backup (备份)`: Local & WebDAV backup/restore actions and status.
     - `Purify (净化)`: Paged regex/text replacement rule list with enable/disable toggles.
     - `About (关于)`: Version, runtime info, and diagnostics.
- **Core User Scenarios**:
  - *S1 — Multi-Source Book Search*: User enters title on Search screen → sees static waiting banner → compares aggregated source counts → opens Detail to choose preferred source and add to Shelf.
  - *S2 — Browsing Discovery Channels*: User opens Explore → picks a book source → taps a category chip → browses paged book list.
  - *S3 — Mid-Read Source Switching*: Encountering missing/garbled chapter text while reading, user invokes `换源` from reader chrome → compares candidate sources' latest chapters → switches seamlessly while preserving reading position.
  - *S4 — In-Book Lore Lookup*: User opens `书内搜索` overlay in reader → types character/term via Pinyin keyboard → taps a matched snippet to jump to that passage.
  - *S5 — Content Purification & Wi-Fi Transfer*: User toggles replacement purification rules to strip ads, enables Wi-Fi transfer to upload books/sources from a computer via QR/LAN URL, and runs WebDAV backup.

### 7.3 BiliComics (`bilicomics`) — Official Manga Client + Episode Unlocking

- **Bottom Navigation (4 Tabs)**: `Shelf (书架)`, `Explore (发现)`, `Downloads (下载)`, `Account (账号)`.
- **Shelf Filters & Sort**: Filters `All / Reading / Downloaded / Favorites`; Sort `Recent / Title / Progress`.
- **Reader Extension Slots**: `Unlock (解锁)`, `Download (下载)`.
- **Differentiated Pages & Modals (4)**:
  1. **Explore Square Screen**: `All / Hot / Completed / New` Tab Strip + paged manga cover grid.
  2. **Comic Detail with 3-State Episode Grid**: Episodes explicitly distinguished into `Free`, `Purchased/Unlocked`, and `Locked` (with `Lock` icon).
  3. **Episode Unlock Quote Modal**: Triggered from Detail or when turning into a locked episode in Reader; displays episode title, required gold/coupon cost (`pay_gold`), current wallet summary, and `Confirm Unlock` primary button.
  4. **Offline Download Queue Screen**: Paged queue rows showing active/queued/completed status, `8px` monochrome Progress Bar, pause/resume, and delete controls.
  5. **Account & Wallet Screen**: Bilibili QR login (white-backed QR), user profile summary, coin/reading-coupon wallet balance card, cloud sync trigger, and logout confirmation.
- **Core User Scenarios**:
  - *S1 — Ranking Browse & Collect*: User browses `Hot / Completed / New` rankings in Explore → inspects 3-state episode badges on Detail → adds comic to Favorites/Shelf.
  - *S2 — Seamless Episode Unlock*: Reaching a locked chapter during reading (or tapping a locked episode on Detail), user reviews coin/coupon quote and wallet balance in the Unlock Modal and confirms to unlock and continue reading immediately.
  - *S3 — Pre-Commute Batch Download*: User queues multiple episodes from Detail or Reader → monitors progress bars in `Downloads` → pauses/cleans completed cache for offline reading.
  - *S4 — Account Login & Balance Check*: User scans QR in `Account` to sign in and verifies remaining coins/coupons.
  - *S5 — Small-Screen Manga Clarity Tuning*: On KPW6, user opens Comic Settings to toggle `Smart Crop`, switch `BlueNoise` dithering, adjust `Contrast`, and open Image Lightbox to zoom fine dialogue text.

### 7.4 Aidoku (`aidokuForKindle`) — Open-Source Multi-Source Manga Reader

- **Bottom Navigation (5 Tabs)**: `Library (书架)`, `Browse (浏览)`, `History (历史)`, `Downloads (下载)`, `Settings (设置)`.
- **Reader Extension Slots**: `Source Settings (图源设置)`, `Download (下载)`, `Tracking (追踪)`.
- **Differentiated Pages & Overlays (5)**:
  1. **Library with Custom Categories**: Bookshelf header extended with user-defined category Filter Chips (`Categories`) + Sort popover.
  2. **Browse & Repository Manager Screen**: Installed sources list, repository source installation list, and per-source catalog view.
  3. **Source Advanced Filter Panel**: Overlay/sub-view combining multi-select genre/tag Filter Chips, publication status Radio Rows, and sort selectors per source.
  4. **Cross-Source / Single-Source Search Screen**: Target switcher (`All Sources` vs. specific source), Pinyin keyboard, and results grouped by source.
  5. **Reading History Timeline Screen**: Reverse-chronological recently read manga list (thumbnail, title, last read chapter, tap to resume, clear history action).
  6. **Grouped Downloads & Per-Source Settings**: Downloads grouped by manga title with storage cleanup; dynamic Source Settings form template supporting Toggle Rows, Radio Rows, and Text Inputs per plugin.
- **Core User Scenarios**:
  - *S1 — Install Source & Filtered Discovery*: User opens `Browse`, installs/enables a manga source from a repository, enters it, and combines multiple genre/status filters to find titles.
  - *S2 — Category-Organized Shelf*: User organizes a large manga library with custom category chips at the top of `Library` and switches sort order via popover.
  - *S3 — Cross-Source Search*: User switches search scope between `All Sources` and a single source, types query with Pinyin IME, and compares matching sources.
  - *S4 — Resume from History & Manage Offline Storage*: User picks up a previously read manga from `History` or cleans cached chapters per title in `Downloads`.
  - *S5 — Per-Source Plugin Configuration*: When a source needs a mirror, language, or image-quality tweak, user opens `Source Settings` from the reader extension slot or `Settings` screen and updates the plugin form.

---

## 8. Designer Delivery Plan & Verification Gate

### 8.1 Recommended 3-Phase Handoff

1. **Phase 1 — Foundations**: KS1 & KPW6 Figma Variables (9-gray Light/Dark tokens, spacing, typography) + all 27 monochrome vector icons (`24×24` grid).
2. **Phase 2 — Component Library**: All 28 shared components (9 primitives, 6 shells, 4 reader composites, 9 overlays/system components) with all 4 interaction states across KS1 and KPW6 variants.
3. **Phase 3 — Screens & App Diffs**:
   - 6 Shared Page Templates × KS1 Light & KPW6 Light (+ Dark Mode proof set covering Shelf, Text Reader + Panel, Comic Reader + Panel, Lightbox, Keyboard).
   - 12–14 App-Differentiated Screens/Overlays across WeRead, Legado, BiliComics, and Aidoku (KS1 & KPW6).

### 8.2 Mandatory Physical Kindle Visual Sign-Off

LCD/OLED monitors exaggerate subtle grays and thin hairlines that wash out or vanish on physical E-ink panels. Before engineering freezes tokens:

- Export **1:1 physical-resolution 8-bit grayscale PNGs** (`1860 × 2480` for KS1, `1272 × 1696` for KPW6) for key screens (Light & Dark).
- Inspect directly on physical **Kindle Scribe 1** and **Kindle Paperwhite 6** under both daylight and frontlight to verify contrast hierarchy, border crispness, QR scannability in Dark Mode, and touch ergonomics.
