//! Shared Kindle system status queries, bounded-timeout command execution,
//! and pre-sleep outbound TCP abort helpers (`libc` + `std` only).

use std::collections::HashSet;
use std::ffi::CString;
use std::io::{self, Read};
use std::mem;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const MAX_COMMAND_OUTPUT_BYTES: usize = 64 * 1024;

/// Configuration for [`bounded_command_with_options`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BoundedCommandOptions {
    /// Maximum stdout bytes accepted from the child process.
    pub max_output_bytes: usize,
    /// When `true`, exceeding `max_output_bytes` kills the child and returns
    /// `ErrorKind::InvalidData` instead of truncating.
    pub reject_on_overflow: bool,
    /// When `true`, places the child into its own process group (`setpgid(0, 0)`)
    /// and sends `SIGKILL` to the entire process group on timeout, cancellation,
    /// or output overflow so descendant processes are cleaned up too.
    pub kill_process_group: bool,
}

impl Default for BoundedCommandOptions {
    fn default() -> Self {
        Self {
            max_output_bytes: MAX_COMMAND_OUTPUT_BYTES,
            reject_on_overflow: false,
            kill_process_group: false,
        }
    }
}

/// Format the current local wall-clock time as `"HH:MM"` using `localtime_r`
/// without pulling in any external date/time crate.
pub fn format_local_hhmm() -> Option<String> {
    let mut now = 0;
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

/// Fallible `statvfs` query returning available unprivileged free bytes on the
/// filesystem containing `path` (for example `/mnt/us`).
pub fn filesystem_free_bytes_checked(path: &Path) -> io::Result<u64> {
    let cpath = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL byte"))?;
    let mut stat = mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `cpath` is NUL-terminated and `stat` is valid stack storage.
    if unsafe { libc::statvfs(cpath.as_ptr(), stat.as_mut_ptr()) } == 0 {
        // SAFETY: `statvfs` succeeded and initialized all fields.
        let stat = unsafe { stat.assume_init() };
        Ok((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Return available unprivileged free bytes on the filesystem containing `path`
/// (for example `/mnt/us`), or `0` if `statvfs` fails.
pub fn filesystem_free_bytes(path: &Path) -> u64 {
    filesystem_free_bytes_checked(path).unwrap_or(0)
}

fn retire_child(mut child: Child, kill_process_group: bool, grace: Duration) -> Option<Child> {
    if kill_process_group {
        let pid = child.id() as libc::pid_t;
        if pid > 0 {
            // SAFETY: child was spawned in its own process group (`pgid == pid`).
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let deadline = Instant::now() + grace;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) => {
                if Instant::now() >= deadline {
                    return Some(child);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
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
    bounded_command_with_options(
        program,
        args,
        timeout,
        BoundedCommandOptions::default(),
        cancelled,
    )
}

/// Execute a command with configurable output-ceiling rejection and optional
/// process-group descendant cleanup.
pub fn bounded_command_with_options(
    program: &str,
    args: &[&str],
    timeout: Duration,
    options: BoundedCommandOptions,
    cancelled: impl Fn() -> bool,
) -> io::Result<String> {
    let (res, _unreaped) =
        bounded_command_internal(program, args, timeout, options, cancelled);
    res
}

fn bounded_command_internal(
    program: &str,
    args: &[&str],
    timeout: Duration,
    options: BoundedCommandOptions,
    cancelled: impl Fn() -> bool,
) -> (io::Result<String>, Option<Child>) {
    if cancelled() {
        return (
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                format!("{program} cancelled"),
            )),
            None,
        );
    }
    if timeout.is_zero() {
        return (
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{program} timed out"),
            )),
            None,
        );
    }

    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if options.kill_process_group {
        // SAFETY: `setpgid` is async-signal-safe per POSIX.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (Err(e), None),
    };
    let child_pid = child.id() as libc::pid_t;
    let Some(mut stdout) = child.stdout.take() else {
        let rem = retire_child(child, options.kill_process_group, Duration::from_millis(50));
        return (
            Err(io::Error::other("bounded command missing stdout pipe")),
            rem,
        );
    };
    let fd = stdout.as_raw_fd();
    // SAFETY: owned pipe fd; O_NONBLOCK prevents inherited writers from
    // blocking past the deadline after child exit.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        let err = io::Error::last_os_error();
        let rem = retire_child(child, options.kill_process_group, Duration::from_millis(50));
        return (Err(err), rem);
    }

    let deadline = Instant::now() + timeout;
    let mut output = Vec::new();
    let mut buf = [0u8; 1024];
    let mut stdout_eof = false;

    struct DrainStatus {
        overflow: bool,
        eof: bool,
    }

    let drain = |stdout: &mut std::process::ChildStdout,
                 output: &mut Vec<u8>,
                 buf: &mut [u8; 1024]|
     -> io::Result<DrainStatus> {
        loop {
            match stdout.read(buf) {
                Ok(0) => {
                    return Ok(DrainStatus {
                        overflow: false,
                        eof: true,
                    });
                }
                Ok(n) => {
                    let remaining = options.max_output_bytes.saturating_sub(output.len());
                    if n > remaining && options.reject_on_overflow {
                        return Ok(DrainStatus {
                            overflow: true,
                            eof: false,
                        });
                    }
                    let take = n.min(remaining);
                    output.extend_from_slice(&buf[..take]);
                    if output.len() >= options.max_output_bytes && !options.reject_on_overflow {
                        return Ok(DrainStatus {
                            overflow: false,
                            eof: false,
                        });
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    return Ok(DrainStatus {
                        overflow: false,
                        eof: false,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    };

    loop {
        if cancelled() {
            let rem = retire_child(child, options.kill_process_group, Duration::from_millis(50));
            return (
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    format!("{program} cancelled"),
                )),
                rem,
            );
        }

        if !stdout_eof {
            match drain(&mut stdout, &mut output, &mut buf) {
                Ok(st) if st.overflow => {
                    let rem =
                        retire_child(child, options.kill_process_group, Duration::from_millis(50));
                    return (
                        Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "{program} output exceeded {} bytes",
                                options.max_output_bytes
                            ),
                        )),
                        rem,
                    );
                }
                Ok(st) => {
                    if st.eof {
                        stdout_eof = true;
                    }
                }
                Err(e) => {
                    let rem =
                        retire_child(child, options.kill_process_group, Duration::from_millis(50));
                    return (Err(e), rem);
                }
            }
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                if options.kill_process_group && child_pid > 0 {
                    // Kill any lingering descendants that inherited the stdout pipe.
                    unsafe {
                        libc::kill(-child_pid, libc::SIGKILL);
                    }
                }
                if !stdout_eof {
                    if let Ok(st) = drain(&mut stdout, &mut output, &mut buf) {
                        if st.overflow {
                            return (
                                Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    format!(
                                        "{program} output exceeded {} bytes",
                                        options.max_output_bytes
                                    ),
                                )),
                                None,
                            );
                        }
                    }
                }
                if !status.success() {
                    return (
                        Err(io::Error::other(format!("{program} exited with {status}"))),
                        None,
                    );
                }
                return (
                    String::from_utf8(output)
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
                    None,
                );
            }
            Ok(None) => {}
            Err(e) => {
                let rem =
                    retire_child(child, options.kill_process_group, Duration::from_millis(50));
                return (Err(e), rem);
            }
        }

        let now = Instant::now();
        if now >= deadline {
            let rem = retire_child(child, options.kill_process_group, Duration::from_millis(50));
            return (
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{program} timed out"),
                )),
                rem,
            );
        }
        let wait = (deadline - now).min(Duration::from_millis(25));
        if stdout_eof {
            // Avoid 100% CPU POLLHUP busy-spin when child closed stdout before exiting.
            std::thread::sleep(wait);
        } else {
            let wait_ms = wait.as_millis().clamp(1, i32::MAX as u128) as i32;
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to valid stack storage.
            let _ = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
        }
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

/// Read `CLOCK_MONOTONIC` in nanoseconds without external crates.
pub fn monotonic_nanos() -> io::Result<u64> {
    let mut ts = mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: `ts` points to valid stack storage.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, ts.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `clock_gettime` succeeded and initialized `ts`.
    let ts = unsafe { ts.assume_init() };
    if ts.tv_sec < 0 || ts.tv_nsec < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "negative CLOCK_MONOTONIC timestamp",
        ));
    }
    Ok((ts.tv_sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(ts.tv_nsec as u64))
}

