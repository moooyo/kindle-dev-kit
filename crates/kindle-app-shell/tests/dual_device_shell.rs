//! Dual-device (KS1 930x1240 + KPW6 636x848, Light + Dark) Headless acceptance
//! tests for Step 2 `kindle-app-shell` frame pages & invariants (2026-12-25
//! handoff, P1–P25, D1=C).

use std::collections::BTreeMap;

use kindle_app_shell::{
    AppFrameConfig, AppKind, AppNavSlot, BookSearchBodyState, BookSearchPageModel,
    ConfirmDialogModel, DetailBookmarkItem, DetailCatalogContent, FrameConfigError,
    QrActionButton, QrActionCardModel, SearchBodyState, SearchPageModel, SearchResultItem,
    SettingsPageModel, SharedSettingsState, ShelfCardItem, ShelfMoreMenuModel, ShelfPageModel,
    ShelfSort, ShellHeader, ShellStrings, SleepCoverModel, WorkDetailModel,
    build_shared_settings_groups, detail_chapters_per_page, detail_episode_grid_cols,
    detail_episodes_per_page, render_confirm_dialog, render_in_book_search_page,
    render_qr_action_card, render_search_page, render_settings_page, render_shelf_page,
    render_shell_frame, render_sleep_cover, render_tap_zone_dialog, render_work_detail_page,
    search_results_per_page, shelf_grid_dims, shelf_items_per_page,
};
use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::font::FontRegistry;
use kindle_eink_ui::headless::HeadlessBackend;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::runtime::{AppContext, EinkApp, EinkRuntime};
use kindle_eink_ui::surface::Rotation;
use kindle_eink_ui::text_input::{AdmissionPolicy, TextInputState};
use kindle_eink_ui::theme::ThemeMetrics;
use kindle_eink_ui::types::{Gray, GrayImageRef, RefreshIntent, SurfaceClass, render_qr_image_gray8};
use kindle_eink_ui::widgets::{
    BookSearchHitRowModel, ChapterRowModel, ChapterTrailing, EpisodeCellModel, JumpPageEntry,
    PopoverItem, SelectionBarModel,
};
use kindle_hw::gestures::TapZonePreset;
use kindle_hw::profile::DeviceProfile;
use kindle_hw::refresh_policy::RefreshPreset;
use kindle_hw::status::SystemStatusSnapshot;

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

