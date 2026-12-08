//! Kindle OS integration primitives: `powerd` D-Bus/LIPC lifecycle, frontlight,
//! sysfs input discovery, sleep runtime, device policy, gestures, log sinks,
//! clipboard, and bounded system commands.

pub mod activity_worker;
pub mod child_pool;
pub mod clipboard;
pub mod dbus_powerd;
pub mod device_policy;
pub mod frontlight;
pub mod gestures;
pub mod input_discovery;
pub mod log_sinks;
pub mod power;
pub mod powerd;
pub mod powerd_props;
pub mod sleep_presentation;
pub mod sleep_runtime;
pub mod startup_style;
pub mod system;
pub mod wake_guard;

pub use activity_worker::{ActivityState, ActivityWorker, DEFAULT_IDLE_TOUCH_INTERVAL};
pub use child_pool::ChildPermitPool;
pub use clipboard::{ClipboardKind, ClipboardStore};
pub use dbus_powerd::{
    BLANKET_SERVICE, DEFAULT_SYSTEM_BUS_SOCKET, DbusLipcClient, LIPC_DEFAULT_PATH,
    LIPC_MAX_STRING_BYTES, PowerdObserver, PowerdSignal, is_cover_sleep_supported,
    parse_unix_bus_address, resolve_system_bus_socket, system_bus_socket_path,
};
pub use device_policy::{
    DEFAULT_OBSERVATION_INTERVAL, DEFAULT_OBSERVATION_MAX_AGE, DevicePolicyCapabilities,
    DevicePolicyError, DevicePolicyObservation, DevicePolicyResult, DevicePolicyWorker,
    DeviceServices, NativeDeviceServices, WifiPolicy, WifiState, connected_state, read_switch,
    read_wifi,
};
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
pub use log_sinks::{
    LOG_BYTE_LIMIT, boost_startup_priority, restore_normal_priority, serve_logs,
};
pub use powerd::{
    MAX_RECORD_BYTES, PowerdEvent, PrivateRecordDir, is_valid_hex_nonce, read_proc_parent,
    read_proc_parent_at, verify_launcher_ancestry, verify_launcher_ancestry_at,
};
pub use powerd_props::{
    BATTERY_MAX_PERCENT, POWERD_SERVICE, PROP_AMBER_LEVEL, PROP_BATT_LEVEL, PROP_FL_INTENSITY,
    PROP_TOUCH_SCREENSAVER_TIMEOUT, PowerdLipcTransport, PowerdPropError, PowerdProps,
};
pub use sleep_presentation::SleepPresentationControl;
pub use sleep_runtime::{
    DEFAULT_RESUME_TIMEOUT, DEFAULT_SUSPEND_TIMEOUT, ManagedSleepCoordinator, SleepPhase,
};
pub use startup_style::{
    DEFAULT_SIDECAR_FILENAME, DatabaseStamp, StartupStyle, cached_style_for_db, database_stamp,
    normalize_language, persist_style_for_db, read_cached_style, write_cached_style,
};
pub use system::{
    BoundedCommandOptions, CommandPool, ProcStatSummary, abort_own_outbound_tcp,
    abort_tcp_descriptors, bounded_command, bounded_command_with_options, discover_local_ipv4,
    filesystem_free_bytes, filesystem_free_bytes_checked, find_system_command, format_local_hhmm,
    monotonic_nanos, parse_proc_stat_bytes,
};
pub use wake_guard::{WakeGuard, WakeGuardConfig};
