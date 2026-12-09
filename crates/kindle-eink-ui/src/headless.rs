//! Headless KSC (`930x1240` / `1860x2480`) and KPW6 (`636x848` / `1272x1696`)
//! simulator backend with E-ink hardware protocol audit assertions and
//! zero-dependency 8-bit grayscale PNG export.

use std::fs;
use std::io;
use std::path::Path;

use kindle_hw::epdc::{all_binary_bytes, encode_native_gray};
use kindle_hw::profile::DeviceProfile;
use kindle_hw::refresh::RefreshWaveform;

use crate::arena::FrameArena;
use crate::diff::{DamagePlan, DamageRegion};
use crate::runtime::DisplayBackend;
use crate::surface::{PhysicalSurface, Rotation, SurfaceGeometry};
use crate::theme::ThemeMetrics;
use crate::types::SurfaceClass;

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const MAX_STORED_BLOCK: usize = 65_535;

/// Recorded presentation event captured by [`HeadlessBackend`].
#[derive(Clone, Copy, Debug)]
pub struct RecordedFrame {
    pub frame_index: u64,
    pub plan: DamagePlan,
    pub dirty_ratio: f32,
    /// `true` iff every framebuffer pixel inside `Binary + (DU|A2)` regions of
    /// `plan.active_regions()` is strictly `0x00` or `0xFF` at `present()` time.
    pub dirty_pixels_strictly_binary: bool,
}

/// Deterministic in-memory framebuffer backend for KSC/KPW6 verification,
/// protocol audits, and PNG capture.
pub struct HeadlessBackend {
    profile: DeviceProfile,
    fb_width: u32,
    fb_height: u32,
    stride: usize,
    rotation: Rotation,
    inverted_gray8: bool,
    scale_factor: u32,
    buf: Vec<u8>,
    history: Vec<RecordedFrame>,
}

impl HeadlessBackend {
    /// Create a Kindle Scribe (`930x1240` logical / `1860x2480` physical) backend.
    pub fn new_ksc() -> Self {
        Self::new_for_profile(DeviceProfile::Scribe, Rotation::Deg0, false)
    }

    /// Create a Kindle Paperwhite 6 (`636x848` logical / `1272x1696` physical) backend.
    pub fn new_kpw6() -> Self {
        Self::new_for_profile(DeviceProfile::Paperwhite6, Rotation::Deg0, false)
    }

    /// Create a headless backend matching `profile`, `rotation`, and `Y8`/`Y8INV`.
    pub fn new_for_profile(
        profile: DeviceProfile,
        rotation: Rotation,
        inverted_gray8: bool,
    ) -> Self {
        let (fb_width, fb_height) = profile.native_framebuffer_size();
        let stride = fb_width as usize;
        let fill_byte = encode_native_gray(0xFF, inverted_gray8);
        Self {
            profile,
            fb_width,
            fb_height,
            stride,
            rotation,
            inverted_gray8,
            scale_factor: 2,
            buf: vec![fill_byte; stride * (fb_height as usize)],
            history: Vec::new(),
        }
    }

    #[inline]
    pub const fn profile(&self) -> DeviceProfile {
        self.profile
    }

    #[inline]
    pub fn pixels(&self) -> &[u8] {
        &self.buf
    }

    #[inline]
    pub fn history(&self) -> &[RecordedFrame] {
        &self.history
    }

    #[inline]
    pub fn last_frame(&self) -> Option<&RecordedFrame> {
        self.history.last()
    }

    /// Read canonical luma (`0 = black`, `255 = white`) at canvas coordinates `(x, y)`.
    pub fn pixel_luma(&self, x: i32, y: i32) -> Option<u8> {
        let (cw, ch) = self.geometry().canvas_size();
        if x < 0 || y < 0 || x >= cw as i32 || y >= ch as i32 {
            return None;
        }
        let ux = x as u32;
        let uy = y as u32;
        let (fx, fy) = match self.rotation {
            Rotation::Deg0 => (ux, uy),
            Rotation::Deg90 => (self.fb_width - 1 - uy, ux),
            Rotation::Deg180 => (self.fb_width - 1 - ux, self.fb_height - 1 - uy),
            Rotation::Deg270 => (uy, self.fb_height - 1 - ux),
        };
        let raw = self.buf[(fy as usize) * self.stride + (fx as usize)];
        Some(encode_native_gray(raw, self.inverted_gray8))
    }

