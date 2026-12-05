//! Shared Kindle portrait orientation types and accelerometer pose decoding.

use crate::input_discovery::{EventSnapshot, MetadataKind};

/// Portrait orientation reported by Kindle's dedicated accelerometer or winmgr.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativePortraitOrientation {
    Up,
    Down,
}

impl NativePortraitOrientation {
    pub const fn rotation_offset(self) -> u32 {
        match self {
            Self::Up => 0,
            Self::Down => 180,
        }
    }
}

/// Decode Kindle Scribe accelerometer `ABS_PRESSURE` (0x18) orientation codes.
/// Reviewed Scribe contract groups U/L (15/17) into `Up` and D/R (16/18) into `Down`.
pub const fn decode_portrait_pressure(value: i32) -> Option<NativePortraitOrientation> {
    match value {
        15 | 17 => Some(NativePortraitOrientation::Up),
        16 | 18 => Some(NativePortraitOrientation::Down),
        _ => None,
    }
}

/// Known Kindle accelerometer input device names checked against `/sys/class/input`.
pub const ACCELEROMETER_NAME_HINTS: &[&[u8]] = &[
    b"accel",
    b"accelerometer",
    b"bma2",
    b"bma4",
    b"lis3",
    b"lis2",
    b"kxtj",
    b"kx12",
    b"mma8",
    b"mc34",
    b"stk8",
    b"lsm6",
];

pub fn name_looks_like_accelerometer(name: &[u8]) -> bool {
    let lower: Vec<u8> = name.iter().map(u8::to_ascii_lowercase).collect();
    ACCELEROMETER_NAME_HINTS
        .iter()
        .any(|needle| lower.windows(needle.len()).any(|w| w == *needle))
}

/// Fast sysfs-only check for whether any accelerometer node exists, avoiding
/// opening `/dev/input/event0..31` on devices without an accelerometer (KPW6).
/// Returns `Some(true)` if a candidate exists, `Some(false)` if a current sysfs
/// snapshot confirms none exist, or `None` if sysfs metadata is unavailable.
pub fn sysfs_accelerometer_present(max_event_index: usize) -> Option<bool> {
    let snapshot = EventSnapshot::capture(MetadataKind::Name, max_event_index)?;
    let has_hint = snapshot
        .entries()
        .filter_map(|c| c.name())
        .any(name_looks_like_accelerometer);
    if has_hint {
        return Some(true);
    }
    snapshot.is_current().then_some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_scribe_portrait_pressure_codes() {
        assert_eq!(decode_portrait_pressure(15), Some(NativePortraitOrientation::Up));
        assert_eq!(decode_portrait_pressure(17), Some(NativePortraitOrientation::Up));
        assert_eq!(decode_portrait_pressure(16), Some(NativePortraitOrientation::Down));
        assert_eq!(decode_portrait_pressure(18), Some(NativePortraitOrientation::Down));
        assert_eq!(decode_portrait_pressure(0), None);
        assert_eq!(NativePortraitOrientation::Up.rotation_offset(), 0);
        assert_eq!(NativePortraitOrientation::Down.rotation_offset(), 180);
    }

    #[test]
    fn identifies_known_accelerometer_device_names() {
        assert!(name_looks_like_accelerometer(b"bma2x2"));
        assert!(name_looks_like_accelerometer(b"STMicro Accelerometer"));
        assert!(!name_looks_like_accelerometer(b"ft5x06_ts"));
        assert!(!name_looks_like_accelerometer(b"gpio-keys"));
    }
}
