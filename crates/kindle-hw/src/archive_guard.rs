//! Zero-dependency archive member-name validation, archive-wide entry/byte
//! budget tracking, and bounded UTF-8 / UTF-16 BOM text decoding.

use std::fmt;

/// Errors returned by archive admission and BOM text decoding helpers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ArchiveGuardError {
    EmptyMemberName,
    MemberNameTooLong { actual: usize, limit: usize },
    InvalidMemberPath,
    TooManyEntries { limit: usize },
    EntryTooLarge { actual: u64, limit: u64 },
    TotalBudgetExceeded { total: u64, limit: u64 },
    OutputTooLarge { limit: usize },
    InvalidTextEncoding,
}

impl fmt::Display for ArchiveGuardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyMemberName => f.write_str("archive member name is empty"),
            Self::MemberNameTooLong { actual, limit } => {
                write!(f, "archive member name length {actual} exceeds limit {limit}")
            }
            Self::InvalidMemberPath => {
                f.write_str("archive member name contains disallowed path segments or characters")
            }
            Self::TooManyEntries { limit } => {
                write!(f, "archive entry count exceeds limit {limit}")
            }
            Self::EntryTooLarge { actual, limit } => {
                write!(f, "archive entry size {actual} exceeds limit {limit}")
            }
            Self::TotalBudgetExceeded { total, limit } => {
                write!(f, "archive total byte budget {total} exceeds limit {limit}")
            }
            Self::OutputTooLarge { limit } => {
                write!(f, "decoded text output exceeds limit {limit} bytes")
            }
            Self::InvalidTextEncoding => f.write_str("text payload has invalid UTF-8/UTF-16 encoding"),
        }
    }
}

impl std::error::Error for ArchiveGuardError {}

/// Validate an archive-root member name (for example inside a CBZ or EPUB ZIP).
///
/// Rejects empty names, names exceeding `max_len`, leading slashes, backslashes,
/// ASCII control characters, Windows drive prefixes (`C:`), empty path segments
/// (`//`), and `.` / `..` segments. Relative EPUB href resolution should remain
/// separate from archive-root member validation.
pub fn validate_archive_member_name(name: &str, max_len: usize) -> Result<(), ArchiveGuardError> {
    if name.is_empty() {
        return Err(ArchiveGuardError::EmptyMemberName);
    }
    if name.len() > max_len {
        return Err(ArchiveGuardError::MemberNameTooLong {
            actual: name.len(),
            limit: max_len,
        });
    }
    if name.starts_with('/') || name.contains('\\') {
        return Err(ArchiveGuardError::InvalidMemberPath);
    }
    if name
        .bytes()
        .any(|b| b < 0x20 || b == 0x7f)
    {
        return Err(ArchiveGuardError::InvalidMemberPath);
    }
    let bytes = name.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(ArchiveGuardError::InvalidMemberPath);
    }
    for segment in name.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(ArchiveGuardError::InvalidMemberPath);
        }
    }
    Ok(())
}

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Strictly percent-decode a URI component or EPUB href into UTF-8.
/// Rejects malformed `%` escapes, embedded NUL bytes (`%00`), and invalid UTF-8.
pub fn percent_decode_strict(input: &str) -> Result<String, ArchiveGuardError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(ArchiveGuardError::InvalidMemberPath);
            }
            let hi = hex_nibble(bytes[i + 1]).ok_or(ArchiveGuardError::InvalidMemberPath)?;
            let lo = hex_nibble(bytes[i + 2]).ok_or(ArchiveGuardError::InvalidMemberPath)?;
            let decoded = (hi << 4) | lo;
            if decoded == 0 {
                return Err(ArchiveGuardError::InvalidMemberPath);
            }
            out.push(decoded);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ArchiveGuardError::InvalidTextEncoding)
}

/// Resolve a relative EPUB/ZIP `href` against `base_member` (e.g. `OEBPS/content.opf`),
/// stripping `#fragment` and `?query`, percent-decoding strictly, collapsing `.` and
/// `..` segments without escaping archive root, and validating the final path via
/// [`validate_archive_member_name`].
pub fn resolve_archive_href(
    base_member: &str,
    href: &str,
    max_len: usize,
) -> Result<String, ArchiveGuardError> {
    let stripped = href
        .split(['#', '?'])
        .next()
        .unwrap_or("");
    if stripped.is_empty() {
        return Err(ArchiveGuardError::EmptyMemberName);
    }
    let decoded = percent_decode_strict(stripped)?;
    if decoded.starts_with('/') || decoded.contains('\\') {
        return Err(ArchiveGuardError::InvalidMemberPath);
    }
    let mut parts: Vec<&str> = Vec::new();
    if let Some((dir, _)) = base_member.rsplit_once('/') {
        for seg in dir.split('/') {
            if !seg.is_empty() {
                parts.push(seg);
            }
        }
    }
    for seg in decoded.split('/') {
        match seg {
            "" | "." => continue,
            ".." => {
                if parts.pop().is_none() {
                    return Err(ArchiveGuardError::InvalidMemberPath);
                }
            }
            other => parts.push(other),
        }
    }
    let resolved = parts.join("/");
    validate_archive_member_name(&resolved, max_len)?;
    Ok(resolved)
}

