//! Zero-dependency offline Pinyin IME and soft-keyboard input state machine
//! shared across `aidokuForKindle`, `weread`, and `bilicomics`.
//!
//! Callers supply their own dictionary TSV bytes (for example embedded in
//! `.rodata.cold_deferred` via `kindle_fonts::cold_deferred_bytes!` or lazily
//! decompressed from `.tsv.gz`) so startup page faults stay zero until the user
//! actually types ASCII Pinyin letters.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;

pub const DEFAULT_PAGE_SIZE: usize = 8;
pub const MAX_COMPOSITION: usize = 64;
pub const MAX_CANDIDATES: usize = 128;
pub const KIME_MAGIC: &[u8; 8] = b"KIME0001";
pub const DEFAULT_SHARED_KIME_PATH: &str = "/var/local/kindle-shared/pinyin/dict.kime";
pub const DEFAULT_SHARED_DICTIONARY_PATH: &str = "/var/local/kindle-shared/pinyin/dictionary.tsv";
/// Maximum dictionary file size loaded by [`Dictionary::from_file`] (32 MiB).
pub const MAX_DICTIONARY_FILE_BYTES: usize = 32 * 1024 * 1024;
const KIME_HEADER_LEN: usize = 20;
const KIME_GROUP_RECORD_LEN: usize = 16;
const KIME_ENTRY_RECORD_LEN: usize = 12;
const BEAM_WIDTH: usize = 12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputLanguage {
    #[default]
    Chinese,
    English,
    Numeric,
}

impl InputLanguage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chinese => "zh",
            Self::English => "en",
            Self::Numeric => "numeric",
        }
    }

    pub fn from_mode(mode: &str) -> Self {
        match mode {
            "english" | "en" => Self::English,
            "numbers" | "numeric" => Self::Numeric,
            _ => Self::Chinese,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputIntent {
    None,
    Changed,
    Submit,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputLimitError {
    pub maximum_scalars: usize,
}

impl fmt::Display for InputLimitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the input exceeds its allowance of {} Unicode scalars",
            self.maximum_scalars
        )
    }
}

impl std::error::Error for InputLimitError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub text: String,
    /// Number of original ASCII composition characters consumed by this choice.
    pub consumed: usize,
    pub spelling: String,
}

/// Error returned when parsing a raw byte buffer into a [`Dictionary`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DictionaryError {
    InvalidUtf8(std::str::Utf8Error),
    TooLarge,
}

impl fmt::Display for DictionaryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUtf8(err) => write!(f, "dictionary payload is not valid UTF-8: {err}"),
            Self::TooLarge => f.write_str("dictionary payload exceeds maximum supported byte size"),
        }
    }
}

impl std::error::Error for DictionaryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidUtf8(err) => Some(err),
            Self::TooLarge => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    text_start: u32,
    text_len: u32,
    rank: u32,
}

#[derive(Clone, Copy, Debug)]
struct KeyGroup {
    key_start: u32,
    key_len: u32,
    entry_start: u32,
    entry_len: u32,
}

#[derive(Clone)]
enum DictStorage {
    Parsed {
        backing: Cow<'static, str>,
        groups: Vec<KeyGroup>,
        entries: Vec<Entry>,
    },
    /// Zero-copy view directly over a validated `KIME0001` binary buffer
    /// (including `MAP_SHARED` read-only `mmap` backing passed by the caller).
    ZeroCopyKime {
        bytes: Arc<dyn AsRef<[u8]> + Send + Sync>,
        group_count: usize,
        entry_count: usize,
        entries_start: usize,
        str_start: usize,
        str_len: usize,
    },
}

impl fmt::Debug for DictStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parsed { groups, entries, .. } => f
                .debug_struct("DictStorage::Parsed")
                .field("groups", &groups.len())
                .field("entries", &entries.len())
                .finish(),
            Self::ZeroCopyKime {
                group_count,
                entry_count,
                str_len,
                ..
            } => f
                .debug_struct("DictStorage::ZeroCopyKime")
                .field("group_count", group_count)
                .field("entry_count", entry_count)
                .field("str_len", str_len)
                .finish(),
        }
    }
}

/// Offline TSV or zero-copy `KIME0001` Pinyin dictionary (`pinyin\ttext\trank`).
///
/// Backed either by a single [`Cow<'static, str>`] buffer + flat offset tables
/// (for TSV input) or directly by a validated `KIME0001` byte backing (such as
/// a `MAP_SHARED` `mmap` mapping) with zero heap deserialization.
#[derive(Clone, Debug)]
pub struct Dictionary {
    storage: DictStorage,
    max_key_length: usize,
}

impl Default for Dictionary {
    fn default() -> Self {
        Self::empty()
    }
}

impl Dictionary {
    /// Construct an empty dictionary containing zero entries.
    pub const fn empty() -> Self {
        Self {
            storage: DictStorage::Parsed {
                backing: Cow::Borrowed(""),
                groups: Vec::new(),
                entries: Vec::new(),
            },
            max_key_length: 1,
        }
    }

    /// Parse a UTF-8 TSV dictionary (`key\ttext\trank`) from either a static
    /// string or a dynamically loaded buffer without leaking memory.
    /// Invalid or non-ASCII-lowercase lines are skipped safely.
    pub fn from_tsv(tsv: &str) -> Self {
        Self::from_cow(Cow::Owned(tsv.to_owned()))
    }

    /// Parse a `'static` UTF-8 TSV dictionary without copying the backing text.
    pub fn from_static_tsv(tsv: &'static str) -> Self {
        Self::from_cow(Cow::Borrowed(tsv))
    }

    /// Parse a UTF-8 TSV dictionary backed by an owned or static [`Cow`].
    pub fn from_cow(tsv: Cow<'static, str>) -> Self {
        if tsv.len() > u32::MAX as usize {
            return Self::empty();
        }
        let (groups, entries, max_key_length) = {
            let raw = tsv.as_ref();
            let bytes = raw.as_bytes();
            let mut cursor = if raw.starts_with('\u{feff}') {
                '\u{feff}'.len_utf8()
            } else {
                0
            };
            let mut rows: Vec<(u32, u32, Entry)> = Vec::new();
            let mut max_key_length = 1usize;

            while cursor < bytes.len() {
                let line_start = cursor;
                while cursor < bytes.len() && bytes[cursor] != b'\n' {
                    cursor += 1;
                }
                let mut line_end = cursor;
                if line_end > line_start && bytes[line_end - 1] == b'\r' {
                    line_end -= 1;
                }
                if cursor < bytes.len() && bytes[cursor] == b'\n' {
                    cursor += 1;
                }
                let line = &raw[line_start..line_end];
                let Some(tab1) = line.find('\t') else {
                    continue;
                };
                let rest1 = &line[tab1 + 1..];
                let Some(tab2) = rest1.find('\t') else {
                    continue;
                };
                let key_start = line_start;
                let key_len = tab1;
                let text_start = line_start + tab1 + 1;
                let text_len = tab2;
                let rank_field = rest1[tab2 + 1..].split('\t').next().unwrap_or("");
                let key = &raw[key_start..key_start + key_len];
                let text = &raw[text_start..text_start + text_len];
                if key.is_empty()
                    || text.is_empty()
                    || !key.bytes().all(|c| c.is_ascii_lowercase())
                {
                    continue;
                }
                let Ok(rank) = rank_field.parse::<u32>() else {
                    continue;
                };
                max_key_length = max_key_length.max(key_len);
                rows.push((
                    key_start as u32,
                    key_len as u32,
                    Entry {
                        text_start: text_start as u32,
                        text_len: text_len as u32,
                        rank,
                    },
                ));
            }

            rows.sort_by(|left, right| {
                let l_key = &raw[left.0 as usize..left.0 as usize + left.1 as usize];
                let r_key = &raw[right.0 as usize..right.0 as usize + right.1 as usize];
                l_key.cmp(r_key).then_with(|| left.2.rank.cmp(&right.2.rank))
            });

            let mut groups: Vec<KeyGroup> = Vec::new();
            let mut entries: Vec<Entry> = Vec::with_capacity(rows.len());
            let mut seen_texts: HashSet<&str> = HashSet::new();
            let mut idx = 0usize;
            while idx < rows.len() {
                let (key_start, key_len, _) = rows[idx];
                let key = &raw[key_start as usize..key_start as usize + key_len as usize];
                let entry_start = entries.len() as u32;
                seen_texts.clear();
                while idx < rows.len() {
                    let (cur_start, cur_len, entry) = rows[idx];
                    let cur_key = &raw[cur_start as usize..cur_start as usize + cur_len as usize];
                    if cur_key != key {
                        break;
                    }
                    let text = &raw[entry.text_start as usize
                        ..entry.text_start as usize + entry.text_len as usize];
                    if seen_texts.insert(text) {
                        entries.push(entry);
                    }
                    idx += 1;
                }
                let entry_len = (entries.len() as u32) - entry_start;
                groups.push(KeyGroup {
                    key_start,
                    key_len,
                    entry_start,
                    entry_len,
                });
            }
            (groups, entries, max_key_length)
        };

        Self {
            storage: DictStorage::Parsed {
                backing: tsv,
                groups,
                entries,
            },
            max_key_length,
        }
    }

