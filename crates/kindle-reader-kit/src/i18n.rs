//! Strict App-injected UI string tables for `kindle-reader-kit` (Decision D1=C,
//! 2026-12-25 handoff).
//!
//! Zero hardcoded user-visible UI strings exist in production reader chrome,
//! panels, drawers, chapter strip, status boxes, or lightbox code.

use kindle_eink_ui::i18n::{ListKitStrings, format_template};

fn require_key(
    get: &mut impl FnMut(&'static str) -> Option<String>,
    key: &'static str,
) -> Result<String, &'static str> {
    match get(key) {
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(key),
    }
}

/// Complete App-injected string bundle for `kindle-reader-kit`.
///
/// Intentionally does **not** implement `Default` (D1=C).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReaderStrings {
    pub list: ListKitStrings,
    pub back: String,
    pub cancel: String,
    pub retry: String,

    // Bottom bar kit tabs
    pub tab_toc: String,
    pub tab_display: String,
    pub tab_text: String,
    pub tab_comic: String,

    // Left drawer (TOC / Bookmarks)
    pub drawer_toc: String,
    pub drawer_bookmarks: String,
    pub drawer_bookmarks_empty_title: String,
    pub drawer_add_bookmark: String,

    // Display panel (shared with Settings -> Display & Refresh)
    pub display_frontlight: String,
    pub display_warmth: String,
    pub display_refresh: String,
    pub display_full_refresh_now: String,
    pub display_interval: String,
    pub display_appearance: String,
    pub dark_mode: String,
    pub rotate_180: String,
    pub refresh_hq: String,
    pub refresh_balanced: String,
    pub refresh_fast: String,
    pub refresh_kindle: String,
    pub interval_off: String,
    pub interval_3: String,
    pub interval_6: String,
    pub interval_10: String,
    pub interval_20: String,
    pub interval_every_page: String,

    // Text panel + in-panel font picker
    pub text_size: String,
    pub text_line_height: String,
    pub text_font: String,
    pub text_font_song: String,
    pub text_font_kai: String,
    pub text_font_hei: String,
    pub text_font_system: String,
    pub text_font_more: String,
    pub text_font_picker_title_fmt: String,
    pub text_font_import: String,
    pub text_font_src_builtin: String,
    pub text_font_src_system: String,
    pub text_font_src_downloaded: String,
    pub text_font_src_imported: String,
    pub text_margin: String,
    pub text_margin_compact: String,
    pub text_margin_standard: String,
    pub text_margin_wide: String,
    pub text_writing: String,
    pub text_writing_horiz: String,
    pub text_writing_vert: String,
    pub text_script: String,
    pub text_script_orig: String,
    pub text_script_simp: String,
    pub text_script_trad: String,
    pub text_typeset: String,
    pub text_justify: String,
    pub text_punct_squeeze: String,
    pub text_stylus: String,
    pub text_stylus_enable: String,
    pub text_stylus_undo: String,
    pub text_stylus_clear: String,

    // Comic panel
    pub comic_layout: String,
    pub comic_layout_single: String,
    pub comic_layout_strip: String,
    pub comic_layout_panel: String,
    pub comic_direction: String,
    pub comic_dir_rtl: String,
    pub comic_dir_ltr: String,
    pub comic_fit: String,
    pub comic_fit_page: String,
    pub comic_fit_width: String,
    pub comic_fit_cover: String,
    pub comic_dither: String,
    pub comic_dither_off: String,
    pub comic_dither_bayer8: String,
    pub comic_dither_blue: String,
    pub comic_dither_floyd: String,
    pub comic_contrast: String,
    pub comic_contrast_standard: String,
    pub comic_image: String,
    pub comic_smart_crop: String,
    pub comic_split_spread: String,
    pub comic_sharpen: String,
    pub comic_zoom_open: String,
    pub comic_zoom_reset: String,

    // Comic chapter strip
    pub strip_prev: String,
    pub strip_return: String,
    pub strip_next: String,

    // Lightbox
    pub lightbox_reset: String,

    // In-page loading & failure status boxes (`R14`, `R15`, `C9`, `C10`)
    pub loading_chapter: String,
    pub loading_page_fmt: String,
    pub failed_chapter: String,
    pub failed_page_fmt: String,
}

