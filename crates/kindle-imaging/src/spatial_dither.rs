//! Versioned 16-level E-ink spatial dithering (`Off`, `Bayer8`, serpentine Q8
//! `FloydSteinberg`) and ARMv7 NEON-vectorizable 16-lane row quantization.
//!
//! All modes emit strictly the 16 native Kindle grayscale codes (`0, 17, ..., 255`).

use crate::ImagingError;

const WORK_BLOCK: usize = 256;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SpatialDither {
    Off,
    #[default]
    Bayer8,
    FloydSteinberg,
}

impl SpatialDither {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Bayer8 => "bayer8",
            Self::FloydSteinberg => "floyd_steinberg",
        }
    }

    pub const fn cache_key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Bayer8 => "bayer8_v1",
            Self::FloydSteinberg => "floyd_steinberg_q8_v1",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "bayer8" | "bayer8_v1" => Some(Self::Bayer8),
            "floyd_steinberg" | "floyd_steinberg_q8_v1" => Some(Self::FloydSteinberg),
            _ => None,
        }
    }
}

const fn bayer_rank(x: usize, y: usize) -> usize {
    let mut rank = 0;
    let mut bit = 0;
    while bit < 3 {
        rank = rank * 4 + [0, 2, 3, 1][((y >> bit) & 1) * 2 + ((x >> bit) & 1)];
        bit += 1;
    }
    rank
}

const fn make_tone_tables() -> [[u8; 256]; 64] {
    let mut tables = [[0; 256]; 64];
    let mut phase = 0;
    while phase < 64 {
        let rank = bayer_rank(phase % 8, phase / 8);
        let mut value = 0;
        while value < 256 {
            let upper_count = ((value % 17) * 64 + 8) / 17;
            let level = value / 17 + if rank < upper_count { 1 } else { 0 };
            tables[phase][value] = ((if level > 15 { 15 } else { level }) * 17) as u8;
            value += 1;
        }
        phase += 1;
    }
    tables
}

const fn make_off_table() -> [u8; 256] {
    let mut table = [0u8; 256];
    let mut value = 0;
    while value < 256 {
        table[value] = (((value as u16 + 8) / 17) * 17) as u8;
        value += 1;
    }
    table
}

const fn make_bayer8_thresholds() -> [u8; 64] {
    let mut thresholds = [0u8; 64];
    let mut phase = 0;
    while phase < 64 {
        let rank = bayer_rank(phase % 8, phase / 8);
        // `rank < ((r * 64 + 8) / 17)` iff `r >= ceil((17 * rank + 9) / 64)`.
        thresholds[phase] = ((17 * rank + 72) / 64) as u8;
        phase += 1;
    }
    thresholds
}

pub const BAYER8_TABLES: [[u8; 256]; 64] = make_tone_tables();
pub const OFF_TABLE: [u8; 256] = make_off_table();
pub const BAYER8_THRESHOLDS: [u8; 64] = make_bayer8_thresholds();

