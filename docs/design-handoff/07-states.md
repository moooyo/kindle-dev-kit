# 07 · States catalogue

Every artboard on the canvas, by canvas page and row. **Screen** = `screens/<board>.png` (device boards: 1:1 physical, grayscale). **Layout** = `layout/<board>.json` (exact boxes in logical px).
State boards (`S-…`) render one page with fixed props; the props column shows them (see `prototype/FORMAT.md`).

## 01 基础


### 设计基础 · 总览 / 颜色 / 字体与度量 / 图标

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `Main` | 总览 |  | `screens/Main.png` | — |
| `F1-Colors` | 颜色 |  | `screens/F1-Colors.png` | — |
| `F2-Type-Metrics` | 字体与度量 |  | `screens/F2-Type-Metrics.png` | — |
| `F3-Icons` | 图标 |  | `screens/F3-Icons.png` | — |

## 02 组件


### 基础控件 Primitives · KS1 / KPW6 / KS1 深色

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `C1-Primitives-KS1` | 基础控件 · KS1 |  | `screens/C1-Primitives-KS1.png` | — |
| `C1-Primitives-KS1-Dark` | 基础控件 · KS1 · 深色 |  | `screens/C1-Primitives-KS1-Dark.png` | — |
| `C1-Primitives-KPW6` | 基础控件 · KPW6 |  | `screens/C1-Primitives-KPW6.png` | — |

### 导航与外壳 Navigation & Shell

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `C2-Navigation-KS1` | 导航与外壳 · KS1 |  | `screens/C2-Navigation-KS1.png` | — |
| `C2-Navigation-KPW6` | 导航与外壳 · KPW6 |  | `screens/C2-Navigation-KPW6.png` | — |

### 列表组件 List Kit · 详情页 / 阅读器抽屉共用

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `C5-ListKit-KS1` | 列表组件 · KS1 |  | `screens/C5-ListKit-KS1.png` | — |
| `C5-ListKit-KPW6` | 列表组件 · KPW6 |  | `screens/C5-ListKit-KPW6.png` | — |

### 显示与输入 Display & Input · 前光 / 刷新 / 触摸键盘（样张直接引用页面）

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `C4-Overlays-KS1` | 显示与输入 · KS1 |  | `screens/C4-Overlays-KS1.png` | — |
| `C4-Overlays-KPW6` | 显示与输入 · KPW6 |  | `screens/C4-Overlays-KPW6.png` | — |

### 系统浮层 Overlays · Modal / Popover / Toast / 等待条 / 空状态

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `KS1-P5-Overlays` | 系统浮层 · KS1 |  | `screens/KS1-P5-Overlays.png` | — |
| `KPW6-P5-Overlays` | 系统浮层 · KPW6 |  | `screens/KPW6-P5-Overlays.png` | — |

### 设置控件 Settings Kit · 框架 / 分组结构 / 开关行 / 取值行 / 滑条行 / 分段行

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `C6-SettingsKit-KS1` | 设置控件 · KS1 |  | `screens/C6-SettingsKit-KS1.png` | — |
| `C6-SettingsKit-KPW6` | 设置控件 · KPW6 |  | `screens/C6-SettingsKit-KPW6.png` | — |

## 03 交互组件


### KS1 · 可交互组件（点画板的 Play 试用）

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `KS1-I1-Search` | KS1 · 搜索栏 + 中文键盘 |  | `screens/KS1-I1-Search.png` | [json](layout/KS1-I1-Search.json) |
| `KS1-I3-BookDetail` | KS1 · 书籍详情 |  | `screens/KS1-I3-BookDetail.png` | [json](layout/KS1-I3-BookDetail.json) |
| `KS1-I4-ComicDetail` | KS1 · 漫画详情 |  | `screens/KS1-I4-ComicDetail.png` | [json](layout/KS1-I4-ComicDetail.json) |
| `KS1-I6-ReaderText` | KS1 · 阅读页 + 控制面板（文字） |  | `screens/KS1-I6-ReaderText.png` | [json](layout/KS1-I6-ReaderText.json) |
| `KS1-I7-ReaderComic` | KS1 · 阅读页 + 控制面板（漫画） |  | `screens/KS1-I7-ReaderComic.png` | [json](layout/KS1-I7-ReaderComic.json) |
| `KS1-I8-BookSearch` | KS1 · 书内搜索 |  | `screens/KS1-I8-BookSearch.png` | [json](layout/KS1-I8-BookSearch.json) |

### KPW6 · 可交互组件

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `KPW6-I1-Search` | KPW6 · 搜索栏 + 中文键盘 |  | `screens/KPW6-I1-Search.png` | [json](layout/KPW6-I1-Search.json) |
| `KPW6-I3-BookDetail` | KPW6 · 书籍详情 |  | `screens/KPW6-I3-BookDetail.png` | [json](layout/KPW6-I3-BookDetail.json) |
| `KPW6-I4-ComicDetail` | KPW6 · 漫画详情 |  | `screens/KPW6-I4-ComicDetail.png` | [json](layout/KPW6-I4-ComicDetail.json) |
| `KPW6-I6-ReaderText` | KPW6 · 阅读页 + 控制面板（文字） |  | `screens/KPW6-I6-ReaderText.png` | [json](layout/KPW6-I6-ReaderText.json) |
| `KPW6-I7-ReaderComic` | KPW6 · 阅读页 + 控制面板（漫画） |  | `screens/KPW6-I7-ReaderComic.png` | [json](layout/KPW6-I7-ReaderComic.json) |
| `KPW6-I8-BookSearch` | KPW6 · 书内搜索 |  | `screens/KPW6-I8-BookSearch.png` | [json](layout/KPW6-I8-BookSearch.json) |

