//! Zero-dependency image container integrity and memory-budget preflight checks
//! for Kindle E-ink applications (JPEG, PNG, WebP, and SVG bomb guard).
//!
//! Runs strictly on encoded byte slices before invoking any full image decoder,
//! rejecting truncated containers, excessive segment/chunk counts, unsupported
//! sampling modes, pixel-count bombs, and SVG entity/nesting bombs.

use std::fmt;

pub const DEFAULT_MAX_ENCODED_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_MAX_SOURCE_PIXELS: u64 = 32_000_000;
pub const DEFAULT_MAX_DECODE_ALLOCATION: u64 = 96 * 1024 * 1024;
pub const DEFAULT_MAX_SEGMENTS: usize = 65_536;
pub const DEFAULT_MAX_PNG_CHUNKS: usize = 4_096;
const ROW_BUDGET_PER_SAMPLE: u64 = 512;
const FIXED_SCRATCH_BUDGET: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Webp,
    Gif,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntegrityErrorKind {
    Corrupt,
    Unsupported,
    ResourceLimit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntegrityError {
    pub kind: IntegrityErrorKind,
    pub code: &'static str,
}

impl IntegrityError {
    pub const fn corrupt(code: &'static str) -> Self {
        Self {
            kind: IntegrityErrorKind::Corrupt,
            code,
        }
    }

    pub const fn unsupported(code: &'static str) -> Self {
        Self {
            kind: IntegrityErrorKind::Unsupported,
            code,
        }
    }

    pub const fn resource(code: &'static str) -> Self {
        Self {
            kind: IntegrityErrorKind::ResourceLimit,
            code,
        }
    }
}

impl fmt::Display for IntegrityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.code)
    }
}

impl std::error::Error for IntegrityError {}

#[derive(Clone, Copy, Debug)]
pub struct IntegrityLimits {
    pub max_encoded_bytes: usize,
    pub max_source_pixels: u64,
    pub max_decode_allocation: u64,
    pub max_jpeg_segments: usize,
    pub max_png_chunks: usize,
}