    /// Parse a UTF-8 TSV dictionary from raw bytes without leaking memory.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DictionaryError> {
        if bytes.len() > u32::MAX as usize {
            return Err(DictionaryError::TooLarge);
        }
        let text = std::str::from_utf8(bytes).map_err(DictionaryError::InvalidUtf8)?;
        Ok(Self::from_tsv(text))
    }

    /// Serialize this dictionary into the compact, pre-sorted `KIME0001` binary
    /// format for instant zero-sort loading on Kindle.
    ///
    /// Layout (all integers little-endian):
    /// - Header (20 bytes): `b"KIME0001"` + `u32 group_count` + `u32 entry_count`
    ///   + `u32 string_table_bytes`.
    /// - `group_count` records of `(key_off: u32, key_len: u32, entry_start: u32, entry_len: u32)`.
    /// - `entry_count` records of `(word_off: u32, word_len: u32, rank: u32)`.
    /// - Raw UTF-8 string table (`string_table_bytes` bytes).
    pub fn to_kime_bytes(&self) -> Vec<u8> {
        if let DictStorage::ZeroCopyKime { bytes, .. } = &self.storage {
            return (**bytes).as_ref().to_vec();
        }
        let g_count = self.key_count();
        let mut string_table: Vec<u8> = Vec::new();
        let mut groups_out: Vec<(u32, u32, u32, u32)> = Vec::with_capacity(g_count);
        let mut entries_out: Vec<(u32, u32, u32)> = Vec::with_capacity(self.entry_count());

        for g_idx in 0..g_count {
            let group = self.group_at(g_idx);
            let key = self.slice(group.key_start, group.key_len);
            let key_off = string_table.len() as u32;
            let key_len = key.len() as u32;
            string_table.extend_from_slice(key.as_bytes());

            let entry_start = entries_out.len() as u32;
            let start = group.entry_start as usize;
            let end = start + (group.entry_len as usize);
            for e_idx in start..end {
                let entry = self.entry_at(e_idx);
                let word = self.slice(entry.text_start, entry.text_len);
                let word_off = string_table.len() as u32;
                let word_len = word.len() as u32;
                string_table.extend_from_slice(word.as_bytes());
                entries_out.push((word_off, word_len, entry.rank));
            }
            let entry_len = (entries_out.len() as u32) - entry_start;
            groups_out.push((key_off, key_len, entry_start, entry_len));
        }

        let total = KIME_HEADER_LEN
            + groups_out.len() * KIME_GROUP_RECORD_LEN
            + entries_out.len() * KIME_ENTRY_RECORD_LEN
            + string_table.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(KIME_MAGIC);
        out.extend_from_slice(&(groups_out.len() as u32).to_le_bytes());
        out.extend_from_slice(&(entries_out.len() as u32).to_le_bytes());
        out.extend_from_slice(&(string_table.len() as u32).to_le_bytes());

        for (key_off, key_len, entry_start, entry_len) in groups_out {
            out.extend_from_slice(&key_off.to_le_bytes());
            out.extend_from_slice(&key_len.to_le_bytes());
            out.extend_from_slice(&entry_start.to_le_bytes());
            out.extend_from_slice(&entry_len.to_le_bytes());
        }
        for (word_off, word_len, rank) in entries_out {
            out.extend_from_slice(&word_off.to_le_bytes());
            out.extend_from_slice(&word_len.to_le_bytes());
            out.extend_from_slice(&rank.to_le_bytes());
        }
        out.extend_from_slice(&string_table);
        out
    }

    /// Validate and wrap a pre-sorted `KIME0001` binary buffer in-place with
    /// **zero heap table/string deserialization**.
    ///
    /// Callers with an `mmap`-backed buffer (such as `kindle_fonts::MmapSharedAsset`)
    /// can pass it as `Arc<dyn AsRef<[u8]> + Send + Sync>` for shared read-only
    /// zero-copy lookups across Kindle apps.
    pub fn from_kime_backing(backing: Arc<dyn AsRef<[u8]> + Send + Sync>) -> io::Result<Self> {
        let invalid = |msg: &str| io::Error::new(io::ErrorKind::InvalidData, msg);
        let bytes = (*backing).as_ref();
        if bytes.len() < KIME_HEADER_LEN || &bytes[0..8] != KIME_MAGIC {
            return Err(invalid("invalid KIME0001 header magic"));
        }
        let read_u32 = |off: usize| -> u32 {
            u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
        };
        let group_count = read_u32(8) as usize;
        let entry_count = read_u32(12) as usize;
        let string_table_bytes = read_u32(16) as usize;

        let groups_bytes = group_count
            .checked_mul(KIME_GROUP_RECORD_LEN)
            .ok_or_else(|| invalid("KIME0001 group table size overflow"))?;
        let entries_bytes = entry_count
            .checked_mul(KIME_ENTRY_RECORD_LEN)
            .ok_or_else(|| invalid("KIME0001 entry table size overflow"))?;
        let entries_start = KIME_HEADER_LEN
            .checked_add(groups_bytes)
            .ok_or_else(|| invalid("KIME0001 offset overflow"))?;
        let str_start = entries_start
            .checked_add(entries_bytes)
            .ok_or_else(|| invalid("KIME0001 string table offset overflow"))?;
        let total_len = str_start
            .checked_add(string_table_bytes)
            .ok_or_else(|| invalid("KIME0001 total size overflow"))?;
        if bytes.len() != total_len {
            return Err(invalid("KIME0001 byte length does not match header"));
        }

        let str_slice = std::str::from_utf8(&bytes[str_start..total_len])
            .map_err(|_| invalid("KIME0001 string table is not valid UTF-8"))?;
        let str_len = str_slice.len();

        for idx in 0..entry_count {
            let off = entries_start + idx * KIME_ENTRY_RECORD_LEN;
            let word_off = read_u32(off);
            let word_len = read_u32(off + 4);
            let start = word_off as usize;
            let end = start
                .checked_add(word_len as usize)
                .ok_or_else(|| invalid("KIME0001 word slice overflow"))?;
            if word_len == 0
                || end > str_len
                || !str_slice.is_char_boundary(start)
                || !str_slice.is_char_boundary(end)
            {
                return Err(invalid("KIME0001 entry word offset out of bounds"));
            }
        }

        let mut max_key_length = 1usize;
        let mut prev_key: Option<&str> = None;
        for idx in 0..group_count {
            let off = KIME_HEADER_LEN + idx * KIME_GROUP_RECORD_LEN;
            let key_off = read_u32(off);
            let key_len = read_u32(off + 4);
            let entry_start = read_u32(off + 8);
            let entry_len = read_u32(off + 12);

            let k_start = key_off as usize;
            let k_end = k_start
                .checked_add(key_len as usize)
                .ok_or_else(|| invalid("KIME0001 key slice overflow"))?;
            if key_len == 0
                || k_end > str_len
                || !str_slice.is_char_boundary(k_start)
                || !str_slice.is_char_boundary(k_end)
            {
                return Err(invalid("KIME0001 group key offset out of bounds"));
            }
            let e_end = (entry_start as usize)
                .checked_add(entry_len as usize)
                .ok_or_else(|| invalid("KIME0001 group entry range overflow"))?;
            if e_end > entry_count {
                return Err(invalid("KIME0001 group entry range out of bounds"));
            }
            let key = &str_slice[k_start..k_end];
            if let Some(prev) = prev_key
                && key <= prev
            {
                return Err(invalid("KIME0001 group keys are not strictly sorted"));
            }
            prev_key = Some(key);
            max_key_length = max_key_length.max(key_len as usize);
        }

        Ok(Self {
            storage: DictStorage::ZeroCopyKime {
                bytes: backing,
                group_count,
                entry_count,
                entries_start,
                str_start,
                str_len,
            },
            max_key_length,
        })
    }

    /// Decode a pre-sorted `KIME0001` binary dictionary without sorting or
    /// per-entry heap allocation, validating all offsets, UTF-8 boundaries, and
    /// lexicographic group ordering.
    pub fn from_kime_bytes(bytes: &[u8]) -> io::Result<Self> {
        let owned: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(bytes.to_vec());
        Self::from_kime_backing(owned)
    }

    /// Returns `true` iff this dictionary is served directly from a zero-copy
    /// `KIME0001` byte backing (no deserialized `Vec<KeyGroup>`/`Vec<Entry>`).
    #[inline]
    pub fn is_zero_copy_kime(&self) -> bool {
        matches!(self.storage, DictStorage::ZeroCopyKime { .. })
    }

    /// Load a compact binary `KIME0001` dictionary from disk (capped at
    /// [`MAX_DICTIONARY_FILE_BYTES`]).
    pub fn from_kime_file(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let mut buf = Vec::new();
        file.take((MAX_DICTIONARY_FILE_BYTES as u64) + 1)
            .read_to_end(&mut buf)?;
        if buf.len() > MAX_DICTIONARY_FILE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "dictionary file exceeds MAX_DICTIONARY_FILE_BYTES",
            ));
        }
        Self::from_kime_bytes(&buf)
    }

    /// Load a dictionary from disk (auto-detecting `KIME0001` binary vs UTF-8
    /// TSV, capped at [`MAX_DICTIONARY_FILE_BYTES`]).
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let mut buf = Vec::new();
        file.take((MAX_DICTIONARY_FILE_BYTES as u64) + 1)
            .read_to_end(&mut buf)?;
        if buf.len() > MAX_DICTIONARY_FILE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "dictionary file exceeds MAX_DICTIONARY_FILE_BYTES",
            ));
        }
        if buf.starts_with(KIME_MAGIC) {
            return Self::from_kime_bytes(&buf);
        }
        let text = String::from_utf8(buf).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("dictionary file is not valid UTF-8: {err}"),
            )
        })?;
        Ok(Self::from_cow(Cow::Owned(text)))
    }

    /// Load the first readable, non-empty shared dictionary from `shared_paths`
    /// (for example `/var/local/kindle-shared/pinyin/dict.kime` or
    /// `dictionary.tsv`), falling back to `fallback_tsv` or an empty dictionary
    /// if none are available.
    pub fn load_shared_or_embedded(shared_paths: &[&Path], fallback_tsv: Option<&str>) -> Self {
        for path in shared_paths {
            if let Ok(dict) = Self::from_file(path)
                && !dict.is_empty()
            {
                return dict;
            }
        }
        fallback_tsv.map(Self::from_tsv).unwrap_or_else(Self::empty)
    }

    /// Process-wide lazily loaded shared Pinyin dictionary probing:
    /// `KINDLE_PINYIN_DICT` env override -> `/var/local/kindle-shared/pinyin/dict.kime`
    /// -> `/var/local/kindle-shared/pinyin/dictionary.tsv`
    /// -> `<app_data_dir>/pinyin/{dict.kime,dictionary.tsv}`
    /// -> `third_party/kindle-dev-kit/assets/pinyin/{dict.kime,dictionary.tsv}`
    /// -> `assets/pinyin/{dict.kime,dictionary.tsv}`.
    pub fn shared_global(app_data_dir: Option<&Path>) -> &'static Self {
        use std::path::PathBuf;
        use std::sync::OnceLock;
        static SHARED: OnceLock<Dictionary> = OnceLock::new();
        SHARED.get_or_init(|| {
            let mut candidates: Vec<PathBuf> = Vec::with_capacity(9);
            if let Some(env_path) = std::env::var_os("KINDLE_PINYIN_DICT")
                && !env_path.is_empty()
            {
                candidates.push(PathBuf::from(env_path));
            }
            candidates.push(PathBuf::from(DEFAULT_SHARED_KIME_PATH));
            candidates.push(PathBuf::from(DEFAULT_SHARED_DICTIONARY_PATH));
            if let Some(dir) = app_data_dir {
                candidates.push(dir.join("pinyin/dict.kime"));
                candidates.push(dir.join("pinyin/dictionary.tsv"));
            }
            candidates.push(PathBuf::from(
                "third_party/kindle-dev-kit/assets/pinyin/dict.kime",
            ));
            candidates.push(PathBuf::from(
                "third_party/kindle-dev-kit/assets/pinyin/dictionary.tsv",
            ));
            candidates.push(PathBuf::from("assets/pinyin/dict.kime"));
            candidates.push(PathBuf::from("assets/pinyin/dictionary.tsv"));
            let refs: Vec<&Path> = candidates.iter().map(PathBuf::as_path).collect();
            Self::load_shared_or_embedded(&refs, None)
        })
    }

    /// Number of distinct Pinyin keys loaded in this dictionary.
    pub fn key_count(&self) -> usize {
        match &self.storage {
            DictStorage::Parsed { groups, .. } => groups.len(),
            DictStorage::ZeroCopyKime { group_count, .. } => *group_count,
        }
    }

    fn entry_count(&self) -> usize {
        match &self.storage {
            DictStorage::Parsed { entries, .. } => entries.len(),
            DictStorage::ZeroCopyKime { entry_count, .. } => *entry_count,
        }
    }

    /// Returns `true` when this dictionary contains no Pinyin keys.
    pub fn is_empty(&self) -> bool {
        self.key_count() == 0
    }

    #[inline]
    fn group_at(&self, idx: usize) -> KeyGroup {
        match &self.storage {
            DictStorage::Parsed { groups, .. } => groups[idx],
            DictStorage::ZeroCopyKime { bytes, .. } => {
                let raw = (**bytes).as_ref();
                let off = KIME_HEADER_LEN + idx * KIME_GROUP_RECORD_LEN;
                KeyGroup {
                    key_start: u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]),
                    key_len: u32::from_le_bytes([raw[off + 4], raw[off + 5], raw[off + 6], raw[off + 7]]),
                    entry_start: u32::from_le_bytes([raw[off + 8], raw[off + 9], raw[off + 10], raw[off + 11]]),
                    entry_len: u32::from_le_bytes([raw[off + 12], raw[off + 13], raw[off + 14], raw[off + 15]]),
                }
            }
        }
    }

    #[inline]
    fn entry_at(&self, idx: usize) -> Entry {
        match &self.storage {
            DictStorage::Parsed { entries, .. } => entries[idx],
            DictStorage::ZeroCopyKime {
                bytes,
                entries_start,
                ..
            } => {
                let raw = (**bytes).as_ref();
                let off = entries_start + idx * KIME_ENTRY_RECORD_LEN;
                Entry {
                    text_start: u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]),
                    text_len: u32::from_le_bytes([raw[off + 4], raw[off + 5], raw[off + 6], raw[off + 7]]),
                    rank: u32::from_le_bytes([raw[off + 8], raw[off + 9], raw[off + 10], raw[off + 11]]),
                }
            }
        }
    }

    #[inline]
    fn slice(&self, start: u32, len: u32) -> &str {
        let s = start as usize;
        let e = s + (len as usize);
        match &self.storage {
            DictStorage::Parsed { backing, .. } => &backing[s..e],
            DictStorage::ZeroCopyKime {
                bytes,
                str_start,
                str_len,
                ..
            } => {
                let raw = (**bytes).as_ref();
                debug_assert!(e <= *str_len);
                let slice = &raw[*str_start + s..*str_start + e];
                // Validated as UTF-8 on construction in `from_kime_backing`.
                std::str::from_utf8(slice).unwrap_or("")
            }
        }
    }

    /// Binary search `0..self.key_count()` for exact `key`, returning the
    /// `(entry_start..entry_end)` range inside the entry table.
    #[inline]
    fn exact_entry_range(&self, key: &str) -> Option<std::ops::Range<usize>> {
        let mut lo = 0usize;
        let mut hi = self.key_count();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let group = self.group_at(mid);
            match self.slice(group.key_start, group.key_len).cmp(key) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => {
                    let start = group.entry_start as usize;
                    let end = start + (group.entry_len as usize);
                    return Some(start..end);
                }
            }
        }
        None
    }

    /// Lower-bound index in `0..=self.key_count()` of the first group with `group.key >= key`.
    #[inline]
    fn partition_point_key(&self, key: &str) -> usize {
        let mut lo = 0usize;
        let mut hi = self.key_count();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let group = self.group_at(mid);
            if self.slice(group.key_start, group.key_len) < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// Compute ranked offline candidates using exact lookup, 12-wide beam-search
    /// multi-word segmentation, prefix completion, leading partial-prefix
    /// commits, and raw ASCII fallback.
    pub fn suggestions(&self, composition: &str) -> Vec<Candidate> {
        let normalized: String = composition
            .chars()
            .filter(char::is_ascii_alphabetic)
            .map(|character| character.to_ascii_lowercase())
            .collect();
        if normalized.is_empty() {
            return Vec::new();
        }
        let mut results: Vec<RankedCandidate> = Vec::new();
        if let Some(range) = self.exact_entry_range(normalized.as_str()) {
            for e_idx in range.take(MAX_CANDIDATES) {
                let entry = self.entry_at(e_idx);
                results.push(RankedCandidate::new(
                    self.slice(entry.text_start, entry.text_len).to_owned(),
                    normalized.len(),
                    0,
                    u64::from(entry.rank),
                ));
            }
        }

        // Beam search composes multi-syllable phrases from dictionary words.
        let mut beams: Vec<Vec<Segment>> = vec![Vec::new(); normalized.len() + 1];
        beams[0].push(Segment {
            text: String::new(),
            score: 0,
            words: 0,
        });
        for start in 0..normalized.len() {
            if beams[start].is_empty() {
                continue;
            }
            let previous = beams[start].clone();
            for end in start + 1..=(start + self.max_key_length).min(normalized.len()) {
                let Some(range) = self.exact_entry_range(&normalized[start..end]) else {
                    continue;
                };
                for prefix in &previous {
                    for e_idx in range.clone().take(4) {
                        let entry = self.entry_at(e_idx);
                        if prefix.words == 0 && end == normalized.len() {
                            continue;
                        }
                        let score =
                            prefix.score + ((entry.rank as f64 + 1.0).log2() * 100.0) as u64 + 800;
                        let mut text = prefix.text.clone();
                        text.push_str(self.slice(entry.text_start, entry.text_len));
                        beams[end].push(Segment {
                            text,
                            score,
                            words: prefix.words + 1,
                        });
                    }
                }
                retain_best(&mut beams[end]);
            }
        }
        for segment in &beams[normalized.len()] {
            results.push(RankedCandidate::new(
                segment.text.clone(),
                normalized.len(),
                1,
                segment.score,
            ));
        }

        // Prefix completion handles an unfinished final syllable offline.
        let first = self.partition_point_key(normalized.as_str());
        let g_count = self.key_count();
        let mut completions: Vec<(&str, Entry)> = Vec::new();
        for g_idx in first..g_count {
            let group = self.group_at(g_idx);
            let key = self.slice(group.key_start, group.key_len);
            if !key.starts_with(normalized.as_str()) {
                break;
            }
            let start = group.entry_start as usize;
            let end = start + (group.entry_len as usize);
            for e_idx in (start..end).take(3) {
                completions.push((key, self.entry_at(e_idx)));
            }
        }
        completions.sort_by_key(|(_, entry)| entry.rank);
        for (key, entry) in completions.into_iter().take(24) {
            if key != normalized {
                results.push(RankedCandidate::new(
                    self.slice(entry.text_start, entry.text_len).to_owned(),
                    normalized.len(),
                    1,
                    u64::from(entry.rank) + 10_000,
                ));
            }
        }

        // Leading words can be committed while the unconverted suffix stays editable.
        for end in (1..normalized.len()).rev() {
            if let Some(range) = self.exact_entry_range(&normalized[..end]) {
                for e_idx in range.take(8) {
                    let entry = self.entry_at(e_idx);
                    results.push(RankedCandidate::new(
                        self.slice(entry.text_start, entry.text_len).to_owned(),
                        end,
                        2,
                        ((normalized.len() - end) as u64) * 100_000 + u64::from(entry.rank),
                    ));
                }
            }
        }
        results.push(RankedCandidate::new(
            normalized.clone(),
            normalized.len(),
            3,
            0,
        ));
        results.sort_by(|left, right| {
            (left.priority, left.score, &left.text).cmp(&(right.priority, right.score, &right.text))
        });
        let mut seen = HashSet::new();
        results
            .into_iter()
            .filter(|candidate| seen.insert(candidate.text.clone()))
            .take(MAX_CANDIDATES)
            .map(|candidate| Candidate {
                text: candidate.text,
                consumed: original_consumed(composition, candidate.consumed),
                spelling: normalized.chars().take(candidate.consumed).collect(),
            })
            .collect()
    }
}

