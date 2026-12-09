//! Kindle Scribe Wacom EMR stylus decoding, palm rejection, vector stroke
//! storage, and direct-to-framebuffer low-latency ink fast path.
//!
//! Architecture:
//! - Platform-independent core (`StylusCalibration`, `EvdevStylusDecoder`,
//!   `PalmRejectionGate`, `StylusPoint`, `StylusStroke`, `InkFastPath`) compiles
//!   and is 100% unit-tested on both macOS and Linux.
//! - [`InkFastPath`] draws pressure-mapped, Catmull-Rom-smoothed ink directly
//!   into [`PhysicalSurface`] (bypassing `FrameArena`, `DisplayList`, and
//!   `TileDiffer`), accumulates 4px-aligned dirty rectangles for throttled
//!   `A2`/`DU` partial flushes (default `14ms`), and schedules a post-lift
//!   `GL16` anti-aliased refine pass (default `300ms` idle after `Up`).

use kindle_hw::epdc::encode_native_gray;
use kindle_hw::refresh::{PhysicalRect, RefreshWaveform};

use crate::kindle_loop::{EV_ABS, EV_KEY, EV_SYN, RawEvdevEvent, SYN_DROPPED, SYN_REPORT};
use crate::surface::{PhysicalSurface, Rotation, SurfaceGeometry};

// Linux `evdev` stylus key & axis constants (explicitly defined for zero extra deps).
pub const BTN_TOOL_PEN: u16 = 0x140;
pub const BTN_TOOL_RUBBER: u16 = 0x141;
pub const BTN_TOUCH: u16 = 0x14a;
pub const BTN_STYLUS: u16 = 0x14b;
pub const BTN_STYLUS2: u16 = 0x14c;

pub const ABS_X: u16 = 0x00;
pub const ABS_Y: u16 = 0x01;
pub const ABS_PRESSURE: u16 = 0x18;
pub const ABS_DISTANCE: u16 = 0x19;
pub const ABS_TILT_X: u16 = 0x1a;
pub const ABS_TILT_Y: u16 = 0x1b;

/// Default capacitive touch suppression cooldown after stylus lift/hover exit.
pub const DEFAULT_PALM_COOLDOWN_MS: u64 = 150;
/// Default minimum interval between fast `A2`/`DU` partial ink flushes (~71 Hz).
pub const DEFAULT_INK_FLUSH_INTERVAL_MS: u64 = 14;
/// Default idle window after stroke lift (`Up`) before emitting a `GL16` refine pass.
pub const DEFAULT_INK_REFINE_DELAY_MS: u64 = 300;

/// Active physical end of the Wacom EMR stylus.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum StylusTool {
    #[default]
    Pen,
    Rubber,
}

/// Decoded EMR stylus state in upright physical canvas pixel coordinates.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StylusSample {
    /// Upright physical canvas X coordinate (0..canvas_width).
    pub x: i32,
    /// Upright physical canvas Y coordinate (0..canvas_height).
    pub y: i32,
    /// Normalized contact pressure (`0..=max_pressure`).
    pub pressure: u16,
    /// Maximum pressure reported by sensor calibration (e.g. `4095`).
    pub max_pressure: u16,
    /// Orientation-adjusted tilt along canvas X axis.
    pub tilt_x: i16,
    /// Orientation-adjusted tilt along canvas Y axis.
    pub tilt_y: i16,
    /// Hover height reported by `ABS_DISTANCE` (`0` when touching).
    pub distance: u16,
    /// Active stylus end (`Pen` tip or `Rubber` tail eraser).
    pub tool: StylusTool,
    /// `true` while either barrel button (`BTN_STYLUS` / `BTN_STYLUS2`) is held.
    pub side_button: bool,
    /// Event timestamp in milliseconds.
    pub time_ms: u64,
}

impl StylusSample {
    /// Convert physical canvas coordinates into upright logical UI coordinates.
    #[inline]
    pub const fn to_logical(self, geom: SurfaceGeometry) -> (i32, i32) {
        let scale = if geom.scale_factor == 0 {
            1
        } else {
            geom.scale_factor as i32
        };
        (self.x / scale, self.y / scale)
    }

    /// Normalized contact pressure in `[0.0, 1.0]`.
    #[inline]
    pub fn pressure_ratio(self) -> f32 {
        if self.max_pressure == 0 {
            return if self.pressure > 0 { 1.0 } else { 0.0 };
        }
        (f32::from(self.pressure) / f32::from(self.max_pressure)).clamp(0.0, 1.0)
    }
}

/// High-level Wacom EMR stylus lifecycle event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StylusEvent {
    Hover(StylusSample),
    Down(StylusSample),
    Move(StylusSample),
    Up(StylusSample),
    HoverEnd { time_ms: u64 },
}

impl StylusEvent {
    #[inline]
    pub const fn time_ms(&self) -> u64 {
        match *self {
            Self::Hover(s) | Self::Down(s) | Self::Move(s) | Self::Up(s) => s.time_ms,
            Self::HoverEnd { time_ms } => time_ms,
        }
    }

    #[inline]
    pub const fn sample(&self) -> Option<&StylusSample> {
        match self {
            Self::Hover(s) | Self::Down(s) | Self::Move(s) | Self::Up(s) => Some(s),
            Self::HoverEnd { .. } => None,
        }
    }
}

/// Raw EMR digitizer axis bounds and orientation transform mapping into upright
/// physical canvas pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StylusCalibration {
    pub min_x: i32,
    pub max_x: i32,
    pub min_y: i32,
    pub max_y: i32,
    pub min_pressure: i32,
    pub max_pressure: i32,
    pub min_tilt_x: i32,
    pub max_tilt_x: i32,
    pub min_tilt_y: i32,
    pub max_tilt_y: i32,
    pub min_distance: i32,
    pub max_distance: i32,
    pub swap_xy: bool,
    pub invert_x: bool,
    pub invert_y: bool,
}

impl StylusCalibration {
    /// Verified hardware axis calibration for Kindle Scribe's `WacomDigitizer`
    /// (`/dev/input/event3`, 8.4x subpixel resolution over the `1860x2480` panel,
    /// 4096 pressure levels, `±9000` centidegree tilt, `0..255` hover distance).
    pub const fn scribe_wacom() -> Self {
        Self {
            min_x: 0,
            max_x: 15624,
            min_y: 0,
            max_y: 20832,
            min_pressure: 0,
            max_pressure: 4095,
            min_tilt_x: -9000,
            max_tilt_x: 9000,
            min_tilt_y: -9000,
            max_tilt_y: 9000,
            min_distance: 0,
            max_distance: 255,
            swap_xy: false,
            invert_x: false,
            invert_y: false,
        }
    }

    pub const fn for_framebuffer(fb_width: u32, fb_height: u32) -> Self {
        Self {
            min_x: 0,
            max_x: fb_width.saturating_sub(1) as i32,
            min_y: 0,
            max_y: fb_height.saturating_sub(1) as i32,
            min_pressure: 0,
            max_pressure: 4095,
            min_tilt_x: -90,
            max_tilt_x: 90,
            min_tilt_y: -90,
            max_tilt_y: 90,
            min_distance: 0,
            max_distance: 255,
            swap_xy: false,
            invert_x: false,
            invert_y: false,
        }
    }

    pub const fn new(
        min_x: i32,
        max_x: i32,
        min_y: i32,
        max_y: i32,
        max_pressure: i32,
    ) -> Self {
        Self {
            min_x,
            max_x,
            min_y,
            max_y,
            min_pressure: 0,
            max_pressure,
            min_tilt_x: -90,
            max_tilt_x: 90,
            min_tilt_y: -90,
            max_tilt_y: 90,
            min_distance: 0,
            max_distance: 255,
            swap_xy: false,
            invert_x: false,
            invert_y: false,
        }
    }

    /// Map raw digitizer `(raw_x, raw_y)` into upright physical canvas pixels
    /// respecting `swap_xy`, `invert_x`, `invert_y`, and `geom.rotation`.
    pub fn map_to_physical(self, raw_x: i32, raw_y: i32, geom: SurfaceGeometry) -> (i32, i32) {
        let fb_w = geom.fb_width.max(1);
        let fb_h = geom.fb_height.max(1);

        let (ax, ax_min, ax_max, ay, ay_min, ay_max) = if self.swap_xy {
            (raw_y, self.min_y, self.max_y, raw_x, self.min_x, self.max_x)
        } else {
            (raw_x, self.min_x, self.max_x, raw_y, self.min_y, self.max_y)
        };

        let mut fx = scale_axis_u32(ax, ax_min, ax_max, fb_w);
        let mut fy = scale_axis_u32(ay, ay_min, ay_max, fb_h);

        if self.invert_x {
            fx = (fb_w - 1).saturating_sub(fx);
        }
        if self.invert_y {
            fy = (fb_h - 1).saturating_sub(fy);
        }

        // Exact inverse of `PhysicalSurface::map_point(cx, cy) -> (fx, fy)`.
        let (cx, cy) = match geom.rotation {
            Rotation::Deg0 => (fx, fy),
            Rotation::Deg90 => (fy, fb_w - 1 - fx),
            Rotation::Deg180 => (fb_w - 1 - fx, fb_h - 1 - fy),
            Rotation::Deg270 => (fb_h - 1 - fy, fx),
        };
        (cx as i32, cy as i32)
    }

