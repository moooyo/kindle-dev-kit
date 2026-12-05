//! Re-export shared sysfs-first `evdev` discovery helpers from `kindle-hw`.
pub(crate) use kindle_hw::input_discovery::{EventSnapshot, MetadataKind, open_event};