#[derive(Clone)]
struct Segment {
    text: String,
    score: u64,
    words: usize,
}

fn retain_best(segments: &mut Vec<Segment>) {
    if segments.len() <= BEAM_WIDTH {
        return;
    }
    segments.sort_by(|left, right| (left.score, &left.text).cmp(&(right.score, &right.text)));
    segments.dedup_by(|left, right| left.text == right.text);
    segments.truncate(BEAM_WIDTH);
}

struct RankedCandidate {
    text: String,
    consumed: usize,
    priority: u8,
    score: u64,
}

impl RankedCandidate {
    fn new(text: String, consumed: usize, priority: u8, score: u64) -> Self {
        Self {
            text,
            consumed,
            priority,
            score,
        }
    }
}

fn original_consumed(composition: &str, normalized_count: usize) -> usize {
    let mut letters = 0;
    for (index, character) in composition.chars().enumerate() {
        if character.is_ascii_alphabetic() {
            letters += 1;
        }
        if letters == normalized_count {
            return index + 1;
        }
    }
    composition.chars().count()
}

fn checked_scalar_count(text: &str, maximum: usize) -> Option<usize> {
    let mut count = 0usize;
    for _ in text.chars() {
        count += 1;
        if count > maximum {
            return None;
        }
    }
    Some(count)
}