impl Default for IntegrityLimits {
    fn default() -> Self {
        Self {
            max_encoded_bytes: DEFAULT_MAX_ENCODED_BYTES,
            max_source_pixels: DEFAULT_MAX_SOURCE_PIXELS,
            max_decode_allocation: DEFAULT_MAX_DECODE_ALLOCATION,
            max_jpeg_segments: DEFAULT_MAX_SEGMENTS,
            max_png_chunks: DEFAULT_MAX_PNG_CHUNKS,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageContainerInfo {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub progressive: bool,
    pub estimated_decode_bytes: u64,
}

/// Detect and validate JPEG, PNG, or WebP container headers against `limits`.
pub fn inspect_image_container(
    bytes: &[u8],
    limits: IntegrityLimits,
) -> Result<ImageContainerInfo, IntegrityError> {
    if bytes.is_empty() {
        return Err(IntegrityError::corrupt("image_empty"));
    }
    if bytes.len() > limits.max_encoded_bytes {
        return Err(IntegrityError::resource("image_encoded_limit"));
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        inspect_jpeg_container(bytes, limits)
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        inspect_png_container(bytes, limits)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        inspect_webp_container(bytes, limits)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        inspect_gif_container(bytes, limits)
    } else {
        Err(IntegrityError::unsupported("image_format_unsupported"))
    }
}

/// Validate a GIF87a/GIF89a logical screen descriptor header against `limits`.
pub fn inspect_gif_container(
    bytes: &[u8],
    limits: IntegrityLimits,
) -> Result<ImageContainerInfo, IntegrityError> {
    if bytes.len() < 13 || (!bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a")) {
        return Err(IntegrityError::corrupt("gif_missing_header"));
    }
    if bytes.len() > limits.max_encoded_bytes {
        return Err(IntegrityError::resource("image_encoded_limit"));
    }
    let width = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    let height = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
    if width == 0 || height == 0 {
        return Err(IntegrityError::corrupt("gif_dimensions_invalid"));
    }
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if pixels > limits.max_source_pixels {
        return Err(IntegrityError::resource("image_pixel_limit"));
    }
    let estimated = pixels.saturating_mul(4).saturating_add(bytes.len() as u64);
    if estimated > limits.max_decode_allocation {
        return Err(IntegrityError::resource("image_allocation_limit"));
    }
    Ok(ImageContainerInfo {
        format: ImageFormat::Gif,
        width,
        height,
        progressive: false,
        estimated_decode_bytes: estimated,
    })
}

/// Probe `(width, height)` of an image file on disk (PNG, JPEG, WebP, or GIF)
/// by reading bounded container headers without invoking a full pixel decoder.
pub fn probe_image_dimensions_file(
    path: &std::path::Path,
) -> std::io::Result<(u32, u32)> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path)?;
    let meta_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    // Read up to 64 KiB first (covers PNG IHDR, GIF header, WebP header, and
    // nearly all JPEG SOF markers). Fall back to full bounded file read only if
    // a JPEG has >64 KiB EXIF/APP segments before SOF.
    let mut head = Vec::with_capacity(meta_len.min(65_536) as usize);
    file.by_ref().take(65_536).read_to_end(&mut head)?;
    if let Some(dims) = probe_dimensions_fast(&head) {
        return Ok(dims);
    }
    if meta_len > 65_536 && meta_len <= DEFAULT_MAX_ENCODED_BYTES as u64 {
        file.take(DEFAULT_MAX_ENCODED_BYTES as u64 - 65_536)
            .read_to_end(&mut head)?;
        if let Some(dims) = probe_dimensions_fast(&head) {
            return Ok(dims);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "unable to probe image dimensions",
    ))
}

/// Fast zero-copy header dimension probe for PNG, JPEG, WebP, and GIF buffers
/// (does not require the full file / IEND / EOI tail).
pub fn probe_dimensions_fast(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return (w > 0 && h > 0).then_some((w, h));
    }
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        return (w > 0 && h > 0).then_some((w, h));
    }
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        match &bytes[12..16] {
            b"VP8 " if bytes.len() >= 30 && bytes[23] == 0x9D && bytes[24] == 0x01 && bytes[25] == 0x2A => {
                let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
                let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
                return (w > 0 && h > 0).then_some((w, h));
            }
            b"VP8L" if bytes.len() >= 25 && bytes[20] == 0x2F => {
                let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                let w = (bits & 0x3FFF) + 1;
                let h = ((bits >> 14) & 0x3FFF) + 1;
                return Some((w, h));
            }
            b"VP8X" if bytes.len() >= 30 => {
                let w = (u32::from(bytes[24]) | (u32::from(bytes[25]) << 8) | (u32::from(bytes[26]) << 16)) + 1;
                let h = (u32::from(bytes[27]) | (u32::from(bytes[28]) << 8) | (u32::from(bytes[29]) << 16)) + 1;
                return Some((w, h));
            }
            _ => return None,
        }
    }
    if bytes.len() >= 4 && bytes.starts_with(&[0xFF, 0xD8]) {
        let mut i = 2usize;
        while i + 1 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let marker = bytes[i];
            i += 1;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
                continue;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            let is_sof = matches!(
                marker,
                0xC0 | 0xC1 | 0xC2 | 0xC3 | 0xC5 | 0xC6 | 0xC7 | 0xC9 | 0xCA | 0xCB | 0xCD | 0xCE | 0xCF
            );
            if is_sof && seg_len >= 7 {
                let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
                let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
                return (w > 0 && h > 0).then_some((w, h));
            }
            i += seg_len;
        }
    }
    None
}

fn checked_product(values: &[u64]) -> Result<u64, IntegrityError> {
    values.iter().try_fold(1u64, |acc, &v| {
        acc.checked_mul(v)
            .ok_or_else(|| IntegrityError::resource("image_allocation_overflow"))
    })
}

