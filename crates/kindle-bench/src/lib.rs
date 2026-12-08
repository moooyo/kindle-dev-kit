//! Unified cold-start & page-turn benchmark observer primitives for Kindle apps.
//!
//! Tracks the two core Kindle performance metrics without adding any external
//! dependencies (`std` only):
//! 1. **Cold-start first-screen time**: from launch monotonic timestamp to the
//!    qualifying first real content frame (render, EPDC submit, and driver
//!    completion).
//! 2. **Reader page-turn latency**: from turn trigger monotonic timestamp to
//!    the next page's stable display, flagging full-refresh turns separately so
//!    full-screen flashes can be excluded from non-flashing page-turn averages.

use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Single recorded reader page-turn sample.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnSample {
    pub mode: String,
    pub turn_index: usize,
    pub is_full_refresh: bool,
    pub is_direct_gray: bool,
    pub waveform: String,
    pub render_ms: f64,
    pub submit_ms: f64,
    pub complete_ms: f64,
}

/// Summary report for a cold-start + page-turn benchmark run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PerfReport {
    pub after_install_ms: f64,
    pub after_app_new_ms: f64,
    pub after_window_new_ms: f64,
    pub after_stage1_fonts_ms: f64,
    pub using_startup_subsets: bool,
    pub first_screen_render_ms: Option<f64>,
    pub first_screen_submit_ms: Option<f64>,
    pub first_screen_complete_ms: Option<f64>,
    pub turns: Vec<TurnSample>,
}

impl PerfReport {
    /// Non-flashing page-turn completion times in milliseconds (excluding full
    /// refreshes per Kindle performance timing rules).
    pub fn non_flashing_turn_complete_ms(&self) -> Vec<f64> {
        self.turns
            .iter()
            .filter(|turn| !turn.is_full_refresh)
            .map(|turn| turn.complete_ms)
            .collect()
    }

    /// Mean completion latency of non-flashing page turns, if any were recorded.
    pub fn mean_non_flashing_turn_complete_ms(&self) -> Option<f64> {
        let samples = self.non_flashing_turn_complete_ms();
        if samples.is_empty() {
            return None;
        }
        Some(samples.iter().sum::<f64>() / samples.len() as f64)
    }

    /// Render the report as a standalone JSON string without pulling in `serde`.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\n");
        out.push_str(&format!(
            "  \"after_install_ms\": {:.3},\n",
            self.after_install_ms
        ));
        out.push_str(&format!(
            "  \"after_app_new_ms\": {:.3},\n",
            self.after_app_new_ms
        ));
        out.push_str(&format!(
            "  \"after_window_new_ms\": {:.3},\n",
            self.after_window_new_ms
        ));
        out.push_str(&format!(
            "  \"after_stage1_fonts_ms\": {:.3},\n",
            self.after_stage1_fonts_ms
        ));
        out.push_str(&format!(
            "  \"using_startup_subsets\": {},\n",
            self.using_startup_subsets
        ));
        out.push_str(&format!(
            "  \"first_screen_render_ms\": {},\n",
            opt_f64_json(self.first_screen_render_ms)
        ));
        out.push_str(&format!(
            "  \"first_screen_submit_ms\": {},\n",
            opt_f64_json(self.first_screen_submit_ms)
        ));
        out.push_str(&format!(
            "  \"first_screen_complete_ms\": {},\n",
            opt_f64_json(self.first_screen_complete_ms)
        ));
        out.push_str("  \"turns\": [");
        for (idx, turn) in self.turns.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "\n    {{\"mode\": {}, \"turn_index\": {}, \"is_full_refresh\": {}, \"is_direct_gray\": {}, \"waveform\": {}, \"render_ms\": {:.3}, \"submit_ms\": {:.3}, \"complete_ms\": {:.3}}}",
                json_string(&turn.mode),
                turn.turn_index,
                turn.is_full_refresh,
                turn.is_direct_gray,
                json_string(&turn.waveform),
                turn.render_ms,
                turn.submit_ms,
                turn.complete_ms,
            ));
        }
        if !self.turns.is_empty() {
            out.push_str("\n  ");
        }
        out.push_str("]\n}\n");
        out
    }
}

