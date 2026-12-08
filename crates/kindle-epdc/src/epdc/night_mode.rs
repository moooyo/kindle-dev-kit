//! Renderer-owned Linux framebuffer hardware inversion (`GRAYSCALE_8BIT` vs
//! `GRAYSCALE_8BIT_INVERTED`) with explicit opt-in and geometry safety checks.

use std::io;

use super::ffi::{FbFixScreeninfo, FbVarScreeninfo};

/// Hardware inversion must be explicitly opted into for approved models/firmware.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum NightModeConfig {
    #[default]
    SoftwareOnly,
    HardwareIfSupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModeSnapshot {
    pub variable: FbVarScreeninfo,
    pub fixed: FbFixScreeninfo,
}

impl ModeSnapshot {
    pub const fn kernel_inverse(self) -> bool {
        self.variable.bits_per_pixel == 8 && self.variable.grayscale == 2
    }

    pub const fn hardware_supported(self) -> bool {
        self.variable.bits_per_pixel == 8 && matches!(self.variable.grayscale, 1 | 2)
    }

    pub const fn same_layout(self, other: Self) -> bool {
        let a = self.variable;
        let b = other.variable;
        a.xres == b.xres
            && a.yres == b.yres
            && a.xres_virtual == b.xres_virtual
            && a.yres_virtual == b.yres_virtual
            && a.xoffset == b.xoffset
            && a.yoffset == b.yoffset
            && a.bits_per_pixel == b.bits_per_pixel
            && self.fixed.line_length == other.fixed.line_length
            && self.fixed.smem_start == other.fixed.smem_start
            && self.fixed.smem_len == other.fixed.smem_len
            && self.fixed.type_ == other.fixed.type_
            && self.fixed.visual == other.fixed.visual
    }
}

pub trait ModeIo {
    fn read(&mut self) -> io::Result<ModeSnapshot>;
    fn write(&mut self, variable: &FbVarScreeninfo) -> io::Result<()>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NightModeApplied {
    pub software_inverse: bool,
    pub changed: bool,
}

/// Tracks startup vs active hardware grayscale mode so process exit restores
/// the original stock value and sleep handoff restores the native baseline.
pub struct NightModeState {
    mapping: ModeSnapshot,
    observed: ModeSnapshot,
    original_grayscale: u32,
    native_grayscale: u32,
    hardware_enabled: bool,
    applied_desired: Option<bool>,
}

impl NightModeState {
    pub fn new(initial: ModeSnapshot, config: NightModeConfig) -> Self {
        let hardware_enabled =
            config == NightModeConfig::HardwareIfSupported && initial.hardware_supported();
        Self {
            mapping: initial,
            observed: initial,
            original_grayscale: initial.variable.grayscale,
            native_grayscale: initial.variable.grayscale,
            hardware_enabled,
            applied_desired: None,
        }
    }

    pub const fn native_inverse(&self) -> bool {
        self.mapping.variable.bits_per_pixel == 8 && self.native_grayscale == 2
    }

    pub const fn hardware_inverse(&self) -> bool {
        self.hardware_enabled && self.observed.kernel_inverse()
    }

    /// Return `true` iff the kernel framebuffer is currently in `Y8INV`
    /// (`grayscale == 2`) mode based on the latest verified observation.
    pub const fn observed_kernel_inverse(&self) -> bool {
        self.observed.kernel_inverse()
    }

    pub const fn software_inverse(&self, desired: bool) -> bool {
        desired ^ self.observed.kernel_inverse()
    }

    pub const fn applied_desired(&self) -> Option<bool> {
        self.applied_desired
    }

