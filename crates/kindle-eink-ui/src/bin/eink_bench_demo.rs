//! Standalone zero-Slint Kindle E-ink UI demo & benchmark binary.
//!
//! Supports two suites:
//! - `--suite bench` (default): Classic 5-stage Kindle reading benchmark
//!   (Shelf -> Reader -> Chrome ON -> Chrome OFF -> Page Turn + steady-state loop).
//! - `--suite full`: Complete production app suite exercising every `@kindle-ui`
//!   component:
//!     01_shelf          (`page_header` + `filter_chip` + `cover_card` + `bottom_nav`)
//!     02_search         (`text_input` + `touch_keyboard` + Pinyin IME)
//!     03_reader         (`TextPage` + `GrayImageRef` illustration)
//!     04_reader_chrome  (`reader_header` + `reader_toolbar`)
//!     05_frontlight     (`frontlight_panel` overlay)
//!     06_refresh_policy (`refresh_policy_panel` overlay)
//!     07_catalog        (`catalog_shell` TOC)
//!     08_popover        (`popover_menu` overlay)
//!     09_sleep          (`sleep_screen`)
//!
//! CLI flags:
//!   `--suite bench|full`    Benchmark/demo suite (default: `bench`)
//!   `--font <path>`         Optional OTF/TTF font loaded via mmap + skrifa
//!   `--profile ksc|kpw6`    Target device profile (default: `ksc`)
//!   `--out-png <dir>`       Export grayscale PNGs and RGB8 waveform heatmaps
//!   `--iterations <n>`      Number of steady-state benchmark cycles (default: 5)
//!   `--kindle-fb`           (Linux only) Automated real `/dev/fb0` EPDC benchmark

use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::Arc;
use std::time::Instant;

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::diff::{DamagePlan, DamageRegion};
use kindle_eink_ui::font::FontRegistry;
use kindle_eink_ui::headless::HeadlessBackend;
use kindle_eink_ui::i18n::KeyboardStrings;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::runtime::{AppContext, DisplayBackend, EinkApp, EinkRuntime};
use kindle_eink_ui::surface::{PhysicalSurface, Rotation, SurfaceGeometry};
use kindle_eink_ui::text_input::{AdmissionPolicy, TextInputState, text_input};
use kindle_eink_ui::theme::ThemeMetrics;
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, FontFamily, GrayImageRef, ImageFit, Justify, LayoutStyle,
    RefreshIntent, Size, SurfaceClass,
};
use kindle_eink_ui::widgets::{
    ChapterRowModel, ChapterTrailing, KeyboardAction, PopoverItem, action_button, bottom_nav,
    cell_slider, chapter_row, cover_card, page_header, pager, popover_menu, segmented_control,
    sleep_screen, tab_strip, touch_keyboard,
};
use kindle_hw::profile::DeviceProfile;
use kindle_hw::refresh::SwipeDirection;
use kindle_hw::refresh_policy::RefreshPreset;
use kindle_ime::{Dictionary, ImeController};
use kindle_text_layout::{EstimateMeasurer, LaidOutPage, LayoutConfig, paginate};

const DEMO_PINYIN_TSV: &str = "\
ni\t你\t1
hao\t好\t2
nihao\t你好\t1
san\t三\t1
ti\t体\t1
santi\t三体\t1
shu\t书\t1
";

const DEMO_READER_TEXT: &str = "\
Chapter 1: Native Kindle E-Ink Engine\n\n\
This page is paginated by kindle-text-layout and rasterized directly onto an \
8-bit grayscale framebuffer without Slint, Skia, or GPU compositing. Every \
dirty tile is hashed at 64x64 physical pixel granularity so reader overlays \
update only the header and toolbar bands while leaving body text untouched.\n\n\
Hardware EPDC waveform arbitration keeps binary touch highlights on DU and \
routes photographic illustrations through 4-pixel-aligned GC16 updates.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SuiteMode {
    Bench,
    Full,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Screen {
    Shelf,
    Search,
    Reader,
    Frontlight,
    RefreshPolicy,
    Catalog,
    Popover,
    Sleep,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SearchTarget {
    Library,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Eq, PartialEq)]
enum DemoAction {
    OpenBook(usize),
    BackToShelf,
    OpenSearch,
    ImeKey(KeyboardAction),
    ClearSearch,
    ToggleFilter(usize),
    ToggleChrome,
    OpenFrontlight,
    SetBrightness(u8),
    SetWarmth(u8),
    SetLightPreset(u8, u8),
    OpenRefreshPolicy,
    SetRefreshPreset(RefreshPreset),
    SetFullEvery(u32),
    ManualCleanFlash,
    OpenCatalog,
    SelectChapter(usize),
    OpenPopover,
    EnterSleep,
    NextPage,
    PrevPage,
    ToggleBookmark,
    Noop,
}