## 04 状态补齐


### KS1 · 搜索补齐态

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `S-KS1-A1-SearchTyped` | KS1 · 搜索 · 输入中（含清空 ×） | `KS1-I1-Search` `preset=typed` | `screens/S-KS1-A1-SearchTyped.png` | [json](layout/S-KS1-A1-SearchTyped.json) |
| `S-KS1-D5-Keyboard` | KS1 · 深色 · 软键盘 | `KS1-I1-Search` `dark=true`, `preset=pinyin` | `screens/S-KS1-D5-Keyboard.png` | [json](layout/S-KS1-D5-Keyboard.json) |
| `S-KS1-A2-Pinyin` | KS1 · 搜索 · 拼音原文 + 候选 | `KS1-I1-Search` `preset=pinyin` | `screens/S-KS1-A2-Pinyin.png` | [json](layout/S-KS1-A2-Pinyin.json) |
| `S-KS1-A3-PinyinPage2` | KS1 · 搜索 · 候选翻页 | `KS1-I1-Search` `preset=pinyin2` | `screens/S-KS1-A3-PinyinPage2.png` | [json](layout/S-KS1-A3-PinyinPage2.json) |
| `S-KS1-A4-Num` | KS1 · 搜索 · 123 数字符号键盘 | `KS1-I1-Search` `preset=num` | `screens/S-KS1-A4-Num.png` | [json](layout/S-KS1-A4-Num.json) |
| `S-KS1-A5-Searching` | KS1 · 搜索 · 静态等待条 | `KS1-I1-Search` `preset=searching` | `screens/S-KS1-A5-Searching.png` | [json](layout/S-KS1-A5-Searching.json) |
| `S-KS1-A6-ResultsKb` | KS1 · 搜索 · 结果（键盘弹起） | `KS1-I1-Search` `preset=resultsKb` | `screens/S-KS1-A6-ResultsKb.png` | [json](layout/S-KS1-A6-ResultsKb.json) |
| `S-KS1-A7-Results` | KS1 · 搜索 · 结果（键盘收起） | `KS1-I1-Search` `preset=results` | `screens/S-KS1-A7-Results.png` | [json](layout/S-KS1-A7-Results.json) |
| `S-KS1-A8-BookResults` | KS1 · 书内搜索 · 结果 | `KS1-I8-BookSearch` `preset=results` | `screens/S-KS1-A8-BookResults.png` | [json](layout/S-KS1-A8-BookResults.json) |

### KS1 · 详情 / 目录补齐态

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `S-KS1-B1-DetailDesc` | KS1 · 详情 · 简介展开弹窗 | `KS1-I3-BookDetail` `preset=desc` | `screens/S-KS1-B1-DetailDesc.png` | [json](layout/S-KS1-B1-DetailDesc.json) |
| `S-KS1-B2-DetailSlots` | KS1 · 详情 · 槽位最少态 + 锁/已购/免费 | `KS1-I3-BookDetail` `preset=slots`, `batch=false`, `meta-rows=2`, `filters=0` | `screens/S-KS1-B2-DetailSlots.png` | [json](layout/S-KS1-B2-DetailSlots.json) |
| `S-KS1-B3-CatalogSelect` | KS1 · 详情 · 批量缓存 / 删除（全选 · 本页全选） | `KS1-I3-BookDetail` `preset=select` | `screens/S-KS1-B3-CatalogSelect.png` | [json](layout/S-KS1-B3-CatalogSelect.json) |
| `S-KS1-B4-CatalogBm` | KS1 · 详情 · 书签（第 2 行刚删除，可恢复） | `KS1-I3-BookDetail` `preset=bmDel` | `screens/S-KS1-B4-CatalogBm.png` | [json](layout/S-KS1-B4-CatalogBm.json) |
| `S-KS1-B5-DetailMenu` | KS1 · 详情 · 锚点菜单 | `KS1-I3-BookDetail` `preset=menu` | `screens/S-KS1-B5-DetailMenu.png` | [json](layout/S-KS1-B5-DetailMenu.json) |
| `S-KS1-B6-CatalogJump` | KS1 · 详情 · 点页码 → 跳页下拉 | `KS1-I3-BookDetail` `preset=jump` | `screens/S-KS1-B6-CatalogJump.png` | [json](layout/S-KS1-B6-CatalogJump.json) |

