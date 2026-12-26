# 04 · App framework and App configuration

## The idea

Every app is the **same frame** with different **slot contents** (P21):

| Frame part (kit owns it) | Slots the App fills |
|---|---|
| Bottom nav (`B3`) | 2–3 App tabs between 书架 (always first) and 设置 (always last), so 4 or 5 items in total |
| Shelf page (书架) | Shelf kind (text/comic), filter labels, ⋯-menu management actions, card subtitle source |
| Detail page | ⋯-menu items, batch caching on / off, meta rows, filter tabs, row status |
| Settings page (设置) | App settings groups (placed **before** the shared groups), the logout dialog body, and opt-outs of shared rows |
| Reader (`06-reader.md`) | 0–2 reader App tabs, plus flags: 书内搜索 support, 简繁 support |
| App pages (书城, 笔记, 发现, 下载…) | Built by the App from kit components. These are phase 2 and not designed here |

There is no 更多 / 更多设置 / extensions catch-all anywhere. An App feature either lives on an App tab page, in an App settings group, or in an App reader tab.

## Suggested config types

The shapes below are a suggestion: names are free, the semantics are fixed. They replace today's `ReaderExtensionSlot` / `SlotPlacement` / `ReaderPanelTab::Extensions` and the loose `SettingsSection` usage.

```rust
pub enum AppKind { Text, Comic }

pub struct AppFrameConfig {
    pub kind: AppKind,
    pub nav_tabs: Vec<NavTab>,            // App tabs only (2..=3); kit adds 书架 first and 设置 last → 4 or 5 items
    pub shelf: ShelfConfig,
    pub detail: DetailConfig,
    pub settings: SettingsConfig,
    pub reader: ReaderAppConfig,
}

pub struct NavTab { pub label: &'static str, pub icon: IconId, pub route: RouteId }

pub struct ShelfConfig {
    pub filters: Vec<&'static str>,      // first is always 全部; 0..N, single line + 更多… overflow
    pub manage_actions: Vec<MenuAction>,  // ⋯ menu 「管理」 section
}

pub struct DetailConfig {
    pub batch: bool,                      // 缓存 / 下载 button + batch mode (05 §4)
    pub menu_actions: Vec<MenuAction>,    // ⋯ menu: 刷新目录, 换源, 清除缓存 …
}   // meta rows (2–4), filter tabs (0–4) and row status come with the book data

pub struct SettingsConfig {
    pub app_groups: Vec<SettingsGroup>,   // shown before the shared groups, in this order
    pub use_tap_zones: bool,              // false → hide 点击翻页热区 in 阅读与交互 (Legado)
    pub logout_body: Option<&'static str>,
    pub version: String,                  // 关于本机 › 版本
}

pub struct SettingsGroup { pub title: &'static str, pub summary: Option<String>, pub rows: Vec<SettingRow> }
// summary None → kit derives it: first 3 row titles joined with " · "

pub enum SettingRow {
    Switch    { title, sub: Option, on: bool, disabled: bool, on_toggle: Action },
    Value     { title, sub: Option, value: String, kind: ValueKind },   // see 03 §F
    Slider    { title, level: u8 /*0..=24*/, on_change: fn(u8) -> Action },
    Segmented { title, options: Vec<&str>, subs: Option<Vec<&str>>, selected: Option<usize>, mode: SegMode, on_select: fn(usize) -> Action },
}
pub enum ValueKind { ReadOnly, RunNow(Action), Open(Action), Danger(ConfirmDialog) }
pub enum SegMode { Normal, Disabled, Fixed /* one disabled segment */ }

pub struct ReaderAppConfig {
    pub search: bool,                     // 书内搜索 icon in the reader top bar + the in-book search page (05 §5)
    pub script: bool,                     // 简繁 row in the 文字 panel (text apps only)
    pub source_label: Option<&'static str>, // Some("换源") / Some("换图源") → second button on the failed box (06 §11)
    pub tabs: Vec<ReaderAppTab>,          // 0..=2, appended after the kit tabs
}
pub struct ReaderAppTab { pub label: &'static str, pub icon: IconId, pub rows: Vec<PanelRow> }
pub enum PanelRow {
    Value    { label, value: String, button: Option<(&str, Action)> },  // 书源 · 书海阁 · [换源]
    Switch   { label, text: &str, on: bool, on_toggle: Action },        // 净化 · 净化正文（12 条规则）[■]
    Actions  { label, buttons: Vec<(&str, Action)> /*1..=3*/ },         // 缓存 · [后续 10 章][后续 50 章][全本]
    Segmented{ label, options: Vec<&str>, selected: usize, on_select: fn(usize) -> Action },
}
```

