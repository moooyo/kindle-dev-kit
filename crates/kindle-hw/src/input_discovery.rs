//! Bounded sysfs metadata hints for Linux `evdev` discovery on Kindle.
//!
//! Reading `/sys/class/input/eventN` avoids opening unrelated `/dev/input/event*`
//! nodes (preventing Linux 4.9 `synchronize_rcu()` stalls on devices without an
//! accelerometer such as KPW6). Callers still validate opened descriptors via
//! evdev ioctls and verify snapshot freshness.

use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// Linux `evdev` key bit for Wacom/EMR pen tip proximity (`BTN_TOOL_PEN`).
pub const EVDEV_BTN_TOOL_PEN: u16 = 0x140;
/// Linux `evdev` key bit for Wacom/EMR eraser proximity (`BTN_TOOL_RUBBER`).
pub const EVDEV_BTN_TOOL_RUBBER: u16 = 0x141;
/// Linux `evdev` key bit for finger/stylus contact (`BTN_TOUCH`).
pub const EVDEV_BTN_TOUCH: u16 = 0x14a;
/// Linux `evdev` key bit for primary stylus barrel button (`BTN_STYLUS`).
pub const EVDEV_BTN_STYLUS: u16 = 0x14b;

/// Number of `u64` words required to cover Linux `0..=KEY_MAX` (`0x2ff`, 768 bits).
pub const KEY_CAPS_WORDS: usize = 12;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MetadataKind {
    Name,
    AbsoluteAxes,
    KeyCaps,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DeviceIdentity {
    filesystem: u64,
    inode: u64,
    device: u64,
}

impl DeviceIdentity {
    fn from_metadata(metadata: &Metadata) -> io::Result<Self> {
        if !metadata.file_type().is_char_device() {
            return Err(invalid_metadata());
        }
        Ok(Self {
            filesystem: metadata.dev(),
            inode: metadata.ino(),
            device: metadata.rdev(),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Hint {
    Name(Vec<u8>),
    AbsoluteAxes(u64),
    KeyCaps([u64; KEY_CAPS_WORDS]),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventCandidate {
    path: PathBuf,
    identity: DeviceIdentity,
    hint: Hint,
}

impl EventCandidate {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn name(&self) -> Option<&[u8]> {
        match &self.hint {
            Hint::Name(name) => Some(name),
            Hint::AbsoluteAxes(_) | Hint::KeyCaps(_) => None,
        }
    }

    pub fn axes(&self) -> Option<u64> {
        match self.hint {
            Hint::AbsoluteAxes(axes) => Some(axes),
            Hint::Name(_) | Hint::KeyCaps(_) => None,
        }
    }

    pub fn key_caps(&self) -> Option<&[u64; KEY_CAPS_WORDS]> {
        match &self.hint {
            Hint::KeyCaps(caps) => Some(caps),
            Hint::Name(_) | Hint::AbsoluteAxes(_) => None,
        }
    }

    /// Return `true` iff this candidate was captured with [`MetadataKind::KeyCaps`]
    /// and advertises the given Linux `EV_KEY` capability `bit`.
    pub fn has_key_bit(&self, bit: u16) -> bool {
        let Some(caps) = self.key_caps() else {
            return false;
        };
        let word_idx = (bit as usize) / 64;
        let bit_offset = (bit as usize) % 64;
        caps.get(word_idx)
            .is_some_and(|word| (word & (1u64 << bit_offset)) != 0)
    }

    /// Return `true` iff this candidate advertises `BTN_TOOL_PEN` (Kindle Scribe
    /// Wacom EMR digitizer).
    pub fn is_emr_stylus(&self) -> bool {
        self.has_key_bit(EVDEV_BTN_TOOL_PEN)
    }

    /// Open the character device and confirm its `(dev, ino, rdev)` identity
    /// still matches the snapshot. Returns `Ok(None)` if vanished or replaced.
    pub fn open_checked(&self) -> io::Result<Option<File>> {
        let file = match open_path(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let observed = DeviceIdentity::from_metadata(&file.metadata()?)?;
        Ok((observed == self.identity).then_some(file))
    }

    /// Check whether an already-opened descriptor still matches this candidate.
    pub fn matches_file(&self, file: &File) -> io::Result<bool> {
        let observed = DeviceIdentity::from_metadata(&file.metadata()?)?;
        Ok(observed == self.identity)
    }
}

pub struct EventSnapshot {
    device_root: PathBuf,
    sysfs_root: PathBuf,
    kind: MetadataKind,
    maximum: usize,
    entries: Vec<EventCandidate>,
}

impl EventSnapshot {
    /// Capture `/dev/input/event0..=maximum` paired with `/sys/class/input`.
    /// Returns `None` if sysfs metadata is unavailable or inconsistent.
    pub fn capture(kind: MetadataKind, maximum: usize) -> Option<Self> {
        Self::capture_with(
            Path::new("/dev/input"),
            Path::new("/sys/class/input"),
            kind,
            maximum,
            device_identity,
        )
        .ok()
    }

    fn capture_with(
        device_root: &Path,
        sysfs_root: &Path,
        kind: MetadataKind,
        maximum: usize,
        mut lookup: impl FnMut(&Path) -> io::Result<Option<DeviceIdentity>>,
    ) -> io::Result<Self> {
        let mut entries = Vec::new();
        for index in 0..=maximum {
            let leaf = format!("event{index}");
            let path = device_root.join(&leaf);
            let Some(identity) = lookup(&path)? else {
                continue;
            };
            let sysfs = sysfs_root.join(&leaf);
            let (major, minor) = parse_device_number(&read_bounded(&sysfs.join("dev"), 64)?)?;
            if u64::try_from(libc::major(identity.device as libc::dev_t)).ok() != Some(major)
                || u64::try_from(libc::minor(identity.device as libc::dev_t)).ok() != Some(minor)
            {
                return Err(invalid_metadata());
            }
            let hint = match kind {
                MetadataKind::Name => {
                    let name = read_bounded(&sysfs.join("device/name"), 128)?;
                    let name = name.strip_suffix(b"\n").unwrap_or(&name);
                    if name.len() > 127 || name.iter().any(|byte| matches!(byte, 0 | b'\n' | b'\r'))
                    {
                        return Err(invalid_metadata());
                    }
                    Hint::Name(name.to_vec())
                }
                MetadataKind::AbsoluteAxes => Hint::AbsoluteAxes(parse_absolute_axes(
                    &read_bounded(&sysfs.join("device/capabilities/abs"), 128)?,
                )?),
                MetadataKind::KeyCaps => Hint::KeyCaps(parse_key_caps(
                    &read_bounded(&sysfs.join("device/capabilities/key"), 512)?,
                )?),
            };
            entries.push(EventCandidate {
                path,
                identity,
                hint,
            });
        }
        Ok(Self {
            device_root: device_root.into(),
            sysfs_root: sysfs_root.into(),
            kind,
            maximum,
            entries,
        })
    }

    pub fn entries(&self) -> impl Iterator<Item = &EventCandidate> {
        self.entries.iter()
    }

    /// Recheck the complete bounded roster, including previously skipped nodes.
    /// When `is_current()` holds and no matching candidate exists (e.g. KPW6 has
    /// no accelerometer), callers can safely early-exit with zero evdev opens.
    pub fn is_current(&self) -> bool {
        Self::capture_with(
            &self.device_root,
            &self.sysfs_root,
            self.kind,
            self.maximum,
            device_identity,
        )
        .is_ok_and(|current| current.entries == self.entries)
    }

    /// Construct a deterministic snapshot for downstream unit tests without
    /// touching `/sys/class/input` or `/dev/input`.
    pub fn from_test_names(nodes: &[(usize, &[u8])]) -> Self {
        let entries = nodes
            .iter()
            .map(|&(index, name)| EventCandidate {
                path: PathBuf::from(format!("/fixture/dev/input/event{index}")),
                identity: DeviceIdentity {
                    filesystem: 7,
                    inode: index as u64 + 100,
                    device: libc::makedev(13, (64 + index) as _) as u64,
                },
                hint: Hint::Name(name.to_vec()),
            })
            .collect();
        Self {
            device_root: PathBuf::from("/fixture/dev/input"),
            sysfs_root: PathBuf::from("/fixture/sys/class/input"),
            kind: MetadataKind::Name,
            maximum: 31,
            entries,
        }
    }

    /// Construct a deterministic `KeyCaps` snapshot for downstream unit tests
    /// without touching `/sys/class/input` or `/dev/input`.
    pub fn from_test_key_caps(nodes: &[(usize, [u64; KEY_CAPS_WORDS])]) -> Self {
        let entries = nodes
            .iter()
            .map(|&(index, caps)| EventCandidate {
                path: PathBuf::from(format!("/fixture/dev/input/event{index}")),
                identity: DeviceIdentity {
                    filesystem: 7,
                    inode: index as u64 + 200,
                    device: libc::makedev(13, (64 + index) as _) as u64,
                },
                hint: Hint::KeyCaps(caps),
            })
            .collect();
        Self {
            device_root: PathBuf::from("/fixture/dev/input"),
            sysfs_root: PathBuf::from("/fixture/sys/class/input"),
            kind: MetadataKind::KeyCaps,
            maximum: 16,
            entries,
        }
    }
}

pub fn open_event(index: usize) -> io::Result<File> {
    open_path(&PathBuf::from(format!("/dev/input/event{index}")))
}

fn open_path(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(path)
}

fn device_identity(path: &Path) -> io::Result<Option<DeviceIdentity>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => DeviceIdentity::from_metadata(&metadata).map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_bounded(path: &Path, maximum: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_path(path)?
        .take(maximum as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > maximum {
        return Err(invalid_metadata());
    }
    Ok(bytes)
}

fn parse_device_number(bytes: &[u8]) -> io::Result<(u64, u64)> {
    let value = std::str::from_utf8(bytes)
        .map_err(|_| invalid_metadata())?
        .trim_ascii();
    let (major, minor) = value.split_once(':').ok_or_else(invalid_metadata)?;
    let parse = |value: &str| {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid_metadata());
        }
        value.parse::<u64>().map_err(|_| invalid_metadata())
    };
    Ok((parse(major)?, parse(minor)?))
}

fn parse_absolute_axes(bytes: &[u8]) -> io::Result<u64> {
    let value = std::str::from_utf8(bytes)
        .map_err(|_| invalid_metadata())?
        .trim_ascii();
    if value.contains(['\n', '\r']) {
        return Err(invalid_metadata());
    }
    let words = value.split_ascii_whitespace().collect::<Vec<_>>();
    let limit = match words.len() {
        1 => 16,
        2 => 8,
        _ => return Err(invalid_metadata()),
    };
    let mut bitmap = 0;
    for word in words {
        if word.is_empty()
            || word.len() > limit
            || !word.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(invalid_metadata());
        }
        let part = u64::from_str_radix(word, 16).map_err(|_| invalid_metadata())?;
        bitmap = if limit == 8 {
            (bitmap << 32) | part
        } else {
            part
        };
    }
    Ok(bitmap)
}

/// Parse a Linux sysfs `/sys/class/input/eventN/device/capabilities/key` bitmap
/// using an explicit kernel `unsigned long` word width (`32` for 32-bit ARM
/// kernels, `64` for 64-bit x86_64/aarch64 kernels).
///
/// Linux prints `unsigned long` words from most-significant to least-significant
/// separated by ASCII whitespace, omitting leading zero words.
pub fn parse_key_caps_with_word_bits(
    bytes: &[u8],
    word_bits: u32,
) -> io::Result<[u64; KEY_CAPS_WORDS]> {
    let (max_hex_digits, max_words) = match word_bits {
        32 => (8usize, KEY_CAPS_WORDS * 2),
        64 => (16usize, KEY_CAPS_WORDS),
        _ => return Err(invalid_metadata()),
    };
    let value = std::str::from_utf8(bytes)
        .map_err(|_| invalid_metadata())?
        .trim_ascii();
    if value.is_empty() || value.contains(['\n', '\r']) {
        return Err(invalid_metadata());
    }
    let words: Vec<&str> = value.split_ascii_whitespace().collect();
    if words.is_empty() || words.len() > max_words {
        return Err(invalid_metadata());
    }
    let mut bitmap = [0u64; KEY_CAPS_WORDS];
    for (idx_from_lsb, word) in words.iter().rev().enumerate() {
        if word.is_empty()
            || word.len() > max_hex_digits
            || !word.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(invalid_metadata());
        }
        let part = u64::from_str_radix(word, 16).map_err(|_| invalid_metadata())?;
        if word_bits == 64 {
            bitmap[idx_from_lsb] = part;
        } else {
            let slot = idx_from_lsb / 2;
            let shift = (idx_from_lsb % 2) * 32;
            bitmap[slot] |= part << shift;
        }
    }
    Ok(bitmap)
}

/// Parse a Linux sysfs `capabilities/key` bitmap, detecting 32-bit vs 64-bit word
/// width from hex word lengths/counts when unambiguous and falling back to the
/// active kernel/target word width.
pub fn parse_key_caps(bytes: &[u8]) -> io::Result<[u64; KEY_CAPS_WORDS]> {
    let value = std::str::from_utf8(bytes)
        .map_err(|_| invalid_metadata())?
        .trim_ascii();
    if value.is_empty() || value.contains(['\n', '\r']) {
        return Err(invalid_metadata());
    }
    let words: Vec<&str> = value.split_ascii_whitespace().collect();
    let word_bits = if words.iter().any(|word| word.len() > 8) {
        64
    } else if words.len() > KEY_CAPS_WORDS {
        32
    } else {
        default_kernel_word_bits()
    };
    parse_key_caps_with_word_bits(bytes, word_bits)
}

#[cfg(target_os = "linux")]
fn default_kernel_word_bits() -> u32 {
    // SAFETY: `libc::utsname` is a plain C struct zero-initialized before `uname(2)`.
    let mut uts: libc::utsname = unsafe { std::mem::zeroed() };
    if unsafe { libc::uname(&mut uts) } == 0 {
        let machine: Vec<u8> = uts
            .machine
            .iter()
            .take_while(|&&ch| ch != 0)
            .map(|&ch| ch as u8)
            .collect();
        if let Ok(arch) = std::str::from_utf8(&machine) {
            return if arch.contains("64") { 64 } else { 32 };
        }
    }
    usize::BITS
}

#[cfg(not(target_os = "linux"))]
const fn default_kernel_word_bits() -> u32 {
    usize::BITS
}

fn invalid_metadata() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "input discovery metadata is unavailable or inconsistent",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_device_numbers_and_absolute_axis_bitmaps() {
        assert_eq!(parse_device_number(b"13:64\n").unwrap(), (13, 64));
        assert!(parse_device_number(b"13:\n").is_err());
        assert_eq!(parse_absolute_axes(b"0 20000000\n").unwrap(), 0x2000_0000);
        assert_eq!(parse_absolute_axes(b"1 00000002\n").unwrap(), (1u64 << 32) | 2);
        assert_eq!(parse_absolute_axes(b"00000000000000ff\n").unwrap(), 0xff);
        assert!(parse_absolute_axes(b"1 2 3\n").is_err());
    }

    #[test]
    fn test_snapshot_exposes_names() {
        let snap = EventSnapshot::from_test_names(&[(0, b"touch"), (2, b"bma2x2")]);
        let names: Vec<&[u8]> = snap.entries().filter_map(EventCandidate::name).collect();
        assert_eq!(names, vec![b"touch".as_slice(), b"bma2x2".as_slice()]);
    }

    #[test]
    fn parses_32bit_arm_scribe_and_64bit_x86_key_caps_identically() {
        // BTN_TOOL_PEN (0x140 = 320), BTN_TOOL_RUBBER (0x141 = 321),
        // BTN_TOUCH (0x14a = 330), BTN_STYLUS (0x14b = 331), BTN_STYLUS2 (0x14c = 332).
        // All reside in 32-bit word 10 (bits 320..351) AND in 64-bit word 5 (bits 320..383):
        // mask = (1 << 0) | (1 << 1) | (1 << 10) | (1 << 11) | (1 << 12) = 0x1c03.
        let scribe_32bit = b"1c03 0 0 0 0 0 0 0 0 0 0\n";
        let host_64bit = b"1c03 0 0 0 0 0\n";

        let caps32 = parse_key_caps_with_word_bits(scribe_32bit, 32).unwrap();
        let caps64 = parse_key_caps_with_word_bits(host_64bit, 64).unwrap();
        assert_eq!(caps32, caps64);

        // Also test a high-half 32-bit word (word 11 -> bits 352..383 -> upper 32 bits of u64[5]).
        let caps32_hi = parse_key_caps_with_word_bits(b"deadbeef 1c03 0 0 0 0 0 0 0 0 0 0\n", 32).unwrap();
        let caps64_hi = parse_key_caps_with_word_bits(b"deadbeef00001c03 0 0 0 0 0\n", 64).unwrap();
        assert_eq!(caps32_hi, caps64_hi);
        // Unambiguous >8 hex digit word auto-detects 64-bit in parse_key_caps.
        assert_eq!(parse_key_caps(b"deadbeef00001c03 0 0 0 0 0\n").unwrap(), caps64_hi);
        // Unambiguous >12 words auto-detects 32-bit in parse_key_caps.
        let thirteen_words = b"1 0 1c03 0 0 0 0 0 0 0 0 0 0\n";
        let parsed_auto_32 = parse_key_caps(thirteen_words).unwrap();
        assert_eq!(
            parsed_auto_32,
            parse_key_caps_with_word_bits(thirteen_words, 32).unwrap()
        );

        // Invalid formats rejected cleanly.
        assert!(parse_key_caps_with_word_bits(b"\n", 32).is_err());
        assert!(parse_key_caps_with_word_bits(b"123456789 0\n", 32).is_err());
        assert!(parse_key_caps_with_word_bits(b"zzzz\n", 64).is_err());
        assert!(parse_key_caps_with_word_bits(b"1\n2\n", 64).is_err());
        assert!(parse_key_caps_with_word_bits(b"1", 16).is_err());
    }

    #[test]
    fn emr_discovery_matches_scribe_and_skips_all_opens_on_kpw6() {
        // KPW6 roster: capacitive touch (only BTN_TOUCH) + power button (KEY_POWER = 116).
        let touch_only = parse_key_caps_with_word_bits(b"400 0 0 0 0 0 0 0 0 0 0\n", 32).unwrap();
        let power_btn = parse_key_caps_with_word_bits(b"100000 0 0 0\n", 32).unwrap();
        let kpw6 = EventSnapshot::from_test_key_caps(&[(0, touch_only), (1, power_btn)]);

        let mut kpw6_open_attempts = 0usize;
        for candidate in kpw6.entries() {
            if candidate.is_emr_stylus() {
                kpw6_open_attempts += 1;
            }
        }
        assert_eq!(
            kpw6_open_attempts, 0,
            "KPW6 without BTN_TOOL_PEN must perform zero evdev open() calls"
        );
        let touch_cand = kpw6.entries().next().unwrap();
        assert!(touch_cand.has_key_bit(EVDEV_BTN_TOUCH));
        assert!(!touch_cand.has_key_bit(EVDEV_BTN_TOOL_PEN));

        // Kindle Scribe roster: event0 touch, event1 gpio-keys, event2 Wacom EMR digitizer.
        let scribe_emr = parse_key_caps_with_word_bits(b"1c03 0 0 0 0 0 0 0 0 0 0\n", 32).unwrap();
        let scribe = EventSnapshot::from_test_key_caps(&[
            (0, touch_only),
            (1, power_btn),
            (2, scribe_emr),
        ]);

        let matched: Vec<&EventCandidate> = scribe
            .entries()
            .filter(|c| c.is_emr_stylus())
            .collect();
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].path(), Path::new("/fixture/dev/input/event2"));
        assert!(matched[0].has_key_bit(EVDEV_BTN_TOOL_PEN));
        assert!(matched[0].has_key_bit(EVDEV_BTN_TOOL_RUBBER));
        assert!(matched[0].has_key_bit(EVDEV_BTN_TOUCH));
        assert!(matched[0].has_key_bit(EVDEV_BTN_STYLUS));
        assert!(!matched[0].has_key_bit(0x2ff));
    }
}