struct CompositionCommit {
    first: Option<Candidate>,
    suffix_start: usize,
    scalars: usize,
}

/// Single-call UI snapshot for binding `KindleTouchKeyboard` in Slint without
/// duplicating candidate slicing or pagination logic across apps.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImeViewSnapshot {
    pub query: String,
    pub composition: String,
    pub language: InputLanguage,
    pub caps: bool,
    pub candidates: Vec<String>,
    pub page: usize,
    pub page_count: usize,
}

/// Core offline Pinyin input state machine supporting configurable candidate
/// page sizes and optional atomic Unicode scalar limits.
#[derive(Clone, Debug)]
pub struct PinyinInput {
    pub query: String,
    pub composition: String,
    pub language: InputLanguage,
    pub caps: bool,
    pub candidate_page: usize,
    previous_language: InputLanguage,
    page_size: usize,
    scalar_limit: Option<usize>,
    query_revision: u64,
    initialization_rejected: bool,
}

impl Default for PinyinInput {
    fn default() -> Self {
        Self {
            query: String::new(),
            composition: String::new(),
            language: InputLanguage::default(),
            caps: false,
            candidate_page: 0,
            previous_language: InputLanguage::default(),
            page_size: DEFAULT_PAGE_SIZE,
            scalar_limit: None,
            query_revision: 0,
            initialization_rejected: false,
        }
    }
}

