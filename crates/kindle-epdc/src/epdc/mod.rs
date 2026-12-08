//! Kindle EPDC framebuffer layout probing, marker fences, ABI selection,
//! and branchless NEON-vectorizable grayscale/Y8INV transforms.

pub mod ffi;
pub mod night_mode;

use std::cell::Cell;
use std::fs::OpenOptions;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Arc;

/// Geometry and pixel-mode contract shared between offscreen pre-renderers
/// (e.g. WeRead Route B) and the direct EPDC grayscale fast path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameRenderSpec {
    pub width: u32,
    pub height: u32,
    pub rotation: u32,
    pub invert: bool,
    pub black_and_white: bool,
}

/// Immutable pre-rendered grayscale frame matching an exact [`FrameRenderSpec`].
///
/// Backed by `Arc<Vec<u8>>` so producers can hand off a rendered pixel buffer
/// without the full-frame copy that `Arc::from(Vec<u8>)` incurs.
#[derive(Clone, Debug)]
pub struct PreRenderedGrayFrame {
    pub pixels: Arc<Vec<u8>>,
    pub spec: FrameRenderSpec,
    pub paper_gray: u8,
}

/// Fast integer Rec.601 RGB8 scanline to grayscale conversion with optional
/// branchless B&W thresholding and inversion.
#[inline]
pub fn convert_rgb_scanline_to_gray(
    rgb: &[u8],
    dst: &mut [u8],
    mode: GrayMode,
) {
    match (mode.dark_mode, mode.black_and_white) {
        (false, false) => {
            for (out, chunk) in dst.iter_mut().zip(rgb.chunks_exact(3)) {
                *out = ((77 * u32::from(chunk[0])
                    + 150 * u32::from(chunk[1])
                    + 29 * u32::from(chunk[2]))
                    >> 8) as u8;
            }
        }
        (true, false) => {
            for (out, chunk) in dst.iter_mut().zip(rgb.chunks_exact(3)) {
                let luma = ((77 * u32::from(chunk[0])
                    + 150 * u32::from(chunk[1])
                    + 29 * u32::from(chunk[2]))
                    >> 8) as u8;
                *out = !luma;
            }
        }
        (false, true) => {
            for (out, chunk) in dst.iter_mut().zip(rgb.chunks_exact(3)) {
                let luma = ((77 * u32::from(chunk[0])
                    + 150 * u32::from(chunk[1])
                    + 29 * u32::from(chunk[2]))
                    >> 8) as u8;
                *out = ((luma as i8) >> 7) as u8;
            }
        }
        (true, true) => {
            for (out, chunk) in dst.iter_mut().zip(rgb.chunks_exact(3)) {
                let luma = ((77 * u32::from(chunk[0])
                    + 150 * u32::from(chunk[1])
                    + 29 * u32::from(chunk[2]))
                    >> 8) as u8;
                *out = !(((luma as i8) >> 7) as u8);
            }
        }
    }
}

use crate::refresh::RefreshWaveform;
use ffi::{
    FBIOGET_FSCREENINFO, FBIOGET_VSCREENINFO, FbFixScreeninfo, FbVarScreeninfo,
    WAVEFORM_MODE_A2_LEGACY, WAVEFORM_MODE_A2_MODERN, WAVEFORM_MODE_AUTO, WAVEFORM_MODE_DU,
    WAVEFORM_MODE_DUNM, WAVEFORM_MODE_GC16, WAVEFORM_MODE_GCK16, WAVEFORM_MODE_GL16,
    WAVEFORM_MODE_GLKW16, WAVEFORM_MODE_GLR16,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EpdcAbi {
    Legacy,
    Rex,
    Zelda,
    Mtk,
}

impl EpdcAbi {
    pub const fn resolve_waveform(self, waveform: RefreshWaveform, night_mode_hw: bool) -> u32 {
        match waveform {
            RefreshWaveform::Auto => WAVEFORM_MODE_AUTO,
            RefreshWaveform::Gc16 => {
                if night_mode_hw && matches!(self, Self::Mtk) {
                    WAVEFORM_MODE_GCK16
                } else {
                    WAVEFORM_MODE_GC16
                }
            }
            RefreshWaveform::Gl16 => {
                if night_mode_hw && matches!(self, Self::Mtk) {
                    WAVEFORM_MODE_GLKW16
                } else {
                    WAVEFORM_MODE_GL16
                }
            }
            RefreshWaveform::Reagl => {
                if matches!(self, Self::Mtk | Self::Zelda | Self::Rex) {
                    WAVEFORM_MODE_GLR16
                } else {
                    WAVEFORM_MODE_GC16
                }
            }
            RefreshWaveform::Du => {
                if night_mode_hw && matches!(self, Self::Mtk) {
                    WAVEFORM_MODE_DUNM
                } else {
                    WAVEFORM_MODE_DU
                }
            }
            RefreshWaveform::A2 => match self {
                Self::Legacy => WAVEFORM_MODE_A2_LEGACY,
                Self::Rex | Self::Zelda | Self::Mtk => WAVEFORM_MODE_A2_MODERN,
            },
        }
    }
}

/// Checked immutable framebuffer geometry & pixel format identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FramebufferLayout {
    pub words: [u64; 35],
}

