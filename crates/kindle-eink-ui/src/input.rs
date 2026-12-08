//! Touch gesture recognizer (`Tap`, `LongPress`, `Swipe`) and active press
//! visual state tracking for immediate `Binary + FastPress` highlights.

use kindle_hw::refresh::SwipeDirection;

use crate::arena::{HitBox, NodeId};
use crate::layout::hit_test;

/// Minimum pointer travel in logical pixels to qualify as a swipe (aligned with
/// `kindle_hw::gestures::SWIPE_DISTANCE`).
pub const SWIPE_DISTANCE_PX: i32 = 33;
/// Minimum stationary hold duration in milliseconds to qualify as a long press.
pub const LONG_PRESS_MS: u64 = 500;
/// Maximum gesture duration in milliseconds to qualify as a swipe.
pub const MAX_SWIPE_MS: u64 = 900;

/// Raw pointer/touch input event in logical UI coordinates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TouchEvent {
    Down { x: i32, y: i32, time_ms: u64 },
    Move { x: i32, y: i32, time_ms: u64 },
    Up { x: i32, y: i32, time_ms: u64 },
    Cancel,
}

/// High-level recognized user gesture in logical UI coordinates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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
}

/// Result of feeding one [`TouchEvent`] into [`GestureRecognizer`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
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
    start_ms: u64,
    dragged: bool,
}

/// Stateful single-finger touch gesture & press recognizer.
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

    pub fn reset(&mut self) {
        self.active = None;
        self.pressed_node = None;
    }

    /// Process a [`TouchEvent`] against the current frame's `hit_boxes`.
    pub fn process<A>(&mut self, event: TouchEvent, hit_boxes: &[HitBox<A>]) -> GestureOutcome {
        let prev_pressed = self.pressed_node;
        match event {
            TouchEvent::Down { x, y, time_ms } => {
                self.active = Some(ActiveTouch {
                    start_x: x,
                    start_y: y,
                    start_ms: time_ms,
                    dragged: false,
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
                if let Some(active) = self.active.as_mut() {
                    let dx = (x - active.start_x).abs();
                    let dy = (y - active.start_y).abs();
                    if dx >= SWIPE_DISTANCE_PX || dy >= SWIPE_DISTANCE_PX {
                        active.dragged = true;
                        self.pressed_node = None;
                    }
                }
                GestureOutcome {
                    gesture: None,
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
                } else if !active.dragged && elapsed >= LONG_PRESS_MS {
                    Some(Gesture::LongPress { x, y })
                } else if !active.dragged {
                    Some(Gesture::Tap { x, y })
                } else {
                    None
                };

                GestureOutcome {
                    gesture,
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
}
