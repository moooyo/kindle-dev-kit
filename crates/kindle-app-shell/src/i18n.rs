//! Strict App-injected UI string tables for `kindle-app-shell` (Decision D1=C).
//!
//! Zero hardcoded user-visible UI copy exists in production `kindle-app-shell`
//! code. Host applications construct [`ShellStrings`] once from their own
//! `assets/i18n/*.json` resources via [`ShellStrings::from_lookup`].

use kindle_eink_ui::i18n::{UiStrings, format_template};

fn require_key(
    get: &mut impl FnMut(&'static str) -> Option<String>,
    key: &'static str,
) -> Result<String, &'static str> {
    match get(key) {
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(key),
    }
}

/// Shared common dialog/button copy (`suite.common.*`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommonStrings {
    pub cancel: String,
    pub confirm: String,
    pub done: String,
    pub back: String,
    pub close: String,
    pub got_it: String,
    pub clear: String,
    pub clear_action: String,
    pub exit: String,
    pub retry: String,
}

impl CommonStrings {
    pub const REQUIRED_KEYS: &'static [&'static str] = &[
        "suite.common.cancel",
        "suite.common.confirm",
        "suite.common.done",
        "suite.common.back",
        "suite.common.close",
        "suite.common.got_it",
        "suite.common.clear",
        "suite.common.clear_action",
        "suite.common.exit",
        "suite.common.retry",
    ];

    pub fn from_lookup(
        mut get: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            cancel: require_key(&mut get, "suite.common.cancel")?,
            confirm: require_key(&mut get, "suite.common.confirm")?,
            done: require_key(&mut get, "suite.common.done")?,
            back: require_key(&mut get, "suite.common.back")?,
            close: require_key(&mut get, "suite.common.close")?,
            got_it: require_key(&mut get, "suite.common.got_it")?,
            clear: require_key(&mut get, "suite.common.clear")?,
            clear_action: require_key(&mut get, "suite.common.clear_action")?,
            exit: require_key(&mut get, "suite.common.exit")?,
            retry: require_key(&mut get, "suite.common.retry")?,
        })
    }
}

/// Fixed frame navigation labels (`suite.nav.*`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NavStrings {
    pub shelf: String,
    pub settings: String,
}

impl NavStrings {
    pub const REQUIRED_KEYS: &'static [&'static str] = &["suite.nav.shelf", "suite.nav.settings"];

    pub fn from_lookup(
        mut get: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            shelf: require_key(&mut get, "suite.nav.shelf")?,
            settings: require_key(&mut get, "suite.nav.settings")?,
        })
    }
}

/// Bookshelf page & `⋯` popover strings (`suite.shelf.*`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShelfStrings {
    pub title: String,
    pub filter_all: String,
    pub menu_sort_section: String,
    pub sort_recent: String,
    pub sort_title: String,
    pub sort_progress: String,
    pub sort_updated: String,
    pub menu_display_section: String,
    pub show_progress: String,
    pub show_badge: String,
    pub menu_manage_section: String,
    pub empty_title: String,
    pub empty_text_desc: String,
    pub empty_text_cta: String,
    pub empty_comic_desc: String,
    pub empty_comic_cta: String,
    pub unread: String,
}

