//! Shared Kindle portrait orientation types and accelerometer pose decoding.

use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::Path;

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

    pub const fn flipped(self) -> Self {
        match self {
            Self::Up => Self::Down,
            Self::Down => Self::Up,
        }
    }

    /// Parse Kindle `winmgr.accelerometer` direction tokens (`U`/`D`, plus
    /// Kindle Scribe portrait grouping `L` -> `Up`, `R` -> `Down`).
    pub fn parse_token(token: &str) -> Option<Self> {
        match token.trim() {
            "U" | "L" => Some(Self::Up),
            "D" | "R" => Some(Self::Down),
            _ => None,
        }
    }
}

/// Native EPDC grayscale output polarity reported by `com.lab126.winmgr epdcMode`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeOutputMode {
    Y8,
    Y8Inv,
}

impl NativeOutputMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "Y8" => Some(Self::Y8),
            "Y8INV" => Some(Self::Y8Inv),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Y8 => "Y8",
            Self::Y8Inv => "Y8INV",
        }
    }

    pub const fn is_inverted(self) -> bool {
        matches!(self, Self::Y8Inv)
    }
}

/// Baseline portrait calibration record captured by the native launcher before
/// taking ownership of `/dev/fb0`.
///
/// Supports either a dynamic upright/upside-down baseline (`U <0..3>` / `D <0..3>`)
/// or a fixed-orientation device without an accelerometer (`FIXED <0..3>`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativePortraitCalibration {
    pub baseline_direction: Option<NativePortraitOrientation>,
    pub baseline_rotation: u32,
}

impl NativePortraitCalibration {
    /// Parse a single-line launcher calibration record (`"U 3"`, `"D 1"`, or `"FIXED 3"`).
    pub fn parse_record(raw: &str) -> Option<Self> {
        let mut parts = raw.split_whitespace();
        let dir_tok = parts.next()?;
        let rot_tok = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        let baseline_rotation: u32 = rot_tok.parse().ok()?;
        if baseline_rotation > 3 {
            return None;
        }
        let baseline_direction = if dir_tok == "FIXED" {
            None
        } else {
            Some(NativePortraitOrientation::parse_token(dir_tok)?)
        };
        Some(Self {
            baseline_direction,
            baseline_rotation,
        })
    }

    /// Resolve relative scanout rotation (`0` or `180` degrees) when `/dev/fb0`
    /// reports `observed_rotation` (`0..=3`). Returns `None` for orthogonal
    /// quarter-turns (`1` or `3`), which violate the portrait-only contract.
    pub const fn resolve_scanout_rotation(self, observed_rotation: u32) -> Option<u32> {
        if observed_rotation > 3 || self.baseline_rotation > 3 {
            return None;
        }
        match (observed_rotation + 4 - self.baseline_rotation) % 4 {
            0 => Some(0),
            2 => Some(180),
            _ => None,
        }
    }

    /// Resolve the active portrait orientation given `observed_rotation` (`0..=3`).
    /// Returns `None` for `FIXED` baselines or orthogonal quarter-turns.
    pub fn resolve_direction(self, observed_rotation: u32) -> Option<NativePortraitOrientation> {
        let base = self.baseline_direction?;
        match self.resolve_scanout_rotation(observed_rotation)? {
            0 => Some(base),
            180 => Some(base.flipped()),
            _ => None,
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

fn invalid_sysfs_metadata() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "input discovery metadata is unavailable or inconsistent",
    )
}

fn read_sysfs_bounded(path: &Path, maximum: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(path)?
        .take(maximum as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > maximum {
        return Err(invalid_sysfs_metadata());
    }
    Ok(bytes)
}

fn parse_sysfs_dev_number(bytes: &[u8]) -> io::Result<(u64, u64)> {
    let value = std::str::from_utf8(bytes)
        .map_err(|_| invalid_sysfs_metadata())?
        .trim_ascii();
    let (major, minor) = value.split_once(':').ok_or_else(invalid_sysfs_metadata)?;
    let parse = |part: &str| {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid_sysfs_metadata());
        }
        part.parse::<u64>().map_err(|_| invalid_sysfs_metadata())
    };
    Ok((parse(major)?, parse(minor)?))
}

fn char_device_identity(meta: &Metadata) -> io::Result<(u64, u64, u64)> {
    if !meta.file_type().is_char_device() {
        return Err(invalid_sysfs_metadata());
    }
    Ok((meta.dev(), meta.ino(), meta.rdev()))
}