fn load_zh_cn_strings() -> ShellStrings {
    let map = parse_flat_json(include_str!("../../../docs/design-handoff/i18n-zh-CN.json"));
    ShellStrings::from_lookup(|k| map.get(k).cloned())
        .expect("canonical docs/design-handoff/i18n-zh-CN.json must cover all ShellStrings keys")
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
enum TestAct {
    Nav(usize),
    Noop,
    SetU8(u8),
    SetIdx(usize),
    SetSort(ShelfSort),
    SetZone(TapZonePreset),
}

#[derive(Clone, Copy, Debug)]
enum Scene {
    ShelfGrid,
    ShelfMoreMenu,
    ShelfFilterDropdown,
    ShelfEmpty,
    SettingsLevel1,
    SettingsGroupDisplay,
    TapZoneDialog,
    SearchResults,
    BookSearchResults,
    BookDetail,
    BookDetailBatch,
    BookDetailBookmarks,
    ComicDetail,
    SleepCover,
    DarkQrCard,
    ExitConfirm,
}

struct ShellHarness {
    scene: Scene,
    strings: ShellStrings,
    status: SystemStatusSnapshot,
    qr: GrayImageRef,
    input: TextInputState,
    frame_cfg: AppFrameConfig<TestAct>,
}

impl ShellHarness {
    fn new(scene: Scene) -> Self {
        let strings = load_zh_cn_strings();
        let status = SystemStatusSnapshot {
            time_hhmm: "14:20".to_owned(),
            battery_percent: Some(82),
            charging: false,
            wifi_connected: true,
        };
        let modules = vec![true; 21 * 21];
        let qr = render_qr_image_gray8(&modules, 21, 168, 2, 1).expect("qr image");
        let mut input = TextInputState::new(&strings.search.placeholder)
            .with_policy(AdmissionPolicy::search_query(64, 30))
            .with_text("外祖父")
            .unwrap();
        input.set_focused(true);
        let frame_cfg = AppFrameConfig {
            kind: AppKind::Text,
            app_nav_tabs: vec![
                AppNavSlot {
                    label: "书城".to_owned(),
                    icon: IconId::Grid,
                    action: TestAct::Nav(1),
                },
                AppNavSlot {
                    label: "笔记".to_owned(),
                    icon: IconId::List,
                    action: TestAct::Nav(2),
                },
            ],
            use_tap_zones: true,
            logout_body: Some("本机书架和阅读进度会保留。".to_owned()),
            version: "1.0.0".to_owned(),
        };
        Self {
            scene,
            strings,
            status,
            qr,
            input,
            frame_cfg,
        }
    }
}

impl EinkApp for ShellHarness {
    type Action = TestAct;

    fn update(&mut self, _action: TestAct, _ctx: &mut AppContext<TestAct>) {}

    fn view(&self, ui: &mut Ui<'_, TestAct>) {
        let t = *ui.theme();
        let nav_tabs = self
            .frame_cfg
            .build_nav_tabs(TestAct::Nav(0), TestAct::Nav(3), &self.strings);

        match self.scene {
            Scene::ShelfGrid
            | Scene::ShelfMoreMenu
            | Scene::ShelfFilterDropdown
            | Scene::ShelfEmpty => {
                let filters = [
                    ("全部", TestAct::Noop),
                    ("在读", TestAct::Noop),
                    ("未读", TestAct::Noop),
                    ("已读完", TestAct::Noop),
                    ("本地", TestAct::Noop),
                    ("科幻", TestAct::Noop),
                    ("历史", TestAct::Noop),
                    ("推理", TestAct::Noop),
                    ("传记", TestAct::Noop),
                    ("散文", TestAct::Noop),
                ];
                let cards = if matches!(self.scene, Scene::ShelfEmpty) {
                    Vec::new()
                } else {
                    (0..shelf_items_per_page(&t))
                        .map(|i| ShelfCardItem {
                            title: "雨夜旧书店",
                            subtitle_with_progress: Some("沈一舟 · 39%"),
                            subtitle_plain: Some("沈一舟"),
                            badge: if i == 0 { Some("本地") } else { None },
                            cover: None,
                            on_tap: TestAct::Noop,
                            on_long_press: Some(TestAct::Noop),
                        })
                        .collect()
                };
                let manage = [PopoverItem::new("导入本地书籍", TestAct::Noop)
                    .with_icon(IconId::Download)
                    .with_trailing_value("EPUB / TXT")];
                let more_menu = matches!(self.scene, Scene::ShelfMoreMenu).then(|| {
                    ShelfMoreMenuModel {
                        active_sort: ShelfSort::Recent,
                        on_select_sort: TestAct::SetSort,
                        show_progress: true,
                        on_toggle_progress: TestAct::Noop,
                        show_badge: true,
                        on_toggle_badge: TestAct::Noop,
                        manage_actions: &manage,
                        on_dismiss: TestAct::Noop,
                    }
                });
                let jumps = [
                    JumpPageEntry {
                        page: 1,
                        range_label: "第 1–15 本",
                        on_select: TestAct::Noop,
                    },
                    JumpPageEntry {
                        page: 2,
                        range_label: "第 16–20 本",
                        on_select: TestAct::Noop,
                    },
                ];
                render_shelf_page(
                    ui,
                    &ShelfPageModel {
                        kind: AppKind::Text,
                        status: &self.status,
                        nav_tabs: &nav_tabs,
                        on_open_search: TestAct::Noop,
                        on_toggle_more_menu: TestAct::Noop,
                        filters: &filters,
                        active_filter: 0,
                        filter_overflow_open: matches!(self.scene, Scene::ShelfFilterDropdown),
                        on_toggle_filter_overflow: Some(TestAct::Noop),
                        cards: &cards,
                        show_progress: true,
                        show_badge: true,
                        current_page: 1,
                        total_pages: 2,
                        on_prev_page: None,
                        on_next_page: Some(TestAct::Noop),
                        jump_open: false,
                        on_toggle_jump: Some(TestAct::Noop),
                        jump_entries: &jumps,
                        jump_group_page: 1,
                        on_jump_prev_group: None,
                        on_jump_next_group: None,
                        on_empty_cta: Some(TestAct::Noop),
                        more_menu,
                        toast_msg: Some("已同步"),
                    },
                    &self.strings,
                );
            }
            Scene::SettingsLevel1 | Scene::SettingsGroupDisplay => {
                let shared = SharedSettingsState {
                    kind: AppKind::Text,
                    is_scribe: t.scribe,
                    supports_frontlight: true,
                    supports_warmth: true,
                    use_tap_zones: true,
                    dark_mode: t.dark_surface,
                    on_toggle_dark: TestAct::Noop,
                    brightness: 12,
                    on_set_brightness: TestAct::SetU8,
                    warmth: 4,
                    on_set_warmth: TestAct::SetU8,
                    refresh_preset: RefreshPreset::Normal,
                    on_select_refresh: TestAct::SetIdx,
                    full_refresh_every: 6,
                    on_select_full_refresh: TestAct::SetIdx,
                    nav_full_refresh: true,
                    on_toggle_nav_full_refresh: TestAct::Noop,
                    rotated_180: false,
                    on_toggle_rotate_180: TestAct::Noop,
                    tap_zone_label: self.strings.tap_zone.std_three.clone(),
                    on_open_tap_zones: TestAct::Noop,
                    tap_cover_open_reader: false,
                    on_toggle_tap_cover_open_reader: TestAct::Noop,
                    font_dir_summary: Some(("共享 5 · 自定义 2".to_owned(), TestAct::Noop)),
                    comic_smart_crop: true,
                    on_toggle_comic_smart_crop: TestAct::Noop,
                    comic_split_spread: false,
                    comic_split_spread_disabled: false,
                    on_toggle_comic_split_spread: TestAct::Noop,
                    sleep_cover: true,
                    on_toggle_sleep_cover: TestAct::Noop,
                    keep_awake: false,
                    on_toggle_keep_awake: TestAct::Noop,
                    local_import_summary: "EPUB / TXT · 5 个".to_owned(),
                    on_import_local: TestAct::Noop,
                    cache_size_label: Some("1.2 GB"),
                    on_open_clear_cache: TestAct::Noop,
                    device_label: "Kindle Scribe · 300 ppi".to_owned(),
                    shared_fonts_label: "/fonts · 5 款".to_owned(),
                    app_version: "1.0.0".to_owned(),
                };
                let groups = build_shared_settings_groups(&shared, &self.strings);
                render_settings_page(
                    ui,
                    &SettingsPageModel {
                        status: &self.status,
                        nav_tabs: &nav_tabs,
                        settings_nav_idx: self.frame_cfg.settings_nav_index(),
                        groups: &groups,
                        active_group: if matches!(self.scene, Scene::SettingsLevel1) {
                            None
                        } else {
                            Some(0)
                        },
                        on_select_group: TestAct::SetIdx,
                        on_back_to_index: TestAct::Noop,
                        on_request_exit: TestAct::Noop,
                        toast_msg: None,
                    },
                    &self.strings,
                );
            }
            Scene::TapZoneDialog => {
                render_tap_zone_dialog(
                    ui,
                    TapZonePreset::StandardThreeZone,
                    TestAct::SetZone,
                    TestAct::Noop,
                    &self.strings,
                );
            }
            Scene::SearchResults => {
                let items = [
                    SearchResultItem {
                        title: "雨夜书摊",
                        author: "沈一舟",
                        latest_chapter: Some("第 24 章 雨停了"),
                        source_meta: Some("3 个书源"),
                        cover: None,
                        on_tap: TestAct::Noop,
                    },
                    SearchResultItem {
                        title: "旧书的气味",
                        author: "林照",
                        latest_chapter: Some("第 10 章"),
                        source_meta: Some("1 个书源"),
                        cover: None,
                        on_tap: TestAct::Noop,
                    },
                ];
                let sum = self.strings.search.results_head(18, 6);
                render_search_page(
                    ui,
                    &SearchPageModel {
                        status: &self.status,
                        on_back: TestAct::Noop,
                        input: &self.input,
                        composition: None,
                        on_focus_input: TestAct::Noop,
                        on_clear_input: TestAct::Noop,
                        keyboard_open: false,
                        body: SearchBodyState::Results {
                            summary: Some(&sum),
                            items: &items,
                            current_page: 1,
                            total_pages: 3,
                            on_prev_page: None,
                            on_next_page: Some(TestAct::Noop),
                            jump_open: false,
                            on_toggle_jump: Some(TestAct::Noop),
                            jump_entries: &[],
                            jump_group_page: 1,
                            on_jump_prev_group: None,
                            on_jump_next_group: None,
                        },
                        toast_msg: None,
                    },
                    &self.strings,
                    |_| {},
                );
            }
            Scene::BookSearchResults => {
                let hits = [
                    BookSearchHitRowModel {
                        chapter: "第一章 雨季",
                        page_label: "第 1 页",
                        prefix: "雨季来得比往年都早。",
                        matched: "外祖父",
                        suffix: "把店里的旧书一摞摞垫高。",
                        on_tap: TestAct::Noop,
                    },
                    BookSearchHitRowModel {
                        chapter: "第二章 旧街",
                        page_label: "第 4 页",
                        prefix: "林照记得，",
                        matched: "外祖父",
                        suffix: "从不关店门上那盏灯。",
                        on_tap: TestAct::Noop,
                    },
                ];
                let sum = self.strings.search.book_results_head(18, 6);
                render_in_book_search_page(
                    ui,
                    &BookSearchPageModel {
                        status: &self.status,
                        on_back: TestAct::Noop,
                        input: &self.input,
                        composition: None,
                        on_focus_input: TestAct::Noop,
                        on_clear_input: TestAct::Noop,
                        keyboard_open: false,
                        body: BookSearchBodyState::Results {
                            summary: &sum,
                            hits: &hits,
                            current_page: 1,
                            total_pages: 2,
                            on_prev_page: None,
                            on_next_page: Some(TestAct::Noop),
                            jump_open: false,
                            on_toggle_jump: Some(TestAct::Noop),
                            jump_entries: &[],
                            jump_group_page: 1,
                            on_jump_prev_group: None,
                            on_jump_next_group: None,
                        },
                        toast_msg: None,
                    },
                    &self.strings,
                    |_| {},
                );
            }
            Scene::BookDetail | Scene::BookDetailBatch | Scene::BookDetailBookmarks => {
                let in_batch = matches!(self.scene, Scene::BookDetailBatch);
                let in_bm = matches!(self.scene, Scene::BookDetailBookmarks);
                let rows = [
                    ChapterRowModel {
                        index_label: "1",
                        title: "雨季",
                        progress_label: None,
                        is_current: false,
                        is_read: true,
                        has_bookmark: false,
                        trailing: ChapterTrailing::Text("已缓存"),
                        batch_selected: in_batch.then_some(true),
                        enabled: true,
                        row_height: Some(t.detail_chapter_row_height),
                        on_tap: Some(TestAct::Noop),
                    },
                    ChapterRowModel {
                        index_label: "10",
                        title: "旧书的气味",
                        progress_label: Some("读到 60%"),
                        is_current: true,
                        is_read: false,
                        has_bookmark: true,
                        trailing: ChapterTrailing::DownloadButton(TestAct::Noop),
                        batch_selected: in_batch.then_some(false),
                        enabled: true,
                        row_height: Some(t.detail_chapter_row_height),
                        on_tap: Some(TestAct::Noop),
                    },
                ];
                let bms = [
                    DetailBookmarkItem {
                        excerpt: "外祖父早就知道，只是从来不说破",
                        location_meta: "第十章 · 第 2 页",
                        deleted: false,
                        on_jump: Some(TestAct::Noop),
                        on_delete: Some(TestAct::Noop),
                        on_restore: None,
                    },
                    DetailBookmarkItem {
                        excerpt: "城西那片老街区早就该拆了",
                        location_meta: "第九章 · 第 1 页",
                        deleted: true,
                        on_jump: None,
                        on_delete: None,
                        on_restore: Some(TestAct::Noop),
                    },
                ];
                let all_filters = [
                    ("全部", TestAct::Noop),
                    ("未读", TestAct::Noop),
                    ("已缓存", TestAct::Noop),
                    ("书签", TestAct::Noop),
                ];
                let batch_filters = [
                    ("全部", TestAct::Noop),
                    ("未读", TestAct::Noop),
                    ("已缓存", TestAct::Noop),
                ];
                let batch_bar = in_batch.then(|| SelectionBarModel {
                    selected_count: 2,
                    is_comic: false,
                    total_pages: 2,
                    all_on_page_selected: false,
                    all_in_filter_selected: false,
                    cacheable_count: 1,
                    deletable_count: 1,
                    on_close: TestAct::Noop,
                    on_select_page_all: TestAct::Noop,
                    on_select_all: TestAct::Noop,
                    on_delete: Some(TestAct::Noop),
                    on_cache: Some(TestAct::Noop),
                });
                let catalog = if in_bm {
                    DetailCatalogContent::Bookmarks(&bms)
                } else {
                    DetailCatalogContent::Chapters(&rows)
                };
                render_work_detail_page(
                    ui,
                    &WorkDetailModel {
                        kind: AppKind::Text,
                        status: &self.status,
                        on_back: TestAct::Noop,
                        on_open_more: Some(TestAct::Noop),
                        more_open: false,
                        cover: None,
                        title: "雨夜书店",
                        author: "沈一舟 著",
                        position_label: Some("读到 第十章"),
                        position_pct: Some("39%"),
                        position_progress: Some(39),
                        primary_label: &self.strings.detail.continue_reading,
                        on_primary: TestAct::Noop,
                        in_shelf: true,
                        on_toggle_shelf: TestAct::Noop,
                        on_enter_cache: Some(TestAct::Noop),
                        synopsis_preview: "一场持续三天的秋雨里，城南旧书店迎来一位神秘客人。",
                        on_open_synopsis: TestAct::Noop,
                        synopsis_modal_text: None,
                        on_close_synopsis: None,
                        meta_rows: &[("状态", "连载中"), ("来源", "书海阁")],
                        filters: if in_batch { &batch_filters } else { &all_filters },
                        active_filter: if in_bm { 3 } else { 0 },
                        sort: (!in_bm).then_some((true, TestAct::Noop)),
                        batch_bar,
                        catalog,
                        current_page: 1,
                        total_pages: 2,
                        on_prev_page: None,
                        on_next_page: Some(TestAct::Noop),
                        jump_open: false,
                        on_toggle_jump: Some(TestAct::Noop),
                        jump_entries: &[],
                        jump_group_page: 1,
                        on_jump_prev_group: None,
                        on_jump_next_group: None,
                        toast_msg: None,
                    },
                    &self.strings,
                );
            }
            Scene::ComicDetail => {
                let cells = [
                    EpisodeCellModel {
                        label: "第 1 话",
                        is_current: true,
                        is_read: false,
                        is_locked: false,
                        has_bookmark: true,
                        is_downloaded: true,
                        download_progress: None,
                        batch_selected: false,
                        enabled: true,
                        on_tap: Some(TestAct::Noop),
                    },
                    EpisodeCellModel {
                        label: "第 2 话",
                        is_current: false,
                        is_read: false,
                        is_locked: true,
                        has_bookmark: false,
                        is_downloaded: false,
                        download_progress: Some(0.5),
                        batch_selected: false,
                        enabled: true,
                        on_tap: Some(TestAct::Noop),
                    },
                ];
                render_work_detail_page(
                    ui,
                    &WorkDetailModel {
                        kind: AppKind::Comic,
                        status: &self.status,
                        on_back: TestAct::Noop,
                        on_open_more: None,
                        more_open: false,
                        cover: None,
                        title: "归航日志",
                        author: "陈舟",
                        position_label: Some("读到 第 1 话"),
                        position_pct: Some("12%"),
                        position_progress: Some(12),
                        primary_label: &self.strings.detail.continue_reading,
                        on_primary: TestAct::Noop,
                        in_shelf: false,
                        on_toggle_shelf: TestAct::Noop,
                        on_enter_cache: Some(TestAct::Noop),
                        synopsis_preview: "远洋灯塔看守人的最后一次航行记录。",
                        on_open_synopsis: TestAct::Noop,
                        synopsis_modal_text: None,
                        on_close_synopsis: None,
                        meta_rows: &[("状态", "完结"), ("话数", "42 话")],
                        filters: &[],
                        active_filter: 0,
                        sort: Some((false, TestAct::Noop)),
                        batch_bar: None,
                        catalog: DetailCatalogContent::Episodes(&cells),
                        current_page: 1,
                        total_pages: 1,
                        on_prev_page: None,
                        on_next_page: None,
                        jump_open: false,
                        on_toggle_jump: None,
                        jump_entries: &[],
                        jump_group_page: 1,
                        on_jump_prev_group: None,
                        on_jump_next_group: None,
                        toast_msg: None,
                    },
                    &self.strings,
                );
            }
            Scene::SleepCover => {
                render_sleep_cover(
                    ui,
                    SleepCoverModel {
                        title: "雨夜书店",
                        subtitle: Some("沈一舟 · 读到 第十章 旧书的气味"),
                        cover: None,
                    },
                    &self.strings,
                );
            }
            Scene::DarkQrCard => {
                let btns = [
                    QrActionButton {
                        label: &self.strings.qr.refresh,
                        icon: Some(IconId::Refresh),
                        primary: false,
                        enabled: true,
                        action: Some(TestAct::Noop),
                    },
                    QrActionButton {
                        label: &self.strings.qr.alt_password,
                        icon: None,
                        primary: false,
                        enabled: true,
                        action: Some(TestAct::Noop),
                    },
                ];
                render_shell_frame(
                    ui,
                    Some(&self.status),
                    Some(ShellHeader::simple(&self.strings.qr.title, None, None)),
                    None,
                    None,
                    |ui| {
                        render_qr_action_card(
                            ui,
                            QrActionCardModel {
                                heading: "",
                                qr_image: Some(self.qr.clone()),
                                placeholder_icon: IconId::Book,
                                status: &self.strings.qr.steps,
                                substatus: Some(&self.strings.qr.expire_hint),
                                compact_inline: false,
                                buttons: &btns,
                            },
                            None,
                        );
                    },
                );
            }
            Scene::ExitConfirm => {
                render_confirm_dialog(
                    ui,
                    ConfirmDialogModel {
                        title: &self.strings.settings.exit_title,
                        body: &self.strings.settings.exit_body,
                        cancel_label: Some(&self.strings.common.cancel),
                        confirm_label: &self.strings.common.exit,
                        on_cancel: Some(TestAct::Noop),
                        on_confirm: TestAct::Noop,
                        on_backdrop: TestAct::Noop,
                    },
                );
            }
        }
    }
}

#[test]
fn app_frame_config_validates_4_to_5_nav_items_and_bookends() {
    let strings = load_zh_cn_strings();
    let invalid = AppFrameConfig::<u8> {
        kind: AppKind::Text,
        app_nav_tabs: vec![AppNavSlot {
            label: "发现".to_owned(),
            icon: IconId::Grid,
            action: 1,
        }],
        use_tap_zones: true,
        logout_body: None,
        version: "1.0.0".to_owned(),
    };
    assert_eq!(
        invalid.validate(),
        Err(FrameConfigError::InvalidAppNavCount(1))
    );

    let valid = AppFrameConfig::<u8> {
        kind: AppKind::Comic,
        app_nav_tabs: vec![
            AppNavSlot {
                label: "浏览".to_owned(),
                icon: IconId::Grid,
                action: 1,
            },
            AppNavSlot {
                label: "历史".to_owned(),
                icon: IconId::List,
                action: 2,
            },
            AppNavSlot {
                label: "下载".to_owned(),
                icon: IconId::Download,
                action: 3,
            },
        ],
        use_tap_zones: true,
        logout_body: None,
        version: "1.0.0".to_owned(),
    };
    assert!(valid.validate().is_ok());
    let tabs = valid.build_nav_tabs(0, 4, &strings);
    assert_eq!(tabs.len(), 5);
    assert_eq!(tabs[0].label, "书架");
    assert_eq!(tabs[4].label, "设置");
}

#[test]
fn density_budgets_match_2026_12_25_handoff() {
    let ks1 = ThemeMetrics::for_profile(DeviceProfile::Scribe, false);
    let kpw6 = ThemeMetrics::for_profile(DeviceProfile::Paperwhite6, false);
    assert_eq!(shelf_grid_dims(&ks1), (5, 3));
    assert_eq!(shelf_grid_dims(&kpw6), (3, 2));
    assert_eq!(detail_chapters_per_page(&ks1), 14);
    assert_eq!(detail_chapters_per_page(&kpw6), 8);
    assert_eq!(detail_episode_grid_cols(&ks1), 4);
    assert_eq!(detail_episode_grid_cols(&kpw6), 4);
    assert_eq!(detail_episodes_per_page(&ks1), 48);
    assert_eq!(detail_episodes_per_page(&kpw6), 24);
    assert_eq!(search_results_per_page(&ks1, true), 8);
    assert_eq!(search_results_per_page(&ks1, false), 12);
    assert_eq!(search_results_per_page(&kpw6, true), 5);
    assert_eq!(search_results_per_page(&kpw6, false), 9);
}

#[test]
fn all_step2_shell_scenes_pass_touch_floor_on_ks1_and_kpw6_light_and_dark() {
    let scenes = [
        Scene::ShelfGrid,
        Scene::ShelfMoreMenu,
        Scene::ShelfFilterDropdown,
        Scene::ShelfEmpty,
        Scene::SettingsLevel1,
        Scene::SettingsGroupDisplay,
        Scene::TapZoneDialog,
        Scene::SearchResults,
        Scene::BookSearchResults,
        Scene::BookDetail,
        Scene::BookDetailBatch,
        Scene::BookDetailBookmarks,
        Scene::ComicDetail,
        Scene::SleepCover,
        Scene::DarkQrCard,
        Scene::ExitConfirm,
    ];

    for profile in [DeviceProfile::Scribe, DeviceProfile::Paperwhite6] {
        for dark in [false, true] {
            for scene in scenes {
                let theme = ThemeMetrics::for_profile(profile, dark);
                let backend = HeadlessBackend::new_for_profile(profile, Rotation::Deg0, false);
                let fonts = FontRegistry::new_fallback();
                let mut rt = EinkRuntime::new(ShellHarness::new(scene), backend, theme)
                    .with_fonts(fonts);
                let _ = rt.render_frame(RefreshIntent::UiNormal).unwrap();
                rt.backend().assert_min_touch_targets(rt.arena());
            }
        }
    }
}

#[test]
fn qr_card_keeps_pure_white_quiet_zone_in_dark_mode_p9() {
    for profile in [DeviceProfile::Scribe, DeviceProfile::Paperwhite6] {
        let theme = ThemeMetrics::for_profile(profile, true);
        let backend = HeadlessBackend::new_for_profile(profile, Rotation::Deg0, false);
        let fonts = FontRegistry::new_fallback();
        let mut rt = EinkRuntime::new(ShellHarness::new(Scene::DarkQrCard), backend, theme)
            .with_fonts(fonts);
        let _ = rt.render_frame(RefreshIntent::UiNormal).unwrap();
        let fb = rt.backend().pixels();
        let pure_white_pixels = fb.iter().filter(|&&b| b == Gray::WHITE.luma()).count();
        assert!(
            pure_white_pixels > 50_000,
            "QR container must keep pure white quiet zone in Dark Mode on {profile:?} (found {pure_white_pixels} white pixels)"
        );
        let _ = SurfaceClass::Binary;
    }
}
