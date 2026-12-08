//! Touch gesture recognizer (`Tap`, `LongPress`, `Swipe`, live `Drag*`, and
//! two-finger `Pinch`) and active press visual state tracking for immediate
//! `Binary + FastPress` highlights.

use kindle_hw::refresh::SwipeDirection;

use crate::arena::{HitBox, NodeId};
use crate::layout::hit_test;

/// Minimum pointer travel in logical pixels to qualify as a swipe (aligned with
/// `kindle_hw::gestures::SWIPE_DISTANCE`).
pub const SWIPE_DISTANCE_PX: i32 = 33;
/// Minimum pointer travel in logical pixels to begin a live drag gesture.
pub const DRAG_SLOP_PX: i32 = 16;
/// Minimum stationary hold duration in milliseconds to qualify as a long press.
pub const LONG_PRESS_MS: u64 = 500;
/// Maximum gesture duration in milliseconds to qualify as a swipe.
pub const MAX_SWIPE_MS: u64 = 900;

/// Lifecycle phase of a two-finger pinch gesture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PinchPhase {
    Start,
    Update,
    End,
}

/// Raw pointer/touch input event in logical UI coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TouchEvent {
    Down {
        x: i32,
        y: i32,
        time_ms: u64,
    },
    Move {
        x: i32,
        y: i32,
        time_ms: u64,
    },
    Up {
        x: i32,
        y: i32,
        time_ms: u64,
    },
    Pinch {
        scale: f32,
        center_x: i32,
        center_y: i32,
        phase: PinchPhase,
        time_ms: u64,
    },
    Cancel,
}

/// High-level recognized user gesture in logical UI coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gesture {
    Tap {
        x: i32,
        y: i32,
    },
    LongPress {
        x: i32,
        y: i32,
    },
    Swipe {
        direction: SwipeDirection,
        start_x: i32,
        start_y: i32,
        end_x: i32,
        end_y: i32,
    },
    DragStart {
        x: i32,
        y: i32,
    },
    DragMove {
        start: (i32, i32),
        current: (i32, i32),
        delta: (i32, i32),
    },
    DragEnd {
        start: (i32, i32),
        end: (i32, i32),
    },
    Pinch {
        scale: f32,
        center: (i32, i32),
        phase: PinchPhase,
    },
}

/// Result of feeding one [`TouchEvent`] into [`GestureRecognizer`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GestureOutcome {
    pub gesture: Option<Gesture>,
    /// Currently pressed node (if touch is down inside a hit box and hasn't dragged).
    pub pressed_node: Option<NodeId>,
    /// `true` whenever `pressed_node` changed (triggering an instant `FastPress` highlight).
    pub press_changed: bool,
}

#[derive(Clone, Copy, Debug)]
struct ActiveTouch {
    start_x: i32,
    start_y: i32,
    last_x: i32,
    last_y: i32,
    start_ms: u64,
    dragged: bool,
    long_press_fired: bool,
}

/// Stateful touch gesture & press recognizer supporting taps, timer-driven
/// long presses, live drags, fast swipes, and two-finger pinches.
#[derive(Clone, Debug, Default)]
pub struct GestureRecognizer {
    active: Option<ActiveTouch>,
    pressed_node: Option<NodeId>,
}

impl GestureRecognizer {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn pressed_node(&self) -> Option<NodeId> {
        self.pressed_node
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn reset(&mut self) {
        self.active = None;
        self.pressed_node = None;
    }

    /// Timestamp (ms) at which the current stationary touch will trigger a
    /// timer-driven [`Gesture::LongPress`], if any.
    #[inline]
    pub fn long_press_deadline_ms(&self) -> Option<u64> {
        let active = self.active?;
        if active.dragged || active.long_press_fired {
            return None;
        }
        Some(active.start_ms.saturating_add(LONG_PRESS_MS))
    }

    /// Check whether a stationary touch has been held for at least
    /// [`LONG_PRESS_MS`] as of `now_ms`. Fires [`Gesture::LongPress`] at most
    /// once per touch sequence and suppresses any duplicate `LongPress`/`Tap`
    /// when `TouchEvent::Up` arrives later.
    pub fn poll_long_press(&mut self, now_ms: u64) -> Option<Gesture> {
        let active = self.active.as_mut()?;
        if active.dragged || active.long_press_fired {
            return None;
        }
        if now_ms.saturating_sub(active.start_ms) < LONG_PRESS_MS {
            return None;
        }
        active.long_press_fired = true;
        self.pressed_node = None;
        Some(Gesture::LongPress {
            x: active.last_x,
            y: active.last_y,
        })
    }

