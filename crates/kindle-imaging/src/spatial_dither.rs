//! Versioned 16-level E-ink spatial dithering (`Off`, `Bayer8`, serpentine Q8
//! `FloydSteinberg`) and ARMv7 NEON-vectorizable 16-lane row quantization.
//!
//! All modes emit strictly the 16 native Kindle grayscale codes (`0, 17, ..., 255`).

use std::sync::atomic::{AtomicBool, Ordering};

use crate::ImagingError;
use crate::parallel::{run_stripes, stripe_workers};

#[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
unsafe extern "C" {
    fn kindle_neon_quantize_row_in_place(row: *mut u8, len: usize, thresh16: *const u8);
    fn kindle_neon_quantize_row_with_thresholds(
        src: *const u8,
        dst: *mut u8,
        len: usize,
        thresh16: *const u8,
        dark_cutoff: u8,
    ) -> u32;
    fn kindle_neon_floyd_steinberg_q8_span(
        row_seg: *mut u8,
        cur_seg: *const i16,
        next_seg: *mut i16,
        len: usize,
        reverse: i32,
        state: *mut i32,
    );
    fn kindle_neon_bayer4_threshold_gray8(
        out: *mut u8,
        src: *const u8,
        len: usize,
        thresh4: *const u8,
    );
    fn kindle_neon_bayer4_threshold_rgb8(
        out: *mut u8,
        src: *const u8,
        len: usize,
        thresh4: *const u8,
    );
}

const WORK_BLOCK: usize = 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SpatialDither {
    Off,
    #[default]
    Bayer8,
    BlueNoise,
    FloydSteinberg,
}

impl SpatialDither {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Bayer8 => "bayer8",
            Self::BlueNoise => "blue_noise",
            Self::FloydSteinberg => "floyd_steinberg",
        }
    }

    pub const fn cache_key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Bayer8 => "bayer8_v1",
            Self::BlueNoise => "blue_noise16_v1",
            Self::FloydSteinberg => "floyd_steinberg_q8_v1",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "bayer8" | "bayer8_v1" => Some(Self::Bayer8),
            "blue_noise" | "blue_noise16" | "blue_noise16_v1" => Some(Self::BlueNoise),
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

/// Tileable 16x16 toroidal void-and-cluster blue-noise rank permutation (`0..=255`).
///
/// Suppresses low-frequency clumping and periodic grid moiré on manga screentones
/// while remaining embarrassingly parallel and directly 16-lane NEON-vectorizable.
pub const BLUE_NOISE16_RANKS: [u8; 256] = [
    164,  47, 232, 132, 188,  75, 199, 240, 113,  90,   5, 243, 121, 227,  82,   7,
    239,  72, 111,   1,  58, 223,  12, 172, 146, 225,  48, 104,  69, 183, 133, 205,
     33, 144, 196, 244, 167, 140,  99,  35,  64, 194, 131, 170, 217,  15,  55, 114,
     96, 174,  30,  87, 116,  46, 248, 213,  85,  10, 252,  27,  95, 155, 246, 191,
      8, 219,  63, 206,  14, 189, 151, 122, 180, 109, 145,  68, 187,  39, 141,  79,
    119, 254, 159, 130, 236,  78,  20,  54, 230,  32, 203, 221, 124, 235,  59, 210,
    149,  37, 101,  52, 176, 107, 209, 171,  74, 156,  89,  50,   0, 103, 166,  25,
    185,  77, 198,   3, 222,  34, 137, 251,   6, 128, 241, 177, 138, 200,  86, 229,
     49, 135, 242, 147,  88, 163,  62,  94, 197,  44, 106,  28,  70, 250,  16, 115,
    215,  13, 110,  67, 192, 237,  18, 120, 226, 162, 190, 218, 152, 181,  60, 160,
     83, 173, 207,  29, 126,  45, 182, 148,  24,  66,  84,  11,  97,  41, 129, 238,
    105,  42, 249, 161,  98, 212,  80, 245, 108, 211, 142, 247, 123, 224, 204,  21,
    195, 139,  61,   9, 228, 134,   4,  56, 165,  38, 184,  51, 168,   2,  73, 154,
    233,  81, 178, 117,  71, 169, 193,  93, 234, 118,  17, 231,  91, 112, 186,  36,
    125,  19, 202, 220,  43, 255,  31, 153, 216,  76, 136,  65, 208, 143, 253,  57,
    214, 150,  92,  26, 157, 102, 127,  53,  22, 179, 201, 158,  40,  23, 175, 100,
];

