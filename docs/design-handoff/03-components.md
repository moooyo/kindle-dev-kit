# 03 · Components

All components exist for both devices. Sizes are `KS1 / KPW6`. Each section names the reference artboards (`screens/…png`, `prototype/…dc.html`) and the closest existing widget in `kindle-dev-kit`. "Change" notes are summarized again in `08-spec-delta.md`.

Common rules for every control: square corners (P4); press = whole hit area inverted (P3); selected = inverted (+ bold for fixed-width controls), never a checkmark (P14); size fixed by the longest state (P15); hit area ≥ 56 / 48 (P7); disabled = `paper` + `line` frame + `disabled` text.

---

## A. Primitives — `C1-Primitives-KS1` / `-KPW6` / `-KS1-Dark`

### A1 Action button · `widgets::action_button`
- Height = touch (56 / 48). **Fixed width set by the longest label of all its states**, not by the current label.
- Primary: `accent_bg` fill, bold `accent_fg` text. Secondary: `paper` + 2px `ink` frame.
- Done state of a secondary button (加入书架 → 已在书架): **only the words change**. It is not inverted, because a second black block would compete with the primary button. 加入书架 is bold, 已在书架 regular; the width stays the same, so keep the two labels the same length. No icon in either.
- While a page is in batch mode, its own action buttons (继续阅读, 已在书架, 缓存) are disabled in place, so a stray tap cannot throw the selection away.
- Disabled: `paper`, `line` frame, `disabled` text. Pressed: inverted.

### A2 Icon button · `widgets::icon_button`
- 56×56 / 48×48 square hit area, icon 24 / 22 centered, stroke 1.9. Active = stroke 2.2 or filled variant (bookmark). Pressed = inverted square.

### A3 Segmented control · `widgets::segmented_control`
- Height = touch, 2–5 segments of equal width, outer 2px `ink` frame, 1px `ink` dividers.
- Selected segment: `accent_bg` fill + bold `accent_fg`. No checkmark.
- Disabled (whole control): `paper`, `line` frame and dividers, `disabled` text. If the setting is fixed to one value, show **one** segment with that value in disabled style (e.g. 全刷间隔 = 「每页全刷」 under 画质).
- A segment must not be narrower than two CJK characters plus padding. If it doesn't fit, split the row (reader panels) rather than shrink.
- Settings rows use a fixed width: **344 / 300**, right-aligned.

### A4 Switch (square) · replaces the ON/OFF pill in `widgets::toggle_row`
- Track **64×32 / 56×28**, 2px frame, padding 2, square knob **24 / 20**.
- Off: `paper` track, `ink` frame, `muted` knob on the **left**.
- On: `accent_bg` track and frame, `accent_fg` knob on the **right**.
- Disabled: `paper` track, `line` frame, `line` knob. The row title turns `disabled`.
- Used only inside a row. The **whole row is the hit area** (settings, shelf ⋯ menu), label left and switch right. Never add 开/关 text. Pressed = the whole row inverted, with the text inset ≥ 20 / 16 (P16).
- Reader panels use an inline variant: label text + switch, side by side in one row (e.g. 外观 → 深色模式 [■]).

### A5 Keyword tag · `widgets::filter_chip` (restyle)
- Height = touch, 2px `ink` frame, horizontal padding 16. Used for **search history and hot searches** only. Tap = run that search. **No selected state.**
- List filtering does not use chips; it uses underline tabs (B4).

### A6 Slider (continuous) · `widgets::slider` (rework)
- Row: `−` button (touch square, bold) · track · `+` button · value (right, fixed width 48 / 40, can be text, e.g. 标准).
- Track: 1px `line` rule; the filled part is a 4px `ink` bar. Thumb: **24 / 20 round**, `paper` fill with a 2px `ink` border, and solid `ink` while dragging. **The only round element in the system.**
- Tap anywhere on the track to jump to that value; press and drag to scrub; `−` / `+` move one step.
- Used for: 字号 (14–48, step 2), 行距 (1.2–2.4, step 0.1), 对比 (comic), and the comic chapter page scrubber.

### A7 Cell slider · new widget
- 24 cells, cell height 24 / 20, gap 4 / 3 (3 in settings). Lit cells are solid `ink`, unlit cells `paper` with a 1px `ink` frame.
- Row layout: name · `−` · 24 cells · `+` · value (current number). The same component appears in the reader 显示 panel and in the settings 显示与刷新 group.
- The **whole strip, at touch height, is one target**: the x position picks the level (1–24), dragging scrubs. Do not hit-test single cells, they are only 10–22px wide. `−` goes down to 0 (off). Range 0–24, step 1.
- Used for **前光** and **色温** only. Hide the 色温 row on devices without warm LEDs. Hide both rows on devices without a frontlight.

