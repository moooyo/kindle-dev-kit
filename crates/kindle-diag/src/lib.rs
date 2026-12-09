//! Zero-dependency bounded rolling diagnostics and opt-in JSONL stage tracing
//! designed for flash-constrained Kindle E-ink devices.
//!
//! Provides two independent primitives:
//! 1. [`RollingDiagLog`] + process-global [`configure`] / [`emit`] / [`diagnostic!`]
//!    — synchronous 1 MiB rolling log with 2 fixed backups (`.1`, `.2`), 8 KiB
//!    UTF-8-safe line truncation, and symlink/traversal rejection.
//! 2. [`StageTracer`] — opt-in, `AtomicBool`-gated JSONL stage/timing recorder
//!    with strict byte budget (8 MiB default), `create_new` private file
//!    creation, and guaranteed terminal status reporting without `serde`.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

pub const DEFAULT_MAX_LOG_BYTES: u64 = 1024 * 1024;
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 8 * 1024;
pub const DEFAULT_BACKUP_COUNT: usize = 2;
pub const DEFAULT_MAX_TRACE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_RECORD_BYTES: usize = 64 * 1024;
const TERMINAL_RESERVE_BYTES: u64 = 1024;
const TRUNCATED_SUFFIX: &str = " [truncated]";

static DIAGNOSTICS: OnceLock<Arc<Mutex<GlobalRegistry>>> = OnceLock::new();

/// Emit one diagnostic line through the process-global rolling sink (or stderr
/// before [`configure`] is called).
#[macro_export]
macro_rules! diagnostic {
    () => {
        $crate::emit(format_args!(""))
    };
    ($($argument:tt)+) => {
        $crate::emit(format_args!($($argument)+))
    };
}

/// Format `arguments` into a single newline-terminated UTF-8 line bounded to
/// `max_bytes` (appending `" [truncated]"` when clipped).
pub fn bounded_message(arguments: fmt::Arguments<'_>, max_bytes: usize) -> Vec<u8> {
    let raw = format!("{arguments}");
    let sanitized = raw.replace(['\r', '\n'], " ");
    let limit = max_bytes.max(TRUNCATED_SUFFIX.len() + 2);
    if sanitized.len() + 1 <= limit {
        let mut out = Vec::with_capacity(sanitized.len() + 1);
        out.extend_from_slice(sanitized.as_bytes());
        out.push(b'\n');
        return out;
    }
    let keep = limit - TRUNCATED_SUFFIX.len() - 1;
    let mut end = keep.min(sanitized.len());
    while end > 0 && !sanitized.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = Vec::with_capacity(end + TRUNCATED_SUFFIX.len() + 1);
    out.extend_from_slice(&sanitized.as_bytes()[..end]);
    out.extend_from_slice(TRUNCATED_SUFFIX.as_bytes());
    out.push(b'\n');
    out
}

fn validate_no_traversal(path: &Path) -> io::Result<()> {
    for component in path.components() {
        if matches!(component, Component::ParentDir) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Diagnostic path must not contain parent traversal",
            ));
        }
    }
    Ok(())
}

fn reject_symlink_or_non_regular(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "Diagnostic log target must be a regular non-symlink file",
                ));
            }
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Synchronous rolling log file with fixed backup count and byte cap.
pub struct RollingDiagLog {
    path: PathBuf,
    max_bytes: u64,
    backup_count: usize,
    file: Option<File>,
    written: u64,
}

impl RollingDiagLog {
    pub fn open(
        path: impl AsRef<Path>,
        max_bytes: u64,
        backup_count: usize,
    ) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        validate_no_traversal(&path)?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        reject_symlink_or_non_regular(&path)?;
        let (file, written) = open_append_regular(&path)?;
        Ok(Self {
            path,
            max_bytes: max_bytes.max(1024),
            backup_count,
            file: Some(file),
            written,
        })
    }

    pub fn append_bytes(&mut self, line: &[u8]) -> io::Result<()> {
        if self.written.saturating_add(line.len() as u64) > self.max_bytes && self.written > 0 {
            self.rotate()?;
        }
        let file = match self.file.as_mut() {
            Some(f) => f,
            None => {
                let (f, len) = open_append_regular(&self.path)?;
                self.written = len;
                self.file.insert(f)
            }
        };
        file.write_all(line)?;
        self.written = self.written.saturating_add(line.len() as u64);
        Ok(())
    }

    pub fn append(&mut self, arguments: fmt::Arguments<'_>) -> io::Result<()> {
        let line = bounded_message(arguments, DEFAULT_MAX_MESSAGE_BYTES);
        self.append_bytes(&line)
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file = None;
        if self.backup_count > 0 {
            let oldest = backup_path(&self.path, self.backup_count);
            let _ = fs::remove_file(&oldest);
            for idx in (1..self.backup_count).rev() {
                let src = backup_path(&self.path, idx);
                let dst = backup_path(&self.path, idx + 1);
                if src.exists() {
                    reject_symlink_or_non_regular(&src)?;
                    let _ = fs::rename(&src, &dst);
                }
            }
            if self.path.exists() {
                reject_symlink_or_non_regular(&self.path)?;
                fs::rename(&self.path, backup_path(&self.path, 1))?;
            }
        } else {
            let _ = fs::remove_file(&self.path);
        }
        let (file, len) = open_append_regular(&self.path)?;
        self.file = Some(file);
        self.written = len;
        Ok(())
    }
}

