// AUTO-GENERATED FROM protocol/kipc_v2.json BY tools/gen_kipc.py — DO NOT EDIT.

//! Schema-generated `KIPC` v2 wire constants, message discriminators,
//! flag bitmasks, `SCM_RIGHTS` FD slot definitions, and compile-time assertions.

/// Environment variable carrying the inherited child IPC socket descriptor.
pub const ENV_SUP_IPC_FD: &str = "KINDLE_SUP_IPC_FD";

/// Fixed 4-byte wire magic (`"KIPC"`).
pub const IPC_MAGIC: [u8; 4] = *b"KIPC";
/// Wire protocol version (`2`).
pub const IPC_PROTOCOL_VERSION: u8 = 2;
/// Fixed little-endian header size in bytes.
pub const IPC_HEADER_BYTES: usize = 28;
/// Maximum payload length per frame in bytes.
pub const IPC_MAX_PAYLOAD_BYTES: usize = 256;
/// Maximum file descriptors attached per `SCM_RIGHTS` frame.
pub const IPC_MAX_FDS: usize = 3;
/// Maximum total wire frame size in bytes.
pub const IPC_MAX_FRAME_BYTES: usize = IPC_HEADER_BYTES + IPC_MAX_PAYLOAD_BYTES;

// Fixed little-endian header byte offsets.
pub const OFF_MAGIC: usize = 0;
pub const OFF_VERSION: usize = 4;
pub const OFF_MSG_TYPE: usize = 5;
pub const OFF_FLAGS: usize = 6;
pub const OFF_GENERATION: usize = 8;
pub const OFF_CYCLE: usize = 16;
pub const OFF_PAYLOAD_LEN: usize = 24;
pub const OFF_RESERVED: usize = 26;

// Non-overlapping `flags: u16` bit layout.
pub const FLAG_EPDC_SHIFT: u16 = 0;
pub const FLAG_EPDC_MASK: u16 = 0x0003;
pub const EPDC_NONE: u16 = 0;
pub const EPDC_Y8: u16 = 1;
pub const EPDC_Y8INV: u16 = 2;
pub const EPDC_FRAMEBUFFER: u16 = 3;

pub const FLAG_PORTRAIT_SHIFT: u16 = 2;
pub const FLAG_PORTRAIT_MASK: u16 = 0x001C;
pub const PORTRAIT_NONE: u16 = 0;
pub const PORTRAIT_FIXED: u16 = 1;
pub const PORTRAIT_CALIBRATED: u16 = 2;
pub const PORTRAIT_UP: u16 = 3;
pub const PORTRAIT_DOWN: u16 = 4;

pub const FLAG_FB_ROTATE_SHIFT: u16 = 5;
pub const FLAG_FB_ROTATE_MASK: u16 = 0x0060;

pub const FLAG_LAUNCH_MODE_SHIFT: u16 = 7;
pub const FLAG_LAUNCH_MODE_MASK: u16 = 0x0180;
pub const LAUNCH_MODE_NORMAL: u16 = 0;
pub const LAUNCH_MODE_RESUME: u16 = 1;
pub const LAUNCH_MODE_NATIVE_RETURN: u16 = 2;

pub const FLAG_HAS_SNAPSHOT: u16 = 0x0200;
pub const FLAG_OK: u16 = 0x0400;
pub const FLAG_COVER_PRESENTED: u16 = 0x0800;
pub const FLAG_ALLOW_COVER: u16 = 0x1000;
pub const FLAG_FRAMEBUFFER8_CAP: u16 = 0x2000;
pub const FLAG_WAIT_DISPLAY: u16 = 0x4000;
pub const FLAG_HAS_FDS: u16 = 0x8000;

