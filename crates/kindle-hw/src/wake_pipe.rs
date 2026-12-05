//! Non-blocking self-pipe wakeup and zero-wait `poll(0)` touch preemption guard.
//!
//! Uses a standard non-blocking `O_CLOEXEC` pipe instead of `eventfd` so the
//! crate builds and runs unit tests identically on both Linux and macOS hosts.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

/// Non-blocking self-pipe used by background threads to wake the UI `poll(2)` loop.
pub struct WakePipe {
    pub read: Arc<OwnedFd>,
    pub write: Arc<OwnedFd>,
}

impl WakePipe {
    pub fn new() -> io::Result<Self> {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` is a valid 2-element array for `pipe(2)`.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: Both descriptors were just returned by `pipe(2)`.
        let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        for fd in [read.as_raw_fd(), write.as_raw_fd()] {
            set_nonblock_cloexec(fd)?;
        }
        Ok(Self {
            read: Arc::new(read),
            write: Arc::new(write),
        })
    }

    pub fn poke(&self) {
        poke_pipe(&self.write);
    }

    pub fn drain(&self) {
        drain_pipe(&self.read);
    }
}

fn set_nonblock_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: `fd` is an open file descriptor owned by this process.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd_flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if fd_flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::O_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Write a single wake byte without blocking (full pipe already wakes the loop).
pub fn poke_pipe(write_fd: &OwnedFd) {
    let byte = [1u8];
    // SAFETY: Writing 1 byte to a valid non-blocking pipe fd.
    let _ = unsafe { libc::write(write_fd.as_raw_fd(), byte.as_ptr().cast(), 1) };
}

/// Drain all pending bytes from a non-blocking wake pipe.
pub fn drain_pipe(read_fd: &OwnedFd) {
    let mut buf = [0u8; 64];
    loop {
        // SAFETY: Reading into stack buffer from a valid non-blocking pipe fd.
        let n = unsafe { libc::read(read_fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
    }
}

/// Tracks the currently active touch `evdev` descriptor (stored as `fd + 1`,
/// with `0` meaning inactive) so post-frame maintenance/prefetch can run a
/// single non-blocking `poll(0)` and immediately yield to rapid page turns.
#[derive(Default)]
pub struct TouchPreemptGuard {
    active_fd_plus_one: AtomicI32,
}

impl TouchPreemptGuard {
    pub const fn new() -> Self {
        Self {
            active_fd_plus_one: AtomicI32::new(0),
        }
    }

    pub fn set_active_fd(&self, fd: Option<RawFd>) {
        let encoded = fd
            .and_then(|raw| (raw >= 0).then(|| raw.saturating_add(1)))
            .unwrap_or(0);
        self.active_fd_plus_one.store(encoded, Ordering::Release);
    }

    /// Returns `true` iff an active touch descriptor currently has readable
    /// events queued in the kernel (`poll(2)` with `timeout = 0`).
    pub fn has_pending_touch_input(&self) -> bool {
        let encoded = self.active_fd_plus_one.load(Ordering::Acquire);
        if encoded <= 0 {
            return false;
        }
        let mut pfd = libc::pollfd {
            fd: encoded - 1,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` points to one valid `pollfd` struct.
        let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
        rc > 0 && (pfd.revents & libc::POLLIN) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_pipe_poke_and_drain_roundtrip() {
        let pipe = WakePipe::new().unwrap();
        let guard = TouchPreemptGuard::new();
        guard.set_active_fd(Some(pipe.read.as_raw_fd()));
        assert!(!guard.has_pending_touch_input());
        pipe.poke();
        assert!(guard.has_pending_touch_input());
        pipe.drain();
        assert!(!guard.has_pending_touch_input());
        guard.set_active_fd(None);
        pipe.poke();
        assert!(!guard.has_pending_touch_input());
    }
}
