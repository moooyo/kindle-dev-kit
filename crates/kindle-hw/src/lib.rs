//! UI-framework-independent Kindle E-ink hardware facade shared across
//! `aidokuForKindle`, `weread`, `bilicomics`, and `legado-kindle`.
//!
//! This crate is a thin facade re-exporting the focused `kindle-storage`,
//! `kindle-epdc`, `kindle-ipc`, and `kindle-os` crates.

pub use kindle_epdc::{
    dithering, epdc, frame_cache, orientation, profile, refresh, refresh_policy,
};
pub use kindle_ipc::{kipc_wire, supervisor_protocol, supervisor_sock, wake_pipe};
pub use kindle_os::{
    child_pool, frontlight, gestures, input_discovery, powerd_props, status, system, wake_guard,
};
pub use kindle_storage::{
    archive_guard, disk_cache, memory_governor, sqlite_pragma, storage_io, weighted_lru,
};

pub use kindle_storage::archive_guard::{
    ArchiveBudget, ArchiveBudgetTracker, ArchiveGuardError, decode_text_with_bom,
    percent_decode_strict, resolve_archive_href, validate_archive_member_name,
};
pub use kindle_os::child_pool::ChildPermitPool;
pub use kindle_storage::disk_cache::{
    DEFAULT_DISK_BUDGET_BYTES, DEFAULT_DISK_FILE_LIMIT, DEFAULT_MAX_OBJECT_BYTES, DiskCache,
    DiskCacheConfig, MaintenanceRequest, MaintenanceResult,
};
pub use kindle_epdc::dithering::{
    DitheringError, PhysicalImageRegion, RawImageRegion, read_supported_scribe, software_gray,
    software_gray_row, supported_scribe,
};
#[cfg(target_os = "linux")]
pub use kindle_epdc::epdc::night_mode::LinuxFbModeIo;
pub use kindle_epdc::epdc::night_mode::{
    ModeIo, ModeSnapshot, NightModeApplied, NightModeConfig, NightModeState,
};
pub use kindle_epdc::epdc::{
    EpdcAbi, FrameRenderSpec, FramebufferLayout, GrayMode, NativeFramebufferObservation,
    PreRenderedGrayFrame, UpdateMarkers, all_binary_bytes, convert_rgb_scanline_to_gray,
    encode_native_gray, probe_native_framebuffer, probe_native_framebuffer_checked,
    probe_native_framebuffer_fd,
};
pub use kindle_epdc::frame_cache::{
    PrerenderedFrameCache, recycle_offscreen_gray_buffer, take_offscreen_gray_buffer,
};
pub use kindle_os::frontlight::{
    FRONTLIGHT_MAX_LEVEL, LightBackend, LightCapabilities, LightKind, LightReply, LightRequest,
    LightResult, LightState, LightWorker, clamp_level,
};
pub use kindle_os::gestures::{
    MAX_SWIPE_DURATION, PaginationDecision, PointerPagination, ReadingDirection, SWIPE_DISTANCE,
    TapAction, TapZonePreset, resolve_swipe_turn, resolve_tap_zone,
};
pub use kindle_os::input_discovery::{
    EVDEV_BTN_STYLUS, EVDEV_BTN_TOOL_PEN, EVDEV_BTN_TOOL_RUBBER, EVDEV_BTN_TOUCH, EventCandidate,
    EventSnapshot, KEY_CAPS_WORDS, MetadataKind, open_event, parse_key_caps,
    parse_key_caps_with_word_bits,
};
pub use kindle_storage::memory_governor::{
    KPW6_MEMORY_BUDGET_BYTES, MemoryDomain, MemoryGovernor, MemoryLease, MemoryPressure,
    MemorySnapshot, SCRIBE_MEMORY_BUDGET_BYTES,
};
pub use kindle_epdc::orientation::{
    NativeOutputMode, NativePortraitCalibration, NativePortraitOrientation,
    accelerometer_available, decode_portrait_pressure, parse_proc_input_accelerometer_present,
};
pub use kindle_ipc::supervisor_protocol::{
    is_valid_hex_nonce, read_proc_parent, read_proc_parent_at, verify_launcher_ancestry,
    verify_launcher_ancestry_at,
};
pub use kindle_storage::storage_io::{MAX_RECORD_BYTES, PrivateRecordDir};
pub use kindle_os::powerd_props::{
    BATTERY_MAX_PERCENT, POWERD_SERVICE, PROP_AMBER_LEVEL, PROP_BATT_LEVEL, PROP_FL_INTENSITY,
    PROP_TOUCH_SCREENSAVER_TIMEOUT, PowerdLipcTransport, PowerdPropError, PowerdProps,
};
pub use kindle_os::status::{
    DEFAULT_STATUS_POLL_INTERVAL, SystemStatusProvider, SystemStatusSnapshot,
    read_battery_from_sysfs, read_wifi_up_from_sysfs,
};
pub use kindle_epdc::profile::DeviceProfile;
pub use kindle_epdc::refresh::{
    PhysicalRect, RefreshArea, RefreshError, RefreshRequest, RefreshWaveform, ResolvedRefresh,
    SwipeDirection,
};
pub use kindle_epdc::refresh_policy::{
    LogicalRect, ReaderSceneMode, RefreshKind, RefreshPlan, RefreshPolicyConfig, RefreshPreset,
    RefreshReason, RefreshScheduler,
};
pub use kindle_storage::sqlite_pragma::{
    DEFAULT_BUSY_TIMEOUT_MS, DEFAULT_CACHE_SIZE_KIB, JournalMode, MigrationError,
    SqliteOpenPolicy, SynchronousMode, is_kindle_fuse_path, run_user_version_migrations,
    run_user_version_migrations_with,
};
pub use kindle_storage::storage_io::{
    CommitDurabilityError, RollingLogConfig, RollingRecordLog, commit_staged_file_durable,
    ensure_private_dir, is_fat_filesystem_fd, is_fat_filesystem_path, is_fat_permission_error,
    open_regular_nofollow, read_bounded_stream, read_utf8_tail, write_file_atomic,
};
pub use kindle_ipc::supervisor_protocol::{
    LaunchMode, NativeSnapshot, SnapshotEpdc, SnapshotPortrait, SupervisorLifecycleClient,
    SupervisorLockIdentity,
};
pub use kindle_ipc::supervisor_sock::{
    ENV_SUP_IPC_FD, FD_MASK_ALL, FD_MASK_FB0, FD_MASK_STYLUS, FD_MASK_TOUCH, FLAG_HAS_FDS,
    IPC_HEADER_BYTES, IPC_MAGIC, IPC_MAX_FDS, IPC_MAX_FRAME_BYTES, IPC_MAX_PAYLOAD_BYTES,
    IPC_PROTOCOL_VERSION, InitialHandshake, IpcMessage, IpcMsgType, ManagedSocketLifecycle,
    ReceivedFds, RecvFdsOutcome, RecvOutcome, SocketLifecycleEvent, SupervisorSockEndpoint,
    pack_snapshot_flags, parse_fd_env_value,
};
pub use kindle_os::system::{
    BoundedCommandOptions, CommandPool, ProcStatSummary, abort_own_outbound_tcp,
    abort_tcp_descriptors, bounded_command, bounded_command_with_options, discover_local_ipv4,
    filesystem_free_bytes, filesystem_free_bytes_checked, find_system_command, format_local_hhmm,
    monotonic_nanos, parse_proc_stat_bytes,
};
pub use kindle_os::wake_guard::{WakeGuard, WakeGuardConfig};
pub use kindle_ipc::wake_pipe::{TouchPreemptGuard, WakePipe, drain_pipe, poke_pipe};
pub use kindle_storage::weighted_lru::{InsertOutcome, OversizePolicy, WeightedLru};
