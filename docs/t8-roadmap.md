# T8 Roadmap: Final Non-UI Logic Consolidation

Following T1–T7 across `aidokuForKindle`, `weread`, `bilicomics`, and
`legado-kindle`, T8 consolidates the final set of high-confidence,
zero-external-crate C and Rust primitives below app-specific policy layers:

1. **C Portrait-Sensor Evdev Discovery (`c/native_query/kindle_evdev_probe.{h,c}`)**
   - Read-only `event0..31` snapshot capture with `lstat` + sysfs `major:minor`
     and device-name cross-verification, exact snapshot identity comparison,
     evdev capability probing (`EVIOCGBIT`/`EVIOCGNAME`), pressure-only axis
     and digitizer-key bitmask helpers, and ASCII case-insensitive substring
     and token-boundary name matchers (preserving per-app admission and
     calibration policies).

2. **Image Decode Admission Arithmetic (`kindle-imaging::admission`)**
   - Zero-dependency scalar admission checks for encoded byte ceilings,
     non-zero dimensions, edge and total-pixel limits, and overflow-checked
     decoded byte budgets (`ImageAdmissionLimits`, `ImageAdmissionError`,
     `validate_encoded_len`, `validate_dimensions`).

3. **Byte-Budgeted Weighted LRU (`kindle-hw::weighted_lru`)**
   - Zero-dependency $O(1)$ byte- and entry-budgeted LRU container
     (`WeightedLru<K, V>`) with promoting `get`, non-promoting `peek`,
     explicit `OversizePolicy::{KeepExisting, RemoveExisting}`, and evicted
     `(K, V)` return values so callers can recycle buffers.

4. **Rolling Log Sink, Strict Durable Commit & System Primitives (`kindle-hw::{storage_io, system}`)**
   - `storage_io`: `commit_staged_file_durable` (explicitly distinguishing
     unpublished failures from published-but-unsynced parent directory errors),
     `is_fat_permission_error`, `read_bounded_stream`, `RollingRecordLog`
     (explicit backup-chain rotation on byte cap), and `read_utf8_tail`.
   - `system`: `monotonic_nanos` (`CLOCK_MONOTONIC`), `discover_local_ipv4`
     (UDP kernel route selection without transmitting packets), and
     `parse_proc_stat_bytes` (`ProcStatSummary`).