### A8 Text input · `widgets` text field (`text_input.rs`)
- Height = touch; placeholder `muted`.
- The frame is always 2px `ink`; the open keyboard is the focus feedback. With text: caret and a clear `×` button (56 / 48 square). No character counter.
- **The clear slot is always reserved**, so the text area width doesn't change when text appears.

### A9 Progress bar
- Track 8 high, 1px `line` frame, `pale` track, `ink` fill, with a label (`42%`, 已完成, 已暂停, 排队中). Used in download lists only. Reading progress is part of a subtitle (`沈一舟 · 40%`); its only bar is the 4px one on the detail page (05 §4).

---

## B. Navigation & shell — `C2-Navigation-*`

### B1 Status bar · `kindle-app-shell::chrome`
32 / 28 high. `HH:MM` on the left (never seconds). Wi-Fi icon and battery icon + `82%` on the right. Text at `meta` size, **bold**; horizontal padding = page margin. Present on every page and every reader menu state. Hidden only in pure immersive reading (P23).

### B2 Page header · `widgets::page_header`
72 / 60 high, bottom border 2px `ink`. Bold `title` single line with ellipsis. Optional left icon (back) and at most 2 right icon buttons, flush with the page margin. When the page itself is one paged list (shelf, KPW6 settings level 2), the pager (C3) sits directly left of those buttons. Examples: 书架 (`‹ 1 / 3 ›`, `search`, `more`), 设置 (`power`), ← 书籍详情 (`more`).

### B3 Bottom nav · `widgets::bottom_nav`
- 74 / 64 high, top border 2px `accent_bg`, **4 or 5 equal items** (icon + `meta` label).
- Current item: bold label + 4px `accent_bg` bar on the top edge. **No pressed state.** Switching happens on tap.
- Fixed order: 书架 is always first and 设置 always last. App tabs go in between (`04-app-framework.md`).
- On settings level 2 (KPW6), tapping the current 设置 item returns to level 1.

### B4 Tab strip / underline tabs · `widgets::tab_strip`
- Equal-width or fixed-width text tabs, bottom border 1px `ink` (on the shelf, 1px `weak_line`). Selected = bold + 4px `accent_bg` underline. **No pressed state.**
- Used for: shelf filters, detail filters (全部 / 未读 / 已缓存 / 书签), reader drawer (目录 / 书签).
- Filter tabs have a **fixed width per tab**, set by the longest label (e.g. 已缓存) so bold text doesn't shift neighbours.
- If tabs don't fit in one line (shelf), the strip ends with 「更多…」, which opens a **full-width drop-down panel** under the strip with **all** filters in a grid (4 / 3 columns, touch-height cells, 2px frames, selected = inverted). The panel has no title row and no close button: 更多… itself or a tap outside closes it. Never scroll horizontally. When a hidden filter is selected it is swapped into the strip, so only one item ever shows as selected.

---

## C. List kit — `C5-ListKit-KS1` / `-KPW6`

Shared by the detail pages and the reader. There is **no separate catalog page** on either device: the full chapter list lives on the detail page, and while reading in the left drawer (06 §6).

### C1 Page header / selection bar (L1)
- Normal: the page header (B2).
- Batch mode replaces the **whole page header**: same height, same 2px rule, `×` in the back slot, 「已选 N 章 / 话」 at the same size and weight as the title. The filter toolbar and its pager stay where they are and keep the page the user was on, so the user can page and switch filters while selecting; the selection is kept.
- While selecting, the 书签 filter tab is not offered.
- Right side, in this order: **本页全选** · **全选** · **删除 N** (text buttons, regular weight) · **缓存 N** / 下载 N (the only primary button).

| Button | Selects / does | Shown when | Text when everything it covers is selected |
|---|---|---|---|
| 本页全选 | every selectable row on this page | the filtered list has more than one page | 取消本页 |
| 全选 | every selectable row under the current filter, **all pages** | always | 取消全选 |
| 删除 N | deletes the N selected rows that are cached | N > 0 | — |
| 缓存 N / 下载 N | queues the N selected rows that are not cached | N > 0 | — |