    /// Extract a tightly packed upright canonical Gray8 snapshot (`0 = black`,
    /// `255 = white`) matching `(canvas_w, canvas_h)`.
    pub fn snapshot_upright_luma(&self) -> (Vec<u8>, u32, u32) {
        let (cw, ch) = self.geometry().canvas_size();
        let mut out = vec![0u8; (cw as usize) * (ch as usize)];
        for y in 0..ch {
            let row_off = (y as usize) * (cw as usize);
            for x in 0..cw {
                out[row_off + (x as usize)] = self.pixel_luma(x as i32, y as i32).unwrap_or(0xFF);
            }
        }
        (out, cw, ch)
    }

    /// E-ink protocol audit: panic if any recorded non-`force_monochrome`
    /// `DU` or `A2` region contained non-binary (`!= 0x00 && != 0xFF`) pixels
    /// or a non-binary surface class.
    ///
    /// Intentional `RefreshIntent::FastFirstScreen { fast_text: true }` regions
    /// marked with `plan.region_force_monochrome(idx)` use hardware
    /// `EPDC_FLAG_FORCE_MONOCHROME` thresholding and are explicitly permitted.
    pub fn assert_du_updates_strictly_binary(&self) {
        for frame in &self.history {
            let mut has_strict_binary_waveform = false;
            for (idx, region) in frame.plan.active_regions().iter().enumerate() {
                if matches!(region.waveform, RefreshWaveform::Du | RefreshWaveform::A2)
                    && !frame.plan.region_force_monochrome(idx)
                {
                    has_strict_binary_waveform = true;
                    assert_eq!(
                        region.class,
                        SurfaceClass::Binary,
                        "E-ink protocol violation on frame {}: {:?} region had non-binary class {:?}",
                        frame.frame_index,
                        region.waveform,
                        region.class
                    );
                }
            }
            if has_strict_binary_waveform {
                assert!(
                    frame.dirty_pixels_strictly_binary,
                    "E-ink protocol violation on frame {}: DU/A2 region contained non-binary grayscale pixels",
                    frame.frame_index
                );
            }
        }
    }

    /// E-ink protocol audit: assert that recorded frame `frame_idx` had a
    /// dirty area fraction strictly below `max_ratio`.
    pub fn assert_dirty_ratio_below(&self, frame_idx: usize, max_ratio: f32) {
        let frame = self
            .history
            .get(frame_idx)
            .unwrap_or_else(|| panic!("recorded frame index {frame_idx} out of bounds"));
        assert!(
            frame.dirty_ratio < max_ratio,
            "frame {frame_idx} dirty ratio {:.4} >= threshold {:.4} (rects: {:?})",
            frame.dirty_ratio,
            max_ratio,
            frame.plan.active_rects()
        );
    }

    /// E-ink protocol audit: assert every interactive [`crate::arena::HitBox`]
    /// in `arena` satisfies the profile's minimum touch size (`56px` KSC / `48px` KPW6).
    pub fn assert_min_touch_targets<A>(&self, arena: &FrameArena<A>) {
        let min_px = ThemeMetrics::for_profile(self.profile, false).touch as i32;
        self.assert_min_touch_targets_px(arena, min_px);
    }

    /// E-ink protocol audit with an explicit logical minimum touch size.
    pub fn assert_min_touch_targets_px<A>(&self, arena: &FrameArena<A>, min_px: i32) {
        for (i, hb) in arena.hit_boxes.iter().enumerate() {
            assert!(
                hb.touch_rect.w >= min_px && hb.touch_rect.h >= min_px,
                "hit box #{i} ({:?}) smaller than minimum touch target {min_px}px: {:?}",
                hb.node,
                hb.touch_rect
            );
        }
    }

    /// Encode the current upright canonical framebuffer as a zero-dependency
    /// standards-compliant 8-bit grayscale PNG byte stream.
    pub fn encode_png(&self) -> io::Result<Vec<u8>> {
        let (pixels, w, h) = self.snapshot_upright_luma();
        encode_gray8_png(&pixels, w, h)
    }