    fn read_checked(&self, io: &mut impl ModeIo) -> io::Result<ModeSnapshot> {
        let current = io.read()?;
        if !self.mapping.same_layout(current) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "framebuffer geometry changed during night-mode transition",
            ));
        }
        Ok(current)
    }

    fn write_grayscale(
        &mut self,
        io: &mut impl ModeIo,
        before: ModeSnapshot,
        target: u32,
    ) -> io::Result<ModeSnapshot> {
        if before.variable.grayscale == target {
            return Ok(before);
        }
        let mut next = before.variable;
        next.grayscale = target;
        if let Err(err) = io.write(&next) {
            self.hardware_enabled = false;
            return Err(err);
        }
        let after = self.read_checked(io)?;
        if after.variable.grayscale != target {
            self.hardware_enabled = false;
        }
        Ok(after)
    }

    pub fn apply(
        &mut self,
        io: &mut impl ModeIo,
        desired: bool,
    ) -> io::Result<NightModeApplied> {
        if self.applied_desired == Some(desired) {
            return Ok(NightModeApplied {
                software_inverse: self.software_inverse(desired),
                changed: false,
            });
        }
        let before = self.read_checked(io)?;
        let observed = if self.hardware_enabled && before.hardware_supported() {
            let target = if desired { 2 } else { 1 };
            match self.write_grayscale(io, before, target) {
                Ok(snap) => snap,
                Err(_) => self.read_checked(io)?,
            }
        } else {
            before
        };
        let changed = self.applied_desired.is_some()
            || observed.kernel_inverse() != self.observed.kernel_inverse();
        self.observed = observed;
        self.applied_desired = Some(desired);
        Ok(NightModeApplied {
            software_inverse: self.software_inverse(desired),
            changed,
        })
    }

    /// Restore the pre-launch kernel grayscale mode on clean shutdown.
    pub fn restore_original(&mut self, io: &mut impl ModeIo) -> io::Result<()> {
        let before = self.read_checked(io)?;
        if before.variable.grayscale != self.original_grayscale {
            self.observed = self.write_grayscale(io, before, self.original_grayscale)?;
        }
        self.applied_desired = None;
        Ok(())
    }
}

/// Direct Linux `/dev/fb0` [`ModeIo`] implementation operating on a borrowed
/// raw framebuffer descriptor.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug)]
pub struct LinuxFbModeIo {
    fd: libc::c_int,
}

#[cfg(target_os = "linux")]
impl LinuxFbModeIo {
    pub const fn new(fd: libc::c_int) -> Self {
        Self { fd }
    }
}

#[cfg(target_os = "linux")]
impl ModeIo for LinuxFbModeIo {
    fn read(&mut self) -> io::Result<ModeSnapshot> {
        let mut variable = FbVarScreeninfo::default();
        // SAFETY: Read-only GET ioctl into initialized ABI buffer.
        if unsafe { libc::ioctl(self.fd, super::ffi::FBIOGET_VSCREENINFO as _, &mut variable as *mut _) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut fixed = FbFixScreeninfo::default();
        // SAFETY: Read-only GET ioctl into initialized ABI buffer.
        if unsafe { libc::ioctl(self.fd, super::ffi::FBIOGET_FSCREENINFO as _, &mut fixed as *mut _) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(ModeSnapshot { variable, fixed })
    }

    fn write(&mut self, variable: &FbVarScreeninfo) -> io::Result<()> {
        // SAFETY: Valid `FbVarScreeninfo` buffer for `FBIOPUT_VSCREENINFO`.
        if unsafe { libc::ioctl(self.fd, super::ffi::FBIOPUT_VSCREENINFO as _, variable as *const _) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeIo {
        snap: ModeSnapshot,
        writes: Vec<u32>,
        fail_writes: bool,
    }

    impl ModeIo for FakeIo {
        fn read(&mut self) -> io::Result<ModeSnapshot> {
            Ok(self.snap)
        }

        fn write(&mut self, variable: &FbVarScreeninfo) -> io::Result<()> {
            if self.fail_writes {
                return Err(io::Error::from_raw_os_error(libc::EINVAL));
            }
            self.writes.push(variable.grayscale);
            self.snap.variable = *variable;
            Ok(())
        }
    }

    fn base_snap(grayscale: u32) -> ModeSnapshot {
        ModeSnapshot {
            variable: FbVarScreeninfo {
                xres: 1860,
                yres: 2480,
                xres_virtual: 1860,
                yres_virtual: 2480,
                bits_per_pixel: 8,
                grayscale,
                ..Default::default()
            },
            fixed: FbFixScreeninfo {
                line_length: 1860,
                smem_len: 1860 * 2480,
                ..Default::default()
            },
        }
    }

    #[test]
    fn hardware_night_mode_toggles_and_restores_original_grayscale() {
        let mut io = FakeIo { snap: base_snap(1), writes: Vec::new(), fail_writes: false };
        let mut state = NightModeState::new(io.snap, NightModeConfig::HardwareIfSupported);

        let dark = state.apply(&mut io, true).unwrap();
        assert!(!dark.software_inverse);
        assert!(state.hardware_inverse());
        assert_eq!(io.writes, vec![2]);

        state.restore_original(&mut io).unwrap();
        assert_eq!(io.snap.variable.grayscale, 1);
    }

    #[test]
    fn failed_hardware_write_falls_back_cleanly_to_software_inversion() {
        let mut io = FakeIo { snap: base_snap(1), writes: Vec::new(), fail_writes: true };
        let mut state = NightModeState::new(io.snap, NightModeConfig::HardwareIfSupported);

        let dark = state.apply(&mut io, true).unwrap();
        assert!(dark.software_inverse);
        assert!(!state.hardware_inverse());
    }
}