impl PinyinInput {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            ..Self::default()
        }
    }

    /// Construct a `PinyinInput` with an enforced Unicode scalar limit. If
    /// `query` already exceeds `limit`, the initial text is preserved but
    /// `is_admitted()` returns `false` until cleared or replaced with valid text.
    pub fn new_with_limit(query: impl Into<String>, limit: usize) -> Self {
        let query = query.into();
        let initialization_rejected = checked_scalar_count(&query, limit).is_none();
        Self {
            query,
            scalar_limit: Some(limit),
            initialization_rejected,
            ..Self::default()
        }
    }

    pub fn with_page_size(mut self, page_size: usize) -> Self {
        self.page_size = page_size.max(1);
        self
    }

    pub fn with_scalar_limit(mut self, limit: Option<usize>) -> Result<Self, InputLimitError> {
        if let Some(max) = limit
            && checked_scalar_count(&self.query, max).is_none()
        {
            return Err(InputLimitError {
                maximum_scalars: max,
            });
        }
        self.scalar_limit = limit;
        self.initialization_rejected = false;
        Ok(self)
    }

    pub fn page_size(&self) -> usize {
        self.page_size
    }

    pub fn set_page_size(&mut self, page_size: usize) {
        self.page_size = page_size.max(1);
        self.candidate_page = 0;
    }

    pub fn scalar_limit(&self) -> Option<usize> {
        self.scalar_limit
    }

    pub fn set_scalar_limit(&mut self, limit: Option<usize>) -> bool {
        if self.initialization_rejected {
            return false;
        }
        if let Some(max) = limit
            && checked_scalar_count(&self.query, max).is_none()
        {
            return false;
        }
        self.scalar_limit = limit;
        true
    }

    pub fn is_admitted(&self) -> bool {
        if self.initialization_rejected {
            return false;
        }
        self.scalar_limit
            .is_none_or(|max| checked_scalar_count(&self.query, max).is_some())
    }

    pub fn query_revision(&self) -> u64 {
        self.query_revision
    }

    /// Replace committed text, clearing any pending composition and page index.
    /// Returns `false` without mutating state if `value` exceeds `scalar_limit`.
    pub fn set_query(&mut self, value: impl AsRef<str>) -> bool {
        let value = value.as_ref();
        if let Some(max) = self.scalar_limit
            && checked_scalar_count(value, max).is_none()
        {
            return false;
        }
        if self.query != value {
            self.query = value.to_owned();
            self.query_revision = self.query_revision.wrapping_add(1);
        }
        self.composition.clear();
        self.candidate_page = 0;
        self.initialization_rejected = false;
        true
    }

    pub fn clear(&mut self) {
        if !self.query.is_empty() {
            self.query_revision = self.query_revision.wrapping_add(1);
        }
        self.query.clear();
        self.composition.clear();
        self.candidate_page = 0;
        self.initialization_rejected = false;
    }

    /// Lookup candidates through a caller-provided lookup function.
    /// Empty, overlong, or punctuation-only compositions return empty without
    /// ever invoking `lookup` (preventing dictionary initialization on cold boot).
    pub fn lookup_candidates(
        &self,
        lookup: impl FnOnce(&str) -> Vec<Candidate>,
    ) -> Vec<Candidate> {
        if self.composition.is_empty()
            || self.composition.len() > MAX_COMPOSITION
            || !self
                .composition
                .bytes()
                .any(|byte| byte.is_ascii_alphabetic())
        {
            return Vec::new();
        }
        lookup(&self.composition)
    }

    pub fn all_candidates(&self, dictionary: &Dictionary) -> Vec<Candidate> {
        self.lookup_candidates(|comp| dictionary.suggestions(comp))
    }

    pub fn candidates_with(&self, lookup: impl FnOnce(&str) -> Vec<Candidate>) -> Vec<String> {
        self.lookup_candidates(lookup)
            .into_iter()
            .skip(self.candidate_page * self.page_size)
            .take(self.page_size)
            .map(|candidate| candidate.text)
            .collect()
    }

    pub fn candidates(&self, dictionary: &Dictionary) -> Vec<String> {
        self.candidates_with(|comp| dictionary.suggestions(comp))
    }

    pub fn candidate_page_count_with(&self, lookup: impl FnOnce(&str) -> Vec<Candidate>) -> usize {
        self.lookup_candidates(lookup)
            .len()
            .div_ceil(self.page_size)
            .max(1)
    }

    pub fn candidate_page_count(&self, dictionary: &Dictionary) -> usize {
        self.candidate_page_count_with(|comp| dictionary.suggestions(comp))
    }

    /// Returns a 1-based `(current_page, total_pages)` pair without touching the
    /// dictionary when `composition` has no ASCII letters.
    pub fn candidate_pagination_with(
        &self,
        lookup: impl FnOnce(&str) -> Vec<Candidate>,
    ) -> (usize, usize) {
        let count = self.candidate_page_count_with(lookup);
        (self.candidate_page.min(count - 1) + 1, count)
    }

    /// Returns a 1-based `(current_page, total_pages)` pair.
    pub fn candidate_pagination(&self, dictionary: &Dictionary) -> (usize, usize) {
        self.candidate_pagination_with(|comp| dictionary.suggestions(comp))
    }

    /// Step candidate pagination by a signed delta, clamped to `[0, last]`,
    /// without touching the dictionary when `composition` has no ASCII letters.
    pub fn step_candidate_page_with(
        &mut self,
        delta: i32,
        lookup: impl FnOnce(&str) -> Vec<Candidate>,
    ) {
        let last = self.candidate_page_count_with(lookup).saturating_sub(1);
        self.candidate_page = self
            .candidate_page
            .saturating_add_signed(delta as isize)
            .min(last);
    }

    /// Step candidate pagination by a signed delta, clamped to `[0, last]`.
    pub fn step_candidate_page(&mut self, delta: i32, dictionary: &Dictionary) {
        self.step_candidate_page_with(delta, |comp| dictionary.suggestions(comp))
    }

    /// Single-call view projection for binding `KindleTouchKeyboard` in Slint.
    pub fn snapshot_with(&self, lookup: impl FnOnce(&str) -> Vec<Candidate>) -> ImeViewSnapshot {
        let all = self.lookup_candidates(lookup);
        let page_count = all.len().div_ceil(self.page_size).max(1);
        let current_page = self.candidate_page.min(page_count - 1);
        let candidates = all
            .into_iter()
            .skip(current_page * self.page_size)
            .take(self.page_size)
            .map(|c| c.text)
            .collect();
        ImeViewSnapshot {
            query: self.query.clone(),
            composition: self.composition.clone(),
            language: self.language,
            caps: self.caps,
            candidates,
            page: current_page + 1,
            page_count,
        }
    }

    /// Single-call view projection using a loaded [`Dictionary`].
    pub fn snapshot(&self, dictionary: &Dictionary) -> ImeViewSnapshot {
        self.snapshot_with(|comp| dictionary.suggestions(comp))
    }

    pub fn choose(&mut self, text: &str, dictionary: &Dictionary) -> bool {
        self.choose_with(text, |comp| dictionary.suggestions(comp))
    }

    pub fn choose_with(
        &mut self,
        text: &str,
        lookup: impl FnOnce(&str) -> Vec<Candidate>,
    ) -> bool {
        let Some(candidate) = self
            .lookup_candidates(lookup)
            .into_iter()
            .find(|candidate| candidate.text == text)
        else {
            return false;
        };
        if !self.can_append(candidate.text.chars().count()) {
            return false;
        }
        self.query.push_str(&candidate.text);
        self.query_revision = self.query_revision.wrapping_add(1);
        self.composition = self.composition.chars().skip(candidate.consumed).collect();
        while self.composition.starts_with('\'') {
            self.composition.remove(0);
        }
        self.candidate_page = 0;
        true
    }

    pub fn commit_first(&mut self, dictionary: &Dictionary) -> bool {
        self.commit_with_character(None, false, |comp| dictionary.suggestions(comp))
    }

    pub fn set_mode(&mut self, mode: &str, dictionary: &Dictionary) -> bool {
        let language = InputLanguage::from_mode(mode);
        if self.language == language {
            return true;
        }
        if !self.commit_first(dictionary) {
            return false;
        }
        self.language = language;
        self.caps = false;
        true
    }

    pub fn press(&mut self, key: &str, dictionary: &Dictionary) -> InputIntent {
        self.press_with(key, |comp| dictionary.suggestions(comp))
    }

    pub fn press_with(
        &mut self,
        key: &str,
        lookup: impl FnOnce(&str) -> Vec<Candidate>,
    ) -> InputIntent {
        match key {
            "backspace" | "delete" => {
                if !self.composition.is_empty() {
                    self.composition.pop();
                } else if self.query.pop().is_some() {
                    self.query_revision = self.query_revision.wrapping_add(1);
                }
                self.candidate_page = 0;
            }
            "shift" => {
                self.caps = !self.caps;
            }
            "language" => {
                if !self.commit_with_character(None, false, lookup) {
                    return InputIntent::Rejected;
                }
                self.language = if self.language == InputLanguage::English {
                    InputLanguage::Chinese
                } else {
                    InputLanguage::English
                };
                self.caps = false;
            }
            "pinyin" | "zh" => {
                if !self.commit_with_character(None, false, lookup) {
                    return InputIntent::Rejected;
                }
                self.language = InputLanguage::Chinese;
                self.caps = false;
            }
            "english" | "en" => {
                if !self.commit_with_character(None, false, lookup) {
                    return InputIntent::Rejected;
                }
                self.language = InputLanguage::English;
                self.caps = false;
            }
            "numeric" | "numbers" => {
                if !self.commit_with_character(None, false, lookup) {
                    return InputIntent::Rejected;
                }
                if self.language == InputLanguage::Numeric {
                    self.language = self.previous_language;
                } else {
                    self.previous_language = self.language;
                    self.language = InputLanguage::Numeric;
                }
                self.caps = false;
            }
            "space" | " " => {
                if self.composition.is_empty() {
                    if !self.can_append(1) {
                        return InputIntent::Rejected;
                    }
                    self.query.push(' ');
                    self.query_revision = self.query_revision.wrapping_add(1);
                } else {
                    let candidates = self.lookup_candidates(lookup);
                    if let Some(first) = candidates
                        .into_iter()
                        .skip(self.candidate_page * self.page_size)
                        .next()
                    {
                        if !self.can_append(first.text.chars().count()) {
                            return InputIntent::Rejected;
                        }
                        self.query.push_str(&first.text);
                        self.query_revision = self.query_revision.wrapping_add(1);
                        self.composition = self.composition.chars().skip(first.consumed).collect();
                        while self.composition.starts_with('\'') {
                            self.composition.remove(0);
                        }
                        self.candidate_page = 0;
                    }
                }
            }
            "period" => {
                let ch = if self.language == InputLanguage::Chinese {
                    '\u{3002}'
                } else {
                    '.'
                };
                if !self.commit_with_character(Some(ch), false, lookup) {
                    return InputIntent::Rejected;
                }
            }
            "submit" | "enter" | "search" | "done" => {
                if !self.commit_with_character(None, false, lookup) {
                    return InputIntent::Rejected;
                }
                return InputIntent::Submit;
            }
            "candidate-next" | "next_candidates" => {
                if self.candidate_page + 1 < self.candidate_page_count_with(lookup) {
                    self.candidate_page += 1;
                }
            }
            "candidate-prev" | "previous_candidates" => {
                self.candidate_page = self.candidate_page.saturating_sub(1);
            }
            "clear" => self.clear(),
            _ => {
                let mut characters = key.chars();
                let Some(character) = characters.next() else {
                    return InputIntent::None;
                };
                if characters.next().is_some() {
                    return InputIntent::None;
                }
                if self.language == InputLanguage::Chinese
                    && !self.caps
                    && (character.is_ascii_alphabetic()
                        || character == '\''
                        || character == '\u{00fc}')
                {
                    if !self.is_admitted() || self.composition.len() >= MAX_COMPOSITION {
                        return InputIntent::Rejected;
                    }
                    self.composition.push(if character == '\u{00fc}' {
                        'v'
                    } else {
                        character.to_ascii_lowercase()
                    });
                } else if !self.commit_with_character(Some(character), self.caps, lookup) {
                    return InputIntent::Rejected;
                }
                self.candidate_page = 0;
            }
        }
        InputIntent::Changed
    }

    fn can_append(&self, scalars: usize) -> bool {
        if self.initialization_rejected {
            return false;
        }
        let Some(max) = self.scalar_limit else {
            return true;
        };
        checked_scalar_count(&self.query, max)
            .and_then(|current| current.checked_add(scalars))
            .is_some_and(|total| total <= max)
    }

    fn composition_commit(
        &self,
        lookup: impl FnOnce(&str) -> Vec<Candidate>,
    ) -> Option<CompositionCommit> {
        if self.composition.len() > MAX_COMPOSITION {
            return None;
        }
        if self.composition.is_empty() {
            return Some(CompositionCommit {
                first: None,
                suffix_start: 0,
                scalars: 0,
            });
        }
        let first = self.lookup_candidates(lookup).into_iter().next();
        let consumed = first.as_ref().map_or(0, |first| first.consumed);
        let suffix_start = self
            .composition
            .char_indices()
            .nth(consumed)
            .map_or(self.composition.len(), |(byte, _)| byte);
        let scalars = first
            .as_ref()
            .map_or(0, |first| first.text.chars().count())
            .checked_add(self.composition[suffix_start..].chars().count())?;
        Some(CompositionCommit {
            first,
            suffix_start,
            scalars,
        })
    }

    /// Atomically price pending composition + unconverted suffix + optional
    /// trailing character before mutating `query` or `composition`.
    fn commit_with_character(
        &mut self,
        character: Option<char>,
        uppercase: bool,
        lookup: impl FnOnce(&str) -> Vec<Candidate>,
    ) -> bool {
        let Some(commit) = self.composition_commit(lookup) else {
            return false;
        };
        let added = character.map_or(0, |ch| {
            if uppercase {
                ch.to_uppercase().count()
            } else {
                1
            }
        });
        let Some(scalars) = commit.scalars.checked_add(added) else {
            return false;
        };
        if !self.can_append(scalars) {
            return false;
        }
        let mut mutated = false;
        if let Some(first) = commit.first {
            self.query.push_str(&first.text);
            mutated = true;
        }
        if commit.suffix_start < self.composition.len() {
            self.query.push_str(&self.composition[commit.suffix_start..]);
            mutated = true;
        }
        if !self.composition.is_empty() {
            self.composition.clear();
            self.candidate_page = 0;
        }
        if let Some(ch) = character {
            if uppercase {
                self.query.extend(ch.to_uppercase());
            } else {
                self.query.push(ch);
            }
            mutated = true;
        }
        if mutated {
            self.query_revision = self.query_revision.wrapping_add(1);
        }
        true
    }
}