### KS1 · 文字阅读：顶底栏与面板

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `S-KS1-R1-Menu` | KS1 · 文字 · 菜单（Legado：目录 · 显示 · 文字 · 书源） | `KS1-I6-ReaderText` `preset=menu` | `screens/S-KS1-R1-Menu.png` | [json](layout/S-KS1-R1-Menu.json) |
| `S-KS1-R3-Toc` | KS1 · 文字 · 目录抽屉 | `KS1-I6-ReaderText` `preset=toc` | `screens/S-KS1-R3-Toc.png` | [json](layout/S-KS1-R3-Toc.json) |
| `S-KS1-R4-Bm` | KS1 · 文字 · 书签二级 Tab | `KS1-I6-ReaderText` `preset=bm` | `screens/S-KS1-R4-Bm.png` | [json](layout/S-KS1-R4-Bm.json) |
| `S-KS1-R5-BmEmpty` | KS1 · 文字 · 书签空状态 | `KS1-I6-ReaderText` `preset=bmEmpty` | `screens/S-KS1-R5-BmEmpty.png` | [json](layout/S-KS1-R5-BmEmpty.json) |
| `S-KS1-R6-Display` | KS1 · 文字 · 显示（均衡） | `KS1-I6-ReaderText` `preset=display` | `screens/S-KS1-R6-Display.png` | [json](layout/S-KS1-R6-Display.json) |
| `S-KS1-R7-DisplayHQ` | KS1 · 文字 · 显示（画质：每页全刷） | `KS1-I6-ReaderText` `preset=display`, `refresh=0` | `screens/S-KS1-R7-DisplayHQ.png` | [json](layout/S-KS1-R7-DisplayHQ.json) |
| `S-KS1-R8-Text` | KS1 · 文字 · 文字面板（字体、简繁各一行） | `KS1-I6-ReaderText` `preset=mode` | `screens/S-KS1-R8-Text.png` | [json](layout/S-KS1-R8-Text.json) |
| `S-KS1-D2-TextPanel` | KS1 · 深色 · 文字阅读 + 面板 | `KS1-I6-ReaderText` `dark=true`, `preset=mode` | `screens/S-KS1-D2-TextPanel.png` | [json](layout/S-KS1-D2-TextPanel.json) |
| `S-KS1-R12-Fonts` | KS1 · 文字 · 更多字体 | `KS1-I6-ReaderText` `preset=fonts` | `screens/S-KS1-R12-Fonts.png` | [json](layout/S-KS1-R12-Fonts.json) |
| `S-KS1-R9-TextPen` | KS1 · 文字 · 文字面板（笔迹批注开） | `KS1-I6-ReaderText` `preset=pen` | `screens/S-KS1-R9-TextPen.png` | [json](layout/S-KS1-R9-TextPen.json) |
| `S-KS1-R10-Legado` | KS1 · 文字 · Legado「书源」Tab（取值 / 开关 / 操作行） | `KS1-I6-ReaderText` `preset=ext`, `app=legado` | `screens/S-KS1-R10-Legado.png` | [json](layout/S-KS1-R10-Legado.json) |
| `S-KS1-R13-WeRead` | KS1 · 文字 · WeRead 菜单（只有套件 3 个 Tab） | `KS1-I6-ReaderText` `preset=menu`, `app=weread` | `screens/S-KS1-R13-WeRead.png` | [json](layout/S-KS1-R13-WeRead.json) |
| `S-KS1-R14-Loading` | KS1 · 文字 · 章节加载中 | `KS1-I6-ReaderText` `preset=loading` | `screens/S-KS1-R14-Loading.png` | [json](layout/S-KS1-R14-Loading.json) |
| `S-KS1-R15-LoadFail` | KS1 · 文字 · 章节加载失败 | `KS1-I6-ReaderText` `preset=loadFail` | `screens/S-KS1-R15-LoadFail.png` | [json](layout/S-KS1-R15-LoadFail.json) |
| `S-KS1-R16-Hit` | KS1 · 文字 · 从搜索结果打开（关键词反色） | `KS1-I6-ReaderText` `preset=hit` | `screens/S-KS1-R16-Hit.png` | [json](layout/S-KS1-R16-Hit.json) |

### KS1 · 漫画阅读：顶底栏与面板

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `S-KS1-C1-Menu` | KS1 · 漫画 · 菜单（未选面板：上一话 · 本话页进度 · 下一话） | `KS1-I7-ReaderComic` `preset=menu` | `screens/S-KS1-C1-Menu.png` | [json](layout/S-KS1-C1-Menu.json) |
| `S-KS1-C2-DisplayFast` | KS1 · 漫画 · 显示（快速：全刷禁用） | `KS1-I7-ReaderComic` `preset=display`, `refresh=2` | `screens/S-KS1-C2-DisplayFast.png` | [json](layout/S-KS1-C2-DisplayFast.json) |
| `S-KS1-C3-Comic` | KS1 · 漫画 · 漫画面板（放大查看） | `KS1-I7-ReaderComic` `preset=mode` | `screens/S-KS1-C3-Comic.png` | [json](layout/S-KS1-C3-Comic.json) |
| `S-KS1-D3-ComicPanel` | KS1 · 深色 · 漫画阅读 + 面板 | `KS1-I7-ReaderComic` `dark=true`, `preset=mode` | `screens/S-KS1-D3-ComicPanel.png` | [json](layout/S-KS1-D3-ComicPanel.json) |
| `S-KS1-C4-ComicZoomed` | KS1 · 漫画 · 漫画面板（已缩放：重置 1:1） | `KS1-I7-ReaderComic` `preset=zoomed` | `screens/S-KS1-C4-ComicZoomed.png` | [json](layout/S-KS1-C4-ComicZoomed.json) |
| `S-KS1-C5-BiliComics` | KS1 · 漫画 · BiliComics「下载」Tab（操作行 + 分段行） | `KS1-I7-ReaderComic` `preset=ext`, `app=bilicomics` | `screens/S-KS1-C5-BiliComics.png` | [json](layout/S-KS1-C5-BiliComics.json) |
| `S-KS1-C6-ComicStrip` | KS1 · 漫画 · 选中条漫（方向 / 跨页切半禁用） | `KS1-I7-ReaderComic` `preset=strip` | `screens/S-KS1-C6-ComicStrip.png` | [json](layout/S-KS1-C6-ComicStrip.json) |
| `S-KS1-C7-FitPage` | KS1 · 漫画 · 适配：整页 | `KS1-I7-ReaderComic` `preset=fitPage` | `screens/S-KS1-C7-FitPage.png` | [json](layout/S-KS1-C7-FitPage.json) |
| `S-KS1-C8-Aidoku` | KS1 · 漫画 · Aidoku「图源」Tab（App Tab 最多 2 个：底栏 5 项） | `KS1-I7-ReaderComic` `preset=ext2`, `app=aidoku` | `screens/S-KS1-C8-Aidoku.png` | [json](layout/S-KS1-C8-Aidoku.json) |
| `S-KS1-C9-ImgLoading` | KS1 · 漫画 · 图片加载中 | `KS1-I7-ReaderComic` `preset=loading` | `screens/S-KS1-C9-ImgLoading.png` | [json](layout/S-KS1-C9-ImgLoading.json) |
| `S-KS1-C10-ImgFail` | KS1 · 漫画 · 图片加载失败 | `KS1-I7-ReaderComic` `preset=loadFail`, `app=aidoku` | `screens/S-KS1-C10-ImgFail.png` | [json](layout/S-KS1-C10-ImgFail.json) |

