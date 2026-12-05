//! Sysfs-driven RTC wakeup and suspend-to-RAM for Kindle devices.
//!
//! `powerd` is not stopped — the stock framework keeps running, while callers
//! may preempt its longer idle-to-suspend timer using `/sys/class/rtc/rtcN/wakealarm`.

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Locate the first RTC node whose `wakealarm` file can be opened for writing.
pub fn find_wakealarm() -> io::Result<PathBuf> {
    for n in 0..4 {
        let candidate = PathBuf::from(format!("/sys/class/rtc/rtc{n}/wakealarm"));
        match std::fs::OpenOptions::new().write(true).open(&candidate) {
            Ok(_) => return Ok(candidate),
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(_) => continue,
        }
    }
    Err(io::Error::new(
        ErrorKind::NotFound,
        "no writable /sys/class/rtc/rtcN/wakealarm found",
    ))
}

/// Arm the RTC to fire `delay` from now. Writes `0` first to clear any existing
/// alarm so the kernel does not reject the write with `EBUSY`.
pub fn arm_wakealarm(wakealarm: &Path, delay: Duration) -> io::Result<()> {
    std::fs::write(wakealarm, b"0\n")?;
    let seconds = delay.as_secs().max(1);
    std::fs::write(wakealarm, format!("+{seconds}").as_bytes())
}

/// Write `mem` to `/sys/power/state` and block until the kernel resumes.
pub fn suspend_to_mem() -> io::Result<()> {
    std::fs::write("/sys/power/state", b"mem")
}
