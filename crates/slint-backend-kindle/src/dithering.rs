//! Final-frame dithering policy, independent of application profiles.
//!
//! Adapted from moooyo/bilicomics revision 7241a85. The framebuffer owner
//! snapshots this policy alongside the canonical scene before writing pixels.

use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub use kindle_hw::dithering::RawImageRegion;
#[cfg(any(not(test), test))]
pub(crate) use kindle_hw::dithering::{read_supported_scribe, software_gray, software_gray_row};
#[cfg(test)]
use kindle_hw::dithering::supported_scribe;

#[derive(Default)]
struct State {
    available: AtomicBool,
    requested: AtomicBool,
    revision: AtomicU32,
    delivery_uncertain: AtomicBool,
    advanced_refresh_rejected: AtomicBool,
    raw_regions: Mutex<Vec<RawImageRegion>>,
}

/// A producer-side choice for the image already published to the scene.
///
/// Availability describes a reviewed device/driver interface, not a physical
/// panel-quality measurement. Publish the choice with its matching Gray8 image,
/// rather than when an asynchronous preparation starts.
#[derive(Clone, Default)]
pub struct DitheringHandle {
    state: Arc<State>,
    wake: Option<Arc<OwnedFd>>,
}

impl DitheringHandle {
    pub(crate) fn native(wake: Arc<OwnedFd>) -> Self {
        // Installation only reads identity and framebuffer metadata. It must
        // not map display memory, submit updates, or acquire an input device.
        #[cfg(not(test))]
        let supported = std::fs::File::open("/proc/usid")
            .and_then(read_supported_scribe)
            .unwrap_or(false)
            && crate::framebuffer::probe_native_framebuffer()
                .is_ok_and(|information| information.supports_hardware_y4());
        // Fixtures must never depend on their host's native devices.
        #[cfg(test)]
        let supported = false;
        Self::with_availability(supported, Some(wake))
    }

    fn with_availability(available: bool, wake: Option<Arc<OwnedFd>>) -> Self {
        Self {
            state: Arc::new(State {
                available: AtomicBool::new(available),
                ..State::default()
            }),
            wake,
        }
    }

    pub fn hardware_y4_available(&self) -> bool {
        self.state.available.load(Ordering::Acquire)
    }

    /// Stage the mode of the currently presented image and wake the renderer.
    ///
    /// A true request survives explicit hardware rejection so the retained
    /// Gray8 scene receives software dithering until its replacement arrives.
    /// The result reports hardware eligibility, not ioctl or panel completion.
    /// Call this from the UI scene-publication transaction.
    pub fn set_hardware_y4(&self, enabled: bool) -> bool {
        if self.state.requested.swap(enabled, Ordering::AcqRel) != enabled {
            self.changed();
        }
        enabled && self.hardware_y4_available()
    }

    /// Stage explicit raw image regions for hardware Y4 dithering on the next
    /// frame (WeRead contract). Passing an empty slice clears raw regions.
    pub fn set_raw_regions(&self, regions: Vec<RawImageRegion>) -> bool {
        let enable = !regions.is_empty();
        if let Ok(mut slot) = self.state.raw_regions.lock() {
            *slot = regions;
        }
        self.set_hardware_y4(enable)
    }

    pub fn raw_regions(&self) -> Vec<RawImageRegion> {
        self.state
            .raw_regions
            .lock()
            .map(|slot| slot.clone())
            .unwrap_or_default()
    }

    pub fn hardware_y4_enabled(&self) -> bool {
        self.requested() && self.hardware_y4_available()
    }

    pub fn advanced_refresh_available(&self) -> bool {
        !self.state.advanced_refresh_rejected.load(Ordering::Acquire)
    }

    pub(crate) fn reject_advanced_refresh(&self) {
        self.state
            .advanced_refresh_rejected
            .store(true, Ordering::Release);
    }

    /// An uncertain SEND or fallback barrier permanently closes this owner's
    /// display admission. Changing the requested mode cannot clear this latch.
    pub fn dithering_delivery_uncertain(&self) -> bool {
        self.state.delivery_uncertain.load(Ordering::Acquire)
    }

    pub(crate) fn requested(&self) -> bool {
        self.state.requested.load(Ordering::Acquire)
    }

    pub(crate) fn revision(&self) -> u32 {
        self.state.revision.load(Ordering::Acquire)
    }

    pub(crate) fn reject_hardware(&self) {
        if self.state.available.swap(false, Ordering::AcqRel) {
            self.changed();
        }
    }

    pub(crate) fn block_uncertain_delivery(&self) {
        self.state.delivery_uncertain.store(true, Ordering::Release);
    }

