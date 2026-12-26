# 06 · Reader (shared, text + comic)

Boards: `KS1-I6-ReaderText`, `KS1-I7-ReaderComic`, `KPW6-I6-ReaderText`, `KPW6-I7-ReaderComic` (all interactive), plus states `R*` (text), `C*` (comic), `G5`–`G8` (immersive, lightbox), `D2`/`D3`/`D4` (dark). Crate: `kindle-reader-kit` (+ `kindle-comic-kit`).

## 1. States

| State | What shows | Board |
|---|---|---|
| Immersive | Page content only, **no status bar**. Text: footer with chapter title (left) and % (right) in `meta` `muted`. Comic: full-bleed | `S-*-G5`, `G6` |
| Menu | Status bar + top bar + bottom bar (+ comic chapter strip) | `S-*-R1-Menu`, `C1-Menu` |
| Bottom panel | Status bar + top bar + panel + bottom bar, with the active tab selected | `R6`/`R7` 显示 · `R8`/`R9` 文字 · `C3`–`C7` 漫画 · `R10`/`C5`/`C8` App tabs |
| Drawer | Status bar + left drawer (目录 / 书签). **Top and bottom bars are hidden** | `R3`, `R4`, `R5` |
| Font picker | Inside the 文字 panel | `R12-Fonts` |
| Lightbox | Full-screen image viewer, no status bar | `G7`, `G8`, `D4` |
| Loading / failed | The page with a waiting or failed box (§11). No status bar, like immersive | `R14`, `R15` text · `C9`, `C10` comic |
| Search hit | Immersive page with the keyword inverted (§12) | `R16-Hit` |
| Pen (KS1) | Immersive + EMR strokes on the page | `R9-TextPen` |

Tap zones while reading (immersive): left 30 % = previous page, center 40 % = open the menu, right 30 % = next page. **Comics in 右→左 mirror the sides** (left = next). Comics in 条漫 (vertical strip) use horizontal bands instead: top 1/3 previous, middle 1/3 menu, bottom 1/3 next. Swipe also turns pages. The user can pick another tap-zone preset in settings (§8). Tapping an inline illustration opens the lightbox.

While any menu state is open (bars, panel, drawer), a full-screen transparent layer **behind** the chrome catches taps: tapping the page area closes everything (bars, panel and drawer) in one step and does **not** turn the page.

## 2. Top bar (72 / 60, bottom border 2px `ink`)

Left to right: `back` (返回, to the detail page or shelf the user came from) · two-line title block: book title (`heading`, bold) over「chapter · position」(`meta`, `secondary`), e.g. 「第十章 旧书的气味 · 40%」 or comic 「第 23 话 归航 · 8 / 12 页」 · **书内搜索** `search` icon (only if `ReaderAppConfig.search`; opens the in-book search page, 05 §5) · **书签** `bookmark` toggle (filled when the current page is bookmarked).

Reading progress lives in that subtitle. Apart from the comic chapter strip (§5), there is no progress row and no previous/next-chapter buttons anywhere in the bars (page taps cross chapters). The top bar has **no capsule/pill slots**.

## 3. Bottom bar (74 / 64) — kit tabs + App tabs

One bar, **3–5 equal tabs** (icon + label, label `meta`):

| # | Tab | Icon | Owner | Opens |
|---|---|---|---|---|
| 1 | 目录 | `toc` | kit | Left drawer (目录 / 书签) |
| 2 | 显示 | `light` | kit | 显示 panel |
| 3 | 文字 / 漫画 | `sliders` | kit | Text panel / comic panel |
| 4–5 | App tabs (0–2) | App icon | App | App panel built from panel rows |

- Selected tab = bold label + icon stroke 2.2 + 4px `accent_bg` bar on its top edge. The other tabs show a 1px `weak_line` top edge. No pressed state (P18). Tapping the selected tab again closes its panel (back to the menu state).
- There is no 更多 tab. App features live only in App tabs. Examples: WeRead = 3 tabs, Legado = 4 (书源), BiliComics = 4 (下载), Aidoku = 5 (下载 · 图源).
- KPW6 chrome budget: 28 + 60 + 64 = 152 < 212 (P12).

## 4. Panels (common grammar)