    /// Normalize raw `ABS_PRESSURE` into `(pressure, max_pressure)`.
    pub fn map_pressure(self, raw: i32) -> (u16, u16) {
        let span = (i64::from(self.max_pressure) - i64::from(self.min_pressure)).max(0);
        if span == 0 {
            return (0, 0);
        }
        let shifted = (i64::from(raw) - i64::from(self.min_pressure)).clamp(0, span);
        if span <= i64::from(u16::MAX) {
            (shifted as u16, span as u16)
        } else {
            let scaled = (shifted * i64::from(u16::MAX) + span / 2) / span;
            (scaled as u16, u16::MAX)
        }
    }

    /// Normalize raw `ABS_DISTANCE` into `u16`.
    pub fn map_distance(self, raw: i32) -> u16 {
        let span = (i64::from(self.max_distance) - i64::from(self.min_distance)).max(0);
        if span == 0 {
            return raw.clamp(0, i32::from(u16::MAX)) as u16;
        }
        let shifted = (i64::from(raw) - i64::from(self.min_distance)).clamp(0, span);
        shifted.min(i64::from(u16::MAX)) as u16
    }

    /// Clamp and rotate `(ABS_TILT_X, ABS_TILT_Y)` into upright canvas axes.
    pub fn map_tilt(self, raw_tx: i32, raw_ty: i32, rotation: Rotation) -> (i16, i16) {
        let clamp_tx = if self.max_tilt_x > self.min_tilt_x {
            raw_tx.clamp(self.min_tilt_x, self.max_tilt_x)
        } else {
            raw_tx
        };
        let clamp_ty = if self.max_tilt_y > self.min_tilt_y {
            raw_ty.clamp(self.min_tilt_y, self.max_tilt_y)
        } else {
            raw_ty
        };
        let (mut tx, mut ty) = if self.swap_xy {
            (clamp_ty, clamp_tx)
        } else {
            (clamp_tx, clamp_ty)
        };
        if self.invert_x {
            tx = -tx;
        }
        if self.invert_y {
            ty = -ty;
        }
        let (rx, ry) = match rotation {
            Rotation::Deg0 => (tx, ty),
            Rotation::Deg90 => (ty, -tx),
            Rotation::Deg180 => (-tx, -ty),
            Rotation::Deg270 => (-ty, tx),
        };
        (
            rx.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
            ry.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
        )
    }
}

#[inline]
fn scale_axis_u32(raw: i32, min: i32, max: i32, extent: u32) -> u32 {
    let span = i64::from(max) - i64::from(min);
    if span <= 0 || extent <= 1 {
        return 0;
    }
    let clamped = (i64::from(raw) - i64::from(min)).clamp(0, span);
    ((clamped * i64::from(extent - 1) + span / 2) / span) as u32
}

/// Stateful Linux `evdev` Wacom EMR stylus protocol decoder.
#[derive(Clone, Debug)]
pub struct EvdevStylusDecoder {
    calibration: StylusCalibration,
    raw_x: i32,
    raw_y: i32,
    raw_pressure: i32,
    raw_distance: i32,
    raw_tilt_x: i32,
    raw_tilt_y: i32,
    pen_in_prox: bool,
    rubber_in_prox: bool,
    was_in_prox: bool,
    tip_down: bool,
    just_down: bool,
    just_up: bool,
    stylus1_down: bool,
    stylus2_down: bool,
    dirty: bool,
}

impl EvdevStylusDecoder {
    pub const fn new(calibration: StylusCalibration) -> Self {
        Self {
            calibration,
            raw_x: calibration.min_x,
            raw_y: calibration.min_y,
            raw_pressure: calibration.min_pressure,
            raw_distance: calibration.min_distance,
            raw_tilt_x: 0,
            raw_tilt_y: 0,
            pen_in_prox: false,
            rubber_in_prox: false,
            was_in_prox: false,
            tip_down: false,
            just_down: false,
            just_up: false,
            stylus1_down: false,
            stylus2_down: false,
            dirty: false,
        }
    }

    #[inline]
    pub const fn calibration(&self) -> StylusCalibration {
        self.calibration
    }

    pub fn set_calibration(&mut self, calibration: StylusCalibration) {
        self.calibration = calibration;
    }

    pub fn reset(&mut self) {
        self.raw_pressure = self.calibration.min_pressure;
        self.raw_distance = self.calibration.min_distance;
        self.raw_tilt_x = 0;
        self.raw_tilt_y = 0;
        self.pen_in_prox = false;
        self.rubber_in_prox = false;
        self.was_in_prox = false;
        self.tip_down = false;
        self.just_down = false;
        self.just_up = false;
        self.stylus1_down = false;
        self.stylus2_down = false;
        self.dirty = false;
    }

    #[inline]
    fn active_tool(&self) -> StylusTool {
        if self.rubber_in_prox {
            StylusTool::Rubber
        } else {
            StylusTool::Pen
        }
    }

    fn build_sample(&self, time_ms: u64, geom: SurfaceGeometry, zero_pressure: bool) -> StylusSample {
        let (x, y) = self
            .calibration
            .map_to_physical(self.raw_x, self.raw_y, geom);
        let (pressure, max_pressure) = if zero_pressure {
            let (_, max_p) = self.calibration.map_pressure(self.calibration.min_pressure);
            (0, max_p)
        } else {
            self.calibration.map_pressure(self.raw_pressure)
        };
        let (tilt_x, tilt_y) =
            self.calibration
                .map_tilt(self.raw_tilt_x, self.raw_tilt_y, geom.rotation);
        let distance = self.calibration.map_distance(self.raw_distance);
        StylusSample {
            x,
            y,
            pressure,
            max_pressure,
            tilt_x,
            tilt_y,
            distance,
            tool: self.active_tool(),
            side_button: self.stylus1_down || self.stylus2_down,
            time_ms,
        }
    }

    /// Feed a raw tuple `(event_type, code, value, time_ms)` into the decoder.
    #[inline]
    pub fn feed_raw(
        &mut self,
        event_type: u16,
        code: u16,
        value: i32,
        time_ms: u64,
        geom: SurfaceGeometry,
        out: &mut Vec<StylusEvent>,
    ) {
        self.feed(RawEvdevEvent::new(time_ms, event_type, code, value), geom, out);
    }

    /// Feed a slice of [`RawEvdevEvent`] records in order.
    pub fn feed_batch(
        &mut self,
        events: &[RawEvdevEvent],
        geom: SurfaceGeometry,
        out: &mut Vec<StylusEvent>,
    ) {
        for &ev in events {
            self.feed(ev, geom, out);
        }
    }

    /// Feed one raw `evdev` record, emitting decoded [`StylusEvent`]s on
    /// `EV_SYN / SYN_REPORT` or cleanly unwinding active state on `SYN_DROPPED`.
    pub fn feed(&mut self, ev: RawEvdevEvent, geom: SurfaceGeometry, out: &mut Vec<StylusEvent>) {
        match ev.event_type {
            EV_ABS => match ev.code {
                ABS_X => {
                    self.raw_x = ev.value;
                    self.dirty = true;
                }
                ABS_Y => {
                    self.raw_y = ev.value;
                    self.dirty = true;
                }
                ABS_PRESSURE => {
                    self.raw_pressure = ev.value;
                    self.dirty = true;
                }
                ABS_DISTANCE => {
                    self.raw_distance = ev.value;
                    self.dirty = true;
                }
                ABS_TILT_X => {
                    self.raw_tilt_x = ev.value;
                    self.dirty = true;
                }
                ABS_TILT_Y => {
                    self.raw_tilt_y = ev.value;
                    self.dirty = true;
                }
                _ => {}
            },
            EV_KEY => match ev.code {
                BTN_TOOL_PEN => {
                    self.pen_in_prox = ev.value != 0;
                    self.dirty = true;
                }
                BTN_TOOL_RUBBER => {
                    self.rubber_in_prox = ev.value != 0;
                    self.dirty = true;
                }
                BTN_TOUCH => {
                    if ev.value != 0 {
                        if !self.tip_down {
                            self.tip_down = true;
                            self.just_down = true;
                        }
                    } else if self.tip_down {
                        self.tip_down = false;
                        self.just_up = true;
                    }
                    self.dirty = true;
                }
                BTN_STYLUS => {
                    self.stylus1_down = ev.value != 0;
                    self.dirty = true;
                }
                BTN_STYLUS2 => {
                    self.stylus2_down = ev.value != 0;
                    self.dirty = true;
                }
                _ => {}
            },
            EV_SYN => match ev.code {
                SYN_DROPPED => {
                    let was_down = self.tip_down;
                    let had_prox = self.was_in_prox || self.pen_in_prox || self.rubber_in_prox;
                    if was_down {
                        out.push(StylusEvent::Up(self.build_sample(ev.time_ms, geom, true)));
                    }
                    if was_down || had_prox {
                        out.push(StylusEvent::HoverEnd {
                            time_ms: ev.time_ms,
                        });
                    }
                    self.reset();
                }
                SYN_REPORT => {
                    let time_ms = ev.time_ms;
                    let explicit_prox = self.pen_in_prox || self.rubber_in_prox;
                    let in_prox = explicit_prox || self.tip_down;

                    if self.just_down && self.just_up {
                        let down_sample = self.build_sample(time_ms, geom, false);
                        let up_sample = self.build_sample(time_ms, geom, true);
                        out.push(StylusEvent::Down(down_sample));
                        out.push(StylusEvent::Up(up_sample));
                    } else if self.just_down {
                        out.push(StylusEvent::Down(self.build_sample(time_ms, geom, false)));
                    } else if self.just_up {
                        out.push(StylusEvent::Up(self.build_sample(time_ms, geom, false)));
                    } else if self.tip_down && self.dirty {
                        out.push(StylusEvent::Move(self.build_sample(time_ms, geom, false)));
                    } else if in_prox && (!self.was_in_prox || self.dirty) {
                        out.push(StylusEvent::Hover(self.build_sample(time_ms, geom, false)));
                    }

                    // If tool proximity dropped while tip_down was never explicitly released,
                    // unwind cleanly before emitting HoverEnd.
                    if self.was_in_prox && !explicit_prox && !self.just_up && self.tip_down {
                        self.tip_down = false;
                        out.push(StylusEvent::Up(self.build_sample(time_ms, geom, true)));
                        out.push(StylusEvent::HoverEnd { time_ms });
                        self.was_in_prox = false;
                    } else if self.was_in_prox && !in_prox {
                        out.push(StylusEvent::HoverEnd { time_ms });
                        self.was_in_prox = false;
                    } else {
                        self.was_in_prox = in_prox;
                    }

                    self.just_down = false;
                    self.just_up = false;
                    self.dirty = false;
                }
                _ => {}
            },
            _ => {}
        }
    }
}