Validation the kit should enforce (debug assert + test):
- nav: 4 or 5 items in total; 书架 first, 设置 last.
- reader tabs: kit tabs (3) + App tabs (≤ 2) = 3–5.
- panel `Actions`: 1–3 buttons. `Segmented`: 2–5 options. Settings `Segmented`: 2–5 options, or exactly 1 when `Fixed`.
- settings: shared group order is fixed and 关于本机 is always last; an App cannot insert after it.

## Shared settings groups (kit)

Always appended after the App groups, in this order. Values are shared with the reader (one store).

| Group | Rows (in order) | Conditions |
|---|---|---|
| **显示与刷新** | 深色模式 (switch) · 前光 (cell slider) · 色温 (cell slider) · 刷新策略 (seg 画质/均衡/快速/Kindle, sub-line per mode) · 全刷间隔 (seg 关闭/3 页/6 页/10 页/20 页) · 页面切换全刷 (switch, sub「进出书架或切换大页面时全刷一次」) · 屏幕翻转 180° (switch) | No frontlight → hide 前光 + 色温. No warm LEDs → hide 色温. 全刷间隔 sub-line: 画质「画质模式固定每页全刷」(fixed) · 快速「快速模式不做全刷」(disabled) · otherwise「每翻若干页全刷一次，清残影」. 屏幕翻转 KS1 only |
| **阅读与交互** | 点击翻页热区 (value + ›, opens the 5-preset dialog) · text: 字体目录 (value 「共享 5 · 自定义 2」 + ›) · comic: 默认智能裁边 (switch, sub「新打开的漫画默认裁掉白边」) · 默认跨页切半 (switch, sub「宽图按阅读方向一分为二」) | `use_tap_zones = false` hides 热区 (Legado) |
| **电源与休眠** | 休眠封面 (switch, sub「锁屏时显示当前书籍封面」 / comic「锁屏时显示当前漫画封面」) · 保持屏幕常亮 (switch, sub「阅读期间延迟自动休眠」) | |
| **本地文件与存储** | 导入本地书籍 / 导入本地漫画 (run now, sub「扫描 documents 目录」, value e.g. EPUB / TXT · 5 个 / CBZ / ZIP · 3 个) · 清除缓存 (danger → dialog「清除缓存？」, body text「将删除已缓存的章节（1.2 GB），之后阅读需要联网重新缓存。」 / comic「将删除已缓存的漫画图片（…），已下载的话不受影响。」, 取消 · **清除**; value「已用 1.2 GB」; after clearing → read-only「无缓存」) | |
| **关于本机** | 设备 (read-only, e.g. Kindle Scribe · 300 ppi) · 共享字体 (read-only, /fonts · 5 款) · 版本 (read-only, App version) | Always the last group |

Summaries in the group index (KS1 left pane / KPW6 level 1) are the first three row titles joined by「 · 」 unless the group sets its own (e.g. 账号 →「林照 · 已登录」, comic 阅读与交互 →「翻页热区 · 智能裁边 · 跨页切半」, 本地文件与存储 →「导入 · 清除缓存」, 关于本机 →「设备 · 字体 · 版本」). Rows that are pure modifiers (色温, 全刷间隔) are left out of the derived summary.

The 退出应用 action is **not** a group or row. It is the `power` icon at the right of the 设置 header (KS1 header; KPW6 level-1 header). It opens a confirmation dialog「退出应用？」/「将返回 Kindle 原生书架，阅读进度已自动保存。」/ 取消 · **退出**.

## The four App configurations

### WeRead (`weread`) · text · nav 4
- **Nav:** 书架 (`book`) · 书城 (`grid`) · 笔记 (`list`) · 设置 (`settings`).
- **Shelf filters:** 全部 · 在读 · 未读 · 已读完 · 本地 · (user shelves…).
- **Settings, App groups:** 账号 (summary「林照 · 已登录」):
  - 林照 · sub「微信读书账号 · 会员至 2027-03」· value「书币 36」(read-only)
  - 立即同步 · sub「书架、阅读进度与笔记」· value「上次 14:20」(run now → toast「已同步」)
  - 退出登录 › (danger → dialog「退出登录？」, body「本机书架和阅读进度会保留，笔记在重新登录后同步。」, 取消 · **退出登录**; after confirming → toast「已退出登录，回到扫码登录页」 and route to the login page)
