//! A lossless grayscale target with a conservative RGB fallback.
//!
//! Slint's public target-pixel interface receives both opaque RGB colors and
//! premultiplied RGBA colors. A single channel exactly matches `Rgb8Pixel` while
//! every observed input is neutral. Non-neutral inputs invalidate that attempt:
//! the complete scene is rebuilt in RGB before any pixels can reach scanout.

use std::cell::Cell;

use slint::Rgb8Pixel;
use slint::platform::software_renderer::{
    PhysicalRegion, PremultipliedRgbaColor, RepaintBufferType, SoftwareRenderer, TargetPixel,
};

thread_local! {
    static NON_NEUTRAL_INPUT: Cell<bool> = const { Cell::new(false) };
}

fn observe_color(red: u8, green: u8, blue: u8) {
    // Neutral inputs avoid TLS entirely, including the per-pixel image path.
    if red != green || red != blue {
        NON_NEUTRAL_INPUT.set(true);
    }
}

pub(crate) struct ColorObservation {
    previous: bool,
}

impl ColorObservation {
    pub(crate) fn begin() -> Self {
        Self {
            previous: NON_NEUTRAL_INPUT.replace(false),
        }
    }

    pub(crate) fn saw_color(&self) -> bool {
        NON_NEUTRAL_INPUT.get()
    }
}

impl Drop for ColorObservation {
    fn drop(&mut self) {
        // Preserve an outer observation if rendering ever becomes reentrant.
        NON_NEUTRAL_INPUT.set(NON_NEUTRAL_INPUT.get() || self.previous);
    }
}

/// A canonical neutral channel, before thresholding or output inversion.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Gray8Pixel(u8);

impl Gray8Pixel {
    #[cfg(test)]
    pub(crate) fn value(self) -> u8 {
        self.0
    }

    pub(crate) fn as_u8_slice(pixels: &[Self]) -> &[u8] {
        // SAFETY: `Gray8Pixel` is `#[repr(transparent)]` over `u8`.
        unsafe { std::slice::from_raw_parts(pixels.as_ptr().cast::<u8>(), pixels.len()) }
    }

    pub(crate) fn from_u8_slice_mut(bytes: &mut [u8]) -> &mut [Self] {
        // SAFETY: `Gray8Pixel` is `#[repr(transparent)]` over `u8` with identical alignment.
        unsafe { std::slice::from_raw_parts_mut(bytes.as_mut_ptr().cast::<Self>(), bytes.len()) }
    }

    fn as_u8_slice_mut(pixels: &mut [Self]) -> &mut [u8] {
        // SAFETY: `Gray8Pixel` is `#[repr(transparent)]` over `u8`.
        unsafe { std::slice::from_raw_parts_mut(pixels.as_mut_ptr().cast::<u8>(), pixels.len()) }
    }
}

impl TargetPixel for Gray8Pixel {
    #[inline(always)]
    fn blend(&mut self, color: PremultipliedRgbaColor) {
        observe_color(color.red, color.green, color.blue);
        // Keep Slint 1.17.1's per-channel integer rounding exactly without
        // integer division. A colored candidate is deliberately discarded
        // rather than published as luma.
        self.0 = kindle_imaging::blend_gray8_pixel(self.0, u8::MAX - color.alpha, color.red);
    }

    #[inline]
    fn blend_slice(slice: &mut [Self], color: PremultipliedRgbaColor) {
        observe_color(color.red, color.green, color.blue);
        if color.alpha == 0 && color.red == 0 {
            return;
        }
        if color.alpha == u8::MAX {
            slice.fill(Self(color.red));
        } else {
            kindle_imaging::blend_gray8_slice(
                Self::as_u8_slice_mut(slice),
                u8::MAX - color.alpha,
                color.red,
            );
        }
    }

    #[inline(always)]
    fn from_rgb(red: u8, green: u8, blue: u8) -> Self {
        observe_color(red, green, blue);
        Self(red)
    }
}

enum SceneStorage {
    Gray(Vec<Gray8Pixel>),
    Rgb(Vec<Rgb8Pixel>),
}