fn backup_path(base: &Path, index: usize) -> PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push(format!(".{index}"));
    PathBuf::from(os)
}

fn open_append_regular(path: &Path) -> io::Result<(File, u64)> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc_nofollow_cloexec());
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Opened diagnostic path is not a regular file",
        ));
    }
    Ok((file, meta.len()))
}

#[cfg(all(target_os = "linux", any(target_arch = "arm", target_arch = "aarch64")))]
const fn libc_nofollow_cloexec() -> i32 {
    0o100000 | 0o2000000 // O_NOFOLLOW | O_CLOEXEC on ARM/AArch64 Linux
}

#[cfg(all(target_os = "linux", not(any(target_arch = "arm", target_arch = "aarch64"))))]
const fn libc_nofollow_cloexec() -> i32 {
    0o400000 | 0o2000000 // O_NOFOLLOW | O_CLOEXEC on x86_64/other Linux
}

#[cfg(target_os = "macos")]
const fn libc_nofollow_cloexec() -> i32 {
    0x0100 | 0x1000000 // O_NOFOLLOW | O_CLOEXEC on macOS
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
const fn libc_nofollow_cloexec() -> i32 {
    0
}

enum GlobalOutput {
    Stderr,
    Rolling(RollingDiagLog),
    Disabled,
}

struct GlobalRegistry {
    generation: u64,
    output: GlobalOutput,
    warned: bool,
}

impl Default for GlobalRegistry {
    fn default() -> Self {
        Self {
            generation: 0,
            output: GlobalOutput::Stderr,
            warned: false,
        }
    }
}

/// Restores stderr output when dropped if no newer configuration replaced it.
#[must_use]
pub struct DiagnosticGuard {
    registry: Arc<Mutex<GlobalRegistry>>,
    generation: u64,
}

impl Drop for DiagnosticGuard {
    fn drop(&mut self) {
        let mut reg = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if reg.generation == self.generation {
            reg.output = GlobalOutput::Stderr;
        }
    }
}

fn global_registry() -> &'static Arc<Mutex<GlobalRegistry>> {
    DIAGNOSTICS.get_or_init(|| Arc::new(Mutex::new(GlobalRegistry::default())))
}

/// Configure the process-global rolling diagnostic sink.
pub fn configure(path: impl AsRef<Path>) -> io::Result<DiagnosticGuard> {
    configure_with(path, DEFAULT_MAX_LOG_BYTES, DEFAULT_BACKUP_COUNT)
}

pub fn configure_with(
    path: impl AsRef<Path>,
    max_bytes: u64,
    backup_count: usize,
) -> io::Result<DiagnosticGuard> {
    let reg = global_registry().clone();
    let mut state = reg
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.generation = state.generation.wrapping_add(1);
    let generation = state.generation;
    match RollingDiagLog::open(path, max_bytes, backup_count) {
        Ok(sink) => {
            state.output = GlobalOutput::Rolling(sink);
            state.warned = false;
            Ok(DiagnosticGuard {
                registry: reg.clone(),
                generation,
            })
        }
        Err(err) => {
            state.output = GlobalOutput::Disabled;
            Err(err)
        }
    }
}

