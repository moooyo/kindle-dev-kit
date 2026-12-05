//! Re-export shared Kindle RTC wakeup and suspend-to-RAM helpers from `kindle-hw`.
pub(crate) use kindle_hw::power::{arm_wakealarm, find_wakealarm, suspend_to_mem};
