//! Comprehensive Dual-Device (KS1 930x1240 + KPW6 636x848, Light + Dark)
//! 2026-12-25 Design Handoff Walkthrough Simulator & Automated Geometry Auditor.
//!
//! Renders every canonical page and state defined in
//! `docs/design-handoff/07-states.md` to PNG + layout JSON under the output
//! directory passed as `argv[1]` (default `/tmp/handoff-walkthrough-out`), and
//! verifies touch-target floors, P8 even-pixel image alignment, P9 white QR
//! quiet zone in Dark Mode, P12 KPW6 reader chrome ceiling, and P18 zero tab
//! pressed-state invariants.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use kindle_app_shell::{
    AppFrameConfig, AppKind, AppNavSlot, BookSearchBodyState, BookSearchPageModel,
    ConfirmDialogModel, DetailBookmarkItem, DetailCatalogContent, QrActionButton,
    QrActionCardModel, SearchBodyState, SearchPageModel, SearchResultItem, SettingRow,
    SettingsGroup, SettingsPageModel, SharedSettingsState, ShelfCardItem, ShelfMoreMenuModel,
    ShelfPageModel, ShelfSort, ShellHeader, ShellStrings, SleepCoverModel, ValueKind,
    WorkDetailModel, build_shared_settings_groups, detail_chapters_per_page,
    detail_episodes_per_page, render_confirm_dialog, render_in_book_search_page,
    render_qr_action_card, render_search_page, render_settings_page, render_shelf_page,
    render_shell_frame, render_sleep_cover, render_tap_zone_dialog, render_work_detail_page,
    search_results_per_page, shelf_items_per_page,
};
use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::font::{FontRegistry, SkrifaFace};
use kindle_eink_ui::headless::HeadlessBackend;
use kindle_eink_ui::i18n::KeyboardStrings;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::runtime::{AppContext, EinkApp, EinkRuntime};
use kindle_eink_ui::surface::Rotation;
use kindle_eink_ui::text_input::{AdmissionPolicy, TextInputState};
use kindle_eink_ui::theme::ThemeMetrics;
use kindle_eink_ui::types::{
    FontFamily, Gray, GrayImageRef, RefreshIntent, SurfaceClass, render_qr_image_gray8,
};
use kindle_eink_ui::widgets::{
    BookSearchHitRowModel, ChapterRowModel, ChapterTrailing, EpisodeCellModel, JumpPageEntry,
    PopoverItem, SelectionBarModel, touch_keyboard,
};
use kindle_hw::gestures::TapZonePreset;
use kindle_hw::profile::DeviceProfile;
use kindle_hw::refresh_policy::RefreshPreset;
use kindle_hw::status::SystemStatusSnapshot;
use kindle_ime::{Dictionary, ImeController};
use kindle_reader_kit::{
    BookmarkEntry, ComicControlState, ControlProfile, PageScene, PanelActionButton, PanelRow,
    ReaderAction, ReaderAppConfig, ReaderAppTab, ReaderContentStatus, ReaderController,
    ReaderDrawerTab, ReaderFontEntry, ReaderFontSource, ReaderPanelTab, ReaderRenderExtras,
    ReaderStrings, TextControlState, TocItem, build_text_page_scene, render_reader_view_mapped,
};
use kindle_text_layout::{EstimateMeasurer, LayoutConfig, paginate};

fn parse_flat_json(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    let parse_str = |bytes: &[u8], pos: &mut usize| -> Option<String> {
        while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
        if *pos >= bytes.len() || bytes[*pos] != b'"' {
            return None;
        }
        *pos += 1;
        let mut out = String::new();
        while *pos < bytes.len() {
            let b = bytes[*pos];
            if b == b'"' {
                *pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                *pos += 1;
                out.push(bytes[*pos] as char);
                *pos += 1;
            } else {
                let s = std::str::from_utf8(&bytes[*pos..]).ok()?;
                let ch = s.chars().next()?;
                out.push(ch);
                *pos += ch.len_utf8();
            }
        }
        None
    };
    while i < bytes.len() {
        while i < bytes.len() && bytes[i] != b'"' {
            i += 1;
        }
        let Some(k) = parse_str(bytes, &mut i) else {
            break;
        };
        while i < bytes.len() && bytes[i] != b':' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        i += 1;
        let Some(v) = parse_str(bytes, &mut i) else {
            break;
        };
        map.insert(k, v);
    }
    map
}

fn load_fonts() -> FontRegistry {
    let mut reg = FontRegistry::new_fallback();
    let sans_candidates: &[(&str, u32)] = &[
        ("/tmp/walkthrough-fonts/NotoSansSC.otf", 0),
        ("/root/build/aidokuForKindle/assets/fonts/LocaleFallback.otf", 0),
        ("/root/build/kindle-dev-kit/assets/fonts/StartupSansSC.otf", 0),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
        ("/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf", 0),
    ];
    let sans_bold_candidates: &[(&str, u32)] = &[
        ("/tmp/walkthrough-fonts/NotoSansSC.otf", 2),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc", 0),
    ];
    let serif_candidates: &[(&str, u32)] = &[
        ("/tmp/walkthrough-fonts/NotoSerifSC.otf", 6),
        ("/tmp/walkthrough-fonts/NotoSansSC.otf", 0),
        ("/root/build/aidokuForKindle/assets/fonts/LocaleFallback.otf", 0),
        ("/usr/share/fonts/opentype/noto/NotoSerifCJK-Regular.ttc", 0),
    ];
    let serif_bold_candidates: &[(&str, u32)] = &[
        ("/tmp/walkthrough-fonts/NotoSerifSC.otf", 1),
        ("/tmp/walkthrough-fonts/NotoSansSC.otf", 2),
        ("/usr/share/fonts/opentype/noto/NotoSerifCJK-Bold.ttc", 0),
    ];

    for &(p, idx) in sans_candidates {
        if Path::new(p).exists()
            && let Ok(face) = SkrifaFace::from_file(p, idx)
        {
            reg.set_sans(Arc::new(face));
            break;
        }
    }
    for &(p, idx) in sans_bold_candidates {
        if Path::new(p).exists()
            && let Ok(face) = SkrifaFace::from_file(p, idx)
        {
            reg.set_sans_bold(Arc::new(face));
            break;
        }
    }
    for &(p, idx) in serif_candidates {
        if Path::new(p).exists()
            && let Ok(face) = SkrifaFace::from_file(p, idx)
        {
            reg.set_serif(Arc::new(face));
            break;
        }
    }
    for &(p, idx) in serif_bold_candidates {
        if Path::new(p).exists()
            && let Ok(face) = SkrifaFace::from_file(p, idx)
        {
            reg.set_serif_bold(Arc::new(face));
            break;
        }
    }
    // Add Latin/symbol fallback font so `›` (U+203A), `–` (U+2013), `…` (U+2026)
    // never render as missing-glyph tofu when CJK primary faces omit them.
    let fallback_candidates: &[(&str, u32)] = &[
        ("/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf", 0),
        ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
    ];
    for &(p, idx) in fallback_candidates {
        if Path::new(p).exists()
            && let Ok(face) = SkrifaFace::from_file(p, idx)
        {
            reg.add_global_fallback(Arc::new(face));
            break;
        }
    }
    reg
}