    /// Process a [`TouchEvent`] against the current frame's `hit_boxes`.
    pub fn process<A>(&mut self, event: TouchEvent, hit_boxes: &[HitBox<A>]) -> GestureOutcome {
        let prev_pressed = self.pressed_node;
        match event {
            TouchEvent::Down { x, y, time_ms } => {
                self.active = Some(ActiveTouch {
                    start_x: x,
                    start_y: y,
                    last_x: x,
                    last_y: y,
                    start_ms: time_ms,
                    dragged: false,
                    long_press_fired: false,
                });
                self.pressed_node = hit_boxes
                    .iter()
                    .rev()
                    .find(|hb| hb.touch_rect.contains(x, y))
                    .map(|hb| hb.node);
                GestureOutcome {
                    gesture: None,
                    pressed_node: self.pressed_node,
                    press_changed: self.pressed_node != prev_pressed,
                }
            }
            TouchEvent::Move { x, y, .. } => {
                let mut gesture = None;
                if let Some(active) = self.active.as_mut() {
                    if active.long_press_fired {
                        active.last_x = x;
                        active.last_y = y;
                    } else if !active.dragged {
                        let adx = (x - active.start_x).abs();
                        let ady = (y - active.start_y).abs();
                        active.last_x = x;
                        active.last_y = y;
                        if adx >= DRAG_SLOP_PX || ady >= DRAG_SLOP_PX {
                            active.dragged = true;
                            self.pressed_node = None;
                            gesture = Some(Gesture::DragStart {
                                x: active.start_x,
                                y: active.start_y,
                            });
                        }
                    } else {
                        let delta = (x - active.last_x, y - active.last_y);
                        active.last_x = x;
                        active.last_y = y;
                        if delta != (0, 0) {
                            gesture = Some(Gesture::DragMove {
                                start: (active.start_x, active.start_y),
                                current: (x, y),
                                delta,
                            });
                        }
                    }
                }
                GestureOutcome {
                    gesture,
                    pressed_node: self.pressed_node,
                    press_changed: self.pressed_node != prev_pressed,
                }
            }
            TouchEvent::Up { x, y, time_ms } => {
                let Some(active) = self.active.take() else {
                    self.pressed_node = None;
                    return GestureOutcome {
                        gesture: None,
                        pressed_node: None,
                        press_changed: prev_pressed.is_some(),
                    };
                };
                self.pressed_node = None;
                if active.long_press_fired {
                    return GestureOutcome {
                        gesture: None,
                        pressed_node: None,
                        press_changed: prev_pressed.is_some(),
                    };
                }
                let elapsed = time_ms.saturating_sub(active.start_ms);
                let dx = x - active.start_x;
                let dy = y - active.start_y;
                let adx = dx.abs();
                let ady = dy.abs();

                let gesture = if (adx >= SWIPE_DISTANCE_PX || ady >= SWIPE_DISTANCE_PX)
                    && elapsed <= MAX_SWIPE_MS
                {
                    let direction = if adx >= ady {
                        if dx < 0 {
                            SwipeDirection::Left
                        } else {
                            SwipeDirection::Right
                        }
                    } else if dy < 0 {
                        SwipeDirection::Up
                    } else {
                        SwipeDirection::Down
                    };
                    Some(Gesture::Swipe {
                        direction,
                        start_x: active.start_x,
                        start_y: active.start_y,
                        end_x: x,
                        end_y: y,
                    })
                } else if active.dragged {
                    Some(Gesture::DragEnd {
                        start: (active.start_x, active.start_y),
                        end: (x, y),
                    })
                } else if elapsed >= LONG_PRESS_MS {
                    Some(Gesture::LongPress { x, y })
                } else {
                    Some(Gesture::Tap { x, y })
                };

                GestureOutcome {
                    gesture,
                    pressed_node: None,
                    press_changed: prev_pressed.is_some(),
                }
            }
            TouchEvent::Pinch {
                scale,
                center_x,
                center_y,
                phase,
                ..
            } => {
                self.active = None;
                self.pressed_node = None;
                GestureOutcome {
                    gesture: Some(Gesture::Pinch {
                        scale,
                        center: (center_x, center_y),
                        phase,
                    }),
                    pressed_node: None,
                    press_changed: prev_pressed.is_some(),
                }
            }
            TouchEvent::Cancel => {
                self.active = None;
                self.pressed_node = None;
                GestureOutcome {
                    gesture: None,
                    pressed_node: None,
                    press_changed: prev_pressed.is_some(),
                }
            }
        }
    }