/// Query the local IPv4 address selected by the kernel routing table for
/// `probe_target` using an unconnected-datagram UDP `connect` (no packet is
/// transmitted). Callers retain control over loopback/unspecified filtering and
/// fallback URL policy.
pub fn discover_local_ipv4(probe_target: SocketAddrV4) -> io::Result<Ipv4Addr> {
    let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect(SocketAddr::V4(probe_target))?;
    match socket.local_addr()? {
        SocketAddr::V4(addr) => Ok(*addr.ip()),
        SocketAddr::V6(_) => Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "UDP route probe did not bind an IPv4 address",
        )),
    }
}

/// Parsed fields from Linux `/proc/<pid>/stat` (fields 1, 3, 4, 5, 6, and 22).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcStatSummary {
    pub pid: i32,
    pub state: u8,
    pub ppid: i32,
    pub pgrp: i32,
    pub session: i32,
    pub start_ticks: u64,
}

/// Parse a Linux `/proc/<pid>/stat` byte buffer safely even when `comm`
/// contains spaces or parentheses (splits on the final `')'`).
pub fn parse_proc_stat_bytes(bytes: &[u8]) -> Option<ProcStatSummary> {
    let lparen = bytes.iter().position(|&b| b == b'(')?;
    let rparen = bytes.iter().rposition(|&b| b == b')')?;
    if lparen == 0 || rparen <= lparen {
        return None;
    }
    let pid_str = std::str::from_utf8(&bytes[..lparen]).ok()?.trim();
    let pid = pid_str.parse::<i32>().ok()?;
    let rest = std::str::from_utf8(bytes.get(rparen + 1..)?).ok()?;
    let mut fields = rest.split_ascii_whitespace();
    let state_field = fields.next()?;
    if state_field.len() != 1 {
        return None;
    }
    let state = state_field.as_bytes()[0];
    let ppid = fields.next()?.parse::<i32>().ok()?;
    let pgrp = fields.next()?.parse::<i32>().ok()?;
    let session = fields.next()?.parse::<i32>().ok()?;
    // After field 6 (`session`), field 22 (`starttime`) is 16 tokens later
    // (skipping fields 7..=21 = 15 tokens).
    let start_ticks = fields.nth(15)?.parse::<u64>().ok()?;
    Some(ProcStatSummary {
        pid,
        state,
        ppid,
        pgrp,
        session,
        start_ticks,
    })
}