fn opt_f64_json(val: Option<f64>) -> String {
    match val {
        Some(v) => format!("{v:.3}"),
        None => String::from("null"),
    }
}

fn json_string(value: &str) -> String {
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

/// Platform-neutral frame submission event consumed by [`BenchState`].
#[derive(Clone, Debug)]
pub struct BenchFrameSubmission {
    pub sequence: u64,
    pub rendered_monotonic_ns: u64,
    pub submitted_monotonic_ns: u64,
    pub update_marker: u32,
    pub is_initial_fill: bool,
    pub is_full_refresh: bool,
    pub is_direct_gray: bool,
    pub flashing: bool,
    pub waveform: String,
}

/// Platform-neutral frame completion event consumed by [`BenchState`].
#[derive(Clone, Copy, Debug)]
pub struct BenchFrameCompletion {
    pub sequence: u64,
    pub update_marker: u32,
    pub completed_monotonic_ns: u64,
}

/// Mutable state machine tracking cold-start first screen and queued page turns.
pub struct BenchState {
    launch_ns: u64,
    first_seq: Option<u64>,
    first_done: bool,
    pending_turn: Option<(String, usize, u64)>,
    active_turn: Option<(u64, u64, TurnSample)>,
    report: PerfReport,
}

impl BenchState {
    pub fn new(launch_ns: u64, initial_report: PerfReport) -> Self {
        Self {
            launch_ns,
            first_seq: None,
            first_done: false,
            pending_turn: None,
            active_turn: None,
            report: initial_report,
        }
    }

    /// Arm the observer for the next page turn triggered at `trigger_monotonic_ns`.
    pub fn begin_turn(
        &mut self,
        mode: impl Into<String>,
        turn_index: usize,
        trigger_monotonic_ns: u64,
    ) {
        self.pending_turn = Some((mode.into(), turn_index, trigger_monotonic_ns));
    }

    pub fn on_submitted(&mut self, ev: &BenchFrameSubmission) {
        if self.first_seq.is_none() {
            self.first_seq = Some(ev.sequence);
            self.report.first_screen_render_ms =
                Some(ev.rendered_monotonic_ns.saturating_sub(self.launch_ns) as f64 / 1_000_000.0);
            self.report.first_screen_submit_ms = Some(
                ev.submitted_monotonic_ns.saturating_sub(self.launch_ns) as f64 / 1_000_000.0,
            );
            return;
        }
        if let Some((mode, turn_index, trigger_ns)) = self.pending_turn.take() {
            let sample = TurnSample {
                mode,
                turn_index,
                is_full_refresh: ev.is_full_refresh || ev.flashing,
                is_direct_gray: ev.is_direct_gray,
                waveform: ev.waveform.clone(),
                render_ms: ev.rendered_monotonic_ns.saturating_sub(trigger_ns) as f64 / 1_000_000.0,
                submit_ms: ev.submitted_monotonic_ns.saturating_sub(trigger_ns) as f64
                    / 1_000_000.0,
                complete_ms: 0.0,
            };
            self.active_turn = Some((ev.sequence, trigger_ns, sample));
        }
    }

    pub fn on_completed(&mut self, ev: BenchFrameCompletion) {
        if self.first_seq == Some(ev.sequence) && !self.first_done {
            self.report.first_screen_complete_ms = Some(
                ev.completed_monotonic_ns.saturating_sub(self.launch_ns) as f64 / 1_000_000.0,
            );
            self.first_done = true;
            return;
        }
        if let Some((seq, trigger_ns, mut sample)) = self.active_turn.take() {
            if seq == ev.sequence {
                sample.complete_ms =
                    ev.completed_monotonic_ns.saturating_sub(trigger_ns) as f64 / 1_000_000.0;
                self.report.turns.push(sample);
            } else {
                self.active_turn = Some((seq, trigger_ns, sample));
            }
        }
    }

    pub fn first_screen_done(&self) -> bool {
        self.first_done
    }

    pub fn report(&self) -> &PerfReport {
        &self.report
    }

    pub fn snapshot_report(&self) -> PerfReport {
        self.report.clone()
    }
}

/// Thread-safe handle shared between the benchmark driver and frame observer.
#[derive(Clone)]
pub struct BenchObserverHandle(Arc<Mutex<BenchState>>);

impl BenchObserverHandle {
    pub fn new(launch_ns: u64, initial_report: PerfReport) -> Self {
        Self(Arc::new(Mutex::new(BenchState::new(
            launch_ns,
            initial_report,
        ))))
    }

    pub fn begin_turn(
        &self,
        mode: impl Into<String>,
        turn_index: usize,
        trigger_monotonic_ns: u64,
    ) {
        if let Ok(mut guard) = self.0.lock() {
            guard.begin_turn(mode, turn_index, trigger_monotonic_ns);
        }
    }

    pub fn first_screen_done(&self) -> bool {
        self.0
            .lock()
            .map(|guard| guard.first_screen_done())
            .unwrap_or(false)
    }

    pub fn snapshot_report(&self) -> PerfReport {
        self.0
            .lock()
            .map(|guard| guard.snapshot_report())
            .unwrap_or_default()
    }
}

/// Zero-dependency frame observer recording exact cold-start first-screen and
/// page-turn timings into a shared [`BenchObserverHandle`].
pub struct ExactBenchObserver(BenchObserverHandle);

impl ExactBenchObserver {
    pub fn new(handle: BenchObserverHandle) -> Self {
        Self(handle)
    }

    pub fn handle(&self) -> &BenchObserverHandle {
        &self.0
    }

    pub fn on_frame_submitted(&mut self, ev: &BenchFrameSubmission) {
        if let Ok(mut state) = self.0.0.lock() {
            state.on_submitted(ev);
        }
    }

    pub fn on_frame_completed(&mut self, ev: BenchFrameCompletion) {
        if let Ok(mut state) = self.0.0.lock() {
            state.on_completed(ev);
        }
    }
}

/// Compute the linearly interpolated `pct`-th percentile (`0.0..=100.0`) of
/// `samples` in milliseconds.
///
/// Non-finite entries (`NaN`, `±inf`) are ignored. Returns `None` when no
/// finite samples exist or `pct` is `NaN`.
pub fn percentile_ms(samples: &[f64], pct: f64) -> Option<f64> {
    if pct.is_nan() {
        return None;
    }
    let mut finite: Vec<f64> = samples.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.is_empty() {
        return None;
    }
    finite.sort_by(f64::total_cmp);
    if finite.len() == 1 {
        return Some(finite[0]);
    }
    let p = pct.clamp(0.0, 100.0);
    let rank = (p / 100.0) * ((finite.len() - 1) as f64);
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    if lo == hi {
        Some(finite[lo])
    } else {
        let frac = rank - (lo as f64);
        Some(finite[lo] + (finite[hi] - finite[lo]) * frac)
    }
}

/// Cache outcome for a single sequential page turn in a continuous-turn benchmark.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TurnCacheStatus {
    /// Page was served from an in-memory prefetch or layout cache hit.
    WarmHit,
    /// Page had to be decoded, paginated, or rasterized synchronously on miss.
    ColdMiss,
}