### KPW6 · 搜索补齐态

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `S-KPW6-A1-SearchTyped` | KPW6 · 搜索 · 输入中（含清空 ×） | `KPW6-I1-Search` `preset=typed` | `screens/S-KPW6-A1-SearchTyped.png` | [json](layout/S-KPW6-A1-SearchTyped.json) |
| `S-KPW6-A2-Pinyin` | KPW6 · 搜索 · 拼音原文 + 候选 | `KPW6-I1-Search` `preset=pinyin` | `screens/S-KPW6-A2-Pinyin.png` | [json](layout/S-KPW6-A2-Pinyin.json) |
| `S-KPW6-A3-PinyinPage2` | KPW6 · 搜索 · 候选翻页 | `KPW6-I1-Search` `preset=pinyin2` | `screens/S-KPW6-A3-PinyinPage2.png` | [json](layout/S-KPW6-A3-PinyinPage2.json) |
| `S-KPW6-A4-Num` | KPW6 · 搜索 · 123 数字符号键盘 | `KPW6-I1-Search` `preset=num` | `screens/S-KPW6-A4-Num.png` | [json](layout/S-KPW6-A4-Num.json) |
| `S-KPW6-A5-Searching` | KPW6 · 搜索 · 静态等待条 | `KPW6-I1-Search` `preset=searching` | `screens/S-KPW6-A5-Searching.png` | [json](layout/S-KPW6-A5-Searching.json) |
| `S-KPW6-A6-ResultsKb` | KPW6 · 搜索 · 结果（键盘弹起） | `KPW6-I1-Search` `preset=resultsKb` | `screens/S-KPW6-A6-ResultsKb.png` | [json](layout/S-KPW6-A6-ResultsKb.json) |
| `S-KPW6-A7-Results` | KPW6 · 搜索 · 结果（键盘收起） | `KPW6-I1-Search` `preset=results` | `screens/S-KPW6-A7-Results.png` | [json](layout/S-KPW6-A7-Results.json) |
| `S-KPW6-A8-BookResults` | KPW6 · 书内搜索 · 结果 | `KPW6-I8-BookSearch` `preset=results` | `screens/S-KPW6-A8-BookResults.png` | [json](layout/S-KPW6-A8-BookResults.json) |

### KPW6 · 详情 / 目录补齐态

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `S-KPW6-B1-DetailDesc` | KPW6 · 详情 · 简介展开弹窗 | `KPW6-I3-BookDetail` `preset=desc` | `screens/S-KPW6-B1-DetailDesc.png` | [json](layout/S-KPW6-B1-DetailDesc.json) |
| `S-KPW6-B2-DetailSlots` | KPW6 · 详情 · 槽位最少态 + 锁/已购/免费 | `KPW6-I3-BookDetail` `preset=slots`, `batch=false`, `meta-rows=2`, `filters=0` | `screens/S-KPW6-B2-DetailSlots.png` | [json](layout/S-KPW6-B2-DetailSlots.json) |
| `S-KPW6-B3-CatalogSelect` | KPW6 · 详情 · 批量缓存 / 删除（全选 · 本页全选） | `KPW6-I3-BookDetail` `preset=select` | `screens/S-KPW6-B3-CatalogSelect.png` | [json](layout/S-KPW6-B3-CatalogSelect.json) |
| `S-KPW6-B4-CatalogBm` | KPW6 · 详情 · 书签（第 2 行刚删除，可恢复） | `KPW6-I3-BookDetail` `preset=bmDel` | `screens/S-KPW6-B4-CatalogBm.png` | [json](layout/S-KPW6-B4-CatalogBm.json) |
| `S-KPW6-B5-DetailMenu` | KPW6 · 详情 · 锚点菜单 | `KPW6-I3-BookDetail` `preset=menu` | `screens/S-KPW6-B5-DetailMenu.png` | [json](layout/S-KPW6-B5-DetailMenu.json) |
| `S-KPW6-B6-CatalogJump` | KPW6 · 详情 · 点页码 → 跳页下拉 | `KPW6-I3-BookDetail` `preset=jump` | `screens/S-KPW6-B6-CatalogJump.png` | [json](layout/S-KPW6-B6-CatalogJump.json) |

