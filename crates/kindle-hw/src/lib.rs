//! Slint-independent Kindle E-ink hardware primitives shared across
//! `aidokuForKindle`, `weread`, and `bilicomics`.
//!
//! This crate intentionally carries zero UI framework dependencies (only `libc`
//! and `log`) so it compiles identically under every consuming app's offline
//! Cargo lockfile and can be shared by both the unified `slint-backend-kindle`
//! layer and standalone Kindle probes/utilities.

pub mod activity_worker;
pub mod archive_guard;
pub mod child_pool;
pub mod clipboard;
pub mod dbus_powerd;
pub mod device_policy;
pub mod disk_cache;
pub mod dithering;
pub mod epdc;
pub mod frame_cache;
pub mod frontlight;
pub mod gestures;
pub mod input_discovery;
pub mod kipc_wire;
pub mod log_sinks;
pub mod orientation;
pub mod power;
pub mod powerd;
pub mod powerd_props;
pub mod prepared_handoff;
pub mod profile;
pub mod refresh;
pub mod refresh_policy;
pub mod sleep_presentation;
pub mod sleep_runtime;
pub mod sqlite_pragma;
pub mod startup_style;
pub mod storage_io;
pub mod supervisor_protocol;
pub mod supervisor_sock;
pub mod system;
pub mod wake_gate;
pub mod wake_guard;
pub mod wake_pipe;
pub mod weighted_lru;

pub use activity_worker::{ActivityState, ActivityWorker, DEFAULT_IDLE_TOUCH_INTERVAL};
pub use archive_guard::{
    ArchiveBudget, ArchiveBudgetTracker, ArchiveGuardError, decode_text_with_bom,
    percent_decode_strict, resolve_archive_href, validate_archive_member_name,
};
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
pub use disk_cache::{
    DEFAULT_DISK_BUDGET_BYTES, DEFAULT_DISK_FILE_LIMIT, DEFAULT_MAX_OBJECT_BYTES, DiskCache,
    DiskCacheConfig, MaintenanceRequest, MaintenanceResult,
};
pub use dithering::{
    DitheringError, PhysicalImageRegion, RawImageRegion, read_supported_scribe, software_gray,
    software_gray_row, supported_scribe,
};
pub use epdc::night_mode::{ModeIo, ModeSnapshot, NightModeApplied, NightModeConfig, NightModeState};
pub use epdc::{
    EpdcAbi, FrameRenderSpec, FramebufferLayout, GrayMode, NativeFramebufferObservation,
    PreRenderedGrayFrame, UpdateMarkers, all_binary_bytes, convert_rgb_scanline_to_gray,
    encode_native_gray, probe_native_framebuffer, probe_native_framebuffer_checked,
};
pub use frame_cache::{
    PrerenderedFrameCache, recycle_offscreen_gray_buffer, take_offscreen_gray_buffer,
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
pub use orientation::{
    NativeOutputMode, NativePortraitCalibration, NativePortraitOrientation,
    accelerometer_available, decode_portrait_pressure, parse_proc_input_accelerometer_present,
};
pub use powerd::{
    CoverReply, CoverReplyStatus, CoverRequest, MAX_RECORD_BYTES, PowerdEvent, PrivateRecordDir,
    is_valid_hex_nonce, read_proc_parent, read_proc_parent_at, verify_launcher_ancestry,
    verify_launcher_ancestry_at,
};
pub use powerd_props::{
    BATTERY_MAX_PERCENT, POWERD_SERVICE, PROP_AMBER_LEVEL, PROP_BATT_LEVEL, PROP_FL_INTENSITY,
    PROP_TOUCH_SCREENSAVER_TIMEOUT, PowerdLipcTransport, PowerdPropError, PowerdProps,
};
pub use prepared_handoff::{HandoffSample, PreparedHandoff};
pub use profile::DeviceProfile;
pub use refresh::{
    PendingRefresh, PhysicalRect, RefreshArea, RefreshError, RefreshRequest, RefreshWaveform,
    ResolvedRefresh, SwipeDirection,
};
pub use refresh_policy::{
    LogicalRect, ReaderSceneMode, RefreshKind, RefreshPlan, RefreshPolicyConfig, RefreshPreset,
    RefreshReason, RefreshScheduler,
};
pub use sleep_presentation::SleepPresentationControl;
pub use sleep_runtime::{
    CoverProgress, DEFAULT_COVER_PRESENTATION_TIMEOUT, DEFAULT_RESUME_TIMEOUT,
    DEFAULT_SUSPEND_TIMEOUT, ManagedSleepCoordinator, SleepCoverRuntime, SleepPhase,
};
pub use sqlite_pragma::{
    DEFAULT_BUSY_TIMEOUT_MS, DEFAULT_CACHE_SIZE_KIB, JournalMode, MigrationError,
    SqliteOpenPolicy, SynchronousMode, is_kindle_fuse_path, run_user_version_migrations,
    run_user_version_migrations_with,
};
pub use startup_style::{
    DEFAULT_SIDECAR_FILENAME, DatabaseStamp, StartupStyle, cached_style_for_db, database_stamp,
    normalize_language, persist_style_for_db, read_cached_style, write_cached_style,
};
pub use storage_io::{
    CommitDurabilityError, RollingLogConfig, RollingRecordLog, commit_staged_file_durable,
    ensure_private_dir, is_fat_filesystem_fd, is_fat_filesystem_path, is_fat_permission_error,
    open_regular_nofollow, read_bounded_stream, read_utf8_tail, write_file_atomic,
};
pub use supervisor_protocol::{
    LaunchMode, NativeSnapshot, SnapshotEpdc, SnapshotPortrait, SupervisorLifecycleClient,
    SupervisorLockIdentity,
};
pub use supervisor_sock::{
    ENV_SUP_IPC_FD, FD_MASK_ALL, FD_MASK_FB0, FD_MASK_STYLUS, FD_MASK_TOUCH, FLAG_HAS_FDS,
    IPC_HEADER_BYTES, IPC_MAGIC, IPC_MAX_FDS, IPC_MAX_FRAME_BYTES, IPC_MAX_PAYLOAD_BYTES,
    IPC_PROTOCOL_VERSION, InitialHandshake, IpcMessage, IpcMsgType, ManagedSocketLifecycle,
    ReceivedFds, RecvFdsOutcome, RecvOutcome, SocketLifecycleEvent, SupervisorSockEndpoint,
    pack_snapshot_flags, parse_fd_env_value,
};
pub use system::{
    BoundedCommandOptions, CommandPool, ProcStatSummary, abort_own_outbound_tcp,
    abort_tcp_descriptors, bounded_command, bounded_command_with_options, discover_local_ipv4,
    filesystem_free_bytes, filesystem_free_bytes_checked, find_system_command, format_local_hhmm,
    monotonic_nanos, parse_proc_stat_bytes,
};
pub use wake_gate::WakeGate;
pub use wake_guard::{WakeGuard, WakeGuardConfig};
pub use wake_pipe::{TouchPreemptGuard, WakePipe, drain_pipe, poke_pipe};
pub use weighted_lru::{InsertOutcome, OversizePolicy, WeightedLru};