/// Locate an executable system command by searching canonical Kindle system
/// directories (`/usr/bin`, `/bin`, `/usr/sbin`, `/sbin`) first and then `PATH`.
pub fn find_system_command(name: &str) -> Option<std::path::PathBuf> {
    if name.is_empty() {
        return None;
    }
    if name.contains('/') {
        let p = Path::new(name);
        return p.is_file().then(|| p.to_path_buf());
    }
    for dir in ["/usr/bin", "/bin", "/usr/sbin", "/sbin"] {
        let candidate = Path::new(dir).join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Bounded, pre-sleep-quiesceable subprocess runner backed by
/// [`crate::child_pool::ChildPermitPool`].
///
/// Caps concurrent system commands (such as `lipc-get-prop` / `lipc-set-prop`),
/// kills process groups on timeout or cancellation, and exposes [`Self::quiesce`]
/// so sleep entry can cleanly stop and drain in-flight subprocesses.
pub struct CommandPool {
    permits: crate::child_pool::ChildPermitPool,
    quiescing: std::sync::atomic::AtomicBool,
    retired: std::sync::Mutex<Vec<std::process::Child>>,
}

impl CommandPool {
    pub const fn new(max_children: u32) -> Self {
        Self {
            permits: crate::child_pool::ChildPermitPool::new(max_children),
            quiescing: std::sync::atomic::AtomicBool::new(false),
            retired: std::sync::Mutex::new(Vec::new()),
        }
    }

    pub fn active_count(&self) -> u32 {
        self.permits.active_count()
    }

    pub fn in_flight_count(&self) -> u32 {
        self.permits.in_flight_count()
    }

    /// Reap any previously retired children that have already exited.
    pub fn reap_retired(&self) -> usize {
        let mut guard = self.retired.lock().unwrap_or_else(|e| e.into_inner());
        let mut reaped = 0usize;
        let mut i = 0usize;
        while i < guard.len() {
            match guard[i].try_wait() {
                Ok(Some(_)) | Err(_) => {
                    guard.swap_remove(i);
                    self.permits.mark_retired_reaped();
                    reaped += 1;
                }
                Ok(None) => i += 1,
            }
        }
        reaped
    }

    /// Run a bounded command under a pool permit, respecting both `cancelled`
    /// and pool-wide [`Self::quiesce`].
    pub fn run<F>(
        &self,
        program: &str,
        args: &[&str],
        timeout: Duration,
        options: BoundedCommandOptions,
        cancelled: F,
    ) -> io::Result<String>
    where
        F: Fn() -> bool,
    {
        use std::sync::atomic::Ordering;
        self.reap_retired();
        if self.quiescing.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "command pool is quiescing",
            ));
        }
        if !self.permits.try_acquire() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "command pool capacity reached",
            ));
        }
        struct ActivePermitGuard<'a> {
            pool: &'a CommandPool,
            handled: bool,
        }
        impl Drop for ActivePermitGuard<'_> {
            fn drop(&mut self) {
                if !self.handled {
                    self.pool.permits.release_active_reaped();
                }
            }
        }
        let mut guard = ActivePermitGuard {
            pool: self,
            handled: false,
        };
        let (result, unreaped) = bounded_command_internal(program, args, timeout, options, || {
            self.quiescing.load(Ordering::Acquire) || cancelled()
        });
        if let Some(child) = unreaped {
            self.permits.mark_retired();
            let mut retired = self.retired.lock().unwrap_or_else(|e| e.into_inner());
            retired.push(child);
            guard.handled = true;
        } else {
            self.permits.release_active_reaped();
            guard.handled = true;
        }
        result
    }

    /// Signal all active commands to cancel and wait up to `timeout` for both
    /// active and retired children to drain before resuming normal admissions.
    pub fn quiesce(&self, timeout: Duration) -> bool {
        use std::sync::atomic::Ordering;
        self.quiescing.store(true, Ordering::Release);
        let deadline = Instant::now() + timeout;
        loop {
            self.reap_retired();
            if self.permits.is_quiescent() {
                self.quiescing.store(false, Ordering::Release);
                return true;
            }
            if Instant::now() >= deadline {
                self.quiescing.store(false, Ordering::Release);
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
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
        assert!(filesystem_free_bytes_checked(Path::new("/")).unwrap() > 0);
        assert_eq!(filesystem_free_bytes(Path::new("/nonexistent-kindle-path")), 0);
        assert!(filesystem_free_bytes_checked(Path::new("/nonexistent-kindle-path")).is_err());

        let t1 = monotonic_nanos().expect("CLOCK_MONOTONIC should succeed");
        let t2 = monotonic_nanos().expect("CLOCK_MONOTONIC should succeed");
        assert!(t2 >= t1);

        let lo = discover_local_ipv4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9))
            .expect("loopback route probe succeeds");
        assert_eq!(lo, Ipv4Addr::LOCALHOST);
    }

    #[test]
    fn parses_proc_stat_with_spaces_and_parentheses_in_comm() {
        let sample = b"4210 (my (weird) app) S 100 4210 100 0 -1 4194304 1 0 0 0 12 3 0 0 20 0 1 0 987654 1024 55\n";
        let parsed = parse_proc_stat_bytes(sample).expect("parse sample /proc/pid/stat");
        assert_eq!(
            parsed,
            ProcStatSummary {
                pid: 4210,
                state: b'S',
                ppid: 100,
                pgrp: 4210,
                session: 100,
                start_ticks: 987654,
            }
        );
        assert_eq!(parse_proc_stat_bytes(b"bad stat"), None);
    }

    #[test]
    fn bounded_command_handles_success_timeout_and_cancel() {
        let out = bounded_command("sh", &["-c", "printf ok"], Duration::from_secs(2), || false)
            .expect("simple command succeeds");
        assert_eq!(out, "ok");
        assert!(find_system_command("sh").is_some());
        assert!(find_system_command("__nonexistent_kindle_cmd__").is_none());

        let pool = CommandPool::new(2);
        let pooled = pool
            .run(
                "sh",
                &["-c", "printf pooled"],
                Duration::from_secs(2),
                BoundedCommandOptions::default(),
                || false,
            )
            .expect("pooled command succeeds");
        assert_eq!(pooled, "pooled");
        assert!(pool.quiesce(Duration::from_millis(100)));
        assert_eq!(pool.in_flight_count(), 0);

        let timed_out = bounded_command(
            "sh",
            &["-c", "sleep 5"],
            Duration::from_millis(60),
            || false,
        );
        assert_eq!(timed_out.unwrap_err().kind(), io::ErrorKind::TimedOut);

        let zero_timeout = bounded_command("sh", &["-c", "printf hi"], Duration::ZERO, || false);
        assert_eq!(zero_timeout.unwrap_err().kind(), io::ErrorKind::TimedOut);

        let closed_stdout = bounded_command(
            "sh",
            &["-c", "printf eof_ok; exec 1>&-; sleep 0.05"],
            Duration::from_secs(2),
            || false,
        )
        .expect("closed stdout before exit should not busy-spin");
        assert_eq!(closed_stdout, "eof_ok");

        let cancel = Arc::new(AtomicBool::new(true));
        let c = cancel.clone();
        let interrupted = bounded_command("sh", &["-c", "sleep 5"], Duration::from_secs(2), move || {
            c.load(Ordering::Relaxed)
        });
        assert_eq!(interrupted.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn bounded_command_with_options_rejects_overflow_and_kills_process_group() {
        let opts = BoundedCommandOptions {
            max_output_bytes: 8,
            reject_on_overflow: true,
            kill_process_group: true,
        };
        let err = bounded_command_with_options(
            "sh",
            &["-c", "printf '0123456789abcdef'"],
            Duration::from_secs(2),
            opts,
            || false,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        // Spawn a child + grandchild sleeper in an isolated process group,
        // time out, and verify the grandchild was terminated too.
        let pid_file = std::env::temp_dir().join(format!(
            "kindle-hw-pgid-{}.pid",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&pid_file);
        let script = format!("sleep 30 & echo $! > '{}' ; wait", pid_file.display());
        let timed = bounded_command_with_options(
            "sh",
            &["-c", &script],
            Duration::from_millis(120),
            opts,
            || false,
        );
        assert_eq!(timed.unwrap_err().kind(), io::ErrorKind::TimedOut);
        if let Ok(text) = std::fs::read_to_string(&pid_file) {
            if let Ok(gpid) = text.trim().parse::<libc::pid_t>() {
                // Give kernel a brief moment to reap the killed grandchild.
                std::thread::sleep(Duration::from_millis(30));
                let alive = unsafe { libc::kill(gpid, 0) } == 0;
                assert!(!alive, "grandchild pid {gpid} should have been killed");
            }
        }
        let _ = std::fs::remove_file(&pid_file);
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
