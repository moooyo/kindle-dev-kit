//! Reusable static E-ink UI constraint checks for Slint `.slint` sources.
//!
//! Zero external dependencies (`std` only) so both `kindle-dev-kit` and any
//! consuming Kindle app can enforce:
//! - no forbidden E-ink primitives (`drop-shadow-*`, `animate`, `Flickable`,
//!   `ScrollView`, `ListView`, `@linear-gradient`, `@radial-gradient`),
//! - strict monochrome hex palette (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`),
//! - minimum touch target dimensions (`44px` by default) on interactive widget
//!   definitions and instantiations.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const DEFAULT_MIN_TOUCH_TARGET_PX: u32 = 44;

/// Configurable options for [`check_forbidden_eink_primitives_with_options`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EinkConstraintOptions {
    pub forbid_drop_shadows: bool,
    pub forbid_animations: bool,
    pub forbid_scrolling_containers: bool,
    pub forbid_gradients: bool,
}

impl Default for EinkConstraintOptions {
    fn default() -> Self {
        Self {
            forbid_drop_shadows: true,
            forbid_animations: true,
            forbid_scrolling_containers: true,
            forbid_gradients: true,
        }
    }
}

/// Recursively collect all non-hidden `.slint` files under `dir`, sorted by path.
pub fn collect_slint_files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    collect_recursive(dir, &mut files)?;
    files.sort();
    Ok(files)
}

fn collect_recursive(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            collect_recursive(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("slint") {
            out.push(path);
        }
    }
    Ok(())
}

/// Strip `//` line comments, `/* ... */` block comments, and double-quoted string
/// contents while preserving newlines so line numbers stay accurate.
pub fn strip_comments_and_strings(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else if bytes[i] == b'"' {
            out.push('"');
            i += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            if i < bytes.len() {
                out.push('"');
                i += 1;
            }
        } else {
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Extract only statements at brace depth 1 inside a `{ ... }` block starting at `open_brace`.
pub fn top_level_block_statements(src: &str, open_brace: usize) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for ch in src[open_brace..].chars() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
            _ if depth == 1 => out.push(ch),
            _ => {}
        }
    }
    out
}

/// Extract literal `Npx` dimension values from a Slint length expression when
/// the expression represents concrete size branches (`44px`, `cond ? 44px : 52px`,
/// `max(44px, ...)`). Returns any branch whose guaranteed minimum is strictly
/// below `min_px`.
pub fn sub_minimum_px_branches(expr: &str, min_px: u32) -> Vec<u32> {
    let expr = expr.trim();
    if let Some(inner) = expr.strip_prefix("max(").and_then(|s| s.strip_suffix(')')) {
        let mut floor: Option<u32> = None;
        for arg in inner.split(',') {
            let trimmed = arg.trim();
            if let Some(num_str) = trimmed.strip_suffix("px")
                && let Ok(n) = num_str.trim().parse::<u32>()
            {
                floor = Some(floor.map_or(n, |cur| cur.max(n)));
            }
        }
        return match floor {
            Some(n) if n < min_px => vec![n],
            _ => Vec::new(),
        };
    }

    if let Some((_, rhs)) = expr.split_once('?')
        && let Some((a, b)) = rhs.split_once(':')
    {
        let mut out = sub_minimum_px_branches(a, min_px);
        out.extend(sub_minimum_px_branches(b, min_px));
        return out;
    }

    if let Some(num_str) = expr.strip_suffix("px")
        && let Ok(n) = num_str.trim().parse::<u32>()
        && n > 0
        && n < min_px
    {
        return vec![n];
    }

    Vec::new()
}