### KPW6 · 文字阅读：顶底栏与面板

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `S-KPW6-R1-Menu` | KPW6 · 文字 · 菜单（Legado：目录 · 显示 · 文字 · 书源） | `KPW6-I6-ReaderText` `preset=menu` | `screens/S-KPW6-R1-Menu.png` | [json](layout/S-KPW6-R1-Menu.json) |
| `S-KPW6-R3-Toc` | KPW6 · 文字 · 目录抽屉 | `KPW6-I6-ReaderText` `preset=toc` | `screens/S-KPW6-R3-Toc.png` | [json](layout/S-KPW6-R3-Toc.json) |
| `S-KPW6-R4-Bm` | KPW6 · 文字 · 书签二级 Tab | `KPW6-I6-ReaderText` `preset=bm` | `screens/S-KPW6-R4-Bm.png` | [json](layout/S-KPW6-R4-Bm.json) |
| `S-KPW6-R5-BmEmpty` | KPW6 · 文字 · 书签空状态 | `KPW6-I6-ReaderText` `preset=bmEmpty` | `screens/S-KPW6-R5-BmEmpty.png` | [json](layout/S-KPW6-R5-BmEmpty.json) |
| `S-KPW6-R6-Display` | KPW6 · 文字 · 显示（均衡） | `KPW6-I6-ReaderText` `preset=display` | `screens/S-KPW6-R6-Display.png` | [json](layout/S-KPW6-R6-Display.json) |
| `S-KPW6-R7-DisplayHQ` | KPW6 · 文字 · 显示（画质：每页全刷） | `KPW6-I6-ReaderText` `preset=display`, `refresh=0` | `screens/S-KPW6-R7-DisplayHQ.png` | [json](layout/S-KPW6-R7-DisplayHQ.json) |
| `S-KPW6-R8-Text` | KPW6 · 文字 · 文字面板（字体、简繁各一行） | `KPW6-I6-ReaderText` `preset=mode` | `screens/S-KPW6-R8-Text.png` | [json](layout/S-KPW6-R8-Text.json) |
| `S-KPW6-D2-TextPanel` | KPW6 · 深色 · 文字阅读 + 面板 | `KPW6-I6-ReaderText` `dark=true`, `preset=mode` | `screens/S-KPW6-D2-TextPanel.png` | [json](layout/S-KPW6-D2-TextPanel.json) |
| `S-KPW6-R12-Fonts` | KPW6 · 文字 · 更多字体 | `KPW6-I6-ReaderText` `preset=fonts` | `screens/S-KPW6-R12-Fonts.png` | [json](layout/S-KPW6-R12-Fonts.json) |
| `S-KPW6-R10-Legado` | KPW6 · 文字 · Legado「书源」Tab（取值 / 开关 / 操作行） | `KPW6-I6-ReaderText` `preset=ext`, `app=legado` | `screens/S-KPW6-R10-Legado.png` | [json](layout/S-KPW6-R10-Legado.json) |
| `S-KPW6-R13-WeRead` | KPW6 · 文字 · WeRead 菜单（只有套件 3 个 Tab） | `KPW6-I6-ReaderText` `preset=menu`, `app=weread` | `screens/S-KPW6-R13-WeRead.png` | [json](layout/S-KPW6-R13-WeRead.json) |
| `S-KPW6-R14-Loading` | KPW6 · 文字 · 章节加载中 | `KPW6-I6-ReaderText` `preset=loading` | `screens/S-KPW6-R14-Loading.png` | [json](layout/S-KPW6-R14-Loading.json) |
| `S-KPW6-R15-LoadFail` | KPW6 · 文字 · 章节加载失败 | `KPW6-I6-ReaderText` `preset=loadFail` | `screens/S-KPW6-R15-LoadFail.png` | [json](layout/S-KPW6-R15-LoadFail.json) |
| `S-KPW6-R16-Hit` | KPW6 · 文字 · 从搜索结果打开（关键词反色） | `KPW6-I6-ReaderText` `preset=hit` | `screens/S-KPW6-R16-Hit.png` | [json](layout/S-KPW6-R16-Hit.json) |

### KPW6 · 漫画阅读：顶底栏与面板

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `S-KPW6-C1-Menu` | KPW6 · 漫画 · 菜单（未选面板：上一话 · 本话页进度 · 下一话） | `KPW6-I7-ReaderComic` `preset=menu` | `screens/S-KPW6-C1-Menu.png` | [json](layout/S-KPW6-C1-Menu.json) |
| `S-KPW6-C2-DisplayFast` | KPW6 · 漫画 · 显示（快速：全刷禁用） | `KPW6-I7-ReaderComic` `preset=display`, `refresh=2` | `screens/S-KPW6-C2-DisplayFast.png` | [json](layout/S-KPW6-C2-DisplayFast.json) |
| `S-KPW6-C3-Comic` | KPW6 · 漫画 · 漫画面板（放大查看） | `KPW6-I7-ReaderComic` `preset=mode` | `screens/S-KPW6-C3-Comic.png` | [json](layout/S-KPW6-C3-Comic.json) |
| `S-KPW6-C4-ComicZoomed` | KPW6 · 漫画 · 漫画面板（已缩放：重置 1:1） | `KPW6-I7-ReaderComic` `preset=zoomed` | `screens/S-KPW6-C4-ComicZoomed.png` | [json](layout/S-KPW6-C4-ComicZoomed.json) |
| `S-KPW6-C5-BiliComics` | KPW6 · 漫画 · BiliComics「下载」Tab（操作行 + 分段行） | `KPW6-I7-ReaderComic` `preset=ext`, `app=bilicomics` | `screens/S-KPW6-C5-BiliComics.png` | [json](layout/S-KPW6-C5-BiliComics.json) |
| `S-KPW6-C6-ComicStrip` | KPW6 · 漫画 · 选中条漫（方向 / 跨页切半禁用） | `KPW6-I7-ReaderComic` `preset=strip` | `screens/S-KPW6-C6-ComicStrip.png` | [json](layout/S-KPW6-C6-ComicStrip.json) |
| `S-KPW6-C7-FitPage` | KPW6 · 漫画 · 适配：整页 | `KPW6-I7-ReaderComic` `preset=fitPage` | `screens/S-KPW6-C7-FitPage.png` | [json](layout/S-KPW6-C7-FitPage.json) |
| `S-KPW6-C8-Aidoku` | KPW6 · 漫画 · Aidoku「图源」Tab（App Tab 最多 2 个：底栏 5 项） | `KPW6-I7-ReaderComic` `preset=ext2`, `app=aidoku` | `screens/S-KPW6-C8-Aidoku.png` | [json](layout/S-KPW6-C8-Aidoku.json) |
| `S-KPW6-C9-ImgLoading` | KPW6 · 漫画 · 图片加载中 | `KPW6-I7-ReaderComic` `preset=loading` | `screens/S-KPW6-C9-ImgLoading.png` | [json](layout/S-KPW6-C9-ImgLoading.json) |
| `S-KPW6-C10-ImgFail` | KPW6 · 漫画 · 图片加载失败 | `KPW6-I7-ReaderComic` `preset=loadFail`, `app=aidoku` | `screens/S-KPW6-C10-ImgFail.png` | [json](layout/S-KPW6-C10-ImgFail.json) |