/// Deterministic palm-rejection gate suppressing capacitive touch while the EMR
/// stylus is hovering/drawing and during a configurable post-exit cooldown
/// (default `150ms`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PalmRejectionGate {
    cooldown_ms: u64,
    stylus_active: bool,
    suppress_until_ms: Option<u64>,
    suppressed_touch_count: u64,
}

impl Default for PalmRejectionGate {
    fn default() -> Self {
        Self::new(DEFAULT_PALM_COOLDOWN_MS)
    }
}

impl PalmRejectionGate {
    pub const fn new(cooldown_ms: u64) -> Self {
        Self {
            cooldown_ms,
            stylus_active: false,
            suppress_until_ms: None,
            suppressed_touch_count: 0,
        }
    }

    #[inline]
    pub const fn cooldown_ms(&self) -> u64 {
        self.cooldown_ms
    }

    pub fn set_cooldown_ms(&mut self, cooldown_ms: u64) {
        self.cooldown_ms = cooldown_ms;
    }

    #[inline]
    pub const fn is_stylus_active(&self) -> bool {
        self.stylus_active
    }

    #[inline]
    pub const fn suppressed_touch_count(&self) -> u64 {
        self.suppressed_touch_count
    }

    /// Update gate state from an incoming [`StylusEvent`].
    pub fn on_stylus_event(&mut self, event: &StylusEvent) {
        match *event {
            StylusEvent::Hover(s) | StylusEvent::Down(s) | StylusEvent::Move(s) => {
                self.stylus_active = true;
                self.suppress_until_ms = Some(s.time_ms.saturating_add(self.cooldown_ms));
            }
            StylusEvent::Up(s) => {
                self.stylus_active = false;
                self.suppress_until_ms = Some(s.time_ms.saturating_add(self.cooldown_ms));
            }
            StylusEvent::HoverEnd { time_ms } => {
                self.stylus_active = false;
                self.suppress_until_ms = Some(time_ms.saturating_add(self.cooldown_ms));
            }
        }
    }

    /// Return `true` iff capacitive touch at timestamp `now_ms` must be suppressed.
    #[inline]
    pub fn is_touch_suppressed(&self, now_ms: u64) -> bool {
        self.stylus_active || self.suppress_until_ms.is_some_and(|until| now_ms < until)
    }

    /// Evaluate whether capacitive touch at `now_ms` is allowed through.
    /// Increments [`Self::suppressed_touch_count`] whenever a touch is rejected.
    #[inline]
    pub fn allow_touch(&mut self, now_ms: u64) -> bool {
        if self.is_touch_suppressed(now_ms) {
            self.suppressed_touch_count = self.suppressed_touch_count.saturating_add(1);
            false
        } else {
            true
        }
    }

    /// Clear active stylus and cooldown state (e.g. across device sleep/wake).
    pub fn reset(&mut self) {
        self.stylus_active = false;
        self.suppress_until_ms = None;
    }
}

/// Compact vector sample stored inside a [`StylusStroke`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StylusPoint {
    pub x: i32,
    pub y: i32,
    pub pressure: u16,
    pub tilt_x: i16,
    pub tilt_y: i16,
    pub time_ms: u64,
}

impl StylusPoint {
    #[inline]
    pub const fn from_sample(sample: StylusSample) -> Self {
        Self {
            x: sample.x,
            y: sample.y,
            pressure: sample.pressure,
            tilt_x: sample.tilt_x,
            tilt_y: sample.tilt_y,
            time_ms: sample.time_ms,
        }
    }
}

/// Compact recorded stylus stroke with incrementally maintained physical bounding box.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StylusStroke {
    pub tool: StylusTool,
    pub max_pressure: u16,
    /// Minimum brush diameter in quarter-pixels (`width_px * 4`).
    pub min_width_q2: u16,
    /// Maximum brush diameter in quarter-pixels (`width_px * 4`).
    pub max_width_q2: u16,
    /// Eraser radius in quarter-pixels (`radius_px * 4`).
    pub eraser_radius_q2: u16,
    pub ink_luma: u8,
    pub points: Vec<StylusPoint>,
    pub bounds: Option<PhysicalRect>,
}

impl StylusStroke {
    pub fn new(
        tool: StylusTool,
        max_pressure: u16,
        min_width_px: f32,
        max_width_px: f32,
        eraser_radius_px: f32,
        ink_luma: u8,
    ) -> Self {
        Self {
            tool,
            max_pressure,
            min_width_q2: (min_width_px.max(0.5) * 4.0).round() as u16,
            max_width_q2: (max_width_px.max(0.5) * 4.0).round() as u16,
            eraser_radius_q2: (eraser_radius_px.max(1.0) * 4.0).round() as u16,
            ink_luma,
            points: Vec::with_capacity(64),
            bounds: None,
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.points.len()
    }

    #[inline]
    pub const fn bounds(&self) -> Option<PhysicalRect> {
        self.bounds
    }

    #[inline]
    fn point_radius_px(&self, pressure: u16) -> f32 {
        match self.tool {
            StylusTool::Rubber => f32::from(self.eraser_radius_q2) * 0.25,
            StylusTool::Pen => {
                let min_d = f32::from(self.min_width_q2) * 0.25;
                let max_d = f32::from(self.max_width_q2).max(f32::from(self.min_width_q2)) * 0.25;
                let t = if self.max_pressure == 0 {
                    0.5
                } else {
                    (f32::from(pressure) / f32::from(self.max_pressure)).clamp(0.0, 1.0)
                };
                ((min_d + (max_d - min_d) * t) * 0.5).max(0.5)
            }
        }
    }

    /// Append a point and expand the stroke's padded physical bounding box.
    pub fn push(&mut self, point: StylusPoint) {
        let pad = (self.point_radius_px(point.pressure).ceil() as i32) + 2;
        let pt_rect = PhysicalRect {
            x: point.x.saturating_sub(pad),
            y: point.y.saturating_sub(pad),
            width: (pad * 2 + 1).max(1) as u32,
            height: (pad * 2 + 1).max(1) as u32,
        };
        self.bounds = Some(match self.bounds {
            Some(prev) => prev.union(pt_rect),
            None => pt_rect,
        });
        self.points.push(point);
    }
}

/// Configuration for [`InkFastPath`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InkConfig {
    /// Minimum pen diameter in physical pixels at zero pressure.
    pub min_width_px: f32,
    /// Maximum pen diameter in physical pixels at full pressure.
    pub max_width_px: f32,
    /// Eraser disc radius in physical pixels when using [`StylusTool::Rubber`].
    pub eraser_radius_px: f32,
    /// Canonical ink luma (`0` = black ink, `255` = white ink on dark paper).
    pub ink_luma: u8,
    /// Fallback paper luma used by rubber eraser when no clean snapshot is supplied.
    pub paper_luma: u8,
    /// Fast partial waveform emitted during live writing (`A2` or `DU`).
    pub flush_waveform: RefreshWaveform,
    /// Minimum interval between fast partial flush requests (default `14ms`).
    pub flush_interval_ms: u64,
    /// Post-lift idle delay before emitting a `GL16` anti-aliased refine pass (default `300ms`).
    pub refine_delay_ms: u64,
    /// High-quality grayscale waveform used for the post-lift refine pass (default `GL16`).
    pub refine_waveform: RefreshWaveform,
}