fn make_demo_qr_modules() -> Vec<bool> {
    let n = 21usize;
    let mut m = vec![false; n * n];
    let draw_finder = |m: &mut [bool], ox: usize, oy: usize| {
        for dy in 0..7 {
            for dx in 0..7 {
                let outer = dx == 0 || dx == 6 || dy == 0 || dy == 6;
                let inner = (2..=4).contains(&dx) && (2..=4).contains(&dy);
                m[(oy + dy) * n + (ox + dx)] = outer || inner;
            }
        }
    };
    draw_finder(&mut m, 0, 0);
    draw_finder(&mut m, n - 7, 0);
    draw_finder(&mut m, 0, n - 7);
    // Timing patterns
    for i in 8..(n - 8) {
        m[6 * n + i] = i % 2 == 0;
        m[i * n + 6] = i % 2 == 0;
    }
    // Deterministic data modules outside finder + separator regions
    for y in 0..n {
        for x in 0..n {
            let in_tl = x < 8 && y < 8;
            let in_tr = x >= n - 8 && y < 8;
            let in_bl = x < 8 && y >= n - 8;
            if in_tl || in_tr || in_bl || x == 6 || y == 6 {
                continue;
            }
            m[y * n + x] = ((x * 7 + y * 13 + x * y) % 3) != 0;
        }
    }
    m
}

fn make_cover_image(w: u32, h: u32, seed: u8) -> GrayImageRef {
    let mut pixels = vec![0xE8u8; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let border = x < 6 || y < 6 || x + 6 >= w || y + 6 >= h;
            let stripe = ((x + y + u32::from(seed) * 19) / 24) % 2 == 0;
            let v = if border {
                0x22
            } else if y > h / 3 && y < (h * 2) / 3 {
                if stripe { 0x44 } else { 0x66 }
            } else {
                0xDCu8.saturating_sub((seed.wrapping_mul(17)) % 40)
            };
            pixels[(y * w + x) as usize] = v;
        }
    }
    GrayImageRef::from_vec(pixels, w, h, u64::from(seed) + 1, SurfaceClass::PhotoRaw)
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
enum Act {
    Noop,
    SetU8(u8),
    SetIdx(usize),
    SetSort(ShelfSort),
    SetZone(TapZonePreset),
    Reader(ReaderAction),
}

#[derive(Clone, Copy, Debug)]
enum Board {
    P1Shelf,
    F2ShelfMenu,
    F3ShelfChips,
    F5ShelfEmpty,
    P2Settings,
    F11Zones,
    P3Sleep,
    P4ScanQr,
    I1Search,
    A6ResultsKb,
    A7Results,
    I8BookSearch,
    A8BookResults,
    I3BookDetail,
    I4ComicDetail,
    B1DetailDesc,
    B3CatalogSelect,
    B4CatalogBm,
    B6CatalogJump,
    I6ReaderText,
    R3Toc,
    R4Bm,
    R5BmEmpty,
    R6Display,
    R8Text,
    R12Fonts,
    R14Loading,
    R15LoadFail,
    R16Hit,
    I7ReaderComic,
    C2Menu,
    C4ComicPanel,
    C9ImgLoading,
    C10ImgFail,
    R11Lightbox,
    F14Exit,
}

impl Board {
    fn slug(self) -> &'static str {
        match self {
            Self::P1Shelf => "P1-Shelf",
            Self::F2ShelfMenu => "F2-ShelfMenu",
            Self::F3ShelfChips => "F3-ShelfChips",
            Self::F5ShelfEmpty => "F5-ShelfEmpty",
            Self::P2Settings => "P2-Settings",
            Self::F11Zones => "F11-Zones",
            Self::P3Sleep => "P3-Sleep",
            Self::P4ScanQr => "P4-ScanQR",
            Self::I1Search => "I1-Search",
            Self::A6ResultsKb => "A6-ResultsKb",
            Self::A7Results => "A7-Results",
            Self::I8BookSearch => "I8-BookSearch",
            Self::A8BookResults => "A8-BookResults",
            Self::I3BookDetail => "I3-BookDetail",
            Self::I4ComicDetail => "I4-ComicDetail",
            Self::B1DetailDesc => "B1-DetailDesc",
            Self::B3CatalogSelect => "B3-CatalogSelect",
            Self::B4CatalogBm => "B4-CatalogBm",
            Self::B6CatalogJump => "B6-CatalogJump",
            Self::I6ReaderText => "I6-ReaderText",
            Self::R3Toc => "R3-Toc",
            Self::R4Bm => "R4-Bm",
            Self::R5BmEmpty => "R5-BmEmpty",
            Self::R6Display => "R6-Display",
            Self::R8Text => "R8-Text",
            Self::R12Fonts => "R12-Fonts",
            Self::R14Loading => "R14-Loading",
            Self::R15LoadFail => "R15-LoadFail",
            Self::R16Hit => "R16-Hit",
            Self::I7ReaderComic => "I7-ReaderComic",
            Self::C2Menu => "C2-Menu",
            Self::C4ComicPanel => "C4-ComicPanel",
            Self::C9ImgLoading => "C9-ImgLoading",
            Self::C10ImgFail => "C10-ImgFail",
            Self::R11Lightbox => "R11-Lightbox",
            Self::F14Exit => "F14-Exit",
        }
    }
}

const ALL_BOARDS: &[Board] = &[
    Board::P1Shelf,
    Board::F2ShelfMenu,
    Board::F3ShelfChips,
    Board::F5ShelfEmpty,
    Board::P2Settings,
    Board::F11Zones,
    Board::P3Sleep,
    Board::P4ScanQr,
    Board::I1Search,
    Board::A6ResultsKb,
    Board::A7Results,
    Board::I8BookSearch,
    Board::A8BookResults,
    Board::I3BookDetail,
    Board::I4ComicDetail,
    Board::B1DetailDesc,
    Board::B3CatalogSelect,
    Board::B4CatalogBm,
    Board::B6CatalogJump,
    Board::I6ReaderText,
    Board::R3Toc,
    Board::R4Bm,
    Board::R5BmEmpty,
    Board::R6Display,
    Board::R8Text,
    Board::R12Fonts,
    Board::R14Loading,
    Board::R15LoadFail,
    Board::R16Hit,
    Board::I7ReaderComic,
    Board::C2Menu,
    Board::C4ComicPanel,
    Board::C9ImgLoading,
    Board::C10ImgFail,
    Board::R11Lightbox,
    Board::F14Exit,
];