impl ShelfStrings {
    pub const REQUIRED_KEYS: &'static [&'static str] = &[
        "suite.shelf.title",
        "suite.shelf.filter_all",
        "suite.shelf.menu_sort_section",
        "suite.shelf.sort_recent",
        "suite.shelf.sort_title",
        "suite.shelf.sort_progress",
        "suite.shelf.sort_updated",
        "suite.shelf.menu_display_section",
        "suite.shelf.show_progress",
        "suite.shelf.show_badge",
        "suite.shelf.menu_manage_section",
        "suite.shelf.empty_title",
        "suite.shelf.empty_text_desc",
        "suite.shelf.empty_text_cta",
        "suite.shelf.empty_comic_desc",
        "suite.shelf.empty_comic_cta",
        "suite.shelf.unread",
    ];

    pub fn from_lookup(
        mut get: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            title: require_key(&mut get, "suite.shelf.title")?,
            filter_all: require_key(&mut get, "suite.shelf.filter_all")?,
            menu_sort_section: require_key(&mut get, "suite.shelf.menu_sort_section")?,
            sort_recent: require_key(&mut get, "suite.shelf.sort_recent")?,
            sort_title: require_key(&mut get, "suite.shelf.sort_title")?,
            sort_progress: require_key(&mut get, "suite.shelf.sort_progress")?,
            sort_updated: require_key(&mut get, "suite.shelf.sort_updated")?,
            menu_display_section: require_key(&mut get, "suite.shelf.menu_display_section")?,
            show_progress: require_key(&mut get, "suite.shelf.show_progress")?,
            show_badge: require_key(&mut get, "suite.shelf.show_badge")?,
            menu_manage_section: require_key(&mut get, "suite.shelf.menu_manage_section")?,
            empty_title: require_key(&mut get, "suite.shelf.empty_title")?,
            empty_text_desc: require_key(&mut get, "suite.shelf.empty_text_desc")?,
            empty_text_cta: require_key(&mut get, "suite.shelf.empty_text_cta")?,
            empty_comic_desc: require_key(&mut get, "suite.shelf.empty_comic_desc")?,
            empty_comic_cta: require_key(&mut get, "suite.shelf.empty_comic_cta")?,
            unread: require_key(&mut get, "suite.shelf.unread")?,
        })
    }
}

/// Shared settings groups & confirmation dialog copy (`suite.settings.*`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettingsStrings {
    pub title: String,
    pub group_display: String,
    pub group_reading: String,
    pub group_reading_comic_summary: String,
    pub group_power: String,
    pub group_storage: String,
    pub group_storage_summary: String,
    pub group_about: String,
    pub group_about_summary: String,
    pub dark_mode: String,
    pub frontlight: String,
    pub warmth: String,
    pub refresh_policy: String,
    pub refresh_hq: String,
    pub refresh_balanced: String,
    pub refresh_fast: String,
    pub refresh_kindle: String,
    pub refresh_hq_sub: String,
    pub refresh_balanced_sub: String,
    pub refresh_fast_sub: String,
    pub refresh_kindle_sub: String,
    pub full_refresh_interval: String,
    pub full_refresh_off: String,
    pub full_refresh_3: String,
    pub full_refresh_6: String,
    pub full_refresh_10: String,
    pub full_refresh_20: String,
    pub full_refresh_every_page: String,
    pub full_refresh_sub_normal: String,
    pub full_refresh_sub_hq: String,
    pub full_refresh_sub_fast: String,
    pub nav_full_refresh: String,
    pub nav_full_refresh_sub: String,
    pub rotate_180: String,
    pub tap_zones: String,
    pub tap_cover_open_reader: String,
    pub tap_cover_open_reader_sub: String,
    pub font_dir: String,
    pub comic_smart_crop: String,
    pub comic_smart_crop_sub: String,
    pub comic_split_spread: String,
    pub comic_split_spread_sub: String,
    pub sleep_cover: String,
    pub sleep_cover_sub_text: String,
    pub sleep_cover_sub_comic: String,
    pub keep_awake: String,
    pub keep_awake_sub: String,
    pub import_books: String,
    pub import_comics: String,
    pub import_sub: String,
    pub clear_cache: String,
    pub cache_used_fmt: String,
    pub cache_empty: String,
    pub clear_cache_title: String,
    pub clear_cache_body_text_fmt: String,
    pub clear_cache_body_comic_fmt: String,
    pub about_device: String,
    pub about_fonts: String,
    pub about_version: String,
    pub exit_title: String,
    pub exit_body: String,
    pub logout_title: String,
    pub logout_confirm: String,
}

