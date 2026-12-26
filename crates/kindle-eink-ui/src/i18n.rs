//! Strict App-injected UI string tables for `kindle-eink-ui` (Decision D1=C).
//!
//! Production `kindle-eink-ui` widgets never embed hardcoded user-visible copy
//! (neither Chinese nor English). Host applications construct [`UiStrings`]
//! once at startup (or on language change) from their own `assets/i18n/*.json`
//! resources via [`UiStrings::from_lookup`].

/// Format a template containing `{name}` placeholders using zero external
/// dependencies so word order adapts cleanly across Chinese, English, and
/// Japanese translations.
pub fn format_template(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = template.to_owned();
    for (name, replacement) in values {
        let mut needle = String::with_capacity(name.len() + 2);
        needle.push('{');
        needle.push_str(name);
        needle.push('}');
        out = out.replace(&needle, replacement);
    }
    out
}

fn require_key(
    get: &mut impl FnMut(&'static str) -> Option<String>,
    key: &'static str,
) -> Result<String, &'static str> {
    match get(key) {
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(key),
    }
}

/// App-injected labels for [`crate::widgets::touch_keyboard`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyboardStrings {
    pub mode_zh: String,
    pub mode_en: String,
    pub mode_num: String,
    pub mode_abc: String,
    pub space_pinyin: String,
    pub space_en: String,
}

impl KeyboardStrings {
    /// Canonical `suite.*` i18n keys required to build [`KeyboardStrings`].
    pub const REQUIRED_KEYS: &'static [&'static str] = &[
        "suite.kb.mode_zh",
        "suite.kb.mode_en",
        "suite.kb.mode_num",
        "suite.kb.mode_abc",
        "suite.kb.space_pinyin",
        "suite.kb.space_en",
    ];

    /// Build [`KeyboardStrings`] by looking up every required key. Returns
    /// `Err(missing_key)` if any key is missing or resolves to an empty string.
    pub fn from_lookup(
        mut get: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            mode_zh: require_key(&mut get, "suite.kb.mode_zh")?,
            mode_en: require_key(&mut get, "suite.kb.mode_en")?,
            mode_num: require_key(&mut get, "suite.kb.mode_num")?,
            mode_abc: require_key(&mut get, "suite.kb.mode_abc")?,
            space_pinyin: require_key(&mut get, "suite.kb.space_pinyin")?,
            space_en: require_key(&mut get, "suite.kb.space_en")?,
        })
    }
}

/// App-injected labels and format templates for the shared List Kit
/// (`widgets::list_kit` and `widgets::nav::filter_tab_strip`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListKitStrings {
    pub sort_asc: String,
    pub sort_desc: String,
    pub select: String,
    pub select_page_all: String,
    pub deselect_page_all: String,
    pub select_all: String,
    pub deselect_all: String,
    pub selected_count_fmt: String,
    pub selected_episodes_fmt: String,
    pub cache_count_fmt: String,
    pub download_count_fmt: String,
    pub delete_count_fmt: String,
    pub jump_page_fmt: String,
    pub episode_num_fmt: String,
    pub bookmark_count_fmt: String,
    pub bookmark_deleted: String,
    pub bookmark_restore: String,
    pub more_overflow: String,
}