const fn make_blue_noise16_thresholds() -> [[u8; 16]; 16] {
    let mut thresholds = [[0u8; 16]; 16];
    let mut y = 0;
    while y < 16 {
        let mut x = 0;
        while x < 16 {
            let rank = BLUE_NOISE16_RANKS[y * 16 + x] as usize;
            // `rank < ((r * 256 + 8) / 17)` iff `r >= ceil((17 * rank + 9) / 256)`.
            thresholds[y][x] = ((17 * rank + 264) / 256) as u8;
            x += 1;
        }
        y += 1;
    }
    thresholds
}

/// 16x16 blue-noise remainder thresholds ready for 16-lane
/// [`quantize_row_with_thresholds`] (`0..=16` remainder per native 17-step band).
pub const BLUE_NOISE16_THRESHOLDS: [[u8; 16]; 16] = make_blue_noise16_thresholds();

/// Quantize one row of grayscale pixels into the 16 native Kindle codes
/// (`0, 17, ..., 255`) using 16-lane 8-bit arithmetic that matches
/// [`BAYER8_TABLES`] / [`OFF_TABLE`] bit-for-bit while auto-vectorizing cleanly
/// to ARMv7 NEON. Returns the count of dark pixels (`level <= 4`, tone `<= 68`).
#[inline]
pub fn quantize_row_with_thresholds(src: &[u8], dst: &mut [u8], thresh16: &[u8; 16]) -> u64 {
    debug_assert_eq!(src.len(), dst.len());
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        const MAX_C_CHUNK: usize = 1 << 20; // Multiple of 16; keeps u32 dark count overflow-free.
        let len = src.len().min(dst.len());
        let mut dark = 0u64;
        let mut offset = 0usize;
        while offset < len {
            let chunk = (len - offset).min(MAX_C_CHUNK);
            // SAFETY: `src` and `dst` are non-overlapping slices with at least `offset + chunk`
            // bytes, and `thresh16` has 16 bytes.
            let count = unsafe {
                kindle_neon_quantize_row_with_thresholds(
                    src.as_ptr().add(offset),
                    dst.as_mut_ptr().add(offset),
                    chunk,
                    thresh16.as_ptr(),
                    4,
                )
            };
            dark += u64::from(count);
            offset += chunk;
        }
        return dark;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    {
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
}

/// In-place 16-lane division-free row quantizer matching [`BAYER8_TABLES`] and
/// [`OFF_TABLE`] bit-for-bit without dark-pixel counting overhead.
///
/// Copies 256-byte tiles through a non-aliasing stack buffer so LLVM reliably
/// auto-vectorizes the 16-lane arithmetic to NEON/SSE2/AVX2 on every target.
#[inline]
fn quantize_row_in_place_with_thresholds(row: &mut [u8], thresh16: &[u8; 16]) {
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        if !row.is_empty() {
            // SAFETY: `row` is valid for `row.len()` mutable bytes and `thresh16` has 16 bytes.
            unsafe {
                kindle_neon_quantize_row_in_place(row.as_mut_ptr(), row.len(), thresh16.as_ptr());
            }
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    {
        let mut tile = [0u8; 256];
        let mut blocks = row.chunks_exact_mut(256);
        for block in &mut blocks {
            tile.copy_from_slice(block);
            for (sc, dc) in tile.chunks_exact(16).zip(block.chunks_exact_mut(16)) {
                for i in 0..16 {
                    let v = sc[i];
                    let hi = v >> 4;
                    let hi17 = (hi << 4) | hi;
                    let under = u8::from(v < hi17);
                    let q = hi - under;
                    let r = v.wrapping_sub(hi17).wrapping_add(under * 17);
                    let lvl = q + u8::from(r >= thresh16[i]);
                    dc[i] = (lvl << 4) | lvl;
                }
            }
        }
        let rem = blocks.into_remainder();
        let rem_len = rem.len();
        if rem_len > 0 {
            tile[..rem_len].copy_from_slice(rem);
            let mut src_chunks = tile[..rem_len].chunks_exact(16);
            let mut dst_chunks = rem.chunks_exact_mut(16);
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
                }
            }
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
            }
        }
    }
}

