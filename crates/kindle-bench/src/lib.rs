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
}
