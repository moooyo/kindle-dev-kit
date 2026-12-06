//! Bounded, CRC32-checked persistent cache of first-screen vector glyph alpha maps.
//!
//! Pre-populating Slint's thread-local software glyph cache from a single
//! sequential file avoids cold CFF charstring page faults and outline
//! rasterization on cold startup across all Kindle apps sharing
//! `kindle-dev-kit`'s vendored `i-slint-renderer-software`.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

const MAGIC: &[u8; 4] = b"KGC1";
const FORMAT_VERSION: u32 = 1;
const FINGERPRINT_LEN: usize = 16;
const HEADER_LEN: usize = 4 + 4 + FINGERPRINT_LEN + 4; // magic + version + fingerprint + count
const ENTRY_HEADER_LEN: usize = 20; // u8 slot + u8 pad + u16 index + i16 px + u16 gid + i16 left + i16 top + u16 w + u16 h + u32 len
const FOOTER_LEN: usize = 4; // IEEE CRC32 over header + entries

pub const MAX_CACHED_ENTRIES: usize = 640;
pub const MAX_CACHED_ALPHA_BYTES: usize = 512 * 1024;
const MAX_CACHE_FILE_BYTES: usize = 1024 * 1024;
const MAX_GLYPH_EDGE: u16 = 512;

/// Tuple format matching `SoftwareRenderer::load_cached_glyphs` /
/// `SoftwareRenderer::snapshot_cached_glyphs`.
pub type OwnedGlyphRecord = (u8, u16, i16, u16, i16, i16, u16, u16, Vec<u8>);

/// Borrowed glyph record returned by [`decode_glyph_cache`].
pub type BorrowedGlyphRecord<'a> = (u8, u16, i16, u16, i16, i16, u16, u16, &'a [u8]);