impl FramebufferLayout {
    pub fn from_information(
        variable: &FbVarScreeninfo,
        fixed: &FbFixScreeninfo,
    ) -> io::Result<Self> {
        let bytes_per_pixel = match variable.bits_per_pixel {
            8 => 1usize,
            32 => 4usize,
            _ => return Err(invalid_layout("native framebuffer depth is unsupported")),
        };
        let row_bytes = (variable.xres as usize)
            .checked_mul(bytes_per_pixel)
            .ok_or_else(|| invalid_layout("native framebuffer row size overflows"))?;
        let visible_bytes = (fixed.line_length as usize)
            .checked_mul(variable.yres as usize)
            .ok_or_else(|| invalid_layout("native framebuffer mapping size overflows"))?;
        if variable.xres == 0
            || variable.yres == 0
            || (fixed.line_length as usize) < row_bytes
            || visible_bytes > isize::MAX as usize
            || variable.xres_virtual < variable.xres
            || variable.yres_virtual < variable.yres
            || variable.xoffset != 0
            || variable.yoffset != 0
            || u64::from(fixed.smem_len) < visible_bytes as u64
        {
            return Err(invalid_layout("native framebuffer mapping geometry is unsafe"));
        }
        Ok(Self {
            words: [
                variable.xres.into(),
                variable.yres.into(),
                variable.xres_virtual.into(),
                variable.yres_virtual.into(),
                variable.xoffset.into(),
                variable.yoffset.into(),
                variable.bits_per_pixel.into(),
                variable.grayscale.into(),
                variable.nonstd.into(),
                variable.red.offset.into(),
                variable.red.length.into(),
                variable.red.msb_right.into(),
                variable.green.offset.into(),
                variable.green.length.into(),
                variable.green.msb_right.into(),
                variable.blue.offset.into(),
                variable.blue.length.into(),
                variable.blue.msb_right.into(),
                variable.transp.offset.into(),
                variable.transp.length.into(),
                variable.transp.msb_right.into(),
                fixed.smem_start as u64,
                fixed.smem_len.into(),
                fixed.type_.into(),
                fixed.type_aux.into(),
                fixed.visual.into(),
                fixed.line_length.into(),
                fixed.xpanstep.into(),
                fixed.ypanstep.into(),
                fixed.ywrapstep.into(),
                fixed.mmio_start as u64,
                fixed.mmio_len.into(),
                fixed.accel.into(),
                fixed.capabilities.into(),
                variable.vmode.into(),
            ],
        })
    }
}

/// Read-only metadata snapshot from checked double-read GETVAR + GETFIX calls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeFramebufferObservation {
    pub xres: u32,
    pub yres: u32,
    pub line_length: u32,
    pub bits_per_pixel: u32,
    pub grayscale: u32,
    pub rotation: u32,
    pub layout: FramebufferLayout,
    pub inverted_gray8: bool,
}

impl NativeFramebufferObservation {
    pub const fn supports_hardware_y4(&self) -> bool {
        self.bits_per_pixel == 8 && matches!(self.grayscale, 1 | 2)
    }

    pub fn layout_token(&self) -> String {
        self.layout
            .words
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(":")
    }
}