impl SettingsStrings {
    pub const REQUIRED_KEYS: &'static [&'static str] = &[
        "suite.settings.title",
        "suite.settings.group_display",
        "suite.settings.group_reading",
        "suite.settings.group_reading_comic_summary",
        "suite.settings.group_power",
        "suite.settings.group_storage",
        "suite.settings.group_storage_summary",
        "suite.settings.group_about",
        "suite.settings.group_about_summary",
        "suite.settings.dark_mode",
        "suite.settings.frontlight",
        "suite.settings.warmth",
        "suite.settings.refresh_policy",
        "suite.settings.refresh_hq",
        "suite.settings.refresh_balanced",
        "suite.settings.refresh_fast",
        "suite.settings.refresh_kindle",
        "suite.settings.refresh_hq_sub",
        "suite.settings.refresh_balanced_sub",
        "suite.settings.refresh_fast_sub",
        "suite.settings.refresh_kindle_sub",
        "suite.settings.full_refresh_interval",
        "suite.settings.full_refresh_off",
        "suite.settings.full_refresh_3",
        "suite.settings.full_refresh_6",
        "suite.settings.full_refresh_10",
        "suite.settings.full_refresh_20",
        "suite.settings.full_refresh_every_page",
        "suite.settings.full_refresh_sub_normal",
        "suite.settings.full_refresh_sub_hq",
        "suite.settings.full_refresh_sub_fast",
        "suite.settings.nav_full_refresh",
        "suite.settings.nav_full_refresh_sub",
        "suite.settings.rotate_180",
        "suite.settings.tap_zones",
        "suite.settings.tap_cover_open_reader",
        "suite.settings.tap_cover_open_reader_sub",
        "suite.settings.font_dir",
        "suite.settings.comic_smart_crop",
        "suite.settings.comic_smart_crop_sub",
        "suite.settings.comic_split_spread",
        "suite.settings.comic_split_spread_sub",
        "suite.settings.sleep_cover",
        "suite.settings.sleep_cover_sub_text",
        "suite.settings.sleep_cover_sub_comic",
        "suite.settings.keep_awake",
        "suite.settings.keep_awake_sub",
        "suite.settings.import_books",
        "suite.settings.import_comics",
        "suite.settings.import_sub",
        "suite.settings.clear_cache",
        "suite.settings.cache_used_fmt",
        "suite.settings.cache_empty",
        "suite.settings.clear_cache_title",
        "suite.settings.clear_cache_body_text_fmt",
        "suite.settings.clear_cache_body_comic_fmt",
        "suite.settings.about_device",
        "suite.settings.about_fonts",
        "suite.settings.about_version",
        "suite.settings.exit_title",
        "suite.settings.exit_body",
        "suite.settings.logout_title",
        "suite.settings.logout_confirm",
    ];

    pub fn from_lookup(
        mut get: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            title: require_key(&mut get, "suite.settings.title")?,
            group_display: require_key(&mut get, "suite.settings.group_display")?,
            group_reading: require_key(&mut get, "suite.settings.group_reading")?,
            group_reading_comic_summary: require_key(
                &mut get,
                "suite.settings.group_reading_comic_summary",
            )?,
            group_power: require_key(&mut get, "suite.settings.group_power")?,
            group_storage: require_key(&mut get, "suite.settings.group_storage")?,
            group_storage_summary: require_key(&mut get, "suite.settings.group_storage_summary")?,
            group_about: require_key(&mut get, "suite.settings.group_about")?,
            group_about_summary: require_key(&mut get, "suite.settings.group_about_summary")?,
            dark_mode: require_key(&mut get, "suite.settings.dark_mode")?,
            frontlight: require_key(&mut get, "suite.settings.frontlight")?,
            warmth: require_key(&mut get, "suite.settings.warmth")?,
            refresh_policy: require_key(&mut get, "suite.settings.refresh_policy")?,
            refresh_hq: require_key(&mut get, "suite.settings.refresh_hq")?,
            refresh_balanced: require_key(&mut get, "suite.settings.refresh_balanced")?,
            refresh_fast: require_key(&mut get, "suite.settings.refresh_fast")?,
            refresh_kindle: require_key(&mut get, "suite.settings.refresh_kindle")?,
            refresh_hq_sub: require_key(&mut get, "suite.settings.refresh_hq_sub")?,
            refresh_balanced_sub: require_key(&mut get, "suite.settings.refresh_balanced_sub")?,
            refresh_fast_sub: require_key(&mut get, "suite.settings.refresh_fast_sub")?,
            refresh_kindle_sub: require_key(&mut get, "suite.settings.refresh_kindle_sub")?,
            full_refresh_interval: require_key(&mut get, "suite.settings.full_refresh_interval")?,
            full_refresh_off: require_key(&mut get, "suite.settings.full_refresh_off")?,
            full_refresh_3: require_key(&mut get, "suite.settings.full_refresh_3")?,
            full_refresh_6: require_key(&mut get, "suite.settings.full_refresh_6")?,
            full_refresh_10: require_key(&mut get, "suite.settings.full_refresh_10")?,
            full_refresh_20: require_key(&mut get, "suite.settings.full_refresh_20")?,
            full_refresh_every_page: require_key(
                &mut get,
                "suite.settings.full_refresh_every_page",
            )?,
            full_refresh_sub_normal: require_key(
                &mut get,
                "suite.settings.full_refresh_sub_normal",
            )?,
            full_refresh_sub_hq: require_key(&mut get, "suite.settings.full_refresh_sub_hq")?,
            full_refresh_sub_fast: require_key(&mut get, "suite.settings.full_refresh_sub_fast")?,
            nav_full_refresh: require_key(&mut get, "suite.settings.nav_full_refresh")?,
            nav_full_refresh_sub: require_key(&mut get, "suite.settings.nav_full_refresh_sub")?,
            rotate_180: require_key(&mut get, "suite.settings.rotate_180")?,
            tap_zones: require_key(&mut get, "suite.settings.tap_zones")?,
            tap_cover_open_reader: require_key(&mut get, "suite.settings.tap_cover_open_reader")?,
            tap_cover_open_reader_sub: require_key(
                &mut get,
                "suite.settings.tap_cover_open_reader_sub",
            )?,
            font_dir: require_key(&mut get, "suite.settings.font_dir")?,
            comic_smart_crop: require_key(&mut get, "suite.settings.comic_smart_crop")?,
            comic_smart_crop_sub: require_key(&mut get, "suite.settings.comic_smart_crop_sub")?,
            comic_split_spread: require_key(&mut get, "suite.settings.comic_split_spread")?,
            comic_split_spread_sub: require_key(
                &mut get,
                "suite.settings.comic_split_spread_sub",
            )?,
            sleep_cover: require_key(&mut get, "suite.settings.sleep_cover")?,
            sleep_cover_sub_text: require_key(&mut get, "suite.settings.sleep_cover_sub_text")?,
            sleep_cover_sub_comic: require_key(&mut get, "suite.settings.sleep_cover_sub_comic")?,
            keep_awake: require_key(&mut get, "suite.settings.keep_awake")?,
            keep_awake_sub: require_key(&mut get, "suite.settings.keep_awake_sub")?,
            import_books: require_key(&mut get, "suite.settings.import_books")?,
            import_comics: require_key(&mut get, "suite.settings.import_comics")?,
            import_sub: require_key(&mut get, "suite.settings.import_sub")?,
            clear_cache: require_key(&mut get, "suite.settings.clear_cache")?,
            cache_used_fmt: require_key(&mut get, "suite.settings.cache_used_fmt")?,
            cache_empty: require_key(&mut get, "suite.settings.cache_empty")?,
            clear_cache_title: require_key(&mut get, "suite.settings.clear_cache_title")?,
            clear_cache_body_text_fmt: require_key(
                &mut get,
                "suite.settings.clear_cache_body_text_fmt",
            )?,
            clear_cache_body_comic_fmt: require_key(
                &mut get,
                "suite.settings.clear_cache_body_comic_fmt",
            )?,
            about_device: require_key(&mut get, "suite.settings.about_device")?,
            about_fonts: require_key(&mut get, "suite.settings.about_fonts")?,
            about_version: require_key(&mut get, "suite.settings.about_version")?,
            exit_title: require_key(&mut get, "suite.settings.exit_title")?,
            exit_body: require_key(&mut get, "suite.settings.exit_body")?,
            logout_title: require_key(&mut get, "suite.settings.logout_title")?,
            logout_confirm: require_key(&mut get, "suite.settings.logout_confirm")?,
        })
    }

    pub fn cache_used(&self, size: &str) -> String {
        format_template(&self.cache_used_fmt, &[("size", size)])
    }

    pub fn clear_cache_body(&self, comic: bool, size: &str) -> String {
        let tpl = if comic {
            &self.clear_cache_body_comic_fmt
        } else {
            &self.clear_cache_body_text_fmt
        };
        format_template(tpl, &[("size", size)])
    }
}