- A panel docks **directly above the bottom bar, full width**, with a 2px `accent_bg` top border. On comics there is a 6px `paper` band above that border, to separate it from comic panel lines.
- **Every text in a panel uses `caption` size (17 / 15)**: labels, segments, values, buttons.
- Row = label column (fixed width **40 / 48**, `secondary`, e.g. 前光, 刷新, 字号) + gap 16 / 12 + controls. Control height = touch; KS1 rows are spaced 72 (56 + 16).
- Panel padding: KS1 12 × 36, KPW6 8 × 20. Controls end at the right page margin. KPW6 rows are separated by 1px `weak_line`; KS1 rows have no separators.
- **KS1** pairs only *short* segmented controls two per row (边距 | 排列, 版式 | 方向, 适配 | 抖动). Sliders, the font row and everything in 显示 take a full row each. **KPW6** never pairs: one control group per row.
- A segment is never narrower than two CJK characters plus padding (else split the row).
- Values are written immediately (live preview). There is no apply/OK button.

### 4.1 显示 panel (kit, text and comic)
Rows, top to bottom:
1. **前光** — cell slider 0–24 (A7). Hidden on devices without a frontlight.
2. **色温** — cell slider 0–24. Hidden without warm LEDs (or without a frontlight).
3. **刷新** — segmented 画质 · 均衡 · 快速 · Kindle + framed button **立即全刷** (full refresh now) at the right end.
4. **全刷** — segmented 关闭 · 3 页 · 6 页 · 10 页 · 20 页. Editable under 均衡 / Kindle; 画质 → a single disabled segment 「每页全刷」; 快速 → whole row disabled. Its right edge aligns with the 刷新 row's right edge.
5. **外观** — inline switches: 深色模式 [■] and (KS1 only) 屏幕翻转 180° [■].

These are the same values as settings → 显示与刷新 (one store).

### 4.2 文字 panel (kit, text apps)
KS1 rows: 字号 (slider 14–48, step 2) · 行距 (slider 1.2–2.4, step 0.1) · 字体 (segmented, see below) · 边距 [紧凑 | 标准 | 宽松] + 排列 [横排 | 竖排] · 简繁 [原文 | 简体 | 繁体] (full row) · 排版: switches 两端对齐 · 标点挤压 · 手写: switch 笔迹批注 + buttons 撤销笔画 · 清除本页.
KPW6: the same minus 手写, with 边距 and 排列 on separate rows.

- **字体 row** = 4 common fonts + 「更多字体」: [宋体 | 楷体 | 黑体 | 系统 | 更多字体]. 「更多字体」 opens the **font picker inside the panel**: header row ← 返回 · **选择字体** · 共 N 款 · pager (C3) · 导入字体; a grid of font cells (KS1 4 columns, cell 206 × 76, 2px frame, name + source line 内置 / 系统 / 已下载 / 导入); selected = inverted cell; 12 / 9 fonts per page. If the chosen font isn't one of the first four, it **replaces the 4th segment** so the selection stays visible.
- **简繁 row** only if the App declares `script = true` (Legado yes, WeRead no). It changes display only.
- **手写 row** KS1 only. When 笔迹批注 is off, 撤销笔画 / 清除本页 are **disabled** (not hidden: they are panel controls).
- Font, size, line height, margins, dark mode and vertical layout apply live.

### 4.3 漫画 panel (kit, comic apps) — portrait only
KS1 rows: 版式 [单页 | 条漫 | 分格] + 方向 [右 → 左 | 左 → 右] · 适配 [整页 | 适宽 | 铺满] + 抖动 [关闭 | Bayer8 | 蓝噪 | Floyd] · 对比 (slider −60…+60, step 10; the value is a signed number, 0 reads 标准) · 画面: switches 智能裁边 · 跨页切半 · 锐化 + framed button **[放大查看]** (when already zoomed it becomes **[重置 1:1]**, the same width).
KPW6: the same groups, one per row.

- 条漫 (vertical strip) disables 方向 and 跨页切半.
- 适配: 整页 = whole page visible · 适宽 = fill screen width · 铺满 = fill and trim margins.
- 跨页切半: a wide spread is split in two and shown in reading-direction order.

### 4.4 App tab panels
Built only from these 4 row types (also in `04-app-framework.md`), using the same grammar as above:

| Row | Layout |
|---|---|
| Value | label · value text (`ink`, ellipsis, flexible) · optional framed button (fixed min-width 120 / 104, so the buttons in one panel line up) |
| Switch | label · inline switch with text (e.g. 净化正文（12 条规则） [■]) |
| Actions | label · 1–3 framed buttons of **equal width** filling the row |
| Segmented | label · segmented control filling the row |