/// Branchless, division-free exact equivalent of
/// `(value + 2176).div_euclid(4352).clamp(0, 15) * 17`.
///
/// Since `4352 == 17 << 8`, clamping `v = value + 2176` to `0..=65280` yields
/// `u = (v >> 8) in 0..=255` with `(v / 4352) == (u / 17)`, computed purely in
/// registers without division or table-load latency on the error-diffusion chain.
#[cfg(any(test, not(any(feature = "c-neon", feature = "c-neon-extern"))))]
#[inline(always)]
fn quantize_floyd_steinberg_q8(value: i32) -> i32 {
    let vc = (value + 2176).clamp(0, 65_280) as u32;
    let u = vc >> 8;
    let hi = u >> 4;
    let hi17 = (hi << 4) | hi;
    let lvl = hi - u32::from(u < hi17);
    ((lvl << 4) | lvl) as i32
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
            const OFF_THRESH16: [u8; 16] = [9; 16];
            let workers = stripe_workers(length, height);
            if workers <= 1 {
                for chunk in active.chunks_mut(WORK_BLOCK) {
                    check_cancel().map_err(Err)?;
                    quantize_row_in_place_with_thresholds(chunk, &OFF_THRESH16);
                }
            } else {
                let stripe_bytes =
                    (length.div_ceil(workers)).div_ceil(WORK_BLOCK) * WORK_BLOCK;
                let cancelled = AtomicBool::new(false);
                let mut first_err: Option<E> = None;
                let take0 = stripe_bytes.min(active.len());
                let (s0, mut rest) = active.split_at_mut(take0);
                let mut worker_stripes: Vec<&mut [u8]> = Vec::with_capacity(workers - 1);
                while !rest.is_empty() {
                    let take = stripe_bytes.min(rest.len());
                    let (si, next_rest) = rest.split_at_mut(take);
                    rest = next_rest;
                    worker_stripes.push(si);
                }
                let cancel_flag = &cancelled;
                run_stripes(
                    &mut worker_stripes,
                    || {
                        for chunk in s0.chunks_mut(WORK_BLOCK) {
                            if let Err(err) = check_cancel() {
                                cancelled.store(true, Ordering::Relaxed);
                                first_err = Some(err);
                                break;
                            }
                            quantize_row_in_place_with_thresholds(chunk, &OFF_THRESH16);
                        }
                    },
                    |_, si| {
                        for chunk in si.chunks_mut(WORK_BLOCK) {
                            if cancel_flag.load(Ordering::Relaxed) {
                                return;
                            }
                            quantize_row_in_place_with_thresholds(chunk, &OFF_THRESH16);
                        }
                    },
                );
                if let Some(err) = first_err {
                    return Err(Err(err));
                }
            }
        }
        SpatialDither::Bayer8 => {
            let mut row_thresh = [[0u8; 16]; 8];
            for y in 0..8 {
                let base = y * 8;
                for x in 0..8 {
                    let t = BAYER8_THRESHOLDS[base + x];
                    row_thresh[y][x] = t;
                    row_thresh[y][x + 8] = t;
                }
            }
            let workers = stripe_workers(length, height);
            if workers <= 1 {
                for (y, row) in active.chunks_exact_mut(width).enumerate() {
                    let thresh = &row_thresh[y & 7];
                    // `WORK_BLOCK` (1024) is a multiple of 16 and 8, preserving exact Bayer phase.
                    for chunk in row.chunks_mut(WORK_BLOCK) {
                        check_cancel().map_err(Err)?;
                        quantize_row_in_place_with_thresholds(chunk, thresh);
                    }
                }
            } else {
                // Align every stripe start row to a multiple of 8 so `y & 7` phase is unchanged.
                let stripe_rows = (height.div_ceil(workers)).div_ceil(8) * 8;
                let stripe_bytes = stripe_rows * width;
                let cancelled = AtomicBool::new(false);
                let mut first_err: Option<E> = None;
                let take0 = stripe_bytes.min(active.len());
                let (s0, mut rest) = active.split_at_mut(take0);
                let mut worker_stripes: Vec<&mut [u8]> = Vec::with_capacity(workers - 1);
                while !rest.is_empty() {
                    let take = stripe_bytes.min(rest.len());
                    let (si, next_rest) = rest.split_at_mut(take);
                    rest = next_rest;
                    worker_stripes.push(si);
                }
                let cancel_flag = &cancelled;
                let tables = &row_thresh;
                run_stripes(
                    &mut worker_stripes,
                    || {
                        for (y, row) in s0.chunks_exact_mut(width).enumerate() {
                            let thresh = &row_thresh[y & 7];
                            for chunk in row.chunks_mut(WORK_BLOCK) {
                                if let Err(err) = check_cancel() {
                                    cancelled.store(true, Ordering::Relaxed);
                                    first_err = Some(err);
                                    break;
                                }
                                quantize_row_in_place_with_thresholds(chunk, thresh);
                            }
                            if first_err.is_some() {
                                break;
                            }
                        }
                    },
                    |_, si| {
                        for (y, row) in si.chunks_exact_mut(width).enumerate() {
                            let thresh = &tables[y & 7];
                            for chunk in row.chunks_mut(WORK_BLOCK) {
                                if cancel_flag.load(Ordering::Relaxed) {
                                    return;
                                }
                                quantize_row_in_place_with_thresholds(chunk, thresh);
                            }
                        }
                    },
                );
                if let Some(err) = first_err {
                    return Err(Err(err));
                }
            }
        }
        SpatialDither::BlueNoise => {
            let workers = stripe_workers(length, height);
            if workers <= 1 {
                for (y, row) in active.chunks_exact_mut(width).enumerate() {
                    let thresh = &BLUE_NOISE16_THRESHOLDS[y & 15];
                    // `WORK_BLOCK` (1024) is a multiple of 16, preserving exact 16x16 blue-noise phase.
                    for chunk in row.chunks_mut(WORK_BLOCK) {
                        check_cancel().map_err(Err)?;
                        quantize_row_in_place_with_thresholds(chunk, thresh);
                    }
                }
            } else {
                // Align every stripe start row to a multiple of 16 so `y & 15` phase is preserved.
                let stripe_rows = (height.div_ceil(workers)).div_ceil(16) * 16;
                let stripe_bytes = stripe_rows * width;
                let cancelled = AtomicBool::new(false);
                let mut first_err: Option<E> = None;
                let take0 = stripe_bytes.min(active.len());
                let (s0, mut rest) = active.split_at_mut(take0);
                let mut worker_stripes: Vec<&mut [u8]> = Vec::with_capacity(workers - 1);
                while !rest.is_empty() {
                    let take = stripe_bytes.min(rest.len());
                    let (si, next_rest) = rest.split_at_mut(take);
                    rest = next_rest;
                    worker_stripes.push(si);
                }
                let cancel_flag = &cancelled;
                run_stripes(
                    &mut worker_stripes,
                    || {
                        for (y, row) in s0.chunks_exact_mut(width).enumerate() {
                            let thresh = &BLUE_NOISE16_THRESHOLDS[y & 15];
                            for chunk in row.chunks_mut(WORK_BLOCK) {
                                if let Err(err) = check_cancel() {
                                    cancelled.store(true, Ordering::Relaxed);
                                    first_err = Some(err);
                                    break;
                                }
                                quantize_row_in_place_with_thresholds(chunk, thresh);
                            }
                            if first_err.is_some() {
                                break;
                            }
                        }
                    },
                    |_, si| {
                        for (y, row) in si.chunks_exact_mut(width).enumerate() {
                            let thresh = &BLUE_NOISE16_THRESHOLDS[y & 15];
                            for chunk in row.chunks_mut(WORK_BLOCK) {
                                if cancel_flag.load(Ordering::Relaxed) {
                                    return;
                                }
                                quantize_row_in_place_with_thresholds(chunk, thresh);
                            }
                        }
                    },
                );
                if let Some(err) = first_err {
                    return Err(Err(err));
                }
            }
        }
        SpatialDither::FloydSteinberg => {
            // Q8 diffused error per pixel stays bounded well inside `[-4096, 4096]`,
            // so `i16` row buffers halve L1 cache traffic while staying bit-identical.
            let mut current = vec![0_i16; width + 2];
            let mut next = vec![0_i16; width + 2];
            #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
            {
                for (y, row) in active.chunks_exact_mut(width).enumerate() {
                    let cur_mid = &current[1..width + 1];
                    let mut state = [0_i32; 3];
                    if (y & 1) == 0 {
                        let mut x = 0usize;
                        while x < width {
                            check_cancel().map_err(Err)?;
                            let len = (width - x).min(WORK_BLOCK);
                            // SAFETY: slices cover `[x..x+len]` inside `row`, `cur_mid`, and `next`.
                            unsafe {
                                kindle_neon_floyd_steinberg_q8_span(
                                    row.as_mut_ptr().add(x),
                                    cur_mid.as_ptr().add(x),
                                    next.as_mut_ptr().add(x),
                                    len,
                                    0,
                                    state.as_mut_ptr(),
                                );
                            }
                            x += len;
                        }
                        next[width] = state[1] as i16;
                        next[width + 1] = state[2] as i16;
                    } else {
                        let mut rem = width;
                        while rem > 0 {
                            check_cancel().map_err(Err)?;
                            let start = rem.saturating_sub(WORK_BLOCK);
                            let len = rem - start;
                            // SAFETY: slices cover `[start..rem]` inside `row`, `cur_mid`, and `next[start+2..rem+2]`.
                            unsafe {
                                kindle_neon_floyd_steinberg_q8_span(
                                    row.as_mut_ptr().add(start),
                                    cur_mid.as_ptr().add(start),
                                    next.as_mut_ptr().add(start + 2),
                                    len,
                                    1,
                                    state.as_mut_ptr(),
                                );
                            }
                            rem = start;
                        }
                        next[1] = state[1] as i16;
                        next[0] = state[2] as i16;
                    }
                    std::mem::swap(&mut current, &mut next);
                }
            }
            #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
            for (y, row) in active.chunks_exact_mut(width).enumerate() {
                check_cancel().map_err(Err)?;
                let cur_mid = &current[1..width + 1];
                if (y & 1) == 0 {
                    // Forward pass: register-pipeline `carry_right` and `(n0, n1)`
                    // so every `next[x]` element is written once with no `next.fill(0)`.
                    let mut carry_right = 0_i32;
                    let mut n0 = 0_i32;
                    let mut n1 = 0_i32;
                    let mut x = 0usize;
                    while x < width {
                        let block_end = (x + WORK_BLOCK).min(width);
                        if x > 0 {
                            check_cancel().map_err(Err)?;
                        }
                        for ((px, &cur_err), next_dst) in row[x..block_end]
                            .iter_mut()
                            .zip(&cur_mid[x..block_end])
                            .zip(&mut next[x..block_end])
                        {
                            let value = (i32::from(*px) << 8) + i32::from(cur_err) + carry_right;
                            let quantized = quantize_floyd_steinberg_q8(value);
                            *px = quantized as u8;
                            let error = value - (quantized << 8);
                            let bias = (error >> 31) & 15;
                            let right = (((error << 3) - error) + bias) >> 4;
                            let lower_left = (((error << 1) + error) + bias) >> 4;
                            let lower = (((error << 2) + error) + bias) >> 4;
                            let lower_right = error - right - lower_left - lower;
                            carry_right = right;
                            *next_dst = (n0 + lower_left) as i16;
                            n0 = n1 + lower;
                            n1 = lower_right;
                        }
                        x = block_end;
                    }
                    next[width] = n0 as i16;
                    next[width + 1] = n1 as i16;
                } else {
                    // Reverse serpentine pass (`x = width - 1` down to `0`).
                    let mut carry_right = 0_i32;
                    let mut n0 = 0_i32;
                    let mut n1 = 0_i32;
                    let mut rem = width;
                    while rem > 0 {
                        let start = rem.saturating_sub(WORK_BLOCK);
                        if rem < width {
                            check_cancel().map_err(Err)?;
                        }
                        for ((px, &cur_err), next_dst) in row[start..rem]
                            .iter_mut()
                            .rev()
                            .zip(cur_mid[start..rem].iter().rev())
                            .zip(next[start + 2..rem + 2].iter_mut().rev())
                        {
                            let value = (i32::from(*px) << 8) + i32::from(cur_err) + carry_right;
                            let quantized = quantize_floyd_steinberg_q8(value);
                            *px = quantized as u8;
                            let error = value - (quantized << 8);
                            let bias = (error >> 31) & 15;
                            let right = (((error << 3) - error) + bias) >> 4;
                            let lower_left = (((error << 1) + error) + bias) >> 4;
                            let lower = (((error << 2) + error) + bias) >> 4;
                            let lower_right = error - right - lower_left - lower;
                            carry_right = right;
                            *next_dst = (n0 + lower_left) as i16;
                            n0 = n1 + lower;
                            n1 = lower_right;
                        }
                        rem = start;
                    }
                    next[1] = n0 as i16;
                    next[0] = n1 as i16;
                }
                std::mem::swap(&mut current, &mut next);
            }
        }
    }
    check_cancel().map_err(Err)
}

