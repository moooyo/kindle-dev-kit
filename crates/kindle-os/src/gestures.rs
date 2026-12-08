//! Shared reader pointer-swipe pagination and tap-zone geometry helpers.
//!
//! Ordinary taps and stationary holds pass through unchanged to child widgets.
//! Once pointer movement exceeds `SWIPE_DISTANCE`, callers emit a child cancel
//! (`WindowEvent::PointerExited`) and suppress raw events until release.

use std::time::{Duration, Instant};

pub const SWIPE_DISTANCE: f32 = 33.0;
pub const MAX_SWIPE_DURATION: Duration = Duration::from_millis(900);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PaginationDecision {
    /// Cancel existing child press before forwarding any further input.
    pub cancel_children: bool,
    /// Suppress the associated raw pointer event after handling cancellation.
    pub consume: bool,
    /// Raw horizontal swipe delta: left swipe = `+1`, right swipe = `-1`.
    pub turn: Option<i32>,
}

#[derive(Clone, Copy, Debug)]
struct Press {
    x: f32,
    y: f32,
    at: Instant,
    captured: bool,
}

#[derive(Debug, Default)]
pub struct PointerPagination {
    press: Option<Press>,
}

impl PointerPagination {
    pub fn press(&mut self, x: f32, y: f32, now: Instant, enabled: bool) -> PaginationDecision {
        self.press = (enabled && x.is_finite() && y.is_finite()).then_some(Press {
            x,
            y,
            at: now,
            captured: false,
        });
        PaginationDecision::default()
    }

    pub fn move_to(&mut self, x: f32, y: f32, now: Instant, enabled: bool) -> PaginationDecision {
        if !enabled || !x.is_finite() || !y.is_finite() {
            return self.abort();
        }
        let Some(press) = self.press.as_mut() else {
            return PaginationDecision::default();
        };
        if now.checked_duration_since(press.at).is_none() {
            return self.abort();
        }
        let delta_x = (f64::from(x) - f64::from(press.x)).abs();
        let delta_y = (f64::from(y) - f64::from(press.y)).abs();
        let drag = delta_x >= f64::from(SWIPE_DISTANCE) || delta_y >= f64::from(SWIPE_DISTANCE);
        let cancel_children = drag && !press.captured;
        press.captured |= drag;
        PaginationDecision {
            cancel_children,
            consume: press.captured,
            turn: None,
        }
    }

    pub fn release(&mut self, x: f32, y: f32, now: Instant, enabled: bool) -> PaginationDecision {
        let Some(press) = self.press.take() else {
            return PaginationDecision::default();
        };
        if !enabled || !x.is_finite() || !y.is_finite() {
            return PaginationDecision {
                consume: press.captured,
                ..PaginationDecision::default()
            };
        }
        let Some(elapsed) = now.checked_duration_since(press.at) else {
            return PaginationDecision {
                consume: press.captured,
                ..PaginationDecision::default()
            };
        };
        let delta_x = f64::from(x) - f64::from(press.x);
        let delta_y = f64::from(y) - f64::from(press.y);
        let horizontal =
            delta_x.abs() >= f64::from(SWIPE_DISTANCE) && delta_x.abs() > delta_y.abs();
        let drag = delta_x.abs() >= f64::from(SWIPE_DISTANCE)
            || delta_y.abs() >= f64::from(SWIPE_DISTANCE);
        PaginationDecision {
            cancel_children: drag && !press.captured,
            consume: press.captured || drag,
            turn: (horizontal && elapsed <= MAX_SWIPE_DURATION).then_some(if delta_x < 0.0 {
                1
            } else {
                -1
            }),
        }
    }

    pub fn cancel(&mut self) {
        self.press = None;
    }

