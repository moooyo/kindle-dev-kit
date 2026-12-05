//! Crisp integer-scaled E-ink QR code bitmap renderer (`0`/`255` binary Gray8
//! with guaranteed white quiet zone, zero antialiasing).

use crate::ImagingError;

/// Render a square boolean QR module matrix (`side * side`, `true` = dark module)
/// into a tightly packed binary Gray8 buffer (`0` = black, `255` = white) with
/// `module_px` pixels per module and `quiet_modules` white border on all sides.
///
/// Returns `(pixels, output_side_px)`.
pub fn render_qr_matrix_gray8(
    modules: &[bool],
    side: u32,
    module_px: u32,
    quiet_modules: u32,
) -> Result<(Vec<u8>, u32), ImagingError> {
    let expected = (side as usize)
        .checked_mul(side as usize)
        .ok_or(ImagingError::DimensionOverflow)?;
    if side == 0 || module_px == 0 || modules.len() != expected {
        return Err(ImagingError::InvalidBuffer);
    }
    let total_modules = side
        .checked_add(
            quiet_modules
                .checked_mul(2)
                .ok_or(ImagingError::DimensionOverflow)?,
        )
        .ok_or(ImagingError::DimensionOverflow)?;
    let out_side = total_modules
        .checked_mul(module_px)
        .ok_or(ImagingError::DimensionOverflow)?;
    let out_len = (out_side as usize)
        .checked_mul(out_side as usize)
        .ok_or(ImagingError::DimensionOverflow)?;

    let mut pixels = vec![255u8; out_len];
    let stride = out_side as usize;
    let scale = module_px as usize;
    let offset = (quiet_modules as usize) * scale;

    for my in 0..side as usize {
        for mx in 0..side as usize {
            if !modules[my * (side as usize) + mx] {
                continue;
            }
            let y0 = offset + my * scale;
            let x0 = offset + mx * scale;
            for dy in 0..scale {
                let row = (y0 + dy) * stride;
                pixels[row + x0..row + x0 + scale].fill(0);
            }
        }
    }
    Ok((pixels, out_side))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_renderer_emits_binary_modules_with_pure_white_quiet_zone() {
        let matrix = [true, false, false, true];
        let (pixels, side) = render_qr_matrix_gray8(&matrix, 2, 3, 2).unwrap();
        // (2 + 2*2) * 3 = 18
        assert_eq!(side, 18);
        assert_eq!(pixels.len(), 18 * 18);
        assert!(pixels.iter().all(|&p| p == 0 || p == 255));
        // Quiet zone top row is pure white.
        assert!(pixels[..18 * 6].iter().all(|&p| p == 255));
        // Top-left dark module at (6..9, 6..9).
        assert_eq!(pixels[6 * 18 + 6], 0);
        assert_eq!(pixels[8 * 18 + 8], 0);
        // Top-right white module at (9..12, 6..9).
        assert_eq!(pixels[6 * 18 + 9], 255);
        // Bottom-right dark module at (9..12, 9..12).
        assert_eq!(pixels[9 * 18 + 9], 0);
    }
}