    /// Export the current upright canonical framebuffer to a PNG file.
    pub fn write_png(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let bytes = self.encode_png()?;
        if let Some(parent) = path.as_ref().parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, bytes)
    }

    /// Render the current upright Gray8 framebuffer as an RGB8 image overlaid
    /// with translucent color-coded dirty regions from `plan` (or the latest
    /// recorded frame when `plan` is `None`), coloring each [`DamageRegion`]
    /// according to its own `(waveform, flashing)`:
    /// - Green tint + border: `DU` / `A2`
    /// - Blue tint + border: `GL16` / `REAGL` / `Auto`
    /// - Orange tint + border: `GC16` non-flashing
    /// - Red tint + thicker border: `GC16` flashing
    pub fn render_waveform_heatmap_rgb(&self, plan: Option<&DamagePlan>) -> (Vec<u8>, u32, u32) {
        let (gray, cw, ch) = self.snapshot_upright_luma();
        let mut rgb = Vec::with_capacity(gray.len() * 3);
        for &g in &gray {
            rgb.push(g);
            rgb.push(g);
            rgb.push(g);
        }

        let active_plan = plan.copied().or_else(|| self.last_frame().map(|f| f.plan));
        if let Some(p) = active_plan {
            for region in p.active_regions() {
                let (tint, border, border_px) =
                    waveform_heatmap_colors(region.waveform, region.flashing);
                let rect = region.rect;
                let x0 = rect.x.max(0) as u32;
                let y0 = rect.y.max(0) as u32;
                let x1 = x0.saturating_add(rect.width).min(cw);
                let y1 = y0.saturating_add(rect.height).min(ch);
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                for y in y0..y1 {
                    let on_y_edge =
                        y.saturating_sub(y0) < border_px || y1.saturating_sub(y) <= border_px;
                    let row_base = (y as usize) * (cw as usize) * 3;
                    for x in x0..x1 {
                        let on_x_edge =
                            x.saturating_sub(x0) < border_px || x1.saturating_sub(x) <= border_px;
                        let off = row_base + (x as usize) * 3;
                        if on_x_edge || on_y_edge {
                            rgb[off] = border[0];
                            rgb[off + 1] = border[1];
                            rgb[off + 2] = border[2];
                        } else {
                            // 25% translucent color tint over underlying monochrome luma.
                            rgb[off] = ((u16::from(rgb[off]) * 3 + u16::from(tint[0])) / 4) as u8;
                            rgb[off + 1] =
                                ((u16::from(rgb[off + 1]) * 3 + u16::from(tint[1])) / 4) as u8;
                            rgb[off + 2] =
                                ((u16::from(rgb[off + 2]) * 3 + u16::from(tint[2])) / 4) as u8;
                        }
                    }
                }
            }
        }
        (rgb, cw, ch)
    }

    /// Encode the waveform diagnostic heatmap of the latest frame as a
    /// zero-dependency 24-bit RGB8 PNG byte stream.
    pub fn encode_waveform_heatmap_png(&self) -> io::Result<Vec<u8>> {
        let (rgb, w, h) = self.render_waveform_heatmap_rgb(None);
        encode_rgb8_png(&rgb, w, h)
    }

    /// Export the current framebuffer with translucent color-coded dirty rects
    /// from the latest [`DamagePlan`] to an RGB8 PNG file.
    pub fn export_waveform_heatmap_png(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let bytes = self.encode_waveform_heatmap_png()?;
        if let Some(parent) = path.as_ref().parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, bytes)
    }

    fn verify_dirty_binary(&self, plan: &DamagePlan) -> bool {
        let geom = self.geometry();
        let (cw, ch) = geom.canvas_size();
        for (idx, region) in plan.active_regions().iter().enumerate() {
            if !matches!(region.waveform, RefreshWaveform::Du | RefreshWaveform::A2)
                || plan.region_force_monochrome(idx)
            {
                continue;
            }
            let rect = region.rect;
            let x0 = rect.x.max(0) as u32;
            let y0 = rect.y.max(0) as u32;
            let x1 = x0.saturating_add(rect.width).min(cw);
            let y1 = y0.saturating_add(rect.height).min(ch);
            if self.rotation == Rotation::Deg0 {
                for y in y0..y1 {
                    let row_start = (y as usize) * self.stride + (x0 as usize);
                    let row_end = (y as usize) * self.stride + (x1 as usize);
                    // Note: bitwise complement of {0x00, 0xFF} is {0xFF, 0x00}, so
                    // `all_binary_bytes` is invariant under Y8INV polarity!
                    if !all_binary_bytes(&self.buf[row_start..row_end]) {
                        return false;
                    }
                }
            } else {
                for y in y0..y1 {
                    for x in x0..x1 {
                        if let Some(luma) = self.pixel_luma(x as i32, y as i32)
                            && luma != 0x00
                            && luma != 0xFF
                        {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }
}

impl DisplayBackend for HeadlessBackend {
    fn geometry(&self) -> SurfaceGeometry {
        SurfaceGeometry {
            fb_width: self.fb_width,
            fb_height: self.fb_height,
            stride: self.stride,
            rotation: self.rotation,
            inverted_gray8: self.inverted_gray8,
            scale_factor: self.scale_factor,
        }
    }

    fn surface_mut(&mut self) -> PhysicalSurface<'_> {
        PhysicalSurface::new(
            &mut self.buf,
            self.fb_width,
            self.fb_height,
            self.stride,
            self.rotation,
            self.inverted_gray8,
        )
    }

    fn present(&mut self, plan: &DamagePlan) -> io::Result<()> {
        let (cw, ch) = self.geometry().canvas_size();
        let dirty_ratio = plan.dirty_ratio(cw, ch);
        let dirty_pixels_strictly_binary = self.verify_dirty_binary(plan);
        let frame_index = self.history.len() as u64;
        self.history.push(RecordedFrame {
            frame_index,
            plan: *plan,
            dirty_ratio,
            dirty_pixels_strictly_binary,
        });
        Ok(())
    }

    fn present_direct_region(&mut self, region: &DamageRegion) -> io::Result<()> {
        if region.rect.width == 0 || region.rect.height == 0 {
            return Ok(());
        }
        let plan = DamagePlan::from_regions(&[*region]);
        self.present(&plan)
    }

    fn set_rotation(&mut self, rotation: Rotation) {
        self.rotation = rotation;
    }

    fn set_inverted_gray8(&mut self, inverted: bool) {
        if self.inverted_gray8 != inverted {
            for b in &mut self.buf {
                *b = !*b;
            }
            self.inverted_gray8 = inverted;
        }
    }
}

/// Map an EPDC [`RefreshWaveform`] + `flashing` flag to `(interior_tint, border_rgb, border_px)`:
/// - `GC16` flashing: Red
/// - `GC16` non-flashing: Orange
/// - `GL16` / `Reagl` / `Auto`: Blue
/// - `DU` / `A2`: Green
pub fn waveform_heatmap_colors(waveform: RefreshWaveform, flashing: bool) -> ([u8; 3], [u8; 3], u32) {
    match waveform {
        RefreshWaveform::Du | RefreshWaveform::A2 => ([0, 220, 80], [0, 185, 55], 4),
        RefreshWaveform::Gc16 => {
            if flashing {
                ([255, 60, 40], [255, 16, 16], 6)
            } else {
                ([255, 165, 30], [235, 120, 16], 4)
            }
        }
        RefreshWaveform::Gl16 | RefreshWaveform::Reagl | RefreshWaveform::Auto => {
            ([40, 125, 255], [20, 95, 235], 4)
        }
    }
}

/// Zero-dependency 8-bit grayscale PNG encoder using stored DEFLATE blocks.
pub fn encode_gray8_png(pixels: &[u8], width: u32, height: u32) -> io::Result<Vec<u8>> {
    encode_png_common(pixels, width, height, 1, 0)
}

/// Zero-dependency 24-bit RGB8 PNG encoder using stored DEFLATE blocks.
pub fn encode_rgb8_png(pixels: &[u8], width: u32, height: u32) -> io::Result<Vec<u8>> {
    encode_png_common(pixels, width, height, 3, 2)
}

fn encode_png_common(
    pixels: &[u8],
    width: u32,
    height: u32,
    bytes_per_pixel: usize,
    color_type: u8,
) -> io::Result<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    let row_bytes = w
        .checked_mul(bytes_per_pixel)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "PNG row width overflow"))?;
    let expected = row_bytes
        .checked_mul(h)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "PNG dimensions overflow"))?;
    if width == 0 || height == 0 || pixels.len() != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "PNG dimensions do not match pixel buffer length",
        ));
    }

    let raw_len = h
        .checked_mul(row_bytes + 1)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "PNG scanline overflow"))?;
    let mut raw = Vec::with_capacity(raw_len);
    for row in pixels.chunks_exact(row_bytes) {
        raw.push(0u8);
        raw.extend_from_slice(row);
    }

    let zlib = wrap_zlib_stored(&raw);
    let mut out = Vec::with_capacity(PNG_SIGNATURE.len() + 25 + 12 + zlib.len() + 12);
    out.extend_from_slice(&PNG_SIGNATURE);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = color_type;
    ihdr[10] = 0;
    ihdr[11] = 0;
    ihdr[12] = 0;
    write_chunk(&mut out, *b"IHDR", &ihdr);
    write_chunk(&mut out, *b"IDAT", &zlib);
    write_chunk(&mut out, *b"IEND", &[]);
    Ok(out)
}