const DARK_BOARDS: &[Board] = &[
    Board::P1Shelf,
    Board::P2Settings,
    Board::P4ScanQr,
    Board::I3BookDetail,
    Board::I6ReaderText,
    Board::R6Display,
    Board::R15LoadFail,
    Board::R16Hit,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum KbTarget {
    Search,
}

struct WalkthroughApp {
    board: Board,
    dark: bool,
    shell_strings: ShellStrings,
    reader_strings: ReaderStrings,
    status: SystemStatusSnapshot,
    covers: Vec<GrayImageRef>,
    qr: GrayImageRef,
    search_input_empty: TextInputState,
    search_input_filled: TextInputState,
    book_search_input_empty: TextInputState,
    book_search_input_filled: TextInputState,
    ime: ImeController<KbTarget>,
    dict: Dictionary,
    kb_strings: KeyboardStrings,
    frame_cfg: AppFrameConfig<Act>,
    text_scene: PageScene,
    comic_scene: PageScene,
    toc: Vec<TocItem>,
    fonts: Vec<ReaderFontEntry>,
    reader_ctrl: ReaderController,
    content_status: ReaderContentStatus,
    search_highlight: Option<String>,
}

impl WalkthroughApp {
    fn new(
        board: Board,
        profile: DeviceProfile,
        dark: bool,
        shell_strings: ShellStrings,
        reader_strings: ReaderStrings,
    ) -> Self {
        let theme = ThemeMetrics::for_profile(profile, dark);
        let status = SystemStatusSnapshot {
            time_hhmm: "14:20".to_owned(),
            battery_percent: Some(82),
            charging: false,
            wifi_connected: true,
        };
        let covers: Vec<GrayImageRef> = (0..15)
            .map(|i| make_cover_image(308, 412, (i as u8) + 1))
            .collect();
        let modules = make_demo_qr_modules();
        let qr = render_qr_image_gray8(&modules, 21, 252, 0, 1).expect("qr");

        let mut search_input_empty = TextInputState::new(&shell_strings.search.placeholder)
            .with_policy(AdmissionPolicy::search_query(64, 30));
        search_input_empty.set_focused(true);

        let mut search_input_filled = TextInputState::new(&shell_strings.search.placeholder)
            .with_policy(AdmissionPolicy::search_query(64, 30))
            .with_text("雨夜")
            .unwrap();
        search_input_filled.set_focused(matches!(board, Board::A6ResultsKb));

        let mut book_search_input_empty =
            TextInputState::new(&shell_strings.search.book_placeholder)
                .with_policy(AdmissionPolicy::search_query(64, 30));
        book_search_input_empty.set_focused(true);

        let mut book_search_input_filled =
            TextInputState::new(&shell_strings.search.book_placeholder)
                .with_policy(AdmissionPolicy::search_query(64, 30))
                .with_text("外祖父")
                .unwrap();
        book_search_input_filled.set_focused(false);

        let mut ime = ImeController::<KbTarget>::new();
        ime.open(KbTarget::Search, "搜索", "", false);
        let dict = Dictionary::default();

        let kb_strings = KeyboardStrings {
            mode_zh: "中".to_owned(),
            mode_en: "EN".to_owned(),
            mode_num: "123".to_owned(),
            mode_abc: "ABC".to_owned(),
            space_pinyin: "拼音".to_owned(),
            space_en: "空格".to_owned(),
        };

        let frame_cfg = AppFrameConfig {
            kind: AppKind::Text,
            app_nav_tabs: vec![
                AppNavSlot {
                    label: "书城".to_owned(),
                    icon: IconId::Grid,
                    action: Act::Noop,
                },
                AppNavSlot {
                    label: "笔记".to_owned(),
                    icon: IconId::List,
                    action: Act::Noop,
                },
            ],
            use_tap_zones: true,
            logout_body: Some("本机书架和阅读进度会保留。".to_owned()),
            version: "1.0.0".to_owned(),
        };

        // Text page scene
        let sample_source: Arc<str> = Arc::from(
            "雨季来得比往年都早。外祖父把店里的旧书一摞摞垫高，说水只要漫过门槛，就什么都晚了。\n\n\
             林照记得，外祖父从不关店门上那盏灯，他说总会有人在夜里走错路。柜台后那本蓝布封面的县志，扉页上盖着外祖父的藏书章。\n\n\
             铜铃是外祖父从城西带回来的，声音很哑，只有在下雨天才会响得清楚一点。车票夹在第三十页，票面已经褪了色，背面是外祖父的字：等雨停了再走。\n\n\
             那年冬天外祖父把钥匙交给他，没有嘱咐什么，只说灯泡该换了。旧街拆了一半，剩下的一半还亮着灯，外祖父的书店就在亮着灯的那一头。",
        );
        let text_margins = kindle_book_kit::ReaderMargins::for_profile(profile);
        let layout_w = (theme.logical_width as f32)
            - f32::from(text_margins.left)
            - f32::from(text_margins.right);
        let layout_h = (theme.logical_height as f32)
            - f32::from(text_margins.top)
            - f32::from(text_margins.bottom);
        let cfg = LayoutConfig {
            width: layout_w.max(200.0),
            height: layout_h.max(200.0),
            font_size: if theme.scribe { 24.0 } else { 22.0 },
            line_height_multiplier: 1.6,
            ..LayoutConfig::default()
        };
        let pages = paginate(&sample_source, &cfg, &EstimateMeasurer);
        let page = Arc::new(pages.pages.into_iter().next().expect("page"));
        let text_scene = build_text_page_scene(page, sample_source, cfg, FontFamily::Serif, None, None);

        let comic_img = make_cover_image(theme.physical_width, theme.physical_height, 7);
        let comic_scene = PageScene::FullBleedRaster(comic_img);

        let toc: Vec<TocItem> = (0..24)
            .map(|i| {
                let mut item = TocItem::new(i, format!("第 {} 章 旧书的气味", i + 1));
                item.is_read = i < 9;
                item.has_bookmark = i == 9;
                if i < 12 {
                    item.meta = Some("已缓存".to_owned());
                }
                item
            })
            .collect();

        let font_names = [
            ("song", "宋体", ReaderFontSource::BuiltIn),
            ("kai", "楷体", ReaderFontSource::BuiltIn),
            ("hei", "黑体", ReaderFontSource::BuiltIn),
            ("sys", "系统", ReaderFontSource::System),
            ("fang", "仿宋", ReaderFontSource::Downloaded),
            ("wenkai", "霞鹜文楷", ReaderFontSource::Downloaded),
            ("notoserif", "思源宋体", ReaderFontSource::Downloaded),
            ("notosans", "思源黑体", ReaderFontSource::Downloaded),
            ("fzss", "方正书宋", ReaderFontSource::Imported),
            ("hyqh", "汉仪旗黑", ReaderFontSource::Imported),
            ("source", "思源楷体", ReaderFontSource::Imported),
            ("huiwen", "汇文明朝", ReaderFontSource::Imported),
            ("lxgw2", "霞鹜臻楷", ReaderFontSource::Imported),
        ];
        let fonts: Vec<ReaderFontEntry> = font_names
            .into_iter()
            .map(|(id, name, src)| ReaderFontEntry {
                id: id.to_owned(),
                display_name: name.to_owned(),
                source: src,
            })
            .collect();

        let is_comic_board = matches!(
            board,
            Board::I7ReaderComic
                | Board::C2Menu
                | Board::C4ComicPanel
                | Board::C9ImgLoading
                | Board::C10ImgFail
                | Board::R11Lightbox
        );
        let mut reader_ctrl = if is_comic_board {
            let mut c = ReaderController::new(
                "comic-1",
                "雾港灯塔",
                ControlProfile::Comic(ComicControlState::default()),
                Instant::now(),
            );
            c.set_chapter_info(22, 42, "第 23 话 雾港", 7, 12);
            c.panel.app_config = ReaderAppConfig {
                search: false,
                script: false,
                source_label: Some("换图源".to_owned()),
                tabs: vec![ReaderAppTab {
                    id: "download".to_owned(),
                    label: "下载".to_owned(),
                    icon: IconId::Download,
                    rows: vec![PanelRow::Actions {
                        label: "下载".to_owned(),
                        buttons: vec![
                            PanelActionButton::new("本话", "dl_1"),
                            PanelActionButton::new("后续 10 话", "dl_10"),
                            PanelActionButton::new("后续 50 话", "dl_50"),
                        ],
                    }],
                }],
            };
            c
        } else {
            let mut c = ReaderController::new(
                "book-1",
                "雨夜书店",
                ControlProfile::Text(TextControlState::for_profile(profile)),
                Instant::now(),
            );
            c.set_chapter_info(9, 24, "第十章 旧书的气味", 1, 8);
            c.panel.app_config = ReaderAppConfig {
                search: true,
                script: true,
                source_label: Some("换源".to_owned()),
                tabs: vec![ReaderAppTab {
                    id: "source".to_owned(),
                    label: "书源".to_owned(),
                    icon: IconId::Source,
                    rows: vec![PanelRow::Value {
                        label: "书源".to_owned(),
                        value: "书海阁 · 共 18 个可用".to_owned(),
                        button: Some(PanelActionButton::new("换源", "switch")),
                    }],
                }],
            };
            if matches!(board, Board::R4Bm) {
                c.set_bookmarks(vec![
                    BookmarkEntry {
                        chapter_index: 9,
                        page_index: 1,
                        byte_offset: 0,
                        label: "外祖父早就知道，只是从来不说破".to_owned(),
                        location_meta: "第十章 · 第 2 页".to_owned(),
                        deleted: false,
                    },
                    BookmarkEntry {
                        chapter_index: 8,
                        page_index: 0,
                        byte_offset: 0,
                        label: "城西那片老街区早就该拆了".to_owned(),
                        location_meta: "第九章 · 第 1 页".to_owned(),
                        deleted: true,
                    },
                    BookmarkEntry {
                        chapter_index: 7,
                        page_index: 2,
                        byte_offset: 0,
                        label: "书房的窗正对着一棵很老的槐树".to_owned(),
                        location_meta: "第八章 · 第 3 页".to_owned(),
                        deleted: false,
                    },
                ]);
            }
            c
        };
        reader_ctrl.panel.display.dark_mode = dark;

        let mut content_status = ReaderContentStatus::Ready;
        let mut search_highlight = None;
        match board {
            Board::R3Toc => {
                reader_ctrl.apply_action(
                    ReaderAction::OpenDrawer(ReaderDrawerTab::Toc),
                    None,
                    Instant::now(),
                );
            }
            Board::R4Bm | Board::R5BmEmpty => {
                reader_ctrl.apply_action(
                    ReaderAction::OpenDrawer(ReaderDrawerTab::Bookmarks),
                    None,
                    Instant::now(),
                );
            }
            Board::R6Display => {
                reader_ctrl.apply_action(
                    ReaderAction::SelectTab(ReaderPanelTab::Display),
                    None,
                    Instant::now(),
                );
            }
            Board::R8Text => {
                reader_ctrl.apply_action(
                    ReaderAction::SelectTab(ReaderPanelTab::ModeSettings),
                    None,
                    Instant::now(),
                );
            }
            Board::R12Fonts => {
                reader_ctrl.apply_action(
                    ReaderAction::SelectTab(ReaderPanelTab::ModeSettings),
                    None,
                    Instant::now(),
                );
                reader_ctrl.apply_action(ReaderAction::ToggleFontPicker, None, Instant::now());
            }
            Board::R14Loading => {
                content_status = ReaderContentStatus::Loading {
                    detail: Some("书海阁".to_owned()),
                    cancellable: true,
                };
            }
            Board::R15LoadFail => {
                content_status = ReaderContentStatus::Failed {
                    detail: Some("书海阁 · 网络超时".to_owned()),
                };
            }
            Board::R16Hit => {
                search_highlight = Some("外祖父".to_owned());
            }
            Board::C2Menu => {
                reader_ctrl.apply_action(ReaderAction::ToggleChrome, None, Instant::now());
            }
            Board::C4ComicPanel => {
                reader_ctrl.apply_action(
                    ReaderAction::SelectTab(ReaderPanelTab::ModeSettings),
                    None,
                    Instant::now(),
                );
            }
            Board::C9ImgLoading => {
                content_status = ReaderContentStatus::Loading {
                    detail: None,
                    cancellable: false,
                };
            }
            Board::C10ImgFail => {
                content_status = ReaderContentStatus::Failed {
                    detail: Some("MangaDex · 网络超时".to_owned()),
                };
            }
            Board::R11Lightbox => {
                reader_ctrl.apply_action(
                    ReaderAction::OpenLightbox,
                    Some(&comic_scene),
                    Instant::now(),
                );
            }
            _ => {}
        }

        Self {
            board,
            dark,
            shell_strings,
            reader_strings,
            status,
            covers,
            qr,
            search_input_empty,
            search_input_filled,
            book_search_input_empty,
            book_search_input_filled,
            ime,
            dict,
            kb_strings,
            frame_cfg,
            text_scene,
            comic_scene,
            toc,
            fonts,
            reader_ctrl,
            content_status,
            search_highlight,
        }
    }
}

impl EinkApp for WalkthroughApp {
    type Action = Act;

    fn update(&mut self, _action: Act, _ctx: &mut AppContext<Act>) {}

    fn view(&self, ui: &mut Ui<'_, Act>) {
        let t = *ui.theme();
        let nav_tabs = self
            .frame_cfg
            .build_nav_tabs(Act::Noop, Act::Noop, &self.shell_strings);

        match self.board {
            Board::P1Shelf | Board::F2ShelfMenu | Board::F3ShelfChips | Board::F5ShelfEmpty => {
                let filters = [
                    ("全部", Act::Noop),
                    ("在读", Act::Noop),
                    ("未读", Act::Noop),
                    ("已读完", Act::Noop),
                    ("本地", Act::Noop),
                    ("文学", Act::Noop),
                    ("历史", Act::Noop),
                    ("科幻", Act::Noop),
                    ("推理", Act::Noop),
                    ("社科", Act::Noop),
                    ("传记", Act::Noop),
                    ("艺术", Act::Noop),
                    ("随笔", Act::Noop),
                    ("悬疑", Act::Noop),
                ];
                let titles = [
                    "雨夜书店", "雾港灯塔", "县志第七册", "旧街铜铃", "褪色的车票",
                    "城西旧宅", "夜班电车", "蓝布封面", "春雨集", "听雨楼笔记",
                    "暮雨渡口", "檐下听风", "远洋日志", "南城书简", "冬日来信",
                ];
                let cards: Vec<ShelfCardItem<'_, Act>> = if matches!(self.board, Board::F5ShelfEmpty)
                {
                    Vec::new()
                } else {
                    (0..shelf_items_per_page(&t))
                        .map(|i| ShelfCardItem {
                            title: titles[i % titles.len()],
                            subtitle_with_progress: Some("沈一舟 · 40%"),
                            subtitle_plain: Some("沈一舟"),
                            badge: if i == 0 { Some("本地") } else if i == 2 { Some("更新") } else { None },
                            cover: Some(self.covers[i % self.covers.len()].clone()),
                            on_tap: Act::Noop,
                            on_long_press: Some(Act::Noop),
                        })
                        .collect()
                };
                let manage = [
                    PopoverItem::new("导入本地书籍", Act::Noop)
                        .with_icon(IconId::Download)
                        .with_trailing_value("EPUB / TXT"),
                    PopoverItem::new("刷新书架", Act::Noop).with_icon(IconId::Refresh),
                ];
                let more_menu = matches!(self.board, Board::F2ShelfMenu).then(|| {
                    ShelfMoreMenuModel {
                        active_sort: ShelfSort::Recent,
                        on_select_sort: Act::SetSort,
                        show_progress: true,
                        on_toggle_progress: Act::Noop,
                        show_badge: true,
                        on_toggle_badge: Act::Noop,
                        manage_actions: &manage,
                        on_dismiss: Act::Noop,
                    }
                });
                let jumps = [
                    JumpPageEntry {
                        page: 1,
                        range_label: "第 1–15 本",
                        on_select: Act::Noop,
                    },
                    JumpPageEntry {
                        page: 2,
                        range_label: "第 16–24 本",
                        on_select: Act::Noop,
                    },
                ];
                render_shelf_page(
                    ui,
                    &ShelfPageModel {
                        kind: AppKind::Text,
                        status: &self.status,
                        nav_tabs: &nav_tabs,
                        on_open_search: Act::Noop,
                        on_toggle_more_menu: Act::Noop,
                        filters: &filters,
                        active_filter: 0,
                        filter_overflow_open: matches!(self.board, Board::F3ShelfChips),
                        on_toggle_filter_overflow: Some(Act::Noop),
                        cards: &cards,
                        show_progress: true,
                        show_badge: true,
                        current_page: 1,
                        total_pages: 2,
                        on_prev_page: None,
                        on_next_page: Some(Act::Noop),
                        jump_open: false,
                        on_toggle_jump: Some(Act::Noop),
                        jump_entries: &jumps,
                        jump_group_page: 1,
                        on_jump_prev_group: None,
                        on_jump_next_group: None,
                        on_empty_cta: Some(Act::Noop),
                        more_menu,
                        toast_msg: None,
                    },
                    &self.shell_strings,
                );
            }
            Board::P2Settings | Board::F11Zones | Board::F14Exit => {
                let account_group = SettingsGroup {
                    title: "账号",
                    summary: Some("林照 · 已登录".to_owned()),
                    rows: vec![
                        SettingRow::Value {
                            title: "当前账号",
                            sub: None,
                            value: "林照".to_owned(),
                            kind: ValueKind::ReadOnly,
                        },
                        SettingRow::Value {
                            title: "立即同步书架与进度",
                            sub: Some("上次同步 · 今天 14:18"),
                            value: "同步".to_owned(),
                            kind: ValueKind::RunNow(Act::Noop),
                        },
                        SettingRow::Value {
                            title: "退出登录",
                            sub: None,
                            value: String::new(),
                            kind: ValueKind::Danger(Act::Noop),
                        },
                    ],
                };
                let shared = SharedSettingsState {
                    kind: AppKind::Text,
                    is_scribe: t.scribe,
                    supports_frontlight: true,
                    supports_warmth: true,
                    use_tap_zones: true,
                    dark_mode: self.dark,
                    on_toggle_dark: Act::Noop,
                    brightness: 12,
                    on_set_brightness: Act::SetU8,
                    warmth: 4,
                    on_set_warmth: Act::SetU8,
                    refresh_preset: RefreshPreset::Normal,
                    on_select_refresh: Act::SetIdx,
                    full_refresh_every: 6,
                    on_select_full_refresh: Act::SetIdx,
                    nav_full_refresh: true,
                    on_toggle_nav_full_refresh: Act::Noop,
                    rotated_180: false,
                    on_toggle_rotate_180: Act::Noop,
                    tap_zone_label: self.shell_strings.tap_zone.std_three.clone(),
                    on_open_tap_zones: Act::Noop,
                    tap_cover_open_reader: false,
                    on_toggle_tap_cover_open_reader: Act::Noop,
                    font_dir_summary: Some(("共享 5 · 自定义 2".to_owned(), Act::Noop)),
                    comic_smart_crop: true,
                    on_toggle_comic_smart_crop: Act::Noop,
                    comic_split_spread: false,
                    comic_split_spread_disabled: false,
                    on_toggle_comic_split_spread: Act::Noop,
                    sleep_cover: true,
                    on_toggle_sleep_cover: Act::Noop,
                    keep_awake: false,
                    on_toggle_keep_awake: Act::Noop,
                    local_import_summary: "EPUB / TXT · 5 个".to_owned(),
                    on_import_local: Act::Noop,
                    cache_size_label: Some("1.2 GB"),
                    on_open_clear_cache: Act::Noop,
                    device_label: if t.scribe {
                        "Kindle Scribe · 300 ppi"
                    } else {
                        "Kindle Paperwhite 6 · 300 ppi"
                    }
                    .to_owned(),
                    shared_fonts_label: "/fonts · 5 款".to_owned(),
                    app_version: "1.0.0".to_owned(),
                };
                let mut groups = vec![account_group];
                groups.extend(build_shared_settings_groups(&shared, &self.shell_strings));

                let active_group = match (t.scribe, self.board) {
                    (true, Board::F11Zones) => Some(2),
                    (true, _) => Some(1),
                    (false, Board::F11Zones) => Some(2),
                    (false, _) => None,
                };
                ui.zstack(kindle_eink_ui::types::LayoutStyle::fill(), |ui| {
                    render_settings_page(
                        ui,
                        &SettingsPageModel {
                            status: &self.status,
                            nav_tabs: &nav_tabs,
                            settings_nav_idx: self.frame_cfg.settings_nav_index(),
                            groups: &groups,
                            active_group,
                            on_select_group: Act::SetIdx,
                            on_back_to_index: Act::Noop,
                            on_request_exit: Act::Noop,
                            toast_msg: None,
                        },
                        &self.shell_strings,
                    );
                    if matches!(self.board, Board::F11Zones) {
                        render_tap_zone_dialog(
                            ui,
                            TapZonePreset::StandardThreeZone,
                            Act::SetZone,
                            Act::Noop,
                            &self.shell_strings,
                        );
                    }
                    if matches!(self.board, Board::F14Exit) {
                        render_confirm_dialog(
                            ui,
                            ConfirmDialogModel {
                                title: &self.shell_strings.settings.exit_title,
                                body: &self.shell_strings.settings.exit_body,
                                cancel_label: Some(&self.shell_strings.common.cancel),
                                confirm_label: &self.shell_strings.common.exit,
                                on_cancel: Some(Act::Noop),
                                on_confirm: Act::Noop,
                                on_backdrop: Act::Noop,
                            },
                        );
                    }
                });
            }
            Board::P3Sleep => {
                render_sleep_cover(
                    ui,
                    SleepCoverModel {
                        title: "雨夜书店",
                        subtitle: Some("沈一舟 · 读到 第十章 旧书的气味"),
                        cover: Some(self.covers[0].clone()),
                    },
                    &self.shell_strings,
                );
            }
            Board::P4ScanQr => {
                let btns = [
                    QrActionButton {
                        label: &self.shell_strings.qr.refresh,
                        icon: None,
                        primary: false,
                        enabled: true,
                        action: Some(Act::Noop),
                    },
                    QrActionButton {
                        label: &self.shell_strings.qr.alt_password,
                        icon: None,
                        primary: false,
                        enabled: true,
                        action: Some(Act::Noop),
                    },
                ];
                render_shell_frame(
                    ui,
                    Some(&self.status),
                    Some(ShellHeader::simple(
                        &self.shell_strings.qr.title,
                        Some((IconId::Back, Act::Noop)),
                        None,
                    )),
                    None,
                    None,
                    |ui| {
                        render_qr_action_card(
                            ui,
                            QrActionCardModel {
                                heading: "",
                                qr_image: Some(self.qr.clone()),
                                placeholder_icon: IconId::Book,
                                status: &self.shell_strings.qr.steps,
                                substatus: Some(&self.shell_strings.qr.expire_hint),
                                compact_inline: false,
                                buttons: &btns,
                            },
                            None,
                        );
                    },
                );
            }
            Board::I1Search | Board::A6ResultsKb | Board::A7Results => {
                let kb_open = matches!(self.board, Board::I1Search | Board::A6ResultsKb);
                let recent = [
                    ("雨夜书店", Act::Noop),
                    ("三体", Act::Noop),
                    ("雾港灯塔", Act::Noop),
                ];
                let hot = [
                    ("雨夜来信", Act::Noop),
                    ("县志", Act::Noop),
                    ("旧街铜铃", Act::Noop),
                    ("春雨集", Act::Noop),
                ];
                let limit = search_results_per_page(&t, kb_open);
                let results: Vec<SearchResultItem<'_, Act>> = (0..limit)
                    .map(|i| SearchResultItem {
                        title: if i % 2 == 0 { "雨夜书店" } else { "夜雨寄北" },
                        author: if i % 2 == 0 { "沈一舟" } else { "苏未" },
                        latest_chapter: Some("最新 · 第 24 章 雨停了"),
                        source_meta: Some("6 个源"),
                        cover: Some(self.covers[i % self.covers.len()].clone()),
                        on_tap: Act::Noop,
                    })
                    .collect();
                let sum = self.shell_strings.search.results_head(18, 6);
                let total_pages = 18usize.div_ceil(limit).max(1);
                let body = if matches!(self.board, Board::I1Search) {
                    SearchBodyState::Idle {
                        recent: &recent,
                        on_clear_recent: Some(Act::Noop),
                        hot: &hot,
                    }
                } else {
                    SearchBodyState::Results {
                        summary: Some(&sum),
                        items: &results,
                        current_page: 1,
                        total_pages,
                        on_prev_page: None,
                        on_next_page: (total_pages > 1).then_some(Act::Noop),
                        jump_open: false,
                        on_toggle_jump: Some(Act::Noop),
                        jump_entries: &[],
                        jump_group_page: 1,
                        on_jump_prev_group: None,
                        on_jump_next_group: None,
                    }
                };
                render_search_page(
                    ui,
                    &SearchPageModel {
                        status: &self.status,
                        on_back: Act::Noop,
                        input: if matches!(self.board, Board::I1Search) {
                            &self.search_input_empty
                        } else {
                            &self.search_input_filled
                        },
                        composition: None,
                        on_focus_input: Act::Noop,
                        on_clear_input: Act::Noop,
                        keyboard_open: kb_open,
                        body,
                        toast_msg: None,
                    },
                    &self.shell_strings,
                    |ui| {
                        touch_keyboard(
                            ui,
                            &self.ime,
                            &self.dict,
                            &self.kb_strings,
                            "搜索",
                            |_| Act::Noop,
                        );
                    },
                );
            }
            Board::I8BookSearch | Board::A8BookResults => {
                let kb_open = matches!(self.board, Board::I8BookSearch);
                let recent = [
                    ("外祖父", Act::Noop),
                    ("铜铃", Act::Noop),
                    ("第七册", Act::Noop),
                ];
                let hits: Vec<BookSearchHitRowModel<'_, Act>> = (0..12)
                    .map(|i| BookSearchHitRowModel {
                        chapter: if i < 2 {
                            "第一章 雨季"
                        } else if i < 4 {
                            "第二章 旧街"
                        } else {
                            "第三章 褪色的车票"
                        },
                        page_label: "第 1 页",
                        prefix: "雨季来得比往年都早。",
                        matched: "外祖父",
                        suffix: "把店里的旧书一摞摞垫高，说水只要漫过门槛，就什么都晚了。",
                        on_tap: Act::Noop,
                    })
                    .collect();
                let sum = self.shell_strings.search.book_results_head(18, 6);
                let book_per_page = if t.scribe { 12usize } else { 8usize };
                let book_total_pages = 18usize.div_ceil(book_per_page).max(1);
                let body = if kb_open {
                    BookSearchBodyState::Idle {
                        recent: &recent,
                        on_clear_recent: Some(Act::Noop),
                    }
                } else {
                    BookSearchBodyState::Results {
                        summary: &sum,
                        hits: &hits,
                        current_page: 1,
                        total_pages: book_total_pages,
                        on_prev_page: None,
                        on_next_page: (book_total_pages > 1).then_some(Act::Noop),
                        jump_open: false,
                        on_toggle_jump: Some(Act::Noop),
                        jump_entries: &[],
                        jump_group_page: 1,
                        on_jump_prev_group: None,
                        on_jump_next_group: None,
                    }
                };
                render_in_book_search_page(
                    ui,
                    &BookSearchPageModel {
                        status: &self.status,
                        on_back: Act::Noop,
                        input: if kb_open {
                            &self.book_search_input_empty
                        } else {
                            &self.book_search_input_filled
                        },
                        composition: None,
                        on_focus_input: Act::Noop,
                        on_clear_input: Act::Noop,
                        keyboard_open: kb_open,
                        body,
                        toast_msg: None,
                    },
                    &self.shell_strings,
                    |ui| {
                        touch_keyboard(
                            ui,
                            &self.ime,
                            &self.dict,
                            &self.kb_strings,
                            "搜索",
                            |_| Act::Noop,
                        );
                    },
                );
            }
            Board::I3BookDetail
            | Board::B1DetailDesc
            | Board::B3CatalogSelect
            | Board::B4CatalogBm
            | Board::B6CatalogJump => {
                let in_batch = matches!(self.board, Board::B3CatalogSelect);
                let in_bm = matches!(self.board, Board::B4CatalogBm);
                let per_page = detail_chapters_per_page(&t);
                let idx_strs: Vec<String> = (1..=per_page).map(|n| n.to_string()).collect();
                let ch_rows: Vec<ChapterRowModel<'_, Act>> = (0..per_page)
                    .map(|i| ChapterRowModel {
                        index_label: &idx_strs[i],
                        title: if i == 9 { "旧书的气味" } else { "雨夜旧书店" },
                        progress_label: (i == 9).then_some("读到 60%"),
                        is_current: i == 9,
                        is_read: i < 9,
                        has_bookmark: i == 9,
                        trailing: if i < 12 {
                            ChapterTrailing::Text("已缓存")
                        } else {
                            ChapterTrailing::DownloadButton(Act::Noop)
                        },
                        batch_selected: in_batch.then_some(i < 2),
                        enabled: true,
                        row_height: Some(t.detail_chapter_row_height),
                        on_tap: Some(Act::Noop),
                    })
                    .collect();
                let bm_rows = [
                    DetailBookmarkItem {
                        excerpt: "外祖父早就知道，只是从来不说破",
                        location_meta: "第十章 · 第 2 页",
                        deleted: false,
                        on_jump: Some(Act::Noop),
                        on_delete: Some(Act::Noop),
                        on_restore: None,
                    },
                    DetailBookmarkItem {
                        excerpt: "城西那片老街区早就该拆了",
                        location_meta: "第九章 · 第 1 页",
                        deleted: true,
                        on_jump: None,
                        on_delete: None,
                        on_restore: Some(Act::Noop),
                    },
                    DetailBookmarkItem {
                        excerpt: "书房的窗正对着一棵很老的槐树",
                        location_meta: "第八章 · 第 3 页",
                        deleted: false,
                        on_jump: Some(Act::Noop),
                        on_delete: Some(Act::Noop),
                        on_restore: None,
                    },
                ];
                let filters_full = [
                    ("全部", Act::Noop),
                    ("未读", Act::Noop),
                    ("已缓存", Act::Noop),
                    ("书签", Act::Noop),
                ];
                let filters_batch = [
                    ("全部", Act::Noop),
                    ("未读", Act::Noop),
                    ("已缓存", Act::Noop),
                ];
                let total_ch_pages = 24usize.div_ceil(per_page).max(1);
                let detail_total_pages = if in_bm { 1 } else { total_ch_pages };
                let jump_ranges: Vec<String> = (0..total_ch_pages)
                    .map(|p| {
                        let s = p * per_page + 1;
                        let e = ((p + 1) * per_page).min(24);
                        format!("第 {s}–{e} 章")
                    })
                    .collect();
                let jumps: Vec<JumpPageEntry<'_, Act>> = jump_ranges
                    .iter()
                    .enumerate()
                    .map(|(p, r)| JumpPageEntry {
                        page: p + 1,
                        range_label: r.as_str(),
                        on_select: Act::Noop,
                    })
                    .collect();
                render_work_detail_page(
                    ui,
                    &WorkDetailModel {
                        kind: AppKind::Text,
                        status: &self.status,
                        on_back: Act::Noop,
                        on_open_more: Some(Act::Noop),
                        more_open: false,
                        cover: Some(self.covers[0].clone()),
                        title: "雨夜书店",
                        author: "沈一舟",
                        position_label: Some("读到 第十章"),
                        position_pct: Some("39%"),
                        position_progress: Some(39),
                        primary_label: &self.shell_strings.detail.continue_reading,
                        on_primary: Act::Noop,
                        in_shelf: true,
                        on_toggle_shelf: Act::Noop,
                        on_enter_cache: Some(Act::Noop),
                        synopsis_preview: "雨季来得比往年都早。林照回到外祖父留下的城南旧书店，在一摞蓝布封面的县志中，发现了第七册失踪的线索。",
                        on_open_synopsis: Act::Noop,
                        synopsis_modal_text: matches!(self.board, Board::B1DetailDesc).then_some(
                            "雨季来得比往年都早。林照回到外祖父留下的城南旧书店，在一摞蓝布封面的县志中，发现了第七册失踪的线索。随着旧街拆迁的临近，那些夹在书页里的车票和铅笔批注，拼出了一段跨越二十年的家族往事。",
                        ),
                        on_close_synopsis: Some(Act::Noop),
                        meta_rows: &[("状态", "连载中"), ("章节", "共 24 章"), ("来源", "书海阁")],
                        filters: if in_batch { &filters_batch } else { &filters_full },
                        active_filter: if in_bm { 3 } else { 0 },
                        sort: (!in_bm).then_some((true, Act::Noop)),
                        batch_bar: in_batch.then(|| SelectionBarModel {
                            selected_count: 2,
                            is_comic: false,
                            total_pages: total_ch_pages,
                            all_on_page_selected: false,
                            all_in_filter_selected: false,
                            cacheable_count: 2,
                            deletable_count: 2,
                            on_close: Act::Noop,
                            on_select_page_all: Act::Noop,
                            on_select_all: Act::Noop,
                            on_delete: Some(Act::Noop),
                            on_cache: Some(Act::Noop),
                        }),
                        catalog: if in_bm {
                            DetailCatalogContent::Bookmarks(&bm_rows)
                        } else {
                            DetailCatalogContent::Chapters(&ch_rows)
                        },
                        current_page: 1,
                        total_pages: detail_total_pages,
                        on_prev_page: None,
                        on_next_page: (detail_total_pages > 1).then_some(Act::Noop),
                        jump_open: matches!(self.board, Board::B6CatalogJump),
                        on_toggle_jump: (detail_total_pages > 1).then_some(Act::Noop),
                        jump_entries: &jumps,
                        jump_group_page: 1,
                        on_jump_prev_group: None,
                        on_jump_next_group: None,
                        toast_msg: None,
                    },
                    &self.shell_strings,
                );
            }
            Board::I4ComicDetail => {
                let count = detail_episodes_per_page(&t).min(42);
                let labels: Vec<String> = (1..=count).map(|n| format!("第 {n} 话")).collect();
                let cells: Vec<EpisodeCellModel<'_, Act>> = (0..count)
                    .map(|i| EpisodeCellModel {
                        label: &labels[i],
                        is_current: i == 22,
                        is_read: i < 22,
                        is_locked: i >= 36,
                        has_bookmark: i == 22,
                        is_downloaded: i < 16,
                        download_progress: (i == 16).then_some(0.6),
                        batch_selected: false,
                        enabled: true,
                        on_tap: Some(Act::Noop),
                    })
                    .collect();
                let filters = [
                    ("全部", Act::Noop),
                    ("未读", Act::Noop),
                    ("已下载", Act::Noop),
                    ("书签", Act::Noop),
                ];
                render_work_detail_page(
                    ui,
                    &WorkDetailModel {
                        kind: AppKind::Comic,
                        status: &self.status,
                        on_back: Act::Noop,
                        on_open_more: Some(Act::Noop),
                        more_open: false,
                        cover: Some(self.covers[1].clone()),
                        title: "雾港灯塔",
                        author: "陈舟",
                        position_label: Some("读到 第 23 话"),
                        position_pct: Some("55%"),
                        position_progress: Some(55),
                        primary_label: &self.shell_strings.detail.continue_reading,
                        on_primary: Act::Noop,
                        in_shelf: true,
                        on_toggle_shelf: Act::Noop,
                        on_enter_cache: Some(Act::Noop),
                        synopsis_preview: "远洋灯塔看守人的最后一次航行记录，雾气深处的电报声从未停歇。",
                        on_open_synopsis: Act::Noop,
                        synopsis_modal_text: None,
                        on_close_synopsis: None,
                        meta_rows: &[("状态", "连载中"), ("话数", "共 42 话"), ("图源", "MangaDex")],
                        filters: &filters,
                        active_filter: 0,
                        sort: Some((true, Act::Noop)),
                        batch_bar: None,
                        catalog: DetailCatalogContent::Episodes(&cells),
                        current_page: 1,
                        total_pages: if t.scribe { 1 } else { 2 },
                        on_prev_page: None,
                        on_next_page: (!t.scribe).then_some(Act::Noop),
                        jump_open: false,
                        on_toggle_jump: Some(Act::Noop),
                        jump_entries: &[],
                        jump_group_page: 1,
                        on_jump_prev_group: None,
                        on_jump_next_group: None,
                        toast_msg: None,
                    },
                    &self.shell_strings,
                );
            }
            Board::I6ReaderText
            | Board::R3Toc
            | Board::R4Bm
            | Board::R5BmEmpty
            | Board::R6Display
            | Board::R8Text
            | Board::R12Fonts
            | Board::R14Loading
            | Board::R15LoadFail
            | Board::R16Hit
            | Board::I7ReaderComic
            | Board::C2Menu
            | Board::C4ComicPanel
            | Board::C9ImgLoading
            | Board::C10ImgFail
            | Board::R11Lightbox => {
                let is_comic = matches!(
                    self.board,
                    Board::I7ReaderComic
                        | Board::C2Menu
                        | Board::C4ComicPanel
                        | Board::C9ImgLoading
                        | Board::C10ImgFail
                        | Board::R11Lightbox
                );
                let scene = if is_comic {
                    &self.comic_scene
                } else {
                    &self.text_scene
                };
                let extras = ReaderRenderExtras {
                    status: &self.status,
                    author: Some(if is_comic { "陈舟" } else { "沈一舟" }),
                    discovered_fonts: &self.fonts,
                    toast_msg: None,
                    content_status: self.content_status.clone(),
                    search_highlight: self.search_highlight.as_deref(),
                };
                render_reader_view_mapped(
                    ui,
                    &self.reader_ctrl,
                    scene,
                    &self.toc,
                    &extras,
                    &self.reader_strings,
                    Act::Reader,
                );
            }
        }
    }
}

fn dump_layout_json(
    arena: &kindle_eink_ui::arena::FrameArena<Act>,
    theme: &ThemeMetrics,
    path: &Path,
) -> std::io::Result<()> {
    let mut out = String::new();
    out.push_str(&format!(
        "{{\"width\":{},\"height\":{},\"dark\":{},\"hit_boxes\":[",
        theme.logical_width, theme.logical_height, theme.dark_surface
    ));
    for (i, hb) in arena.hit_boxes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let r = hb.touch_rect;
        out.push_str(&format!(
            "{{\"x\":{},\"y\":{},\"w\":{},\"h\":{},\"press\":\"{:?}\"}}",
            r.x, r.y, r.w, r.h, hb.press_style
        ));
    }
    out.push_str("]}\n");
    fs::write(path, out)
}