fn invalid_layout(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub const fn gray8_is_inverted(variable: &FbVarScreeninfo) -> bool {
    variable.bits_per_pixel == 8 && variable.grayscale == 2
}

/// Read-only probe of `/dev/fb0` confirming layout stability across two reads.
pub fn probe_native_framebuffer() -> io::Result<NativeFramebufferObservation> {
    probe_native_framebuffer_checked(None)
}

/// Read-only probe of an already-open framebuffer file descriptor (e.g. passed
/// via `SCM_RIGHTS` over `KIPC` v2), confirming layout stability across two reads.
pub fn probe_native_framebuffer_fd(fd: libc::c_int) -> io::Result<NativeFramebufferObservation> {
    read_native_framebuffer(fd)
}

/// Read-only probe of `/dev/fb0` optionally verifying that the observed
/// `(xres, yres)` matches an expected device profile geometry (in either
/// portrait or rotated orientation).
pub fn probe_native_framebuffer_checked(
    expected_geometry: Option<(u32, u32)>,
) -> io::Result<NativeFramebufferObservation> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open("/dev/fb0")?;
    let obs = read_native_framebuffer(file.as_raw_fd())?;
    if let Some((ew, eh)) = expected_geometry {
        let matches_direct = obs.xres == ew && obs.yres == eh;
        let matches_rotated = obs.xres == eh && obs.yres == ew;
        if !matches_direct && !matches_rotated {
            return Err(invalid_layout(
                "native framebuffer dimensions do not match expected profile geometry",
            ));
        }
    }
    Ok(obs)
}

fn read_native_information(fd: libc::c_int) -> io::Result<(FbVarScreeninfo, FbFixScreeninfo)> {
    let mut variable = FbVarScreeninfo::default();
    // SAFETY: Read-only GET fills initialized ABI buffer.
    if unsafe { libc::ioctl(fd, FBIOGET_VSCREENINFO as _, &mut variable as *mut _) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut fixed = FbFixScreeninfo::default();
    // SAFETY: Read-only GET fills initialized ABI buffer.
    if unsafe { libc::ioctl(fd, FBIOGET_FSCREENINFO as _, &mut fixed as *mut _) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((variable, fixed))
}

fn read_native_framebuffer(fd: libc::c_int) -> io::Result<NativeFramebufferObservation> {
    let (variable, fixed) = read_native_information(fd)?;
    let layout = FramebufferLayout::from_information(&variable, &fixed)?;
    let (after, fixed_after) = read_native_information(fd)?;
    if variable.rotate != after.rotate
        || layout != FramebufferLayout::from_information(&after, &fixed_after)?
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "native framebuffer changed during read-only probe",
        ));
    }
    Ok(NativeFramebufferObservation {
        xres: variable.xres,
        yres: variable.yres,
        line_length: fixed.line_length,
        bits_per_pixel: variable.bits_per_pixel,
        grayscale: variable.grayscale,
        rotation: variable.rotate,
        layout,
        inverted_gray8: gray8_is_inverted(&variable),
    })
}

/// Monotonic non-wrapping update marker fence for `MXCFB_SEND_UPDATE` and
/// `MXCFB_WAIT_FOR_UPDATE_COMPLETE`.
#[derive(Default)]
pub struct UpdateMarkers {
    allocated: Cell<u32>,
    last_submitted: Cell<Option<u32>>,
    last_completed: Cell<Option<u32>>,
}

impl UpdateMarkers {
    pub fn last_submitted(&self) -> Option<u32> {
        self.last_submitted.get()
    }

    pub fn submit(&self, send: impl FnOnce(u32) -> io::Result<()>) -> io::Result<()> {
        self.submit_checked(send).map(|_| ())
    }

    pub fn submit_checked(
        &self,
        send: impl FnOnce(u32) -> io::Result<()>,
    ) -> io::Result<u32> {
        let marker = self
            .allocated
            .get()
            .checked_add(1)
            .ok_or_else(|| io::Error::from_raw_os_error(libc::EOVERFLOW))?;
        self.allocated.set(marker);
        send(marker)?;
        self.last_submitted.set(Some(marker));
        Ok(marker)
    }

    pub fn wait_for_last_submitted(
        &self,
        wait: impl FnMut(u32) -> io::Result<()>,
    ) -> io::Result<()> {
        let Some(marker) = self.last_submitted.get() else {
            return Ok(());
        };
        self.wait_for_submitted(marker, wait)
    }

    pub fn wait_for_submitted(
        &self,
        marker: u32,
        mut wait: impl FnMut(u32) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.last_submitted.get() != Some(marker) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the update receipt is not the current accepted submission",
            ));
        }
        if self.last_completed.get() == Some(marker) {
            return Ok(());
        }
        loop {
            match wait(marker) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
                Ok(()) => {
                    self.last_completed.set(Some(marker));
                    return Ok(());
                }
            }
        }
    }
}

/// Branchless, ARMv7 NEON auto-vectorizable grayscale output transform.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GrayMode {
    pub dark_mode: bool,
    pub black_and_white: bool,
}