impl Default for InkConfig {
    fn default() -> Self {
        Self {
            min_width_px: 1.5,
            max_width_px: 7.0,
            eraser_radius_px: 14.0,
            ink_luma: 0,
            paper_luma: 255,
            flush_waveform: RefreshWaveform::A2,
            flush_interval_ms: DEFAULT_INK_FLUSH_INTERVAL_MS,
            refine_delay_ms: DEFAULT_INK_REFINE_DELAY_MS,
            refine_waveform: RefreshWaveform::Gl16,
        }
    }
}

/// Alias for [`InkConfig`] used by [`crate::kindle_loop::EventLoopCore::enable_ink_fast_path`].
pub type InkFastPathConfig = InkConfig;

/// Partial EPDC refresh request emitted by [`InkFastPath`] (4px-aligned in
/// upright physical canvas coordinates).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InkFlushRequest {
    pub rect: PhysicalRect,
    pub waveform: RefreshWaveform,
}

impl InkFlushRequest {
    /// Convert this direct ink flush request into a [`crate::diff::DamageRegion`]
    /// suitable for [`crate::runtime::DisplayBackend::present_direct_region`].
    #[inline]
    pub const fn to_damage_region(self) -> crate::diff::DamageRegion {
        let class = match self.waveform {
            RefreshWaveform::A2 | RefreshWaveform::Du => crate::types::SurfaceClass::Binary,
            _ => crate::types::SurfaceClass::UiGray,
        };
        crate::diff::DamageRegion {
            rect: self.rect,
            class,
            waveform: self.waveform,
            flashing: false,
            animation: None,
        }
    }
}

/// Replay persisted [`StylusStroke`]s onto `surface` using the same anti-aliased
/// Catmull-Rom rasterizer used by [`InkFastPath::poll_refine`], returning the
/// 4px-aligned union [`crate::diff::DamageRegion`] (`GL16` / `UiGray`) ready for
/// [`crate::runtime::DisplayBackend::present_direct_region`].
///
/// Replaces duplicated app-level stroke rasterizers across `weread` and `legado-kindle`.
pub fn replay_saved_strokes(
    surface: &mut PhysicalSurface<'_>,
    strokes: &[StylusStroke],
    paper_luma: u8,
) -> Option<crate::diff::DamageRegion> {
    let canvas_w = surface.width();
    let canvas_h = surface.height();
    if strokes.is_empty() || canvas_w == 0 || canvas_h == 0 {
        return None;
    }
    let full_clip = PhysicalRect {
        x: 0,
        y: 0,
        width: canvas_w,
        height: canvas_h,
    };
    let mut union_rect: Option<PhysicalRect> = None;
    for stroke in strokes {
        if stroke.points.is_empty() {
            continue;
        }
        rasterize_stroke_refined(surface, None, stroke, full_clip, paper_luma);
        if let Some(bounds) = stroke.bounds() {
            let aligned = align_rect_4px(bounds, canvas_w, canvas_h);
            if aligned.width > 0 && aligned.height > 0 {
                union_rect = Some(match union_rect {
                    Some(prev) => prev.union(aligned),
                    None => aligned,
                });
            }
        }
    }
    union_rect.map(|rect| crate::diff::DamageRegion {
        rect,
        class: crate::types::SurfaceClass::UiGray,
        waveform: RefreshWaveform::Gl16,
        flashing: false,
        animation: None,
    })
}

/// Rasterize normalized [`crate::types::InkStrokeOverlay`] strokes projected
/// into physical `rect`, clipped strictly to `clip` (used by `PhysicalSurface`
/// when painting `PaintCmd::DrawInkStrokes` per dirty tile).
pub(crate) fn rasterize_overlay_strokes(
    surface: &mut PhysicalSurface<'_>,
    rect: crate::types::RectI32,
    clip: crate::types::RectI32,
    strokes: &[crate::types::InkStrokeOverlay],
    ink_luma: u8,
    paper_luma: u8,
) {
    let vis = rect.intersect(clip).intersect(surface.bounds());
    if vis.is_empty() || strokes.is_empty() {
        return;
    }
    let phys_clip = PhysicalRect {
        x: vis.x,
        y: vis.y,
        width: vis.w.max(0) as u32,
        height: vis.h.max(0) as u32,
    };
    let w_f = (rect.w.max(1)) as f32;
    let h_f = (rect.h.max(1)) as f32;
    for ov in strokes {
        if ov.points.is_empty() {
            continue;
        }
        let tool = if ov.is_eraser {
            StylusTool::Rubber
        } else {
            StylusTool::Pen
        };
        let width_px = ov.width_px.clamp(0.5, 40.0);
        let mut stroke = StylusStroke::new(
            tool,
            4095,
            width_px * 0.6,
            width_px * 1.4,
            (width_px * 2.5).max(8.0),
            ink_luma,
        );
        for &(xn, yn, pressure) in ov.points.iter() {
            let px = rect.x + ((f32::from(xn) / 65_535.0) * w_f).round() as i32;
            let py = rect.y + ((f32::from(yn) / 65_535.0) * h_f).round() as i32;
            stroke.push(StylusPoint {
                x: px,
                y: py,
                pressure,
                tilt_x: 0,
                tilt_y: 0,
                time_ms: 0,
            });
        }
        rasterize_stroke_refined(surface, None, &stroke, phys_clip, paper_luma);
    }
}

/// Direct-to-[`PhysicalSurface`] low-latency ink rasterizer bypassing
/// `FrameArena`, `DisplayList`, and `TileDiffer`.
#[derive(Clone, Debug)]
pub struct InkFastPath {
    config: InkConfig,
    active_stroke: Option<StylusStroke>,
    strokes: Vec<StylusStroke>,
    refined_count: usize,
    pending_dirty: Option<PhysicalRect>,
    last_flush_ms: Option<u64>,
    pending_refine_rect: Option<PhysicalRect>,
    refine_due_ms: Option<u64>,
}

impl Default for InkFastPath {
    fn default() -> Self {
        Self::new(InkConfig::default())
    }
}

impl InkFastPath {
    pub fn new(config: InkConfig) -> Self {
        Self {
            config,
            active_stroke: None,
            strokes: Vec::new(),
            refined_count: 0,
            pending_dirty: None,
            last_flush_ms: None,
            pending_refine_rect: None,
            refine_due_ms: None,
        }
    }

    #[inline]
    pub const fn config(&self) -> &InkConfig {
        &self.config
    }

    pub fn set_config(&mut self, config: InkConfig) {
        self.config = config;
    }

    #[inline]
    pub fn strokes(&self) -> &[StylusStroke] {
        &self.strokes
    }

    #[inline]
    pub fn active_stroke(&self) -> Option<&StylusStroke> {
        self.active_stroke.as_ref()
    }

    #[inline]
    pub const fn pending_dirty(&self) -> Option<PhysicalRect> {
        self.pending_dirty
    }

    /// Timestamp (ms) at which the next `GL16` refine pass is scheduled, if any.
    #[inline]
    pub const fn next_refine_deadline_ms(&self) -> Option<u64> {
        self.refine_due_ms
    }

    /// Relative delay in milliseconds from `reference_ms` (in the same event
    /// clock domain) until the next `GL16` refine pass is due, if scheduled.
    #[inline]
    pub const fn next_refine_delay_ms(&self, reference_ms: u64) -> Option<u64> {
        match self.refine_due_ms {
            Some(due) => Some(due.saturating_sub(reference_ms)),
            None => None,
        }
    }

    /// Return `true` if any recorded stroke (or active stroke) intersects `rect`.
    pub fn has_strokes_intersecting(&self, rect: PhysicalRect) -> bool {
        self.strokes
            .iter()
            .chain(self.active_stroke.iter())
            .any(|stroke| stroke.bounds().is_some_and(|b| rects_intersect(b, rect)))
    }

    /// Re-rasterize all recorded strokes that intersect any rectangle in `rects`
    /// onto `surface` (e.g., after the UI repaints tiles underneath ink).
    /// Returns a 4px-aligned `InkFlushRequest` covering the union of replayed
    /// rectangles if at least one stroke intersected.
    pub fn replay_strokes_over_rects(
        &self,
        surface: &mut PhysicalSurface<'_>,
        rects: &[PhysicalRect],
        clean_snapshot: Option<&[u8]>,
    ) -> Option<InkFlushRequest> {
        if self.strokes.is_empty() && self.active_stroke.is_none() {
            return None;
        }
        let valid_snapshot = clean_snapshot.filter(|snap| {
            snap.len() >= surface.stride().saturating_mul(surface.fb_height() as usize)
        });
        let mut union_rect: Option<PhysicalRect> = None;
        for &rect in rects {
            let aligned = align_rect_4px(rect, surface.width(), surface.height());
            if aligned.width == 0 || aligned.height == 0 {
                continue;
            }
            let mut hit = false;
            for stroke in self.strokes.iter().chain(self.active_stroke.iter()) {
                if stroke
                    .bounds()
                    .is_some_and(|b| rects_intersect(b, aligned))
                {
                    rasterize_stroke_refined(
                        surface,
                        valid_snapshot,
                        stroke,
                        aligned,
                        self.config.paper_luma,
                    );
                    hit = true;
                }
            }
            if hit {
                union_rect = Some(match union_rect {
                    Some(prev) => prev.union(aligned),
                    None => aligned,
                });
            }
        }
        union_rect.map(|rect| InkFlushRequest {
            rect,
            waveform: self.config.refine_waveform,
        })
    }