struct DemoApp {
    suite: SuiteMode,
    screen: Screen,
    selected_book: usize,
    chrome_visible: bool,
    bookmarked: bool,
    unread_only: bool,
    downloaded_only: bool,
    page_index: usize,
    total_pages: usize,
    brightness: u8,
    warmth: u8,
    refresh_preset: RefreshPreset,
    full_every: u32,
    current_chapter: usize,
    covers: Vec<GrayImageRef>,
    reader_pages: Vec<GrayImageRef>,
    illustration: GrayImageRef,
    text_source: Arc<str>,
    text_page: LaidOutPage,
    text_config: LayoutConfig,
    search_input: TextInputState,
    ime: ImeController<SearchTarget>,
    dict: Dictionary,
}

impl DemoApp {
    fn new(suite: SuiteMode, phys_w: u32, phys_h: u32, theme: &ThemeMetrics) -> Self {
        let covers = (0..6)
            .map(|idx| make_cover_art(240, 340, (idx as u8) + 1))
            .collect();
        let reader_pages = (0..4)
            .map(|idx| make_reader_page(phys_w, phys_h, (idx as u8) + 1))
            .collect();
        let illustration = make_cover_art(420, 220, 9);

        let text_source: Arc<str> = Arc::from(DEMO_READER_TEXT);
        let text_w = theme
            .logical_width
            .saturating_sub(u32::from(theme.margin) * 2) as f32;
        let text_h = (theme.logical_height / 2) as f32;
        let text_config = LayoutConfig {
            width: text_w.max(200.0),
            height: text_h.max(200.0),
            font_size: f32::from(theme.body_size),
            line_height_multiplier: 1.5,
            paragraph_spacing: f32::from(theme.gap_md),
            first_line_indent_em: 0.0,
            letter_spacing_em: 0.0,
            justify: true,
            ..LayoutConfig::default()
        };
        let doc = paginate(&text_source, &text_config, &EstimateMeasurer);
        let text_page = doc.pages.into_iter().next().unwrap_or(LaidOutPage {
            page_index: 0,
            byte_start: 0,
            byte_end: 0,
            lines: Vec::new(),
            block_boxes: Vec::new(),
        });

        let search_input = TextInputState::new("Search books or authors")
            .with_policy(AdmissionPolicy::search_query(64, 32));

        Self {
            suite,
            screen: Screen::Shelf,
            selected_book: 0,
            chrome_visible: false,
            bookmarked: false,
            unread_only: true,
            downloaded_only: false,
            page_index: 0,
            total_pages: 4,
            brightness: 12,
            warmth: 8,
            refresh_preset: RefreshPreset::Normal,
            full_every: 6,
            current_chapter: 1,
            covers,
            reader_pages,
            illustration,
            text_source,
            text_page,
            text_config,
            search_input,
            ime: ImeController::new(),
            dict: Dictionary::from_tsv(DEMO_PINYIN_TSV),
        }
    }
}

impl EinkApp for DemoApp {
    type Action = DemoAction;

