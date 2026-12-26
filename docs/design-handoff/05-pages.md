# 05 · Pages

Each page lists its reference boards. `screens/<board>.png` is the picture, `layout/<board>.json` has exact boxes, and `prototype/<board>.dc.html` has markup and state logic. State boards (`S-…`) are listed in `07-states.md`.

---

## 1. Shelf 书架 (frame page, all apps)

Boards: `KS1-P1-Shelf`, `KPW6-P1-Shelf` (interactive, text app) · states `F1` comic app / 5-item nav · `F2` ⋯ menu · `F3` filters overflow → 更多… · `F4` 0 filters, badges and progress off · `F5` empty · `D1` dark.

Structure, top to bottom: status bar → page header (with the pager) → filter strip → cover grid → bottom nav. The grid owns the whole height between the filter strip and the nav; nothing sits between the covers and the nav (P13).

- **Header:** 「书架」 (`title`, bold); on the right the pager `‹ 1 / 3 ›` (C3), then `search` and `more` (⋯) icon buttons. No grid/list toggle: **the shelf is a cover grid only.**
- **Filter strip:** underline tabs on one line (strip 64 / 52 high, bottom 1px `weak_line`). Selected = bold + 4px `accent_bg` underline; unselected text `secondary`. Filters come from the App (`ShelfConfig.filters`); 全部 is first. 0–N filters. If they don't fit, the last slot becomes 「更多…」, which opens the drop-down panel with all filters in a grid (B4). No horizontal scrolling. Picking a hidden filter swaps it into the last visible slot, so exactly one tab shows as selected. With 0 filters the strip is not rendered (`F4`).
- **Grid:** **KS1 5 × 3 = 15 per page, covers 154 × 206**; **KPW6 3 × 2 = 6 per page, covers 172 × 229**. The first and last column sit exactly on the page margins (column gap 22 / 40 follows from that). A row reserves cover + two title lines + one subtitle line (285 / 295), covers in a row always share their top edge. Rows are spread evenly over the full height: padding 28 / 28 (KS1), 16 / 14 (KPW6), the rest goes between the rows. The last page keeps the same row positions. KS1 uses the extra area for more books, not larger covers.
- **Paging:** the header arrows, the jump list, or a left / right swipe on the grid.
- **Card:** cover (or a dashed frame + `book` icon when there is no cover image) · top-right **at most one badge** (square, black on white or white on black; e.g. 本地, 更新, a count) · title ≤ 2 lines · one subtitle line that **includes progress** (`沈一舟 · 40%`, `哔哩漫画 · 23/42 话`, `未读`). When the line is too narrow, the author / source gets the ellipsis; the progress part is never cut. There is no separate progress row and no progress bar.
- **⋯ menu** (`F2`): see `04-app-framework.md` → Shelf ⋯ menu. 阅读进度 off removes the progress part of the subtitle; 角标 off removes badges. Sorting and filtering really reorder / narrow the grid and go back to page 1; the menu closes after a sort is picked.
- **Tapping a cover opens the detail page** (book or comic), not the reader. 继续阅读 is one tap further.
- **Empty** (`F5`): empty state (E5; copy per kind in the table there).
- **Bottom nav:** see B3; 书架 is selected. Tapping 设置 goes to the settings page; App tabs open App pages (phase 2).

## 2. Settings 设置 (frame page, all apps)

Boards: `KS1-P2-Settings`, `KPW6-P2-Settings` (interactive) · states `F6`–`F14` per device (see `07-states.md`) · kit `C6-SettingsKit-*`.

Content = App groups + shared groups (`04-app-framework.md`). Rows = the settings kit (03 §F). The header is 「设置」 with the `power` icon on the right (退出应用 → confirmation dialog).

### KS1: two panes
- **Left pane 300 wide** (1px `ink` divider on its right): the group index. One row per group, **72 high**, group name (`body`) + one-line summary (`meta`, `muted`), left padding 36 (aligned with the page title), right 20. **Selected group = whole row inverted** (bold name, `accent_fg` summary).
- **Right pane** (629 wide, row padding 28 left / 36 right, so controls end on the page margin): **the whole selected group at once**, without repeating the group name and without paging. Rows per 03 §F.
- Bottom nav as on the shelf, with 设置 selected.

### KPW6: two levels (no page-wide paging)
- **Level 1 — group list:** header 「设置」 + `power`. One row per group, **64 high**: name (`body`) + summary (`meta`, `muted`) + `next` (›) icon on the right, 1px `weak_line` separators, padding 20. The whole row is the hit area. There are 6–7 groups, which always fit on one screen.
- **Level 2 — one group:** header 「← 组名」 (`back` icon + group name as the title; no `power` icon). The group's rows follow directly; the group name is not repeated in the list.
- No 「（续）」 headers and no paging across groups. A group is designed to fit one screen (the largest shared group, 显示与刷新, takes 6 × 60 = 360 of 696 available). **Only if** an App group ever overflows does that group page, with the pager (C3) at the right of the level-2 header.
- The bottom nav stays visible on level 2. Tapping ← or the (selected) 设置 nav item returns to level 1.
- Deep link: `group = <title>` opens level 2 of that group directly; on KS1 it selects that group in the left pane.