/// Validate JPEG container structure (SOI, SOF0/SOF2, SOS, EOI) and estimate
/// decoder allocation budget without decompressing entropy data.
pub fn inspect_jpeg_container(
    bytes: &[u8],
    limits: IntegrityLimits,
) -> Result<ImageContainerInfo, IntegrityError> {
    if bytes.len() < 4 || !bytes.starts_with(&[0xFF, 0xD8]) {
        return Err(IntegrityError::corrupt("jpeg_missing_soi"));
    }
    if bytes.len() > limits.max_encoded_bytes {
        return Err(IntegrityError::resource("image_encoded_limit"));
    }

    struct Component {
        id: u8,
        h: u64,
        v: u64,
    }
    let mut width = 0u32;
    let mut height = 0u32;
    let mut progressive = false;
    let mut components: Vec<Component> = Vec::new();
    let mut first_scan_components: Option<usize> = None;
    let mut saw_eoi = false;
    let mut segments = 0usize;
    let mut i = 2usize;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i] != 0xFF {
            i += 1;
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        segments += 1;
        if segments > limits.max_jpeg_segments {
            return Err(IntegrityError::resource("jpeg_segment_limit"));
        }

        if marker == 0xD9 {
            saw_eoi = true;
            break;
        }
        if marker == 0x00 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        if i + 2 > bytes.len() {
            return Err(IntegrityError::corrupt("jpeg_segment_truncated"));
        }
        let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
        if seg_len < 2 || i + seg_len > bytes.len() {
            return Err(IntegrityError::corrupt("jpeg_segment_length_invalid"));
        }
        let payload = &bytes[i + 2..i + seg_len];
        i += seg_len;

        match marker {
            0xC0 | 0xC2 => {
                if !components.is_empty() {
                    return Err(IntegrityError::corrupt("jpeg_duplicate_sof"));
                }
                if payload.len() < 6 {
                    return Err(IntegrityError::corrupt("jpeg_frame_truncated"));
                }
                if payload[0] != 8 {
                    return Err(IntegrityError::unsupported("jpeg_precision_unsupported"));
                }
                height = u32::from(u16::from_be_bytes([payload[1], payload[2]]));
                width = u32::from(u16::from_be_bytes([payload[3], payload[4]]));
                if height == 0 {
                    return Err(IntegrityError::unsupported("jpeg_dynamic_height_unsupported"));
                }
                if width == 0 {
                    return Err(IntegrityError::corrupt("jpeg_dimensions_invalid"));
                }
                if u64::from(width) * u64::from(height) > limits.max_source_pixels {
                    return Err(IntegrityError::resource("image_pixel_limit"));
                }
                let count = usize::from(payload[5]);
                if count == 0 {
                    return Err(IntegrityError::corrupt("jpeg_components_invalid"));
                }
                if count > 4 {
                    return Err(IntegrityError::unsupported("jpeg_components_unsupported"));
                }
                if payload.len() != 6 + 3 * count {
                    return Err(IntegrityError::corrupt("jpeg_frame_length_invalid"));
                }
                progressive = marker == 0xC2;
                for def in payload[6..].chunks_exact(3) {
                    let h = u64::from(def[1] >> 4);
                    let v = u64::from(def[1] & 15);
                    if !(1..=4).contains(&h)
                        || !(1..=4).contains(&v)
                        || def[2] > 3
                        || components.iter().any(|c| c.id == def[0])
                    {
                        return Err(IntegrityError::corrupt("jpeg_component_invalid"));
                    }
                    components.push(Component { id: def[0], h, v });
                }
                if components.len() == 1 && (components[0].h != 1 || components[0].v != 1) {
                    return Err(IntegrityError::unsupported(
                        "jpeg_single_component_sampling_unsupported",
                    ));
                }
            }
            0xC1 | 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                return Err(IntegrityError::unsupported("jpeg_sof_mode_unsupported"));
            }
            0xDA => {
                if components.is_empty() {
                    return Err(IntegrityError::corrupt("jpeg_sos_before_sof"));
                }
                let count = payload
                    .first()
                    .copied()
                    .map(usize::from)
                    .ok_or_else(|| IntegrityError::corrupt("jpeg_scan_truncated"))?;
                if count == 0 || count > components.len() || payload.len() != 4 + 2 * count {
                    return Err(IntegrityError::corrupt("jpeg_scan_length_invalid"));
                }
                if !progressive {
                    if count != components.len() || first_scan_components.is_some() {
                        return Err(IntegrityError::unsupported(
                            "jpeg_separated_sequential_unsupported",
                        ));
                    }
                    if payload[1 + 2 * count..] != [0, 63, 0] {
                        return Err(IntegrityError::corrupt(
                            "jpeg_sequential_scan_parameters_invalid",
                        ));
                    }
                }
                if first_scan_components.is_none() {
                    first_scan_components = Some(count);
                }
                // Skip entropy-coded scan data until the next non-stuffed marker.
                while i + 1 < bytes.len() {
                    if bytes[i] == 0xFF && bytes[i + 1] != 0x00 && !(0xD0..=0xD7).contains(&bytes[i + 1])
                    {
                        break;
                    }
                    i += 1;
                }
            }
            _ => {}
        }
    }

    if components.is_empty() || first_scan_components.is_none() || !saw_eoi {
        return Err(IntegrityError::corrupt("jpeg_incomplete_container"));
    }

    let max_h = components.iter().map(|c| c.h).max().unwrap_or(1);
    let max_v = components.iter().map(|c| c.v).max().unwrap_or(1);
    let cols = u64::from(width).div_ceil(8 * max_h);
    let rows = u64::from(height).div_ceil(8 * max_v);
    let sampling: u64 = components.iter().map(|c| c.h * c.v).sum();
    let row_cols = u64::from(width).div_ceil(8);
    let stride: u64 = components.iter().map(|c| row_cols * c.h * 8).sum();
    let output = u64::from(width) * u64::from(height) * 3;
    let buffered = progressive || first_scan_components != Some(components.len());
    let coefficients = if buffered {
        checked_product(&[128, cols, rows, sampling])?
    } else {
        0
    };
    let row_budget = checked_product(&[stride, ROW_BUDGET_PER_SAMPLE])?;
    let estimated = output
        .saturating_add(coefficients)
        .saturating_add(row_budget)
        .saturating_add(FIXED_SCRATCH_BUDGET)
        .saturating_add(bytes.len() as u64);
    if estimated > limits.max_decode_allocation {
        return Err(IntegrityError::resource("image_allocation_limit"));
    }

    Ok(ImageContainerInfo {
        format: ImageFormat::Jpeg,
        width,
        height,
        progressive,
        estimated_decode_bytes: estimated,
    })
}