/// Quantize one row of grayscale pixels into the 16 native Kindle codes
/// (`0, 17, ..., 255`) using 16-lane 8-bit arithmetic that matches
/// [`BAYER8_TABLES`] / [`OFF_TABLE`] bit-for-bit while auto-vectorizing cleanly
/// to ARMv7 NEON. Returns the count of dark pixels (`level <= 4`, tone `<= 68`).
#[inline]
pub fn quantize_row_with_thresholds(src: &[u8], dst: &mut [u8], thresh16: &[u8; 16]) -> u64 {
    debug_assert_eq!(src.len(), dst.len());
    let mut dark = 0u64;
    let mut src_blocks = src.chunks_exact(256);
    let mut dst_blocks = dst.chunks_exact_mut(256);
    for (sb, db) in (&mut src_blocks).zip(&mut dst_blocks) {
        let mut dark_lanes = [0u8; 16];
        for (sc, dc) in sb.chunks_exact(16).zip(db.chunks_exact_mut(16)) {
            for i in 0..16 {
                let v = sc[i];
                let hi = v >> 4;
                let hi17 = (hi << 4) | hi;
                let under = u8::from(v < hi17);
                let q = hi - under;
                let r = v.wrapping_sub(hi17).wrapping_add(under * 17);
                let lvl = q + u8::from(r >= thresh16[i]);
                dc[i] = (lvl << 4) | lvl;
                dark_lanes[i] += u8::from(lvl <= 4);
            }
        }
        let mut block_sum = 0u32;
        for &count in &dark_lanes {
            block_sum += u32::from(count);
        }
        dark += u64::from(block_sum);
    }
    let mut src_chunks = src_blocks.remainder().chunks_exact(16);
    let mut dst_chunks = dst_blocks.into_remainder().chunks_exact_mut(16);
    let mut tail_lanes = [0u8; 16];
    for (sc, dc) in (&mut src_chunks).zip(&mut dst_chunks) {
        for i in 0..16 {
            let v = sc[i];
            let hi = v >> 4;
            let hi17 = (hi << 4) | hi;
            let under = u8::from(v < hi17);
            let q = hi - under;
            let r = v.wrapping_sub(hi17).wrapping_add(under * 17);
            let lvl = q + u8::from(r >= thresh16[i]);
            dc[i] = (lvl << 4) | lvl;
            tail_lanes[i] += u8::from(lvl <= 4);
        }
    }
    let mut tail_sum = 0u32;
    for &count in &tail_lanes {
        tail_sum += u32::from(count);
    }
    dark += u64::from(tail_sum);
    for (i, (&v, d)) in src_chunks
        .remainder()
        .iter()
        .zip(dst_chunks.into_remainder())
        .enumerate()
    {
        let hi = v >> 4;
        let hi17 = (hi << 4) | hi;
        let under = u8::from(v < hi17);
        let q = hi - under;
        let r = v.wrapping_sub(hi17).wrapping_add(under * 17);
        let lvl = q + u8::from(r >= thresh16[i]);
        *d = (lvl << 4) | lvl;
        dark += u64::from(lvl <= 4);
    }
    dark
}

/// Apply in-place spatial dithering to a tightly packed Gray8 buffer (`width * height`).
pub fn apply_spatial_dither(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    algorithm: SpatialDither,
) -> Result<(), ImagingError> {
    apply_spatial_dither_with_cancel(pixels, width, height, algorithm, || Ok::<(), ()>(()))
        .map_err(|err| err.unwrap_or(ImagingError::Cancelled))
}

