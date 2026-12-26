# Kindle Suite E-ink Design Handoff (KS1 + KPW6)

This is the implementation handoff for the shared **Kindle Suite** UI: one E-ink design system, one app frame (shelf + settings) and one shared reader, used by four apps:

| App | Repo | Kind | Bottom nav (first = 书架, last = 设置) |
|---|---|---|---|
| WeRead 微信读书 | `moooyo/weread` | text | 书架 · 书城 · 笔记 · 设置 |
| Legado 阅读 | `moooyo/legado` (Kindle port) | text | 书架 · 发现 · 搜索 · 书源 · 设置 |
| BiliComics 哔哩哔哩漫画 | `moooyo/bilicomics` | comic | 书架 · 发现 · 下载 · 设置 |
| Aidoku | `moooyo/aidokuForKindle` | comic | 书架 · 浏览 · 历史 · 下载 · 设置 |

Shared code lives in `moooyo/kindle-dev-kit`, mainly `kindle-eink-ui` (tokens + widgets), `kindle-app-shell` (shelf, settings, chrome, lists, detail, search, QR, sleep), `kindle-reader-kit` (reader chrome and panels), `kindle-comic-kit` and `kindle-ime` (keyboard).

The design source is the Claude Design canvas **“Kindle Suite E-ink 设计系统”**. It was exported here on 2026-12-25 from the latest published version. If you already started from an earlier package, read [`10-changelog.md`](10-changelog.md) first: Part A if you have the first 2026-12-25 package, Parts A and B if you have the 2026-12-17 one.

## Source of truth

1. **This handoff** (these documents, `screens/`, `layout/`, `prototype/`) is the source of truth for UI and interaction.
2. Where it conflicts with `kindle-dev-kit/docs/ui-ux-design-spec.md` (the original brief) or with current widget code, **this handoff wins**. Every known conflict is listed in [`08-spec-delta.md`](08-spec-delta.md).
3. Inside this handoff, if text and a screenshot disagree, the **prototype source** (`prototype/*.dc.html`) is the tie-breaker. It is the exact markup and state logic the screenshots were rendered from.
4. The rules in [`01-principles.md`](01-principles.md) are hard. You may change everything else, but not those rules. If a feature seems to need breaking one, stop and ask.

## How to read this

| File | What it covers |
|---|---|
| [`01-principles.md`](01-principles.md) | The non-negotiable E-ink and interaction rules, with ways to check each one |
| [`02-foundations.md`](02-foundations.md) + [`tokens.json`](tokens.json) | Devices, palette (light/dark), type scale, layout metrics, icon set |
| [`03-components.md`](03-components.md) | Every shared control: anatomy, KS1/KPW6 sizes, states, behaviour, which widget it maps to |
| [`04-app-framework.md`](04-app-framework.md) | The shared frame (shelf + settings + nav), the App config schemas (nav, settings groups, reader tabs), and the 4 app configs |
| [`05-pages.md`](05-pages.md) | Shelf, settings (KS1 two-pane / KPW6 two-level), search + keyboard, book/comic detail (the chapter list lives here), in-book search, sleep, scan-QR, overlays |
| [`06-reader.md`](06-reader.md) | The shared reader (text + comic): chrome, bottom tabs, panels, App tabs, TOC/bookmark drawer, loading and failure, search hits, lightbox, tap zones, stylus |
| [`07-states.md`](07-states.md) | Catalogue of every artboard and state, with props and screenshot links |
| [`08-spec-delta.md`](08-spec-delta.md) | What changed against `ui-ux-design-spec.md` and current code (tokens, widgets, behaviour) |
| [`09-implementation-plan.md`](09-implementation-plan.md) | Suggested order of work per crate/app, acceptance checklist, verification |
| [`10-changelog.md`](10-changelog.md) | What changed since the earlier packages |

## Folders

| Folder | Contents |
|---|---|
| `screens/` | One PNG per artboard. Device boards are **1:1 physical pixels, 8-bit grayscale** (KS1 1860×2480, KPW6 1272×1696), so they can go on a device for visual sign-off. Documentation boards (foundations / components) are RGB at 1× |
| `layout/` | One JSON per device-sized artboard: every visible control (tag, role, accessible name, box, background, border, state) and every text run (text, box, font size, weight, color), in **logical px**. Use these for exact geometry instead of measuring PNGs |
| `icons/` | The 26 icons as standalone SVGs (24×24 grid, stroke 1.9, square caps, miter joins) + `icons.json` (path data) |
| `prototype/` | The design source: every artboard's `.dc.html`, `canvas.json` (board index, titles, notes), and `FORMAT.md` (how to read the files) |

Board naming: `KS1-*` / `KPW6-*` are interactive pages. `S-<dev>-<code>-*` are state boards: each imports one page with fixed props (see `07-states.md`). `C*` / `F*` / `Main` are documentation boards.

## Conventions used in these docs

- Sizes are **logical px** (`@2x`: 1 logical px = 2 physical px) and are written `KS1 / KPW6`, e.g. `56 / 48`.
- Colors use the semantic token names from `02-foundations.md` (`paper`, `ink`, `accent_bg` …), never raw hex, except in the token tables.
- UI copy is in Chinese, exactly as it must ship. Quoted strings like「书架」are literal UI text.
- "Hidden" means not rendered and takes no space. "Disabled" means rendered in the disabled style, same size and place. The two are not interchangeable (see principle P11).
- `App` means one of the four host apps; `kit` means the shared `kindle-dev-kit` code.

## Repository archive note

To keep the shared `kindle-dev-kit` submodule lightweight across all four app repos, this directory commits the specifications (`*.md`), [`tokens.json`](tokens.json), [`i18n-zh-CN.json`](i18n-zh-CN.json) (canonical App-injected `suite.*` string catalog), `icons/`, and `layout/*.json` (~1.6 MB total). The `screens/` PNGs and `prototype/` HTML sources are kept outside git in the design handoff release archive.

## Where to put it and how to start

Suggested location: `kindle-dev-kit/docs/design-handoff/` (the four app repos get it through their `third_party/kindle-dev-kit` submodule). Point `docs/ui-ux-design-spec.md` at this folder, or retire it.

Suggested first task for an implementing agent:

> Read `README.md`, `01-principles.md` and `08-spec-delta.md`, then implement Step 1 of `09-implementation-plan.md` in `kindle-eink-ui`. For every widget you change, render it in all states on both profiles and compare against the matching board in `screens/` and `layout/`. Do not break any rule in `01-principles.md`; if a requirement seems to need it, stop and ask.
