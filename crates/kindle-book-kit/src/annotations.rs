//! Lightweight vector ink annotation storage (`InkAnnotationStore`) keyed by
//! `(book_id, chapter_idx, page_anchor)` and compatible with Scribe Wacom EMR
//! [`StylusStroke`] / `InkFastPath`.
//!
//! Serializes to a zero-dependency deterministic compact binary format
//! (`KINK0001`) with a trailing FNV-1a integrity checksum and atomic FAT-safe
//! persistence via [`kindle_hw::write_file_atomic`].

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use kindle_eink_ui::stylus::{StylusPoint, StylusStroke, StylusTool};
use kindle_hw::refresh::PhysicalRect;
use kindle_hw::storage_io::write_file_atomic;

/// Magic header for serialized [`InkAnnotationStore`] binary files.
pub const KINK_MAGIC: &[u8; 8] = b"KINK0001";
const KINK_VERSION: u32 = 1;
const MAX_PAGES: usize = 65_536;
const MAX_STROKES_PER_PAGE: usize = 16_384;
const MAX_POINTS_PER_STROKE: usize = 131_072;
const MAX_BOOK_ID_BYTES: usize = 1024;

/// Deterministic key identifying an annotated page inside a book.
///
/// `page_anchor` is typically either the page's starting UTF-8 byte offset or a
/// stable content hash produced by [`page_anchor_hash`].
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct AnnotationPageKey {
    pub book_id: String,
    pub chapter_idx: usize,
    pub page_anchor: u64,
}

impl AnnotationPageKey {
    pub fn new(book_id: impl Into<String>, chapter_idx: usize, page_anchor: u64) -> Self {
        Self {
            book_id: book_id.into(),
            chapter_idx,
            page_anchor,
        }
    }
}

/// Compute a deterministic 64-bit FNV-1a anchor hash for a page's visible text.
pub fn page_anchor_hash(page_text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in page_text.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Errors returned when loading, decoding, or saving an [`InkAnnotationStore`].
#[derive(Debug)]
pub enum AnnotationIoError {
    Io(io::Error),
    InvalidMagic,
    UnsupportedVersion(u32),
    ChecksumMismatch,
    UnexpectedEof,
    InvalidData(&'static str),
}

impl fmt::Display for AnnotationIoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "annotation I/O error: {err}"),
            Self::InvalidMagic => f.write_str("invalid KINK0001 annotation file magic"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported KINK version: {v}"),
            Self::ChecksumMismatch => f.write_str("annotation payload checksum mismatch"),
            Self::UnexpectedEof => f.write_str("truncated KINK annotation payload"),
            Self::InvalidData(msg) => write!(f, "invalid annotation data: {msg}"),
        }
    }
}

impl std::error::Error for AnnotationIoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for AnnotationIoError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// In-memory vector stroke store keyed by [`AnnotationPageKey`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct InkAnnotationStore {
    pages: BTreeMap<AnnotationPageKey, Vec<StylusStroke>>,
    dirty: bool,
}