    /// Resolve the topmost hit action at `(x, y)` from an arena.
    pub fn resolve_hit<A: Clone>(
        arena: &crate::arena::FrameArena<A>,
        x: i32,
        y: i32,
    ) -> Option<A> {
        hit_test(arena, x, y).map(|(_, hb)| hb.action.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{PressStyle, RectI32};

    fn sample_hit_boxes() -> Vec<HitBox<u32>> {
        vec![HitBox {
            node: NodeId(7),
            action: 1,
            press_style: PressStyle::InvertBinary,
            visual_rect: RectI32::new(20, 20, 80, 56),
            touch_rect: RectI32::new(20, 20, 80, 56),
        }]
    }

    #[test]
    fn recognizes_tap_long_press_swipe_and_press_visual_state() {
        let hbs = sample_hit_boxes();
        let mut rec = GestureRecognizer::new();

        // Tap inside button sets pressed_node on Down and clears on Up.
        let d = rec.process(TouchEvent::Down { x: 40, y: 40, time_ms: 100 }, &hbs);
        assert_eq!(d.pressed_node, Some(NodeId(7)));
        assert!(d.press_changed);
        let u = rec.process(TouchEvent::Up { x: 44, y: 42, time_ms: 180 }, &hbs);
        assert_eq!(u.pressed_node, None);
        assert!(u.press_changed);
        assert_eq!(u.gesture, Some(Gesture::Tap { x: 44, y: 42 }));

        // Long press (>= 500ms stationary).
        rec.process(TouchEvent::Down { x: 40, y: 40, time_ms: 1000 }, &hbs);
        let lp = rec.process(TouchEvent::Up { x: 42, y: 40, time_ms: 1600 }, &hbs);
        assert_eq!(lp.gesture, Some(Gesture::LongPress { x: 42, y: 40 }));

        // Left swipe cancels press visual state on Move and emits Swipe on Up.
        rec.process(TouchEvent::Down { x: 200, y: 200, time_ms: 2000 }, &hbs);
        let mv = rec.process(TouchEvent::Move { x: 150, y: 205, time_ms: 2050 }, &hbs);
        assert_eq!(mv.pressed_node, None);
        let sw = rec.process(TouchEvent::Up { x: 120, y: 205, time_ms: 2120 }, &hbs);
        assert_eq!(
            sw.gesture,
            Some(Gesture::Swipe {
                direction: SwipeDirection::Left,
                start_x: 200,
                start_y: 200,
                end_x: 120,
                end_y: 205,
            })
        );
    }

    #[test]
    fn recognizes_live_drag_sequence_and_slow_drag_end() {
        let hbs = sample_hit_boxes();
        let mut rec = GestureRecognizer::new();

        rec.process(TouchEvent::Down { x: 100, y: 100, time_ms: 0 }, &hbs);
        // Sub-slop movement stays quiet.
        let small = rec.process(TouchEvent::Move { x: 108, y: 104, time_ms: 30 }, &hbs);
        assert_eq!(small.gesture, None);

        // Moving past DRAG_SLOP_PX begins live drag.
        let start = rec.process(TouchEvent::Move { x: 120, y: 105, time_ms: 60 }, &hbs);
        assert_eq!(start.gesture, Some(Gesture::DragStart { x: 100, y: 100 }));
        assert_eq!(rec.long_press_deadline_ms(), None);

        // Subsequent moves emit continuous DragMove deltas.
        let mv1 = rec.process(TouchEvent::Move { x: 145, y: 115, time_ms: 120 }, &hbs);
        assert_eq!(
            mv1.gesture,
            Some(Gesture::DragMove {
                start: (100, 100),
                current: (145, 115),
                delta: (25, 10),
            })
        );

        // Slow release (> MAX_SWIPE_MS) emits DragEnd rather than Swipe.
        let end = rec.process(TouchEvent::Up { x: 160, y: 120, time_ms: 1200 }, &hbs);
        assert_eq!(
            end.gesture,
            Some(Gesture::DragEnd {
                start: (100, 100),
                end: (160, 120),
            })
        );
    }

    #[test]
    fn timer_driven_long_press_fires_while_held_and_suppresses_up() {
        let hbs = sample_hit_boxes();
        let mut rec = GestureRecognizer::new();

        rec.process(TouchEvent::Down { x: 40, y: 40, time_ms: 1000 }, &hbs);
        assert_eq!(rec.long_press_deadline_ms(), Some(1500));
        assert_eq!(rec.poll_long_press(1499), None);

        let fired = rec.poll_long_press(1500);
        assert_eq!(fired, Some(Gesture::LongPress { x: 40, y: 40 }));
        assert_eq!(rec.pressed_node(), None);
        assert_eq!(rec.long_press_deadline_ms(), None);
        // Polling again does not fire a second time.
        assert_eq!(rec.poll_long_press(1700), None);

        // Lifting the finger later must NOT emit a duplicate LongPress or Tap.
        let up = rec.process(TouchEvent::Up { x: 41, y: 40, time_ms: 1800 }, &hbs);
        assert_eq!(up.gesture, None);
    }

    #[test]
    fn recognizes_pinch_and_cancels_active_press() {
        let hbs = sample_hit_boxes();
        let mut rec = GestureRecognizer::new();

        let d = rec.process(TouchEvent::Down { x: 40, y: 40, time_ms: 10 }, &hbs);
        assert_eq!(d.pressed_node, Some(NodeId(7)));

        let p = rec.process(
            TouchEvent::Pinch {
                scale: 1.5,
                center_x: 300,
                center_y: 400,
                phase: PinchPhase::Update,
                time_ms: 50,
            },
            &hbs,
        );
        assert_eq!(p.pressed_node, None);
        assert!(p.press_changed);
        assert_eq!(
            p.gesture,
            Some(Gesture::Pinch {
                scale: 1.5,
                center: (300, 400),
                phase: PinchPhase::Update,
            })
        );
    }
}