fn capture_sysfs_event_names(max_event_index: usize) -> io::Result<Vec<(u64, u64, u64, Vec<u8>)>> {
    let device_root = Path::new("/dev/input");
    let sysfs_root = Path::new("/sys/class/input");
    let mut entries = Vec::new();
    for index in 0..=max_event_index {
        let leaf = format!("event{index}");
        let dev_path = device_root.join(&leaf);
        let identity = match fs::symlink_metadata(&dev_path) {
            Ok(meta) => char_device_identity(&meta)?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        let sysfs = sysfs_root.join(&leaf);
        let (major, minor) = parse_sysfs_dev_number(&read_sysfs_bounded(&sysfs.join("dev"), 64)?)?;
        if u64::try_from(libc::major(identity.2 as libc::dev_t)).ok() != Some(major)
            || u64::try_from(libc::minor(identity.2 as libc::dev_t)).ok() != Some(minor)
        {
            return Err(invalid_sysfs_metadata());
        }
        let raw_name = read_sysfs_bounded(&sysfs.join("device/name"), 128)?;
        let name = raw_name.strip_suffix(b"\n").unwrap_or(&raw_name);
        if name.len() > 127 || name.iter().any(|byte| matches!(byte, 0 | b'\n' | b'\r')) {
            return Err(invalid_sysfs_metadata());
        }
        entries.push((identity.0, identity.1, identity.2, name.to_vec()));
    }
    Ok(entries)
}

/// Fast sysfs-only check for whether any accelerometer node exists, avoiding
/// opening `/dev/input/event0..31` on devices without an accelerometer (KPW6).
/// Returns `Some(true)` if a candidate exists, `Some(false)` if a current sysfs
/// snapshot confirms none exist, or `None` if sysfs metadata is unavailable.
pub fn sysfs_accelerometer_present(max_event_index: usize) -> Option<bool> {
    let first = capture_sysfs_event_names(max_event_index).ok()?;
    if first
        .iter()
        .any(|(_, _, _, name)| name_looks_like_accelerometer(name))
    {
        return Some(true);
    }
    let second = capture_sysfs_event_names(max_event_index).ok()?;
    (second == first).then_some(false)
}

/// Inspect `/proc/bus/input/devices` text for an accelerometer device with
/// `ABS_PRESSURE` (bit `0x18`) advertised in `B: ABS=...`, without opening any
/// `/dev/input/event*` node.
pub fn parse_proc_input_accelerometer_present(proc_devices: &str) -> bool {
    let mut name_matches = false;
    let mut has_pressure_abs = false;
    for line in proc_devices.lines().chain(std::iter::once("")) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if name_matches && has_pressure_abs {
                return true;
            }
            name_matches = false;
            has_pressure_abs = false;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("N: Name=") {
            let unquoted = rest.trim().trim_matches('"');
            name_matches = name_looks_like_accelerometer(unquoted.as_bytes());
        } else if let Some(rest) = trimmed.strip_prefix("B: ABS=") {
            // Kernel prints space-separated hex words MSB-first; the lowest word
            // covers ABS codes 0..31 (or 0..63 on 64-bit), including ABS_PRESSURE (0x18).
            if let Some(low_hex) = rest.split_whitespace().last() {
                if let Ok(low_word) = u64::from_str_radix(low_hex, 16) {
                    has_pressure_abs = (low_word & (1u64 << 0x18)) != 0;
                }
            }
        }
    }
    false
}

/// Slint-free sysfs-first accelerometer availability check with a read-only
/// `/proc/bus/input/devices` fallback (never opens `/dev/input/event*`).
pub fn accelerometer_available(max_event_index: usize) -> Option<bool> {
    if let Some(present) = sysfs_accelerometer_present(max_event_index) {
        return Some(present);
    }
    let proc_devices = std::fs::read_to_string("/proc/bus/input/devices").ok()?;
    Some(parse_proc_input_accelerometer_present(&proc_devices))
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

    #[test]
    fn parses_native_output_mode_calibration_and_proc_input_devices() {
        assert_eq!(NativeOutputMode::parse("Y8\n"), Some(NativeOutputMode::Y8));
        assert_eq!(NativeOutputMode::parse("Y8INV"), Some(NativeOutputMode::Y8Inv));
        assert_eq!(NativeOutputMode::parse("RGB565"), None);
        assert!(!NativeOutputMode::Y8.is_inverted());
        assert!(NativeOutputMode::Y8Inv.is_inverted());

        let cal = NativePortraitCalibration::parse_record("U 3\n").unwrap();
        assert_eq!(cal.resolve_scanout_rotation(3), Some(0));
        assert_eq!(cal.resolve_scanout_rotation(1), Some(180));
        assert_eq!(cal.resolve_scanout_rotation(0), None);
        assert_eq!(cal.resolve_direction(3), Some(NativePortraitOrientation::Up));
        assert_eq!(cal.resolve_direction(1), Some(NativePortraitOrientation::Down));

        let fixed = NativePortraitCalibration::parse_record("FIXED 0").unwrap();
        assert_eq!(fixed.resolve_scanout_rotation(0), Some(0));
        assert_eq!(fixed.resolve_scanout_rotation(2), Some(180));
        assert_eq!(fixed.resolve_direction(0), None);
        assert_eq!(NativePortraitCalibration::parse_record("U 4"), None);
        assert_eq!(NativePortraitCalibration::parse_record("U 0 extra"), None);

        let proc_with_accel = "\
I: Bus=0018 Vendor=0000 Product=0000 Version=0000
N: Name=\"bma4xy_feature\"
B: EV=9
B: ABS=1000000

";
        let proc_touch_only = "\
I: Bus=0018 Vendor=0000 Product=0000 Version=0000
N: Name=\"ft5x06_ts\"
B: EV=b
B: ABS=1000000

";
        assert!(parse_proc_input_accelerometer_present(proc_with_accel));
        assert!(!parse_proc_input_accelerometer_present(proc_touch_only));
    }
}