#[derive(Debug)]
pub enum GlyphCacheError {
    Limit(&'static str),
    Io(io::Error),
}

impl fmt::Display for GlyphCacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Limit(msg) => f.write_str(msg),
            Self::Io(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for GlyphCacheError {}

impl From<io::Error> for GlyphCacheError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

fn fnv1a_128_update(mut hash: u128, bytes: &[u8]) -> u128 {
    const PRIME: u128 = 0x00000000_01000000_00000000_0000013b;
    for &byte in bytes {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

const fn make_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0u32;
    while i < 256 {
        let mut c = i;
        let mut bit = 0;
        while bit < 8 {
            c = if (c & 1) != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            bit += 1;
        }
        table[i as usize] = c;
        i += 1;
    }
    table
}

static CRC32_TABLE: [u32; 256] = make_crc32_table();

fn crc32_ieee(bytes: &[u8]) -> [u8; 4] {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc = CRC32_TABLE[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    (!crc).to_le_bytes()
}

/// Compute a 128-bit cache key tying cached glyph bitmaps to font digests,
/// device profile identifier, and logical scale factor.
pub fn compute_fingerprint(font_digests: &str, profile: &str, scale_factor: f32) -> [u8; 16] {
    const OFFSET_BASIS: u128 = 0x6c62272e_07bb0142_62b82175_6295c58d;
    let mut hash = OFFSET_BASIS;
    hash = fnv1a_128_update(hash, MAGIC);
    hash = fnv1a_128_update(hash, &FORMAT_VERSION.to_le_bytes());
    hash = fnv1a_128_update(hash, &(font_digests.len() as u64).to_le_bytes());
    hash = fnv1a_128_update(hash, font_digests.as_bytes());
    hash = fnv1a_128_update(hash, &(profile.len() as u64).to_le_bytes());
    hash = fnv1a_128_update(hash, profile.as_bytes());
    hash = fnv1a_128_update(hash, &scale_factor.to_bits().to_le_bytes());
    hash.to_le_bytes()
}

/// Encode validated glyph records into a CRC32-protected binary blob.
pub fn encode_glyph_cache(
    fingerprint: &[u8; 16],
    entries: &[OwnedGlyphRecord],
) -> Result<Vec<u8>, GlyphCacheError> {
    if entries.len() > MAX_CACHED_ENTRIES {
        return Err(GlyphCacheError::Limit("glyph cache entry count exceeds limit"));
    }
    let mut alpha_total = 0usize;
    for &(_, _, pixel_size, glyph_id, _, _, width, height, ref alpha) in entries {
        if pixel_size <= 0 || glyph_id == 0 {
            return Err(GlyphCacheError::Limit("invalid glyph key"));
        }
        if width > MAX_GLYPH_EDGE || height > MAX_GLYPH_EDGE {
            return Err(GlyphCacheError::Limit("glyph dimensions exceed limit"));
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .ok_or(GlyphCacheError::Limit("glyph alpha size overflow"))?;
        if alpha.len() != expected {
            return Err(GlyphCacheError::Limit("glyph alpha length mismatch"));
        }
        alpha_total = alpha_total
            .checked_add(expected)
            .ok_or(GlyphCacheError::Limit("glyph cache alpha byte overflow"))?;
    }
    if alpha_total > MAX_CACHED_ALPHA_BYTES {
        return Err(GlyphCacheError::Limit(
            "glyph cache alpha payload exceeds limit",
        ));
    }
    let total_len = HEADER_LEN + entries.len() * ENTRY_HEADER_LEN + alpha_total + FOOTER_LEN;
    if total_len > MAX_CACHE_FILE_BYTES {
        return Err(GlyphCacheError::Limit("glyph cache file exceeds size limit"));
    }

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(fingerprint);
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for &(font_slot, font_index, pixel_size, glyph_id, left, top, width, height, ref alpha) in
        entries
    {
        out.push(font_slot);
        out.push(0);
        out.extend_from_slice(&font_index.to_le_bytes());
        out.extend_from_slice(&pixel_size.to_le_bytes());
        out.extend_from_slice(&glyph_id.to_le_bytes());
        out.extend_from_slice(&left.to_le_bytes());
        out.extend_from_slice(&top.to_le_bytes());
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.extend_from_slice(&(alpha.len() as u32).to_le_bytes());
        out.extend_from_slice(alpha);
    }
    let checksum = crc32_ieee(&out);
    out.extend_from_slice(&checksum);
    Ok(out)
}

/// Validate magic, version, fingerprint, CRC32, and per-entry bounds, returning
/// zero-copy borrowed slices referencing `bytes`.
pub fn decode_glyph_cache<'a>(
    bytes: &'a [u8],
    expected_fingerprint: &[u8; 16],
    slot_count: usize,
) -> Option<Vec<BorrowedGlyphRecord<'a>>> {
    if bytes.len() < HEADER_LEN + FOOTER_LEN || bytes.len() > MAX_CACHE_FILE_BYTES {
        return None;
    }
    let (body, footer) = bytes.split_at(bytes.len() - FOOTER_LEN);
    if &body[..4] != MAGIC {
        return None;
    }
    let version = u32::from_le_bytes(body[4..8].try_into().ok()?);
    if version != FORMAT_VERSION || &body[8..8 + FINGERPRINT_LEN] != expected_fingerprint {
        return None;
    }
    if footer != crc32_ieee(body).as_slice() {
        return None;
    }
    let count =
        u32::from_le_bytes(body[8 + FINGERPRINT_LEN..HEADER_LEN].try_into().ok()?) as usize;
    if count > MAX_CACHED_ENTRIES {
        return None;
    }

    let mut cursor = HEADER_LEN;
    let mut alpha_total = 0usize;
    let mut records = Vec::with_capacity(count);
    for _ in 0..count {
        if body.len().saturating_sub(cursor) < ENTRY_HEADER_LEN {
            return None;
        }
        let font_slot = body[cursor];
        let reserved = body[cursor + 1];
        let font_index = u16::from_le_bytes(body[cursor + 2..cursor + 4].try_into().ok()?);
        let pixel_size = i16::from_le_bytes(body[cursor + 4..cursor + 6].try_into().ok()?);
        let glyph_id = u16::from_le_bytes(body[cursor + 6..cursor + 8].try_into().ok()?);
        let left = i16::from_le_bytes(body[cursor + 8..cursor + 10].try_into().ok()?);
        let top = i16::from_le_bytes(body[cursor + 10..cursor + 12].try_into().ok()?);
        let width = u16::from_le_bytes(body[cursor + 12..cursor + 14].try_into().ok()?);
        let height = u16::from_le_bytes(body[cursor + 14..cursor + 16].try_into().ok()?);
        let alpha_len = u32::from_le_bytes(body[cursor + 16..cursor + 20].try_into().ok()?) as usize;
        cursor += ENTRY_HEADER_LEN;

        if reserved != 0
            || usize::from(font_slot) >= slot_count
            || pixel_size <= 0
            || glyph_id == 0
            || width > MAX_GLYPH_EDGE
            || height > MAX_GLYPH_EDGE
        {
            return None;
        }
        let expected = usize::from(width).checked_mul(usize::from(height))?;
        if alpha_len != expected || body.len().saturating_sub(cursor) < alpha_len {
            return None;
        }
        alpha_total = alpha_total.checked_add(alpha_len)?;
        if alpha_total > MAX_CACHED_ALPHA_BYTES {
            return None;
        }
        let alpha = &body[cursor..cursor + alpha_len];
        cursor += alpha_len;
        records.push((
            font_slot, font_index, pixel_size, glyph_id, left, top, width, height, alpha,
        ));
    }
    if cursor != body.len() {
        return None;
    }
    Some(records)
}

/// Read a bounded regular non-symlink glyph cache file from disk.
pub fn read_glyph_cache_file(path: &Path) -> Option<Vec<u8>> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let file = opts.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_CACHE_FILE_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_CACHE_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_CACHE_FILE_BYTES {
        return None;
    }
    Some(bytes)
}

/// Atomically persist encoded glyph cache bytes via a sibling temp file + rename.
pub fn write_glyph_cache_file(path: &Path, payload: &[u8]) -> Result<(), GlyphCacheError> {
    if payload.len() > MAX_CACHE_FILE_BYTES {
        return Err(GlyphCacheError::Limit("glyph cache file exceeds size limit"));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("glyph-cache");
    let tmp_path = path.with_file_name(format!(".{file_name}.tmp.{}", std::process::id()));
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let write_res = (|| -> io::Result<()> {
        let mut file = opts.open(&tmp_path)?;
        file.write_all(payload)?;
        file.flush()
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_valid_entries_and_rejects_corruption_or_wrong_fingerprint() {
        let fp = compute_fingerprint("sans:abc", "scribe", 1.5);
        let other_fp = compute_fingerprint("sans:def", "scribe", 1.5);
        let entries = vec![
            (0, 0, 24, 42, 1, 18, 2, 3, vec![10, 20, 30, 40, 50, 60]),
            (1, 0, 30, 99, -2, 20, 1, 1, vec![255]),
        ];
        let encoded = encode_glyph_cache(&fp, &entries).unwrap();
        let decoded = decode_glyph_cache(&encoded, &fp, 2).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].8, &[10, 20, 30, 40, 50, 60]);
        assert_eq!(decoded[1].8, &[255]);

        // Reject wrong fingerprint, slot out of bounds, and bit flip.
        assert!(decode_glyph_cache(&encoded, &other_fp, 2).is_none());
        assert!(decode_glyph_cache(&encoded, &fp, 1).is_none());
        let mut corrupt = encoded.clone();
        corrupt[HEADER_LEN + 5] ^= 0x01;
        assert!(decode_glyph_cache(&corrupt, &fp, 2).is_none());

        // Verify disk round-trip.
        let dir = std::env::temp_dir().join(format!("kdk-glyph-cache-{}", std::process::id()));
        let file = dir.join("first-screen.bin");
        write_glyph_cache_file(&file, &encoded).unwrap();
        let read_back = read_glyph_cache_file(&file).unwrap();
        assert_eq!(read_back, encoded);
        let _ = fs::remove_dir_all(&dir);
    }
}