    /// Clear all recorded strokes and pending flush/refine state.
    pub fn clear(&mut self) {
        self.active_stroke = None;
        self.strokes.clear();
        self.refined_count = 0;
        self.pending_dirty = None;
        self.last_flush_ms = None;
        self.pending_refine_rect = None;
        self.refine_due_ms = None;
    }

    /// Process a [`StylusEvent`], rasterizing live binary draft ink (or rubber
    /// erasure) directly into `surface` and returning a 4px-aligned fast
    /// `A2`/`DU` [`InkFlushRequest`] whenever the throttle window elapses (or
    /// immediately on `Up`).
    ///
    /// `clean_snapshot`, when provided, must match `surface.stride() * surface.fb_height()`
    /// in the same native framebuffer byte layout so rubber strokes restore the
    /// underlying book/page pixels verbatim.
    pub fn handle_stylus_event(
        &mut self,
        event: &StylusEvent,
        surface: &mut PhysicalSurface<'_>,
        clean_snapshot: Option<&[u8]>,
    ) -> Option<InkFlushRequest> {
        let canvas_w = surface.width();
        let canvas_h = surface.height();
        match *event {
            StylusEvent::Hover(_) | StylusEvent::HoverEnd { .. } => {
                self.poll_flush(event.time_ms(), canvas_w, canvas_h)
            }
            StylusEvent::Down(sample) => {
                // Postpone any pending GL16 refine pass while the user resumes writing.
                self.refine_due_ms = None;
                let mut stroke = StylusStroke::new(
                    sample.tool,
                    sample.max_pressure,
                    self.config.min_width_px,
                    self.config.max_width_px,
                    self.config.eraser_radius_px,
                    self.config.ink_luma,
                );
                let pt = StylusPoint::from_sample(sample);
                let radius = stroke.point_radius_px(pt.pressure);
                stroke.push(pt);

                self.stamp_draft(
                    surface,
                    clean_snapshot,
                    pt.x as f32,
                    pt.y as f32,
                    radius,
                    sample.tool,
                );
                self.active_stroke = Some(stroke);
                self.poll_flush(sample.time_ms, canvas_w, canvas_h)
            }
            StylusEvent::Move(sample) => {
                if self.active_stroke.is_none() {
                    return self.handle_stylus_event(
                        &StylusEvent::Down(sample),
                        surface,
                        clean_snapshot,
                    );
                }
                let pt = StylusPoint::from_sample(sample);
                let (tool, p0, p1, p2, p3, r0, r1, r2, r3) = {
                    let stroke = self.active_stroke.as_mut().expect("checked above");
                    stroke.push(pt);
                    let n = stroke.points.len();
                    let p2 = stroke.points[n - 1];
                    let p1 = stroke.points[n - 2];
                    let p0 = if n >= 3 { stroke.points[n - 3] } else { p1 };
                    // Linearly extrapolated phantom next point gives C1 continuity with zero sample lag.
                    let p3 = StylusPoint {
                        x: p2.x.saturating_mul(2).saturating_sub(p1.x),
                        y: p2.y.saturating_mul(2).saturating_sub(p1.y),
                        pressure: p2.pressure,
                        tilt_x: p2.tilt_x,
                        tilt_y: p2.tilt_y,
                        time_ms: p2.time_ms,
                    };
                    (
                        stroke.tool,
                        p0,
                        p1,
                        p2,
                        p3,
                        stroke.point_radius_px(p0.pressure),
                        stroke.point_radius_px(p1.pressure),
                        stroke.point_radius_px(p2.pressure),
                        stroke.point_radius_px(p3.pressure),
                    )
                };
                self.rasterize_catmull_rom_span_draft(
                    surface,
                    clean_snapshot,
                    (p0, r0),
                    (p1, r1),
                    (p2, r2),
                    (p3, r3),
                    tool,
                );
                self.poll_flush(sample.time_ms, canvas_w, canvas_h)
            }
            StylusEvent::Up(sample) => {
                if let Some(mut stroke) = self.active_stroke.take() {
                    let pt = StylusPoint::from_sample(sample);
                    if stroke
                        .points
                        .last()
                        .is_none_or(|last| last.x != pt.x || last.y != pt.y)
                    {
                        let n_before = stroke.points.len();
                        let p1 = stroke.points[n_before - 1];
                        let p0 = if n_before >= 2 {
                            stroke.points[n_before - 2]
                        } else {
                            p1
                        };
                        stroke.push(pt);
                        let r0 = stroke.point_radius_px(p0.pressure);
                        let r1 = stroke.point_radius_px(p1.pressure);
                        let r2 = stroke.point_radius_px(pt.pressure);
                        self.rasterize_catmull_rom_span_draft(
                            surface,
                            clean_snapshot,
                            (p0, r0),
                            (p1, r1),
                            (pt, r2),
                            (pt, r2),
                            stroke.tool,
                        );
                    }
                    if let Some(bounds) = stroke.bounds() {
                        self.pending_refine_rect = Some(match self.pending_refine_rect {
                            Some(prev) => prev.union(bounds),
                            None => bounds,
                        });
                        self.refine_due_ms =
                            Some(sample.time_ms.saturating_add(self.config.refine_delay_ms));
                    }
                    self.strokes.push(stroke);
                }
                self.force_flush(sample.time_ms, canvas_w, canvas_h)
            }
        }
    }

    /// Emit a throttled 4px-aligned fast partial flush request if dirty pixels
    /// exist and at least `flush_interval_ms` has elapsed since the previous flush.
    pub fn poll_flush(
        &mut self,
        now_ms: u64,
        canvas_w: u32,
        canvas_h: u32,
    ) -> Option<InkFlushRequest> {
        self.pending_dirty?;
        if let Some(last) = self.last_flush_ms
            && now_ms.saturating_sub(last) < self.config.flush_interval_ms
        {
            return None;
        }
        self.force_flush(now_ms, canvas_w, canvas_h)
    }

    /// Immediately emit and clear any accumulated 4px-aligned dirty region.
    pub fn force_flush(
        &mut self,
        now_ms: u64,
        canvas_w: u32,
        canvas_h: u32,
    ) -> Option<InkFlushRequest> {
        let raw = self.pending_dirty.take()?;
        let aligned = align_rect_4px(raw, canvas_w, canvas_h);
        if aligned.width == 0 || aligned.height == 0 {
            return None;
        }
        self.last_flush_ms = Some(now_ms);
        Some(InkFlushRequest {
            rect: aligned,
            waveform: self.config.flush_waveform,
        })
    }

    /// Check whether the post-lift `GL16` refine pass is due at `now_ms`.
    /// When due, redraws affected strokes with smooth anti-aliased Catmull-Rom
    /// grayscale coverage into `surface` and emits a 4px-aligned `GL16`
    /// [`InkFlushRequest`].
    pub fn poll_refine(
        &mut self,
        now_ms: u64,
        surface: &mut PhysicalSurface<'_>,
        clean_snapshot: Option<&[u8]>,
    ) -> Option<InkFlushRequest> {
        let due = self.refine_due_ms?;
        if now_ms < due || self.active_stroke.is_some() {
            return None;
        }
        self.refine_due_ms = None;
        let raw_rect = self.pending_refine_rect.take()?;
        let aligned = align_rect_4px(raw_rect, surface.width(), surface.height());
        if aligned.width == 0 || aligned.height == 0 {
            self.refined_count = self.strokes.len();
            return None;
        }

        let valid_snapshot = clean_snapshot.filter(|snap| {
            snap.len() >= surface.stride().saturating_mul(surface.fb_height() as usize)
        });

        if let Some(snap) = valid_snapshot {
            restore_rect_from_snapshot(surface, snap, aligned);
            for stroke in &self.strokes {
                if stroke
                    .bounds()
                    .is_some_and(|b| rects_intersect(b, aligned))
                {
                    rasterize_stroke_refined(
                        surface,
                        Some(snap),
                        stroke,
                        aligned,
                        self.config.paper_luma,
                    );
                }
            }
        } else {
            for stroke in &self.strokes[self.refined_count..] {
                rasterize_stroke_refined(surface, None, stroke, aligned, self.config.paper_luma);
            }
        }

        self.refined_count = self.strokes.len();
        Some(InkFlushRequest {
            rect: aligned,
            waveform: self.config.refine_waveform,
        })
    }