Do not use cards, tiles or icons inside rows. Examples: Legado 书源 (`S-*-R10-Legado`), BiliComics 下载 (`S-*-C5-BiliComics`), Aidoku 图源 (`S-*-C8-Aidoku`).

## 5. Comic chapter strip

The one agreed exception to P13: comic readers want the page position visible and draggable at all times.

Only in the comic **menu state with no panel open** (`C1-Menu`). A row directly above the bottom bar (56 / 48 controls):
`‹ 上一话` (text button) · **本话进度** slider (current page within the episode) · `8 / 12` (bold, fixed width) · `下一话 ›`.
- Tapping or dragging the slider jumps to a page. After a jump, 上一话 turns into 「返回」 (back to where you were) at the same width.
- As soon as any panel opens, the strip gives way to the panel. It never stacks with a panel (P13).
- KPW6 budget with the strip: 28 + 60 + 56 + 64 = 208 < 212.

## 6. TOC / bookmark drawer

Opened by the 目录 tab (`R3`, `R4`, `R5`).
- Appears on the **left** (no animation). Width: KS1 463 (half the screen), KPW6 538 (most of the screen, leaving a strip of page visible on the right). It starts **below the status bar** and runs to the bottom of the screen. The right edge is 2px `accent_bg`. The top and bottom bars are hidden while it is open; the page shows on the right. Close with × in the drawer header, or tap the visible page (closes the whole menu).
- Header: book title (`title` size, bold) + 「沈一舟 · 读到 第十章 旧书的气味 · 40%」 (`caption`, `secondary`) + `close` (×) button at the right.
- Underline tabs 目录 | 书签 (B4), then the pager (C3), then the sort button (正序 / 倒序); sort is hidden under 书签. Title, tab text and row text share one left edge (24 / 20 from the drawer edge); ×, sort text and row ends share the right one.
- 目录: single-line chapter rows (L6) 60 / 52 high, **17 / 13 per page**, current chapter marked (6px bar + bold). Trailing text 已缓存 (comic: 已下载) or a lock; free / purchased episodes are not marked. No download buttons here. Tapping a row jumps there and closes the drawer.
- 书签: bookmark rows (L8) with a `trash` button per row (`R4`); deleting leaves 「已删除 · 恢复」 in place until the tab changes or the drawer closes; empty state (`R5`) with an 添加书签 button for the current page.

## 7. Lightbox (one component for illustrations and comic zoom)

Boards: `S-*-G7-LightboxFig`, `S-*-G8-LightboxComic`, `S-KS1-D4-Lightbox` (dark).
- Full screen, **no status bar** (like immersive reading). Top bar at the very top edge: caption (e.g. 雨中的旧书店) · zoom % (fixed width, e.g. 200%) · `−` · `1:1` · `+` · `close` (×), all touch-size buttons.
- Zoom 100–300 %. Drag to pan. Image keeps its pixels in dark mode.
- Opened by tapping an inline illustration (text) or 放大查看 (comic panel).

## 8. Tap-zone presets (settings → 阅读与交互 → 点击翻页热区)

Percentages of the page (x, y, w, h). p = previous, n = next, m = menu, x = no action.

| Preset | Zones | Note |
|---|---|---|
| 标准三区 (default) | p (0,0,30,100) · m (30,0,40,100) · n (70,0,30,100) | 左 30% 上一页 · 中 40% 菜单 · 右 30% 下一页 |
| 右手非对称 | n (0,0,100,100) under p (0,0,25,100) · m (30,25,40,50) | 左 25% 上一页 · 中央框菜单 · 其余下一页 |
| 全屏前进 | n (0,0,100,100) · m (25,0,50,30) | 顶部中间菜单 · 其余全部下一页 |
| L 型 | p (0,0,30,66.7) · m (30,0,40,66.7) · n (70,0,30,66.7) · n (0,66.7,100,33.3) | 下方 1/3 下一页 · 上方 2/3 同标准三区 |
| 仅滑动 | x (0,0,30,100) · m (30,0,40,100) · x (70,0,30,100) | 两侧不响应点按，翻页靠滑动 |

Later entries win where zones overlap. Comics in 右→左 mirror p and n. The vertical-strip comic mode keeps menu in the center band and pages vertically.