/// Returns `true` if `hex` (without leading `#`) is a monochrome RGB/RGBA hex
/// color (`#rgb`, `#rgba`, `#rrggbb`, or `#rrggbbaa`).
pub fn is_monochrome_hex(hex: &str) -> bool {
    let b = hex.as_bytes();
    match b.len() {
        3 | 4 => b[0].eq_ignore_ascii_case(&b[1]) && b[1].eq_ignore_ascii_case(&b[2]),
        6 | 8 => b[0..2].eq_ignore_ascii_case(&b[2..4]) && b[2..4].eq_ignore_ascii_case(&b[4..6]),
        _ => false,
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn rel_display(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

/// Scan `.slint` files for forbidden E-ink primitives using default strict
/// options (drop shadows, animations, scrolling containers, and gradients).
pub fn check_forbidden_eink_primitives(root: &Path, files: &[PathBuf]) -> io::Result<Vec<String>> {
    check_forbidden_eink_primitives_with_options(root, files, EinkConstraintOptions::default())
}

/// Scan `.slint` files for forbidden E-ink primitives with explicit [`EinkConstraintOptions`].
pub fn check_forbidden_eink_primitives_with_options(
    root: &Path,
    files: &[PathBuf],
    options: EinkConstraintOptions,
) -> io::Result<Vec<String>> {
    let mut violations = Vec::new();
    for path in files {
        let raw = fs::read_to_string(path)?;
        let clean = strip_comments_and_strings(&raw);
        let rel = rel_display(root, path);
        for (idx, line) in clean.lines().enumerate() {
            let line_no = idx + 1;
            let trimmed = line.trim_start();
            if options.forbid_animations
                && let Some(rest) = trimmed.strip_prefix("animate")
                && rest.starts_with(char::is_whitespace)
            {
                let ident = rest.trim_start();
                if ident
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
                {
                    violations.push(format!("{rel}:{line_no} uses forbidden Slint animations: `{trimmed}`"));
                }
            }
            if options.forbid_scrolling_containers {
                for token in ["Flickable", "ScrollView", "ListView"] {
                    if contains_word(line, token) {
                        violations.push(format!("{rel}:{line_no} uses forbidden scrolling containers: `{token}`"));
                    }
                }
            }
            if options.forbid_gradients {
                for token in ["@linear-gradient", "@radial-gradient"] {
                    if line.contains(token) {
                        violations.push(format!("{rel}:{line_no} uses forbidden color gradients: `{token}`"));
                    }
                }
            }
            if options.forbid_drop_shadows
                && let Some(pos) = line.find("drop-shadow-")
            {
                let before_ok = pos == 0 || !is_ident_byte(line.as_bytes()[pos - 1]);
                if before_ok {
                    let end = line[pos..]
                        .find(|c: char| !(c.is_ascii_lowercase() || c == '-'))
                        .map_or(line.len(), |offset| pos + offset);
                    violations.push(format!(
                        "{rel}:{line_no} uses forbidden drop shadows: `{}`",
                        &line[pos..end]
                    ));
                }
            }
        }
    }
    Ok(violations)
}

fn contains_word(haystack: &str, word: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(offset) = haystack[start..].find(word) {
        let pos = start + offset;
        let end = pos + word.len();
        let left_ok = pos == 0 || !is_ident_byte(bytes[pos - 1]);
        let right_ok = end == bytes.len() || !is_ident_byte(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        start = pos + 1;
    }
    false
}

/// Scan `.slint` files for non-monochrome `#hex` color literals.
pub fn check_monochrome_palette(root: &Path, files: &[PathBuf]) -> io::Result<Vec<String>> {
    let mut violations = Vec::new();
    for path in files {
        let raw = fs::read_to_string(path)?;
        let clean = strip_comments_and_strings(&raw);
        let rel = rel_display(root, path);
        let bytes = clean.as_bytes();
        let mut i = 0;
        let mut line_no = 1usize;
        while i < bytes.len() {
            if bytes[i] == b'\n' {
                line_no += 1;
                i += 1;
                continue;
            }
            if bytes[i] == b'#' {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
                    end += 1;
                }
                let len = end - start;
                let boundary_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
                if (3..=8).contains(&len) && boundary_ok {
                    let hex = &clean[start..end];
                    if !is_monochrome_hex(hex) {
                        violations.push(format!(
                            "{rel}:{line_no} uses non-monochrome color #{hex}"
                        ));
                    }
                }
                i = end;
            } else {
                i += 1;
            }
        }
    }
    Ok(violations)
}

/// Check that top-level `width:` / `height:` declarations inside exported
/// definitions or instantiations of `interactive_widgets` never resolve to a
/// literal pixel branch strictly below `min_px`.
pub fn check_touch_targets(
    root: &Path,
    files: &[PathBuf],
    interactive_widgets: &[&str],
    min_px: u32,
) -> io::Result<Vec<String>> {
    let mut violations = Vec::new();
    for path in files {
        let raw = fs::read_to_string(path)?;
        let clean = strip_comments_and_strings(&raw);
        let rel = rel_display(root, path);

        for widget in interactive_widgets {
            let mut search = 0;
            while let Some(offset) = clean[search..].find(widget) {
                let pos = search + offset;
                let end = pos + widget.len();
                let left_ok = pos == 0 || !is_ident_byte(clean.as_bytes()[pos - 1]);
                let right_ok = end == clean.len() || !is_ident_byte(clean.as_bytes()[end]);
                search = end;
                if !(left_ok && right_ok) {
                    continue;
                }
                let rest = &clean[end..];
                let trimmed = rest.trim_start();
                let open_brace = if trimmed.starts_with('{') {
                    end + (rest.len() - trimmed.len())
                } else if trimmed.starts_with("inherits ") {
                    let Some(brace_off) = rest.find('{') else {
                        continue;
                    };
                    end + brace_off
                } else {
                    continue;
                };
                let line_no = clean[..pos].bytes().filter(|&b| b == b'\n').count() + 1;
                let top_level = top_level_block_statements(&clean, open_brace);
                for stmt in top_level.lines() {
                    let s = stmt.trim();
                    for prop in ["width", "height"] {
                        if let Some(after_prop) = s.strip_prefix(prop) {
                            let after_ws = after_prop.trim_start();
                            if let Some(after_colon) = after_ws.strip_prefix(':') {
                                let expr = after_colon.trim().trim_end_matches(';').trim();
                                for px in sub_minimum_px_branches(expr, min_px) {
                                    violations.push(format!(
                                        "{rel}:{line_no} `{widget}` declares {prop}: {expr} ({px}px < {min_px}px)"
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(violations)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monochrome_hex_and_sub_minimum_px_helpers_work() {
        assert!(is_monochrome_hex("000"));
        assert!(is_monochrome_hex("fff"));
        assert!(is_monochrome_hex("aAaA"));
        assert!(is_monochrome_hex("121212"));
        assert!(is_monochrome_hex("808080ff"));
        assert!(!is_monochrome_hex("ff0000"));
        assert!(!is_monochrome_hex("123456"));

        assert_eq!(sub_minimum_px_branches("36px", 44), vec![36]);
        assert_eq!(sub_minimum_px_branches("44px", 44), Vec::<u32>::new());
        assert_eq!(
            sub_minimum_px_branches("cond ? 32px : 52px", 44),
            vec![32]
        );
        assert_eq!(
            sub_minimum_px_branches("max(44px, label.preferred-width)", 44),
            Vec::<u32>::new()
        );
        assert_eq!(
            sub_minimum_px_branches("max(30px, label.preferred-width)", 44),
            vec![30]
        );
    }

    #[test]
    fn strip_comments_and_strings_preserves_line_numbers() {
        let src = "a\n// Flickable\n/*\nScrollView\n*/\n\"#ff0000\"\nb";
        let clean = strip_comments_and_strings(src);
        assert_eq!(clean.lines().count(), src.lines().count());
        assert!(!clean.contains("Flickable"));
        assert!(!clean.contains("ScrollView"));
        assert!(!clean.contains("#ff0000"));
        assert!(clean.contains('b'));
    }
}