impl TurnCacheStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WarmHit => "warm_hit",
            Self::ColdMiss => "cold_miss",
        }
    }
}

/// Outcome returned by one turn invocation inside [`measure_continuous_turns`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ContinuousTurnOutcome {
    pub cache_status: TurnCacheStatus,
    pub is_full_refresh: bool,
}

impl ContinuousTurnOutcome {
    pub const fn warm() -> Self {
        Self {
            cache_status: TurnCacheStatus::WarmHit,
            is_full_refresh: false,
        }
    }

    pub const fn cold() -> Self {
        Self {
            cache_status: TurnCacheStatus::ColdMiss,
            is_full_refresh: false,
        }
    }

    pub const fn warm_full_refresh() -> Self {
        Self {
            cache_status: TurnCacheStatus::WarmHit,
            is_full_refresh: true,
        }
    }

    pub const fn cold_full_refresh() -> Self {
        Self {
            cache_status: TurnCacheStatus::ColdMiss,
            is_full_refresh: true,
        }
    }
}

/// Single recorded sequential page turn in a [`ContinuousTurnReport`].
#[derive(Clone, Debug, PartialEq)]
pub struct ContinuousTurnSample {
    pub turn_index: usize,
    pub complete_ms: f64,
    pub cache_status: TurnCacheStatus,
    pub is_full_refresh: bool,
}

