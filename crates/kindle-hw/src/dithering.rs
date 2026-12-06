//! Hardware Y4 eligibility helpers, 4x4 Bayer software dithering, and
//! frame-bound raw-image regions for mixed text/image pages.

use std::fmt;
use std::io::{self, Read};

pub const MAX_RAW_IMAGE_REGIONS: usize = 128;

/// A raw image rectangle in the unrotated window's physical pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RawImageRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl RawImageRegion {
    pub fn endpoints(self) -> Option<(u32, u32)> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        Some((
            self.x.checked_add(self.width)?,
            self.y.checked_add(self.height)?,
        ))
    }

    pub fn contains(self, x: usize, y: usize) -> bool {
        let Ok(x) = u32::try_from(x) else { return false; };
        let Ok(y) = u32::try_from(y) else { return false; };
        let Some((x_end, y_end)) = self.endpoints() else {
            return false;
        };
        x >= self.x && x < x_end && y >= self.y && y < y_end
    }
}

/// A visible rotated image rectangle retaining the original uncropped image
/// coordinates so software Bayer phase matches across partial redraws.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PhysicalImageRegion {
    pub region: RawImageRegion,
    pub source: RawImageRegion,
    pub panel: (u32, u32),
    pub rotation: u32,
}

impl PhysicalImageRegion {
    pub fn image_local(&self, x: usize, y: usize) -> Option<(usize, usize)> {
        if !self.region.contains(x, y) {
            return None;
        }
        self.source.endpoints()?;
        let x = u32::try_from(x).ok()?;
        let y = u32::try_from(y).ok()?;
        if x >= self.panel.0 || y >= self.panel.1 {
            return None;
        }
        let (source_x, source_y) = match self.rotation % 360 {
            0 => (x, y),
            90 => (y, self.panel.0.checked_sub(x)?.checked_sub(1)?),
            180 => (
                self.panel.0.checked_sub(x)?.checked_sub(1)?,
                self.panel.1.checked_sub(y)?.checked_sub(1)?,
            ),
            270 => (self.panel.1.checked_sub(y)?.checked_sub(1)?, x),
            _ => return None,
        };
        let local_x = source_x.checked_sub(self.source.x)?;
        let local_y = source_y.checked_sub(self.source.y)?;
        (local_x < self.source.width && local_y < self.source.height)
            .then_some((local_x as usize, local_y as usize))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DitheringError {
    InvalidRegions,
    SequenceExhausted,
    StateUnavailable,
}

impl fmt::Display for DitheringError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidRegions => "the raw-image regions exceed their count or geometry limits",
            Self::SequenceExhausted => "the frame dithering sequence is exhausted",
            Self::StateUnavailable => "the frame dithering state is unavailable",
        })
    }
}

impl std::error::Error for DitheringError {}

/// Read exactly the 16-byte fixed-width `/proc/usid` identity without consuming
/// trailing NUL or newline padding.
pub fn read_supported_scribe(mut reader: impl Read) -> io::Result<bool> {
    let mut serial = [0u8; 16];
    reader.read_exact(&mut serial)?;
    Ok(supported_scribe(&serial))
}

/// Admit only the reviewed monochrome Scribe generations eligible for MediaTek
/// hardware Y8-to-Y4 dithering (never logs or retains the serial).
pub fn supported_scribe(serial: &[u8]) -> bool {
    if serial.len() != 16
        || serial[0] != b'G'
        || !serial
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    {
        return false;
    }
    matches!(
        &serial[3..6],
        b"27J"
            | b"2BL"
            | b"263"
            | b"227"
            | b"2BM"
            | b"23L"
            | b"23M"
            | b"270"
            | b"3V0"
            | b"3V1"
            | b"3X5"
            | b"3UV"
            | b"3X4"
            | b"3X3"
            | b"41E"
            | b"410"
    )
}

/// Quantize 8-bit grayscale into the 16-level e-ink palette (`0, 17, ..., 255`)
/// using a 4x4 ordered Bayer matrix anchored to physical coordinates.
///
/// Division-free and bit-identical to `(((adjusted + 8) / 17).min(15) * 17)`.
#[inline]
pub fn software_gray(value: u8, x: usize, y: usize) -> u8 {
    const BAYER_ADD: [[u8; 4]; 4] = [
        [0, 0, 0, 2],
        [4, 0, 6, 0],
        [0, 3, 0, 1],
        [7, 0, 5, 0],
    ];
    const BAYER_SUB: [[u8; 4]; 4] = [
        [8, 0, 6, 0],
        [0, 4, 0, 2],
        [5, 0, 7, 0],
        [0, 1, 0, 3],
    ];
    let rx = x & 3;
    let ry = y & 3;
    let adjusted = value
        .saturating_add(BAYER_ADD[ry][rx])
        .saturating_sub(BAYER_SUB[ry][rx]);
    quantize_level16_nearest(adjusted)
}