/// Read-only canonical pixels, safe to apply output transforms repeatedly.
#[derive(Clone, Copy)]
pub(crate) enum ScenePixels<'a> {
    Gray(&'a [Gray8Pixel]),
    Rgb(&'a [Rgb8Pixel]),
}

/// Owns the retained scene used for partial redraws and resume rewrites.
pub(crate) struct RetainedScene {
    storage: SceneStorage,
}

#[cfg(test)]
fn copy_reverse(dst: &mut [u8], src: &[u8]) {
    debug_assert_eq!(dst.len(), src.len());
    let n = src.len();
    let chunks = n / 16;
    for i in 0..chunks {
        let s_start = n - (i + 1) * 16;
        let d_start = i * 16;
        let mut block = [0u8; 16];
        block.copy_from_slice(&src[s_start..s_start + 16]);
        block.reverse();
        dst[d_start..d_start + 16].copy_from_slice(&block);
    }
    let rem = n - chunks * 16;
    for i in 0..rem {
        dst[chunks * 16 + i] = src[rem - 1 - i];
    }
}

impl RetainedScene {
    /// Only monochrome 8-bpp scanout may opt into the grayscale target. Other
    /// framebuffer formats must keep the original RGB rendering path.
    pub(crate) fn new(pixel_count: usize, allow_gray8: bool) -> Self {
        Self {
            storage: if allow_gray8 {
                SceneStorage::Gray(vec![Gray8Pixel::default(); pixel_count])
            } else {
                SceneStorage::Rgb(vec![Rgb8Pixel::default(); pixel_count])
            },
        }
    }

    /// Allocate and touch one byte per 4 KiB page so Linux minor page faults
    /// happen during idle startup preparation rather than inside Frame #1 render.
    pub(crate) fn new_prefaulted(pixel_count: usize, allow_gray8: bool) -> Self {
        let mut scene = Self::new(pixel_count, allow_gray8);
        match &mut scene.storage {
            SceneStorage::Gray(pixels) => {
                let bytes = Gray8Pixel::as_u8_slice_mut(pixels);
                for offset in (0..bytes.len()).step_by(4096) {
                    // SAFETY: `offset < bytes.len()` and `bytes` is uniquely owned.
                    unsafe { std::ptr::write_volatile(bytes.as_mut_ptr().add(offset), 0) };
                }
            }
            SceneStorage::Rgb(pixels) => {
                for offset in (0..pixels.len()).step_by(4096 / std::mem::size_of::<Rgb8Pixel>()) {
                    // SAFETY: `offset < pixels.len()` and `pixels` is uniquely owned.
                    unsafe {
                        std::ptr::write_volatile(
                            pixels.as_mut_ptr().add(offset),
                            Rgb8Pixel::default(),
                        );
                    }
                }
            }
        }
        scene
    }

    pub(crate) fn matches(&self, pixel_count: usize, allow_gray8: bool) -> bool {
        match &self.storage {
            SceneStorage::Gray(pixels) => allow_gray8 && pixels.len() == pixel_count,
            SceneStorage::Rgb(pixels) => !allow_gray8 && pixels.len() == pixel_count,
        }
    }

    pub(crate) fn pixels(&self) -> ScenePixels<'_> {
        match &self.storage {
            SceneStorage::Gray(pixels) => ScenePixels::Gray(pixels),
            SceneStorage::Rgb(pixels) => ScenePixels::Rgb(pixels),
        }
    }

    /// Blit a canonical 8-bit grayscale frame directly into the retained Gray8
    /// scene buffer, centered on `paper` and optionally rotated 180 degrees.
    /// Returns `false` if the scene is not Gray8 or the source exceeds panel bounds.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn write_direct_gray(
        &mut self,
        src: &[u8],
        src_w: u32,
        src_h: u32,
        panel_w: u32,
        panel_h: u32,
        paper: u8,
        rotate_180: bool,
    ) -> bool {
        let SceneStorage::Gray(pixels) = &mut self.storage else {
            return false;
        };
        let (sw, sh, pw, ph) = (
            src_w as usize,
            src_h as usize,
            panel_w as usize,
            panel_h as usize,
        );
        if sw == 0 || sh == 0 || sw > pw || sh > ph || src.len() < sw * sh || pixels.len() < pw * ph
        {
            return false;
        }
        let dst = Gray8Pixel::as_u8_slice_mut(&mut pixels[..pw * ph]);
        if sw == pw && sh == ph {
            if !rotate_180 {
                dst.copy_from_slice(&src[..pw * ph]);
            } else {
                copy_reverse(dst, &src[..pw * ph]);
            }
            return true;
        }
        let x0 = (pw - sw) / 2;
        let y0 = (ph - sh) / 2;
        let top_end = if !rotate_180 { y0 } else { ph - y0 - sh };
        let bottom_start = if !rotate_180 { y0 + sh } else { ph - y0 };
        if top_end > 0 {
            dst[..top_end * pw].fill(paper);
        }
        if bottom_start < ph {
            dst[bottom_start * pw..].fill(paper);
        }
        let right_margin = pw - x0 - sw;
        for row in 0..sh {
            let dst_row = if !rotate_180 {
                &mut dst[(y0 + row) * pw..(y0 + row + 1) * pw]
            } else {
                let ry = ph - 1 - (y0 + row);
                &mut dst[ry * pw..(ry + 1) * pw]
            };
            let src_row = &src[row * sw..(row + 1) * sw];
            if !rotate_180 {
                if x0 > 0 {
                    dst_row[..x0].fill(paper);
                }
                dst_row[x0..x0 + sw].copy_from_slice(src_row);
                if right_margin > 0 {
                    dst_row[x0 + sw..].fill(paper);
                }
            } else {
                if right_margin > 0 {
                    dst_row[..right_margin].fill(paper);
                }
                copy_reverse(&mut dst_row[right_margin..right_margin + sw], src_row);
                if x0 > 0 {
                    dst_row[right_margin + sw..].fill(paper);
                }
            }
        }
        true
    }

    /// Render once into the retained format. The first non-neutral write makes
    /// the RGB fallback permanent, rebuilding the complete scene immediately.
    /// The caller's repaint policy and rendering rotation remain in effect.
    /// Restoring Slint's repaint policy can conservatively invalidate its cache
    /// for the next requested frame; it does not request another frame itself.
    pub(crate) fn render(
        &mut self,
        renderer: &SoftwareRenderer,
        pixel_stride: usize,
    ) -> PhysicalRegion {
        let pixel_count = match &mut self.storage {
            SceneStorage::Rgb(pixels) => return renderer.render(pixels, pixel_stride),
            SceneStorage::Gray(pixels) => {
                let (region, saw_color) = {
                    let observation = ColorObservation::begin();
                    let region = renderer.render(pixels, pixel_stride);
                    (region, observation.saw_color())
                };
                if !saw_color {
                    return region;
                }
                pixels.len()
            }
        };

        // Release the rejected channel before allocating the RGB replacement.
        // Never reconstruct RGB from gray: that would lose colored content and
        // per-channel alpha rounding in parts outside the current dirty region.
        self.storage = SceneStorage::Rgb(Vec::new());
        let SceneStorage::Rgb(pixels) = &mut self.storage else {
            unreachable!();
        };
        pixels.resize(pixel_count, Rgb8Pixel::default());
        let _full_repaint = FullRepaint::new(renderer);
        renderer.render(pixels, pixel_stride)
    }
}

