//! Shared Kindle system status queries, bounded-timeout command execution,
//! and pre-sleep outbound TCP abort helpers (`libc` + `std` only).

use std::collections::HashSet;
use std::ffi::CString;
use std::io::{self, Read};
use std::mem;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MAX_COMMAND_OUTPUT_BYTES: usize = 64 * 1024;

/// Format the current local wall-clock time as `"HH:MM"` using `localtime_r`
/// without pulling in any external date/time crate.
pub fn format_local_hhmm() -> Option<String> {
    let mut now: libc::time_t = 0;
    // SAFETY: `now` is valid stack storage.
    if unsafe { libc::time(&mut now) } == -1 {
        return None;
    }
    let mut tm = mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: `now` is initialized and `tm` points to valid stack storage.
    let ptr = unsafe { libc::localtime_r(&now, tm.as_mut_ptr()) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `localtime_r` returned non-null, initializing `tm`.
    let tm = unsafe { tm.assume_init() };
    Some(format!(
        "{:02}:{:02}",
        tm.tm_hour.clamp(0, 23),
        tm.tm_min.clamp(0, 59)
    ))
}

/// Return available unprivileged free bytes on the filesystem containing `path`
/// (for example `/mnt/us`), or `0` if `statvfs` fails.
pub fn filesystem_free_bytes(path: &Path) -> u64 {
    let Ok(cpath) = CString::new(path.as_os_str().as_bytes()) else {
        return 0;
    };
    let mut stat = mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `cpath` is NUL-terminated and `stat` is valid stack storage.
    if unsafe { libc::statvfs(cpath.as_ptr(), stat.as_mut_ptr()) } == 0 {
        // SAFETY: `statvfs` succeeded and initialized all fields.
        let stat = unsafe { stat.assume_init() };
        (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64)
    } else {
        0
    }
}

/// Execute a device helper command (such as `lipc-get-prop`) with a hard wall
/// deadline, cooperative cancellation check, non-blocking stdout draining, and
/// guaranteed child termination on timeout or cancellation.
pub fn bounded_command(
    program: &str,
    args: &[&str],
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> io::Result<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("bounded command missing stdout pipe"))?;
    let fd = stdout.as_raw_fd();
    // SAFETY: owned pipe fd; O_NONBLOCK prevents inherited writers from
    // blocking past the deadline after child exit.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        let err = io::Error::last_os_error();
        let _ = child.kill();
        let _ = child.wait();
        return Err(err);
    }

    let deadline = Instant::now() + timeout;
    let mut output = Vec::new();
    let mut buf = [0u8; 1024];

    loop {
        if cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                format!("{program} cancelled"),
            ));
        }

        // Drain whatever is currently readable without blocking.
        loop {
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let take = n.min(MAX_COMMAND_OUTPUT_BYTES.saturating_sub(output.len()));
                    output.extend_from_slice(&buf[..take]);
                    if output.len() >= MAX_COMMAND_OUTPUT_BYTES {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(e);
                }
            }
        }

        if let Some(status) = child.try_wait()? {
            // One final non-blocking drain after child exit.
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let take = n.min(MAX_COMMAND_OUTPUT_BYTES.saturating_sub(output.len()));
                        output.extend_from_slice(&buf[..take]);
                        if output.len() >= MAX_COMMAND_OUTPUT_BYTES {
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            if !status.success() {
                return Err(io::Error::other(format!("{program} exited with {status}")));
            }
            return String::from_utf8(output)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));
        }

        let now = Instant::now();
        if now >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{program} timed out"),
            ));
        }
        let wait_ms = (deadline - now)
            .min(Duration::from_millis(25))
            .as_millis()
            .clamp(1, i32::MAX as u128) as i32;
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` points to valid stack storage.
        let _ = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
    }
}

/// Abort every established outbound TCP socket owned by the current process
/// before Kindle suspend so lingering sockets cannot stall sleep or leak work.
/// Listening sockets, accepted sockets sharing a local listener endpoint, UNIX
/// domain sockets, and non-TCP descriptors are left untouched.
pub fn abort_own_outbound_tcp() -> io::Result<usize> {
    let descriptors: Vec<i32> = std::fs::read_dir("/proc/self/fd")?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect();
    abort_tcp_descriptors(descriptors)
}

/// Inspect a snapshot of file descriptors in the current process and call
/// `shutdown(SHUT_RDWR)` on each unique established outbound TCP socket.
pub fn abort_tcp_descriptors(descriptors: Vec<i32>) -> io::Result<usize> {
    fn sock_int(fd: i32, option: i32) -> Option<i32> {
        let mut value = 0i32;
        let mut length = mem::size_of::<i32>() as libc::socklen_t;
        // SAFETY: `value` and `length` match `SO_*` integer socket options.
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                option,
                &mut value as *mut _ as *mut libc::c_void,
                &mut length,
            )
        };
        (rc == 0).then_some(value)
    }

    fn endpoint(fd: i32, peer: bool) -> Option<(i32, u16)> {
        // SAFETY: zeroed `sockaddr_storage` is valid initial memory.
        let mut address: libc::sockaddr_storage = unsafe { mem::zeroed() };
        let mut length = mem::size_of_val(&address) as libc::socklen_t;
        let ptr = &mut address as *mut _ as *mut libc::sockaddr;
        // SAFETY: `address` and `length` point to owned stack storage.
        let rc = unsafe {
            if peer {
                libc::getpeername(fd, ptr, &mut length)
            } else {
                libc::getsockname(fd, ptr, &mut length)
            }
        };
        if rc != 0 {
            return None;
        }
        match i32::from(address.ss_family) {
            libc::AF_INET if (length as usize) >= mem::size_of::<libc::sockaddr_in>() => {
                // SAFETY: family and size verified for `sockaddr_in`.
                let v = unsafe { &*(&address as *const _ as *const libc::sockaddr_in) };
                Some((libc::AF_INET, u16::from_be(v.sin_port)))
            }
            libc::AF_INET6 if (length as usize) >= mem::size_of::<libc::sockaddr_in6>() => {
                // SAFETY: family and size verified for `sockaddr_in6`.
                let v = unsafe { &*(&address as *const _ as *const libc::sockaddr_in6) };
                Some((libc::AF_INET6, u16::from_be(v.sin6_port)))
            }
            _ => None,
        }
    }

    let mut sockets = Vec::new();
    let mut identities = HashSet::new();
    for descriptor in descriptors {
        // SAFETY: duplicate pins the underlying file description against races.
        let dup = unsafe { libc::fcntl(descriptor, libc::F_DUPFD_CLOEXEC, 0) };
        if dup < 0 {
            continue;
        }
        // SAFETY: `dup` is a freshly duplicated owned file descriptor.
        let dup = unsafe { OwnedFd::from_raw_fd(dup) };
        let fd = dup.as_raw_fd();
        if sock_int(fd, libc::SO_TYPE) != Some(libc::SOCK_STREAM)
            || sock_int(fd, libc::SO_PROTOCOL) != Some(libc::IPPROTO_TCP)
        {
            continue;
        }
        let mut st = mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: `st` is valid stack storage.
        if unsafe { libc::fstat(fd, st.as_mut_ptr()) } != 0 {
            continue;
        }
        // SAFETY: `fstat` succeeded.
        let st = unsafe { st.assume_init() };
        if !identities.insert((st.st_dev as u64, st.st_ino as u64)) {
            continue;
        }
        let Some(local) = endpoint(fd, false) else {
            continue;
        };
        let Some(listening) = sock_int(fd, libc::SO_ACCEPTCONN) else {
            continue;
        };
        sockets.push((dup, local, listening != 0));
    }

    let listeners: HashSet<_> = sockets
        .iter()
        .filter(|(_, _, listening)| *listening)
        .map(|(_, local, _)| *local)
        .collect();

    let mut aborted = 0usize;
    for (socket, local, listening) in &sockets {
        if *listening || listeners.contains(local) || endpoint(socket.as_raw_fd(), true).is_none() {
            continue;
        }
        // SAFETY: verified established outbound TCP socket duplicate.
        if unsafe { libc::shutdown(socket.as_raw_fd(), libc::SHUT_RDWR) } == 0 {
            aborted += 1;
        }
    }
    Ok(aborted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[test]
    fn clock_and_free_bytes_return_valid_values() {
        let hhmm = format_local_hhmm().expect("localtime_r should succeed");
        assert_eq!(hhmm.len(), 5);
        assert_eq!(&hhmm[2..3], ":");
        assert!(filesystem_free_bytes(Path::new("/")) > 0);
        assert_eq!(filesystem_free_bytes(Path::new("/nonexistent-kindle-path")), 0);
    }

    #[test]
    fn bounded_command_handles_success_timeout_and_cancel() {
        let out = bounded_command("sh", &["-c", "printf ok"], Duration::from_secs(2), || false)
            .expect("simple command succeeds");
        assert_eq!(out, "ok");

        let timed_out = bounded_command(
            "sh",
            &["-c", "sleep 5"],
            Duration::from_millis(60),
            || false,
        );
        assert_eq!(timed_out.unwrap_err().kind(), io::ErrorKind::TimedOut);

        let cancel = Arc::new(AtomicBool::new(true));
        let c = cancel.clone();
        let interrupted = bounded_command("sh", &["-c", "sleep 5"], Duration::from_secs(2), move || {
            c.load(Ordering::Relaxed)
        });
        assert_eq!(interrupted.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn abort_tcp_descriptors_shuts_down_outbound_client_and_spares_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).expect("connect loopback client");
        let (accepted, _) = listener.accept().expect("accept loopback server side");

        let count = abort_tcp_descriptors(vec![
            listener.as_raw_fd(),
            accepted.as_raw_fd(),
            client.as_raw_fd(),
            client.as_raw_fd(), // duplicate fd must be counted once
        ])
        .expect("abort_tcp_descriptors");
        assert_eq!(count, 1);

        // Listener must remain usable after aborting outbound sockets.
        let _second = TcpStream::connect(addr).expect("listener remains open");
        let _ = listener.accept().expect("listener accepts new connection");
    }
}