// `SCM_RIGHTS` FD slot bitmask carried in `payload[0]` when `FLAG_HAS_FDS` is set.
// Ancillary descriptors are ordered by ascending bit index (FB0, TOUCH, STYLUS).
pub const FD_SLOT_FB0: usize = 0;
pub const FD_MASK_FB0: u8 = 0x01;
pub const FD_SLOT_TOUCH: usize = 1;
pub const FD_MASK_TOUCH: u8 = 0x02;
pub const FD_SLOT_STYLUS: usize = 2;
pub const FD_MASK_STYLUS: u8 = 0x04;
pub const FD_MASK_ALL: u8 = 0x07;

/// Supervisor IPC message discriminator (`msg_type` byte in wire header).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IpcMsgType {
    HelloSnapshot = 1,
    DisplayReady = 2,
    LifecycleReady = 3,
    SleepReq = 4,
    SleepAck = 5,
    WakeReq = 6,
    WakeAck = 7,
    OrdinaryExit = 8,
}

impl IpcMsgType {
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::HelloSnapshot),
            2 => Some(Self::DisplayReady),
            3 => Some(Self::LifecycleReady),
            4 => Some(Self::SleepReq),
            5 => Some(Self::SleepAck),
            6 => Some(Self::WakeReq),
            7 => Some(Self::WakeAck),
            8 => Some(Self::OrdinaryExit),
            _ => None,
        }
    }
}

// Compile-time wire layout and bitmask invariants.
const _: () = {
    assert!(IPC_PROTOCOL_VERSION == 2);
    assert!(IPC_HEADER_BYTES == 28);
    assert!(IPC_MAX_PAYLOAD_BYTES == 256);
    assert!(IPC_MAX_FDS == 3);
    assert!(OFF_RESERVED + 2 == IPC_HEADER_BYTES);
    assert!(((FLAG_EPDC_MASK as u32) + (FLAG_PORTRAIT_MASK as u32) + (FLAG_FB_ROTATE_MASK as u32) + (FLAG_LAUNCH_MODE_MASK as u32) + (FLAG_HAS_SNAPSHOT as u32) + (FLAG_OK as u32) + (FLAG_COVER_PRESENTED as u32) + (FLAG_ALLOW_COVER as u32) + (FLAG_FRAMEBUFFER8_CAP as u32) + (FLAG_WAIT_DISPLAY as u32) + (FLAG_HAS_FDS as u32)) == ((FLAG_EPDC_MASK as u32) | (FLAG_PORTRAIT_MASK as u32) | (FLAG_FB_ROTATE_MASK as u32) | (FLAG_LAUNCH_MODE_MASK as u32) | (FLAG_HAS_SNAPSHOT as u32) | (FLAG_OK as u32) | (FLAG_COVER_PRESENTED as u32) | (FLAG_ALLOW_COVER as u32) | (FLAG_FRAMEBUFFER8_CAP as u32) | (FLAG_WAIT_DISPLAY as u32) | (FLAG_HAS_FDS as u32)));
    assert!(((FLAG_EPDC_MASK as u32) | (FLAG_PORTRAIT_MASK as u32) | (FLAG_FB_ROTATE_MASK as u32) | (FLAG_LAUNCH_MODE_MASK as u32) | (FLAG_HAS_SNAPSHOT as u32) | (FLAG_OK as u32) | (FLAG_COVER_PRESENTED as u32) | (FLAG_ALLOW_COVER as u32) | (FLAG_FRAMEBUFFER8_CAP as u32) | (FLAG_WAIT_DISPLAY as u32) | (FLAG_HAS_FDS as u32)) == 0xFFFF);
    assert!(((FD_MASK_FB0 as u32) + (FD_MASK_TOUCH as u32) + (FD_MASK_STYLUS as u32)) == ((FD_MASK_FB0 as u32) | (FD_MASK_TOUCH as u32) | (FD_MASK_STYLUS as u32)));
    assert!(((FD_MASK_FB0 as u32) | (FD_MASK_TOUCH as u32) | (FD_MASK_STYLUS as u32)) == (FD_MASK_ALL as u32));
};