struct FullRepaint<'a> {
    renderer: &'a SoftwareRenderer,
    previous: RepaintBufferType,
}

impl<'a> FullRepaint<'a> {
    fn new(renderer: &'a SoftwareRenderer) -> Self {
        let previous = renderer.repaint_buffer_type();
        renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
        Self { renderer, previous }
    }
}

impl Drop for FullRepaint<'_> {
    fn drop(&mut self) {
        self.renderer.set_repaint_buffer_type(self.previous);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_blending_matches_rgb_for_every_valid_channel_and_alpha() {
        let observation = ColorObservation::begin();
        for background in 0..=u8::MAX {
            for alpha in 0..=u8::MAX {
                for source in 0..=alpha {
                    let color = PremultipliedRgbaColor {
                        red: source,
                        green: source,
                        blue: source,
                        alpha,
                    };
                    let mut gray = Gray8Pixel(background);
                    let mut rgb = Rgb8Pixel::new(background, background, background);
                    gray.blend(color);
                    rgb.blend(color);
                    assert_eq!(
                        rgb,
                        Rgb8Pixel::new(gray.value(), gray.value(), gray.value())
                    );
                }
            }
        }
        assert!(!observation.saw_color());
    }

    #[test]
    fn opaque_and_slice_inputs_observe_color_before_the_candidate_is_exposed() {
        let observation = ColorObservation::begin();
        let mut pixels = [Gray8Pixel::from_rgb(77, 77, 77); 3];
        Gray8Pixel::blend_slice(
            &mut pixels,
            PremultipliedRgbaColor {
                red: 18,
                green: 18,
                blue: 18,
                alpha: 50,
            },
        );
        assert!(!observation.saw_color());
        let _candidate = Gray8Pixel::from_rgb(255, 0, 0);
        assert!(observation.saw_color());
        drop(observation);

        let observation = ColorObservation::begin();
        Gray8Pixel::blend_slice(
            &mut pixels,
            PremultipliedRgbaColor {
                red: 18,
                green: 17,
                blue: 18,
                alpha: 50,
            },
        );
        assert!(observation.saw_color());
    }

    #[test]
    fn colored_scalar_compositing_is_not_a_lossless_replacement_for_rgb() {
        let mut rgb = Rgb8Pixel::new(255, 0, 0);
        let luma = |pixel: Rgb8Pixel| {
            ((77 * u32::from(pixel.r) + 150 * u32::from(pixel.g) + 29 * u32::from(pixel.b)) >> 8)
                as u8
        };
        let scalar_before_blending = luma(rgb);
        rgb.blend(PremultipliedRgbaColor {
            red: 0,
            green: 0,
            blue: 0,
            alpha: 128,
        });
        assert_eq!(luma(rgb), 38);
        assert_eq!(u16::from(scalar_before_blending) * 127 / 255, 37);
    }

    #[test]
    fn storage_selection_uses_one_byte_only_when_explicitly_allowed() {
        assert_eq!(std::mem::size_of::<Gray8Pixel>(), 1);
        assert_eq!(std::mem::size_of::<Rgb8Pixel>(), 3);
        match RetainedScene::new(7, true).pixels() {
            ScenePixels::Gray(pixels) => assert_eq!(pixels.len(), 7),
            ScenePixels::Rgb(_) => panic!("the grayscale target should be selected"),
        }
        match RetainedScene::new(7, false).pixels() {
            ScenePixels::Rgb(pixels) => assert_eq!(pixels.len(), 7),
            ScenePixels::Gray(_) => panic!("the RGB target should be selected"),
        }
    }

    #[test]
    fn write_direct_gray_centers_letterbox_and_rotates_180() {
        let mut scene = RetainedScene::new(4 * 4, true);
        let src = [10u8, 20, 30, 40];
        assert!(scene.write_direct_gray(&src, 2, 2, 4, 4, 0xff, false));
        let ScenePixels::Gray(pixels) = scene.pixels() else {
            panic!("expected gray storage");
        };
        assert_eq!(
            Gray8Pixel::as_u8_slice(pixels),
            &[
                255, 255, 255, 255,
                255, 10, 20, 255,
                255, 30, 40, 255,
                255, 255, 255, 255,
            ]
        );
        assert!(scene.write_direct_gray(&src, 2, 2, 4, 4, 0x11, true));
        let ScenePixels::Gray(pixels) = scene.pixels() else {
            panic!("expected gray storage");
        };
        assert_eq!(
            Gray8Pixel::as_u8_slice(pixels),
            &[
                17, 17, 17, 17,
                17, 40, 30, 17,
                17, 20, 10, 17,
                17, 17, 17, 17,
            ]
        );
        assert!(!scene.write_direct_gray(&src, 5, 2, 4, 4, 0xff, false));
        let mut rgb_scene = RetainedScene::new(4 * 4, false);
        assert!(!rgb_scene.write_direct_gray(&src, 2, 2, 4, 4, 0xff, false));

        for len in [0usize, 1, 15, 16, 17, 31, 32, 37] {
            let input: Vec<u8> = (0..len).map(|i| (i * 7 + 3) as u8).collect();
            let mut out = vec![0u8; len];
            copy_reverse(&mut out, &input);
            let mut expected = input;
            expected.reverse();
            assert_eq!(out, expected);
        }
    }
}