/// Apply in-place spatial dithering with periodic cooperative cancellation.
/// Leaves any trailing bytes beyond `width * height` untouched.
pub fn apply_spatial_dither_with_cancel<E>(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    algorithm: SpatialDither,
    mut check_cancel: impl FnMut() -> Result<(), E>,
) -> Result<(), Result<ImagingError, E>> {
    check_cancel().map_err(Err)?;
    let length = width
        .checked_mul(height)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
    if length == 0 {
        return Ok(());
    }
    if pixels.len() < length {
        return Err(Ok(ImagingError::InvalidBuffer));
    }
    let active = &mut pixels[..length];
    match algorithm {
        SpatialDither::Off => {
            for chunk in active.chunks_mut(WORK_BLOCK) {
                check_cancel().map_err(Err)?;
                for value in chunk {
                    *value = OFF_TABLE[usize::from(*value)];
                }
            }
        }
        SpatialDither::Bayer8 => {
            for (y, row) in active.chunks_exact_mut(width).enumerate() {
                let row_phase = (y % 8) * 8;
                for (block, chunk) in row.chunks_mut(WORK_BLOCK).enumerate() {
                    check_cancel().map_err(Err)?;
                    for (offset, value) in chunk.iter_mut().enumerate() {
                        let x = block * WORK_BLOCK + offset;
                        *value = BAYER8_TABLES[row_phase + (x % 8)][usize::from(*value)];
                    }
                }
            }
        }
        SpatialDither::FloydSteinberg => {
            let mut current = vec![0_i32; width + 2];
            let mut next = vec![0_i32; width + 2];
            for (y, row) in active.chunks_exact_mut(width).enumerate() {
                let reverse = y % 2 != 0;
                for position in 0..width {
                    if position % WORK_BLOCK == 0 {
                        check_cancel().map_err(Err)?;
                    }
                    let x = if reverse { width - 1 - position } else { position };
                    let value = i32::from(row[x]) * 256 + current[x + 1];
                    let quantized = (value + 2176).div_euclid(4352).clamp(0, 15) * 17;
                    row[x] = quantized as u8;
                    let error = value - quantized * 256;
                    let right = error * 7 / 16;
                    let lower_left = error * 3 / 16;
                    let lower = error * 5 / 16;
                    let lower_right = error - right - lower_left - lower;
                    if reverse {
                        current[x] += right;
                        next[x + 2] += lower_left;
                        next[x + 1] += lower;
                        next[x] += lower_right;
                    } else {
                        current[x + 2] += right;
                        next[x] += lower_left;
                        next[x + 1] += lower;
                        next[x + 2] += lower_right;
                    }
                }
                std::mem::swap(&mut current, &mut next);
                next.fill(0);
            }
        }
    }
    check_cancel().map_err(Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neon_row_quantizer_matches_bayer8_and_off_tables_bit_for_bit() {
        let all_values: Vec<u8> = (0u8..=255).collect();
        let mut dst = vec![0u8; 256];

        // Off mode: threshold = 9 for all 16 lanes.
        let off_thresh = [9u8; 16];
        let dark_off = quantize_row_with_thresholds(&all_values, &mut dst, &off_thresh);
        for (i, &got) in dst.iter().enumerate() {
            assert_eq!(got, OFF_TABLE[i]);
        }
        assert_eq!(dark_off, dst.iter().filter(|&&v| v <= 68).count() as u64);

        // Bayer8 mode: every row y in 0..8 and every x in 0..256.
        for y in 0..8 {
            let mut thresh16 = [0u8; 16];
            for x in 0..16 {
                thresh16[x] = BAYER8_THRESHOLDS[y * 8 + (x % 8)];
            }
            let dark = quantize_row_with_thresholds(&all_values, &mut dst, &thresh16);
            for (x, &got) in dst.iter().enumerate() {
                assert_eq!(got, BAYER8_TABLES[y * 8 + (x % 8)][x], "mismatch at ({x}, {y})");
            }
            assert_eq!(dark, dst.iter().filter(|&&v| v <= 68).count() as u64);
        }
    }

    #[test]
    fn all_algorithms_preserve_native_levels_and_tail_bytes() {
        for algo in [
            SpatialDither::Off,
            SpatialDither::Bayer8,
            SpatialDither::FloydSteinberg,
        ] {
            let mut storage = Vec::new();
            for _ in 0..9 {
                storage.extend((0u8..=15).map(|lvl| lvl * 17));
            }
            storage.extend([3, 42, 254]);
            let original = storage.clone();
            apply_spatial_dither(&mut storage, 16, 9, algo).unwrap();
            assert_eq!(storage, original);
        }
    }

    #[test]
    fn bayer8_is_phase_periodic_across_odd_widths_and_floyd_emits_only_native_codes() {
        let mut bayer = vec![128u8; 521 * 17];
        apply_spatial_dither(&mut bayer, 521, 17, SpatialDither::Bayer8).unwrap();
        for y in 0..17 {
            for x in 0..521 {
                assert_eq!(bayer[y * 521 + x], bayer[(y % 8) * 521 + (x % 8)]);
            }
        }

        let mut fs: Vec<u8> = (0..(131 * 19)).map(|i| (i % 256) as u8).collect();
        apply_spatial_dither(&mut fs, 131, 19, SpatialDither::FloydSteinberg).unwrap();
        assert!(fs.iter().all(|&p| p % 17 == 0));
    }
}
