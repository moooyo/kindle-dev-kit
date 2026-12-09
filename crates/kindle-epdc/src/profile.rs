//! Canonical Kindle device design & native framebuffer profiles shared across
//! `aidokuForKindle`, `weread`, and `bilicomics`.

use std::str::FromStr;

/// Canonical Kindle device geometry and hardware capability profile.
///
/// Desktop design canvases (`logical_size`) are distinct from native physical
/// panel dimensions (`native_framebuffer_size`) — for example Paperwhite 6
/// (Sangria) declares a `1272 x 1696` framebuffer while desktop layout baselines
/// use `632 x 840`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum DeviceProfile {
    Paperwhite5,
    #[default]
    Paperwhite6,
    Scribe,
    Scribe2,
    Scribe3,
    Scribe3NoFrontlight,
}

impl DeviceProfile {
    /// Parse a profile identifier (case-insensitive). Unknown identifiers return
    /// `None` rather than silently assuming compatibility.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "pw5" | "paperwhite5" | "paperwhite-5" => Some(Self::Paperwhite5),
            "pw6" | "paperwhite6" | "paperwhite-6" => Some(Self::Paperwhite6),
            "scribe" | "scribe1" | "scribe2022" | "ksc" => Some(Self::Scribe),
            "scribe2" | "scribe2024" => Some(Self::Scribe2),
            "scribe3" | "scribe2025" => Some(Self::Scribe3),
            "scribe3-nofrontlight" | "scribe2025-nofrontlight" => Some(Self::Scribe3NoFrontlight),
            _ => None,
        }
    }

    /// Infer a profile from an observed native framebuffer dimension pair
    /// (portrait or landscape).
    pub fn from_native_framebuffer(width: u32, height: u32) -> Option<Self> {
        let (short, long) = if width <= height {
            (width, height)
        } else {
            (height, width)
        };
        match (short, long) {
            (1236, 1648) => Some(Self::Paperwhite5),
            (1272, 1696) | (1264, 1680) => Some(Self::Paperwhite6),
            (1860, 2480) => Some(Self::Scribe),
            (1980, 2640) => Some(Self::Scribe3),
            _ => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Paperwhite5 => "pw5",
            Self::Paperwhite6 => "pw6",
            Self::Scribe => "scribe",
            Self::Scribe2 => "scribe2",
            Self::Scribe3 => "scribe3",
            Self::Scribe3NoFrontlight => "scribe3-nofrontlight",
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Paperwhite5 => "Kindle Paperwhite 5",
            Self::Paperwhite6 => "Kindle Paperwhite 6",
            Self::Scribe => "Kindle Scribe",
            Self::Scribe2 => "Kindle Scribe (2024)",
            Self::Scribe3 => "Kindle Scribe (2025)",
            Self::Scribe3NoFrontlight => "Kindle Scribe (2025, No Frontlight)",
        }
    }

    /// Portrait logical design canvas in logical pixels.
    pub const fn portrait_logical_size(self) -> (u32, u32) {
        match self {
            Self::Paperwhite5 => (618, 824),
            Self::Paperwhite6 => (636, 848),
            Self::Scribe | Self::Scribe2 => (930, 1240),
            Self::Scribe3 | Self::Scribe3NoFrontlight => (990, 1320),
        }
    }

    /// Logical design canvas for portrait (`landscape == false`) or landscape.
    pub const fn logical_size(self, landscape: bool) -> (u32, u32) {
        let (w, h) = self.portrait_logical_size();
        if landscape { (h, w) } else { (w, h) }
    }

    /// Expected visible portrait framebuffer size on native Kindle hardware.
    pub const fn native_framebuffer_size(self) -> (u32, u32) {
        match self {
            Self::Paperwhite5 => (1236, 1648),
            // Stock Sangria device tree declares 1272x1696 for panel and display.
            Self::Paperwhite6 => (1272, 1696),
            Self::Scribe | Self::Scribe2 => (1860, 2480),
            Self::Scribe3 | Self::Scribe3NoFrontlight => (1980, 2640),
        }
    }

    pub const fn scale_factor(self) -> f32 {
        2.0
    }

    pub const fn is_scribe(self) -> bool {
        self.portrait_logical_size().0 >= 900
    }

    pub const fn has_frontlight(self) -> bool {
        !matches!(self, Self::Scribe3NoFrontlight)
    }

    pub const fn has_warmth(self) -> bool {
        !matches!(self, Self::Scribe3NoFrontlight)
    }

    /// True on profiles equipped with a physical portrait accelerometer.
    pub const fn has_orientation(self) -> bool {
        self.is_scribe()
    }
}

impl FromStr for DeviceProfile {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
            .ok_or("unknown device profile; use pw5, pw6, scribe, scribe2, scribe3, or scribe3-nofrontlight")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_geometry_capabilities_and_native_fb_mapping() {
        assert_eq!(DeviceProfile::Paperwhite5.logical_size(false), (618, 824));
        assert_eq!(DeviceProfile::Paperwhite5.native_framebuffer_size(), (1236, 1648));
        assert_eq!(DeviceProfile::Paperwhite6.logical_size(false), (636, 848));
        assert_eq!(DeviceProfile::Paperwhite6.native_framebuffer_size(), (1272, 1696));
        assert_eq!(DeviceProfile::Scribe.logical_size(false), (930, 1240));
        assert_eq!(DeviceProfile::Scribe.logical_size(true), (1240, 930));
        assert_eq!(DeviceProfile::Scribe.native_framebuffer_size(), (1860, 2480));
        assert!(DeviceProfile::Scribe.is_scribe());
        assert!(DeviceProfile::Scribe.has_orientation());
        assert!(!DeviceProfile::Paperwhite6.is_scribe());
        assert!(!DeviceProfile::Paperwhite6.has_orientation());
        assert!(!DeviceProfile::Scribe3NoFrontlight.has_frontlight());
        assert!(!DeviceProfile::Scribe3NoFrontlight.has_warmth());

        assert_eq!(
            DeviceProfile::from_native_framebuffer(2480, 1860),
            Some(DeviceProfile::Scribe)
        );
        assert_eq!(
            DeviceProfile::from_native_framebuffer(1272, 1696),
            Some(DeviceProfile::Paperwhite6)
        );
        assert_eq!(DeviceProfile::parse("colorsoft"), None);
        assert_eq!(DeviceProfile::parse("scribe2025"), Some(DeviceProfile::Scribe3));
    }
}
