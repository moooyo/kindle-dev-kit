# 08 · Delta against `ui-ux-design-spec.md` and current code

`kindle-dev-kit/docs/ui-ux-design-spec.md` was the original brief, and `kindle-eink-ui` / `kindle-app-shell` / `kindle-reader-kit` mostly follow it. The reviewed design changes the items below. **This handoff wins** in every row. Update that spec too (or replace it with a pointer to this folder).

## Tokens (`kindle-eink-ui::theme::ThemeMetrics`)

| Token | Spec / code (KS1 / KPW6) | Design (KS1 / KPW6) |
|---|---|---|
| `bottom_nav_height` | 76 / 64 | **74** / 64 |
| `tab_strip_height` | 52 / 48 | **56** / 48 (selected bar 4px, not 3px) |
| `page_bar_height` | 68 / 58 (bar) | **No bar.** Pager in the list's head row: arrows 56×56 / 48×48, number slot 72 / 64 |
| two-line row | 80 / 72 | **72 / 60** |
| Page header border | 1px | **2px `ink`** |
| Dialog width | 560 / 460 | 560 / **596**, plus a paper ring of 12 / 8 |
| Popover width | 340 / 280 | **360 / 300**, rows 60 / 52 |
| Toggle | ON/OFF pill 68×34 / 58×30 | **Square switch 64×32 / 56×28**, knob 24 / 20, no text |
| Radio indicator | square box with check, 26 / 22 | **Removed**: selected row inverted |
| Shelf cover | 240 / 148 tall | **154 × 206 / 172 × 229** |
| Detail cover | 180×248 / 132×184 | KS1 **240 × 320** (left column), KPW6 132 × 176 |
| Inverted-row text inset | — | **≥ 20 / 16** (new) |
| Icon set | 27 (`IconId`) | **26**: + `sort`, `source`; − `check`, `menu`, `plus` (no designed page uses them) |
| Toast | above bottom bar | **24 px above the bottom bar / open panel**, 40 above the screen edge where there is no bar, 1.8 s |

Palette and type sizes are unchanged.

## Components (`kindle-eink-ui::widgets`)

| Widget | Spec / code | Design |
|---|---|---|
| `page_bar`, `page_bar_with_labels` | Bottom bar with Prev / n of N / Next buttons | Borderless `‹ n / N ›` in the list's **head row** (never at the bottom); tap the number for the **jump list** (new, opens downward); swipe also pages; hidden with 1 page |
| `toggle_row` | ON/OFF pill | Square switch; whole row toggles; pressed = whole row inverted |
| `radio_row` | Box + check | Replaced by settings **segmented rows** and inverted list rows in dialogs. Do not use for new UI |
| `filter_chip` | Toggle chip with check | Two different things: **underline filter tabs** (lists, shelf) and **keyword tags** (search history / hot; no selected state) |
| `slider` | Stepped buckets (9 / 5) | Two components: **continuous slider** (round 24 / 20 thumb; 字号, 行距, 对比, comic page) and **24-cell slider** (前光, 色温, step 1) |
| `frontlight_panel` | Panel with 4 preset chips (Off / Day / Warm / Night) | **Removed as a panel.** 前光 / 色温 are rows in the reader 显示 panel and in settings. No presets |
| `refresh_policy_panel` | Quality / Balanced / Fast + cadence slider 0–20 | **Rows**: 刷新 = 画质 / 均衡 / 快速 / Kindle (4) + 立即全刷; 全刷 = 关闭 / 3 / 6 / 10 / 20 页 segmented with fixed / disabled modes |
| `reader_header` | Back, title, up to 3 / 1 pills, bookmark | Back, title + subtitle, **optional search**, bookmark. **No pills** |
| `reader_toolbar` | Row 1 prev/next chapter + progress; row 2 five tabs | **One bar, 3–5 tabs** (kit 3 + App 0–2). No chapter buttons, no progress row. Comic-only chapter strip when no panel is open |
| Reader control panel | KS1 side panel 420; tabs TOC / Bookmarks / Display / Mode / Extensions | **Full-width bottom panel on both devices**; TOC + bookmarks move to a **left drawer**; Extensions → App tabs |
| `catalog_shell` | Full-screen TOC with page bar; current = bar + bold + check | **Removed.** The chapter list is part of the detail page (KS1 14 rows × 72, KPW6 8 × 52); in the reader it is the left drawer. Current chapter = 6px bar + bold, **no check** |
| `cover_card` | Grid + list variants, progress meta line | **Grid only**; progress inside the subtitle; ≤ 1 badge |
| `touch_keyboard` | Gray function keys; Done | Framed bold function keys, **no gray fill**; context action key 搜索 / 完成 / 确定 |
| `modal_dialog` | — | Option lists inside dialogs use inverted rows (no radio boxes) |
| `waiting_indicator` | Waiting only | Waiting (dashed) **and failed** (solid) in one box, with 取消 / 换源 / 重试; shown after 1 s; no elapsed seconds |
| `popover_menu` | Trailing check icon for selection | Selected row inverted; no check |
| `bottom_nav` | 3–4 tabs (Aidoku 5) | Always 4–5, 书架 first and 设置 last; no pressed state |
| `segmented_control` | 2–4 segments | 2–5 segments; disabled-whole and fixed-single modes |