const fn make_bayer4_tone_tables() -> [[u8; 256]; 16] {
    const BAYER4: [[i32; 4]; 4] = [
        [0, 8, 2, 10],
        [12, 4, 14, 6],
        [3, 11, 1, 9],
        [15, 7, 13, 5],
    ];
    let mut tables = [[0u8; 256]; 16];
    let mut y = 0;
    while y < 4 {
        let mut x = 0;
        while x < 4 {
            let bias = BAYER4[y][x] - 8;
            let phase = y * 4 + x;
            let mut value = 0;
            while value < 256 {
                let mut adjusted = value as i32 + bias;
                if adjusted < 0 {
                    adjusted = 0;
                } else if adjusted > 255 {
                    adjusted = 255;
                }
                tables[phase][value] = (((adjusted + 8) / 17) * 17) as u8;
                value += 1;
            }
            x += 1;
        }
        y += 1;
    }
    tables
}

/// 4x4 Bayer 16-level ordered-dither LUT indexed by `[(y & 3) * 4 + (x & 3)][v]`.
pub static BAYER4_TONE_TABLES: [[u8; 256]; 16] = make_bayer4_tone_tables();

/// Canonical 4x4 Bayer binary thresholds `(rank * 16 + 8)` indexed by `[y & 3][x & 3]`.
pub const BAYER4_BINARY_THRESHOLDS: [[u8; 4]; 4] = [
    [8, 136, 40, 168],
    [200, 72, 232, 104],
    [56, 184, 24, 152],
    [248, 120, 216, 88],
];