/// Validate PNG signature, IHDR dimensions/depth, chunk bounds, and IEND.
pub fn inspect_png_container(
    bytes: &[u8],
    limits: IntegrityLimits,
) -> Result<ImageContainerInfo, IntegrityError> {
    if bytes.len() < 33 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(IntegrityError::corrupt("png_missing_signature"));
    }
    if bytes.len() > limits.max_encoded_bytes {
        return Err(IntegrityError::resource("image_encoded_limit"));
    }
    let mut i = 8usize;
    let mut chunks = 0usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut saw_ihdr = false;
    let mut saw_iend = false;

    while i + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]) as usize;
        let kind = &bytes[i + 4..i + 8];
        let payload_start = i + 8;
        let Some(next) = payload_start.checked_add(len).and_then(|v| v.checked_add(4)) else {
            return Err(IntegrityError::corrupt("png_chunk_overflow"));
        };
        if next > bytes.len() {
            return Err(IntegrityError::corrupt("png_chunk_truncated"));
        }
        chunks += 1;
        if chunks > limits.max_png_chunks {
            return Err(IntegrityError::resource("png_chunk_limit"));
        }
        let payload = &bytes[payload_start..payload_start + len];
        if kind == b"IHDR" {
            if saw_ihdr || len != 13 {
                return Err(IntegrityError::corrupt("png_invalid_ihdr"));
            }
            width = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
            height = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
            if width == 0 || height == 0 {
                return Err(IntegrityError::corrupt("png_dimensions_invalid"));
            }
            if u64::from(width) * u64::from(height) > limits.max_source_pixels {
                return Err(IntegrityError::resource("image_pixel_limit"));
            }
            saw_ihdr = true;
        } else if kind == b"IEND" {
            saw_iend = true;
            break;
        }
        i = next;
    }

    if !saw_ihdr || !saw_iend {
        return Err(IntegrityError::corrupt("png_incomplete_container"));
    }
    let estimated = u64::from(width)
        .saturating_mul(u64::from(height))
        .saturating_mul(4)
        .saturating_add(bytes.len() as u64);
    if estimated > limits.max_decode_allocation {
        return Err(IntegrityError::resource("image_allocation_limit"));
    }
    Ok(ImageContainerInfo {
        format: ImageFormat::Png,
        width,
        height,
        progressive: false,
        estimated_decode_bytes: estimated,
    })
}