/// Standardized honest continuous page-turn benchmark summary across Kindle apps.
///
/// Enforces two methodological invariants:
/// 1. `prewarmed_before_bench` MUST be `false` (caches are reset before turn 0;
///    full-chapter or full-book prewarming prior to measurement is forbidden).
/// 2. Full-screen refresh flashes (`is_full_refresh == true`) are counted
///    separately and excluded from `p50_ms`, `p95_ms`, `max_ms`, and `mean_ms`
///    per Kindle performance timing rules.
#[derive(Clone, Debug, PartialEq)]
pub struct ContinuousTurnReport {
    pub label: String,
    pub prewarmed_before_bench: bool,
    pub total_turns: usize,
    pub non_flashing_turns: usize,
    pub full_refresh_turns: usize,
    pub warm_hit_count: usize,
    pub cold_miss_count: usize,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub max_ms: Option<f64>,
    pub mean_ms: Option<f64>,
    pub samples: Vec<ContinuousTurnSample>,
}

impl ContinuousTurnReport {
    /// Summarize recorded sequential turn samples into P50 / P95 / max / mean
    /// latency statistics and warm-hit vs cold-miss counters.
    pub fn from_samples(
        label: impl Into<String>,
        samples: Vec<ContinuousTurnSample>,
        prewarmed_before_bench: bool,
    ) -> Self {
        let total_turns = samples.len();
        let mut full_refresh_turns = 0usize;
        let mut warm_hit_count = 0usize;
        let mut cold_miss_count = 0usize;
        let mut non_flashing_ms: Vec<f64> = Vec::with_capacity(total_turns);

        for sample in &samples {
            match sample.cache_status {
                TurnCacheStatus::WarmHit => warm_hit_count += 1,
                TurnCacheStatus::ColdMiss => cold_miss_count += 1,
            }
            if sample.is_full_refresh {
                full_refresh_turns += 1;
            } else if sample.complete_ms.is_finite() {
                non_flashing_ms.push(sample.complete_ms);
            }
        }

        let non_flashing_turns = non_flashing_ms.len();
        let p50_ms = percentile_ms(&non_flashing_ms, 50.0);
        let p95_ms = percentile_ms(&non_flashing_ms, 95.0);
        let max_ms = percentile_ms(&non_flashing_ms, 100.0);
        let mean_ms = if non_flashing_ms.is_empty() {
            None
        } else {
            Some(non_flashing_ms.iter().sum::<f64>() / (non_flashing_ms.len() as f64))
        };

        Self {
            label: label.into(),
            prewarmed_before_bench,
            total_turns,
            non_flashing_turns,
            full_refresh_turns,
            warm_hit_count,
            cold_miss_count,
            p50_ms,
            p95_ms,
            max_ms,
            mean_ms,
            samples,
        }
    }

    /// Return `true` iff this run started from reset caches without forbidden
    /// pre-bench full-chapter/full-book prewarming.
    #[inline]
    pub const fn is_honest(&self) -> bool {
        !self.prewarmed_before_bench
    }

    /// Fraction of turns served from warm cache (`0.0..=1.0`), or `None` when empty.
    pub fn warm_hit_rate(&self) -> Option<f64> {
        if self.total_turns == 0 {
            None
        } else {
            Some((self.warm_hit_count as f64) / (self.total_turns as f64))
        }
    }