impl GrayMode {
    #[inline]
    pub const fn paper(self) -> u8 {
        self.grayscale(255)
    }

    #[inline]
    pub const fn grayscale(self, value: u8) -> u8 {
        let mapped = if self.black_and_white {
            ((value as i8) >> 7) as u8
        } else {
            value
        };
        if self.dark_mode { !mapped } else { mapped }
    }

    #[inline]
    pub fn transform_gray_span(self, dst: &mut [u8], src: &[u8]) {
        match (self.dark_mode, self.black_and_white) {
            (false, false) => dst.copy_from_slice(src),
            (true, false) => {
                for (d, &v) in dst.iter_mut().zip(src) {
                    *d = !v;
                }
            }
            (false, true) => {
                for (d, &v) in dst.iter_mut().zip(src) {
                    *d = ((v as i8) >> 7) as u8;
                }
            }
            (true, true) => {
                for (d, &v) in dst.iter_mut().zip(src) {
                    *d = !(((v as i8) >> 7) as u8);
                }
            }
        }
    }

    #[inline]
    pub fn transform_gray_span_rev(self, dst: &mut [u8], src: &[u8]) {
        debug_assert_eq!(dst.len(), src.len());
        let mut dst_chunks = dst.chunks_exact_mut(16);
        let mut src_chunks = src.rchunks_exact(16);
        match (self.dark_mode, self.black_and_white) {
            (false, false) => {
                for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                    for i in 0..16 {
                        dc[i] = sc[15 - i];
                    }
                }
                for (d, &s) in dst_chunks
                    .into_remainder()
                    .iter_mut()
                    .zip(src_chunks.remainder().iter().rev())
                {
                    *d = s;
                }
            }
            (true, false) => {
                for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                    for i in 0..16 {
                        dc[i] = !sc[15 - i];
                    }
                }
                for (d, &s) in dst_chunks
                    .into_remainder()
                    .iter_mut()
                    .zip(src_chunks.remainder().iter().rev())
                {
                    *d = !s;
                }
            }
            (false, true) => {
                for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                    for i in 0..16 {
                        dc[i] = ((sc[15 - i] as i8) >> 7) as u8;
                    }
                }
                for (d, &s) in dst_chunks
                    .into_remainder()
                    .iter_mut()
                    .zip(src_chunks.remainder().iter().rev())
                {
                    *d = ((s as i8) >> 7) as u8;
                }
            }
            (true, true) => {
                for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                    for i in 0..16 {
                        dc[i] = !(((sc[15 - i] as i8) >> 7) as u8);
                    }
                }
                for (d, &s) in dst_chunks
                    .into_remainder()
                    .iter_mut()
                    .zip(src_chunks.remainder().iter().rev())
                {
                    *d = !(((s as i8) >> 7) as u8);
                }
            }
        }
    }
}

/// Encode canonical luma for native `Y8` or `Y8INV` framebuffer scanout.
#[inline]
pub const fn encode_native_gray(value: u8, inverted_gray8: bool) -> u8 {
    if inverted_gray8 { !value } else { value }
}

/// Hoisted span encoder (`memcpy` for `Y8`, NEON-friendly bitwise NOT for `Y8INV`).
#[inline]
pub fn encode_native_gray_span(dst: &mut [u8], src: &[u8], inverted_gray8: bool) {
    if inverted_gray8 {
        for (d, &v) in dst.iter_mut().zip(src) {
            *d = !v;
        }
    } else {
        dst.copy_from_slice(src);
    }
}

