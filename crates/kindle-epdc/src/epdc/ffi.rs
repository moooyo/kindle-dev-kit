//! Kernel ABI: Linux `<linux/fb.h>` and Kindle EPDC (`mxcfb`) structs and ioctl numbers.
//!
//! Typed with `libc::c_ulong` rather than `libc::Ioctl` so the crate compiles
//! and runs unit tests cleanly on non-Linux development hosts (e.g. macOS).

pub const FBIOGET_VSCREENINFO: libc::c_ulong = 0x4600;
pub const FBIOPUT_VSCREENINFO: libc::c_ulong = 0x4601;
pub const FBIOGET_FSCREENINFO: libc::c_ulong = 0x4602;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FbBitfield {
    pub offset: u32,
    pub length: u32,
    pub msb_right: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FbVarScreeninfo {
    pub xres: u32,
    pub yres: u32,
    pub xres_virtual: u32,
    pub yres_virtual: u32,
    pub xoffset: u32,
    pub yoffset: u32,
    pub bits_per_pixel: u32,
    pub grayscale: u32,
    pub red: FbBitfield,
    pub green: FbBitfield,
    pub blue: FbBitfield,
    pub transp: FbBitfield,
    pub nonstd: u32,
    pub activate: u32,
    pub height: u32,
    pub width: u32,
    pub accel_flags: u32,
    pub pixclock: u32,
    pub left_margin: u32,
    pub right_margin: u32,
    pub upper_margin: u32,
    pub lower_margin: u32,
    pub hsync_len: u32,
    pub vsync_len: u32,
    pub sync: u32,
    pub vmode: u32,
    pub rotate: u32,
    pub colorspace: u32,
    pub reserved: [u32; 4],
}

const _: () = assert!(std::mem::size_of::<FbVarScreeninfo>() == 160);
const _: () = assert!(std::mem::offset_of!(FbVarScreeninfo, grayscale) == 28);
const _: () = assert!(std::mem::offset_of!(FbVarScreeninfo, rotate) == 136);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FbFixScreeninfo {
    pub id: [u8; 16],
    pub smem_start: libc::c_ulong,
    pub smem_len: u32,
    pub type_: u32,
    pub type_aux: u32,
    pub visual: u32,
    pub xpanstep: u16,
    pub ypanstep: u16,
    pub ywrapstep: u16,
    pub line_length: u32,
    pub mmio_start: libc::c_ulong,
    pub mmio_len: u32,
    pub accel: u32,
    pub capabilities: u16,
    pub reserved: [u16; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UpdateRect {
    pub top: u32,
    pub left: u32,
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AlternateBuffer {
    pub physical_address: u32,
    pub width: u32,
    pub height: u32,
    pub update_region: UpdateRect,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UpdateRequest {
    pub update_region: UpdateRect,
    pub waveform_mode: u32,
    pub update_mode: u32,
    pub update_marker: u32,
    pub previous_bw_waveform_mode: u32,
    pub previous_gray_waveform_mode: u32,
    pub temperature: i32,
    pub flags: u32,
    pub alternate_buffer: AlternateBuffer,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UpdateRequestRex {
    pub update_region: UpdateRect,
    pub waveform_mode: u32,
    pub update_mode: u32,
    pub update_marker: u32,
    pub temperature: i32,
    pub flags: u32,
    pub dither_mode: i32,
    pub quant_bit: i32,
    pub alternate_buffer: AlternateBuffer,
    pub hist_bw_waveform_mode: u32,
    pub hist_gray_waveform_mode: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SwipeData {
    pub direction: u32,
    pub steps: u32,
}

/// MediaTek-based Kindles (KSC / KPW5 / KPW6 / Scribe 2/3): 96-byte struct.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UpdateRequestMtk {
    pub update_region: UpdateRect,
    pub waveform_mode: u32,
    pub update_mode: u32,
    pub update_marker: u32,
    pub temperature: i32,
    pub flags: u32,
    pub dither_mode: i32,
    pub quant_bit: i32,
    pub alternate_buffer: AlternateBuffer,
    pub swipe_data: SwipeData,
    pub hist_bw_waveform_mode: u32,
    pub hist_gray_waveform_mode: u32,
    pub ts_pxp: u32,
    pub ts_epdc: u32,
}

/// Zelda-based Kindles (KOA2, KOA3): 88-byte struct (MTK without `swipe_data`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UpdateRequestZelda {
    pub update_region: UpdateRect,
    pub waveform_mode: u32,
    pub update_mode: u32,
    pub update_marker: u32,
    pub temperature: i32,
    pub flags: u32,
    pub dither_mode: i32,
    pub quant_bit: i32,
    pub alternate_buffer: AlternateBuffer,
    pub hist_bw_waveform_mode: u32,
    pub hist_gray_waveform_mode: u32,
    pub ts_pxp: u32,
    pub ts_epdc: u32,
}

pub const MXCFB_SEND_UPDATE: libc::c_ulong = 0x4048_462e;
pub const MXCFB_SEND_UPDATE_REX: libc::c_ulong = 0x4050_462e;
pub const MXCFB_SEND_UPDATE_ZELDA: libc::c_ulong = 0x4058_462e;
pub const MXCFB_SEND_UPDATE_MTK: libc::c_ulong = 0x4060_462e;

const _: () = assert!(std::mem::size_of::<UpdateRequest>() == 72);
const _: () = assert!(std::mem::size_of::<UpdateRequestRex>() == 80);
const _: () = assert!(std::mem::size_of::<UpdateRequestZelda>() == 88);
const _: () = assert!(std::mem::size_of::<UpdateRequestMtk>() == 96);

pub const MXCFB_WAIT_FOR_UPDATE_COMPLETE: libc::c_ulong = 0xc008_462f;
/// Buffer-ownership fence (`_IOW('F', 0x37, u32)`): returns once the EPDC
/// controller has copied `/dev/fb0` into its internal working buffer (~5–15 ms),
/// allowing safe framebuffer reuse without waiting for full waveform completion.
pub const MXCFB_WAIT_FOR_UPDATE_SUBMISSION: libc::c_ulong = 0x4004_4637;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UpdateMarkerData {
    pub update_marker: u32,
    pub collision_test: u32,
}

pub const WAVEFORM_MODE_DU: u32 = 1;
pub const WAVEFORM_MODE_GC16: u32 = 2;
pub const WAVEFORM_MODE_GL16: u32 = 3;
pub const WAVEFORM_MODE_GLR16: u32 = 4;
pub const WAVEFORM_MODE_A2_LEGACY: u32 = 4;
pub const WAVEFORM_MODE_A2_MODERN: u32 = 6;
pub const WAVEFORM_MODE_GCK16: u32 = 8;
pub const WAVEFORM_MODE_GLKW16: u32 = 9;
pub const WAVEFORM_MODE_DUNM: u32 = 12;
pub const WAVEFORM_MODE_AUTO: u32 = 257;

pub const EPDC_FLAG_FORCE_MONOCHROME: u32 = 2;
/// MTK MDP hardware Y8-to-Y4 processing (`0x8000` is the distinct REGAL flag).
pub const MTK_EPDC_FLAG_USE_DITHERING_Y4: u32 = 0x4000;
pub const MTK_EPDC_FLAG_ENABLE_SWIPE: u32 = 0x10000;

pub const UPDATE_MODE_PARTIAL: u32 = 0;
pub const UPDATE_MODE_FULL: u32 = 1;
pub const TEMP_USE_AMBIENT: i32 = 0x1000;