    /// Render the report as a standalone JSON string without pulling in `serde`.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\n");
        out.push_str(&format!("  \"label\": {},\n", json_string(&self.label)));
        out.push_str(&format!(
            "  \"prewarmed_before_bench\": {},\n",
            self.prewarmed_before_bench
        ));
        out.push_str(&format!("  \"total_turns\": {},\n", self.total_turns));
        out.push_str(&format!(
            "  \"non_flashing_turns\": {},\n",
            self.non_flashing_turns
        ));
        out.push_str(&format!(
            "  \"full_refresh_turns\": {},\n",
            self.full_refresh_turns
        ));
        out.push_str(&format!("  \"warm_hit_count\": {},\n", self.warm_hit_count));
        out.push_str(&format!("  \"cold_miss_count\": {},\n", self.cold_miss_count));
        out.push_str(&format!("  \"p50_ms\": {},\n", opt_f64_json(self.p50_ms)));
        out.push_str(&format!("  \"p95_ms\": {},\n", opt_f64_json(self.p95_ms)));
        out.push_str(&format!("  \"max_ms\": {},\n", opt_f64_json(self.max_ms)));
        out.push_str(&format!("  \"mean_ms\": {},\n", opt_f64_json(self.mean_ms)));
        out.push_str("  \"samples\": [");
        for (idx, sample) in self.samples.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "\n    {{\"turn_index\": {}, \"complete_ms\": {:.3}, \"cache_status\": {}, \"is_full_refresh\": {}}}",
                sample.turn_index,
                sample.complete_ms,
                json_string(sample.cache_status.as_str()),
                sample.is_full_refresh,
            ));
        }
        if !self.samples.is_empty() {
            out.push_str("\n  ");
        }
        out.push_str("]\n}\n");
        out
    }
}