- Selectable = not locked and not downloading. Cached rows are selectable (for 删除). 取消全选 / 取消本页 only clears the rows it covers; rows picked under another filter stay selected.
- Fixed widths by the longest text: 本页全选 and 全选 120 / 100, 删除 and 缓存 104 / 88 inside a touch-high hit area. The last text button ends on the page margin.

### C2 List toolbar (L2)
- Left: fixed-width underline filter tabs (width = longest, 已缓存). Right: pager (C3), then the sort text button (icon `sort` + 正序 / 倒序), whose text ends on the page / column margin.
- When the 书签 filter is on, the list is not sortable, so the sort button is **hidden but keeps its slot**, so the pager does not move. Bookmarks keep their stored order.

### C3 Pager (L3) · replaces `widgets::page_bar`
- `‹ n / N ›` in the list's **head row**, directly left of that row's action buttons (or at the far right when there are none). No frame, no bar. **Never under the list** (P13).

| Page | Head row that carries the pager | To the right of it |
|---|---|---|
| Shelf | Page header | 搜索 · ⋯ |
| Detail | Filter toolbar (L2) | 正序 / 倒序 |
| Search results | 「找到 N 本 · 来自 N 个书源」 row | nothing |
| In-book search results | 「找到 N 处 · 已缓存的 N 章」 row | nothing |
| Reader drawer | 目录 \| 书签 tab row | 正序 / 倒序 |
| Font picker | ← 返回 · 选择字体 · 共 N 款 row | 导入字体 |
| KPW6 settings level 2 (only if a group overflows) | Page header | nothing |

- Arrow hit areas 56×56 / 48×48. The page number is a fixed-width slot (72 / 64) with tabular digits; the whole pager is 184 / 160 wide.
- The first/last page disables the matching arrow (disabled style, same place). With only 1 page the pager is **hidden**; the buttons to its right do not move because they are right-aligned.
- Swiping the list left / right turns the page (threshold 33px horizontal, mostly horizontal, ≤ 900 ms); a swipe never triggers the row or cover under it.
- Tapping the number opens the jump list. While it is open, the number is inverted.

### C4 Jump list (L4)
- Opens **downward** from the head row, 360 / 300 wide, its right edge on the pager's right edge, 2px frame. One row per page, rows 56 / 48: left 「第 N 页」, right that page's range (e.g. 第 145–168 章). The current page row is inverted.
- 6 / 5 rows per screen. More pages page in groups with `‹ g / G ›` at the bottom of the list (no scrolling).
- Ranges are computed from the **actual items on that page** under the current sort (in 倒序, 第 1 页 shows the highest chapters). For bookmarks the range is a count (`N 条`).
- Tap a row to jump and close. Tap outside to close.

### C5 Bar button (L5)
- Text button = icon + text, no frame. The hit area is the full row height. Pressed = the whole block inverted.
- Primary action = filled `accent_bg`, bold, **at most one per bar**.
- Bar actions with no target are **hidden**. Panel/settings controls and pager arrows use **disabled** instead. All states keep the same width.

### C6 Chapter row (L6)
- One type everywhere, **always a single line**: index · title · status. Heights: detail 72 / 52, reader drawer 60 / 52.
- Current chapter: 6px `accent_bg` bar on the left + bold title, and 「读到 60%」 (position **within the chapter**) before the status. Read: title in `secondary`. Has a bookmark: small filled bookmark after the title.
- Status at the right edge: download icon (its own touch-size button) / progress % with a thin bar / 已缓存 / lock + price (e.g. 30 币). Its right edge sits on the page margin.
- Batch mode: a square box replaces the index (the one allowed box, see P14): outline = not selected, solid = selected. The status stays visible as text, so the user can tell what 删除 and 缓存 will act on. Locked rows show 未解锁 and cannot be selected (disabled style); rows being downloaded cannot be selected either.

### C7 Episode cell (L7, comics)
- 74 / 60 high, 2px frame. The cell shows only 「第 N 话」 on one line. Free and purchased episodes are not marked. Prices appear only in the unlock dialog.
- **Downloaded = a small solid triangle in the bottom-right corner** (legs 18 / 14, flush with the inside of the frame, `ink`; `accent_fg` in a selected cell). No icon and no legend.
- Top-right: lock (not unlocked; the frame turns `line`) or bookmark. While downloading: a 4px progress bar along the bottom. Current: 6px left bar + bold. Read: `secondary` text.
- Batch: a selected cell is fully inverted; a cell that can't be selected is disabled.

