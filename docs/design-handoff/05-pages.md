# 05 · Pages

Each page lists its reference boards. `screens/<board>.png` is the picture, `layout/<board>.json` has exact boxes, and `prototype/<board>.dc.html` has markup and state logic. State boards (`S-…`) are listed in `07-states.md`.

---

## 1. Shelf 书架 (frame page, all apps)

Boards: `KS1-P1-Shelf`, `KPW6-P1-Shelf` (interactive, text app) · states `F1` comic app / 5-item nav · `F2` ⋯ menu · `F3` filters overflow → 更多… · `F4` 0 filters, badges and progress off · `F5` empty · `D1` dark.

Structure, top to bottom: status bar → page header → filter strip → cover grid → pager (inside the content area) → bottom nav. There is only one bar at the bottom (P13).

- **Header:** 「书架」 (`title`, bold), right side `search` and `more` (⋯) icon buttons. No grid/list toggle: **the shelf is a cover grid only.**
- **Filter strip:** underline tabs on one line (strip 64 / 52 high, bottom 1px `weak_line`). Selected = bold + 4px `accent_bg` underline; unselected text `secondary`. Filters come from the App (`ShelfConfig.filters`); 全部 is first. 0–N filters. If they don't fit, the last slot becomes 「更多…」, which opens a popover with the remaining filters (selected = inverted row). No horizontal scrolling. Picking a hidden filter swaps it into the last visible slot, so exactly one tab shows as selected. With 0 filters the strip is not rendered (`F4`).
- **Grid:** covers **150 × 200 on both devices**. **KS1 5 × 3 = 15 per page**, KPW6 3 × 2 = 6 per page. Column gap 24 / 20. KS1 uses the extra area for more books, not larger covers.
- **Card:** cover (or a dashed frame + `book` icon when there is no cover image) · top-right **at most one badge** (square, black on white or white on black; e.g. 本地, 更新, a count) · title ≤ 2 lines · one subtitle line that **includes progress** (`沈一舟 · 39%`, `哔哩漫画 · 第 23/42 话`, `未读`). There is no separate progress row and no progress bar.
- **⋯ menu** (`F2`): see `04-app-framework.md` → Shelf ⋯ menu. 显示阅读进度 off removes the progress part of the subtitle; 显示角标 off removes badges.
- **Pager:** the shared pager (C3) centered under the grid; tap the number to jump.
- **Empty** (`F5`): empty state (E5), with copy per kind in `03-components.md`.
- **Bottom nav:** see B3; 书架 is selected. Tapping 设置 goes to the settings page; App tabs open App pages (phase 2).

## 2. Settings 设置 (frame page, all apps)

Boards: `KS1-P2-Settings`, `KPW6-P2-Settings` (interactive) · states `F6`–`F14` per device (see `07-states.md`) · kit `C6-SettingsKit-*`.

Content = App groups + shared groups (`04-app-framework.md`). Rows = the settings kit (03 §F). The header is 「设置」 with the `power` icon on the right (退出应用 → confirmation dialog).

### KS1: two panes
- **Left pane 300 wide** (1px `ink` divider on its right): the group index. One row per group, **72 high**, group name (`body`) + one-line summary (`meta`, `muted`), padding 20. **Selected group = whole row inverted** (bold name, `accent_fg` summary).
- **Right pane** (629 wide, row padding 28): **the whole selected group at once**, without repeating the group name and without paging. Rows per 03 §F.
- Bottom nav as on the shelf, with 设置 selected.

### KPW6: two levels (no page-wide paging)
- **Level 1 — group list:** header 「设置」 + `power`. One row per group, **64 high**: name (`body`) + summary (`meta`, `muted`) + `next` (›) icon on the right, 1px `weak_line` separators, padding 20. The whole row is the hit area. There are 6–7 groups, which always fit on one screen.
- **Level 2 — one group:** header 「← 组名」 (`back` icon + group name as the title; no `power` icon). The group's rows follow directly; the group name is not repeated in the list.
- No 「（续）」 headers and no paging across groups. A group is designed to fit one screen (the largest shared group, 显示与刷新, takes 6 × 60 = 360 of 696 available). **Only if** an App group ever overflows does that group get a list-bottom pager (C3) inside level 2.
- The bottom nav stays visible on level 2. Tapping ← or the (selected) 设置 nav item returns to level 1.
- Deep link: `group = <title>` opens level 2 of that group directly; on KS1 it selects that group in the left pane.

### Dialogs on settings
Centered modal (E1, 560 / 596):
- **点击翻页热区:** 5 preset cards with a diagram each (标准三区 · 右手非对称 · 全屏前进 · L 型 · 仅滑动), the selected one inverted, with a legend (■ 上一页 □ 下一页 ⬚ 菜单) and a 完成 button. Zone geometry is in `06-reader.md` §Tap zones.
- **清除缓存？ / 退出登录？ / 退出应用？**: copy in `04-app-framework.md`.

Toasts (E3) sit 24 above the bottom nav. After 立即同步 →「已同步」, after logout →「已退出登录，回到扫码登录页」.

## 3. Search 搜索 (shared component page)

Boards: `KS1-I1-Search`, `KPW6-I1-Search` · states `A1` typed · `A2` pinyin · `A3` candidate page 2 · `A4` 123 · `A5` searching · `A6` results + keyboard · `A7` results (keyboard closed) · `D5` dark keyboard.

