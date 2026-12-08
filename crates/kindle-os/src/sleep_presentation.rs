//! Completion tokens for application-owned sleep frames.

use std::{io, sync::Mutex};

#[derive(Clone, Copy, Default)]
struct State {
    requested: u64,
    completed: u64,
    cancelled_through: u64,
    terminated: bool,
}

#[derive(Default)]
pub struct SleepPresentationControl(Mutex<State>);

fn unavailable(message: &'static str) -> io::Error {
    io::Error::other(message)
}

fn checked(state: &State, token: u64) -> io::Result<()> {
    if state.terminated {
        return Err(unavailable("the Kindle event loop has terminated"));
    }
    if token == 0 || token > state.requested {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid sleep presentation token",
        ));
    }
    if token <= state.cancelled_through {
        return Err(unavailable("the sleep presentation was cancelled"));
    }
    Ok(())
}

impl SleepPresentationControl {
    fn lock(&self) -> io::Result<std::sync::MutexGuard<'_, State>> {
        self.0
            .lock()
            .map_err(|_| unavailable("the sleep presentation state was poisoned"))
    }

    pub fn request(&self) -> io::Result<u64> {
        let mut state = self.lock()?;
        if state.terminated {
            return Err(unavailable("the Kindle event loop has terminated"));
        }
        state.requested = state
            .requested
            .checked_add(1)
            .ok_or_else(|| unavailable("the sleep presentation sequence is exhausted"))?;
        Ok(state.requested)
    }

    pub fn pending(&self) -> io::Result<Option<u64>> {
        let state = self.lock()?;
        if state.terminated {
            return Err(unavailable("the Kindle event loop has terminated"));
        }
        Ok(
            (state.requested > state.completed && state.requested > state.cancelled_through)
                .then_some(state.requested),
        )
    }

    pub fn completed(&self, token: u64) -> io::Result<bool> {
        let state = self.lock()?;
        checked(&state, token)?;
        Ok(token <= state.completed)
    }

    /// Acknowledge the token captured before drawing once its checked full
    /// update has completed. Later requests still require another frame.
    pub fn acknowledge(&self, token: u64) -> io::Result<()> {
        let mut state = self.lock()?;
        checked(&state, token)?;
        state.completed = state.completed.max(token);
        Ok(())
    }

    pub fn cancel_pending(&self) -> io::Result<()> {
        let mut state = self.lock()?;
        if state.requested > state.completed {
            state.cancelled_through = state.requested;
        }
        Ok(())
    }

    pub fn terminate(&self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .terminated = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_completes_only_tokens_captured_before_draw() {
        let control = SleepPresentationControl::default();
        assert_eq!(control.pending().unwrap(), None);
        let first = control.request().unwrap();
        let captured = control.request().unwrap();
        assert!(!control.completed(first).unwrap());
        let later = control.request().unwrap();
        control.acknowledge(captured).unwrap();
        assert!(control.completed(first).unwrap());
        assert!(control.completed(captured).unwrap());
        assert!(!control.completed(later).unwrap());
        assert_eq!(control.pending().unwrap(), Some(later));
    }

    #[test]
    fn cancelled_tokens_cannot_be_acknowledged_and_termination_closes_control() {
        let control = SleepPresentationControl::default();
        let cancelled = control.request().unwrap();
        control.cancel_pending().unwrap();
        assert!(control.completed(cancelled).is_err());
        assert!(control.acknowledge(cancelled).is_err());
        let fresh = control.request().unwrap();
        control.acknowledge(fresh).unwrap();
        assert!(control.completed(fresh).unwrap());
        control.terminate();
        assert!(control.pending().is_err());
        assert!(control.request().is_err());
    }
}