impl ListKitStrings {
    /// Canonical `suite.*` i18n keys required to build [`ListKitStrings`].
    pub const REQUIRED_KEYS: &'static [&'static str] = &[
        "suite.list.sort_asc",
        "suite.list.sort_desc",
        "suite.list.select",
        "suite.list.select_page_all",
        "suite.list.deselect_page_all",
        "suite.list.select_all",
        "suite.list.deselect_all",
        "suite.list.selected_count_fmt",
        "suite.list.selected_episodes_fmt",
        "suite.list.cache_count_fmt",
        "suite.list.download_count_fmt",
        "suite.list.delete_count_fmt",
        "suite.list.jump_page_fmt",
        "suite.list.episode_num_fmt",
        "suite.list.bookmark_count_fmt",
        "suite.list.bookmark_deleted",
        "suite.list.bookmark_restore",
        "suite.list.more_overflow",
    ];

    /// Build [`ListKitStrings`] by looking up every required key.
    pub fn from_lookup(
        mut get: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            sort_asc: require_key(&mut get, "suite.list.sort_asc")?,
            sort_desc: require_key(&mut get, "suite.list.sort_desc")?,
            select: require_key(&mut get, "suite.list.select")?,
            select_page_all: require_key(&mut get, "suite.list.select_page_all")?,
            deselect_page_all: require_key(&mut get, "suite.list.deselect_page_all")?,
            select_all: require_key(&mut get, "suite.list.select_all")?,
            deselect_all: require_key(&mut get, "suite.list.deselect_all")?,
            selected_count_fmt: require_key(&mut get, "suite.list.selected_count_fmt")?,
            selected_episodes_fmt: require_key(&mut get, "suite.list.selected_episodes_fmt")?,
            cache_count_fmt: require_key(&mut get, "suite.list.cache_count_fmt")?,
            download_count_fmt: require_key(&mut get, "suite.list.download_count_fmt")?,
            delete_count_fmt: require_key(&mut get, "suite.list.delete_count_fmt")?,
            jump_page_fmt: require_key(&mut get, "suite.list.jump_page_fmt")?,
            episode_num_fmt: require_key(&mut get, "suite.list.episode_num_fmt")?,
            bookmark_count_fmt: require_key(&mut get, "suite.list.bookmark_count_fmt")?,
            bookmark_deleted: require_key(&mut get, "suite.list.bookmark_deleted")?,
            bookmark_restore: require_key(&mut get, "suite.list.bookmark_restore")?,
            more_overflow: require_key(&mut get, "suite.list.more_overflow")?,
        })
    }

    pub fn selected_count(&self, count: usize) -> String {
        let s = count.to_string();
        format_template(&self.selected_count_fmt, &[("count", &s)])
    }

    pub fn selected_episodes(&self, count: usize) -> String {
        let s = count.to_string();
        format_template(&self.selected_episodes_fmt, &[("count", &s)])
    }

    pub fn cache_count(&self, count: usize) -> String {
        let s = count.to_string();
        format_template(&self.cache_count_fmt, &[("count", &s)])
    }

    pub fn download_count(&self, count: usize) -> String {
        let s = count.to_string();
        format_template(&self.download_count_fmt, &[("count", &s)])
    }

    pub fn delete_count(&self, count: usize) -> String {
        let s = count.to_string();
        format_template(&self.delete_count_fmt, &[("count", &s)])
    }

    pub fn jump_page(&self, page: usize) -> String {
        let s = page.to_string();
        format_template(&self.jump_page_fmt, &[("page", &s)])
    }

    pub fn episode_num(&self, num: usize) -> String {
        let s = num.to_string();
        format_template(&self.episode_num_fmt, &[("num", &s)])
    }

    pub fn bookmark_count(&self, count: usize) -> String {
        let s = count.to_string();
        format_template(&self.bookmark_count_fmt, &[("count", &s)])
    }
}

/// Combined App-injected UI strings for `kindle-eink-ui`.
///
/// Intentionally does **not** implement `Default` so host apps can never
/// accidentally ship unlocalized fallback copy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UiStrings {
    pub keyboard: KeyboardStrings,
    pub list: ListKitStrings,
}

impl UiStrings {
    /// Build [`UiStrings`] from an App i18n lookup closure.
    pub fn from_lookup(
        mut get: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            keyboard: KeyboardStrings::from_lookup(&mut get)?,
            list: ListKitStrings::from_lookup(&mut get)?,
        })
    }

    /// Iterate over every required `suite.*` key for `kindle-eink-ui`.
    pub fn required_keys() -> impl Iterator<Item = &'static str> {
        KeyboardStrings::REQUIRED_KEYS
            .iter()
            .chain(ListKitStrings::REQUIRED_KEYS.iter())
            .copied()
    }
}

/// Minimal zero-dependency flat JSON string-object parser used exclusively by
/// unit tests to load `docs/design-handoff/i18n-zh-CN.json`.
#[cfg(test)]
pub(crate) fn parse_flat_json_strings(raw: &str) -> std::collections::BTreeMap<String, String> {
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
                if *pos >= bytes.len() {
                    return None;
                }
                match bytes[*pos] {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    other => out.push(other as char),
                }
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

#[cfg(test)]
impl UiStrings {
    /// Load the canonical zh-CN design handoff fixture strictly for unit tests.
    pub(crate) fn zh_cn_test_fixture() -> Self {
        let map = parse_flat_json_strings(include_str!("../../../docs/design-handoff/i18n-zh-CN.json"));
        Self::from_lookup(|key| map.get(key).cloned())
            .expect("canonical docs/design-handoff/i18n-zh-CN.json must cover all UiStrings keys")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_zh_cn_handoff_covers_all_ui_strings_and_formats_templates() {
        let strings = UiStrings::zh_cn_test_fixture();
        assert_eq!(strings.keyboard.mode_zh, "中");
        assert_eq!(strings.keyboard.space_pinyin, "拼音");
        assert_eq!(strings.list.selected_count(3), "已选 3 章");
        assert_eq!(strings.list.jump_page(12), "第 12 页");
        assert_eq!(strings.list.episode_num(23), "第 23 话");
        assert_eq!(strings.list.bookmark_count(4), "4 条");
    }

    #[test]
    fn from_lookup_rejects_missing_or_empty_keys() {
        assert_eq!(
            KeyboardStrings::from_lookup(|_| None),
            Err("suite.kb.mode_zh")
        );
        assert_eq!(
            KeyboardStrings::from_lookup(|k| {
                if k == "suite.kb.mode_en" {
                    Some(String::new())
                } else {
                    Some("x".to_owned())
                }
            }),
            Err("suite.kb.mode_en")
        );
    }
}
