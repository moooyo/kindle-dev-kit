# 02 · Foundations

Machine-readable copy: [`tokens.json`](tokens.json). Screenshots: `screens/Main.png`, `screens/F1-Colors.png`, `screens/F2-Type-Metrics.png`, `screens/F3-Icons.png`.

## Devices

| | KS1 · Kindle Scribe 1 | KPW6 · Kindle Paperwhite 6 |
|---|---|---|
| Panel | 10.2″, 300 PPI, physical 1860 × 2480 | 7.0″, 300 PPI, physical 1272 × 1696 |
| Logical canvas | **930 × 1240** @2x | **636 × 848** @2x |
| Touch floor | 56 × 56 | 48 × 48 |
| Rotation | 0° / 180° (user setting) | 0° only |
| Stylus (EMR) | yes | no |
| Layout breakpoint | `Expanded` | `Compact` |

Both panels have the same density (~150 logical px per inch), so **the same logical size is the same physical size**. KS1 has 2.14× the area. Use it for more content, not bigger controls (P20).

## Palette

Nine semantic grays plus a binary accent. Light and dark are full swaps. Covers, illustrations, comic pages and QR codes are never recolored.

| Token | Light | Dark | Use |
|---|---|---|---|
| `paper` | `#FFFFFF` | `#111111` | Page, card, panel background |
| `pale` | `#EEEEEE` | `#1A1A1A` | Backdrop of the image lightbox, unfilled part of a progress bar. **Never** a selection or disabled state |
| `fill` | `#DDDDDD` | `#222222` | Reserved: no designed page uses it. Never a state |
| `weak_line` | `#D9D9D9` | `#333333` | Row separators, card outline |
| `line` | `#BBBBBB` | `#555555` | Standard divider, input border, placeholder frame, **disabled frame** |
| `disabled` | `#999999` | `#777777` | **Disabled** text / icon |
| `muted` | `#666666` | `#999999` | Metadata, gray sub-lines, empty-state icon, switch-off knob |
| `secondary` | `#444444` | `#BBBBBB` | Subtitles, page numbers, read chapters, field labels in reader panels |
| `ink` | `#111111` | `#EEEEEE` | Primary text, icons, control frames |
| `accent_bg` | `#000000` | `#FFFFFF` | Primary button, selected cell/row, switch-on track, toast, pressed |
| `accent_fg` | `#FFFFFF` | `#000000` | Content on `accent_bg` |

State styles (all components):
- **Pressed**: the whole hit area turns `accent_bg`, and its content turns `accent_fg`. Nav items and tab strips have **no** pressed state (P18).
- **Selected**: same inversion, plus bold for fixed-width controls (segments, chips). Never a checkmark (P14).
- **Disabled**: `paper` background, `line` frame, `disabled` text and icon. The row title goes `disabled` too. Size and position do not change.

## Typography

UI font: **Noto Sans CJK SC**, weights **400 and 700 only**.

| Role | KS1 | KPW6 | Weight · where |
|---|---|---|---|
| `title` | 28 | 22 | 700 · page titles (书架, 设置, 搜索结果…), sleep screen title |
| `heading` | 22 | 18 | 700 · dialog titles, reader top-bar book title, empty-state title |
| `body` | 20 | 17 | 400/700 · list titles, settings row titles, book titles, keycaps |
| `caption` | 17 | 15 | 400/700 · control text: segments, buttons, slider values, popover rows, toast. **Every text in reader panels uses this one size** |
| `meta` | 15 | 13 | 400 · nav labels, gray sub-lines, chapter meta, status bar |

Only these are off the scale: keyboard letters 22 / 19 and candidates 24 / 20, the `−` / `+` of sliders 26 / 22 (bold), labels inside the tap-zone diagrams 13 / 11, and lettering drawn on generated covers.

Truncation: 1 line with ellipsis for headers, chapter/TOC/bookmark rows, popover items, card subtitle. Cover-card title: 2 lines max. Empty-state description: 4 lines max. Dialog body: 6 lines max.

### Reader body text (defaults)