### Dialogs on settings
Centered modal (E1, 560 / 596):
- **点击翻页热区:** 5 preset cards with a diagram each (标准三区 · 右手非对称 · 全屏前进 · L 型 · 仅滑动), in a grid of 3 per row (second row 2). The **whole selected tile is inverted** (name bold); the diagram inside keeps its white ground, and the tile does not change size. One line under the grid describes the selected preset, then a 完成 button. No legend: the diagrams are labelled 上 / 下 / 菜单 / 滑动 themselves. Zone geometry is in `06-reader.md` §Tap zones.
- **清除缓存？ / 退出登录？ / 退出应用？**: copy in `04-app-framework.md`.

Toasts (E3) sit 24 above the bottom nav. After 立即同步 →「已同步」, after logout →「已退出登录，回到扫码登录页」.

## 3. Search 搜索 (shared component page)

Boards: `KS1-I1-Search`, `KPW6-I1-Search` · states `A1` typed · `A2` pinyin · `A3` candidate page 2 · `A4` 123 · `A5` searching · `A6` results + keyboard · `A7` results (keyboard closed) · `D5` dark keyboard.

- **Header:** `back` + search input (A8) in the header row, running to the right page margin. Its width never changes. There is **no 搜索 button in the header**: the keyboard's 搜索 key is the only one. The input frame is always 2px `ink`. Placeholder「搜索书名或作者」. Tapping the input opens the keyboard. A clear `×` appears inside the input once there is text (its slot is always reserved).
- **Idle:** 「最近搜索」 + 清空 (text button with a hit area ≥ touch), then keyword tags (A5); 「热门搜索」 tags below. Tapping a tag runs the search.
- **Keyboard** (D2) docked at the bottom (406 / 344). Typing pinyin (e.g. `yuye`, `hongloumeng`, `dengta`) shows candidates; tapping a candidate commits it; the keyboard's 搜索 key runs the search.
- **Searching** (`A5`): waiting box (E4) 「正在搜索 18 个书源」 / 「已完成 6 个」 / [取消]. 取消 returns to the input with the keyboard open and the text kept. The query is not repeated in the box; it is in the input right above.
- **Results:** head row 「找到 N 本 · 来自 N 个书源」 with the pager at its right end. With the keyboard open: KS1 8 rows / KPW6 5 rows. With it closed: **KS1 2 columns × 6 cover cards, 172 high** (cover + title + author + latest chapter + source count), KPW6 9 list rows.
- **No results:** empty state (E5) with the title 「没有找到“雨夜书摊”」 only. All sources are searched at once, so there is nothing to switch, and × in the input clears it.

## 4. Book / comic detail (with the chapter list)

Boards: `KS1-I3-BookDetail`, `KS1-I4-ComicDetail`, `KPW6-I3-BookDetail`, `KPW6-I4-ComicDetail` · states `B1` synopsis dialog · `B2` slot variants · `B3` batch select · `B4` bookmarks, one just deleted · `B5` ⋯ menu · `B6` jump list.

**There is no separate catalog page.** The chapter list is part of the detail page on both devices. While reading, 目录 opens the left drawer (06 §6).

### KS1: two columns
- Header: `back` + 「书籍详情」/「漫画详情」 + `more`.
- **Left column 240 wide** (= cover width), column gap 36 (= page margin), right column 582. The cover is 240 × 320 at y 128, the same top edge as the list toolbar.
- Left column, top to bottom: cover → title (`title` size, bold) → author (「沈一舟 著」, `secondary`) → reading position (「读到 第十章」 + bold 「40%」 right-aligned, progress bar 4 high) → **继续阅读** (primary, full column width; 「开始阅读」 for a book that was never opened) → 已在书架 | 缓存 (two equal buttons; without batch caching the single button spans the column) → 「简介」 + synopsis (truncated; the whole block is a button that opens the 简介 dialog: full text + [知道了]) → **meta key-value table at the bottom** (2–4 rows, 30 high: label `muted` 15, value `secondary` 15; e.g. 状态 连载中 · 每日更新 / 篇幅 24 章 · 52.6 万字 / 来源 书海阁 / 更新 2 天前 · 雨停了).
- **Right column:** list toolbar (L2: filters 全部 / 未读 / 已缓存 / 书签 · pager · 正序/倒序), chapter rows **72 high, 14 per page** (L6). Both columns end at y 1192.

### KPW6: one column
- Header as on KS1. Cover 132 × 176 at the left (x 20, y 104); to its right title, author + status, 篇幅 + source, reading position with bar. The action row sits at the cover's bottom edge: 继续阅读 (primary, flexible width) · 已在书架 (88) · 缓存 (78).
- Below the cover a full-width **two-line** synopsis (48 high; tap → 简介 dialog), then the list toolbar at y 360 and **8 chapter rows × 52**.