## 9. KS1 stylus (EMR)

- 笔迹批注 switch (文字 panel, KS1 only) enables drawing on the page; strokes are per page.
- Strokes are tied to the **layout** they were drawn on (font, size, line height, margins, orientation). After a layout change the strokes are **hidden**, and they come back when the original layout is restored. Never draw them over reflowed text.
- 撤销笔画 / 清除本页 act on the current page and are disabled when the pen is off.

## 10. Toasts in the reader

24 px above the bottom bar in the menu state (above the comic chapter strip when it shows); **24 px above the panel's top edge when a panel is open**. Examples: 「已添加书签」, 「已缓存后续 10 章」, 「已加入下载：第 23 话」.

## 11. Loading and failure

One box (03 §E4) in two states: dashed = loading, solid = failed. Same size and place, so switching between them is one local refresh.

**Timing.** Keep the previous page on screen for about 1 s. Only if the content is still missing after that, show the loading box. Cached chapters never show it.

| | Text chapter (`R14`, `R15`) | Comic page (`C9`, `C10`) |
|---|---|---|
| Unit | The chapter | One page image; the others load on their own |
| Page around it | Chapter title at its normal place, footer (title + %) at its normal place | Blank page |
| Box | Right under the title, where the text will start; full text width; 96 / 80 high | Centered on the page (in 条漫 / multi-image layouts: in the place of the missing image); 560 / 556 wide, 96 / 80 high |
| Loading | 正在加载这一章 · source name · **[取消]** → back to the page the user came from | 正在加载第 8 页 · source name · no button: just turn the page |
| Failed | 这一章没有加载出来 · 书海阁 · 网络超时 · [换源] [**重试**] | 第 8 页没有加载出来 · MangaDex · 网络超时 · [换图源] [**重试**] |

- 重试 is the primary button and always last. 换源 / 换图源 comes from `ReaderAppConfig.source_label`: Legado 换源, Aidoku 换图源, WeRead and BiliComics none. The source name line is left out when there is none; a failure then shows only the reason.
- The reason is one short phrase (网络超时, 没有网络, 源里没有这一章), never an error code.
- Tap zones, swipe and the menu keep working in both states: the box itself only catches taps on its buttons. Turning the page from a failed chapter goes to the next one.

## 12. Search hit (`R16-Hit`)

Opening an in-book search result (05 §5) shows that page in immersive mode with **every occurrence of the keyword on that page inverted** (`accent_bg` / `accent_fg`, no padding, so the text does not reflow). Other pages are not marked. `search` in the top bar returns to the results list at the same place; its `back` returns to the original reading position.

## 13. Mapping to `kindle-reader-kit` (what to change)

| Current code | Change to |
|---|---|
| `ReaderPanelTab { Toc, Bookmarks, Display, ModeSettings, Extensions }` | `Display`, `ModeSettings`, `App(usize)` for panels. `Toc` / `Bookmarks` become a **drawer** with two internal tabs, not panel tabs |
| `ReaderExtensionSlot` + `SlotPlacement::{TopBar, Panel}` | Remove. Replace with `ReaderAppConfig { search, script, source_label, tabs: Vec<ReaderAppTab> }` (see `04-app-framework.md`) |
| `reader_toolbar` (Prev/Next chapter + progress row + 5-tab bar) | A single bar with 3–5 tabs. No chapter buttons and no progress row. Comic-only chapter strip as in §5 |
| `reader_header` with pills | Back · title / subtitle · optional search · bookmark |
| Frontlight / refresh panels as separate popups (`frontlight_panel`, `refresh_policy_panel`) | Rows inside the 显示 panel, and rows in settings |
| `ChineseScript` in the text panel for all apps | Show the row only when `script = true` |
| `ComicDirection::Vertical`, `ComicLayoutMode::DoubleSpread` | Design shows 版式 单页 / 条漫 / 分格 and 方向 右→左 / 左→右 (portrait only: no double-spread layout; 跨页切半 splits wide pages instead) |
| Dither options | 关闭 / Bayer8 / 蓝噪 (BlueNoise) / Floyd |
| Chapter / image loading | `waiting_indicator` in place with its failed state (§11); 1 s delay before showing it |
| In-book search | New page in `kindle-app-shell` (reuses the search page, 05 §5) + hit highlight in the text renderer (§12) |
| Bookmark deletion | Two-step: mark deleted, drop when the list is left (03 §C8) |