### C8 Bookmark row (L8)
- Bookmark icon · excerpt (1 line) · position · trailing `trash` button. Same height as the chapter row. On the detail page the position is chapter + page (第十章 · 第 2 页); in the narrow reader drawer only the chapter.
- **Delete with undo in place.** Tapping `trash` does not remove the row: the bookmark icon becomes an outline, icon and excerpt turn `disabled`, the position reads 「已删除」, and 「恢复」 (`caption`, `ink`, right edge on the page margin) takes the place of the trash button. The row link is off while deleted. No dialog, no toast, nothing else moves.
- The bookmark is really dropped when the user leaves the list: another filter or drawer tab, closing the drawer, leaving the page, or entering batch mode. Paging inside the list does not drop it.
- Everything else (the bookmark toggle in the reader top bar, the small mark in chapter rows) treats a deleted-but-restorable bookmark as gone.

### C9 In-book search hit (L9)
- One row per hit: an excerpt of **at most two lines** plus chapter and page. The keyword is **bold** and always inside those two lines; a long lead-in is cut from the front and starts with 「…」.
- KS1: 88 high, left column 176 wide (chapter 17, page 15 `muted`), gap 24, excerpt 20 / line height 1.5. KPW6: 84 high, excerpt 17 / line height 1.4, below it 「第一章 雨季 · 第 1 页」 at 13 `muted`.
- Tapping a row opens that page in the reader (06 §12).

---

## D. Display & input — `C4-Overlays-*` (crops of real pages)

### D1 Frontlight & refresh rows
The same row set is used in the reader 显示 panel (`06-reader.md`) and in settings → 显示与刷新 (`05-pages.md`), and both bind to the **same values**:
- 前光: cell slider 0–24. 色温: cell slider 0–24. Each takes its own row (KS1 too).
- 刷新 / 刷新策略: segmented **画质 · 均衡 · 快速 · Kindle**.
  Mapping to `kindle-epdc::RefreshPreset`: 画质 = `HighQuality`, 均衡 = `Normal`, 快速 = `Fast`, Kindle = `KindleSwipe`.
- 全刷 / 全刷间隔: segmented **关闭 · 3 页 · 6 页 · 10 页 · 20 页**. Editable only under 均衡 and Kindle. Under 画质 it is fixed to a single disabled segment 「每页全刷」. Under 快速 the whole control is disabled with no segment selected (the stored interval is kept for when the user switches back).
- 立即全刷 (full refresh now) is a framed button **in the reader panel only**, next to 刷新.
- Settings only: the sub-line under 刷新策略 follows the selection. 画质「每页全刷，残影最少」· 均衡「按间隔全刷，速度与画质平衡」· 快速「局刷优先，翻页最快」· Kindle「跟随 Kindle 系统设置」.

### D2 Touch keyboard · `kindle-ime` + `widgets::touch_keyboard`
- 406 / 344 high, `paper` base. Letter keys have a 2px dark-gray frame. Function keys (⇧ ⌫ 123 中/英) have a 2px `ink` frame and bold labels, **no gray fill**. The action key is `accent_bg` with `accent_fg` text, and its label depends on context: 搜索 / 完成 / 确定.
- Row 1: raw pinyin (`yu'ye`). Row 2: candidates, with candidate paging `‹ ›` and collapse `×` grouped on the right.
- 123 layout: digits row, symbols row (`- / : ; ( ) ¥ @ " "`), punctuation row (`。，、？！…` + ⌫), bottom row ABC · 中/英 · space(拼音) · action. With no pinyin typed, the candidate row shows common punctuation.
- Dark version: `S-KS1-D5-Keyboard`.

---

## E. Overlays — `KS1-P5-Overlays` / `KPW6-P5-Overlays`

No shadows, no backdrop dimming animation, 2px `accent_bg` frames, all rows/buttons ≥ touch.

### E1 Modal dialog · `widgets::modal_dialog`
- Centered, width **560 / 596**. 2px frame plus an outer **paper ring of 12 / 8** that separates it from content behind it.
- Bold `heading` title, body ≤ 6 lines. Buttons right-aligned, with the primary one on the right (取消 | **清除**).
- Tapping outside = cancel.
- Used for confirmations (清除缓存 / 退出登录 / 退出应用), 点击翻页热区 (with diagrams), 换源, 简介 (full synopsis), 解锁 (comics).
- List-style dialogs (热区 presets, 换源 sources, unlock options) use **inverted rows** for the selected option: a full-width row, with the text kept ≥ 20 / 16 from the edge. No radio boxes.