/// Return `true` iff every byte is strictly `0x00` or `0xFF` (binary-only DU
/// safety guard: grayscale frames must never be routed to DU).
///
/// Uses a 16-byte SIMD-friendly identity: `(b.wrapping_add(1)) & 0xFE == 0`
/// iff `b == 0x00` or `b == 0xFF`, reduced via `u128` per 256-byte block with
/// zero inner branches so x86_64 SSE2/AVX2 and ARMv7 NEON run at DRAM bandwidth.
#[inline]
pub fn all_binary_bytes(bytes: &[u8]) -> bool {
    let mut blocks = bytes.chunks_exact(256);
    for block in &mut blocks {
        let mut acc = [0u8; 16];
        for chunk in block.chunks_exact(16) {
            let mut lanes = [0u8; 16];
            lanes.copy_from_slice(chunk);
            for i in 0..16 {
                acc[i] |= lanes[i].wrapping_add(1) & 0xFE;
            }
        }
        if u128::from_ne_bytes(acc) != 0 {
            return false;
        }
    }
    let mut rem_chunks = blocks.remainder().chunks_exact(16);
    let mut acc = [0u8; 16];
    for chunk in &mut rem_chunks {
        let mut lanes = [0u8; 16];
        lanes.copy_from_slice(chunk);
        for i in 0..16 {
            acc[i] |= lanes[i].wrapping_add(1) & 0xFE;
        }
    }
    if u128::from_ne_bytes(acc) != 0 {
        return false;
    }
    rem_chunks
        .remainder()
        .iter()
        .all(|&b| (b.wrapping_add(1) & 0xFE) == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branchless_gray_mode_matches_reference_for_all_256_values() {
        let input: Vec<u8> = (0u8..=255).collect();
        for dark_mode in [false, true] {
            for black_and_white in [false, true] {
                let mode = GrayMode { dark_mode, black_and_white };
                let mut out = vec![0u8; 256];
                mode.transform_gray_span(&mut out, &input);
                for (idx, &got) in out.iter().enumerate() {
                    let v = idx as u8;
                    let mapped = if black_and_white {
                        if v >= 128 { 255 } else { 0 }
                    } else {
                        v
                    };
                    let expected = if dark_mode { 255 - mapped } else { mapped };
                    assert_eq!(got, expected);
                    assert_eq!(mode.grayscale(v), expected);
                }
                let mut rev = vec![0u8; 256];
                mode.transform_gray_span_rev(&mut rev, &input);
                out.reverse();
                assert_eq!(rev, out);
            }
        }
    }

    #[test]
    fn y8inv_span_encoding_matches_bitwise_complement() {
        let src: Vec<u8> = (0u8..=255).collect();
        let mut y8 = vec![0u8; 256];
        let mut y8inv = vec![0u8; 256];
        encode_native_gray_span(&mut y8, &src, false);
        encode_native_gray_span(&mut y8inv, &src, true);
        assert_eq!(y8, src);
        for i in 0..256 {
            assert_eq!(y8inv[i], 255 - (i as u8));
            assert_eq!(encode_native_gray(i as u8, true), y8inv[i]);
        }
    }

    #[test]
    fn update_markers_never_reuse_failed_ids_and_retry_eintr() {
        let markers = UpdateMarkers::default();
        let m1 = markers.submit_checked(|m| { assert_eq!(m, 1); Ok(()) }).unwrap();
        assert_eq!(m1, 1);
        assert!(markers.submit_checked(|m| { assert_eq!(m, 2); Err(io::Error::other("fail")) }).is_err());
        let mut attempts = 0;
        markers.wait_for_last_submitted(|m| {
            assert_eq!(m, 1);
            attempts += 1;
            if attempts == 1 {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else {
                Ok(())
            }
        }).unwrap();
        assert_eq!(attempts, 2);
        let m3 = markers.submit_checked(|m| { assert_eq!(m, 3); Ok(()) }).unwrap();
        assert_eq!(m3, 3);
    }

    #[test]
    fn epdc_abi_resolves_mtk_night_mode_and_a2_waveforms() {
        assert_eq!(EpdcAbi::Legacy.resolve_waveform(RefreshWaveform::A2, false), WAVEFORM_MODE_A2_LEGACY);
        assert_eq!(EpdcAbi::Mtk.resolve_waveform(RefreshWaveform::A2, false), WAVEFORM_MODE_A2_MODERN);
        assert_eq!(EpdcAbi::Mtk.resolve_waveform(RefreshWaveform::Gc16, true), WAVEFORM_MODE_GCK16);
        assert_eq!(EpdcAbi::Mtk.resolve_waveform(RefreshWaveform::Du, true), WAVEFORM_MODE_DUNM);
        assert_eq!(EpdcAbi::Mtk.resolve_waveform(RefreshWaveform::Gl16, true), WAVEFORM_MODE_GLKW16);
    }

    #[test]
    fn all_binary_bytes_accepts_only_0x00_and_0xff_at_every_alignment() {
        assert!(all_binary_bytes(&[]));
        assert!(all_binary_bytes(&[0x00, 0xFF, 0x00, 0xFF, 0xFF, 0x00, 0x00, 0xFF, 0xFF]));
        for pos in 0..17 {
            for bad in 1u8..=254 {
                let mut buf = vec![0xFFu8; 17];
                buf[pos] = bad;
                assert!(!all_binary_bytes(&buf), "failed to reject {bad:#x} at {pos}");
            }
        }
    }
}