### Comic detail
The same page, but the list is an **episode grid** (L7 cells): 4 columns, 48 per page on KS1 and 24 on KPW6. The filter labels are 全部 / 未读 / 已下载 / 书签, the button 缓存 is 下载, and 已在书架 is 已追漫. Tapping a locked episode opens the **unlock dialog** (modal, options as inverted rows, phase 2 for business logic). Prices only appear in that dialog.

### ⋯ menu (`B5`)
Items are declared by the App. Samples: book 刷新目录 · 2 小时前 / 换源 · 书海阁 / 清除缓存 · 12 章; comic 刷新选集 · 1 小时前 / 清除已下载 · 15 话 / 自动购买下一话 · 开 (BiliComics). With nothing to clear, the row shows 「无」 and is disabled. 换源 opens a dialog with inverted option rows; 清除 opens a confirmation dialog.

### Slots (props in the prototype)
1. Secondary button area: without batch caching only one button remains and it spans the area.
2. Meta key-value rows: 2–4 (KS1).
3. Filter tabs: 0–4. Without batch operations, also hide the 缓存 / 下载 button.
4. Row trailing status (books): text (已缓存 / 已购 / 免费) or a single icon (download / lock + price).

### Batch mode (`B3`)
- 缓存 / 下载 enters it: the page header becomes the selection bar (L1), the row index becomes a box, and the page's own buttons are disabled in place. The list **stays on the page and filter the user was on** (from 书签 it goes to 全部).
- 全选 covers every selectable chapter under the current filter on all pages; 本页全选 only this page. Selections survive paging and filter changes.
- 删除 N / 缓存 N appear only when they have targets (P17). Either one ends batch mode and confirms with a toast (「已删除 2 章」, 「已加入缓存队列：2 章」); × leaves without doing anything.

### Behaviour notes
- The list opens on the page that holds the current chapter. Changing the sort goes to page 1.
- Jump-list ranges follow the current sort. Bookmarks are never re-sorted, so the sort button is hidden under 书签 (its slot stays).
- Deleting a bookmark is undoable in place: 「已删除 · 恢复」 (L8).
- Empty filter: 「没有符合条件的章节」 / 「没有符合条件的选集」; empty 书签: 「还没有书签」.
- Two percentages, two meanings: next to the book it is progress in the **book** (40%), in a chapter row progress in the **chapter** (读到 60%).
- Toast: 40 above the screen edge (these pages have no bottom bar).

## 5. In-book search 书内搜索 (text apps with `search = true`)

Boards: `KS1-I8-BookSearch`, `KPW6-I8-BookSearch` (interactive) · `A8` results · reader state `R16-Hit`.

Opened by the `search` icon in the reader top bar. It is the search page of §3 with the book as its source: same header, same keyboard, same waiting box.
- **Header:** `back` (always returns to the page that was being read **before** the search, however many results were opened) + input, placeholder 「搜索这本书」.
- **Idle:** 「最近搜索」 tags of this book + 清空. No 热门搜索.
- **Searching:** 「正在搜索这本书」 / 「已搜完 5 / 12 章」 / [取消], only if it takes longer than about 1 s.
- **Results:** head row 「找到 22 处 · 已缓存的 12 章」 with the pager at its right end. Only text that is on the device is searched, and the row says how many chapters that is. Rows = L9. Per page: **KS1 12 rows × 88** (7 with the keyboard), **KPW6 8 rows × 84** (4 with the keyboard). Order = position in the book. Jump-list ranges are counts (第 1 页 · 1–12 处).
- **Open a result:** the reader opens that page with the keyword inverted (06 §12). Tapping `search` again returns to the same results on the same page of the list.
- **No results:** empty state 「没有找到“灯塔”」. No action buttons: the input is right above.

## 6. Sleep screen 休眠

Boards: `KS1-P3-Sleep`, `KPW6-P3-Sleep`. The full screen shows the current cover. A bottom band holds the title (`title` size, bold) and「沈一舟 · 读到 第十章 旧书的气味」, plus 「按电源键唤醒」. With no cover (or 休眠封面 off): a `power` icon (64) + title. Not interactive.

## 7. Scan-QR card (login, used by WeRead / BiliComics; Legado Wi-Fi transfer)

Boards: `KS1-P4-ScanQR`, `KPW6-P4-ScanQR`, `S-*-D6-ScanQR` (dark).
- Header 「扫码登录」. Centered QR container **340 / 250**, always a white background with black modules and a quiet zone of **24 / 16**, **never inverted in dark mode** (P9).
- Above the code 「打开手机 App ›「我的」›「扫一扫」」, below it 「二维码 2 分钟后失效」. Actions: [刷新二维码] [使用账号密码], both secondary framed buttons. The header already says 扫码登录, so there is no second title.
- The QR in the design is a placeholder pattern, not a real code.

## 8. Overlays reference page

`KS1-P5-Overlays`, `KPW6-P5-Overlays`: modal, popover, toast, waiting / failed box and empty state at 1:1. See 03 §E.

## 9. Immersive reading and lightbox

Covered in `06-reader.md` (boards `S-*-G5` … `G8`, `D4`).
