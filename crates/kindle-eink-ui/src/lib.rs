//! Slint-free native Kindle E-ink UI engine.
//!
//! Designed around E-ink hardware constraints on Kindle Scribe (KSC) and
//! Kindle Paperwhite 6 (KPW6):
//! - Zero-allocation reusable [`FrameArena`] + 2-pass linear Measure/Arrange.
//! - Automatic minimum touch-target enforcement (`56px` KSC / `48px` KPW6).
//! - 64x64 physical tile-hashed incremental diffing (`O(tiles)`, pointer+generation
//!   image hashing without scanning pixel buffers).
//! - Hardware EPDC waveform arbitration enforcing binary-only `DU` updates and
//!   4px-aligned `GC16` updates for photographic/manga surfaces.
//! - Pure-Rust, zero-`unsafe` hard-bounded analytic scanline glyph rasterizer
//!   with size-adaptive E-ink stem-darkening gamma LUT and optional `skrifa` +
//!   `mmap` font backend.

pub mod app_runner;
pub mod arena;
pub mod compositor;
pub mod diff;
pub mod display_list;
pub mod focus;
pub mod font;
pub mod headless;
pub mod icons;
pub mod input;
pub mod kindle_loop;
pub mod layout;
pub mod preview;
pub mod raster;
pub mod runtime;
pub mod stylus;
pub mod surface;
pub mod text_input;
pub mod theme;
pub mod types;
pub mod widgets;

pub use app_runner::{StandardCliArgs, parse_device_profile, parse_standard_args};
pub use arena::{FrameArena, HitBox, NodeId, TextPagePayload, Ui};
pub use compositor::{
    CompositeReport, InkStrokeOverlay, LayerCompositor, LayerId, ModalBarrier, ModalMask,
};
pub use diff::{
    DamagePlan, DamageRegion, MAX_DAMAGE_RECTS, TILE_SIZE, TileDiffer, arbitrate_waveform,
    resolve_non_overlapping_regions,
};
pub use display_list::{DisplayList, PaintCmd, TaggedCmd};
pub use focus::{
    FocusDirection, FocusDispatchOutcome, FocusId, FocusNode, FocusTree, HardwareKey,
    SemanticEntry, SemanticRole,
};
pub use font::{
    DEFAULT_ATLAS_BUDGET_BYTES, FallbackFont, FontError, FontFaceEngine, FontId, FontMetrics,
    FontRegistry, GlyphAtlas, GlyphBitmap, GlyphKey, SharedFontBundle, SharedGlyphMeasurer,
    compute_font_fingerprint, quantize_px_q4,
};
#[cfg(feature = "skrifa-font")]
pub use font::{MmapFont, SkrifaFace};
pub use headless::{
    HeadlessBackend, RecordedFrame, encode_gray8_png, encode_rgb8_png, waveform_heatmap_colors,
};
pub use icons::{IconId, draw_icon};
pub use input::{
    DRAG_SLOP_PX, Gesture, GestureOutcome, GestureRecognizer, LONG_PRESS_MS, MAX_SWIPE_MS,
    PinchPhase, SWIPE_DISTANCE_PX, TouchEvent,
};
#[cfg(target_os = "linux")]
pub use kindle_loop::{
    EvdevStylusReader, EvdevTouchReader, KindleHardware, KindleRunConfig, SysfsFrontlightBackend,
    libc_event_to_raw, open_hardware_with_supervisor, run_kindle_app, run_kindle_event_loop,
    run_kindle_event_loop_with_stylus,
};
pub use kindle_loop::{
    AppProxy, BackgroundWorker, CancellationToken, EVDEV_READ_BATCH, EvdevTouchDecoder,
    EventLoopCore, FrontlightControl, HardwareEvent, LifecyclePhase, MAX_MT_SLOTS, RawEvdevEvent,
    TimerQueue, TouchCalibration,
};
pub use layout::{
    LayoutScratch, compute_layout, compute_layout_with_scratch, hit_node_id, hit_test,
    is_blocked_by_modal,
};
pub use preview::{
    PreviewConfig, PreviewResponse, PreviewSession, serve_preview, serve_preview_with_actions,
    serve_preview_with_event_loop,
};
pub use raster::{
    BoundedRasterizer, FLATNESS_PX, MAX_EDGE, MAX_SEGMENTS, MAX_SUBDIV_DEPTH, RasterError,
    RasterizedMask, StemDarkeningProfile, eink_gamma_lut, eink_gamma_lut_for,
    eink_gamma_lut_profile,
};
#[cfg(target_os = "linux")]
pub use runtime::KindleFbBackend;
pub use runtime::{
    AppContext, DisplayBackend, EinkApp, EinkRuntime, InFlightTracker, InFlightUpdate,
    MAX_IN_FLIGHT_UPDATES, TimerCommand,
};
pub use stylus::{
    DEFAULT_INK_FLUSH_INTERVAL_MS, DEFAULT_INK_REFINE_DELAY_MS, DEFAULT_PALM_COOLDOWN_MS,
    EvdevStylusDecoder, InkConfig, InkFastPath, InkFastPathConfig, InkFlushRequest,
    PalmRejectionGate, StylusCalibration, StylusEvent, StylusPoint, StylusSample, StylusStroke,
    StylusTool, align_rect_4px, catmull_rom,
};
pub use surface::{PhysicalSurface, Rotation, SurfaceGeometry};
pub use text_input::{AdmissionPolicy, AdmissionRejectReason, TextInputState, text_input};
pub use theme::{LayoutBreakpoint, Palette, ThemeMetrics};
pub use types::{
    Align, BoxStyle, Edges, FontFamily, Gray, GrayImageRef, ImageFit, InlineImageSlot, Justify,
    LayoutStyle, PointI32, PressStyle, RectI32, RefreshIntent, RichTextSpan, Size, SurfaceClass,
    TextAlign, TextSpanStyle, TextStyle, render_qr_image_gray8,
};
pub use widgets::{
    CatalogEntry, DEFAULT_FRONTLIGHT_PRESETS, FrontlightPreset, KeyboardAction, KeyboardOutcome,
    PopoverItem, VirtualListWindow, action_button, apply_keyboard_action, bottom_nav,
    catalog_shell, cover_card, empty_state, filter_chip, frontlight_panel, icon_button,
    modal_backdrop, modal_dialog, page_bar, page_bar_with_labels, page_header, popover_menu,
    radio_row, reader_header,
    reader_toolbar, refresh_policy_panel, segmented_control, sleep_screen, slider, tab_strip,
    toast, toggle_row, touch_keyboard, virtual_list, virtual_list_range, waiting_indicator,
};
