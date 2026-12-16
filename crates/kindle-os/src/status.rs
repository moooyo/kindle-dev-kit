//! Non-blocking Kindle system status queries (wall clock `HH:MM`, battery %,
//! and Wi-Fi link state) for the shared E-ink status bar (`B1`).
//!
//! Reads Linux sysfs attributes directly (`O_RDONLY`, small single-line files)
//! with TTL caching so the UI render thread never forks `lipc-get-prop` or
//! stalls an EPDC frame.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::system::format_local_hhmm;

/// Default cache lifetime for battery percentage and Wi-Fi link probes.
pub const DEFAULT_STATUS_POLL_INTERVAL: Duration = Duration::from_secs(15);

/// Point-in-time system status rendered by the Kindle Suite status bar.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SystemStatusSnapshot {
    /// Local wall-clock time formatted as `"HH:MM"` (never includes seconds, P11).
    pub time_hhmm: String,
    /// Battery state-of-charge percentage (`0..=100`), or `None` when unavailable.
    pub battery_percent: Option<u8>,
    /// Whether the device reports active charging (`Charging` / `Full`).
    pub charging: bool,
    /// Whether a wireless network interface reports carrier/operstate `up`.
    pub wifi_connected: bool,
}

/// Cached, non-blocking provider of [`SystemStatusSnapshot`].
#[derive(Clone, Debug)]
pub struct SystemStatusProvider {
    power_supply_root: PathBuf,
    net_root: PathBuf,
    poll_interval: Duration,
    last_sysfs_poll: Option<Instant>,
    cached_battery: Option<u8>,
    cached_charging: bool,
    cached_wifi: bool,
}

impl Default for SystemStatusProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemStatusProvider {
    /// Create a provider probing standard Linux `/sys/class/power_supply` and
    /// `/sys/class/net` directories with [`DEFAULT_STATUS_POLL_INTERVAL`].
    pub fn new() -> Self {
        Self::with_roots(
            PathBuf::from("/sys/class/power_supply"),
            PathBuf::from("/sys/class/net"),
            DEFAULT_STATUS_POLL_INTERVAL,
        )
    }

    /// Create a provider with custom sysfs roots and TTL (useful for unit tests
    /// and simulator harnesses).
    pub fn with_roots(
        power_supply_root: PathBuf,
        net_root: PathBuf,
        poll_interval: Duration,
    ) -> Self {
        Self {
            power_supply_root,
            net_root,
            poll_interval,
            last_sysfs_poll: None,
            cached_battery: None,
            cached_charging: false,
            cached_wifi: false,
        }
    }

    /// Return a fresh [`SystemStatusSnapshot`], refreshing sysfs battery and
    /// Wi-Fi state only when `poll_interval` has elapsed since the previous probe.
    pub fn snapshot(&mut self, now: Instant) -> SystemStatusSnapshot {
        let should_poll = match self.last_sysfs_poll {
            None => true,
            Some(prev) => now.saturating_duration_since(prev) >= self.poll_interval,
        };
        if should_poll {
            let (battery, charging) = read_battery_from_sysfs(&self.power_supply_root);
            self.cached_battery = battery;
            self.cached_charging = charging;
            self.cached_wifi = read_wifi_up_from_sysfs(&self.net_root);
            self.last_sysfs_poll = Some(now);
        }
        SystemStatusSnapshot {
            time_hhmm: format_local_hhmm().unwrap_or_else(|| "--:--".to_owned()),
            battery_percent: self.cached_battery,
            charging: self.cached_charging,
            wifi_connected: self.cached_wifi,
        }
    }

    /// Force the next [`Self::snapshot`] call to re-read sysfs immediately.
    pub fn invalidate(&mut self) {
        self.last_sysfs_poll = None;
    }
}