impl InkAnnotationStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_stroke(&mut self, key: AnnotationPageKey, stroke: StylusStroke) {
        if stroke.is_empty() {
            return;
        }
        self.pages.entry(key).or_default().push(stroke);
        self.dirty = true;
    }

    pub fn strokes(&self, key: &AnnotationPageKey) -> &[StylusStroke] {
        self.pages.get(key).map_or(&[], Vec::as_slice)
    }

    pub fn undo_last_stroke(&mut self, key: &AnnotationPageKey) -> Option<StylusStroke> {
        let list = self.pages.get_mut(key)?;
        let popped = list.pop()?;
        if list.is_empty() {
            self.pages.remove(key);
        }
        self.dirty = true;
        Some(popped)
    }

    pub fn clear_page(&mut self, key: &AnnotationPageKey) -> bool {
        if self.pages.remove(key).is_some() {
            self.dirty = true;
            true
        } else {
            false
        }
    }

    /// Erase any strokes on `key` whose bounding box intersects `eraser_rect`
    /// and contains at least one point inside `eraser_rect`. Returns removed count.
    pub fn erase_strokes_in_rect(
        &mut self,
        key: &AnnotationPageKey,
        eraser_rect: PhysicalRect,
    ) -> usize {
        let Some(list) = self.pages.get_mut(key) else {
            return 0;
        };
        let before = list.len();
        list.retain(|stroke| {
            let Some(bounds) = stroke.bounds() else {
                return false;
            };
            if !rects_intersect(bounds, eraser_rect) {
                return true;
            }
            !stroke
                .points
                .iter()
                .any(|pt| rect_contains_point(eraser_rect, pt.x, pt.y))
        });
        let removed = before - list.len();
        if list.is_empty() {
            self.pages.remove(key);
        }
        if removed > 0 {
            self.dirty = true;
        }
        removed
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn total_stroke_count(&self) -> usize {
        self.pages.values().map(Vec::len).sum()
    }

    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn mark_clean(&mut self) {
        self.dirty = false;
    }

    /// Encode all annotations into the deterministic `KINK0001` binary format.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.total_stroke_count() * 128);
        out.extend_from_slice(KINK_MAGIC);
        out.extend_from_slice(&KINK_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.pages.len() as u32).to_le_bytes());

        for (key, strokes) in &self.pages {
            let id_bytes = key.book_id.as_bytes();
            out.extend_from_slice(&(id_bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(id_bytes);
            out.extend_from_slice(&(key.chapter_idx as u64).to_le_bytes());
            out.extend_from_slice(&key.page_anchor.to_le_bytes());
            out.extend_from_slice(&(strokes.len() as u32).to_le_bytes());

            for stroke in strokes {
                let tool_byte = match stroke.tool {
                    StylusTool::Pen => 0u8,
                    StylusTool::Rubber => 1u8,
                };
                out.push(tool_byte);
                out.push(stroke.ink_luma);
                out.extend_from_slice(&stroke.max_pressure.to_le_bytes());
                out.extend_from_slice(&stroke.min_width_q2.to_le_bytes());
                out.extend_from_slice(&stroke.max_width_q2.to_le_bytes());
                out.extend_from_slice(&stroke.eraser_radius_q2.to_le_bytes());
                out.extend_from_slice(&(stroke.points.len() as u32).to_le_bytes());

                for pt in &stroke.points {
                    out.extend_from_slice(&pt.x.to_le_bytes());
                    out.extend_from_slice(&pt.y.to_le_bytes());
                    out.extend_from_slice(&pt.pressure.to_le_bytes());
                    out.extend_from_slice(&pt.tilt_x.to_le_bytes());
                    out.extend_from_slice(&pt.tilt_y.to_le_bytes());
                    out.extend_from_slice(&pt.time_ms.to_le_bytes());
                }
            }
        }

        let checksum = fnv1a_32(&out);
        out.extend_from_slice(&checksum.to_le_bytes());
        out
    }

    /// Decode a `KINK0001` binary payload with bounds validation and checksum
    /// verification.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AnnotationIoError> {
        if bytes.len() < 16 + 4 {
            return Err(AnnotationIoError::UnexpectedEof);
        }
        let body_len = bytes.len() - 4;
        let expected_crc = u32::from_le_bytes([
            bytes[body_len],
            bytes[body_len + 1],
            bytes[body_len + 2],
            bytes[body_len + 3],
        ]);
        if fnv1a_32(&bytes[..body_len]) != expected_crc {
            return Err(AnnotationIoError::ChecksumMismatch);
        }

        let mut reader = ByteReader::new(&bytes[..body_len]);
        let magic = reader.take(8)?;
        if magic != KINK_MAGIC {
            return Err(AnnotationIoError::InvalidMagic);
        }
        let version = reader.read_u32()?;
        if version != KINK_VERSION {
            return Err(AnnotationIoError::UnsupportedVersion(version));
        }
        let page_count = reader.read_u32()? as usize;
        if page_count > MAX_PAGES {
            return Err(AnnotationIoError::InvalidData("page_count exceeds limit"));
        }

        let mut pages = BTreeMap::new();
        for _ in 0..page_count {
            let id_len = reader.read_u32()? as usize;
            if id_len > MAX_BOOK_ID_BYTES {
                return Err(AnnotationIoError::InvalidData("book_id exceeds limit"));
            }
            let id_raw = reader.take(id_len)?;
            let book_id = std::str::from_utf8(id_raw)
                .map_err(|_| AnnotationIoError::InvalidData("book_id is not UTF-8"))?
                .to_owned();
            let chapter_idx = usize::try_from(reader.read_u64()?)
                .map_err(|_| AnnotationIoError::InvalidData("chapter_idx overflow"))?;
            let page_anchor = reader.read_u64()?;
            let stroke_count = reader.read_u32()? as usize;
            if stroke_count > MAX_STROKES_PER_PAGE {
                return Err(AnnotationIoError::InvalidData("stroke_count exceeds limit"));
            }

            let mut strokes = Vec::with_capacity(stroke_count);
            for _ in 0..stroke_count {
                let tool = match reader.read_u8()? {
                    0 => StylusTool::Pen,
                    1 => StylusTool::Rubber,
                    _ => return Err(AnnotationIoError::InvalidData("unknown stylus tool tag")),
                };
                let ink_luma = reader.read_u8()?;
                let max_pressure = reader.read_u16()?;
                let min_width_q2 = reader.read_u16()?;
                let max_width_q2 = reader.read_u16()?;
                let eraser_radius_q2 = reader.read_u16()?;
                let point_count = reader.read_u32()? as usize;
                if point_count > MAX_POINTS_PER_STROKE {
                    return Err(AnnotationIoError::InvalidData("point_count exceeds limit"));
                }

                let mut stroke = StylusStroke {
                    tool,
                    max_pressure,
                    min_width_q2,
                    max_width_q2,
                    eraser_radius_q2,
                    ink_luma,
                    points: Vec::with_capacity(point_count),
                    bounds: None,
                };
                for _ in 0..point_count {
                    let pt = StylusPoint {
                        x: reader.read_i32()?,
                        y: reader.read_i32()?,
                        pressure: reader.read_u16()?,
                        tilt_x: reader.read_i16()?,
                        tilt_y: reader.read_i16()?,
                        time_ms: reader.read_u64()?,
                    };
                    stroke.push(pt);
                }
                strokes.push(stroke);
            }
            if !strokes.is_empty() {
                pages.insert(
                    AnnotationPageKey {
                        book_id,
                        chapter_idx,
                        page_anchor,
                    },
                    strokes,
                );
            }
        }

        if reader.remaining() != 0 {
            return Err(AnnotationIoError::InvalidData("trailing unexpected bytes"));
        }
        Ok(Self {
            pages,
            dirty: false,
        })
    }

    /// Atomically persist the store to `path` and clear `dirty` on success.
    pub fn save_atomic(&mut self, path: &Path, durable: bool) -> Result<(), AnnotationIoError> {
        let payload = self.to_bytes();
        write_file_atomic(path, &payload, 0o600, durable)?;
        self.dirty = false;
        Ok(())
    }

    /// Load an [`InkAnnotationStore`] from `path`, returning an empty store if
    /// the file does not exist yet.
    pub fn load_or_empty(path: &Path) -> Result<Self, AnnotationIoError> {
        match fs::read(path) {
            Ok(bytes) => Self::from_bytes(&bytes),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::new()),
            Err(err) => Err(AnnotationIoError::Io(err)),
        }
    }
}

fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in bytes {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn rects_intersect(a: PhysicalRect, b: PhysicalRect) -> bool {
    let ax1 = i64::from(a.x) + i64::from(a.width);
    let ay1 = i64::from(a.y) + i64::from(a.height);
    let bx1 = i64::from(b.x) + i64::from(b.width);
    let by1 = i64::from(b.y) + i64::from(b.height);
    i64::from(a.x) < bx1 && i64::from(b.x) < ax1 && i64::from(a.y) < by1 && i64::from(b.y) < ay1
}

fn rect_contains_point(r: PhysicalRect, x: i32, y: i32) -> bool {
    let rx1 = i64::from(r.x) + i64::from(r.width);
    let ry1 = i64::from(r.y) + i64::from(r.height);
    i64::from(x) >= i64::from(r.x)
        && i64::from(x) < rx1
        && i64::from(y) >= i64::from(r.y)
        && i64::from(y) < ry1
}

struct ByteReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    const fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], AnnotationIoError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(AnnotationIoError::UnexpectedEof)?;
        if end > self.buf.len() {
            return Err(AnnotationIoError::UnexpectedEof);
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, AnnotationIoError> {
        Ok(self.take(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, AnnotationIoError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_i16(&mut self) -> Result<i16, AnnotationIoError> {
        let b = self.take(2)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, AnnotationIoError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i32(&mut self) -> Result<i32, AnnotationIoError> {
        let b = self.take(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, AnnotationIoError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_stroke(x0: i32, y0: i32) -> StylusStroke {
        let mut s = StylusStroke::new(StylusTool::Pen, 4095, 1.5, 4.5, 16.0, 0);
        s.push(StylusPoint {
            x: x0,
            y: y0,
            pressure: 1200,
            tilt_x: -10,
            tilt_y: 15,
            time_ms: 1000,
        });
        s.push(StylusPoint {
            x: x0 + 25,
            y: y0 + 12,
            pressure: 2600,
            tilt_x: -5,
            tilt_y: 20,
            time_ms: 1016,
        });
        s
    }

    #[test]
    fn binary_roundtrip_checksum_undo_and_eraser_work() {
        let mut store = InkAnnotationStore::new();
        let key_a = AnnotationPageKey::new("weread-991", 3, page_anchor_hash("第一页正文"));
        let key_b = AnnotationPageKey::new("weread-991", 3, 4096);

        store.add_stroke(key_a.clone(), sample_stroke(100, 200));
        store.add_stroke(key_a.clone(), sample_stroke(400, 600));
        store.add_stroke(key_b.clone(), sample_stroke(50, 80));
        assert!(store.is_dirty());
        assert_eq!(store.page_count(), 2);
        assert_eq!(store.total_stroke_count(), 3);

        // Binary KINK0001 round-trip is bit-exact.
        let mut encoded = store.to_bytes();
        assert_eq!(&encoded[..8], KINK_MAGIC);
        let decoded = InkAnnotationStore::from_bytes(&encoded).expect("decode KINK0001");
        assert!(!decoded.is_dirty());
        assert_eq!(decoded.strokes(&key_a), store.strokes(&key_a));
        assert_eq!(decoded.strokes(&key_b), store.strokes(&key_b));

        // Corrupting any byte triggers ChecksumMismatch.
        encoded[12] ^= 0x01;
        assert!(matches!(
            InkAnnotationStore::from_bytes(&encoded),
            Err(AnnotationIoError::ChecksumMismatch)
        ));

        // Eraser removes only the intersecting stroke.
        let erased = store.erase_strokes_in_rect(
            &key_a,
            PhysicalRect {
                x: 90,
                y: 190,
                width: 40,
                height: 40,
            },
        );
        assert_eq!(erased, 1);
        assert_eq!(store.strokes(&key_a).len(), 1);

        // Undo removes remaining stroke and prunes empty page entry.
        assert!(store.undo_last_stroke(&key_a).is_some());
        assert!(store.strokes(&key_a).is_empty());
        assert_eq!(store.page_count(), 1);
    }

    #[test]
    fn save_atomic_and_load_or_empty_roundtrip_on_disk() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "kindle-book-kit-ink-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("book.kink");

        let empty = InkAnnotationStore::load_or_empty(&path).expect("missing file -> empty");
        assert_eq!(empty.total_stroke_count(), 0);

        let mut store = InkAnnotationStore::new();
        let key = AnnotationPageKey::new("legado-1", 0, 128);
        store.add_stroke(key.clone(), sample_stroke(20, 40));
        store.save_atomic(&path, false).expect("save atomic");
        assert!(!store.is_dirty());

        let reloaded = InkAnnotationStore::load_or_empty(&path).expect("reload");
        assert_eq!(reloaded.strokes(&key), store.strokes(&key));

        let _ = fs::remove_dir_all(&dir);
    }
}