- **Reader:** `search = true`, `script = false`, no `source_label`, **no App tabs** (bottom bar = 目录 · 显示 · 文字).
- The app is login-only. There is no logged-out state to design (the login screen is phase 2; QR card in `05-pages.md`).

### Legado (`legado`) · text · nav 5
- **Nav:** 书架 · 发现 (`grid`) · 搜索 (`search`) · 书源 (`list`) · 设置.
- **Settings, App groups** (no account group):
  - 书源: 书源管理 · value「18 个 · 启用 15」› ; 净化规则 · value「12 条」›
  - 备份与同步 (summary「WebDAV · 备份 · 恢复」): WebDAV · value「已连接」› ; 立即备份 · sub「书架、书源与阅读进度」· value「上次 12-14」(run now → toast「已备份」) ; 从备份恢复 ›
  - `use_tap_zones = false` (no 点击翻页热区 row).
- **Shelf filters:** 全部 + the user's own groups.
- **Reader:** `search = true`, `script = true`, `source_label = 换源`, one App tab **「书源」** (icon `source`):
  - 书源 · value「书海阁 · 共 18 个可用」· button **[换源]** → opens the source list
  - 净化 · switch「净化正文（12 条规则）」
  - 缓存 · buttons **[后续 10 章] [后续 50 章] [全本]** → toast「已缓存后续 10 章」/「已开始缓存全本」

### BiliComics (`bilicomics`) · comic · nav 4
- **Nav:** 书架 · 发现 (`grid`) · 下载 (`download`) · 设置.
- **Shelf filters:** 全部 · 追更中 · 未读 · 已下载 · 本地 · (tags…).
- **Settings, App groups:**
  - 账号 (summary「林照 · 已登录」): 林照 · sub「哔哩哔哩账号 · 2 张阅读券」· value「120 金币」; 退出登录 › (body「本机已下载的漫画和阅读进度会保留。」)
  - 下载: 下载画质 · segmented 原图 / 高清 / 标清, sub per option「约 1.2 MB / 页」/「约 600 KB / 页」/「约 300 KB / 页」; 下载位置 · value「documents/BiliComics」(read-only)
- **Reader:** `search = false`, one App tab **「下载」** (icon `download`):
  - 下载 · buttons **[本话] [后续 10 话] [后续 50 话]** → toast「已加入下载：第 N 话」/「已加入下载：后续 10 话」
  - 画质 · segmented 原图 / 高清 / 标清 (**the same value** as settings 下载画质)

### Aidoku (`aidoku`) · comic · nav 5
- **Nav:** 书架 · 浏览 (`grid`) · 历史 (`list`) · 下载 (`download`) · 设置.
- **Settings, App groups:** 图源: 图源管理 · value「已安装 3 个」› ; 图源列表 · sub「第三方图源仓库地址」· value「1 个」›
- **Shelf filters:** 全部 + the user's categories.
- **Reader:** `search = false`, `source_label = 换图源`, **two** App tabs (bottom bar = 5 items, the maximum):
  - **「下载」** (`download`): 下载 · [本话] [后续 10 话] [后续 50 话]
  - **「图源」** (`source`): 图源 · value「MangaDex · 中文」· [换源] ; 本话 · value「第 23 话 · 12 张图」· [重新加载]

## Shelf ⋯ menu (popover, 360 / 300)

Three labelled sections, separated by a 1px `ink` rule:
1. **排序方式**: single-select (inverted row when selected, no check): 最近阅读 · 按书名 · 按阅读进度 · 最近更新.
2. **显示**: switch rows 阅读进度 · 角标.
3. **管理** (App-provided, icon + label + optional meta): text apps 导入本地书籍 (EPUB / TXT) · 刷新书架; comic apps 导入本地漫画 (CBZ / ZIP) · 检查更新 (2 小时前).

There is no batch management on the shelf. A book is removed from the shelf on its detail page (已在书架 / 已追漫).

The anchor (`more` icon button) shows inverted while the menu is open. Tap outside closes it.