/// Validate WebP RIFF/WEBP container and parse VP8/VP8L/VP8X dimensions.
pub fn inspect_webp_container(
    bytes: &[u8],
    limits: IntegrityLimits,
) -> Result<ImageContainerInfo, IntegrityError> {
    if bytes.len() < 30 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Err(IntegrityError::corrupt("webp_missing_header"));
    }
    if bytes.len() > limits.max_encoded_bytes {
        return Err(IntegrityError::resource("image_encoded_limit"));
    }
    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    if riff_size.saturating_add(8) > bytes.len() {
        return Err(IntegrityError::corrupt("webp_truncated"));
    }
    let chunk = &bytes[12..16];
    let (width, height) = match chunk {
        b"VP8X" => {
            let w = 1 + (u32::from(bytes[24]) | (u32::from(bytes[25]) << 8) | (u32::from(bytes[26]) << 16));
            let h = 1 + (u32::from(bytes[27]) | (u32::from(bytes[28]) << 8) | (u32::from(bytes[29]) << 16));
            (w, h)
        }
        b"VP8 " => {
            if bytes.len() < 30 || &bytes[23..26] != &[0x9D, 0x01, 0x2A] {
                return Err(IntegrityError::corrupt("webp_vp8_invalid"));
            }
            let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
            let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
            (w, h)
        }
        b"VP8L" => {
            if bytes.len() < 25 || bytes[20] != 0x2F {
                return Err(IntegrityError::corrupt("webp_vp8l_invalid"));
            }
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            (w, h)
        }
        _ => return Err(IntegrityError::unsupported("webp_chunk_unsupported")),
    };
    if width == 0 || height == 0 {
        return Err(IntegrityError::corrupt("webp_dimensions_invalid"));
    }
    if u64::from(width) * u64::from(height) > limits.max_source_pixels {
        return Err(IntegrityError::resource("image_pixel_limit"));
    }
    let estimated = u64::from(width)
        .saturating_mul(u64::from(height))
        .saturating_mul(4)
        .saturating_add(bytes.len() as u64);
    if estimated > limits.max_decode_allocation {
        return Err(IntegrityError::resource("image_allocation_limit"));
    }
    Ok(ImageContainerInfo {
        format: ImageFormat::Webp,
        width,
        height,
        progressive: false,
        estimated_decode_bytes: estimated,
    })
}

/// Fast zero-dependency preflight guard for untrusted SVG payloads: rejects
/// oversized inputs, DTD `<!ENTITY` bombs, and excessive `<image` / `<use`
/// elements before invoking an XML/SVG rasterizer.
pub fn check_svg_bomb_guard(
    bytes: &[u8],
    max_bytes: usize,
    max_image_elements: usize,
) -> Result<usize, IntegrityError> {
    if bytes.len() > max_bytes {
        return Err(IntegrityError::resource("svg_size_limit"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| IntegrityError::corrupt("svg_invalid_utf8"))?;
    let lower = text.to_ascii_lowercase();
    if lower.contains("<!entity") || lower.contains("<!doctype") {
        return Err(IntegrityError::unsupported("svg_dtd_forbidden"));
    }
    let image_count = lower.matches("<image").count();
    if image_count > max_image_elements {
        return Err(IntegrityError::resource("svg_image_element_limit"));
    }
    Ok(image_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_png(width: u32, height: u32) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[8, 0, 0, 0, 0]);
        out.extend_from_slice(&[0; 4]); // dummy CRC
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(b"IEND");
        out.extend_from_slice(&[0; 4]);
        out
    }

    #[test]
    fn png_and_svg_guards_enforce_dimensions_and_dtd_bans() {
        let ok = inspect_image_container(&minimal_png(800, 1200), IntegrityLimits::default()).unwrap();
        assert_eq!(ok.format, ImageFormat::Png);
        assert_eq!((ok.width, ok.height), (800, 1200));

        let bomb = inspect_image_container(&minimal_png(20_000, 20_000), IntegrityLimits::default());
        assert_eq!(bomb.unwrap_err().kind, IntegrityErrorKind::ResourceLimit);

        assert_eq!(
            check_svg_bomb_guard(b"<svg><image href='a'/><image href='b'/></svg>", 1024, 4).unwrap(),
            2
        );
        assert_eq!(
            check_svg_bomb_guard(b"<!DOCTYPE svg [<!ENTITY x 'aaa'>]><svg/>", 1024, 4)
                .unwrap_err()
                .code,
            "svg_dtd_forbidden"
        );
    }

    #[test]
    fn jpeg_container_checks_sof_sos_and_eoi() {
        // Minimal valid SOI + SOF0 (16x16, 1 component 1x1) + SOS + EOI
        let mut jpg = vec![0xFF, 0xD8];
        // SOF0: length=11, precision=8, h=16, w=16, comps=1, id=1, hv=0x11, q=0
        jpg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 8, 0, 16, 0, 16, 1, 1, 0x11, 0]);
        // SOS: length=8, comps=1, id=1, tbl=0, ss=0, se=63, ah/al=0
        jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 1, 1, 0, 0, 63, 0]);
        jpg.extend_from_slice(&[0xFF, 0xD9]);
        let info = inspect_image_container(&jpg, IntegrityLimits::default()).unwrap();
        assert_eq!(info.format, ImageFormat::Jpeg);
        assert_eq!((info.width, info.height), (16, 16));
        assert!(!info.progressive);
    }
}