/// Caller-supplied archive admission limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ArchiveBudget {
    pub max_entries: usize,
    pub max_entry_bytes: u64,
    pub max_total_bytes: u64,
}

/// Checked accounting for entry counts, declared uncompressed sizes, and actual
/// bytes read across an entire archive import.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ArchiveBudgetTracker {
    budget: ArchiveBudget,
    entries: usize,
    declared_total: u64,
    read_total: u64,
}

impl ArchiveBudgetTracker {
    pub const fn new(budget: ArchiveBudget) -> Self {
        Self {
            budget,
            entries: 0,
            declared_total: 0,
            read_total: 0,
        }
    }

    pub const fn entries(&self) -> usize {
        self.entries
    }

    pub const fn declared_total(&self) -> u64 {
        self.declared_total
    }

    pub const fn read_total(&self) -> u64 {
        self.read_total
    }

    /// Admit one archive entry with its declared uncompressed size.
    pub fn admit_entry(&mut self, declared_bytes: u64) -> Result<(), ArchiveGuardError> {
        let next_entries = self
            .entries
            .checked_add(1)
            .ok_or(ArchiveGuardError::TooManyEntries {
                limit: self.budget.max_entries,
            })?;
        if next_entries > self.budget.max_entries {
            return Err(ArchiveGuardError::TooManyEntries {
                limit: self.budget.max_entries,
            });
        }
        if declared_bytes > self.budget.max_entry_bytes {
            return Err(ArchiveGuardError::EntryTooLarge {
                actual: declared_bytes,
                limit: self.budget.max_entry_bytes,
            });
        }
        let next_declared = self.declared_total.saturating_add(declared_bytes);
        if next_declared > self.budget.max_total_bytes {
            return Err(ArchiveGuardError::TotalBudgetExceeded {
                total: next_declared,
                limit: self.budget.max_total_bytes,
            });
        }
        self.entries = next_entries;
        self.declared_total = next_declared;
        Ok(())
    }

    /// Account for actual bytes read/decompressed across the archive.
    pub fn record_read_bytes(&mut self, bytes: u64) -> Result<(), ArchiveGuardError> {
        let next_read = self.read_total.saturating_add(bytes);
        if next_read > self.budget.max_total_bytes {
            return Err(ArchiveGuardError::TotalBudgetExceeded {
                total: next_read,
                limit: self.budget.max_total_bytes,
            });
        }
        self.read_total = next_read;
        Ok(())
    }
}

/// Decode UTF-8 (with optional BOM) or UTF-16 LE/BE (with BOM) text up to
/// `max_output_bytes`.
///
/// When `strict` is `true`, malformed UTF-8 or unpaired UTF-16 surrogates fail
/// with [`ArchiveGuardError::InvalidTextEncoding`]; when `false`, invalid
/// sequences are replaced with `U+FFFD`.
pub fn decode_text_with_bom(
    bytes: &[u8],
    max_output_bytes: usize,
    strict: bool,
) -> Result<String, ArchiveGuardError> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return decode_utf8(rest, max_output_bytes, strict);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(rest, true, max_output_bytes, strict);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest, false, max_output_bytes, strict);
    }
    decode_utf8(bytes, max_output_bytes, strict)
}

fn decode_utf8(
    bytes: &[u8],
    max_output_bytes: usize,
    strict: bool,
) -> Result<String, ArchiveGuardError> {
    // Lossy UTF-8 decoding never shrinks byte length (each invalid maximal
    // subpart of 1..=3 bytes expands to the 3-byte U+FFFD replacement), so
    // inputs exceeding `max_output_bytes` can be rejected before allocating.
    if bytes.len() > max_output_bytes {
        return Err(ArchiveGuardError::OutputTooLarge {
            limit: max_output_bytes,
        });
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(text.to_owned()),
        Err(_) if strict => Err(ArchiveGuardError::InvalidTextEncoding),
        Err(_) => {
            let mut out = String::with_capacity(bytes.len());
            for chunk in bytes.utf8_chunks() {
                let valid = chunk.valid();
                let replacement_len = if chunk.invalid().is_empty() {
                    0
                } else {
                    char::REPLACEMENT_CHARACTER.len_utf8()
                };
                if valid.len().saturating_add(replacement_len) > max_output_bytes - out.len() {
                    return Err(ArchiveGuardError::OutputTooLarge {
                        limit: max_output_bytes,
                    });
                }
                out.push_str(valid);
                if replacement_len != 0 {
                    out.push(char::REPLACEMENT_CHARACTER);
                }
            }
            Ok(out)
        }
    }
}