/// Stateful soft-keyboard controller pairing an application-defined target `T`
/// with a [`PinyinInput`] session.
#[derive(Clone, Debug)]
pub struct ImeController<T> {
    pub active_target: Option<T>,
    pub title: String,
    pub input: PinyinInput,
}

impl<T> Default for ImeController<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ImeController<T> {
    pub fn new() -> Self {
        Self {
            active_target: None,
            title: String::new(),
            input: PinyinInput::default(),
        }
    }

    pub fn open(
        &mut self,
        target: T,
        title: impl Into<String>,
        initial_text: &str,
        english_default: bool,
    ) {
        self.active_target = Some(target);
        self.title = title.into();
        self.input = PinyinInput::new(initial_text);
        self.input.language = if english_default {
            InputLanguage::English
        } else {
            InputLanguage::Chinese
        };
    }

    pub fn close(&mut self) {
        self.active_target = None;
    }

    pub fn is_open(&self) -> bool {
        self.active_target.is_some()
    }

    pub fn press_key(&mut self, key: &str, dictionary: &Dictionary) -> InputIntent {
        self.input.press(key, dictionary)
    }

    pub fn backspace(&mut self, dictionary: &Dictionary) -> InputIntent {
        self.input.press("backspace", dictionary)
    }

    pub fn space(&mut self, dictionary: &Dictionary) -> InputIntent {
        self.input.press("space", dictionary)
    }