/// Run an honest continuous page-turn benchmark over `turn_count` sequential
/// turns against mutable reader/cache `state`.
///
/// Always invokes `reset_caches(state)` immediately before turn 0 to clear any
/// page, chapter, or image decode caches—structurally preventing pre-bench
/// full-chapter or full-book prewarming—and tags the resulting
/// [`ContinuousTurnReport`] with `prewarmed_before_bench = false`.
pub fn measure_continuous_turns<S, R, F>(
    label: impl Into<String>,
    turn_count: usize,
    state: &mut S,
    mut reset_caches: R,
    mut run_turn: F,
) -> ContinuousTurnReport
where
    R: FnMut(&mut S),
    F: FnMut(&mut S, usize) -> ContinuousTurnOutcome,
{
    reset_caches(state);

    let mut samples = Vec::with_capacity(turn_count);
    for turn_index in 0..turn_count {
        let t0 = Instant::now();
        let outcome = run_turn(state, turn_index);
        let complete_ms = t0.elapsed().as_secs_f64() * 1_000.0;
        samples.push(ContinuousTurnSample {
            turn_index,
            complete_ms,
            cache_status: outcome.cache_status,
            is_full_refresh: outcome.is_full_refresh,
        });
    }

    ContinuousTurnReport::from_samples(label, samples, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_observer_records_via_shared_handle() {
        let handle = BenchObserverHandle::new(500_000_000, PerfReport::default());
        let mut observer = ExactBenchObserver::new(handle.clone());
        observer.on_frame_submitted(&BenchFrameSubmission {
            sequence: 1,
            rendered_monotonic_ns: 620_000_000,
            submitted_monotonic_ns: 625_000_000,
            update_marker: 1,
            is_initial_fill: true,
            is_full_refresh: true,
            is_direct_gray: false,
            flashing: true,
            waveform: "gc16".into(),
        });
        assert!(!handle.first_screen_done());
        observer.on_frame_completed(BenchFrameCompletion {
            sequence: 1,
            update_marker: 1,
            completed_monotonic_ns: 800_000_000,
        });
        assert!(handle.first_screen_done());

        handle.begin_turn("comic", 1, 1_000_000_000);
        observer.on_frame_submitted(&BenchFrameSubmission {
            sequence: 2,
            rendered_monotonic_ns: 1_015_000_000,
            submitted_monotonic_ns: 1_020_000_000,
            update_marker: 2,
            is_initial_fill: false,
            is_full_refresh: false,
            is_direct_gray: true,
            flashing: false,
            waveform: "gc16".into(),
        });
        observer.on_frame_completed(BenchFrameCompletion {
            sequence: 2,
            update_marker: 2,
            completed_monotonic_ns: 1_180_000_000,
        });

        let report = observer.handle().snapshot_report();
        assert_eq!(report.first_screen_complete_ms, Some(300.0));
        assert_eq!(report.mean_non_flashing_turn_complete_ms(), Some(180.0));
    }

    #[test]
    fn records_first_screen_and_excludes_full_refresh_from_turn_average() {
        let mut state = BenchState::new(1_000_000_000, PerfReport::default());
        state.on_submitted(&BenchFrameSubmission {
            sequence: 1,
            rendered_monotonic_ns: 1_250_000_000,
            submitted_monotonic_ns: 1_260_000_000,
            update_marker: 7,
            is_initial_fill: true,
            is_full_refresh: true,
            is_direct_gray: false,
            flashing: true,
            waveform: "gc16".into(),
        });
        assert!(!state.first_screen_done());
        state.on_completed(BenchFrameCompletion {
            sequence: 1,
            update_marker: 7,
            completed_monotonic_ns: 1_450_000_000,
        });
        assert!(state.first_screen_done());
        assert_eq!(state.report().first_screen_render_ms, Some(250.0));
        assert_eq!(state.report().first_screen_submit_ms, Some(260.0));
        assert_eq!(state.report().first_screen_complete_ms, Some(450.0));

        // Turn 1: fast non-flashing direct-gray turn.
        state.begin_turn("text", 1, 2_000_000_000);
        state.on_submitted(&BenchFrameSubmission {
            sequence: 2,
            rendered_monotonic_ns: 2_020_000_000,
            submitted_monotonic_ns: 2_025_000_000,
            update_marker: 8,
            is_initial_fill: false,
            is_full_refresh: false,
            is_direct_gray: true,
            flashing: false,
            waveform: "du".into(),
        });
        state.on_completed(BenchFrameCompletion {
            sequence: 2,
            update_marker: 8,
            completed_monotonic_ns: 2_120_000_000,
        });

        // Turn 2: periodic full-refresh flash (excluded from non-flashing mean).
        state.begin_turn("text", 2, 3_000_000_000);
        state.on_submitted(&BenchFrameSubmission {
            sequence: 3,
            rendered_monotonic_ns: 3_020_000_000,
            submitted_monotonic_ns: 3_030_000_000,
            update_marker: 9,
            is_initial_fill: false,
            is_full_refresh: true,
            is_direct_gray: true,
            flashing: true,
            waveform: "gc16".into(),
        });
        state.on_completed(BenchFrameCompletion {
            sequence: 3,
            update_marker: 9,
            completed_monotonic_ns: 3_550_000_000,
        });

        assert_eq!(state.report().turns.len(), 2);
        assert_eq!(state.report().non_flashing_turn_complete_ms(), vec![120.0]);
        assert_eq!(state.report().mean_non_flashing_turn_complete_ms(), Some(120.0));
        let json = state.report().to_json();
        assert!(json.contains("\"first_screen_complete_ms\": 450.000"));
        assert!(json.contains("\"waveform\": \"du\""));
    }

    #[test]
    fn percentile_ms_handles_empty_single_unsorted_and_bounds() {
        assert_eq!(percentile_ms(&[], 50.0), None);
        assert_eq!(percentile_ms(&[f64::NAN, f64::INFINITY], 50.0), None);
        assert_eq!(percentile_ms(&[42.0], f64::NAN), None);
        assert_eq!(percentile_ms(&[42.0], 95.0), Some(42.0));

        // Unsorted 10..=100 step 10 (10 elements).
        let vals = [70.0, 10.0, 100.0, 30.0, 50.0, 90.0, 20.0, 80.0, 40.0, 60.0];
        assert_eq!(percentile_ms(&vals, 0.0), Some(10.0));
        assert_eq!(percentile_ms(&vals, 50.0), Some(55.0));
        assert!((percentile_ms(&vals, 95.0).unwrap() - 95.5).abs() < 1e-9);
        assert_eq!(percentile_ms(&vals, 100.0), Some(100.0));
        // Out-of-range pct clamps cleanly to [0, 100].
        assert_eq!(percentile_ms(&vals, -10.0), Some(10.0));
        assert_eq!(percentile_ms(&vals, 150.0), Some(100.0));
    }

    #[test]
    fn continuous_turn_report_excludes_full_refresh_and_counts_warm_vs_cold() {
        let samples = vec![
            ContinuousTurnSample {
                turn_index: 0,
                complete_ms: 140.0,
                cache_status: TurnCacheStatus::ColdMiss,
                is_full_refresh: false,
            },
            ContinuousTurnSample {
                turn_index: 1,
                complete_ms: 80.0,
                cache_status: TurnCacheStatus::WarmHit,
                is_full_refresh: false,
            },
            ContinuousTurnSample {
                turn_index: 2,
                complete_ms: 90.0,
                cache_status: TurnCacheStatus::WarmHit,
                is_full_refresh: false,
            },
            ContinuousTurnSample {
                turn_index: 3,
                complete_ms: 520.0,
                cache_status: TurnCacheStatus::WarmHit,
                is_full_refresh: true,
            },
            ContinuousTurnSample {
                turn_index: 4,
                complete_ms: 100.0,
                cache_status: TurnCacheStatus::ColdMiss,
                is_full_refresh: false,
            },
        ];

        let report = ContinuousTurnReport::from_samples("reader-continuous", samples, false);
        assert!(report.is_honest());
        assert!(!report.prewarmed_before_bench);
        assert_eq!(report.total_turns, 5);
        assert_eq!(report.non_flashing_turns, 4);
        assert_eq!(report.full_refresh_turns, 1);
        assert_eq!(report.warm_hit_count, 3);
        assert_eq!(report.cold_miss_count, 2);
        assert!((report.warm_hit_rate().unwrap() - 0.6).abs() < 1e-9);
        // Non-flashing sorted: [80.0, 90.0, 100.0, 140.0]
        assert_eq!(report.p50_ms, Some(95.0));
        assert!((report.p95_ms.unwrap() - 134.0).abs() < 1e-9);
        assert_eq!(report.max_ms, Some(140.0));
        assert_eq!(report.mean_ms, Some(102.5));

        let json = report.to_json();
        assert!(json.contains("\"prewarmed_before_bench\": false"));
        assert!(json.contains("\"warm_hit_count\": 3"));
        assert!(json.contains("\"cold_miss_count\": 2"));
        assert!(json.contains("\"p50_ms\": 95.000"));
        assert!(json.contains("\"p95_ms\": 134.000"));
        assert!(json.contains("\"max_ms\": 140.000"));
    }

    #[test]
    fn measure_continuous_turns_resets_caches_and_tags_honest_report() {
        struct FakeReader {
            cached_pages: Vec<usize>,
            reset_called: bool,
        }

        let mut reader = FakeReader {
            cached_pages: vec![0, 1, 2, 3],
            reset_called: false,
        };

        let report = measure_continuous_turns(
            "comic-seq",
            4,
            &mut reader,
            |r| {
                r.cached_pages.clear();
                r.reset_called = true;
            },
            |r, turn_idx| {
                // First turn after cache reset must be a cold miss; subsequent
                // turns simulate steady-state +1 prefetch hits.
                if r.cached_pages.contains(&turn_idx) {
                    r.cached_pages.push(turn_idx + 1);
                    ContinuousTurnOutcome::warm()
                } else {
                    r.cached_pages.push(turn_idx + 1);
                    ContinuousTurnOutcome::cold()
                }
            },
        );

        assert!(reader.reset_called);
        assert!(!report.prewarmed_before_bench);
        assert!(report.is_honest());
        assert_eq!(report.total_turns, 4);
        assert_eq!(report.cold_miss_count, 1);
        assert_eq!(report.warm_hit_count, 3);
        assert!(report.p50_ms.is_some());
        assert!(report.p95_ms.is_some());
        assert!(report.max_ms.is_some());
    }
}
