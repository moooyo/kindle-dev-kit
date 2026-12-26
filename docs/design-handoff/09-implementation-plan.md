# 09 · Implementation plan and acceptance

Follow each repo's `AGENTS.md`. For example, `weread` says to reply in Chinese, write code, comments and docs in English, and run verification on `ssh test-env` (no local builds unless authorized). Shared work goes into `kindle-dev-kit` first. The four apps then only change their configuration and App pages.

## Order of work

### Step 1 · `kindle-eink-ui`: tokens, icons, primitives
1. `ThemeMetrics`: apply the token deltas in `08-spec-delta.md` (bottom nav 74, tab strip 56, two-line row 72 / 60, dialog 560 / 596, popover 360 / 300, switch sizes, inverted inset 20 / 16, pager metrics). Keep everything derived from `ThemeMetrics`; no literals in widgets.
2. `icons`: add `Sort`, `Source` (paths in `icons/icons.json`); drop `Check`, `Menu`, `Plus` once nothing uses them. Check every icon against `screens/F3-Icons.png`.
3. Primitives (03 §A, §B): square switch, cell slider (24 cells), continuous slider (round thumb), segmented with `Normal / Disabled / Fixed` modes and 2–5 segments, keyword tag, underline tabs (fixed per-tab width, `更多…` overflow + drop-down filter panel), text input with a reserved clear slot.
4. List kit (03 §C): pager (head row) + jump list (downward) + swipe paging, selection bar (本页全选 / 全选), list toolbar, bar button (hide-when-empty), chapter row, episode cell, bookmark row with undo, in-book search hit.
5. Overlays (03 §E): modal with paper ring and inverted option rows; popover with inverted selection; toast with an explicit bottom offset (bar / panel top + 24; 40 where there is no bar); waiting / failed box; empty state.
6. Keyboard (03 §D2) restyle in `touch_keyboard` / `kindle-ime`.
7. **Tests**: render every primitive in all states for both profiles with the headless renderer, and assert (a) widths equal across states, (b) hit boxes ≥ touch, (c) only palette values, no gray fill in selected / pressed states.

### Step 2 · `kindle-app-shell`: the frame
1. `AppFrameConfig` + validation (04 §Suggested config types).
2. Bottom nav from config (书架 first, 设置 last, 4–5 items).
3. Shelf (05 §1): grid only, 5 × 3 at 154 × 206 / 3 × 2 at 172 × 229, badges, subtitle with progress, filters + 更多…, ⋯ menu, pager in the page header, swipe paging, empty state.
4. Settings (05 §2): the new `SettingRow` set; **KS1 two panes** / **KPW6 two levels**; shared groups provider bound to the single display/refresh store shared with the reader; dialogs (热区 presets, 清除缓存, 退出登录, 退出应用).
5. Search (05 §3): idle tags, keyboard docking, results (KS1 2 × 6 cards / 8 rows with keyboard; KPW6 9 / 5), waiting and empty states.
6. Detail (05 §4): KS1 two columns (14 × 72), KPW6 one column (8 × 52), batch mode with 全选 across pages, bookmark undo, jump list, ⋯ menu, synopsis dialog, episode grid for comics. Remove the old catalog page.
7. In-book search (05 §5): the search page with the book as source, results list, return to the same place.
8. Sleep and QR card (05 §6–7).

### Step 3 · `kindle-reader-kit` (+ `kindle-comic-kit`)
1. Replace extension slots with `ReaderAppConfig` (06 §13).
2. Chrome: top bar (search conditional), single bottom bar with 3–5 tabs, the transparent close layer behind the chrome, status bar in all menu states.
3. Panels: 显示 / 文字 / 漫画 with the KS1 pairing rules vs KPW6 one-per-row; App tab panel from the 4 row types; font picker.
4. Left drawer (目录 / 书签), 17 / 13 rows per page, pager in the tab row + jump.
5. Comic chapter strip, with the 返回 behaviour after a jump (06 §5).
6. Lightbox (shared by illustrations and comics).
7. Tap-zone presets + the vertical-strip variant; RTL mirroring.
8. KS1 stylus: strokes keyed by layout signature (hide on layout change, restore on return).
9. Toast placement rules (06 §10).
10. Loading and failure for chapters and comic pages (06 §11), search hit highlight (06 §12).