## 05 通用页面


### KS1 · 公共框架 · 书架（文字 / 漫画）

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `KS1-P1-Shelf` | KS1 · 书架 · 文字 App（可交互） |  | `screens/KS1-P1-Shelf.png` | [json](layout/KS1-P1-Shelf.json) |
| `S-KS1-D1-Shelf` | KS1 · 深色 · 书架 | `KS1-P1-Shelf` `dark=true` | `screens/S-KS1-D1-Shelf.png` | [json](layout/S-KS1-D1-Shelf.json) |
| `S-KS1-F1-ShelfComic` | KS1 · 书架 · 漫画 App（5 项导航） | `KS1-P1-Shelf` `kind=comic`, `nav-items=5` | `screens/S-KS1-F1-ShelfComic.png` | [json](layout/S-KS1-F1-ShelfComic.json) |
| `S-KS1-F2-ShelfMenu` | KS1 · 书架 · ⋯ 菜单（排序 / 显示 / 管理） | `KS1-P1-Shelf` `kind=text`, `preset=menu` | `screens/S-KS1-F2-ShelfMenu.png` | [json](layout/S-KS1-F2-ShelfMenu.json) |
| `S-KS1-F3-ShelfChips` | KS1 · 书架 · 筛选超出单行 → 更多… | `KS1-P1-Shelf` `kind=text`, `preset=chips`, `nav-items=5` | `screens/S-KS1-F3-ShelfChips.png` | [json](layout/S-KS1-F3-ShelfChips.json) |
| `S-KS1-F4-ShelfMin` | KS1 · 书架 · 0 筛选 / 关闭角标与进度 | `KS1-P1-Shelf` `kind=text`, `chips=0`, `show-badge=false`, `show-progress=false` | `screens/S-KS1-F4-ShelfMin.png` | [json](layout/S-KS1-F4-ShelfMin.json) |
| `S-KS1-F5-ShelfEmpty` | KS1 · 书架 · 空状态 | `KS1-P1-Shelf` `kind=comic`, `preset=empty`, `chips=0` | `screens/S-KS1-F5-ShelfEmpty.png` | [json](layout/S-KS1-F5-ShelfEmpty.json) |

### KS1 · 公共框架 · 设置

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `KS1-P2-Settings` | KS1 · 设置 · WeRead · 分组「账号」（可交互） |  | `screens/KS1-P2-Settings.png` | [json](layout/KS1-P2-Settings.json) |
| `S-KS1-F6-Legado` | KS1 · 设置 · Legado（无账号）· 分组「书源」 | `KS1-P2-Settings` `app=legado`, `group=书源` | `screens/S-KS1-F6-Legado.png` | [json](layout/S-KS1-F6-Legado.json) |
| `S-KS1-F7-BiliComics` | KS1 · 设置 · BiliComics · 分组「下载」（分段行） | `KS1-P2-Settings` `app=bilicomics`, `group=下载` | `screens/S-KS1-F7-BiliComics.png` | [json](layout/S-KS1-F7-BiliComics.json) |
| `S-KS1-F8-Aidoku` | KS1 · 设置 · Aidoku · 分组「阅读与交互」（漫画） | `KS1-P2-Settings` `app=aidoku`, `group=阅读与交互` | `screens/S-KS1-F8-Aidoku.png` | [json](layout/S-KS1-F8-Aidoku.json) |
| `S-KS1-F9-Light` | KS1 · 设置 · 刷新：画质（全刷固定每页）· 无色温机型 | `KS1-P2-Settings` `refresh=0`, `no-warm=true`, `group=显示与刷新` | `screens/S-KS1-F9-Light.png` | [json](layout/S-KS1-F9-Light.json) |
| `S-KS1-F10-Refresh` | KS1 · 设置 · 刷新：快速（全刷间隔禁用） | `KS1-P2-Settings` `refresh=2`, `group=显示与刷新` | `screens/S-KS1-F10-Refresh.png` | [json](layout/S-KS1-F10-Refresh.json) |
| `S-KS1-F11-Zones` | KS1 · 设置 · 点击翻页热区（5 套） | `KS1-P2-Settings` `preset=zones`, `group=阅读与交互` | `screens/S-KS1-F11-Zones.png` | [json](layout/S-KS1-F11-Zones.json) |
| `S-KS1-F12-Clear` | KS1 · 设置 · 清除缓存确认 | `KS1-P2-Settings` `preset=clear`, `group=本地文件与存储` | `screens/S-KS1-F12-Clear.png` | [json](layout/S-KS1-F12-Clear.json) |
| `S-KS1-F13-Logout` | KS1 · 设置 · 退出登录确认（BiliComics） | `KS1-P2-Settings` `app=bilicomics`, `preset=logout`, `group=账号` | `screens/S-KS1-F13-Logout.png` | [json](layout/S-KS1-F13-Logout.json) |
| `S-KS1-F14-Exit` | KS1 · 设置 · 退出应用确认 | `KS1-P2-Settings` `preset=exit`, `group=电源与休眠` | `screens/S-KS1-F14-Exit.png` | [json](layout/S-KS1-F14-Exit.json) |

