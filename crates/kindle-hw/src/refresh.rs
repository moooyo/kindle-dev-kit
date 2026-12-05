//! Unified Kindle EPDC refresh request types, waveforms, swipe animations,
//! and bounded pending-refresh queue.

use std::fmt;

pub const MAX_PENDING_REFRESHES: usize = 32;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RefreshWaveform {
    #[default]
    Auto,
    Gc16,
    Gl16,
    Reagl,
    Du,
    A2,
}

/// Animation direction in the application's logical screen coordinates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SwipeDirection {
    Left,
    Right,
    Up,
    Down,
}

impl SwipeDirection {
    pub fn rotated(self, degrees: u32) -> Self {
        let mut direction = self;
        for _ in 0..((degrees % 360) / 90) {
            direction = match direction {
                Self::Left => Self::Up,
                Self::Up => Self::Right,
                Self::Right => Self::Down,
                Self::Down => Self::Left,
            };
        }
        direction
    }

    pub const fn native_value(self) -> u32 {
        match self {
            Self::Down => 0,
            Self::Up => 1,
            Self::Left => 2,
            Self::Right => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PhysicalRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl PhysicalRect {
    pub fn union(self, other: Self) -> Self {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = (i64::from(self.x) + i64::from(self.width))
            .max(i64::from(other.x) + i64::from(other.width));
        let y1 = (i64::from(self.y) + i64::from(self.height))
            .max(i64::from(other.y) + i64::from(other.height));
        Self {
            x: x0,
            y: y0,
            width: (x1 - i64::from(x0)).clamp(0, i64::from(u32::MAX)) as u32,
            height: (y1 - i64::from(y0)).clamp(0, i64::from(u32::MAX)) as u32,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshArea {
    /// Dirty pixels from this frame. No dirty pixels means no update.
    Dirty,
    /// Entire physical panel.
    Full,
    /// Window physical coordinates before backend render rotation.
    Rect(PhysicalRect),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RefreshRequest {
    pub waveform: RefreshWaveform,
    pub flashing: bool,
    pub animation: Option<SwipeDirection>,
    pub area: RefreshArea,
}

impl RefreshRequest {
    pub const fn full() -> Self {
        Self {
            waveform: RefreshWaveform::Gc16,
            flashing: true,
            animation: None,
            area: RefreshArea::Full,
        }
    }

    pub const fn partial(waveform: RefreshWaveform) -> Self {
        Self {
            waveform,
            flashing: false,
            animation: None,
            area: RefreshArea::Dirty,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshError {
    EmptyRegion,
    EventLoopTerminated,
    QueuePoisoned,
    DisplaySuspended,
}

impl fmt::Display for RefreshError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::EmptyRegion => "refresh rectangle has no area",
            Self::EventLoopTerminated => "the Kindle event loop has terminated",
            Self::QueuePoisoned => "the refresh queue lock was poisoned",
            Self::DisplaySuspended => "the Kindle display is suspended",
        })
    }
}

impl std::error::Error for RefreshError {}

#[derive(Default, Debug)]
pub struct PendingRefresh {
    requests: Vec<RefreshRequest>,
    overflowed: bool,
    initial_full: bool,
}

impl PendingRefresh {
    pub fn push(&mut self, request: RefreshRequest) {
        self.initial_full = false;
        if self.overflowed {
            return;
        }
        if self.requests.len() == MAX_PENDING_REFRESHES {
            if request.waveform == RefreshWaveform::Du
                && !request.flashing
                && request.area == RefreshArea::Dirty
                && self.requests.iter().all(|pending| *pending == request)
            {
                // Identical bilevel DU requests share the next frame's dirty
                // pixels; keep the queue open for a later gray overlay or
                // explicit full refresh.
                self.requests.clear();
                self.requests.push(request);
            } else {
                self.requests.clear();
                self.requests.push(RefreshRequest::full());
                self.overflowed = true;
            }
        } else {
            self.requests.push(request);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.requests.is_empty()
    }

    pub fn requests_full_or_rect(&self) -> bool {
        self.requests
            .iter()
            .any(|request| !matches!(request.area, RefreshArea::Dirty))
    }

    /// Record whether this batch represents an unmodified initial full refresh
    /// (for first-frame signaling and startup DU gating).
    pub fn bind_initial_full(&mut self) -> bool {
        self.initial_full = !self.overflowed
            && !self.requests.is_empty()
            && self
                .requests
                .iter()
                .all(|request| *request == RefreshRequest::full());
        self.initial_full
    }

    pub fn is_initial_full(&self) -> bool {
        self.initial_full
    }

    /// Structural eligibility check for preserving non-flashing binary DU
    /// repaints. Callers separately verify binary pixels, Y4 state, and
    /// lifecycle requirements before issuing DU.
    pub fn is_nonflashing_du_repaint(&self) -> bool {
        !self.requests.is_empty()
            && self.requests.iter().all(|request| {
                request.waveform == RefreshWaveform::Du
                    && !request.flashing
                    && matches!(request.area, RefreshArea::Dirty | RefreshArea::Full)
            })
    }

    /// An explicit full-area update replaces the complete retained scene.
    pub fn requires_complete_frame(&self) -> bool {
        self.requests
            .iter()
            .any(|request| matches!(request.area, RefreshArea::Full))
    }

    pub fn requests(&self) -> &[RefreshRequest] {
        &self.requests
    }

    pub fn take(&mut self) -> Self {
        std::mem::take(self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResolvedRefresh {
    pub region: PhysicalRect,
    pub waveform: RefreshWaveform,
    pub flashing: bool,
    pub animation: Option<SwipeDirection>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_refresh_caps_mixed_overflow_to_full_and_coalesces_bilevel_du() {
        let mut du_queue = PendingRefresh::default();
        for _ in 0..=MAX_PENDING_REFRESHES {
            du_queue.push(RefreshRequest::partial(RefreshWaveform::Du));
        }
        assert!(du_queue.is_nonflashing_du_repaint());
        assert!(!du_queue.requires_complete_frame());
        assert_eq!(du_queue.requests().len(), 1);

        let mut mixed = PendingRefresh::default();
        for _ in 0..=MAX_PENDING_REFRESHES {
            mixed.push(RefreshRequest::partial(RefreshWaveform::Gl16));
        }
        assert_eq!(mixed.requests(), &[RefreshRequest::full()]);
        assert!(mixed.requests_full_or_rect());
        assert!(mixed.requires_complete_frame());
        assert!(!mixed.is_nonflashing_du_repaint());

        let mut initial = PendingRefresh::default();
        initial.push(RefreshRequest::full());
        assert!(initial.bind_initial_full());
        assert!(initial.is_initial_full());
        initial.push(RefreshRequest::partial(RefreshWaveform::Auto));
        assert!(!initial.is_initial_full());
    }

    #[test]
    fn swipe_direction_rotates_clockwise_by_90_degree_steps() {
        assert_eq!(SwipeDirection::Left.rotated(90), SwipeDirection::Up);
        assert_eq!(SwipeDirection::Left.rotated(180), SwipeDirection::Right);
        assert_eq!(SwipeDirection::Left.rotated(270), SwipeDirection::Down);
        assert_eq!(SwipeDirection::Left.rotated(360), SwipeDirection::Left);
    }
}