#[inline]
const fn rotated_thresh4(row: [u8; 4], x_offset: usize) -> [u8; 4] {
    let shift = x_offset & 3;
    [
        row[shift],
        row[(shift + 1) & 3],
        row[(shift + 2) & 3],
        row[(shift + 3) & 3],
    ]
}

/// Fast-mode 4-phase binary Bayer thresholding into Gray8 (`0` or `255`) using
/// custom 4-lane thresholds: `dst[i] = if src[i] > thresh4[i & 3] { 255 } else { 0 }`.
///
/// Dispatches to ARMv7 NEON `vcgtq_u8` when `c-neon` / `c-neon-extern` is enabled.
#[inline]
pub fn bayer4_threshold_gray8_custom(dst: &mut [u8], src: &[u8], thresh4: &[u8; 4]) {
    let len = dst.len().min(src.len());
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        if len > 0 {
            // SAFETY: `dst` and `src` have at least `len` bytes and `thresh4` has 4 bytes.
            unsafe {
                kindle_neon_bayer4_threshold_gray8(
                    dst.as_mut_ptr(),
                    src.as_ptr(),
                    len,
                    thresh4.as_ptr(),
                );
            }
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    for (i, (&v, out)) in src[..len].iter().zip(dst[..len].iter_mut()).enumerate() {
        *out = if v > thresh4[i & 3] { 255 } else { 0 };
    }
}

/// Fast-mode 4x4 Bayer binary thresholding into Gray8 (`0` or `255`) for row `y`
/// starting at column phase `x_offset`.
#[inline]
pub fn bayer4_threshold_gray8(dst: &mut [u8], src: &[u8], y: usize, x_offset: usize) {
    let thresh4 = rotated_thresh4(BAYER4_BINARY_THRESHOLDS[y & 3], x_offset);
    bayer4_threshold_gray8_custom(dst, src, &thresh4);
}

/// Fast-mode 4-phase binary Bayer thresholding directly into packed RGB8
/// (`3 * count` bytes) using custom 4-lane thresholds (`src[i] > thresh4[i & 3]`).
#[inline]
pub fn bayer4_threshold_rgb8_custom(dst: &mut [u8], src: &[u8], thresh4: &[u8; 4]) {
    let len = src.len().min(dst.len() / 3);
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        if len > 0 {
            // SAFETY: `dst` has at least `3 * len` bytes, `src` has `len` bytes.
            unsafe {
                kindle_neon_bayer4_threshold_rgb8(
                    dst.as_mut_ptr(),
                    src.as_ptr(),
                    len,
                    thresh4.as_ptr(),
                );
            }
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    for (i, (&v, out)) in src[..len].iter().zip(dst.chunks_exact_mut(3)).enumerate() {
        let m = if v > thresh4[i & 3] { 255 } else { 0 };
        out[0] = m;
        out[1] = m;
        out[2] = m;
    }
}

/// Fast-mode 4x4 Bayer binary thresholding directly into packed RGB8 for row `y`
/// starting at column phase `x_offset`.
#[inline]
pub fn bayer4_threshold_rgb8(dst: &mut [u8], src: &[u8], y: usize, x_offset: usize) {
    let thresh4 = rotated_thresh4(BAYER4_BINARY_THRESHOLDS[y & 3], x_offset);
    bayer4_threshold_rgb8_custom(dst, src, &thresh4);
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
            SpatialDither::BlueNoise,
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

    #[test]
    fn floyd_steinberg_and_bayer8_match_reference_bit_for_bit() {
        // Exhaustive check of division-free FS quantizer over full realistic Q8 range.
        for v in -20_000..=85_000_i32 {
            let expected = (v + 2176).div_euclid(4352).clamp(0, 15) * 17;
            assert_eq!(quantize_floyd_steinberg_q8(v), expected, "mismatch at {v}");
        }

        // Exact reference implementation of serpentine Q8 Floyd-Steinberg.
        fn fs_reference(pixels: &mut [u8], width: usize) {
            let mut current = vec![0_i32; width + 2];
            let mut next = vec![0_i32; width + 2];
            for (y, row) in pixels.chunks_exact_mut(width).enumerate() {
                let reverse = y % 2 != 0;
                for position in 0..width {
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

        for &(w, h) in &[(1, 1), (7, 5), (256, 4), (317, 29), (533, 17), (4113, 3)] {
            let src: Vec<u8> = (0..w * h)
                .map(|i| ((i * 73 + (i >> 3) * 19 + 5) & 0xff) as u8)
                .collect();
            let mut got = src.clone();
            let mut expected = src.clone();
            apply_spatial_dither(&mut got, w, h, SpatialDither::FloydSteinberg).unwrap();
            fs_reference(&mut expected, w);
            assert_eq!(got, expected, "FS mismatch for {w}x{h}");

            // Bayer8 bit-exact parity against 16KB LUT across odd widths > WORK_BLOCK.
            let mut got_bayer = src.clone();
            apply_spatial_dither(&mut got_bayer, w, h, SpatialDither::Bayer8).unwrap();
            for y in 0..h {
                for x in 0..w {
                    assert_eq!(
                        got_bayer[y * w + x],
                        BAYER8_TABLES[(y % 8) * 8 + (x % 8)][usize::from(src[y * w + x])],
                        "Bayer8 mismatch at ({x},{y}) for {w}x{h}"
                    );
                }
            }
        }

        // Wide-row cooperative cancellation must stop before pixel `WORK_BLOCK * 2` on check #4.
        for algo in [
            SpatialDither::Off,
            SpatialDither::Bayer8,
            SpatialDither::BlueNoise,
            SpatialDither::FloydSteinberg,
        ] {
            let width = WORK_BLOCK * 4;
            let mut pixels = vec![128u8; width * 2];
            let mut checks = 0usize;
            let res = apply_spatial_dither_with_cancel(&mut pixels, width, 2, algo, || {
                checks += 1;
                if checks >= 4 { Err("cancelled") } else { Ok(()) }
            });
            assert_eq!(res, Err(Err("cancelled")));
            assert_eq!(checks, 4);
            assert_eq!(
                pixels[WORK_BLOCK * 2],
                128,
                "wide-row cancel missed for {algo:?}"
            );
        }
    }

    #[test]
    fn bayer4_tone_tables_and_binary_threshold_kernels_match_reference() {
        for phase in 0..16 {
            assert_eq!(BAYER4_TONE_TABLES[phase][0], 0);
            assert_eq!(BAYER4_TONE_TABLES[phase][255], 255);
            for v in 0..256 {
                assert_eq!(BAYER4_TONE_TABLES[phase][v] % 17, 0);
            }
        }

        let src: Vec<u8> = (0..57).map(|i| ((i * 37 + 13) & 0xff) as u8).collect();
        let mut gray = vec![0u8; src.len()];
        let mut rgb = vec![0u8; src.len() * 3];
        for y in 0..4 {
            for x_off in 0..4 {
                bayer4_threshold_gray8(&mut gray, &src, y, x_off);
                bayer4_threshold_rgb8(&mut rgb, &src, y, x_off);
                for (i, &v) in src.iter().enumerate() {
                    let t = BAYER4_BINARY_THRESHOLDS[y][(i + x_off) & 3];
                    let expect = if v > t { 255 } else { 0 };
                    assert_eq!(gray[i], expect, "gray mismatch at y={y} x_off={x_off} i={i}");
                    assert_eq!(&rgb[3 * i..3 * i + 3], &[expect, expect, expect]);
                }
            }
        }
    }

    #[test]
    fn blue_noise16_is_valid_permutation_phase_periodic_and_tone_accurate() {
        // Verify BLUE_NOISE16_RANKS is a strict permutation of 0..=255.
        let mut seen = [false; 256];
        for &r in &BLUE_NOISE16_RANKS {
            assert!(!seen[usize::from(r)], "duplicate blue-noise rank {r}");
            seen[usize::from(r)] = true;
        }
        assert!(seen.iter().all(|&s| s));

        // Verify parse/key/cache_key round-trip.
        assert_eq!(SpatialDither::parse(SpatialDither::BlueNoise.key()), Some(SpatialDither::BlueNoise));
        assert_eq!(
            SpatialDither::parse(SpatialDither::BlueNoise.cache_key()),
            Some(SpatialDither::BlueNoise)
        );

        // Verify 16x16 tiling periodicity across odd widths and multi-stripe heights.
        let (w, h) = (533usize, 48usize);
        let mut buf = vec![128u8; w * h];
        apply_spatial_dither(&mut buf, w, h, SpatialDither::BlueNoise).unwrap();
        assert!(buf.iter().all(|&p| p % 17 == 0));
        for y in 0..h {
            for x in 0..w {
                assert_eq!(
                    buf[y * w + x],
                    buf[(y & 15) * w + (x & 15)],
                    "blue-noise tiling mismatch at ({x}, {y})"
                );
            }
        }

        // Verify mean tone preservation across a full 16x16 tile for every input gray level.
        for v in 0u8..=255 {
            let mut tile = vec![v; 16 * 16];
            apply_spatial_dither(&mut tile, 16, 16, SpatialDither::BlueNoise).unwrap();
            let sum: u32 = tile.iter().map(|&p| u32::from(p)).sum();
            let mean = (sum as f32) / 256.0;
            assert!(
                (mean - f32::from(v)).abs() <= 0.6,
                "blue-noise mean drift at v={v}: got {mean:.2}"
            );
        }
    }
}