/// Five tap-zone preset names, descriptions, and in-diagram labels (`suite.tapzone.*`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TapZoneStrings {
    pub title: String,
    pub std_three: String,
    pub std_three_desc: String,
    pub right_asym: String,
    pub right_asym_desc: String,
    pub full_next: String,
    pub full_next_desc: String,
    pub l_shaped: String,
    pub l_shaped_desc: String,
    pub swipe_only: String,
    pub swipe_only_desc: String,
    pub diag_prev: String,
    pub diag_next: String,
    pub diag_menu: String,
    pub diag_swipe: String,
}

impl TapZoneStrings {
    pub const REQUIRED_KEYS: &'static [&'static str] = &[
        "suite.tapzone.title",
        "suite.tapzone.std_three",
        "suite.tapzone.std_three_desc",
        "suite.tapzone.right_asym",
        "suite.tapzone.right_asym_desc",
        "suite.tapzone.full_next",
        "suite.tapzone.full_next_desc",
        "suite.tapzone.l_shaped",
        "suite.tapzone.l_shaped_desc",
        "suite.tapzone.swipe_only",
        "suite.tapzone.swipe_only_desc",
        "suite.tapzone.diag_prev",
        "suite.tapzone.diag_next",
        "suite.tapzone.diag_menu",
        "suite.tapzone.diag_swipe",
    ];

    pub fn from_lookup(
        mut get: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            title: require_key(&mut get, "suite.tapzone.title")?,
            std_three: require_key(&mut get, "suite.tapzone.std_three")?,
            std_three_desc: require_key(&mut get, "suite.tapzone.std_three_desc")?,
            right_asym: require_key(&mut get, "suite.tapzone.right_asym")?,
            right_asym_desc: require_key(&mut get, "suite.tapzone.right_asym_desc")?,
            full_next: require_key(&mut get, "suite.tapzone.full_next")?,
            full_next_desc: require_key(&mut get, "suite.tapzone.full_next_desc")?,
            l_shaped: require_key(&mut get, "suite.tapzone.l_shaped")?,
            l_shaped_desc: require_key(&mut get, "suite.tapzone.l_shaped_desc")?,
            swipe_only: require_key(&mut get, "suite.tapzone.swipe_only")?,
            swipe_only_desc: require_key(&mut get, "suite.tapzone.swipe_only_desc")?,
            diag_prev: require_key(&mut get, "suite.tapzone.diag_prev")?,
            diag_next: require_key(&mut get, "suite.tapzone.diag_next")?,
            diag_menu: require_key(&mut get, "suite.tapzone.diag_menu")?,
            diag_swipe: require_key(&mut get, "suite.tapzone.diag_swipe")?,
        })
    }
}