    fn mark_dirty_circle(&mut self, cx: f32, cy: f32, radius: f32, canvas_w: u32, canvas_h: u32) {
        let pad = radius.ceil() as i32 + 1;
        let x0 = (cx.floor() as i32 - pad).max(0);
        let y0 = (cy.floor() as i32 - pad).max(0);
        let x1 = (cx.ceil() as i32 + pad + 1).min(canvas_w as i32);
        let y1 = (cy.ceil() as i32 + pad + 1).min(canvas_h as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let rect = PhysicalRect {
            x: x0,
            y: y0,
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        };
        self.pending_dirty = Some(match self.pending_dirty {
            Some(prev) => prev.union(rect),
            None => rect,
        });
    }

    fn stamp_draft(
        &mut self,
        surface: &mut PhysicalSurface<'_>,
        clean_snapshot: Option<&[u8]>,
        cx: f32,
        cy: f32,
        radius: f32,
        tool: StylusTool,
    ) {
        let cw = surface.width();
        let ch = surface.height();
        let r = radius.max(0.5);
        let r_sq = r * r;
        let x0 = (cx - r).floor().max(0.0) as i32;
        let y0 = (cy - r).floor().max(0.0) as i32;
        let x1 = ((cx + r).ceil() as i32).min(cw as i32 - 1);
        let y1 = ((cy + r).ceil() as i32).min(ch as i32 - 1);
        if x1 < x0 || y1 < y0 {
            return;
        }

        match tool {
            StylusTool::Pen => {
                let ink = self.config.ink_luma;
                for y in y0..=y1 {
                    let dy = (y as f32) - cy;
                    let dy_sq = dy * dy;
                    for x in x0..=x1 {
                        let dx = (x as f32) - cx;
                        if dx * dx + dy_sq <= r_sq {
                            surface.put_luma(x, y, ink);
                        }
                    }
                }
            }
            StylusTool::Rubber => {
                let valid_snap = clean_snapshot.filter(|snap| {
                    snap.len() >= surface.stride().saturating_mul(surface.fb_height() as usize)
                });
                let stride = surface.stride();
                let inv = surface.inverted_gray8();
                let paper = self.config.paper_luma;
                for y in y0..=y1 {
                    let dy = (y as f32) - cy;
                    let dy_sq = dy * dy;
                    for x in x0..=x1 {
                        let dx = (x as f32) - cx;
                        if dx * dx + dy_sq <= r_sq {
                            let luma = if let Some(snap) = valid_snap
                                && let Some((fx, fy)) = surface.map_point(x, y)
                            {
                                encode_native_gray(snap[(fy as usize) * stride + (fx as usize)], inv)
                            } else {
                                paper
                            };
                            surface.put_luma(x, y, luma);
                        }
                    }
                }
            }
        }
        self.mark_dirty_circle(cx, cy, r, cw, ch);
    }

    #[allow(clippy::too_many_arguments)]
    fn rasterize_catmull_rom_span_draft(
        &mut self,
        surface: &mut PhysicalSurface<'_>,
        clean_snapshot: Option<&[u8]>,
        p0: (StylusPoint, f32),
        p1: (StylusPoint, f32),
        p2: (StylusPoint, f32),
        p3: (StylusPoint, f32),
        tool: StylusTool,
    ) {
        let dx = (p2.0.x - p1.0.x) as f32;
        let dy = (p2.0.y - p1.0.y) as f32;
        let dist = (dx * dx + dy * dy).sqrt();
        let steps = (dist / 1.0).ceil().clamp(1.0, 128.0) as usize;
        for step in 1..=steps {
            let u = (step as f32) / (steps as f32);
            let x = catmull_rom(
                p0.0.x as f32,
                p1.0.x as f32,
                p2.0.x as f32,
                p3.0.x as f32,
                u,
            );
            let y = catmull_rom(
                p0.0.y as f32,
                p1.0.y as f32,
                p2.0.y as f32,
                p3.0.y as f32,
                u,
            );
            let r = catmull_rom(p0.1, p1.1, p2.1, p3.1, u).max(0.5);
            self.stamp_draft(surface, clean_snapshot, x, y, r, tool);
        }
    }
}

/// Evaluate uniform Catmull-Rom spline at `u in [0.0, 1.0]` between `v1` and `v2`.
/// At `u = 0.5`, this yields the exact Catmull-Rom midpoint `(-v0 + 9*v1 + 9*v2 - v3) / 16`.
#[inline]
pub fn catmull_rom(v0: f32, v1: f32, v2: f32, v3: f32, u: f32) -> f32 {
    let u2 = u * u;
    let u3 = u2 * u;
    0.5 * ((2.0 * v1)
        + (-v0 + v2) * u
        + (2.0 * v0 - 5.0 * v1 + 4.0 * v2 - v3) * u2
        + (-v0 + 3.0 * v1 - 3.0 * v2 + v3) * u3)
}

/// Expand `rect` outward to 4px boundaries clamped to `(max_w, max_h)` (EPDC
/// alignment requirement for crisp partial refreshes).
pub fn align_rect_4px(rect: PhysicalRect, max_w: u32, max_h: u32) -> PhysicalRect {
    if rect.width == 0 || rect.height == 0 || max_w == 0 || max_h == 0 {
        return PhysicalRect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
    }
    let x0_raw = rect.x.max(0) as u32;
    let y0_raw = rect.y.max(0) as u32;
    let x1_raw = (i64::from(rect.x) + i64::from(rect.width))
        .clamp(0, i64::from(max_w)) as u32;
    let y1_raw = (i64::from(rect.y) + i64::from(rect.height))
        .clamp(0, i64::from(max_h)) as u32;
    if x1_raw <= x0_raw || y1_raw <= y0_raw {
        return PhysicalRect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
    }
    let x0 = x0_raw & !3;
    let y0 = y0_raw & !3;
    let x1 = (x1_raw.saturating_add(3) & !3).min(max_w);
    let y1 = (y1_raw.saturating_add(3) & !3).min(max_h);
    PhysicalRect {
        x: x0 as i32,
        y: y0 as i32,
        width: x1.saturating_sub(x0),
        height: y1.saturating_sub(y0),
    }
}

#[inline]
fn rects_intersect(a: PhysicalRect, b: PhysicalRect) -> bool {
    let ax1 = i64::from(a.x) + i64::from(a.width);
    let ay1 = i64::from(a.y) + i64::from(a.height);
    let bx1 = i64::from(b.x) + i64::from(b.width);
    let by1 = i64::from(b.y) + i64::from(b.height);
    i64::from(a.x) < bx1 && ax1 > i64::from(b.x) && i64::from(a.y) < by1 && ay1 > i64::from(b.y)
}

fn restore_rect_from_snapshot(
    surface: &mut PhysicalSurface<'_>,
    snapshot: &[u8],
    rect: PhysicalRect,
) {
    let stride = surface.stride();
    let inv = surface.inverted_gray8();
    let x0 = rect.x.max(0);
    let y0 = rect.y.max(0);
    let x1 = (i64::from(rect.x) + i64::from(rect.width)).min(i64::from(surface.width())) as i32;
    let y1 = (i64::from(rect.y) + i64::from(rect.height)).min(i64::from(surface.height())) as i32;
    for y in y0..y1 {
        for x in x0..x1 {
            if let Some((fx, fy)) = surface.map_point(x, y) {
                let luma = encode_native_gray(snapshot[(fy as usize) * stride + (fx as usize)], inv);
                surface.put_luma(x, y, luma);
            }
        }
    }
}

fn rasterize_stroke_refined(
    surface: &mut PhysicalSurface<'_>,
    clean_snapshot: Option<&[u8]>,
    stroke: &StylusStroke,
    clip: PhysicalRect,
    paper_luma: u8,
) {
    let n = stroke.points.len();
    if n == 0 {
        return;
    }
    if n == 1 {
        let p = stroke.points[0];
        let r = stroke.point_radius_px(p.pressure);
        stamp_aa_disc(
            surface,
            clean_snapshot,
            p.x as f32,
            p.y as f32,
            r,
            stroke.tool,
            stroke.ink_luma,
            paper_luma,
            clip,
        );
        return;
    }
    for i in 0..(n - 1) {
        let p0 = stroke.points[i.saturating_sub(1)];
        let p1 = stroke.points[i];
        let p2 = stroke.points[i + 1];
        let p3 = stroke.points[(i + 2).min(n - 1)];
        let r0 = stroke.point_radius_px(p0.pressure);
        let r1 = stroke.point_radius_px(p1.pressure);
        let r2 = stroke.point_radius_px(p2.pressure);
        let r3 = stroke.point_radius_px(p3.pressure);

        let dx = (p2.x - p1.x) as f32;
        let dy = (p2.y - p1.y) as f32;
        let dist = (dx * dx + dy * dy).sqrt();
        let steps = (dist / 0.75).ceil().clamp(1.0, 192.0) as usize;
        let start = if i == 0 { 0 } else { 1 };
        for step in start..=steps {
            let u = (step as f32) / (steps as f32);
            let x = catmull_rom(p0.x as f32, p1.x as f32, p2.x as f32, p3.x as f32, u);
            let y = catmull_rom(p0.y as f32, p1.y as f32, p2.y as f32, p3.y as f32, u);
            let r = catmull_rom(r0, r1, r2, r3, u).max(0.5);
            stamp_aa_disc(
                surface,
                clean_snapshot,
                x,
                y,
                r,
                stroke.tool,
                stroke.ink_luma,
                paper_luma,
                clip,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stamp_aa_disc(
    surface: &mut PhysicalSurface<'_>,
    clean_snapshot: Option<&[u8]>,
    cx: f32,
    cy: f32,
    radius: f32,
    tool: StylusTool,
    ink_luma: u8,
    paper_luma: u8,
    clip: PhysicalRect,
) {
    let r = radius.max(0.5);
    let outer = r + 0.75;
    let clip_x0 = clip.x.max(0);
    let clip_y0 = clip.y.max(0);
    let clip_x1 =
        ((i64::from(clip.x) + i64::from(clip.width)).min(i64::from(surface.width())) as i32) - 1;
    let clip_y1 =
        ((i64::from(clip.y) + i64::from(clip.height)).min(i64::from(surface.height())) as i32) - 1;

    let x0 = ((cx - outer).floor() as i32).max(clip_x0);
    let y0 = ((cy - outer).floor() as i32).max(clip_y0);
    let x1 = ((cx + outer).ceil() as i32).min(clip_x1);
    let y1 = ((cy + outer).ceil() as i32).min(clip_y1);
    if x1 < x0 || y1 < y0 {
        return;
    }

    let stride = surface.stride();
    let inv = surface.inverted_gray8();

    match tool {
        StylusTool::Pen => {
            for y in y0..=y1 {
                let dy = (y as f32) - cy;
                let dy_sq = dy * dy;
                for x in x0..=x1 {
                    let dx = (x as f32) - cx;
                    let dist = (dx * dx + dy_sq).sqrt();
                    let cov = ((r + 0.5 - dist).clamp(0.0, 1.0) * 255.0 + 0.5) as u16;
                    if cov == 0 {
                        continue;
                    }
                    let bg = if let Some(snap) = clean_snapshot
                        && let Some((fx, fy)) = surface.map_point(x, y)
                    {
                        encode_native_gray(snap[(fy as usize) * stride + (fx as usize)], inv)
                    } else {
                        paper_luma
                    };
                    // Monotonic max-coverage merge toward `ink_luma` avoids alpha
                    // compounding across overlapping discs with zero heap allocation.
                    let target = ((u32::from(bg) * (255 - u32::from(cov))
                        + u32::from(ink_luma) * u32::from(cov)
                        + 127)
                        / 255) as u8;
                    if let Some(cur) = surface.get_luma(x, y) {
                        let merged = if ink_luma <= bg {
                            cur.min(target)
                        } else {
                            cur.max(target)
                        };
                        surface.put_luma(x, y, merged);
                    }
                }
            }
        }
        StylusTool::Rubber => {
            let r_sq = r * r;
            for y in y0..=y1 {
                let dy = (y as f32) - cy;
                let dy_sq = dy * dy;
                for x in x0..=x1 {
                    let dx = (x as f32) - cx;
                    if dx * dx + dy_sq <= r_sq {
                        let luma = if let Some(snap) = clean_snapshot
                            && let Some((fx, fy)) = surface.map_point(x, y)
                        {
                            encode_native_gray(snap[(fy as usize) * stride + (fx as usize)], inv)
                        } else {
                            paper_luma
                        };
                        surface.put_luma(x, y, luma);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scribe_geom(rotation: Rotation) -> SurfaceGeometry {
        SurfaceGeometry {
            fb_width: 1860,
            fb_height: 2480,
            stride: 1860,
            rotation,
            inverted_gray8: false,
            scale_factor: 2,
        }
    }

    #[test]
    fn stylus_calibration_round_trips_all_rotations_and_swap_invert_flags() {
        let cal = StylusCalibration::new(0, 1859, 0, 2479, 4095);
        for rotation in [
            Rotation::Deg0,
            Rotation::Deg90,
            Rotation::Deg180,
            Rotation::Deg270,
        ] {
            let geom = scribe_geom(rotation);
            let mut buf = vec![0u8; 1860 * 2480];
            let surf = PhysicalSurface::new(&mut buf, 1860, 2480, 1860, rotation, false);
            let canvas_pt = (312, 745);
            let (fx, fy) = surf.map_point(canvas_pt.0, canvas_pt.1).unwrap();
            let mapped = cal.map_to_physical(fx as i32, fy as i32, geom);
            assert_eq!(mapped, canvas_pt, "rotation {rotation:?}");
        }

        // Test swap_xy + invert_x + invert_y against Deg0 framebuffer.
        let mut swapped = StylusCalibration::new(0, 1000, 0, 2000, 4095);
        swapped.swap_xy = true;
        swapped.invert_x = true;
        swapped.invert_y = true;
        let geom0 = SurfaceGeometry {
            fb_width: 200,
            fb_height: 100,
            stride: 200,
            rotation: Rotation::Deg0,
            inverted_gray8: false,
            scale_factor: 1,
        };
        // raw_x=0 -> swapped ay=0 -> fy=0 -> invert_y -> fy=99
        // raw_y=0 -> swapped ax=0 -> fx=0 -> invert_x -> fx=199
        assert_eq!(swapped.map_to_physical(0, 0, geom0), (199, 99));
        assert_eq!(swapped.map_to_physical(1000, 2000, geom0), (0, 0));

        // Pressure and tilt rotation.
        assert_eq!(cal.map_pressure(2048), (2048, 4095));
        assert_eq!(cal.map_pressure(-50), (0, 4095));
        assert_eq!(cal.map_pressure(9999), (4095, 4095));
        assert_eq!(cal.map_tilt(30, -15, Rotation::Deg0), (30, -15));
        assert_eq!(cal.map_tilt(30, -15, Rotation::Deg90), (-15, -30));
        assert_eq!(cal.map_tilt(30, -15, Rotation::Deg180), (-30, 15));
        assert_eq!(cal.map_tilt(30, -15, Rotation::Deg270), (15, 30));
    }

    #[test]
    fn evdev_stylus_decoder_handles_hover_pen_rubber_side_button_and_syn_dropped() {
        let geom = SurfaceGeometry {
            fb_width: 1000,
            fb_height: 1000,
            stride: 1000,
            rotation: Rotation::Deg0,
            inverted_gray8: false,
            scale_factor: 2,
        };
        let cal = StylusCalibration::new(0, 999, 0, 999, 4095);
        let mut dec = EvdevStylusDecoder::new(cal);
        let mut out = Vec::new();

        let stream = [
            // Pen enters hover proximity
            RawEvdevEvent::new(10, EV_KEY, BTN_TOOL_PEN, 1),
            RawEvdevEvent::new(10, EV_ABS, ABS_X, 200),
            RawEvdevEvent::new(10, EV_ABS, ABS_Y, 300),
            RawEvdevEvent::new(10, EV_ABS, ABS_DISTANCE, 42),
            RawEvdevEvent::new(10, EV_ABS, ABS_TILT_X, 12),
            RawEvdevEvent::new(10, EV_ABS, ABS_TILT_Y, -8),
            RawEvdevEvent::new(10, EV_SYN, SYN_REPORT, 0),
            // Tip touches down with pressure and barrel button pressed
            RawEvdevEvent::new(20, EV_KEY, BTN_TOUCH, 1),
            RawEvdevEvent::new(20, EV_KEY, BTN_STYLUS, 1),
            RawEvdevEvent::new(20, EV_ABS, ABS_PRESSURE, 1800),
            RawEvdevEvent::new(20, EV_ABS, ABS_DISTANCE, 0),
            RawEvdevEvent::new(20, EV_SYN, SYN_REPORT, 0),
            // Tip moves
            RawEvdevEvent::new(30, EV_ABS, ABS_X, 250),
            RawEvdevEvent::new(30, EV_ABS, ABS_Y, 340),
            RawEvdevEvent::new(30, EV_ABS, ABS_PRESSURE, 3000),
            RawEvdevEvent::new(30, EV_SYN, SYN_REPORT, 0),
            // Tip lifts while staying in hover
            RawEvdevEvent::new(40, EV_KEY, BTN_TOUCH, 0),
            RawEvdevEvent::new(40, EV_ABS, ABS_PRESSURE, 0),
            RawEvdevEvent::new(40, EV_KEY, BTN_STYLUS, 0),
            RawEvdevEvent::new(40, EV_SYN, SYN_REPORT, 0),
            // Pen exits proximity
            RawEvdevEvent::new(50, EV_KEY, BTN_TOOL_PEN, 0),
            RawEvdevEvent::new(50, EV_SYN, SYN_REPORT, 0),
            // Rubber enters and touches, then kernel drops events (SYN_DROPPED)
            RawEvdevEvent::new(100, EV_KEY, BTN_TOOL_RUBBER, 1),
            RawEvdevEvent::new(100, EV_KEY, BTN_TOUCH, 1),
            RawEvdevEvent::new(100, EV_ABS, ABS_X, 400),
            RawEvdevEvent::new(100, EV_ABS, ABS_Y, 500),
            RawEvdevEvent::new(100, EV_ABS, ABS_PRESSURE, 2000),
            RawEvdevEvent::new(100, EV_SYN, SYN_REPORT, 0),
            RawEvdevEvent::new(120, EV_SYN, SYN_DROPPED, 0),
        ];

        dec.feed_batch(&stream, geom, &mut out);
        assert_eq!(out.len(), 8);

        match out[0] {
            StylusEvent::Hover(s) => {
                assert_eq!((s.x, s.y, s.distance, s.tilt_x, s.tilt_y), (200, 300, 42, 12, -8));
                assert_eq!(s.tool, StylusTool::Pen);
                assert!(!s.side_button);
            }
            other => panic!("expected Hover, got {other:?}"),
        }
        match out[1] {
            StylusEvent::Down(s) => {
                assert_eq!((s.x, s.y, s.pressure, s.max_pressure), (200, 300, 1800, 4095));
                assert!(s.side_button);
            }
            other => panic!("expected Down, got {other:?}"),
        }
        match out[2] {
            StylusEvent::Move(s) => {
                assert_eq!((s.x, s.y, s.pressure), (250, 340, 3000));
                assert!(s.side_button);
            }
            other => panic!("expected Move, got {other:?}"),
        }
        assert!(matches!(out[3], StylusEvent::Up(s) if s.pressure == 0 && !s.side_button));
        assert_eq!(out[4], StylusEvent::HoverEnd { time_ms: 50 });
        assert!(matches!(out[5], StylusEvent::Down(s) if s.tool == StylusTool::Rubber));
        // SYN_DROPPED cleanly unwinds active tip_down into Up + HoverEnd.
        assert!(matches!(out[6], StylusEvent::Up(s) if s.tool == StylusTool::Rubber && s.pressure == 0));
        assert_eq!(out[7], StylusEvent::HoverEnd { time_ms: 120 });
    }

    #[test]
    fn palm_rejection_gate_suppresses_hover_draw_and_150ms_cooldown() {
        let mut gate = PalmRejectionGate::default();
        assert_eq!(gate.cooldown_ms(), 150);
        assert!(gate.allow_touch(10));

        let sample = |t: u64| StylusSample {
            x: 100,
            y: 100,
            pressure: 1000,
            max_pressure: 4095,
            time_ms: t,
            ..StylusSample::default()
        };

        gate.on_stylus_event(&StylusEvent::Hover(sample(100)));
        assert!(!gate.allow_touch(105));
        assert!(!gate.allow_touch(500)); // still actively hovering

        gate.on_stylus_event(&StylusEvent::Down(sample(200)));
        gate.on_stylus_event(&StylusEvent::Move(sample(220)));
        assert!(!gate.allow_touch(225));

        gate.on_stylus_event(&StylusEvent::Up(sample(250)));
        assert!(!gate.allow_touch(399)); // 149ms after Up -> still suppressed
        assert!(gate.allow_touch(400)); // 150ms after Up -> allowed

        gate.on_stylus_event(&StylusEvent::Hover(sample(410)));
        gate.on_stylus_event(&StylusEvent::HoverEnd { time_ms: 450 });
        assert!(!gate.allow_touch(599)); // 149ms after HoverEnd -> suppressed
        assert!(gate.allow_touch(600)); // 150ms after HoverEnd -> allowed
        assert_eq!(gate.suppressed_touch_count(), 5);
    }

    #[test]
    fn ink_fast_path_pressure_width_catmull_rom_4px_throttle_rubber_and_gl16_refine() {
        let w = 256u32;
        let h = 256u32;
        // Build a patterned clean page snapshot (striped background) to verify exact eraser restoration.
        let mut clean = vec![255u8; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                clean[(y * w + x) as usize] = if (x / 8 + y / 8) % 2 == 0 { 240 } else { 200 };
            }
        }
        let mut fb = clean.clone();
        let mut surf = PhysicalSurface::new(&mut fb, w, h, w as usize, Rotation::Deg0, false);

        let mut ink = InkFastPath::new(InkConfig {
            min_width_px: 2.0,
            max_width_px: 10.0,
            eraser_radius_px: 10.0,
            ink_luma: 0,
            paper_luma: 255,
            flush_waveform: RefreshWaveform::A2,
            flush_interval_ms: 14,
            refine_delay_ms: 300,
            refine_waveform: RefreshWaveform::Gl16,
        });

        let pt = |x, y, pressure, time_ms, tool| StylusSample {
            x,
            y,
            pressure,
            max_pressure: 4095,
            tool,
            time_ms,
            ..StylusSample::default()
        };

        // First sample emits immediate A2 flush (4px-aligned).
        let f0 = ink
            .handle_stylus_event(&StylusEvent::Down(pt(40, 60, 500, 100, StylusTool::Pen)), &mut surf, Some(&clean))
            .expect("first sample flushes immediately");
        assert_eq!(f0.waveform, RefreshWaveform::A2);
        assert_eq!(f0.rect.x % 4, 0);
        assert_eq!(f0.rect.y % 4, 0);
        assert_eq!(f0.rect.width % 4, 0);
        assert_eq!(f0.rect.height % 4, 0);

        // Move 5ms later (< 14ms throttle) -> suppressed, dirty rect accumulated.
        let f1 = ink.handle_stylus_event(
            &StylusEvent::Move(pt(70, 75, 2500, 105, StylusTool::Pen)),
            &mut surf,
            Some(&clean),
        );
        assert!(f1.is_none(), "must throttle within 14ms window");

        // Move 15ms after first flush -> emits throttled A2 flush.
        let f2 = ink
            .handle_stylus_event(
                &StylusEvent::Move(pt(110, 65, 4095, 115, StylusTool::Pen)),
                &mut surf,
                Some(&clean),
            )
            .expect("flush after >=14ms");
        assert_eq!(f2.waveform, RefreshWaveform::A2);
        assert_eq!(f2.rect.x % 4, 0);
        assert_eq!(f2.rect.y % 4, 0);
        assert_eq!(f2.rect.width % 4, 0);
        assert_eq!(f2.rect.height % 4, 0);

        // Lift pen -> immediate final A2 flush + schedules GL16 refine at 130 + 300 = 430ms.
        let _f3 = ink.handle_stylus_event(
            &StylusEvent::Up(pt(140, 90, 0, 130, StylusTool::Pen)),
            &mut surf,
            Some(&clean),
        );
        assert_eq!(ink.next_refine_deadline_ms(), Some(430));
        assert_eq!(ink.strokes().len(), 1);

        // Verify pressure-mapped width: heavier pressure around x=110 must ink a thicker vertical band than x=40.
        let vertical_ink_span = |s: &PhysicalSurface<'_>, col: i32| -> usize {
            (0..h as i32)
                .filter(|&row| s.get_luma(col, row) == Some(0))
                .count()
        };
        let light_span = vertical_ink_span(&surf, 40);
        let heavy_span = vertical_ink_span(&surf, 110);
        assert!(
            heavy_span > light_span,
            "full pressure span ({heavy_span}) must exceed light pressure span ({light_span})"
        );

        // Refine must NOT fire before 430ms.
        assert!(ink.poll_refine(429, &mut surf, Some(&clean)).is_none());

        // At 430ms, GL16 refine fires and introduces anti-aliased intermediate gray pixels on stroke edges.
        let refine = ink
            .poll_refine(430, &mut surf, Some(&clean))
            .expect("GL16 refine pass at +300ms");
        assert_eq!(refine.waveform, RefreshWaveform::Gl16);
        assert_eq!(refine.rect.x % 4, 0);
        assert_eq!(refine.rect.width % 4, 0);

        let mut aa_gray_pixels = 0usize;
        for y in refine.rect.y..(refine.rect.y + refine.rect.height as i32) {
            for x in refine.rect.x..(refine.rect.x + refine.rect.width as i32) {
                let luma = surf.get_luma(x, y).unwrap();
                let bg = clean[(y as usize) * (w as usize) + (x as usize)];
                if luma > 0 && luma < bg {
                    aa_gray_pixels += 1;
                }
            }
        }
        assert!(
            aa_gray_pixels > 0,
            "GL16 refine pass must produce smooth anti-aliased grayscale fringe pixels"
        );

        // Rubber eraser over (110, 65) restores the exact patterned clean snapshot pixels!
        ink.handle_stylus_event(
            &StylusEvent::Down(pt(110, 65, 2000, 500, StylusTool::Rubber)),
            &mut surf,
            Some(&clean),
        );
        ink.handle_stylus_event(
            &StylusEvent::Up(pt(110, 65, 0, 520, StylusTool::Rubber)),
            &mut surf,
            Some(&clean),
        );
        for dy in -5..=5 {
            for dx in -5..=5 {
                let x = 110 + dx;
                let y = 65 + dy;
                assert_eq!(
                    surf.get_luma(x, y).unwrap(),
                    clean[(y as usize) * (w as usize) + (x as usize)],
                    "rubber eraser must restore original clean page pixel at ({x}, {y})"
                );
            }
        }
    }

    #[test]
    fn catmull_rom_midpoint_matches_exact_analytical_formula() {
        let mid = catmull_rom(0.0, 10.0, 20.0, 40.0, 0.5);
        let expected = (-0.0 + 9.0 * 10.0 + 9.0 * 20.0 - 40.0) / 16.0;
        assert!((mid - expected).abs() < 1e-5);
        assert!((catmull_rom(0.0, 10.0, 20.0, 40.0, 0.0) - 10.0).abs() < 1e-5);
        assert!((catmull_rom(0.0, 10.0, 20.0, 40.0, 1.0) - 20.0).abs() < 1e-5);
    }
}
