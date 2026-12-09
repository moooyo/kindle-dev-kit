//! Kindle OS integration primitives: `powerd` properties, frontlight,
//! sysfs input discovery, gestures, wake guard, and bounded system commands.

pub mod child_pool;
pub mod frontlight;
pub mod gestures;
pub mod input_discovery;
pub mod power;
pub mod powerd;
pub mod powerd_props;
pub mod system;
pub mod wake_guard;

pub use child_pool::ChildPermitPool;
pub use frontlight::{
    FRONTLIGHT_MAX_LEVEL, LightBackend, LightCapabilities, LightKind, LightReply, LightRequest,
    LightResult, LightState, LightWorker, clamp_level,
};
pub use gestures::{
    MAX_SWIPE_DURATION, PaginationDecision, PointerPagination, ReadingDirection, SWIPE_DISTANCE,
    TapAction, TapZonePreset, resolve_swipe_turn, resolve_tap_zone,
};
pub use input_discovery::{
    EVDEV_BTN_STYLUS, EVDEV_BTN_TOOL_PEN, EVDEV_BTN_TOOL_RUBBER, EVDEV_BTN_TOUCH, EventCandidate,
    EventSnapshot, KEY_CAPS_WORDS, MetadataKind, open_event, parse_key_caps,
    parse_key_caps_with_word_bits,
};
pub use powerd::{
    MAX_RECORD_BYTES, PowerdEvent, PrivateRecordDir, is_valid_hex_nonce, read_proc_parent,
    read_proc_parent_at, verify_launcher_ancestry, verify_launcher_ancestry_at,
};
pub use powerd_props::{
    BATTERY_MAX_PERCENT, POWERD_SERVICE, PROP_AMBER_LEVEL, PROP_BATT_LEVEL, PROP_FL_INTENSITY,
    PROP_TOUCH_SCREENSAVER_TIMEOUT, PowerdLipcTransport, PowerdPropError, PowerdProps,
};
pub use system::{
    BoundedCommandOptions, CommandPool, ProcStatSummary, abort_own_outbound_tcp,
    abort_tcp_descriptors, bounded_command, bounded_command_with_options, discover_local_ipv4,
    filesystem_free_bytes, filesystem_free_bytes_checked, find_system_command, format_local_hhmm,
    monotonic_nanos, parse_proc_stat_bytes,
};
pub use wake_guard::{WakeGuard, WakeGuardConfig};