pub fn emit(arguments: fmt::Arguments<'_>) {
    let reg = global_registry();
    let mut state = reg
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match &mut state.output {
        GlobalOutput::Stderr => {
            let mut stderr = io::stderr().lock();
            let _ = stderr.write_fmt(arguments);
            let _ = stderr.write_all(b"\n");
        }
        GlobalOutput::Disabled => {}
        GlobalOutput::Rolling(sink) => {
            if sink.append(arguments).is_err() {
                state.output = GlobalOutput::Disabled;
                state.warned = true;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Opt-in bounded JSONL stage tracer
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    Finished,
    BudgetExhausted,
    IoError,
}

impl StopReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::BudgetExhausted => "budget_exhausted",
            Self::IoError => "io_error",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TraceStatus {
    pub enabled: bool,
    pub records_written: u64,
    pub bytes_written: u64,
    pub dropped_records: u64,
    pub stopped: Option<StopReason>,
}

struct TraceSink {
    file: Option<File>,
    started: Instant,
    max_bytes: u64,
    bytes_written: u64,
    records_written: u64,
    dropped_records: u64,
    stopped: Option<StopReason>,
}

/// Opt-in, `AtomicBool`-gated bounded JSONL stage tracer.
/// When unconfigured or stopped, [`StageTracer::enabled`] is a single atomic
/// load with zero allocation or lock contention.
pub struct StageTracer {
    active: AtomicBool,
    next_op: AtomicU64,
    sink: Mutex<Option<TraceSink>>,
}

impl Default for StageTracer {
    fn default() -> Self {
        Self::new()
    }
}

impl StageTracer {
    pub const fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            next_op: AtomicU64::new(1),
            sink: Mutex::new(None),
        }
    }

    pub fn enabled(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Allocate a unique non-zero operation ID when tracing is enabled.
    pub fn next_operation_id(&self) -> Option<u64> {
        if !self.enabled() {
            return None;
        }
        Some(self.next_op.fetch_add(1, Ordering::Relaxed))
    }

    /// Configure once with a fresh private JSONL file (`create_new`).
    pub fn configure(&self, path: impl AsRef<Path>, max_bytes: u64) -> io::Result<()> {
        let path = path.as_ref();
        validate_no_traversal(path)?;
        let mut guard = self
            .sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_some() {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "StageTracer is already configured",
            ));
        }
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc_nofollow_cloexec());
        }
        let file = opts.open(path)?;
        *guard = Some(TraceSink {
            file: Some(file),
            started: Instant::now(),
            max_bytes: max_bytes.max(TERMINAL_RESERVE_BYTES * 2),
            bytes_written: 0,
            records_written: 0,
            dropped_records: 0,
            stopped: None,
        });
        self.active.store(true, Ordering::Release);
        Ok(())
    }

    /// Append a pre-formatted JSON object string (`json_payload`, e.g. `"{}"`)
    /// as a bounded JSONL record.
    pub fn record_json(
        &self,
        op_id: u64,
        component: &str,
        stage: &str,
        json_payload: &str,
    ) {
        if !self.enabled() {
            return;
        }
        let mut guard = self
            .sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(sink) = guard.as_mut() else {
            return;
        };
        if sink.stopped.is_some() {
            sink.dropped_records = sink.dropped_records.saturating_add(1);
            return;
        }
        let elapsed_ns = sink.started.elapsed().as_nanos() as u64;
        let line = format!(
            "{{\"schema\":1,\"elapsed_ns\":{elapsed_ns},\"op\":{op_id},\"component\":{},\"stage\":{},\"data\":{json_payload}}}\n",
            escape_json_string(component),
            escape_json_string(stage),
        );
        if line.len() > MAX_RECORD_BYTES {
            sink.dropped_records = sink.dropped_records.saturating_add(1);
            return;
        }
        let limit = sink.max_bytes.saturating_sub(TERMINAL_RESERVE_BYTES);
        if sink.bytes_written.saturating_add(line.len() as u64) > limit {
            sink.dropped_records = sink.dropped_records.saturating_add(1);
            self.stop_locked(sink, StopReason::BudgetExhausted);
            return;
        }
        if let Some(file) = sink.file.as_mut() {
            if file.write_all(line.as_bytes()).is_ok() {
                sink.bytes_written = sink.bytes_written.saturating_add(line.len() as u64);
                sink.records_written = sink.records_written.saturating_add(1);
            } else {
                self.stop_locked(sink, StopReason::IoError);
            }
        }
    }

    /// Close the trace sink cleanly with a terminal JSONL record.
    pub fn finish(&self) {
        let mut guard = self
            .sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(sink) = guard.as_mut()
            && sink.stopped.is_none()
        {
            self.stop_locked(sink, StopReason::Finished);
        }
    }

    pub fn status(&self) -> TraceStatus {
        let guard = self
            .sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.as_ref() {
            Some(sink) => TraceStatus {
                enabled: self.enabled(),
                records_written: sink.records_written,
                bytes_written: sink.bytes_written,
                dropped_records: sink.dropped_records,
                stopped: sink.stopped,
            },
            None => TraceStatus::default(),
        }
    }

    fn stop_locked(&self, sink: &mut TraceSink, reason: StopReason) {
        sink.stopped = Some(reason);
        self.active.store(false, Ordering::Release);
        if let Some(mut file) = sink.file.take() {
            let terminal = format!(
                "{{\"schema\":1,\"event\":\"trace_stopped\",\"reason\":\"{}\",\"records\":{},\"dropped\":{}}}\n",
                reason.as_str(),
                sink.records_written,
                sink.dropped_records,
            );
            let _ = file.write_all(terminal.as_bytes());
            let _ = file.flush();
        }
    }
}

