//! Kindle `KIPC` v2 supervisor wire protocol, `SCM_RIGHTS` socket lifecycle,
//! prepared handoff, and wake-gate/wake-pipe synchronization primitives.

pub mod kipc_wire;
pub mod prepared_handoff;
pub mod supervisor_protocol;
pub mod supervisor_sock;
pub mod wake_gate;
pub mod wake_pipe;

pub use prepared_handoff::{HandoffSample, PreparedHandoff};
pub use supervisor_protocol::{
    LaunchMode, NativeSnapshot, SnapshotEpdc, SnapshotPortrait, SupervisorLifecycleClient,
    SupervisorLockIdentity, is_valid_hex_nonce, read_proc_parent, read_proc_parent_at,
    verify_launcher_ancestry, verify_launcher_ancestry_at,
};
pub use supervisor_sock::{
    ENV_SUP_IPC_FD, FD_MASK_ALL, FD_MASK_FB0, FD_MASK_STYLUS, FD_MASK_TOUCH, FLAG_HAS_FDS,
    IPC_HEADER_BYTES, IPC_MAGIC, IPC_MAX_FDS, IPC_MAX_FRAME_BYTES, IPC_MAX_PAYLOAD_BYTES,
    IPC_PROTOCOL_VERSION, InitialHandshake, IpcMessage, IpcMsgType, ManagedSocketLifecycle,
    ReceivedFds, RecvFdsOutcome, RecvOutcome, SocketLifecycleEvent, SupervisorSockEndpoint,
    pack_snapshot_flags, parse_fd_env_value,
};
pub use wake_gate::WakeGate;
pub use wake_pipe::{TouchPreemptGuard, WakePipe, drain_pipe, poke_pipe};