### Step 4 · Apps (`weread`, `legado`, `bilicomics`, `aidokuForKindle`)
1. Declare each `AppFrameConfig` exactly as in `04-app-framework.md`.
2. Remove all old extension-slot / pill / 更多 usage, and the separate frontlight/refresh popups.
3. Bind App actions (sync, logout, source change, cache, download, re-load).
4. App pages (书城, 笔记, 发现, 下载, 历史, 书源 management, login flows, unlock) are **phase 2**. Build them from kit components following the same principles; they are not designed here.

## Acceptance checklist

For each device and each board in `07-states.md`, render the same state and compare it with `screens/<board>.png` (and use `layout/<board>.json` for geometry). Fonts may rasterize slightly differently; geometry, structure, states and copy must match.

- [ ] P2/P3: no colors, no shadows, **no gray fill as a state**; pressed / selected strictly `accent_bg` ↔ `accent_fg`.
- [ ] P4: corner radius 0 everywhere except slider thumbs.
- [ ] P5/P6: no animation or scrolling; every list pages with the head-row pager; every pager can jump and every list can be swiped.
- [ ] P7: every control box ≥ 56×56 / 48×48 (automated from the widget tree; 01 §P7 says how to read `layout/*.json` for this).
- [ ] P9: QR white with its quiet zone in light and dark.
- [ ] P12: KPW6 reader chrome ≤ 152 (text) / 208 (comic with strip).
- [ ] P13: one bar at the bottom of every screen; no pager, batch bar or progress row anywhere near the bottom edge, except the comic chapter strip (automated check in 01 §P13).
- [ ] P14: no check icons / radio boxes for selection (batch-mode boxes excepted).
- [ ] P15: toggling any state does not change any control's box (automated: render both states, diff boxes).
- [ ] P16: inverted rows keep a text inset ≥ 20 / 16.
- [ ] P17: bar actions hidden when they have no target; settings / panel controls disabled instead.
- [ ] P18: nav / tab strips have no pressed state.
- [ ] Batch mode: entering keeps the page; 全选 covers all pages of the current filter; 缓存 / 删除 counts match the selection; × changes nothing.
- [ ] Bookmarks: delete → 恢复 works in the detail page and in the drawer; leaving the list drops them.
- [ ] Loading: nothing flashes under 1 s; loading ↔ failed does not move or resize the box; 重试 / 换源 / 取消 work; tap zones still work.
- [ ] In-book search: `back` returns to the original reading page; reopening keeps the results and their page; every excerpt contains the keyword.
- [ ] P20: KS1 layouts follow the KS1 boards (5 × 3 shelf, two-pane settings, two-column detail, paired short segments), not scaled KPW6.
- [ ] P21: no 更多 / 更多设置 / extensions anywhere; each App's nav, settings groups and reader tabs match `04-app-framework.md`.
- [ ] Dark mode: images and QR not inverted; switches keep their structure.
- [ ] Toasts: 24 above the bottom bar / open panel, 40 above the edge without a bar, 1.8 s, never over a control.
- [ ] Physical sign-off: load the KS1 / KPW6 PNGs from `screens/` on the devices and compare them with the running app.

## Not covered by this handoff (phase 2)

- App pages: WeRead 书城 / 笔记 / statistics / thoughts & highlights; Legado 发现 / 书源 management / Wi-Fi transfer; BiliComics 发现 / 下载 queue / wallet / unlock purchase flow; Aidoku 浏览 / 历史 / 下载 / source repos and filters.
- Login flows beyond the QR card layout.
- Unlock dialog business rules (the dialog pattern exists: modal + inverted option rows).
