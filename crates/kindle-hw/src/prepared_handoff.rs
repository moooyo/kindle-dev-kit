//! One-shot monotonic handoff tracker bridging worker-prepared first frames to
//! first-screen qualification (`kindle-prepared-handoff-v1`).

use std::sync::Mutex;

/// One-shot monotonic handoff tracker bridging worker-prepared first frames to
/// first-screen qualification (`kindle-prepared-handoff-v1`).
#[derive(Default)]
pub struct PreparedHandoff {
    state: Mutex<HandoffState>,
}

#[derive(Clone, Copy, Default)]
enum HandoffState {
    #[default]
    Waiting,
    Invalid,
    Received(HandoffSample),
    Qualified(HandoffSample),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HandoffSample {
    pub prepared_monotonic_ns: u64,
    pub received_monotonic_ns: u64,
    pub receive_source: &'static str,
}

impl PreparedHandoff {
    pub fn observe(
        &self,
        prepared_monotonic_ns: Option<u64>,
        source: &'static str,
        clock: impl FnOnce() -> Option<u64>,
    ) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if !matches!(*state, HandoffState::Waiting) {
            return;
        }
        *state = HandoffState::Invalid;
        let Some(prepared) = prepared_monotonic_ns.filter(|&v| v > 0) else {
            return;
        };
        let Some(received) = clock().filter(|&v| v >= prepared) else {
            return;
        };
        let receive_source = match source {
            "maintenance_timer" => "maintenance_timer",
            "runtime_wakeup" => "runtime_wakeup",
            _ => return,
        };
        *state = HandoffState::Received(HandoffSample {
            prepared_monotonic_ns: prepared,
            received_monotonic_ns: received,
            receive_source,
        });
    }

    pub fn qualify(&self, rendered_monotonic_ns: Option<u64>) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if let HandoffState::Received(sample) = *state
            && rendered_monotonic_ns.is_some_and(|rendered| rendered >= sample.received_monotonic_ns)
        {
            *state = HandoffState::Qualified(sample);
        }
    }

    pub fn qualified_sample(&self) -> Option<HandoffSample> {
        let state = *self.state.lock().ok()?;
        match state {
            HandoffState::Qualified(sample) => Some(sample),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepared_handoff_qualifies_once_after_monotonic_render() {
        let handoff = PreparedHandoff::default();
        handoff.observe(Some(100), "runtime_wakeup", || Some(380));
        handoff.observe(Some(200), "maintenance_timer", || {
            panic!("duplicate observe must not sample clock")
        });
        handoff.qualify(Some(379));
        assert!(handoff.qualified_sample().is_none());
        handoff.qualify(Some(400));
        assert_eq!(
            handoff.qualified_sample(),
            Some(HandoffSample {
                prepared_monotonic_ns: 100,
                received_monotonic_ns: 380,
                receive_source: "runtime_wakeup",
            })
        );
    }

    #[test]
    fn prepared_handoff_rejects_invalid_source_or_non_monotonic_clock() {
        let bad_source = PreparedHandoff::default();
        bad_source.observe(Some(100), "unknown", || Some(200));
        bad_source.qualify(Some(300));
        assert!(bad_source.qualified_sample().is_none());

        let backward_clock = PreparedHandoff::default();
        backward_clock.observe(Some(200), "maintenance_timer", || Some(199));
        backward_clock.qualify(Some(300));
        assert!(backward_clock.qualified_sample().is_none());
    }
}