/// Exact division-free equivalent of `(((a as u16 + 8) / 17).min(15) * 17) as u8`.
#[inline(always)]
const fn quantize_level16_nearest(a: u8) -> u8 {
    let hi = a >> 4;
    let hi17 = (hi << 4) | hi;
    let under = (a < hi17) as u8;
    let q = hi - under;
    let r = a.wrapping_sub(hi17).wrapping_add(under * 17);
    let lvl = q + (r >= 9) as u8;
    (lvl << 4) | lvl
}

/// Vectorized 16-lane 4x4 Bayer software dithering for a horizontal span,
/// optionally fused with native `Y8INV` polarity inversion.
///
/// Bit-identical to calling `software_gray(src[i], x_start + i, y)` (followed
/// by `!v` when `inverted_gray8` is true) for every pixel in the span.
#[inline]
pub fn software_gray_row(
    dst: &mut [u8],
    src: &[u8],
    x_start: usize,
    y: usize,
    inverted_gray8: bool,
) {
    debug_assert_eq!(dst.len(), src.len());
    const BAYER_ADD: [[u8; 4]; 4] = [
        [0, 0, 0, 2],
        [4, 0, 6, 0],
        [0, 3, 0, 1],
        [7, 0, 5, 0],
    ];
    const BAYER_SUB: [[u8; 4]; 4] = [
        [8, 0, 6, 0],
        [0, 4, 0, 2],
        [5, 0, 7, 0],
        [0, 1, 0, 3],
    ];
    let ry = y & 3;
    let phase = x_start & 3;
    let mut add16 = [0u8; 16];
    let mut sub16 = [0u8; 16];
    for i in 0..16 {
        let rx = (phase + i) & 3;
        add16[i] = BAYER_ADD[ry][rx];
        sub16[i] = BAYER_SUB[ry][rx];
    }

    let xor_mask = if inverted_gray8 { 0xffu8 } else { 0x00u8 };
    let mut src_chunks = src.chunks_exact(16);
    let mut dst_chunks = dst.chunks_exact_mut(16);
    for (sc, dc) in (&mut src_chunks).zip(&mut dst_chunks) {
        for i in 0..16 {
            let a = sc[i].saturating_add(add16[i]).saturating_sub(sub16[i]);
            dc[i] = quantize_level16_nearest(a) ^ xor_mask;
        }
    }
    for (i, (&v, d)) in src_chunks
        .remainder()
        .iter()
        .zip(dst_chunks.into_remainder())
        .enumerate()
    {
        let a = v.saturating_add(add16[i]).saturating_sub(sub16[i]);
        *d = quantize_level16_nearest(a) ^ xor_mask;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_usid_accepts_scribe_codes_with_padding_and_rejects_others() {
        for suffix in [b"".as_slice(), b"\0", b"\0\0\n", b"\n"] {
            let mut input = b"G0023L0000000000".to_vec();
            input.extend_from_slice(suffix);
            assert!(read_supported_scribe(input.as_slice()).unwrap());
        }
        assert!(!supported_scribe(b"G009990000000000"));
        assert!(!supported_scribe(b"B0023L0000000000"));
    }

    #[test]
    fn software_gray_outputs_valid_16_level_palette_entries() {
        const BAYER_REF: [[i16; 4]; 4] = [
            [0, 8, 2, 10],
            [12, 4, 14, 6],
            [3, 11, 1, 9],
            [15, 7, 13, 5],
        ];
        assert_eq!(software_gray(0, 0, 0), 0);
        assert_eq!(software_gray(255, 3, 3), 255);
        for y in 0..4 {
            for x in 0..4 {
                for v in 0..=255u8 {
                    let adj = (i16::from(v) + BAYER_REF[y][x] - 8).clamp(0, 255) as u16;
                    let expected = (((adj + 8) / 17).min(15) * 17) as u8;
                    let q = software_gray(v, x, y);
                    assert_eq!(q, expected, "mismatch at ({x},{y}) v={v}");
                    assert_eq!(q % 17, 0);
                }
            }
        }

        // Verify 16-lane row helper across odd starts, widths, rows, and polarity.
        let src: Vec<u8> = (0..257).map(|i| (i & 0xff) as u8).collect();
        let mut dst = vec![0u8; src.len()];
        for inverted in [false, true] {
            for x_start in 0..4 {
                for y in 0..4 {
                    software_gray_row(&mut dst, &src, x_start, y, inverted);
                    for (i, &got) in dst.iter().enumerate() {
                        let base = software_gray(src[i], x_start + i, y);
                        let expected = if inverted { !base } else { base };
                        assert_eq!(got, expected);
                    }
                }
            }
        }
    }

    #[test]
    fn physical_image_region_recovers_local_coordinates_under_180_rotation() {
        let reg = PhysicalImageRegion {
            region: RawImageRegion { x: 0, y: 0, width: 100, height: 100 },
            source: RawImageRegion { x: 10, y: 20, width: 80, height: 60 },
            panel: (100, 100),
            rotation: 180,
        };
        // Physical (89, 79) rotates 180 -> source (10, 20) -> local (0, 0)
        assert_eq!(reg.image_local(89, 79), Some((0, 0)));
        assert_eq!(reg.image_local(95, 95), None);
    }
}