fn decode_utf16(
    bytes: &[u8],
    little_endian: bool,
    max_output_bytes: usize,
    strict: bool,
) -> Result<String, ArchiveGuardError> {
    if strict && bytes.len() % 2 != 0 {
        return Err(ArchiveGuardError::InvalidTextEncoding);
    }
    let units = bytes.chunks_exact(2).map(|pair| {
        if little_endian {
            u16::from_le_bytes([pair[0], pair[1]])
        } else {
            u16::from_be_bytes([pair[0], pair[1]])
        }
    });
    let mut out = String::with_capacity(bytes.len().min(max_output_bytes));
    for decoded in std::char::decode_utf16(units) {
        let ch = match decoded {
            Ok(c) => c,
            Err(_) if strict => return Err(ArchiveGuardError::InvalidTextEncoding),
            Err(_) => char::REPLACEMENT_CHARACTER,
        };
        if ch.len_utf8() > max_output_bytes - out.len() {
            return Err(ArchiveGuardError::OutputTooLarge {
                limit: max_output_bytes,
            });
        }
        out.push(ch);
    }
    if !strict && bytes.len() % 2 != 0 {
        if char::REPLACEMENT_CHARACTER.len_utf8() > max_output_bytes - out.len() {
            return Err(ArchiveGuardError::OutputTooLarge {
                limit: max_output_bytes,
            });
        }
        out.push(char::REPLACEMENT_CHARACTER);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_archive_member_names_and_budgets() {
        assert_eq!(validate_archive_member_name("OEBPS/ch01.xhtml", 256), Ok(()));
        for bad in [
            "",
            "/etc/passwd",
            "a\\b.txt",
            "../escape.txt",
            "dir/../escape.txt",
            "dir/./file.txt",
            "dir//file.txt",
            "C:drive.txt",
            "bad\0name",
        ] {
            assert!(validate_archive_member_name(bad, 256).is_err(), "expected rejection for {bad:?}");
        }

        let mut tracker = ArchiveBudgetTracker::new(ArchiveBudget {
            max_entries: 2,
            max_entry_bytes: 100,
            max_total_bytes: 150,
        });
        assert_eq!(tracker.admit_entry(80), Ok(()));
        assert_eq!(tracker.admit_entry(101), Err(ArchiveGuardError::EntryTooLarge { actual: 101, limit: 100 }));
        assert_eq!(tracker.admit_entry(80), Err(ArchiveGuardError::TotalBudgetExceeded { total: 160, limit: 150 }));
        assert_eq!(tracker.admit_entry(70), Ok(()));
        assert_eq!(tracker.admit_entry(1), Err(ArchiveGuardError::TooManyEntries { limit: 2 }));
        assert_eq!(tracker.record_read_bytes(150), Ok(()));
        assert_eq!(tracker.record_read_bytes(1), Err(ArchiveGuardError::TotalBudgetExceeded { total: 151, limit: 150 }));

        assert_eq!(percent_decode_strict("ch%2001%2F%E4%B8%AD.xhtml").unwrap(), "ch 01/中.xhtml");
        assert!(percent_decode_strict("bad%2").is_err());
        assert!(percent_decode_strict("bad%00x").is_err());
        assert_eq!(
            resolve_archive_href("OEBPS/text/ch01.xhtml", "../images/fig%201.png#top", 256).unwrap(),
            "OEBPS/images/fig 1.png"
        );
        assert!(resolve_archive_href("OEBPS/content.opf", "../../escape.txt", 256).is_err());
        assert!(resolve_archive_href("OEBPS/content.opf", "/abs/path.xhtml", 256).is_err());
    }

    #[test]
    fn decodes_utf8_and_utf16_bom_with_limits() {
        assert_eq!(decode_text_with_bom(b"\xEF\xBB\xBFhello", 16, true).unwrap(), "hello");
        // UTF-16 LE "中A"
        let le = [0xFF, 0xFE, 0x2D, 0x4E, 0x41, 0x00];
        assert_eq!(decode_text_with_bom(&le, 16, true).unwrap(), "中A");
        // UTF-16 BE "中A"
        let be = [0xFE, 0xFF, 0x4E, 0x2D, 0x00, 0x41];
        assert_eq!(decode_text_with_bom(&be, 16, true).unwrap(), "中A");
        assert_eq!(
            decode_text_with_bom(&be, 3, true),
            Err(ArchiveGuardError::OutputTooLarge { limit: 3 })
        );
        // Odd-length UTF-16 fails in strict mode and inserts replacement in lossy mode.
        assert_eq!(
            decode_text_with_bom(&[0xFF, 0xFE, 0x41], 16, true),
            Err(ArchiveGuardError::InvalidTextEncoding)
        );
        assert_eq!(decode_text_with_bom(&[0xFF, 0xFE, 0x41], 16, false).unwrap(), "\u{FFFD}");

        // Lossy UTF-8 replaces invalid bytes and enforces max_output_bytes on both raw and expanded size.
        assert_eq!(decode_text_with_bom(b"a\xFFb", 16, false).unwrap(), "a\u{FFFD}b");
        assert_eq!(
            decode_text_with_bom(b"a\xFFb", 4, false),
            Err(ArchiveGuardError::OutputTooLarge { limit: 4 })
        );
        assert_eq!(
            decode_text_with_bom(b"abcdef", 4, false),
            Err(ArchiveGuardError::OutputTooLarge { limit: 4 })
        );
    }
}
