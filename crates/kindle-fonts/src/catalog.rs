//! Deterministic font directory discovery for the Kindle Suite reader font
//! picker (`06-reader.md` §4.2) and settings font-directory summary.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::shared_store::{FONTS_SUBDIR, STARTUP_SUBSET_SANS_STEM};

/// Minimum regular-file byte length required for a discovered font face (`4 KiB`).
pub const MIN_DISCOVERABLE_FONT_BYTES: u64 = 4 * 1024;

/// Origin classification shown as the secondary tag in the reader font picker.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum FontSourceKind {
    BuiltIn,
    System,
    Downloaded,
    Imported,
}

/// One discovered OpenType/TrueType font file on disk.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveredFont {
    /// Stable identifier (clean font stem without content hash or extension).
    pub id: String,
    /// Human-readable display name derived from the filename stem.
    pub display_name: String,
    /// Canonical path to the regular font file.
    pub path: PathBuf,
    /// Source category for UI badge mapping via App i18n.
    pub source: FontSourceKind,
    /// File length in bytes.
    pub size_bytes: u64,
}

fn is_supported_font_extension(ext: &str) -> bool {
    ext.eq_ignore_ascii_case("otf")
        || ext.eq_ignore_ascii_case("ttf")
        || ext.eq_ignore_ascii_case("ttc")
}

/// Strip a trailing `.hash16` content-address suffix produced by
/// [`crate::SharedAssetStore`] (e.g. `NotoSerifSC-Regular.0123456789abcdef` ->
/// `NotoSerifSC-Regular`).
pub fn strip_content_hash_suffix(stem: &str) -> &str {
    if let Some((prefix, suffix)) = stem.rsplit_once('.')
        && suffix.len() == 16
        && suffix.bytes().all(|b| b.is_ascii_hexdigit())
        && !prefix.is_empty()
    {
        return prefix;
    }
    stem
}

/// Convert a clean font stem into a readable display label.
fn display_name_from_stem(stem: &str) -> String {
    let trimmed = stem
        .strip_suffix("-Regular")
        .or_else(|| stem.strip_suffix("_Regular"))
        .unwrap_or(stem);
    trimmed.replace('_', " ")
}

/// Scan a single directory (non-recursively) for regular `.otf`/`.ttf`/`.ttc`
/// font files, skipping symlinks, startup subset fallbacks, and undersized files.
pub fn discover_fonts_in_dir(dir: &Path, source: FontSourceKind) -> Vec<DiscoveredFont> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<DiscoveredFont> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        if meta.len() < MIN_DISCOVERABLE_FONT_BYTES {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !is_supported_font_extension(ext) {
            continue;
        }
        let Some(raw_stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let clean_stem = strip_content_hash_suffix(raw_stem);
        if clean_stem.is_empty()
            || clean_stem.starts_with(STARTUP_SUBSET_SANS_STEM)
            || clean_stem.starts_with("StartupSansSC")
        {
            continue;
        }
        found.push(DiscoveredFont {
            id: clean_stem.to_owned(),
            display_name: display_name_from_stem(clean_stem),
            path,
            source,
            size_bytes: meta.len(),
        });
    }
    found.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| b.size_bytes.cmp(&a.size_bytes)));
    // Deduplicate identical stems keeping the largest regular file (e.g. full face over subset).
    let mut seen = BTreeSet::new();
    found.retain(|item| seen.insert(item.id.clone()));
    found
}

/// Discover all selectable Kindle fonts across the shared store (`<shared_root>/fonts`)
/// and any additional `(directory, source)` user/system font directories, deduplicated
/// by clean stem with earlier sources taking precedence.
pub fn discover_kindle_fonts(
    shared_root: &Path,
    extra_dirs: &[(&Path, FontSourceKind)],
) -> Vec<DiscoveredFont> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();

    let shared_fonts = shared_root.join(FONTS_SUBDIR);
    for font in discover_fonts_in_dir(&shared_fonts, FontSourceKind::BuiltIn) {
        if seen.insert(font.id.clone()) {
            out.push(font);
        }
    }
    for &(dir, source) in extra_dirs {
        for font in discover_fonts_in_dir(dir, source) {
            if seen.insert(font.id.clone()) {
                out.push(font);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kindle-fonts-cat-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn discovers_and_deduplicates_fonts_ignoring_subsets_and_tiny_files() {
        let root = temp_dir("discover");
        let shared_fonts = root.join("shared/fonts");
        let user_fonts = root.join("mnt/us/fonts");
        fs::create_dir_all(&shared_fonts).unwrap();
        fs::create_dir_all(&user_fonts).unwrap();

        let big = vec![0x55u8; 8192];
        let tiny = vec![0x55u8; 128];
        fs::write(
            shared_fonts.join("NotoSerifSC-Regular.0123456789abcdef.otf"),
            &big,
        )
        .unwrap();
        fs::write(
            shared_fonts.join("StartupSansSC-Regular.abcdef0123456789.otf"),
            &big,
        )
        .unwrap();
        fs::write(shared_fonts.join("BrokenTiny.ttf"), &tiny).unwrap();
        fs::write(shared_fonts.join("readme.txt"), &big).unwrap();

        fs::write(user_fonts.join("LXGW_WenKai.ttf"), &big).unwrap();
        // Duplicate stem in user_fonts should yield to earlier shared store entry.
        fs::write(user_fonts.join("NotoSerifSC-Regular.otf"), &big).unwrap();

        let fonts = discover_kindle_fonts(
            &root.join("shared"),
            &[(&user_fonts, FontSourceKind::Imported)],
        );
        assert_eq!(fonts.len(), 2);
        assert_eq!(fonts[0].id, "NotoSerifSC-Regular");
        assert_eq!(fonts[0].display_name, "NotoSerifSC");
        assert_eq!(fonts[0].source, FontSourceKind::BuiltIn);
        assert_eq!(fonts[1].id, "LXGW_WenKai");
        assert_eq!(fonts[1].display_name, "LXGW WenKai");
        assert_eq!(fonts[1].source, FontSourceKind::Imported);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn strip_content_hash_suffix_only_strips_16_hex_chars() {
        assert_eq!(
            strip_content_hash_suffix("NotoSansSC.0123456789abcdef"),
            "NotoSansSC"
        );
        assert_eq!(strip_content_hash_suffix("MyFont.v2"), "MyFont.v2");
        assert_eq!(strip_content_hash_suffix("PlainFont"), "PlainFont");
    }
}