/// Read `(capacity_percent, charging)` from a Linux `/sys/class/power_supply` root.
pub fn read_battery_from_sysfs(root: &Path) -> (Option<u8>, bool) {
    let Ok(entries) = fs::read_dir(root) else {
        return (None, false);
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();

    let mut fallback: Option<(u8, bool)> = None;
    for dir in dirs {
        let cap_path = dir.join("capacity");
        let Ok(raw_cap) = fs::read_to_string(&cap_path) else {
            continue;
        };
        let Ok(parsed) = raw_cap.trim().parse::<u16>() else {
            continue;
        };
        let pct = parsed.min(100) as u8;
        let status = fs::read_to_string(dir.join("status"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let charging = matches!(status.as_str(), "charging" | "full");

        let is_battery_type = fs::read_to_string(dir.join("type"))
            .map(|t| t.trim().eq_ignore_ascii_case("battery"))
            .unwrap_or(false);
        if is_battery_type {
            return (Some(pct), charging);
        }
        if fallback.is_none() {
            fallback = Some((pct, charging));
        }
    }
    match fallback {
        Some((pct, charging)) => (Some(pct), charging),
        None => (None, false),
    }
}

/// Return `true` when any wireless interface (`wlan*`, `wl*`, `wifi*`, `mlan*`)
/// under `net_root` reports `operstate == "up"` (or `carrier == "1"`).
pub fn read_wifi_up_from_sysfs(net_root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(net_root) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !(name_str.starts_with("wlan")
            || name_str.starts_with("wl")
            || name_str.starts_with("wifi")
            || name_str.starts_with("mlan"))
        {
            continue;
        }
        let dir = entry.path();
        if let Ok(state) = fs::read_to_string(dir.join("operstate"))
            && state.trim().eq_ignore_ascii_case("up")
        {
            return true;
        }
        if let Ok(carrier) = fs::read_to_string(dir.join("carrier"))
            && carrier.trim() == "1"
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kindle-os-status-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_battery_capacity_charging_and_wifi_operstate_with_ttl_cache() {
        let root = temp_dir("sysfs");
        let ps = root.join("power_supply");
        let bat = ps.join("max77796-battery");
        let net = root.join("net");
        let wlan = net.join("wlan0");
        fs::create_dir_all(&bat).unwrap();
        fs::create_dir_all(&wlan).unwrap();

        fs::write(bat.join("type"), "Battery\n").unwrap();
        fs::write(bat.join("capacity"), "82\n").unwrap();
        fs::write(bat.join("status"), "Discharging\n").unwrap();
        fs::write(wlan.join("operstate"), "up\n").unwrap();

        let t0 = Instant::now();
        let mut provider = SystemStatusProvider::with_roots(ps.clone(), net.clone(), Duration::from_secs(15));
        let s1 = provider.snapshot(t0);
        assert_eq!(s1.time_hhmm.len(), 5);
        assert_eq!(s1.time_hhmm.as_bytes()[2], b':');
        assert_eq!(s1.battery_percent, Some(82));
        assert!(!s1.charging);
        assert!(s1.wifi_connected);

        // Mutate files inside the TTL window: cached values remain unchanged.
        fs::write(bat.join("capacity"), "55\n").unwrap();
        fs::write(bat.join("status"), "Charging\n").unwrap();
        fs::write(wlan.join("operstate"), "down\n").unwrap();
        let s2 = provider.snapshot(t0 + Duration::from_secs(5));
        assert_eq!(s2.battery_percent, Some(82));
        assert!(s2.wifi_connected);

        // After TTL expires, new sysfs state is picked up.
        let s3 = provider.snapshot(t0 + Duration::from_secs(16));
        assert_eq!(s3.battery_percent, Some(55));
        assert!(s3.charging);
        assert!(!s3.wifi_connected);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn handles_missing_sysfs_gracefully() {
        let missing = PathBuf::from("/nonexistent/kindle-os-status-test");
        let mut provider = SystemStatusProvider::with_roots(missing.clone(), missing, Duration::from_secs(15));
        let snap = provider.snapshot(Instant::now());
        assert_eq!(snap.battery_percent, None);
        assert!(!snap.charging);
        assert!(!snap.wifi_connected);
    }
}