impl ReaderStrings {
    pub fn from_lookup(
        mut get: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            list: ListKitStrings::from_lookup(&mut get)?,
            back: require_key(&mut get, "suite.common.back")?,
            cancel: require_key(&mut get, "suite.common.cancel")?,
            retry: require_key(&mut get, "suite.common.retry")?,

            tab_toc: require_key(&mut get, "suite.reader.tab_toc")?,
            tab_display: require_key(&mut get, "suite.reader.tab_display")?,
            tab_text: require_key(&mut get, "suite.reader.tab_text")?,
            tab_comic: require_key(&mut get, "suite.reader.tab_comic")?,

            drawer_toc: require_key(&mut get, "suite.reader.drawer_toc")?,
            drawer_bookmarks: require_key(&mut get, "suite.reader.drawer_bookmarks")?,
            drawer_bookmarks_empty_title: require_key(
                &mut get,
                "suite.reader.drawer_bookmarks_empty_title",
            )?,
            drawer_add_bookmark: require_key(&mut get, "suite.reader.drawer_add_bookmark")?,

            display_frontlight: require_key(&mut get, "suite.reader.display_frontlight")?,
            display_warmth: require_key(&mut get, "suite.reader.display_warmth")?,
            display_refresh: require_key(&mut get, "suite.reader.display_refresh")?,
            display_full_refresh_now: require_key(
                &mut get,
                "suite.reader.display_full_refresh_now",
            )?,
            display_interval: require_key(&mut get, "suite.reader.display_interval")?,
            display_appearance: require_key(&mut get, "suite.reader.display_appearance")?,
            dark_mode: require_key(&mut get, "suite.settings.dark_mode")?,
            rotate_180: require_key(&mut get, "suite.settings.rotate_180")?,
            refresh_hq: require_key(&mut get, "suite.settings.refresh_hq")?,
            refresh_balanced: require_key(&mut get, "suite.settings.refresh_balanced")?,
            refresh_fast: require_key(&mut get, "suite.settings.refresh_fast")?,
            refresh_kindle: require_key(&mut get, "suite.settings.refresh_kindle")?,
            interval_off: require_key(&mut get, "suite.settings.full_refresh_off")?,
            interval_3: require_key(&mut get, "suite.settings.full_refresh_3")?,
            interval_6: require_key(&mut get, "suite.settings.full_refresh_6")?,
            interval_10: require_key(&mut get, "suite.settings.full_refresh_10")?,
            interval_20: require_key(&mut get, "suite.settings.full_refresh_20")?,
            interval_every_page: require_key(
                &mut get,
                "suite.settings.full_refresh_every_page",
            )?,

            text_size: require_key(&mut get, "suite.reader.text_size")?,
            text_line_height: require_key(&mut get, "suite.reader.text_line_height")?,
            text_font: require_key(&mut get, "suite.reader.text_font")?,
            text_font_song: require_key(&mut get, "suite.reader.text_font_song")?,
            text_font_kai: require_key(&mut get, "suite.reader.text_font_kai")?,
            text_font_hei: require_key(&mut get, "suite.reader.text_font_hei")?,
            text_font_system: require_key(&mut get, "suite.reader.text_font_system")?,
            text_font_more: require_key(&mut get, "suite.reader.text_font_more")?,
            text_font_picker_title_fmt: require_key(
                &mut get,
                "suite.reader.text_font_picker_title_fmt",
            )?,
            text_font_import: require_key(&mut get, "suite.reader.text_font_import")?,
            text_font_src_builtin: require_key(&mut get, "suite.reader.text_font_src_builtin")?,
            text_font_src_system: require_key(&mut get, "suite.reader.text_font_src_system")?,
            text_font_src_downloaded: require_key(
                &mut get,
                "suite.reader.text_font_src_downloaded",
            )?,
            text_font_src_imported: require_key(&mut get, "suite.reader.text_font_src_imported")?,
            text_margin: require_key(&mut get, "suite.reader.text_margin")?,
            text_margin_compact: require_key(&mut get, "suite.reader.text_margin_compact")?,
            text_margin_standard: require_key(&mut get, "suite.reader.text_margin_standard")?,
            text_margin_wide: require_key(&mut get, "suite.reader.text_margin_wide")?,
            text_writing: require_key(&mut get, "suite.reader.text_writing")?,
            text_writing_horiz: require_key(&mut get, "suite.reader.text_writing_horiz")?,
            text_writing_vert: require_key(&mut get, "suite.reader.text_writing_vert")?,
            text_script: require_key(&mut get, "suite.reader.text_script")?,
            text_script_orig: require_key(&mut get, "suite.reader.text_script_orig")?,
            text_script_simp: require_key(&mut get, "suite.reader.text_script_simp")?,
            text_script_trad: require_key(&mut get, "suite.reader.text_script_trad")?,
            text_typeset: require_key(&mut get, "suite.reader.text_typeset")?,
            text_justify: require_key(&mut get, "suite.reader.text_justify")?,
            text_punct_squeeze: require_key(&mut get, "suite.reader.text_punct_squeeze")?,
            text_stylus: require_key(&mut get, "suite.reader.text_stylus")?,
            text_stylus_enable: require_key(&mut get, "suite.reader.text_stylus_enable")?,
            text_stylus_undo: require_key(&mut get, "suite.reader.text_stylus_undo")?,
            text_stylus_clear: require_key(&mut get, "suite.reader.text_stylus_clear")?,

            comic_layout: require_key(&mut get, "suite.reader.comic_layout")?,
            comic_layout_single: require_key(&mut get, "suite.reader.comic_layout_single")?,
            comic_layout_strip: require_key(&mut get, "suite.reader.comic_layout_strip")?,
            comic_layout_panel: require_key(&mut get, "suite.reader.comic_layout_panel")?,
            comic_direction: require_key(&mut get, "suite.reader.comic_direction")?,
            comic_dir_rtl: require_key(&mut get, "suite.reader.comic_dir_rtl")?,
            comic_dir_ltr: require_key(&mut get, "suite.reader.comic_dir_ltr")?,
            comic_fit: require_key(&mut get, "suite.reader.comic_fit")?,
            comic_fit_page: require_key(&mut get, "suite.reader.comic_fit_page")?,
            comic_fit_width: require_key(&mut get, "suite.reader.comic_fit_width")?,
            comic_fit_cover: require_key(&mut get, "suite.reader.comic_fit_cover")?,
            comic_dither: require_key(&mut get, "suite.reader.comic_dither")?,
            comic_dither_off: require_key(&mut get, "suite.reader.comic_dither_off")?,
            comic_dither_bayer8: require_key(&mut get, "suite.reader.comic_dither_bayer8")?,
            comic_dither_blue: require_key(&mut get, "suite.reader.comic_dither_blue")?,
            comic_dither_floyd: require_key(&mut get, "suite.reader.comic_dither_floyd")?,
            comic_contrast: require_key(&mut get, "suite.reader.comic_contrast")?,
            comic_contrast_standard: require_key(
                &mut get,
                "suite.reader.comic_contrast_standard",
            )?,
            comic_image: require_key(&mut get, "suite.reader.comic_image")?,
            comic_smart_crop: require_key(&mut get, "suite.reader.comic_smart_crop")?,
            comic_split_spread: require_key(&mut get, "suite.reader.comic_split_spread")?,
            comic_sharpen: require_key(&mut get, "suite.reader.comic_sharpen")?,
            comic_zoom_open: require_key(&mut get, "suite.reader.comic_zoom_open")?,
            comic_zoom_reset: require_key(&mut get, "suite.reader.comic_zoom_reset")?,

            strip_prev: require_key(&mut get, "suite.reader.strip_prev")?,
            strip_return: require_key(&mut get, "suite.reader.strip_return")?,
            strip_next: require_key(&mut get, "suite.reader.strip_next")?,

            lightbox_reset: require_key(&mut get, "suite.reader.lightbox_reset")?,

            loading_chapter: require_key(&mut get, "suite.reader.loading_chapter")?,
            loading_page_fmt: require_key(&mut get, "suite.reader.loading_comic_page_fmt")?,
            failed_chapter: require_key(&mut get, "suite.reader.failed_chapter")?,
            failed_page_fmt: require_key(&mut get, "suite.reader.failed_comic_page_fmt")?,
        })
    }

    pub fn font_picker_title(&self, count: usize) -> String {
        let s = count.to_string();
        format_template(&self.text_font_picker_title_fmt, &[("count", &s)])
    }

    pub fn loading_page(&self, page_1based: usize) -> String {
        let s = page_1based.max(1).to_string();
        format_template(&self.loading_page_fmt, &[("page", &s)])
    }

    pub fn failed_page(&self, page_1based: usize) -> String {
        let s = page_1based.max(1).to_string();
        format_template(&self.failed_page_fmt, &[("page", &s)])
    }
}

#[cfg(test)]
pub(crate) fn zh_cn_reader_strings_fixture() -> ReaderStrings {
    let raw = include_str!("../../../docs/design-handoff/i18n-zh-CN.json");
    let mut map = std::collections::BTreeMap::new();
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
    ReaderStrings::from_lookup(|k| map.get(k).cloned())
        .expect("canonical docs/design-handoff/i18n-zh-CN.json must cover all ReaderStrings keys")
}