fn wrap_zlib_stored(raw: &[u8]) -> Vec<u8> {
    let block_count = raw.len().div_ceil(MAX_STORED_BLOCK).max(1);
    let mut out = Vec::with_capacity(2 + raw.len() + block_count * 5 + 4);
    out.push(0x78);
    out.push(0x01);

    if raw.is_empty() {
        out.push(0x01);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(!0u16).to_le_bytes());
    } else {
        let mut offset = 0usize;
        while offset < raw.len() {
            let len = (raw.len() - offset).min(MAX_STORED_BLOCK);
            let is_final = offset + len == raw.len();
            out.push(if is_final { 0x01 } else { 0x00 });
            let len16 = len as u16;
            out.extend_from_slice(&len16.to_le_bytes());
            out.extend_from_slice(&(!len16).to_le_bytes());
            out.extend_from_slice(&raw[offset..offset + len]);
            offset += len;
        }
    }

    let adler = adler32(raw);
    out.extend_from_slice(&adler.to_be_bytes());
    out
}

fn write_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    let crc = crc32(&chunk_type, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + u32::from(byte)) % MOD_ADLER;
        b = (b + a) % MOD_ADLER;
    }
    (b << 16) | a
}

fn crc32(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in chunk_type.iter().chain(data.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arena::Ui;
    use crate::icons::IconId;
    use crate::runtime::{AppContext, EinkApp, EinkRuntime};
    use crate::types::{
        Align, BoxStyle, Gray, GrayImageRef, ImageFit, Justify, LayoutStyle, PressStyle,
        RefreshIntent, Size, SurfaceClass,
    };
    use crate::widgets::{reader_header, reader_toolbar};

    struct ReaderChromeApp {
        page: GrayImageRef,
        show_chrome: bool,
        bookmarked: bool,
    }

    #[derive(Clone, Copy, Debug)]
    enum ReaderAction {
        ToggleChrome,
        Back,
        Bookmark,
        Toc,
        Settings,
    }

    impl EinkApp for ReaderChromeApp {
        type Action = ReaderAction;

        fn update(&mut self, action: Self::Action, ctx: &mut AppContext<Self::Action>) {
            match action {
                ReaderAction::ToggleChrome => {
                    self.show_chrome = !self.show_chrome;
                    ctx.request_refresh(RefreshIntent::UiNormal);
                }
                ReaderAction::Bookmark => {
                    self.bookmarked = !self.bookmarked;
                    ctx.request_refresh(RefreshIntent::UiNormal);
                }
                ReaderAction::Back | ReaderAction::Toc | ReaderAction::Settings => {}
            }
        }

        fn view(&self, ui: &mut Ui<'_, Self::Action>) {
            ui.zstack(LayoutStyle::fill(), |ui| {
                ui.image(self.page.clone(), ImageFit::Stretch, LayoutStyle::fill());
                if self.show_chrome {
                    ui.vstack(
                        LayoutStyle::fill().with_justify(Justify::SpaceBetween),
                        |ui| {
                            reader_header(
                                ui,
                                "Chapter 1",
                                Some("Page 12 of 40"),
                                ReaderAction::Back,
                                Some((self.bookmarked, ReaderAction::Bookmark)),
                                None,
                            );
                            ui.spacer(Size::Fixed(1), Size::Flex(1));
                            reader_toolbar(
                                ui,
                                &[
                                    (IconId::Toc, "TOC", false, ReaderAction::Toc),
                                    (IconId::Settings, "Aa", false, ReaderAction::Settings),
                                ],
                                0.3,
                                "30%",
                            );
                        },
                    );
                }
            });
        }
    }

    fn make_reader_page(w: u32, h: u32, seed: u8) -> GrayImageRef {
        let mut pixels = vec![0u8; (w as usize) * (h as usize)];
        for y in 0..h {
            let row_off = (y as usize) * (w as usize);
            for x in 0..w {
                // Deterministic textured grayscale illustration.
                let v = (((x / 8) ^ (y / 8)).wrapping_add(u32::from(seed)) & 0xFF) as u8;
                pixels[row_off + (x as usize)] = 40 + (v % 180);
            }
        }
        GrayImageRef::from_vec(pixels, w, h, u64::from(seed), SurfaceClass::PhotoRaw)
    }

    #[test]
    fn toggling_reader_chrome_marks_only_top_and_bottom_tiles_dirty_and_restores_pixels() {
        let backend = HeadlessBackend::new_ksc();
        let theme = ThemeMetrics::for_profile(DeviceProfile::Scribe, false);
        let page = make_reader_page(1860, 2480, 7);
        let app = ReaderChromeApp {
            page,
            show_chrome: false,
            bookmarked: false,
        };
        let mut runtime = EinkRuntime::new(app, backend, theme);

        // Frame 0: initial full reader page.
        let p0 = runtime.render_frame(RefreshIntent::Auto).unwrap();
        assert_eq!(p0.waveform, RefreshWaveform::Gc16);
        assert!(p0.flashing);
        let baseline_pixels = runtime.backend().pixels().to_vec();

        // Frame 1: toggle chrome ON (ReaderHeader + ReaderToolbar).
        // Per-region scheduling separates pure-UI chrome tiles (GL16) from
        // photo-straddling boundary tiles (GC16) across strictly disjoint bands.
        let p1 = runtime.dispatch(ReaderAction::ToggleChrome).unwrap();
        assert!(
            p1.region_count >= 2 && p1.region_count <= crate::diff::MAX_DAMAGE_RECTS,
            "expected 2..=4 disjoint damage regions across top & bottom chrome, got {}",
            p1.region_count
        );
        for r in p1.active_regions() {
            let in_top = r.rect.y + (r.rect.height as i32) <= 256;
            let in_bottom = r.rect.y >= 2240;
            assert!(
                in_top || in_bottom,
                "chrome damage region leaked into center page: {r:?}"
            );
        }
        assert!(
            p1.active_regions()
                .iter()
                .any(|r| r.waveform == RefreshWaveform::Gl16),
            "expected pure-UI chrome region scheduled on GL16"
        );
        assert!(
            p1.active_regions()
                .iter()
                .any(|r| r.waveform == RefreshWaveform::Gc16),
            "expected photo-boundary region scheduled on GC16"
        );
        runtime.backend().assert_dirty_ratio_below(1, 0.20);
        runtime.backend().assert_min_touch_targets(runtime.arena());

        // Center region pixels MUST remain bit-for-bit identical to baseline!
        let center_y = 1240;
        for x in (100..1760).step_by(37) {
            let idx = center_y * 1860 + x;
            assert_eq!(runtime.backend().pixels()[idx], baseline_pixels[idx]);
        }

        // Frame 2: toggle chrome OFF -> restores top & bottom reader page pixels cleanly.
        let p2 = runtime.dispatch(ReaderAction::ToggleChrome).unwrap();
        assert_eq!(p2.rect_count, 2);
        assert_eq!(p2.waveform, RefreshWaveform::Gc16);
        runtime.backend().assert_dirty_ratio_below(2, 0.20);
        assert_eq!(runtime.backend().pixels(), baseline_pixels.as_slice());
        runtime.backend().assert_du_updates_strictly_binary();
    }

    #[test]
    fn fast_press_invert_binary_routes_to_du_and_passes_strict_binary_audit() {
        struct BinaryButtonApp;
        impl EinkApp for BinaryButtonApp {
            type Action = ();
            fn update(&mut self, _: (), _: &mut AppContext<()>) {}
            fn view(&self, ui: &mut Ui<'_, ()>) {
                ui.panel(
                    LayoutStyle::fill()
                        .with_align(Align::Center)
                        .with_justify(Justify::Center),
                    BoxStyle::solid(Gray::WHITE),
                    |ui| {
                        let btn = ui.panel(
                            LayoutStyle::fixed(200, 100),
                            BoxStyle::bordered(Some(Gray::WHITE), Gray::BLACK, 2),
                            |_| {},
                        );
                        ui.on_touch(btn, (), PressStyle::InvertBinary);
                    },
                );
            }
        }

        let backend = HeadlessBackend::new_kpw6();
        let theme = ThemeMetrics::for_profile(DeviceProfile::Paperwhite6, false);
        let mut rt = EinkRuntime::new(BinaryButtonApp, backend, theme);
        let _ = rt.render_frame(RefreshIntent::Auto).unwrap();

        // Touch down at center of screen triggers Binary + FastPress -> DU!
        let press_plan = rt
            .handle_touch(crate::input::TouchEvent::Down {
                x: 316,
                y: 420,
                time_ms: 10,
            })
            .unwrap()
            .expect("fast press frame");
        assert_eq!(press_plan.waveform, RefreshWaveform::Du);
        assert!(!press_plan.flashing);
        rt.backend().assert_du_updates_strictly_binary();
        rt.backend().assert_min_touch_targets(rt.arena());

        // PNG encoding produces valid PNG header.
        let png = rt.backend().encode_png().unwrap();
        assert_eq!(&png[0..8], &PNG_SIGNATURE);

        // Waveform heatmap PNG renders Green DU tint & border in RGB8 format (color_type = 2).
        let (rgb, w, h) = rt.backend().render_waveform_heatmap_rgb(None);
        assert_eq!(rgb.len(), (w as usize) * (h as usize) * 3);
        let dirty = press_plan.active_rects()[0];
        // Border pixel at top-left of dirty rect is pure green border.
        let border_off = ((dirty.y as usize) * (w as usize) + (dirty.x as usize)) * 3;
        assert!(rgb[border_off + 1] > rgb[border_off] && rgb[border_off + 1] > rgb[border_off + 2]);
        // Pixel outside dirty rect remains pure monochrome grayscale (R == G == B).
        let outside_off = 0usize;
        assert_eq!(rgb[outside_off], rgb[outside_off + 1]);
        assert_eq!(rgb[outside_off + 1], rgb[outside_off + 2]);

        let heatmap_png = rt.backend().encode_waveform_heatmap_png().unwrap();
        assert_eq!(&heatmap_png[0..8], &PNG_SIGNATURE);
        // IHDR starts at byte 8 (4 len + 4 "IHDR" + 4 w + 4 h + 1 depth + 1 color_type).
        assert_eq!(&heatmap_png[12..16], b"IHDR");
        assert_eq!(heatmap_png[24], 8); // 8-bit depth
        assert_eq!(heatmap_png[25], 2); // RGB truecolor
    }

    #[test]
    fn waveform_heatmap_distinguishes_du_gl16_gc16_and_flashing_gc16() {
        let (_, du_border, du_w) = waveform_heatmap_colors(RefreshWaveform::Du, false);
        let (_, gl_border, _) = waveform_heatmap_colors(RefreshWaveform::Gl16, false);
        let (_, gc_border, gc_w) = waveform_heatmap_colors(RefreshWaveform::Gc16, false);
        let (_, gc_flash_border, gc_flash_w) = waveform_heatmap_colors(RefreshWaveform::Gc16, true);

        // Green for DU, Blue for GL16, Orange for non-flashing GC16, Red + thicker border for flashing GC16.
        assert!(du_border[1] > du_border[0] && du_border[1] > du_border[2]);
        assert!(gl_border[2] > gl_border[0] && gl_border[2] > gl_border[1]);
        assert!(gc_border[0] > gc_border[1] && gc_border[1] > gc_border[2] && gc_border[1] >= 100);
        assert!(gc_flash_border[0] > gc_border[0] && gc_flash_border[1] < gc_border[1]);
        assert!(gc_flash_w > gc_w && gc_w == du_w);
    }

    #[test]
    fn waveform_heatmap_colors_each_region_independently_and_audits_mixed_du_regions() {
        use kindle_hw::refresh::PhysicalRect;

        let mut backend = HeadlessBackend::new_kpw6();
        let du_rect = PhysicalRect {
            x: 64,
            y: 64,
            width: 128,
            height: 128,
        };
        let gl_rect = PhysicalRect {
            x: 320,
            y: 64,
            width: 128,
            height: 128,
        };
        let gc_rect = PhysicalRect {
            x: 64,
            y: 320,
            width: 192,
            height: 192,
        };
        let flash_rect = PhysicalRect {
            x: 384,
            y: 320,
            width: 192,
            height: 192,
        };

        // Paint strictly binary black inside du_rect and mid-gray inside gc_rect.
        {
            let mut surf = backend.surface_mut();
            let du_i32 = crate::types::RectI32::from_physical_rect(du_rect);
            let gc_i32 = crate::types::RectI32::from_physical_rect(gc_rect);
            surf.fill_rect(du_i32, du_i32, Gray::BLACK, 0);
            surf.fill_rect(gc_i32, gc_i32, Gray(128), 0);
        }

        let plan = DamagePlan::from_regions(&[
            DamageRegion {
                rect: du_rect,
                class: SurfaceClass::Binary,
                waveform: RefreshWaveform::Du,
                flashing: false,
                animation: None,
            },
            DamageRegion {
                rect: gl_rect,
                class: SurfaceClass::UiGray,
                waveform: RefreshWaveform::Gl16,
                flashing: false,
                animation: None,
            },
            DamageRegion {
                rect: gc_rect,
                class: SurfaceClass::PhotoRaw,
                waveform: RefreshWaveform::Gc16,
                flashing: false,
                animation: None,
            },
            DamageRegion {
                rect: flash_rect,
                class: SurfaceClass::PhotoRaw,
                waveform: RefreshWaveform::Gc16,
                flashing: true,
                animation: None,
            },
        ]);

        backend.present(&plan).unwrap();
        // Mixed frame with mid-gray PhotoRaw GC16 region MUST pass binary audit
        // because the Binary + DU region itself is strictly binary!
        backend.assert_du_updates_strictly_binary();

        let (rgb, w, _h) = backend.render_waveform_heatmap_rgb(None);
        let pixel_at = |x: i32, y: i32| -> [u8; 3] {
            let off = ((y as usize) * (w as usize) + (x as usize)) * 3;
            [rgb[off], rgb[off + 1], rgb[off + 2]]
        };

        let du_px = pixel_at(du_rect.x, du_rect.y);
        let gl_px = pixel_at(gl_rect.x, gl_rect.y);
        let gc_px = pixel_at(gc_rect.x, gc_rect.y);
        let flash_px = pixel_at(flash_rect.x, flash_rect.y);
        let untouched = pixel_at(0, 0);

        // DU -> Green, GL16 -> Blue, GC16 non-flashing -> Orange, GC16 flashing -> Red.
        assert!(du_px[1] > du_px[0] && du_px[1] > du_px[2], "DU={du_px:?}");
        assert!(gl_px[2] > gl_px[0] && gl_px[2] > gl_px[1], "GL16={gl_px:?}");
        assert!(
            gc_px[0] > gc_px[1] && gc_px[1] > gc_px[2] && gc_px[1] >= 100,
            "GC16 orange={gc_px:?}"
        );
        assert!(
            flash_px[0] > gc_px[0] && flash_px[1] < gc_px[1],
            "GC16 flash red={flash_px:?}"
        );
        assert_eq!(untouched[0], untouched[1]);
        assert_eq!(untouched[1], untouched[2]);

        // Exercise direct-region presentation hook (e.g. Scribe EMR ink fast path).
        let ink_region = DamageRegion {
            rect: PhysicalRect {
                x: 64,
                y: 64,
                width: 64,
                height: 64,
            },
            class: SurfaceClass::Binary,
            waveform: RefreshWaveform::A2,
            flashing: false,
            animation: None,
        };
        backend.present_direct_region(&ink_region).unwrap();
        assert_eq!(backend.history().len(), 2);
        assert_eq!(backend.last_frame().unwrap().plan.active_regions(), &[ink_region]);
        backend.assert_du_updates_strictly_binary();
    }

    #[test]
    fn fast_first_screen_force_monochrome_text_passes_binary_audit() {
        struct TextFirstScreenApp;
        impl EinkApp for TextFirstScreenApp {
            type Action = ();
            fn update(&mut self, _: (), _: &mut AppContext<()>) {}
            fn view(&self, ui: &mut Ui<'_, ()>) {
                let t = *ui.theme();
                ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
                    ui.text(
                        "Fast First Screen",
                        crate::types::TextStyle::new(t.title_size, t.palette.ink),
                    );
                });
            }
        }

        let backend = HeadlessBackend::new_kpw6();
        let theme = ThemeMetrics::for_profile(DeviceProfile::Paperwhite6, false);
        let mut rt = EinkRuntime::new(TextFirstScreenApp, backend, theme);
        let plan = rt
            .render_frame(RefreshIntent::FastFirstScreen { fast_text: true })
            .unwrap();
        assert_eq!(plan.region_count, 1);
        assert_eq!(plan.active_regions()[0].waveform, RefreshWaveform::Du);
        assert_eq!(plan.active_regions()[0].class, SurfaceClass::UiGray);
        assert!(plan.region_force_monochrome(0));
        rt.backend().assert_du_updates_strictly_binary();
    }

    #[test]
    #[should_panic(expected = "E-ink protocol violation")]
    fn accidental_non_force_monochrome_uigrays_on_du_fails_audit() {
        use kindle_hw::refresh::PhysicalRect;

        let mut backend = HeadlessBackend::new_kpw6();
        let r = PhysicalRect {
            x: 0,
            y: 0,
            width: 128,
            height: 128,
        };
        {
            let mut surf = backend.surface_mut();
            let r_i32 = crate::types::RectI32::from_physical_rect(r);
            surf.fill_rect(r_i32, r_i32, Gray(128), 0);
        }
        let plan = DamagePlan::from_regions(&[DamageRegion {
            rect: r,
            class: SurfaceClass::UiGray,
            waveform: RefreshWaveform::Du,
            flashing: false,
            animation: None,
        }]);
        backend.present(&plan).unwrap();
        backend.assert_du_updates_strictly_binary();
    }
}