/// Search & in-book search page copy (`suite.search.*`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchStrings {
    pub placeholder: String,
    pub book_placeholder: String,
    pub recent: String,
    pub hot: String,
    pub searching: String,
    pub searching_book: String,
    pub searching_book_progress_fmt: String,
    pub results_head_fmt: String,
    pub book_results_head_fmt: String,
    pub empty_title_fmt: String,
}

impl SearchStrings {
    pub const REQUIRED_KEYS: &'static [&'static str] = &[
        "suite.search.placeholder",
        "suite.search.book_placeholder",
        "suite.search.recent",
        "suite.search.hot",
        "suite.search.searching",
        "suite.search.searching_book",
        "suite.search.searching_book_progress_fmt",
        "suite.search.results_head_fmt",
        "suite.search.book_results_head_fmt",
        "suite.search.empty_title_fmt",
    ];

    pub fn from_lookup(
        mut get: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            placeholder: require_key(&mut get, "suite.search.placeholder")?,
            book_placeholder: require_key(&mut get, "suite.search.book_placeholder")?,
            recent: require_key(&mut get, "suite.search.recent")?,
            hot: require_key(&mut get, "suite.search.hot")?,
            searching: require_key(&mut get, "suite.search.searching")?,
            searching_book: require_key(&mut get, "suite.search.searching_book")?,
            searching_book_progress_fmt: require_key(
                &mut get,
                "suite.search.searching_book_progress_fmt",
            )?,
            results_head_fmt: require_key(&mut get, "suite.search.results_head_fmt")?,
            book_results_head_fmt: require_key(&mut get, "suite.search.book_results_head_fmt")?,
            empty_title_fmt: require_key(&mut get, "suite.search.empty_title_fmt")?,
        })
    }

    pub fn empty_title(&self, query: &str) -> String {
        format_template(&self.empty_title_fmt, &[("query", query)])
    }

    pub fn results_head(&self, count: usize, sources: usize) -> String {
        let c = count.to_string();
        let s = sources.to_string();
        format_template(&self.results_head_fmt, &[("count", &c), ("sources", &s)])
    }

    pub fn book_results_head(&self, count: usize, chapters: usize) -> String {
        let c = count.to_string();
        let ch = chapters.to_string();
        format_template(
            &self.book_results_head_fmt,
            &[("count", &c), ("chapters", &ch)],
        )
    }

    pub fn searching_book_progress(&self, done: usize, total: usize) -> String {
        let d = done.to_string();
        let t = total.to_string();
        format_template(
            &self.searching_book_progress_fmt,
            &[("done", &d), ("total", &t)],
        )
    }
}