    fn abort(&mut self) -> PaginationDecision {
        PaginationDecision {
            consume: self.press.take().is_some_and(|press| press.captured),
            ..PaginationDecision::default()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ReadingDirection {
    #[default]
    LeftToRight,
    RightToLeft,
    /// Vertical scrolling/paging direction: top third goes backward, middle
    /// third toggles the menu, bottom third advances forward.
    Vertical,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TapZonePreset {
    /// Classic 3-column layout: left 30%, center 40% menu, right 30%.
    #[default]
    StandardThreeZone,
    /// One-handed asymmetric layout: top/center menu band, wide forward zone.
    AsymmetricRightHanded,
    /// Any non-center tap advances forward (top-center band opens menu).
    FullScreenAdvance,
    /// Bottom third always advances forward; upper two-thirds follow the
    /// standard 3-column layout.
    LShaped,
    /// Disables tap-to-turn: center zone still opens the menu, while side taps
    /// return [`TapAction::None`].
    SwipeOnly,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TapAction {
    None,
    PreviousPage,
    NextPage,
    ToggleMenu,
}

/// Map a raw horizontal swipe delta (`+1` = left swipe, `-1` = right swipe)
/// according to the active reading direction.
pub const fn resolve_swipe_turn(raw_turn: i32, direction: ReadingDirection) -> i32 {
    match direction {
        ReadingDirection::LeftToRight | ReadingDirection::Vertical => raw_turn,
        ReadingDirection::RightToLeft => -raw_turn,
    }
}

/// Classify a reader tap `(x, y)` inside `(width, height)` into a [`TapAction`].
pub fn resolve_tap_zone(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    direction: ReadingDirection,
    preset: TapZonePreset,
) -> TapAction {
    if !x.is_finite() || !y.is_finite() || width <= 0.0 || height <= 0.0 {
        return TapAction::ToggleMenu;
    }
    let nx = (x / width).clamp(0.0, 1.0);
    let ny = (y / height).clamp(0.0, 1.0);

    if direction == ReadingDirection::Vertical {
        if (1.0 / 3.0..=2.0 / 3.0).contains(&ny) {
            return TapAction::ToggleMenu;
        }
        if preset == TapZonePreset::SwipeOnly {
            return TapAction::None;
        }
        return if ny > 2.0 / 3.0 {
            TapAction::NextPage
        } else {
            TapAction::PreviousPage
        };
    }

    let (left_action, right_action) = match direction {
        ReadingDirection::LeftToRight => (TapAction::PreviousPage, TapAction::NextPage),
        ReadingDirection::RightToLeft => (TapAction::NextPage, TapAction::PreviousPage),
        ReadingDirection::Vertical => unreachable!(),
    };
    match preset {
        TapZonePreset::StandardThreeZone => {
            if nx < 0.30 {
                left_action
            } else if nx > 0.70 {
                right_action
            } else {
                TapAction::ToggleMenu
            }
        }
        TapZonePreset::AsymmetricRightHanded => {
            if nx >= 0.30 && nx <= 0.70 && ny >= 0.25 && ny <= 0.75 {
                TapAction::ToggleMenu
            } else if nx < 0.25 {
                left_action
            } else {
                right_action
            }
        }
        TapZonePreset::FullScreenAdvance => {
            if nx >= 0.25 && nx <= 0.75 && ny <= 0.30 {
                TapAction::ToggleMenu
            } else {
                TapAction::NextPage
            }
        }
        TapZonePreset::LShaped => {
            if ny > 2.0 / 3.0 {
                TapAction::NextPage
            } else if nx < 0.30 {
                left_action
            } else if nx > 0.70 {
                right_action
            } else {
                TapAction::ToggleMenu
            }
        }
        TapZonePreset::SwipeOnly => {
            if (0.30..=0.70).contains(&nx) {
                TapAction::ToggleMenu
            } else {
                TapAction::None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swipe_pagination_distinguishes_taps_horizontal_swipes_and_vertical_drags() {
        let t0 = Instant::now();
        let mut g = PointerPagination::default();

        // Ordinary tap passes through untouched.
        assert_eq!(g.press(100.0, 200.0, t0, true), PaginationDecision::default());
        assert_eq!(
            g.release(104.0, 202.0, t0 + Duration::from_millis(80), true),
            PaginationDecision::default()
        );

        // Left swipe cancels child on move and turns +1 on release.
        g.press(300.0, 200.0, t0, true);
        let mv = g.move_to(250.0, 204.0, t0 + Duration::from_millis(60), true);
        assert!(mv.cancel_children && mv.consume && mv.turn.is_none());
        let rel = g.release(220.0, 205.0, t0 + Duration::from_millis(120), true);
        assert!(rel.consume && rel.turn == Some(1));

        // Vertical drag is consumed without paging.
        g.press(200.0, 100.0, t0, true);
        g.move_to(204.0, 180.0, t0 + Duration::from_millis(50), true);
        let vrel = g.release(204.0, 200.0, t0 + Duration::from_millis(100), true);
        assert!(vrel.consume && vrel.turn.is_none());
    }

    #[test]
    fn tap_zones_and_swipes_respect_ltr_and_rtl_reading_directions() {
        assert_eq!(resolve_swipe_turn(1, ReadingDirection::LeftToRight), 1);
        assert_eq!(resolve_swipe_turn(1, ReadingDirection::RightToLeft), -1);

        assert_eq!(
            resolve_tap_zone(100.0, 500.0, 1000.0, 1000.0, ReadingDirection::LeftToRight, TapZonePreset::StandardThreeZone),
            TapAction::PreviousPage
        );
        assert_eq!(
            resolve_tap_zone(100.0, 500.0, 1000.0, 1000.0, ReadingDirection::RightToLeft, TapZonePreset::StandardThreeZone),
            TapAction::NextPage
        );
        assert_eq!(
            resolve_tap_zone(500.0, 500.0, 1000.0, 1000.0, ReadingDirection::LeftToRight, TapZonePreset::StandardThreeZone),
            TapAction::ToggleMenu
        );
    }

    #[test]
    fn l_shaped_swipe_only_and_vertical_presets_behave_as_documented() {
        // L-shaped: bottom third always advances forward, even on the left side.
        assert_eq!(
            resolve_tap_zone(100.0, 800.0, 1000.0, 1000.0, ReadingDirection::LeftToRight, TapZonePreset::LShaped),
            TapAction::NextPage
        );
        assert_eq!(
            resolve_tap_zone(100.0, 200.0, 1000.0, 1000.0, ReadingDirection::LeftToRight, TapZonePreset::LShaped),
            TapAction::PreviousPage
        );
        assert_eq!(
            resolve_tap_zone(500.0, 200.0, 1000.0, 1000.0, ReadingDirection::LeftToRight, TapZonePreset::LShaped),
            TapAction::ToggleMenu
        );

        // SwipeOnly: side taps return None; center still toggles menu.
        assert_eq!(
            resolve_tap_zone(100.0, 500.0, 1000.0, 1000.0, ReadingDirection::LeftToRight, TapZonePreset::SwipeOnly),
            TapAction::None
        );
        assert_eq!(
            resolve_tap_zone(900.0, 500.0, 1000.0, 1000.0, ReadingDirection::LeftToRight, TapZonePreset::SwipeOnly),
            TapAction::None
        );
        assert_eq!(
            resolve_tap_zone(500.0, 500.0, 1000.0, 1000.0, ReadingDirection::LeftToRight, TapZonePreset::SwipeOnly),
            TapAction::ToggleMenu
        );

        // Vertical reading direction: top = previous, middle = menu, bottom = next.
        assert_eq!(resolve_swipe_turn(1, ReadingDirection::Vertical), 1);
        assert_eq!(
            resolve_tap_zone(500.0, 100.0, 1000.0, 1000.0, ReadingDirection::Vertical, TapZonePreset::StandardThreeZone),
            TapAction::PreviousPage
        );
        assert_eq!(
            resolve_tap_zone(500.0, 500.0, 1000.0, 1000.0, ReadingDirection::Vertical, TapZonePreset::StandardThreeZone),
            TapAction::ToggleMenu
        );
        assert_eq!(
            resolve_tap_zone(500.0, 900.0, 1000.0, 1000.0, ReadingDirection::Vertical, TapZonePreset::StandardThreeZone),
            TapAction::NextPage
        );
        assert_eq!(
            resolve_tap_zone(500.0, 900.0, 1000.0, 1000.0, ReadingDirection::Vertical, TapZonePreset::SwipeOnly),
            TapAction::None
        );
    }
}