    fn changed(&self) {
        self.state.revision.fetch_add(1, Ordering::AcqRel);
        if let Some(wake) = self.wake.as_ref() {
            crate::wakeup::poke(wake);
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(available: bool) -> Self {
        Self::with_availability(available, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Read};

    #[test]
    fn proc_identity_accepts_padding_without_consuming_it() {
        for suffix in [b"".as_slice(), b"\0", b"\0\0\0\0", b"\0\0\n", b"\n"] {
            let mut input = b"G0023L0000000000".to_vec();
            input.extend_from_slice(suffix);
            let mut reader = io::Cursor::new(input);
            assert!(read_supported_scribe(&mut reader).unwrap());
            assert_eq!(reader.position(), 16);
            assert_eq!(&reader.get_ref()[16..], suffix);
        }
    }

    #[test]
    fn short_or_malformed_identities_cannot_claim_support() {
        let synthetic = b"G0023L0000000000";
        for length in 0..16 {
            assert_eq!(
                read_supported_scribe(&synthetic[..length])
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::UnexpectedEof
            );
        }
        for position in [0, 3, 5, 6, 15] {
            let mut input = synthetic.to_vec();
            input[position] = 0;
            input.extend_from_slice(b"\0\0\0");
            assert!(!read_supported_scribe(input.as_slice()).unwrap());
        }
        for input in [
            b"G001PX0000000000".as_slice(),
            b"G003H30000000000",
            b"B0023L0000000000",
            b"G0023l0000000000",
            b"G0023L000000000!",
        ] {
            assert!(!read_supported_scribe(input).unwrap());
        }
    }

    struct IdentityReader {
        position: usize,
        fail_after: Option<usize>,
    }

    impl Read for IdentityReader {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            assert!(
                self.position < 16,
                "Transport padding must not be inspected"
            );
            assert!(output.len() <= 16 - self.position);
            if self.fail_after.is_some_and(|limit| self.position >= limit) {
                return Err(io::Error::from_raw_os_error(libc::EIO));
            }
            let count = output
                .len()
                .min(3)
                .min(self.fail_after.unwrap_or(16) - self.position);
            output[..count]
                .copy_from_slice(&b"G0023L0000000000"[self.position..self.position + count]);
            self.position += count;
            Ok(count)
        }
    }

    #[test]
    fn fragmented_reads_are_bounded_and_errors_remain_fail_closed() {
        let mut reader = IdentityReader {
            position: 0,
            fail_after: None,
        };
        assert!(read_supported_scribe(&mut reader).unwrap());
        assert_eq!(reader.position, 16);
        for fail_after in [0, 6, 15] {
            let mut reader = IdentityReader {
                position: 0,
                fail_after: Some(fail_after),
            };
            assert_eq!(
                read_supported_scribe(&mut reader)
                    .unwrap_err()
                    .raw_os_error(),
                Some(libc::EIO)
            );
            assert_eq!(reader.position, fail_after);
        }
    }

    #[test]
    fn only_reviewed_scribe_codes_are_admitted() {
        for code in [
            "27J", "2BL", "263", "227", "2BM", "23L", "23M", "270", "3V0", "3V1", "3X5", "3UV",
            "3X4", "3X3", "41E", "410",
        ] {
            assert!(supported_scribe(format!("G00{code}0000000000").as_bytes()));
        }
        for value in [
            "G001PX0000000000",
            "G003H30000000000",
            "B002270000000000",
            "9002270000000000",
            "G00227000000000",
            "G0022700000000000",
            "G00227000000000!",
            "g002270000000000",
            "G00227é000000000",
            "",
        ] {
            assert!(!supported_scribe(value.as_bytes()));
        }
    }

    #[test]
    fn rejection_retains_the_raw_request_and_uncertainty_survives_revisions() {
        let handle = DitheringHandle::for_test(true);
        assert!(!handle.hardware_y4_enabled());
        assert!(handle.set_hardware_y4(true));
        let revision = handle.revision();
        assert!(handle.set_hardware_y4(true));
        assert_eq!(handle.revision(), revision);
        handle.reject_hardware();
        assert!(!handle.hardware_y4_enabled());
        assert!(handle.requested());
        assert_ne!(handle.revision(), revision);
        handle.block_uncertain_delivery();
        handle.set_hardware_y4(false);
        handle.set_hardware_y4(true);
        assert!(handle.dithering_delivery_uncertain());
        assert!(handle.requested());
    }

    #[test]
    fn software_fallback_preserves_palette_and_physical_phase() {
        for y in 0..4 {
            for x in 0..4 {
                for level in 0..=15 {
                    assert_eq!(software_gray(level * 17, x, y), level * 17);
                }
                for value in 0..=255 {
                    assert_eq!(software_gray(value, x, y) % 17, 0);
                    assert_eq!(
                        software_gray(value, x + 4, y + 4),
                        software_gray(value, x, y)
                    );
                }
            }
        }
    }
}