### KS1 · 沉浸阅读与统一灯箱

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `S-KS1-G5-ImmersiveText` | KS1 · 纯净沉浸 · 文字页 | `KS1-I6-ReaderText`  | `screens/S-KS1-G5-ImmersiveText.png` | [json](layout/S-KS1-G5-ImmersiveText.json) |
| `S-KS1-G6-ImmersiveComic` | KS1 · 纯净沉浸 · 全出血漫画页 | `KS1-I7-ReaderComic`  | `screens/S-KS1-G6-ImmersiveComic.png` | [json](layout/S-KS1-G6-ImmersiveComic.json) |
| `S-KS1-G7-LightboxFig` | KS1 · 统一灯箱 · 书内插图 | `KS1-I6-ReaderText` `preset=lb` | `screens/S-KS1-G7-LightboxFig.png` | [json](layout/S-KS1-G7-LightboxFig.json) |
| `S-KS1-D4-Lightbox` | KS1 · 深色 · 图片灯箱 | `KS1-I6-ReaderText` `dark=true`, `preset=lb` | `screens/S-KS1-D4-Lightbox.png` | [json](layout/S-KS1-D4-Lightbox.json) |
| `S-KS1-G8-LightboxComic` | KS1 · 统一灯箱 · 漫画放大 | `KS1-I7-ReaderComic` `preset=lb` | `screens/S-KS1-G8-LightboxComic.png` | [json](layout/S-KS1-G8-LightboxComic.json) |

### KS1 · 休眠 / 扫码

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `KS1-P3-Sleep` | KS1 · 休眠封面屏 |  | `screens/KS1-P3-Sleep.png` | [json](layout/KS1-P3-Sleep.json) |
| `KS1-P4-ScanQR` | KS1 · 扫码框示例 |  | `screens/KS1-P4-ScanQR.png` | [json](layout/KS1-P4-ScanQR.json) |
| `S-KS1-D6-ScanQR` | KS1 · 深色 · 扫码框（二维码不反色） | `KS1-P4-ScanQR` `dark=true` | `screens/S-KS1-D6-ScanQR.png` | [json](layout/S-KS1-D6-ScanQR.json) |

### KPW6 · 公共框架 · 书架（文字 / 漫画）

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `KPW6-P1-Shelf` | KPW6 · 书架 · 文字 App（可交互） |  | `screens/KPW6-P1-Shelf.png` | [json](layout/KPW6-P1-Shelf.json) |
| `S-KPW6-D1-Shelf` | KPW6 · 深色 · 书架 | `KPW6-P1-Shelf` `dark=true` | `screens/S-KPW6-D1-Shelf.png` | [json](layout/S-KPW6-D1-Shelf.json) |
| `S-KPW6-F1-ShelfComic` | KPW6 · 书架 · 漫画 App（5 项导航） | `KPW6-P1-Shelf` `kind=comic`, `nav-items=5` | `screens/S-KPW6-F1-ShelfComic.png` | [json](layout/S-KPW6-F1-ShelfComic.json) |
| `S-KPW6-F2-ShelfMenu` | KPW6 · 书架 · ⋯ 菜单（排序 / 显示 / 管理） | `KPW6-P1-Shelf` `kind=text`, `preset=menu` | `screens/S-KPW6-F2-ShelfMenu.png` | [json](layout/S-KPW6-F2-ShelfMenu.json) |
| `S-KPW6-F3-ShelfChips` | KPW6 · 书架 · 筛选超出单行 → 更多… | `KPW6-P1-Shelf` `kind=text`, `preset=chips`, `nav-items=5` | `screens/S-KPW6-F3-ShelfChips.png` | [json](layout/S-KPW6-F3-ShelfChips.json) |
| `S-KPW6-F4-ShelfMin` | KPW6 · 书架 · 0 筛选 / 关闭角标与进度 | `KPW6-P1-Shelf` `kind=text`, `chips=0`, `show-badge=false`, `show-progress=false` | `screens/S-KPW6-F4-ShelfMin.png` | [json](layout/S-KPW6-F4-ShelfMin.json) |
| `S-KPW6-F5-ShelfEmpty` | KPW6 · 书架 · 空状态 | `KPW6-P1-Shelf` `kind=comic`, `preset=empty`, `chips=0` | `screens/S-KPW6-F5-ShelfEmpty.png` | [json](layout/S-KPW6-F5-ShelfEmpty.json) |