New widgets: **jump list**, **cell slider**, **square switch**, **underline filter tabs with 更多… overflow**, **selection bar** (L1), **episode cell** (L7), **bookmark row with undo** (L8), **in-book search hit** (L9), **reader drawer**, **comic chapter strip**, **font picker grid**.

## App shell (`kindle-app-shell`)

| Area | Spec / code | Design |
|---|---|---|
| `settings::SettingsRow { Toggle, Radio, Action, Info, Slider }` | Free-form sections | **Frame + rows**: `Switch`, `Value { ReadOnly \| RunNow \| Open \| Danger }`, `Slider` (cells), `Segmented { Normal \| Disabled \| Fixed }`. App groups first, kit shared groups after, 关于本机 last |
| Settings layout | One page of sections | **KS1 two panes** (300 index + group). **KPW6 two levels** (group list → group page). No paging across groups |
| Exit app | — | `power` icon in the 设置 header → confirm dialog |
| `shelf` | Grid/list toggle, filter chips | Grid only; underline filters + 更多…; ⋯ menu (排序 / 显示 / 管理). No batch management; removal is on the detail page |
| Shelf density | KS1 4 × 2 (Legado 4 × 3), KPW6 3 × 2 | **KS1 5 × 3**, KPW6 3 × 2 |
| Search results | KS1 8 / 4 rows, KPW6 5 / 2 | KS1 **2 × 6 cards** (keyboard closed) / 8 rows (open); KPW6 9 / 5 rows |
| Reader drawer / panel rows per page | 6 / 4 | Drawer **17 / 13** |
| In-book search | — | New page: KS1 12 × 88, KPW6 8 × 84; opened from the reader top bar |
| WeRead nav | 书架 · 书城 · 笔记 · 我的 | 书架 · 书城 · 笔记 · **设置** (设置 is the fixed last frame page) |

## Reader (`kindle-reader-kit`)

| Area | Spec / code | Design |
|---|---|---|
| Extension slots (`ReaderExtensionSlot`, `SlotPlacement`) | Top-bar pills + Extensions tab | **Removed.** `ReaderAppConfig { search, script, source_label, tabs ≤ 2 }`; App tabs use the 4 panel row types |
| WeRead reader extensions (想法 pill, 划线 / 统计) | Phase 1 | Not in phase 1 (no App tab). If they come back, they come back as an App tab |
| Text panel | Font segmented (4); A−/A+ steppers; chips 两端 / 挤压 / 横竖 / EMR; 简繁 always | Font row 4 + 更多字体 (picker); **sliders** for 字号 / 行距; switches 两端对齐 / 标点挤压; 排列 segmented; 手写 row (KS1); 简繁 **only if the App enables it** |
| Display panel | Dark toggle, sliders step 2, 3 presets, rotate button, full-refresh button | 前光 / 色温 cell sliders (step 1) · 刷新 4 presets + 立即全刷 · 全刷 interval · 外观 switches (深色模式, 屏幕翻转 180° KS1) |
| Comic panel | Layout Single / Spread / Strip / Panel; Direction RTL / LTR / Vertical; Dither Off / Bayer8 / BlueNoise / Floyd; Contrast −60…+60; Smart crop chip; Sharpen 0.0 / 0.8; Zoom 1:1 | 版式 单页 / 条漫 / 分格 · 方向 右→左 / 左→右 · **适配 整页 / 适宽 / 铺满 (new)** · 抖动 关闭 / Bayer8 / 蓝噪 / Floyd · 对比 slider · 画面 switches 智能裁边 / 跨页切半 / 锐化 + [放大查看] ↔ [重置 1:1]. 条漫 disables 方向 and 跨页切半. Portrait only, so no double-spread layout |
| `RefreshPreset` labels | Normal / Fast / HighQuality / KindleSwipe | 均衡 / 快速 / 画质 / Kindle (order in UI: 画质 · 均衡 · 快速 · Kindle) |
| `full_refresh_every` | 0–20 slider | One of 0 (关闭) / 3 / 6 / 10 / 20. Only adjustable in 均衡 and Kindle; 画质 = every page; 快速 = none |
| Chapter / image loading and failure | — | In-place box, 1 s delay (06 §11) |
| `DisplaySettings` defaults | brightness 10, warmth 4, every 6 | Design samples: 前光 12, 色温 4, 全刷 6 页, 均衡; comic 单页, 右→左, 适宽, 蓝噪, 对比 +20, 智能裁边 / 跨页切半 / 锐化 on (keep code defaults unless product decides) |