    fn update(&mut self, action: Self::Action, ctx: &mut AppContext<Self::Action>) {
        match action {
            DemoAction::OpenBook(idx) => {
                self.selected_book = idx;
                self.screen = Screen::Reader;
                self.chrome_visible = false;
                self.page_index = 0;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::BackToShelf => {
                self.screen = Screen::Shelf;
                self.chrome_visible = false;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::OpenSearch => {
                self.screen = Screen::Search;
                self.search_input
                    .open_ime(&mut self.ime, SearchTarget::Library, "Search Library", false);
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::ImeKey(ka) => {
                let _ = self.search_input.apply_ime_action(&mut self.ime, &self.dict, &ka);
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::ClearSearch => {
                self.search_input.clear();
                self.ime.input.clear();
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::ToggleFilter(idx) => {
                if idx == 0 {
                    self.unread_only = !self.unread_only;
                } else {
                    self.downloaded_only = !self.downloaded_only;
                }
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::ToggleChrome => {
                self.screen = Screen::Reader;
                self.chrome_visible = !self.chrome_visible;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::OpenFrontlight => {
                self.screen = Screen::Frontlight;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::SetBrightness(b) => {
                self.brightness = b;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::SetWarmth(w) => {
                self.warmth = w;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::SetLightPreset(b, w) => {
                self.brightness = b;
                self.warmth = w;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::OpenRefreshPolicy => {
                self.screen = Screen::RefreshPolicy;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::SetRefreshPreset(p) => {
                self.refresh_preset = p;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::SetFullEvery(n) => {
                self.full_every = n;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::ManualCleanFlash => {
                ctx.request_refresh(RefreshIntent::CleanFlash);
            }
            DemoAction::OpenCatalog => {
                self.screen = Screen::Catalog;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::SelectChapter(ch) => {
                self.current_chapter = ch;
                self.screen = Screen::Reader;
                self.chrome_visible = false;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::OpenPopover => {
                self.screen = Screen::Popover;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::EnterSleep => {
                self.screen = Screen::Sleep;
                ctx.request_refresh(RefreshIntent::CleanFlash);
            }
            DemoAction::NextPage => {
                self.page_index = (self.page_index + 1) % self.total_pages;
                ctx.request_refresh(RefreshIntent::PageTurn {
                    swipe: Some(SwipeDirection::Left),
                });
            }
            DemoAction::PrevPage => {
                self.page_index = (self.page_index + self.total_pages - 1) % self.total_pages;
                ctx.request_refresh(RefreshIntent::PageTurn {
                    swipe: Some(SwipeDirection::Right),
                });
            }
            DemoAction::ToggleBookmark => {
                self.bookmarked = !self.bookmarked;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::Noop => {}
        }
    }

    fn view(&self, ui: &mut Ui<'_, Self::Action>) {
        let t = *ui.theme();
        match self.screen {
            Screen::Shelf => {
                let cols = if t.scribe { 3 } else { 2 };
                ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
                    page_header(
                        ui,
                        "Kindle Library",
                        Some((IconId::List, DemoAction::Noop)),
                        Some((IconId::Search, DemoAction::OpenSearch)),
                    );
                    if self.suite == SuiteMode::Full {
                        let active_filter = if self.unread_only {
                            1
                        } else if self.downloaded_only {
                            2
                        } else {
                            0
                        };
                        tab_strip(
                            ui,
                            &[
                                ("All", DemoAction::BackToShelf),
                                ("Unread", DemoAction::ToggleFilter(0)),
                                ("Downloaded", DemoAction::ToggleFilter(1)),
                            ],
                            active_filter,
                        );
                    }
                    ui.grid(
                        cols,
                        LayoutStyle::fill()
                            .with_padding(Edges::all(t.margin))
                            .with_gap(t.gap_md),
                        |ui| {
                            let titles = [
                                "Three-Body Problem",
                                "Dune",
                                "Vagabond Vol. 1",
                                "Foundation",
                                "Kaguya-sama",
                                "Kindle E-Ink Guide",
                            ];
                            for (idx, title) in titles.iter().enumerate() {
                                let cover = self.covers.get(idx).cloned();
                                let prog = format!("{}%", (idx + 1) * 14);
                                cover_card(
                                    ui,
                                    title,
                                    Some("Offline Edition"),
                                    cover,
                                    Some(&prog),
                                    DemoAction::OpenBook(idx),
                                    None,
                                );
                            }
                        },
                    );
                    if self.suite == SuiteMode::Full {
                        bottom_nav(
                            ui,
                            &[
                                (IconId::Book, "Shelf", DemoAction::BackToShelf),
                                (IconId::Search, "Search", DemoAction::OpenSearch),
                                (IconId::Light, "Light", DemoAction::OpenFrontlight),
                                (IconId::Settings, "Refresh", DemoAction::OpenRefreshPolicy),
                            ],
                            0,
                        );
                    } else {
                        pager(
                            ui,
                            &kindle_eink_ui::widgets::PagerModel {
                                current_page: 1,
                                total_pages: 3,
                                jump_open: false,
                                on_prev: None,
                                on_open_jump: None,
                                on_next: Some(DemoAction::Noop),
                            },
                        );
                    }
                });
            }
            Screen::Search => {
                let kb_strings = KeyboardStrings {
                    mode_zh: "中".to_owned(),
                    mode_en: "EN".to_owned(),
                    mode_num: "123".to_owned(),
                    mode_abc: "ABC".to_owned(),
                    space_pinyin: "拼音".to_owned(),
                    space_en: "Space".to_owned(),
                };
                ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
                    page_header(
                        ui,
                        "Search Library",
                        Some((IconId::Back, DemoAction::BackToShelf)),
                        None,
                    );
                    ui.vstack(
                        LayoutStyle::fill()
                            .with_padding(Edges::all(t.margin))
                            .with_gap(t.gap_md)
                            .with_justify(Justify::SpaceBetween),
                        |ui| {
                            text_input(
                                ui,
                                &self.search_input,
                                Some(&self.ime.input.composition),
                                Some(IconId::Search),
                                DemoAction::OpenSearch,
                                Some(DemoAction::ClearSearch),
                            );
                            ui.spacer(Size::Fixed(1), Size::Flex(1));
                            touch_keyboard(
                                ui,
                                &self.ime,
                                &self.dict,
                                &kb_strings,
                                "Search",
                                DemoAction::ImeKey,
                            );
                        },
                    );
                });
            }
            Screen::Reader => {
                let book_title = format!("Book #{}: Native E-Ink", self.selected_book + 1);
                let _page_label = format!("{} / {}", self.page_index + 1, self.total_pages);

                ui.zstack(LayoutStyle::fill(), |ui| {
                    if self.suite == SuiteMode::Full {
                        ui.panel(
                            LayoutStyle::fill()
                                .with_padding(Edges::all(t.margin))
                                .with_gap(t.gap_md),
                            BoxStyle::solid(t.palette.paper),
                            |ui| {
                                ui.text_page(
                                    Arc::clone(&self.text_source),
                                    self.text_page.clone(),
                                    self.text_config,
                                    FontFamily::Serif,
                                    t.palette.ink,
                                    Some(t.palette.paper),
                                    LayoutStyle::fill(),
                                );
                                ui.image(
                                    self.illustration.clone(),
                                    ImageFit::Contain,
                                    LayoutStyle::fill_width().with_height(Size::Fixed(240)),
                                );
                            },
                        );
                    } else {
                        let page_img =
                            self.reader_pages[self.page_index % self.reader_pages.len()].clone();
                        ui.image(page_img, ImageFit::Stretch, LayoutStyle::fill());
                    }

                    if self.chrome_visible {
                        ui.vstack(
                            LayoutStyle::fill().with_justify(Justify::SpaceBetween),
                            |ui| {
                                page_header(
                                    ui,
                                    &book_title,
                                    Some((IconId::Back, DemoAction::BackToShelf)),
                                    Some((IconId::Bookmark, DemoAction::ToggleBookmark)),
                                );
                                ui.spacer(Size::Fixed(1), Size::Flex(1));
                                bottom_nav(
                                    ui,
                                    &[
                                        (IconId::Toc, "TOC", DemoAction::OpenCatalog),
                                        (IconId::Light, "Display", DemoAction::OpenFrontlight),
                                        (IconId::Sliders, "Text", DemoAction::OpenRefreshPolicy),
                                    ],
                                    0,
                                );
                            },
                        );
                    }
                });
            }
            Screen::Frontlight => {
                ui.panel(
                    LayoutStyle::fill()
                        .with_padding(Edges::all(t.margin))
                        .with_gap(t.gap_md)
                        .with_justify(Justify::End),
                    BoxStyle::solid(t.palette.paper),
                    |ui| {
                        cell_slider(ui, self.brightness, true, DemoAction::SetBrightness);
                        cell_slider(ui, self.warmth, true, DemoAction::SetWarmth);
                        action_button(
                            ui,
                            "Close",
                            None,
                            false,
                            true,
                            Some(DemoAction::OpenBook(self.selected_book)),
                        );
                    },
                );
            }
            Screen::RefreshPolicy => {
                let preset_idx = match self.refresh_preset {
                    RefreshPreset::HighQuality => 0,
                    RefreshPreset::Normal => 1,
                    RefreshPreset::Fast => 2,
                    RefreshPreset::KindleSwipe => 3,
                };
                ui.panel(
                    LayoutStyle::fill()
                        .with_padding(Edges::all(t.margin))
                        .with_gap(t.gap_md)
                        .with_justify(Justify::End),
                    BoxStyle::solid(t.palette.paper),
                    |ui| {
                        segmented_control(
                            ui,
                            &[
                                ("Quality", DemoAction::SetRefreshPreset(RefreshPreset::HighQuality)),
                                ("Balanced", DemoAction::SetRefreshPreset(RefreshPreset::Normal)),
                                ("Fast", DemoAction::SetRefreshPreset(RefreshPreset::Fast)),
                                ("Kindle", DemoAction::SetRefreshPreset(RefreshPreset::KindleSwipe)),
                            ],
                            preset_idx,
                        );
                        action_button(
                            ui,
                            "Full Refresh",
                            Some(IconId::Refresh),
                            true,
                            true,
                            Some(DemoAction::ManualCleanFlash),
                        );
                    },
                );
            }
            Screen::Catalog => {
                ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
                    page_header(
                        ui,
                        "Table of Contents",
                        Some((IconId::Back, DemoAction::OpenBook(self.selected_book))),
                        None,
                    );
                    let rows = [
                        ("1", "Chapter 1: Silent Spring", "p. 1"),
                        ("2", "Chapter 2: Three-Body", "p. 28"),
                        ("3", "Chapter 3: The Shooter", "p. 64"),
                        ("4", "Chapter 4: Red Coast", "p. 102"),
                    ];
                    ui.vstack(
                        LayoutStyle::fill().with_padding(Edges::vh(0, t.margin)),
                        |ui| {
                            for (idx, (num, title, meta)) in rows.iter().enumerate() {
                                chapter_row(
                                    ui,
                                    &ChapterRowModel {
                                        index_label: num,
                                        title,
                                        progress_label: None,
                                        is_current: self.current_chapter == idx,
                                        is_read: idx < self.current_chapter,
                                        has_bookmark: false,
                                        trailing: ChapterTrailing::Text(meta),
                                        batch_selected: None,
                                        enabled: true,
                                        row_height: None,
                                        on_tap: Some(DemoAction::SelectChapter(idx)),
                                    },
                                );
                            }
                            pager(
                                ui,
                                &kindle_eink_ui::widgets::PagerModel {
                                    current_page: 1,
                                    total_pages: 4,
                                    jump_open: false,
                                    on_prev: None,
                                    on_open_jump: None,
                                    on_next: Some(DemoAction::Noop),
                                },
                            );
                        },
                    );
                });
            }
            Screen::Popover => {
                ui.zstack(LayoutStyle::fill(), |ui| {
                    ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
                        page_header(
                            ui,
                            "Reader View",
                            Some((IconId::Back, DemoAction::BackToShelf)),
                            Some((IconId::More, DemoAction::OpenPopover)),
                        );
                    });
                    ui.vstack(
                        LayoutStyle::fill()
                            .with_padding(Edges::new(t.header_height + 8, t.margin, 0, t.margin))
                            .with_align(Align::End),
                        |ui| {
                            popover_menu(
                                ui,
                                Some("More Actions"),
                                &[
                                    PopoverItem::new("Frontlight", DemoAction::OpenFrontlight)
                                        .with_icon(IconId::Light),
                                    PopoverItem::new("Refresh Policy", DemoAction::OpenRefreshPolicy)
                                        .with_icon(IconId::Refresh),
                                    PopoverItem::new("Table of Contents", DemoAction::OpenCatalog)
                                        .with_icon(IconId::Toc)
                                        .with_selected(true),
                                    PopoverItem::new("Sleep Cover", DemoAction::EnterSleep)
                                        .with_icon(IconId::Power),
                                ],
                            );
                        },
                    );
                });
            }
            Screen::Sleep => {
                sleep_screen(
                    ui,
                    "Three-Body Problem",
                    Some("Sleeping"),
                    Some("Press power button to resume"),
                    self.covers.first().cloned(),
                );
            }
        }
    }
}

/// Thin timing wrapper measuring exact EPDC `present()` latency separately from
/// CPU layout + tile-diff + rasterization latency.
struct TimedBackend<B> {
    inner: B,
    last_present_us: u128,
}

impl<B> TimedBackend<B> {
    fn new(inner: B) -> Self {
        Self {
            inner,
            last_present_us: 0,
        }
    }
}

impl<B: DisplayBackend> DisplayBackend for TimedBackend<B> {
    fn geometry(&self) -> SurfaceGeometry {
        self.inner.geometry()
    }

    fn surface_mut(&mut self) -> PhysicalSurface<'_> {
        self.inner.surface_mut()
    }

    fn present(&mut self, plan: &DamagePlan) -> io::Result<()> {
        let t0 = Instant::now();
        let res = self.inner.present(plan);
        self.last_present_us = t0.elapsed().as_micros();
        res
    }

    fn present_direct_region(&mut self, region: &DamageRegion) -> io::Result<()> {
        let t0 = Instant::now();
        let res = self.inner.present_direct_region(region);
        self.last_present_us = t0.elapsed().as_micros();
        res
    }

    fn wait_for_complete(&mut self) -> io::Result<()> {
        self.inner.wait_for_complete()
    }

    fn set_rotation(&mut self, rotation: Rotation) {
        self.inner.set_rotation(rotation);
    }

    fn set_inverted_gray8(&mut self, inverted: bool) {
        self.inner.set_inverted_gray8(inverted);
    }
}

fn make_cover_art(w: u32, h: u32, seed: u8) -> GrayImageRef {
    let mut buf = vec![0u8; (w as usize) * (h as usize)];
    for y in 0..h {
        let row = (y as usize) * (w as usize);
        for x in 0..w {
            let stripe = ((x / 16 + y / 16 + u32::from(seed) * 3) % 8) as u8;
            let border = x < 8 || y < 8 || x + 8 >= w || y + 8 >= h;
            buf[row + (x as usize)] = if border { 48 } else { 90 + stripe * 20 };
        }
    }
    GrayImageRef::from_vec(buf, w, h, u64::from(seed), SurfaceClass::PhotoRaw)
}

fn make_reader_page(w: u32, h: u32, seed: u8) -> GrayImageRef {
    let mut buf = vec![245u8; (w as usize) * (h as usize)];
    let margin = w / 12;
    let panel_h = (h - margin * 3) / 2;
    for y in 0..h {
        let row = (y as usize) * (w as usize);
        for x in 0..w {
            let in_top = x >= margin && x < w - margin && y >= margin && y < margin + panel_h;
            let in_bot = x >= margin
                && x < w - margin
                && y >= margin * 2 + panel_h
                && y < margin * 2 + panel_h * 2;
            if in_top || in_bot {
                let tone = 80 + (((x / 12 + y / 12 + u32::from(seed) * 19) * 17) % 140) as u8;
                buf[row + (x as usize)] = tone;
            }
        }
    }
    GrayImageRef::from_vec(buf, w, h, u64::from(seed) + 100, SurfaceClass::PhotoRaw)
}

struct CliArgs {
    suite: SuiteMode,
    font_path: Option<PathBuf>,
    profile: DeviceProfile,
    out_png_dir: Option<PathBuf>,
    iterations: usize,
    kindle_fb: bool,
}

fn parse_args() -> CliArgs {
    let mut args = env::args().skip(1);
    let mut suite = SuiteMode::Bench;
    let mut font_path = None;
    let mut profile = DeviceProfile::Scribe;
    let mut out_png_dir = None;
    let mut iterations = 5usize;
    let mut kindle_fb = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--suite" => {
                let raw = args.next().unwrap_or_default();
                suite = match raw.to_ascii_lowercase().as_str() {
                    "bench" | "default" => SuiteMode::Bench,
                    "full" => SuiteMode::Full,
                    other => {
                        eprintln!("Unknown suite '{other}' (expected 'bench' or 'full')");
                        process::exit(2);
                    }
                };
            }
            "--font" => {
                font_path = args.next().map(PathBuf::from);
            }
            "--profile" => {
                let raw = args.next().unwrap_or_default();
                profile = match raw.to_ascii_lowercase().as_str() {
                    "ksc" | "scribe" => DeviceProfile::Scribe,
                    "kpw6" | "pw6" | "paperwhite6" => DeviceProfile::Paperwhite6,
                    other => {
                        eprintln!("Unknown profile '{other}' (expected 'ksc' or 'kpw6')");
                        process::exit(2);
                    }
                };
            }
            "--out-png" => {
                out_png_dir = args.next().map(PathBuf::from);
            }
            "--iterations" => {
                if let Some(val) = args.next()
                    && let Ok(n) = val.parse::<usize>()
                {
                    iterations = n.max(1);
                }
            }
            "--kindle-fb" => {
                kindle_fb = true;
            }
            "--help" | "-h" => {
                println!(
                    "Usage: eink_bench_demo [--suite bench|full] [--font <path>] [--profile ksc|kpw6] [--out-png <dir>] [--iterations <n>] [--kindle-fb]"
                );
                process::exit(0);
            }
            other => {
                eprintln!("Unknown argument: {other}");
                process::exit(2);
            }
        }
    }

    CliArgs {
        suite,
        font_path,
        profile,
        out_png_dir,
        iterations,
        kindle_fb,
    }
}

fn export_headless_stage(backend: &HeadlessBackend, dir: &Path, name: &str) {
    backend
        .write_png(dir.join(format!("{name}.png")))
        .expect("write grayscale png");
    backend
        .export_waveform_heatmap_png(dir.join(format!("{name}_heatmap.png")))
        .expect("write heatmap png");
}

struct StageTiming {
    name: &'static str,
    render_us: u128,
    submit_us: u128,
    wait_us: u128,
    plan: DamagePlan,
}

fn run_step<B: DisplayBackend>(
    rt: &mut EinkRuntime<DemoApp, TimedBackend<B>>,
    name: &'static str,
    action: Option<DemoAction>,
) -> StageTiming {
    rt.backend_mut().last_present_us = 0;
    let t0 = Instant::now();
    let plan = match action {
        Some(act) => rt.dispatch(act).expect("dispatch stage"),
        None => rt.render_frame(RefreshIntent::Auto).expect("render initial"),
    };
    let total_us = t0.elapsed().as_micros();
    let submit_us = rt.backend().last_present_us;
    let render_us = total_us.saturating_sub(submit_us);
    let t_wait = Instant::now();
    rt.backend_mut()
        .wait_for_complete()
        .expect("wait_for_complete");
    let wait_us = t_wait.elapsed().as_micros();
    StageTiming {
        name,
        render_us,
        submit_us,
        wait_us,
        plan,
    }
}

fn format_plan_waveforms(plan: &DamagePlan) -> String {
    let regions = plan.active_regions();
    if regions.is_empty() {
        return format!("{:?}", plan.waveform);
    }
    let first = (regions[0].waveform, regions[0].flashing);
    let uniform = regions
        .iter()
        .all(|r| (r.waveform, r.flashing) == first);
    if uniform {
        format!(
            "{:?}{}",
            plan.waveform,
            if plan.flashing { " [FLASH]" } else { "" }
        )
    } else {
        let parts: Vec<String> = regions
            .iter()
            .map(|r| {
                if r.flashing {
                    format!("{:?}*", r.waveform)
                } else {
                    format!("{:?}", r.waveform)
                }
            })
            .collect();
        format!("[{}]", parts.join(", "))
    }
}

fn print_stage(t: &StageTiming, phys_w: u32, phys_h: u32, show_epdc: bool) {
    let wf = format_plan_waveforms(&t.plan);
    if show_epdc {
        println!(
            "  {:18} render={:6.2} ms | epdc_submit={:5.2} ms | wait_complete={:6.2} ms | regions={} | dirty={:5.1}% | {}",
            format!("{}:", t.name),
            (t.render_us as f64) / 1000.0,
            (t.submit_us as f64) / 1000.0,
            (t.wait_us as f64) / 1000.0,
            t.plan.region_count,
            t.plan.dirty_ratio(phys_w, phys_h) * 100.0,
            wf,
        );
    } else {
        println!(
            "  {:18} {:6} us | regions={} | dirty={:5.1}% | {}",
            format!("{}:", t.name),
            t.render_us + t.submit_us,
            t.plan.region_count,
            t.plan.dirty_ratio(phys_w, phys_h) * 100.0,
            wf,
        );
    }
}

fn run_suite<B: DisplayBackend>(
    rt: &mut EinkRuntime<DemoApp, TimedBackend<B>>,
    cli: &CliArgs,
    phys_w: u32,
    phys_h: u32,
    show_epdc: bool,
    mut on_stage: impl FnMut(&TimedBackend<B>, &str),
) {
    let stages: Vec<(&'static str, Option<DemoAction>)> = match cli.suite {
        SuiteMode::Bench => vec![
            ("01_shelf", None),
            ("02_reader", Some(DemoAction::OpenBook(0))),
            ("03_chrome_on", Some(DemoAction::ToggleChrome)),
            ("04_chrome_off", Some(DemoAction::ToggleChrome)),
            ("05_page_turn", Some(DemoAction::NextPage)),
        ],
        SuiteMode::Full => vec![
            ("01_shelf", None),
            ("02_search_open", Some(DemoAction::OpenSearch)),
            ("02_search_n", Some(DemoAction::ImeKey(KeyboardAction::Char('n')))),
            ("02_search_i", Some(DemoAction::ImeKey(KeyboardAction::Char('i')))),
            (
                "02_search_pick",
                Some(DemoAction::ImeKey(KeyboardAction::PickCandidate(
                    "你".to_owned(),
                ))),
            ),
            ("03_reader", Some(DemoAction::OpenBook(0))),
            ("04_reader_chrome", Some(DemoAction::ToggleChrome)),
            ("05_frontlight", Some(DemoAction::OpenFrontlight)),
            ("06_refresh_policy", Some(DemoAction::OpenRefreshPolicy)),
            ("07_catalog", Some(DemoAction::OpenCatalog)),
            ("08_popover", Some(DemoAction::OpenPopover)),
            ("09_sleep", Some(DemoAction::EnterSleep)),
        ],
    };

    for (name, action) in stages {
        let timing = run_step(rt, name, action);
        print_stage(&timing, phys_w, phys_h, show_epdc);
        on_stage(rt.backend(), name);
    }

    if cli.suite == SuiteMode::Bench {
        let mut total_chrome_us = 0u128;
        let mut total_turn_us = 0u128;
        for _ in 0..cli.iterations {
            let s1 = Instant::now();
            let _ = rt.dispatch(DemoAction::ToggleChrome).expect("bench chrome on");
            let _ = rt.backend_mut().wait_for_complete();
            let _ = rt.dispatch(DemoAction::ToggleChrome).expect("bench chrome off");
            let _ = rt.backend_mut().wait_for_complete();
            total_chrome_us += s1.elapsed().as_micros();

            let s2 = Instant::now();
            let _ = rt.dispatch(DemoAction::NextPage).expect("bench page turn");
            let _ = rt.backend_mut().wait_for_complete();
            total_turn_us += s2.elapsed().as_micros();
        }
        println!(
            "Steady-state avg ({} iters): chrome_toggle_pair={} us, page_turn={} us, atlas_bytes={}",
            cli.iterations,
            total_chrome_us / (cli.iterations as u128),
            total_turn_us / (cli.iterations as u128),
            rt.fonts().atlas().total_bytes()
        );
    } else {
        println!(
            "Full suite completed ({} frames, atlas_bytes={})",
            rt.frame_count(),
            rt.fonts().atlas().total_bytes()
        );
    }
}

fn load_fonts(cli: &CliArgs) -> FontRegistry {
    #[cfg_attr(not(feature = "skrifa-font"), allow(unused_mut))]
    let mut fonts = FontRegistry::new_fallback();
    if let Some(ref font_path) = cli.font_path {
        #[cfg(feature = "skrifa-font")]
        {
            if let Err(err) = fonts.load_sans_file(font_path) {
                eprintln!("Failed to load font {}: {err}", font_path.display());
                process::exit(1);
            }
        }
        #[cfg(not(feature = "skrifa-font"))]
        {
            eprintln!(
                "Warning: skrifa-font feature disabled; ignoring --font {}",
                font_path.display()
            );
        }
    }
    fonts
}

fn main() {
    let cli = parse_args();
    let fonts = load_fonts(&cli);

    if cli.kindle_fb {
        #[cfg(target_os = "linux")]
        {
            let fb = match kindle_eink_ui::KindleFbBackend::open(2) {
                Ok(fb) => fb,
                Err(err) => {
                    eprintln!("Failed to open /dev/fb0 KindleFbBackend: {err}");
                    process::exit(1);
                }
            };
            let obs = fb.observation();
            let profile = if obs.xres.max(obs.yres) >= 2000 {
                DeviceProfile::Scribe
            } else {
                DeviceProfile::Paperwhite6
            };
            let geom = fb.geometry();
            let (phys_w, phys_h) = geom.canvas_size();
            let landscape = matches!(geom.rotation, Rotation::Deg90 | Rotation::Deg270);
            let theme = ThemeMetrics::for_profile_oriented(profile, landscape, false);
            let app = DemoApp::new(cli.suite, phys_w, phys_h, &theme);
            let mut rt = EinkRuntime::new(app, TimedBackend::new(fb), theme).with_fonts(fonts);

            println!(
                "KindleFbBackend: {} ({}x{} physical, rot={} deg, y8inv={})",
                profile.name(),
                phys_w,
                phys_h,
                geom.rotation.degrees(),
                geom.inverted_gray8
            );
            run_suite(&mut rt, &cli, phys_w, phys_h, true, |_, _| {});
            return;
        }
        #[cfg(not(target_os = "linux"))]
        {
            eprintln!("--kindle-fb is only supported on Linux Kindle targets");
            process::exit(2);
        }
    }

    let backend = match cli.profile {
        DeviceProfile::Scribe => HeadlessBackend::new_ksc(),
        DeviceProfile::Paperwhite6 => HeadlessBackend::new_kpw6(),
        other => HeadlessBackend::new_for_profile(other, Rotation::Deg0, false),
    };
    let theme = ThemeMetrics::for_profile(cli.profile, false);
    let (phys_w, phys_h) = cli.profile.native_framebuffer_size();
    let app = DemoApp::new(cli.suite, phys_w, phys_h, &theme);
    let mut rt = EinkRuntime::new(app, TimedBackend::new(backend), theme).with_fonts(fonts);

    println!(
        "Profile: {} ({}x{} physical, suite={:?})",
        cli.profile.name(),
        phys_w,
        phys_h,
        cli.suite
    );
    let out_dir = cli.out_png_dir.clone();
    run_suite(&mut rt, &cli, phys_w, phys_h, false, |tb, name| {
        if let Some(ref dir) = out_dir {
            export_headless_stage(&tb.inner, dir, name);
        }
    });
    rt.backend().inner.assert_du_updates_strictly_binary();
}
