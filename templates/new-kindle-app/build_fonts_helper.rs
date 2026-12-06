// Zero-dependency build-time font materialization helpers for Kindle app `build.rs`.
//
// Include directly from a consuming app's `build.rs`:
//   include!("third_party/kindle-dev-kit/templates/new-kindle-app/build_fonts_helper.rs");
//
// Callers supply their own `std::io::Read` decoder (for example `flate2::read::GzDecoder`)
// so `kindle-fonts` stays free of compression or JSON dependencies at runtime.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::Path;

/// Upper bound on any single decompressed font artifact staged into `OUT_DIR`.
pub const MAX_FONT_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;

/// Read a stream up to `max_bytes`, failing if the stream exceeds the cap.
pub fn read_bounded<R: Read>(mut reader: R, max_bytes: usize, label: &str) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let limit = (max_bytes as u64).saturating_add(1);
    reader.by_ref().take(limit).read_to_end(&mut out)?;
    if out.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{label} exceeded maximum allowed size of {max_bytes} bytes"),
        ));
    }
    Ok(out)
}

/// Write `bytes` to `path` only when the existing file is missing or differs,
/// preserving mtimes for Cargo incremental rebuilds.
pub fn write_if_changed(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    if let Ok(existing) = fs::read(path) {
        if existing == bytes {
            return Ok(false);
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)?;
    Ok(true)
}

/// Format a sorted slice of inclusive Unicode scalar ranges as a Rust constant
/// declaration compatible with `kindle_fonts::unicode_ranges`.
pub fn format_unicode_ranges_const(const_name: &str, ranges: &[(u32, u32)]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "pub const {const_name}: &[(u32, u32)] = &[");
    for &(start, end) in ranges {
        let _ = writeln!(out, "    (0x{start:04X}, 0x{end:04X}),");
    }
    out.push_str("];\n");
    out
}