/// Book/comic detail strings (`suite.detail.*`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DetailStrings {
    pub book_title: String,
    pub comic_title: String,
    pub continue_reading: String,
    pub start_reading: String,
    pub add_shelf: String,
    pub in_shelf: String,
    pub add_follow: String,
    pub in_follow: String,
    pub cache: String,
    pub download: String,
    pub synopsis: String,
    pub filter_all: String,
    pub filter_unread: String,
    pub filter_cached: String,
    pub filter_downloaded: String,
    pub filter_bookmarks: String,
    pub chapter_count_fmt: String,
    pub status_read: String,
    pub status_reading_fmt: String,
    pub status_unread: String,
    pub status_cached: String,
    pub status_downloaded: String,
    pub status_locked: String,
    pub empty_chapters: String,
    pub empty_episodes: String,
    pub empty_bookmarks: String,
}

impl DetailStrings {
    pub const REQUIRED_KEYS: &'static [&'static str] = &[
        "suite.detail.book_title",
        "suite.detail.comic_title",
        "suite.detail.continue_reading",
        "suite.detail.start_reading",
        "suite.detail.add_shelf",
        "suite.detail.in_shelf",
        "suite.detail.add_follow",
        "suite.detail.in_follow",
        "suite.detail.cache",
        "suite.detail.download",
        "suite.detail.synopsis",
        "suite.detail.filter_all",
        "suite.detail.filter_unread",
        "suite.detail.filter_cached",
        "suite.detail.filter_downloaded",
        "suite.detail.filter_bookmarks",
        "suite.detail.chapter_count_fmt",
        "suite.detail.status_read",
        "suite.detail.status_reading_fmt",
        "suite.detail.status_unread",
        "suite.detail.status_cached",
        "suite.detail.status_downloaded",
        "suite.detail.status_locked",
        "suite.detail.empty_chapters",
        "suite.detail.empty_episodes",
        "suite.detail.empty_bookmarks",
    ];

    pub fn from_lookup(
        mut get: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            book_title: require_key(&mut get, "suite.detail.book_title")?,
            comic_title: require_key(&mut get, "suite.detail.comic_title")?,
            continue_reading: require_key(&mut get, "suite.detail.continue_reading")?,
            start_reading: require_key(&mut get, "suite.detail.start_reading")?,
            add_shelf: require_key(&mut get, "suite.detail.add_shelf")?,
            in_shelf: require_key(&mut get, "suite.detail.in_shelf")?,
            add_follow: require_key(&mut get, "suite.detail.add_follow")?,
            in_follow: require_key(&mut get, "suite.detail.in_follow")?,
            cache: require_key(&mut get, "suite.detail.cache")?,
            download: require_key(&mut get, "suite.detail.download")?,
            synopsis: require_key(&mut get, "suite.detail.synopsis")?,
            filter_all: require_key(&mut get, "suite.detail.filter_all")?,
            filter_unread: require_key(&mut get, "suite.detail.filter_unread")?,
            filter_cached: require_key(&mut get, "suite.detail.filter_cached")?,
            filter_downloaded: require_key(&mut get, "suite.detail.filter_downloaded")?,
            filter_bookmarks: require_key(&mut get, "suite.detail.filter_bookmarks")?,
            chapter_count_fmt: require_key(&mut get, "suite.detail.chapter_count_fmt")?,
            status_read: require_key(&mut get, "suite.detail.status_read")?,
            status_reading_fmt: require_key(&mut get, "suite.detail.status_reading_fmt")?,
            status_unread: require_key(&mut get, "suite.detail.status_unread")?,
            status_cached: require_key(&mut get, "suite.detail.status_cached")?,
            status_downloaded: require_key(&mut get, "suite.detail.status_downloaded")?,
            status_locked: require_key(&mut get, "suite.detail.status_locked")?,
            empty_chapters: require_key(&mut get, "suite.detail.empty_chapters")?,
            empty_episodes: require_key(&mut get, "suite.detail.empty_episodes")?,
            empty_bookmarks: require_key(&mut get, "suite.detail.empty_bookmarks")?,
        })
    }

    pub fn chapter_count(&self, count: usize) -> String {
        let s = count.to_string();
        format_template(&self.chapter_count_fmt, &[("count", &s)])
    }

    pub fn status_reading(&self, percent: u8) -> String {
        let s = percent.min(100).to_string();
        format_template(&self.status_reading_fmt, &[("percent", &s)])
    }
}

