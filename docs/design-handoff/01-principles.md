# 01 · Principles (non-negotiable)

These rules were set during design review and must not be broken by any page, component or app. Each rule has a quick check you can automate or eyeball.

## Hardware & E-ink

**P1 · Portrait only.** No landscape layouts. KS1 supports 0° / 180° flip (setting「屏幕翻转 180°」, KS1 only). KPW6 is fixed at 0°.

**P2 · Monochrome only.** Use the 9 semantic grays plus the binary accent (see `02-foundations.md`). No color, gradients, shadows, blur or opacity layering.
*Check:* no `box-shadow` / alpha fills in any widget; render diff shows only palette values.

**P3 · Binary invert for press and selection.** Pressed and selected states flip strictly between pure `#000` and `#FFF` (`accent_bg` / `accent_fg`). This keeps DU fast refresh sharp. **Gray fills are never a state.** Gray fills flash black on fast refresh. That means no gray "selected" rows, no gray "off" switch tracks and no gray disabled backgrounds.
*Check:* every selected or pressed element is either `accent_bg` fill with `accent_fg` content, or unchanged.

**P4 · Square corners.** Corner radius is 0 everywhere. The **only** round shapes are slider thumbs. Dividers are 1px, control and popup frames 2px.

**P5 · Zero motion.** No animation, no slide-in, no inertial scrolling, no spinners. Waiting = static dashed bar. Lists page; they never scroll.

**P6 · Paging-first lists.** Every list pages with the shared pager (`‹ n / N ›`) placed **under the last row of the list**. Tapping the page number opens the jump list. Every pager can jump.

**P7 · Touch floor.** Every interactive target is ≥ **56×56 (KS1) / 48×48 (KPW6)** logical px. Text buttons get their hit height from the row they live in.
*Check:* `layout/*.json`: every `control` box ≥ floor in both dimensions. Exceptions must be decorative (`aria-hidden`).

**P8 · Even-pixel images.** Raster image containers (covers, illustrations, comic pages, lightbox image) have even logical x / y / w / h (4px physical alignment for MTK EPDC regions).

**P9 · QR stays white.** QR codes are always black modules on pure white with a ≥ 16px quiet zone (KS1 uses 24). They are not inverted in dark mode.

**P10 · 1-bit legible first frame.** Hierarchy must read in pure black and white. Do not rely on pale gray backgrounds to separate areas.

**P11 · Clock to the minute.** The status bar shows `HH:MM`, never seconds.

**P12 · KPW6 reader chrome < 25 %.** On KPW6 the reader's status bar + top bar + bottom bar (+ comic chapter strip) stays under 212px. Text: 28 + 60 + 64 = 152. Comic with strip: 28 + 60 + 56 + 64 = 208.

## Layout & interaction (from design review)

**P13 · No "double chin" (不允许双下巴).** The screen bottom has **one** bar only. Do not stack a pager bar, action bar or progress row on top of a bottom nav or reader tab bar. Pagers live inside the list area (under the last row). Bar-like rows in the reader (comic chapter strip) give way to panels and never stack with them.
*Check:* in every screenshot, at most one full-width bar touches the bottom edge, and nothing bar-like sits directly on top of it.

**P14 · Selected = inverted, never a checkmark (选中不打勾).** Selection is shown by inverting the whole row or cell (fixed-width controls also go bold). Do not draw check icons, radio dots or check boxes for selection. Batch-select mode is the one exception: there a square box replaces the row index.

**P15 · State never changes width (状态不改宽度).** A control's size is set by its **longest** state. Numbers are tabular or in fixed-width slots. Icon slots are always reserved. Switching state (pressed, selected, on/off, text change such as 正序 → 倒序, 加入书架 → 已在书架) must not move or resize anything.

**P16 · Inset on inverted fills (色块留边).** Text inside an inverted row keeps ≥ **20 (KS1) / 16 (KPW6)** px from the fill edge. Badges have clear space on all sides.

**P17 · Hide, don't grey, bar actions.** An action in a title bar, batch bar or toolbar that has no target is **hidden** (e.g. batch bar: no 缓存 when everything selected is already cached). Settings rows, panel controls and pager arrows keep a **disabled** state instead, so the layout does not jump. Disabled = `paper` background + `line` frame + `disabled` text (the title goes gray too).

**P18 · Nav and tab strips have no pressed state.** Bottom nav and tab strips switch on tap-down. The selected style (bold + 4px black bar) is the feedback. This saves a refresh and avoids a black "pressed" block looking like "current".

**P19 · No redundant hint copy.** No explanatory or decorative helper text. A gray sub-line is only for what the title cannot say. Do not repeat the title, and do not add notes like "快速模式下暂停…".

**P20 · KS1 is its own design, not a scaled KPW6.** Both screens are ~150 px/inch, so the same px is the same physical size. KS1 has 2.14× the area. **Put more content on KS1; do not enlarge controls.** KS1 controls and fonts are only ~1.1× KPW6. Examples: 5×3 shelf vs 3×2, two-pane settings vs two-level pages, two-column search results, detail + catalog merged into one two-column page.

**P21 · Frame + slots, not per-app pages.** The kit owns the frame (shelf, settings, reader chrome, panels and their controls). Apps only fill **declared slots**: nav tabs, settings groups and reader App tabs. There is no 更多 / 更多设置 catch-all anywhere (see `04-app-framework.md`).

**P22 · Panels open from the left, settings from the bottom.** In the reader, the TOC and bookmark drawer comes from the **left** and hides the top and bottom bars. Display / text / comic / App panels open from the bottom, inside the single bottom bar.

**P23 · Status bar stays in every menu state.** Any reader menu state (bars, drawer, panel) keeps the system status bar. The drawer starts below it. Only pure immersive reading hides it.

**P24 · Dialogs only where needed.** A centered modal is used only for things that need a picture or a confirmation: tap-zone presets (diagram), clear cache, log out, exit app, unlock, change source, full synopsis. Everything else is an inline row.

**P25 · Dark mode = same structure.** `paper #111` / `ink #EEE`, press and selection flip to a white (`accent_bg`) fill with black (`accent_fg`) content. Covers, illustrations, comic pages and QR codes keep their original pixels (not inverted). Switches keep the same structure (on = `accent_bg` track with the knob right).