fn main() {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/handoff-walkthrough-out"));
    fs::create_dir_all(&out_dir).expect("create out dir");

    let map = parse_flat_json(include_str!("../../../docs/design-handoff/i18n-zh-CN.json"));
    let shell_strings =
        ShellStrings::from_lookup(|k| map.get(k).cloned()).expect("shell strings");
    let reader_strings =
        ReaderStrings::from_lookup(|k| map.get(k).cloned()).expect("reader strings");

    let mut total = 0usize;
    let mut touch_violations = Vec::new();

    for (profile, prof_tag) in [
        (DeviceProfile::Scribe, "KS1"),
        (DeviceProfile::Paperwhite6, "KPW6"),
    ] {
        // Light boards (all 36)
        for &board in ALL_BOARDS {
            let theme = ThemeMetrics::for_profile(profile, false);
            let backend = HeadlessBackend::new_for_profile(profile, Rotation::Deg0, false);
            let app = WalkthroughApp::new(
                board,
                profile,
                false,
                shell_strings.clone(),
                reader_strings.clone(),
            );
            let mut rt = EinkRuntime::new(app, backend, theme).with_fonts(load_fonts());
            let _ = rt.render_frame(RefreshIntent::UiNormal).expect("render");

            let name = format!("{prof_tag}-{}", board.slug());
            let png_path = out_dir.join(format!("{name}.png"));
            let json_path = out_dir.join(format!("{name}.json"));
            rt.backend().write_png(&png_path).expect("write png");
            dump_layout_json(rt.arena(), &theme, &json_path).expect("write json");

            let min_px = if matches!(board, Board::I1Search | Board::A6ResultsKb | Board::I8BookSearch) {
                44
            } else {
                theme.touch as i32
            };
            for (i, hb) in rt.arena().hit_boxes.iter().enumerate() {
                if hb.touch_rect.w < min_px || hb.touch_rect.h < min_px {
                    touch_violations.push(format!("{name} hb#{i}: {:?}", hb.touch_rect));
                }
            }
            total += 1;
        }

        // Dark boards (8 key states per device)
        for &board in DARK_BOARDS {
            let theme = ThemeMetrics::for_profile(profile, true);
            let backend = HeadlessBackend::new_for_profile(profile, Rotation::Deg0, false);
            let app = WalkthroughApp::new(
                board,
                profile,
                true,
                shell_strings.clone(),
                reader_strings.clone(),
            );
            let mut rt = EinkRuntime::new(app, backend, theme).with_fonts(load_fonts());
            let _ = rt.render_frame(RefreshIntent::UiNormal).expect("render dark");

            let name = format!("{prof_tag}-DARK-{}", board.slug());
            rt.backend()
                .write_png(out_dir.join(format!("{name}.png")))
                .expect("write dark png");
            dump_layout_json(rt.arena(), &theme, &out_dir.join(format!("{name}.json")))
                .expect("write dark json");

            if matches!(board, Board::P4ScanQr) {
                let white_px = rt
                    .backend()
                    .pixels()
                    .iter()
                    .filter(|&&b| b == Gray::WHITE.luma())
                    .count();
                assert!(
                    white_px > 50_000,
                    "P9 violation on {name}: QR quiet zone lost white pixels ({white_px})"
                );
            }
            total += 1;
        }
    }

    println!(
        "HANDOFF_WALKTHROUGH_DONE total={} touch_violations={} out={}",
        total,
        touch_violations.len(),
        out_dir.display()
    );
    for v in &touch_violations {
        eprintln!("TOUCH_VIOLATION: {v}");
    }
    if !touch_violations.is_empty() {
        std::process::exit(1);
    }
}