/// Sleep screen copy (`suite.sleep.*`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SleepStrings {
    pub wake_hint: String,
}

impl SleepStrings {
    pub const REQUIRED_KEYS: &'static [&'static str] = &["suite.sleep.wake_hint"];

    pub fn from_lookup(
        mut get: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            wake_hint: require_key(&mut get, "suite.sleep.wake_hint")?,
        })
    }
}

/// Scan-QR card copy (`suite.qr.*`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QrStrings {
    pub title: String,
    pub steps: String,
    pub expire_hint: String,
    pub refresh: String,
    pub alt_password: String,
}

impl QrStrings {
    pub const REQUIRED_KEYS: &'static [&'static str] = &[
        "suite.qr.title",
        "suite.qr.steps",
        "suite.qr.expire_hint",
        "suite.qr.refresh",
        "suite.qr.alt_password",
    ];

    pub fn from_lookup(
        mut get: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            title: require_key(&mut get, "suite.qr.title")?,
            steps: require_key(&mut get, "suite.qr.steps")?,
            expire_hint: require_key(&mut get, "suite.qr.expire_hint")?,
            refresh: require_key(&mut get, "suite.qr.refresh")?,
            alt_password: require_key(&mut get, "suite.qr.alt_password")?,
        })
    }
}

/// Complete App-injected string bundle for `kindle-app-shell`.
///
/// Intentionally does **not** implement `Default` (D1=C).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShellStrings {
    pub ui: UiStrings,
    pub common: CommonStrings,
    pub nav: NavStrings,
    pub shelf: ShelfStrings,
    pub settings: SettingsStrings,
    pub tap_zone: TapZoneStrings,
    pub search: SearchStrings,
    pub detail: DetailStrings,
    pub sleep: SleepStrings,
    pub qr: QrStrings,
}

impl ShellStrings {
    pub fn from_lookup(
        mut get: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            ui: UiStrings::from_lookup(&mut get)?,
            common: CommonStrings::from_lookup(&mut get)?,
            nav: NavStrings::from_lookup(&mut get)?,
            shelf: ShelfStrings::from_lookup(&mut get)?,
            settings: SettingsStrings::from_lookup(&mut get)?,
            tap_zone: TapZoneStrings::from_lookup(&mut get)?,
            search: SearchStrings::from_lookup(&mut get)?,
            detail: DetailStrings::from_lookup(&mut get)?,
            sleep: SleepStrings::from_lookup(&mut get)?,
            qr: QrStrings::from_lookup(&mut get)?,
        })
    }
}