| | KS1 | KPW6 |
|---|---|---|
| Font | 宋体 (Noto Serif CJK SC) | 宋体 |
| Size | **24** (14–48, step 2) | **22** (14–48, step 2) |
| Line height | 1.6× (1.2–2.4, step 0.1) | 1.6× |
| Margins (top/right/bottom/left) | **宽松 56/64/56/64** | **标准 48/40/48/40** |

Other defaults: paragraph spacing 12, first-line indent 2em, justified, CJK print typography (punctuation compression, CJK–Latin spacing, hanging punctuation, optimal breaks). Margin presets: 紧凑 36/24/36/24 · 标准 48/40/48/40 · 宽松 56/64/56/64.

## Layout metrics

| Token | KS1 | KPW6 | Notes |
|---|---|---|---|
| Page margin | 36 | 20 | |
| Status bar | 32 | 28 | `HH:MM` left; Wi-Fi + battery % right; text `meta` size |
| Page header / reader top bar | 72 | 60 | Both: bottom border 2px `ink`; title `title` size bold (reader: book title + chapter line) |
| Bottom nav | 74 | 64 | Top edge 2px `accent_bg`; 4 or 5 equal items |
| Reader bottom bar | 74 | 64 | Single bar, 3–5 equal tabs |
| Tab strip / underline tabs | 56 | 48 | Bottom 1px `ink`; selected = bold + 4px `accent_bg` bar |
| List row | 60 | 52 | KS1 detail-page chapter rows are 72 |
| Two-line row | 72 | 60 | |
| Settings row | 72; read-only value without a sub-line 60 | 60; 52 | See 03 §F |
| Pager | arrows 56×56, number 72 wide (184 total) | arrows 48×48, number 64 wide (160 total) | In the list's head row; no border, no bar |
| Touch keyboard | 406 | 344 | |
| `gap_sm` / `gap_md` | 10 / 16 | 8 / 12 | |
| Inset inside inverted rows | ≥ 20 | ≥ 16 | P16 |
| Dialog width | 560 | 596 | Centered, 2px frame plus a paper ring (12 / 8) |
| Popover width | 360 | 300 | Rows 60 / 52 |
| Icon | 24 | 22 | Empty-state icon 48 / 44 |
| Shelf cover | 154 × 206 | 172 × 229 | Grid 5 × 3 vs 3 × 2; first / last cover sit on the page margins |
| QR container | 340 | 250 | Quiet zone 24 / 16 |
| Rules | divider 1, control/popup border 2, radius 0 | same | |

Exact boxes for any element on any device board are in `layout/<board>.json`.

## Icons

26 monochrome glyphs on a **24×24** grid, stroke **1.9** (active/selected **2.2**), square caps, miter joins, `fill: none` unless noted. Sizes: 24 (KS1) / 22 (KPW6). SVG files are in `icons/`, and path data in `icons/icons.json`.

`back` `close` `search` `bookmark` (outline; filled when active) `toc` `more` `refresh` `light` `settings` `download` `source` `prev` `next` `sliders` `trash` `grid` `list` `lock` `warning` `book` `power` `wifi` `battery` `shift` `backspace` `sort`

Compared with `kindle-eink-ui::icons::IconId` (27): **new** are `sort` (正序/倒序 button) and `source` (globe, used by the reader App tabs 书源 / 图源). `check`, `menu` and `plus` are **not used by any designed page**; remove them, or keep them only if a phase-2 App page needs them. `check` must never mark a selection (P14).

Icon use by place:

| Place | Icons |
|---|---|
| Bottom nav | 书架 `book` · 书城/发现/浏览 `grid` · 笔记/书源/历史 `list` · 搜索 `search` · 下载 `download` · 设置 `settings` |
| Reader bottom tabs | 目录 `toc` · 显示 `light` · 文字/漫画 `sliders` · 书源/图源 `source` · 下载 `download` |
| Reader top bar | `back`, `search` (书内搜索, only if the App supports it), `bookmark` |
| Settings | `power` (exit app, top-right of 设置), `next` (›) on rows that open something, `back` on KPW6 level-2 |
| Lists | `sort` (正序/倒序), `download`, `lock`, `bookmark` (small, filled), `trash` |
| Waiting / failed box | `refresh` (waiting, static), `warning` (failed) |
| Shelf ⋯ menu | `download` (导入…), `refresh` (刷新书架 / 检查更新) |