### E2 Popover menu · `widgets::popover_menu`
- Width **360 / 300**, attached to the lower edge of its anchor. The anchor shows as pressed (inverted) while open. Rows 60 / 52, label left and optional value right (刷新目录 · 2 小时前). Disabled rows use gray text.
- Single-select groups (sort): the selected row is fully inverted. No check icon.

### E3 Toast · `chrome::render_toast_overlay`
- `accent_bg` box with `accent_fg` text (`caption`), auto-dismiss after **1.8 s**, not tappable.
- Horizontally centered. Its bottom edge sits **24 px above the bottom bar** (bottom nav, reader bottom bar). On pages without a bottom bar (detail, scan-QR) it sits 40 px above the screen edge. When a reader panel is open, it sits 24 px above the panel's top edge; when the comic progress strip is showing, above the strip. A toast never covers a control.

### E4 Waiting / failed box · `widgets::waiting_indicator`
- One box, two states. **Waiting** = 2px **dashed** frame + static `refresh` icon. **Failed** = 2px **solid** frame + `warning` icon. Same size, same place, so one local refresh turns one into the other.
- Content: icon (28 / 24) · bold title · optional `meta` line with the source name · buttons at the right (touch-high, min-width 88 / 72). Height 96 / 80 in the reader.
- Waiting: 正在加载这一章 / 书海阁 / [取消]. No animation, no elapsed seconds (a counter would refresh the panel every second).
- Failed: 这一章没有加载出来 / 书海阁 · 网络超时 / [换源] [**重试**]. 重试 is the primary button and always last. 换源 / 换图源 appears only when the App has sources.
- Show the waiting box only when the wait passes about **1 s**; until then leave the previous content on screen.
- Used in: search (正在搜索 18 个书源 / 已完成 6 个 / [取消]), in-book search, chapter and comic page loading (06 §11).

### E5 Empty state · `widgets::empty_state`
- Icon (48 / 44, stroke 1.9, `muted`) + bold `heading` title, centered. No illustrations. Add one line of text and **one** button only when there is something useful to do from here.

| Where | Title | Line | Button |
|---|---|---|---|
| Shelf, text | 书架还是空的 | 搜索一本书加入书架，或导入本地 EPUB / TXT | **去搜索** |
| Shelf, comic | 书架还是空的 | 去「发现」追一部漫画，或导入本地 CBZ / ZIP | **去发现** |
| Search, in-book search | 没有找到“灯塔” | — | — (the input with its × is right above) |
| Reader drawer, 书签 | 还没有书签 | — | **添加书签** (marks the current page) |
| Detail list | 还没有书签 / 没有符合条件的章节 / 没有符合条件的选集 | — | — (text only, `muted`, no icon) |

---

## F. Settings kit — `C6-SettingsKit-KS1` / `-KPW6`

The settings page is a **frame + rows**. Apps declare the groups and rows (`04-app-framework.md`). The kit only provides these row types. `kindle-app-shell::settings::SettingsRow` needs to be reshaped to exactly this set.

Every row: title on the left (+ at most one gray `meta` sub-line), **exactly one control on the right**. Row height **72 / 60** for every row that can be operated, with or without a sub-line; only a read-only value without a sub-line is **60 / 52**. 1px `weak_line` separators. Do not use cards, avatars, framed buttons, dashed slots or gray info blocks in settings.

| Row | Look | Behaviour |
|---|---|---|
| **Switch** `T` | title (+sub) · square switch | Whole row toggles. Disabled: switch + title in disabled style (e.g. 默认跨页切半 when not applicable) |
| **Value, read-only** `V` | title · value in `ink` | Not tappable (版本, 设备, 下载位置) |
| **Value, run now** `V+act` | title (+sub) · value in `secondary`, **no ›** | Runs on tap, confirms with a toast (立即同步 → 「已同步」) |
| **Value, opens** `V+chev` | title · value in `secondary` + `›` | Opens a dialog or sub-page (书源管理 › , 点击翻页热区 ›) |
| **Value, dangerous** | same as "opens" | Always goes through a confirmation dialog (退出登录, 清除缓存). Never red text or a framed button |
| **Slider** `S` | title · cell slider (− cells + value) | One slider per row (前光, 色温) |
| **Segmented** `G` | title + sub-line that follows the selection · fixed-width segmented (344 / 300) | 2–5 options. Disabled whole / fixed single value as in A3 |

After an action has nothing left to act on, the row becomes read-only. Example: once the cache is cleared, 清除缓存 shows 「无缓存」 as a read-only value with no `›`.