fn escape_json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ---------------------------------------------------------------------------
// Crash breadcrumb (`last-crash.json`) & optional `log` crate bridge
// ---------------------------------------------------------------------------

/// Default filename written atomically inside `data_dir` when a panic occurs.
pub const LAST_CRASH_FILE: &str = "last-crash.json";

static ACTIVE_SCREEN: OnceLock<Mutex<String>> = OnceLock::new();
static PANIC_HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);

fn active_screen_slot() -> &'static Mutex<String> {
    ACTIVE_SCREEN.get_or_init(|| Mutex::new(String::from("startup")))
}

/// Update the active UI screen breadcrumb included in crash reports.
pub fn set_active_screen(label: &str) {
    let mut guard = active_screen_slot()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.clear();
    guard.push_str(label);
}

/// Read the currently recorded UI screen breadcrumb.
pub fn active_screen() -> String {
    active_screen_slot()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Read current process `VmRSS` in KiB from `/proc/self/status` on Linux.
pub fn current_vm_rss_kb() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                let num = rest.split_whitespace().next()?;
                return num.parse::<u64>().ok();
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Atomically persist a structured crash report JSON file into `data_dir/last-crash.json`.
pub fn write_crash_report(
    data_dir: &Path,
    app_name: &str,
    app_version: &str,
    git_sha: &str,
    location: &str,
    message: &str,
) -> io::Result<PathBuf> {
    validate_no_traversal(data_dir)?;
    fs::create_dir_all(data_dir)?;
    let target = data_dir.join(LAST_CRASH_FILE);
    reject_symlink_or_non_regular(&target)?;

    let screen = active_screen();
    let pid = std::process::id();
    let rss_field = match current_vm_rss_kb() {
        Some(kb) => kb.to_string(),
        None => "null".to_owned(),
    };
    let unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let payload = format!(
        "{{\"app\":{},\"version\":{},\"git_sha\":{},\"screen\":{},\"pid\":{},\"unix_secs\":{},\"vm_rss_kb\":{},\"location\":{},\"message\":{}}}\n",
        escape_json_string(app_name),
        escape_json_string(app_version),
        escape_json_string(git_sha),
        escape_json_string(&screen),
        pid,
        unix_secs,
        rss_field,
        escape_json_string(location),
        escape_json_string(message),
    );

    let tmp_path = data_dir.join(format!(".{LAST_CRASH_FILE}.tmp.{pid}"));
    let mut opts = OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc_nofollow_cloexec());
    }
    let mut file = opts.open(&tmp_path)?;
    file.write_all(payload.as_bytes())?;
    let _ = file.sync_data();
    drop(file);
    fs::rename(&tmp_path, &target)?;
    Ok(target)
}

/// Install a process-global panic hook (idempotent) that logs the panic to
/// [`emit`] and atomically persists `data_dir/last-crash.json` before
/// delegating to the prior hook (so `panic = "abort"` still leaves forensics).
pub fn install_panic_hook(
    data_dir: impl AsRef<Path>,
    app_name: impl Into<String>,
    app_version: impl Into<String>,
    git_sha: impl Into<String>,
) {
    if PANIC_HOOK_INSTALLED.swap(true, Ordering::AcqRel) {
        return;
    }
    let data_dir = data_dir.as_ref().to_path_buf();
    let app_name = app_name.into();
    let app_version = app_version.into();
    let git_sha = git_sha.into();
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| String::from("unknown"));
        let message = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            String::from("non-string panic payload")
        };
        emit(format_args!(
            "[PANIC] app={app_name} version={app_version} sha={git_sha} screen={} loc={location} msg={message}",
            active_screen()
        ));
        let _ = write_crash_report(&data_dir, &app_name, &app_version, &git_sha, &location, &message);
        prev(info);
    }));
}

#[cfg(feature = "log-bridge")]
struct RollingLogBridge {
    max_level: log::LevelFilter,
}

#[cfg(feature = "log-bridge")]
impl log::Log for RollingLogBridge {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= self.max_level
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            emit(format_args!(
                "[{}] {}: {}",
                record.level(),
                record.target(),
                record.args()
            ));
        }
    }

    fn flush(&self) {}
}