### KPW6 · 公共框架 · 设置

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `KPW6-P2-Settings` | KPW6 · 设置 · 一级：分组列表（可交互） |  | `screens/KPW6-P2-Settings.png` | [json](layout/KPW6-P2-Settings.json) |
| `S-KPW6-F6a-WeReadAccount` | KPW6 · 设置 · 二级：WeRead「账号」 | `KPW6-P2-Settings` `group=账号` | `screens/S-KPW6-F6a-WeReadAccount.png` | [json](layout/S-KPW6-F6a-WeReadAccount.json) |
| `S-KPW6-F6b-LegadoIndex` | KPW6 · 设置 · 一级：Legado（App 分组在前，无账号） | `KPW6-P2-Settings` `app=legado` | `screens/S-KPW6-F6b-LegadoIndex.png` | [json](layout/S-KPW6-F6b-LegadoIndex.json) |
| `S-KPW6-F6-Legado` | KPW6 · 设置 · Legado（无账号）· 二级「书源」 | `KPW6-P2-Settings` `app=legado`, `group=书源` | `screens/S-KPW6-F6-Legado.png` | [json](layout/S-KPW6-F6-Legado.json) |
| `S-KPW6-F7-BiliComics` | KPW6 · 设置 · BiliComics · 二级「下载」（分段行） | `KPW6-P2-Settings` `app=bilicomics`, `group=下载` | `screens/S-KPW6-F7-BiliComics.png` | [json](layout/S-KPW6-F7-BiliComics.json) |
| `S-KPW6-F8-Aidoku` | KPW6 · 设置 · Aidoku · 二级「阅读与交互」（漫画） | `KPW6-P2-Settings` `app=aidoku`, `group=阅读与交互` | `screens/S-KPW6-F8-Aidoku.png` | [json](layout/S-KPW6-F8-Aidoku.json) |
| `S-KPW6-F9-Light` | KPW6 · 设置 · 刷新：画质（全刷固定每页）· 无色温机型 | `KPW6-P2-Settings` `refresh=0`, `no-warm=true`, `group=显示与刷新` | `screens/S-KPW6-F9-Light.png` | [json](layout/S-KPW6-F9-Light.json) |
| `S-KPW6-F10-Refresh` | KPW6 · 设置 · 刷新：快速（全刷间隔禁用） | `KPW6-P2-Settings` `refresh=2`, `group=显示与刷新` | `screens/S-KPW6-F10-Refresh.png` | [json](layout/S-KPW6-F10-Refresh.json) |
| `S-KPW6-F11-Zones` | KPW6 · 设置 · 点击翻页热区（5 套） | `KPW6-P2-Settings` `preset=zones`, `group=阅读与交互` | `screens/S-KPW6-F11-Zones.png` | [json](layout/S-KPW6-F11-Zones.json) |
| `S-KPW6-F12-Clear` | KPW6 · 设置 · 清除缓存确认 | `KPW6-P2-Settings` `preset=clear`, `group=本地文件与存储` | `screens/S-KPW6-F12-Clear.png` | [json](layout/S-KPW6-F12-Clear.json) |
| `S-KPW6-F13-Logout` | KPW6 · 设置 · 退出登录确认（BiliComics） | `KPW6-P2-Settings` `app=bilicomics`, `preset=logout`, `group=账号` | `screens/S-KPW6-F13-Logout.png` | [json](layout/S-KPW6-F13-Logout.json) |
| `S-KPW6-F14-Exit` | KPW6 · 设置 · 一级 · 退出应用确认 | `KPW6-P2-Settings` `preset=exit` | `screens/S-KPW6-F14-Exit.png` | [json](layout/S-KPW6-F14-Exit.json) |

### KPW6 · 沉浸阅读与统一灯箱

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `S-KPW6-G5-ImmersiveText` | KPW6 · 纯净沉浸 · 文字页 | `KPW6-I6-ReaderText`  | `screens/S-KPW6-G5-ImmersiveText.png` | [json](layout/S-KPW6-G5-ImmersiveText.json) |
| `S-KPW6-G6-ImmersiveComic` | KPW6 · 纯净沉浸 · 全出血漫画页 | `KPW6-I7-ReaderComic`  | `screens/S-KPW6-G6-ImmersiveComic.png` | [json](layout/S-KPW6-G6-ImmersiveComic.json) |
| `S-KPW6-G7-LightboxFig` | KPW6 · 统一灯箱 · 书内插图 | `KPW6-I6-ReaderText` `preset=lb` | `screens/S-KPW6-G7-LightboxFig.png` | [json](layout/S-KPW6-G7-LightboxFig.json) |
| `S-KPW6-G8-LightboxComic` | KPW6 · 统一灯箱 · 漫画放大 | `KPW6-I7-ReaderComic` `preset=lb` | `screens/S-KPW6-G8-LightboxComic.png` | [json](layout/S-KPW6-G8-LightboxComic.json) |

### KPW6 · 休眠 / 扫码

| Board | Title | Base page + props | Screen | Layout |
|---|---|---|---|---|
| `KPW6-P3-Sleep` | KPW6 · 休眠封面屏 |  | `screens/KPW6-P3-Sleep.png` | [json](layout/KPW6-P3-Sleep.json) |
| `KPW6-P4-ScanQR` | KPW6 · 扫码框示例 |  | `screens/KPW6-P4-ScanQR.png` | [json](layout/KPW6-P4-ScanQR.json) |
| `S-KPW6-D6-ScanQR` | KPW6 · 深色 · 扫码框（二维码不反色） | `KPW6-P4-ScanQR` `dark=true` | `screens/S-KPW6-D6-ScanQR.png` | [json](layout/S-KPW6-D6-ScanQR.json) |