    pub fn pick_candidate(&mut self, candidate: &str, dictionary: &Dictionary) -> bool {
        self.input.choose(candidate, dictionary)
    }

    pub fn page_step(&mut self, delta: i32, dictionary: &Dictionary) {
        self.input.step_candidate_page(delta, dictionary);
    }

    pub fn switch_mode(&mut self, mode: &str, dictionary: &Dictionary) -> bool {
        self.input.set_mode(mode, dictionary)
    }

    pub const fn mode_str(&self) -> &'static str {
        match self.input.language {
            InputLanguage::Chinese => "pinyin",
            InputLanguage::English => "english",
            InputLanguage::Numeric => "numbers",
        }
    }

    pub fn candidates(&self, dictionary: &Dictionary) -> Vec<String> {
        self.input.candidates(dictionary)
    }

    pub fn pagination(&self, dictionary: &Dictionary) -> (usize, usize) {
        self.input.candidate_pagination(dictionary)
    }

    pub fn submit_text(&mut self, dictionary: &Dictionary) -> Option<(T, String)> {
        let target = self.active_target.take()?;
        self.input.commit_first(dictionary);
        Some((target, self.input.query.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_TSV: &str = "\
ni\t你\t1
ni\t泥\t20
hao\t好\t2
nihao\t你好\t1
zhong\t中\t1
guo\t国\t2
zhongguo\t中国\t1
zhongguoren\t中国人\t5
lv\t绿\t3
shu\t书\t1
shujia\t书架\t2
";

    fn dict() -> Dictionary {
        Dictionary::from_tsv(SAMPLE_TSV)
    }

    #[test]
    fn empty_or_punctuation_compositions_never_access_dictionary() {
        for comp in ["", "'", "123", " -", "中文"] {
            let input = PinyinInput {
                composition: comp.into(),
                ..PinyinInput::default()
            };
            assert!(
                input
                    .lookup_candidates(|_| panic!("dictionary accessed unnecessarily"))
                    .is_empty()
            );
            assert_eq!(input.candidate_page_count_with(|_| panic!("accessed")), 1);
        }
    }

    #[test]
    fn exact_beam_prefix_and_partial_commit_preserve_unconverted_suffix() {
        let d = dict();
        let mut input = PinyinInput::default();
        for ch in "zhongguoxyz".chars() {
            assert_eq!(input.press(&ch.to_string(), &d), InputIntent::Changed);
        }
        let candidates = input.all_candidates(&d);
        let leading = candidates
            .iter()
            .find(|c| c.text == "中国" && c.consumed == 8)
            .expect("Leading phrase candidate");
        assert!(input.choose(&leading.text, &d));
        assert_eq!(input.query, "中国");
        assert_eq!(input.composition, "xyz");

        // Submit commits remaining unconverted suffix without dropping it.
        assert_eq!(input.press("submit", &d), InputIntent::Submit);
        assert_eq!(input.query, "中国xyz");
        assert!(input.composition.is_empty());
    }

    #[test]
    fn umlaut_maps_to_v_and_backspace_pops_composition_before_query() {
        let d = dict();
        let mut input = PinyinInput::new("书");
        input.press("l", &d);
        input.press("\u{00fc}", &d);
        assert_eq!(input.composition, "lv");
        assert!(input.candidates(&d).iter().any(|c| c == "绿"));
        input.press("backspace", &d);
        assert_eq!(input.composition, "l");
        input.press("backspace", &d);
        assert!(input.composition.is_empty());
        assert_eq!(input.query, "书");
        input.press("backspace", &d);
        assert!(input.query.is_empty());
    }

    #[test]
    fn english_numeric_caps_and_period_modes_work() {
        let d = dict();
        let mut input = PinyinInput::default();
        input.press("period", &d);
        assert_eq!(input.query, "。");
        input.press("language", &d);
        input.press("shift", &d);
        input.press("a", &d);
        input.press("period", &d);
        input.press("numeric", &d);
        input.press("9", &d);
        input.press("numeric", &d);
        assert_eq!(input.language, InputLanguage::English);
        assert_eq!(input.query, "。A.9");
    }

    #[test]
    fn scalar_limit_rejects_atomically_without_partial_mutation() {
        let d = dict();
        let mut input = PinyinInput::new("ab")
            .with_page_size(5)
            .with_scalar_limit(Some(3))
            .unwrap();
        input.press("n", &d);
        input.press("i", &d);
        input.press("h", &d);
        input.press("a", &d);
        input.press("o", &d);
        // "ab" (2) + "你好" (2) = 4 > limit 3 -> rejected atomically!
        let rev_before = input.query_revision();
        assert_eq!(input.press("submit", &d), InputIntent::Rejected);
        assert_eq!(input.query, "ab");
        assert_eq!(input.composition, "nihao");
        assert_eq!(input.query_revision(), rev_before);
    }

    #[test]
    fn candidate_pagination_clamps_cleanly_for_custom_page_sizes() {
        let d = dict();
        let mut input = PinyinInput::default().with_page_size(2);
        input.press("z", &d);
        let (page, total) = input.candidate_pagination(&d);
        assert_eq!(page, 1);
        assert!(total >= 2);
        input.step_candidate_page(99, &d);
        assert_eq!(input.candidate_pagination(&d), (total, total));
        input.step_candidate_page(-99, &d);
        assert_eq!(input.candidate_pagination(&d), (1, total));
    }

    #[test]
    fn new_with_limit_direct_mode_keys_and_view_snapshot() {
        let d = dict();
        let mut rejected = PinyinInput::new_with_limit("abcdef", 3);
        assert!(!rejected.is_admitted());
        assert_eq!(rejected.press("n", &d), InputIntent::Rejected);
        rejected.clear();
        assert!(rejected.is_admitted());

        let mut input = PinyinInput::new_with_limit("", 16).with_page_size(2);
        assert_eq!(input.press("english", &d), InputIntent::Changed);
        assert_eq!(input.language, InputLanguage::English);
        assert_eq!(input.press("pinyin", &d), InputIntent::Changed);
        assert_eq!(input.language, InputLanguage::Chinese);
        assert_eq!(input.press("n", &d), InputIntent::Changed);
        assert_eq!(input.press("i", &d), InputIntent::Changed);
        let snap = input.snapshot(&d);
        assert_eq!(snap.composition, "ni");
        assert_eq!(snap.page, 1);
        assert!(!snap.candidates.is_empty());

        // Lazy candidate pagination does not invoke lookup when composition has no ASCII letters.
        let idle = PinyinInput::default();
        assert_eq!(
            idle.candidate_pagination_with(|_| panic!("should not query dictionary")),
            (1, 1)
        );
    }

    #[test]
    fn ime_controller_tracks_target_mode_and_submission() {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Field {
            Search,
            Url,
        }

        let d = dict();
        let mut ctrl = ImeController::<Field>::new();
        assert!(!ctrl.is_open());

        ctrl.open(Field::Search, "Search", "", false);
        assert!(ctrl.is_open());
        assert_eq!(ctrl.mode_str(), "pinyin");
        ctrl.press_key("n", &d);
        ctrl.press_key("i", &d);
        assert!(!ctrl.candidates(&d).is_empty());
        let (target, text) = ctrl.submit_text(&d).expect("submitted");
        assert_eq!(target, Field::Search);
        assert!(!text.is_empty());
        assert!(!ctrl.is_open());

        ctrl.open(Field::Url, "URL", "https://", true);
        assert_eq!(ctrl.mode_str(), "english");
        ctrl.switch_mode("numbers", &d);
        assert_eq!(ctrl.mode_str(), "numbers");
        ctrl.close();
        assert!(!ctrl.is_open());
    }

    #[test]
    fn dictionary_loads_non_static_tsv_and_bytes_without_leaking() {
        let dynamic = format!("\u{feff}ni\t你\t1\r\nni\t你\t5\r\nhao\t好\t2\r\nBAD\t忽略\t1\r\n");
        let from_str = Dictionary::from_tsv(&dynamic);
        assert_eq!(from_str.key_count(), 2);
        assert!(!from_str.is_empty());
        let candidates = from_str.suggestions("ni");
        assert_eq!(candidates[0].text, "你");
        assert_eq!(
            candidates.iter().filter(|c| c.text == "你").count(),
            1,
            "duplicate entries per key must be deduplicated"
        );

        let from_bytes = Dictionary::from_bytes(dynamic.as_bytes()).expect("valid UTF-8 bytes");
        assert_eq!(from_bytes.key_count(), 2);
        assert_eq!(from_bytes.suggestions("hao")[0].text, "好");

        let from_static = Dictionary::from_static_tsv(SAMPLE_TSV);
        assert_eq!(from_static.key_count(), dict().key_count());
        assert_eq!(
            from_static.suggestions("zhongguo")[0].text,
            dict().suggestions("zhongguo")[0].text
        );

        let bad_utf8 = Dictionary::from_bytes(&[0xff, 0xfe, 0x00]);
        assert!(matches!(bad_utf8, Err(DictionaryError::InvalidUtf8(_))));
    }

    #[test]
    fn dictionary_from_file_and_shared_fallback_work() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("kindle-ime-test-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        let shared_path = dir.join("dictionary.tsv");
        let empty_path = dir.join("empty.tsv");
        let missing_path = dir.join("missing.tsv");
        std::fs::write(&shared_path, "shujia\t书架\t1\n").expect("write shared dict");
        std::fs::write(&empty_path, "invalid-line-without-tabs\n").expect("write empty dict");

        let loaded = Dictionary::from_file(&shared_path).expect("load dict file");
        assert_eq!(loaded.key_count(), 1);
        assert_eq!(loaded.suggestions("shujia")[0].text, "书架");

        // Shared path wins when readable and non-empty (skips missing and empty files).
        let picked = Dictionary::load_shared_or_embedded(
            &[missing_path.as_path(), empty_path.as_path(), shared_path.as_path()],
            Some("fallback\t回退\t1\n"),
        );
        assert_eq!(picked.key_count(), 1);
        assert_eq!(picked.suggestions("shujia")[0].text, "书架");

        // Falls back to embedded TSV when all shared paths fail or are empty.
        let fallback = Dictionary::load_shared_or_embedded(
            &[missing_path.as_path(), empty_path.as_path()],
            Some("shu\t书\t1\n"),
        );
        assert_eq!(fallback.key_count(), 1);
        assert_eq!(fallback.suggestions("shu")[0].text, "书");

        // Empty fallback produces an empty dictionary safely.
        let none = Dictionary::load_shared_or_embedded(&[missing_path.as_path()], None);
        assert!(none.is_empty());
        assert_eq!(none.key_count(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kime_binary_roundtrip_matches_tsv_suggestions_bit_for_bit() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let tsv_dict = dict();
        let kime_bytes = tsv_dict.to_kime_bytes();
        assert_eq!(&kime_bytes[0..8], KIME_MAGIC);
        let group_count = u32::from_le_bytes(kime_bytes[8..12].try_into().unwrap()) as usize;
        assert_eq!(group_count, tsv_dict.key_count());

        let loaded = Dictionary::from_kime_bytes(&kime_bytes).expect("decode KIME0001");
        assert_eq!(loaded.key_count(), tsv_dict.key_count());
        assert_eq!(loaded.to_kime_bytes(), kime_bytes);

        for query in [
            "ni",
            "hao",
            "nihao",
            "zhong",
            "zhongguo",
            "zhongguoren",
            "zhongguoxyz",
            "z",
            "shu",
            "shujia",
            "shuj",
            "lv",
            "Ni'Hao",
            "unknown",
            "",
        ] {
            assert_eq!(
                loaded.suggestions(query),
                tsv_dict.suggestions(query),
                "suggestions mismatch for query={query:?}"
            );
        }

        // File round-trip via both `from_kime_file` and auto-detecting `from_file`.
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "kindle-ime-kime-test-{}-{stamp}.kime",
            std::process::id()
        ));
        std::fs::write(&path, &kime_bytes).expect("write dict.kime");

        let via_kime_file = Dictionary::from_kime_file(&path).expect("from_kime_file");
        let via_auto_file = Dictionary::from_file(&path).expect("from_file auto-detect");
        assert_eq!(
            via_kime_file.suggestions("zhongguo"),
            tsv_dict.suggestions("zhongguo")
        );
        assert_eq!(
            via_auto_file.suggestions("zhongguoxyz"),
            tsv_dict.suggestions("zhongguoxyz")
        );
        let _ = std::fs::remove_file(&path);

        // Reject malformed/truncated buffers cleanly.
        assert!(Dictionary::from_kime_bytes(b"BADMAGIC").is_err());
        assert!(Dictionary::from_kime_bytes(&kime_bytes[..kime_bytes.len() - 1]).is_err());
        let mut bad_magic = kime_bytes.clone();
        bad_magic[7] = b'2';
        assert!(Dictionary::from_kime_bytes(&bad_magic).is_err());
    }
}