/// Register a `log::Log` bridge forwarding `log` crate records (`kindle-os`,
/// `reqwest`, `rustls`, app code) into the rolling diagnostic log. Safe to call
/// multiple times; subsequent calls are ignored once a logger is set.
#[cfg(feature = "log-bridge")]
pub fn install_log_bridge(max_level: log::LevelFilter) {
    let bridge = Box::leak(Box::new(RollingLogBridge { max_level }));
    if log::set_logger(bridge).is_ok() {
        log::set_max_level(max_level);
    }
}

/// One-call app diagnostics bootstrap: configures `<data_dir>/<app_name>.diag.log`,
/// installs the atomic `last-crash.json` panic hook, and (when `log-bridge` is
/// enabled) bridges `log::` records at `Info` level into the rolling log.
pub fn init_app_diagnostics(
    data_dir: impl AsRef<Path>,
    app_name: &str,
    app_version: &str,
    git_sha: &str,
) -> Option<DiagnosticGuard> {
    let data_dir = data_dir.as_ref();
    let log_path = data_dir.join(format!("{app_name}.diag.log"));
    let guard = configure(&log_path).ok();
    install_panic_hook(data_dir, app_name, app_version, git_sha);
    #[cfg(feature = "log-bridge")]
    install_log_bridge(log::LevelFilter::Info);
    guard
}

#[cfg(test)]
mod tests {
    use super::*;

    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> io::Result<Self> {
            let id = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kindle-diag-{prefix}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&dir)?;
            Ok(Self(dir))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn rolling_diag_log_rotates_backups_and_truncates_utf8_safely() -> io::Result<()> {
        let tmp = TempDir::new("rolling")?;
        let log_path = tmp.0.join("application.log");
        let mut log = RollingDiagLog::open(&log_path, 1024, 2)?;

        let big = "中".repeat(200); // 600 bytes
        log.append(format_args!("{big}"))?;
        log.append(format_args!("{big}"))?; // triggers rotation to .1
        log.append(format_args!("{big}"))?; // triggers rotation to .2

        assert!(log_path.is_file());
        assert!(backup_path(&log_path, 1).is_file());
        assert!(backup_path(&log_path, 2).is_file());

        let clipped = bounded_message(format_args!("{big}"), 32);
        let text = std::str::from_utf8(&clipped).expect("valid UTF-8 after truncation");
        assert!(text.ends_with(" [truncated]\n"));
        assert!(clipped.len() <= 32);
        Ok(())
    }

    #[test]
    fn stage_tracer_enforces_budget_and_emits_terminal_record() -> io::Result<()> {
        let tmp = TempDir::new("tracer")?;
        let trace_path = tmp.0.join("trace.jsonl");
        let tracer = StageTracer::new();
        assert!(!tracer.enabled());
        assert!(tracer.next_operation_id().is_none());

        tracer.configure(&trace_path, 2048)?;
        assert!(tracer.enabled());
        let op = tracer.next_operation_id().unwrap();
        assert_eq!(op, 1);

        for i in 0..40 {
            tracer.record_json(op, "reader", "turn", &format!("{{\"page\":{i}}}"));
        }
        let status = tracer.status();
        assert_eq!(status.stopped, Some(StopReason::BudgetExhausted));
        assert!(!tracer.enabled());
        assert!(status.records_written > 0);
        assert!(status.dropped_records > 0);

        let content = fs::read_to_string(&trace_path)?;
        assert!(content.contains("\"event\":\"trace_stopped\""));
        assert!(content.contains("\"reason\":\"budget_exhausted\""));
        Ok(())
    }

    #[test]
    fn crash_report_writes_atomic_json_with_screen_breadcrumb() -> io::Result<()> {
        let tmp = TempDir::new("crash")?;
        set_active_screen("reader:chapter-3");
        let path = write_crash_report(
            &tmp.0,
            "test-app",
            "0.2.0",
            "deadbeef",
            "src/main.rs:42:5",
            "boom \"quoted\"\nline2",
        )?;
        assert_eq!(path, tmp.0.join(LAST_CRASH_FILE));
        let text = fs::read_to_string(&path)?;
        assert!(text.contains("\"app\":\"test-app\""));
        assert!(text.contains("\"version\":\"0.2.0\""));
        assert!(text.contains("\"git_sha\":\"deadbeef\""));
        assert!(text.contains("\"screen\":\"reader:chapter-3\""));
        assert!(text.contains("\"location\":\"src/main.rs:42:5\""));
        assert!(text.contains("\"message\":\"boom \\\"quoted\\\"\\nline2\""));
        Ok(())
    }
}
