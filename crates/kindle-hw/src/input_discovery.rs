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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MetadataKind {
    Name,
    AbsoluteAxes,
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
            Hint::AbsoluteAxes(_) => None,
        }
    }

    pub fn axes(&self) -> Option<u64> {
        match self.hint {
            Hint::AbsoluteAxes(axes) => Some(axes),
            Hint::Name(_) => None,
        }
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
            if u64::from(libc::major(identity.device as libc::dev_t)) != major
                || u64::from(libc::minor(identity.device as libc::dev_t)) != minor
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
                    device: libc::makedev(13, 64 + index as u32) as u64,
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
}
