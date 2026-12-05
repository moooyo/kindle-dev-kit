//! Opt-in monotonic startup stage markers for matched device measurements.
//!
//! Disabled ordinary launches perform no clock query or diagnostic I/O. Enable
//! with `KINDLE_STARTUP_TIMING=1` or `WEREAD_STARTUP_TIMING=1`.

use std::{
    io::Write,
    sync::OnceLock,
    time::Duration,
};

pub const STARTUP_DRAW_TRACE_POLICY: &str = "first-application-render-begin-v1";

static ENABLED: OnceLock<bool> = OnceLock::new();

fn enabled() -> bool {
    *ENABLED.get_or_init(|| {
        std::env::var("KINDLE_STARTUP_TIMING").ok().as_deref() == Some("1")
            || std::env::var("WEREAD_STARTUP_TIMING").ok().as_deref() == Some("1")
    })
}

/// Read `CLOCK_MONOTONIC` in nanoseconds for split render/submit/complete timing.
pub(crate) fn monotonic_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid writable `timespec`.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } != 0 {
        return 0;
    }
    (ts.tv_sec.max(0) as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(ts.tv_nsec.max(0) as u64)
}

/// Emit fixed stage names and a device-local monotonic timestamp when opted in.
pub fn mark(stage: &'static str) {
    if !enabled() {
        return;
    }
    let ns = monotonic_ns();
    let time = Duration::from_nanos(ns);
    let _ = writeln!(
        &mut std::io::stderr().lock(),
        "KINDLE_STARTUP {}.{:09} {stage}",
        time.as_secs(),
        time.subsec_nanos()
    );
}
