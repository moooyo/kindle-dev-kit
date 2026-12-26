# 10 · Changelog

The other documents already describe the final state. This list is only for work that was started from an earlier package.

- **Part A**: since the first 2026-12-25 package. That one still has `screens/KPW6-I5-Catalog.png`.
- **Part B**: since the 2026-12-17 package. Read it together with Part A.

# Part A · since the first 12-25 package

### New
- **Chapter / comic page loading and failure** (06 §11, 03 §E4): `R14`, `R15`, `C9`, `C10`.
- **In-book search** page, results and hit highlight (05 §5, 06 §12, 03 §C9): `I8-BookSearch`, `A8`, `R16`. New config field `source_label`.
- Batch mode **全选** across all pages of the current filter, next to 本页全选. 本页全选 is hidden with one page.
- Bookmark deletion is undoable in place: 「已删除 · 恢复」 (03 §C8). The 已删除书签 toast is gone.

### Changed
- Comic progress strip: stays above the tabs in the menu state (an early 12-25 copy had removed it). It is the one agreed exception to P13.
- Entering batch mode keeps the current page (it used to jump to page 1). Cached rows can be selected and keep their status text; the page's own buttons are disabled meanwhile.
- Downloaded episode = solid corner triangle instead of a download icon. The comic drawer says 已下载; 免费 / 已购 are no longer shown there.
- 加入书架 → 已在书架 only changes its words; it is not inverted.
- Shelf ⋯ menu labels: 阅读进度 · 角标. Sort and filters really act on the grid.
- Search waiting box: progress 「已完成 6 个」 and 取消 instead of repeating the query.
- Tap-zone dialog: the whole selected tile is inverted, without changing size.
- Scan-QR: the duplicate title 「使用手机扫码登录」 is gone.
- KS1 settings: wider slider cells, so 前光 / 色温 end on the page margin like the other controls.
- Shelf ⋯ menu rows are 60 / 52 like every other popover (were 56 / 48). Settings switch rows: the whole row is one control.
- Empty states: icon always 48 / 44 with a `heading` title. A search without results has no buttons (03 §E5).
- Now written down correctly for KPW6: slider thumb 20, cell slider 20 high with gap 3. The two-line detail synopsis, and the 60 / 52 height only for read-only settings rows.
- Sample progress reads the same everywhere: 40% of the book, 60% of the chapter.

### Removed
- **KPW6 catalog page** (`KPW6-I5-Catalog`). The detail page has the same list.
- Shelf ⋯ menu entry 批量管理 / 移出书架.
- Icons `check`, `menu`, `plus`, `profile` (nothing uses them) → 26 icons.

# Part B · 12-17 → first 12-25 package

One theme: **nothing sits on top of a bottom bar any more** (only the comic reader keeps its progress strip).

### Paging (all lists)

| | 12-17 | 12-25 |
|---|---|---|
| Position | Centered under the last row | In the list's **head row**, left of the action buttons (table in 03 §C3) |
| Size | 72×56 / 64×48 arrows, number 96 / 80 | **56×56 / 48×48** arrows, number **72 / 64** |
| Jump list | Opens upward, centered | Opens **downward**, right edge on the pager's right edge |
| Swipe | Detail, search, drawer | Every list, **including the shelf** |

Rows gained: KS1 detail 13 → **14**; KPW6 detail 7 → **8**, comic grid 20 → **24**; search with keyboard 7 / 4 → **8 / 5**, KPW6 without 8 → **9**; reader drawer 16 / 12 → **17 / 13**.

### Shelf
- Covers 150 × 200 → **154 × 206 (KS1) / 172 × 229 (KPW6)**. First and last column sit on the page margins; rows are spread over the full height down to the nav.
- Covers in a row always share their top edge (a two-line title no longer pushes one cover up).
- Comic subtitle 「第 23/42 话」 → **「23/42 话」**. The author / source is ellipsized first, never the progress.
- 更多… filter panel: title row and 收起 button removed. The ⋯ menu has a rule between 排序方式 and 显示.

### Detail
- Batch mode: the selection bar replaces the **page header** on every page (was: the toolbar on detail pages). Filters and pager stay, so a selection can span pages. The 书签 tab is not offered while selecting.
- Sort is hidden under 书签 but keeps its slot.
- Page header rule is 2px here too. The last text button in a row ends on the page margin.
- Toast: 40 above the screen edge.

### Search
- Header 搜索 button removed; the keyboard's 搜索 key is the only one. The input always runs to the page margin and always has an ink frame.

### Reader
- Comic 上一话 / slider / 下一话 strip: **unchanged**. It is the one agreed exception to P13.
- Drawer: pager in the 目录 | 书签 row; KS1 inner margin 16 → **24**.
- Font picker: pager in the ← 返回 row, with the title 「选择字体 · 共 N 款」.

### Settings
- KS1: left index padding 20 → **36** (aligned with the title), right pane right padding 28 → **36**.
- KPW6: if an App group ever overflows, its pager is in the level-2 header.
- 点击翻页热区 dialog: legend removed.

### Removed from the kit
`footer pager`, the search header button.