- **Header:** `back` + search input (A8) in the header row. Placeholder「搜索书名或作者」. Tapping the input opens the keyboard. A clear `×` appears inside the input once there is text (its slot is always reserved).
- **Idle:** 「最近搜索」 + 清空 (text button with a hit area ≥ touch), then keyword tags (A5); 「热门搜索」 tags below. Tapping a tag runs the search.
- **Keyboard** (D2) docked at the bottom (406 / 344). Typing pinyin (e.g. `yuye`, `hongloumeng`, `dengta`) shows candidates; tapping a candidate commits it; the keyboard's 搜索 key runs the search.
- **Searching** (`A5`): static dashed waiting bar (E4).
- **Results:** list pager at the bottom of the results (never stacked with the keyboard as a second bar). With the keyboard open: KS1 7 rows / KPW6 4 rows. With it closed: **KS1 2 columns × 6 cover cards** (cover + title + author + latest chapter + source count), KPW6 8 list rows.
- **No results:** empty state 「没有找到“雨夜书摊”」/「换个关键词，或切换书源再试」/ [切换书源] [清空关键词].

## 4. Book / comic detail + catalog

Boards: `KS1-I3-BookDetail`, `KS1-I4-ComicDetail`, `KPW6-I3-BookDetail`, `KPW6-I4-ComicDetail`, `KPW6-I5-Catalog` · states `B1` synopsis dialog · `B2` slot variants · `B3` batch select · `B4` bookmarks filter · `B5` ⋯ menu · `B6` jump list.

### KS1: detail and catalog are one two-column page
There is no separate full-width catalog page on KS1. Entering 目录 from the reader or the shelf lands here.
- **Left column 240 wide** (= cover width), column gap 36 (= page margin), right column 582. The cover is 240 × 320 at y 128, the same top edge as the list header.
- Header: `back` + 「书籍详情」/「漫画详情」 + `more`.
- Left column, top to bottom: cover (240 × 320) → title (`title` size, bold) → author (「沈一舟 著」, `secondary`) → reading position line (「读到 第十章」 + bold 「39%」 right-aligned) → **继续阅读** (primary, full column width) → secondary row 已在书架 | 缓存 (two equal buttons; without batch caching the single button spans the column) → 「简介」 heading + synopsis (truncated; the whole block is a button that opens the 简介 dialog with the full text) → **meta key-value table at the bottom** (2–4 rows, 30 high: label `muted` 15, value `secondary` 15; e.g. 状态 连载中 · 每日更新 / 篇幅 24 章 · 52.6 万字 / 来源 书海阁 / 更新 2 天前 · 雨停了).
- **Right column:** list toolbar (L2: filters 全部 / 未读 / 已缓存 / 书签 + 正序/倒序), chapter rows **72 high, 13 per page** (two-line, L6), pager under the list.
- Header: `back` + `more` (⋯ popover: 刷新目录 · 2 小时前 / 换源 · 书海阁 / 清除缓存 · 12 章 / 导出书签; disabled rows gray).
- 「选择」/「缓存」 enters batch mode: the toolbar row becomes the selection bar (L1).

### KPW6: detail page + full-width catalog page
- **Detail:** cover 132 × 176 at the left (x 20, y 104) with title/author/position to its right; the action row sits at the cover's bottom edge to the right of it: 继续阅读 (primary) · 已在书架 · 缓存. Below it a full-width one-line synopsis row (tap → 简介 dialog), then the filter toolbar, **7 chapter rows × 52** (single-line, trailing download icon / status) and the pager under the list.
- **Catalog page** (`KPW6-I5-Catalog`): header 「← 目录」 + book title, 正序 / 选择 text buttons; filter toolbar; single-line chapter rows; pager under the list. 「选择」 swaps the header row for the selection bar.

### Slots (props in the prototype)
1. Secondary button area: without batch caching only one button remains and it spans the area.
2. Meta key-value rows: 2–4.
3. Chapter filter tabs: 0–4. Without batch operations, also hide the 缓存 / 选择 entries.
4. Row trailing status: text (已缓存 / 已购 / 免费) or a single icon (download / lock + price).

### Comic detail
The same as book detail, but the catalog is an **episode grid** (L7 cells, 「第 N 话」). Tapping a locked episode opens the **unlock dialog** (modal, options as inverted rows, phase 2 for business logic). Prices only appear in that dialog.

### Behaviour notes
- Jump-list ranges follow the current sort. Bookmarks are never re-sorted, so the sort button is hidden under 书签.
- In batch mode, 删除 / 缓存 only appear when they have targets (P17).
- Toast: 24 above the pager.

## 5. Sleep screen 休眠

Boards: `KS1-P3-Sleep`, `KPW6-P3-Sleep`. The full screen shows the current cover. A bottom band holds the title (`title` size, bold) and「沈一舟 · 读到 第十章 旧书的气味」, plus 「按电源键唤醒」. With no cover (or 休眠封面 off): a `power` icon (64) + title. Not interactive.

## 6. Scan-QR card (login, used by WeRead / BiliComics; Legado Wi-Fi transfer)

Boards: `KS1-P4-ScanQR`, `KPW6-P4-ScanQR`, `S-*-D6-ScanQR` (dark).
- Header 「扫码登录」. Centered QR container **340 / 250**, always a white background with black modules and a quiet zone of **24 / 16**, **never inverted in dark mode** (P9).
- Copy: 「使用手机扫码登录」 /「打开手机 App ›「我的」›「扫一扫」」/「二维码 2 分钟后失效」. Actions: [刷新二维码] (secondary), 「使用账号密码」 (text button).
- The QR in the design is a placeholder pattern, not a real code.

## 7. Overlays reference page

`KS1-P5-Overlays`, `KPW6-P5-Overlays`: modal, popover, toast, waiting bar and empty state at 1:1. See 03 §E.

## 8. Immersive reading and lightbox

Covered in `06-reader.md` (boards `S-*-G5` … `G8`, `D4`).
