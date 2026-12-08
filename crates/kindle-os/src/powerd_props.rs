//! Thin typed adapter for Kindle `com.lab126.powerd` integer LIPC properties.
//!
//! Callers supply their own LIPC transport (e.g. `lipc-get-prop`/`lipc-set-prop`
//! or direct D-Bus LIPC calls) while sharing property names, integer parsing,
//! and strict hardware range validation across apps.

use crate::frontlight::FRONTLIGHT_MAX_LEVEL;
use std::fmt;

/// Kindle power daemon LIPC publisher name.
pub const POWERD_SERVICE: &str = "com.lab126.powerd";
/// Frontlight intensity property (`0..=24`).
pub const PROP_FL_INTENSITY: &str = "flIntensity";
/// Frontlight warmth / amber level property (`0..=24`).
pub const PROP_AMBER_LEVEL: &str = "currentAmberLevel";
/// Battery state-of-charge percentage (`0..=100`).
pub const PROP_BATT_LEVEL: &str = "battLevel";
/// Write `1` to reset Kindle's screensaver idle countdown.
pub const PROP_TOUCH_SCREENSAVER_TIMEOUT: &str = "touchScreenSaverTimeout";
/// Maximum valid battery percentage.
pub const BATTERY_MAX_PERCENT: u8 = 100;

/// Caller-supplied transport for reading and writing `com.lab126.powerd`
/// integer LIPC properties.
pub trait PowerdLipcTransport {
    type Error;

    /// Read a property value as raw text (whitespace is trimmed by the adapter).
    fn get_powerd_raw(&self, property: &str) -> Result<String, Self::Error>;

    /// Write an integer property value.
    fn set_powerd_int(&self, property: &str, value: i32) -> Result<(), Self::Error>;
}

/// Errors produced by [`PowerdProps`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PowerdPropError<E> {
    /// Underlying LIPC transport failure.
    Transport(E),
    /// `powerd` returned a value that did not parse as a `u8`.
    NonNumeric { property: &'static str },
    /// Value fell outside the property's documented hardware range.
    OutOfRange {
        property: &'static str,
        value: u8,
        max: u8,
    },
}

impl<E: fmt::Display> fmt::Display for PowerdPropError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(err) => write!(f, "{err}"),
            Self::NonNumeric { property } => {
                write!(f, "powerd property '{property}' returned a nonnumeric value")
            }
            Self::OutOfRange {
                property,
                value,
                max,
            } => write!(
                f,
                "powerd property '{property}' value {value} is outside 0..={max}"
            ),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for PowerdPropError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(err) => Some(err),
            _ => None,
        }
    }
}

/// Typed `com.lab126.powerd` integer property client backed by any
/// [`PowerdLipcTransport`].
#[derive(Debug, Clone, Copy)]
pub struct PowerdProps<T> {
    transport: T,
}

impl<T> PowerdProps<T> {
    pub const fn new(transport: T) -> Self {
        Self { transport }
    }

    pub const fn transport(&self) -> &T {
        &self.transport
    }

    pub fn into_inner(self) -> T {
        self.transport
    }
}

impl<T: PowerdLipcTransport> PowerdProps<T> {
    fn read_u8(&self, property: &'static str) -> Result<u8, PowerdPropError<T::Error>> {
        let raw = self
            .transport
            .get_powerd_raw(property)
            .map_err(PowerdPropError::Transport)?;
        raw.trim()
            .parse::<u8>()
            .map_err(|_| PowerdPropError::NonNumeric { property })
    }

    fn write_bounded(
        &self,
        property: &'static str,
        value: u8,
        max: u8,
    ) -> Result<(), PowerdPropError<T::Error>> {
        if value > max {
            return Err(PowerdPropError::OutOfRange {
                property,
                value,
                max,
            });
        }
        self.transport
            .set_powerd_int(property, i32::from(value))
            .map_err(PowerdPropError::Transport)
    }

    /// Read current frontlight brightness (`flIntensity`).
    pub fn brightness(&self) -> Result<u8, PowerdPropError<T::Error>> {
        self.read_u8(PROP_FL_INTENSITY)
    }

    /// Set frontlight brightness (`0..=24`).
    pub fn set_brightness(&self, value: u8) -> Result<(), PowerdPropError<T::Error>> {
        self.write_bounded(PROP_FL_INTENSITY, value, FRONTLIGHT_MAX_LEVEL)
    }

    /// Read current frontlight warmth (`currentAmberLevel`).
    pub fn warmth(&self) -> Result<u8, PowerdPropError<T::Error>> {
        self.read_u8(PROP_AMBER_LEVEL)
    }

    /// Set frontlight warmth (`0..=24`).
    pub fn set_warmth(&self, value: u8) -> Result<(), PowerdPropError<T::Error>> {
        self.write_bounded(PROP_AMBER_LEVEL, value, FRONTLIGHT_MAX_LEVEL)
    }

    /// Read validated battery state-of-charge (`0..=100`).
    pub fn battery_percentage(&self) -> Result<u8, PowerdPropError<T::Error>> {
        let value = self.read_u8(PROP_BATT_LEVEL)?;
        if value > BATTERY_MAX_PERCENT {
            return Err(PowerdPropError::OutOfRange {
                property: PROP_BATT_LEVEL,
                value,
                max: BATTERY_MAX_PERCENT,
            });
        }
        Ok(value)
    }

    /// Reset Kindle's idle screensaver countdown (`touchScreenSaverTimeout = 1`).
    pub fn reset_idle_timer(&self) -> Result<(), PowerdPropError<T::Error>> {
        self.transport
            .set_powerd_int(PROP_TOUCH_SCREENSAVER_TIMEOUT, 1)
            .map_err(PowerdPropError::Transport)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    #[derive(Default)]
    struct MockTransport {
        reads: RefCell<HashMap<&'static str, Result<String, &'static str>>>,
        writes: RefCell<Vec<(String, i32)>>,
        fail_writes: bool,
    }

    impl PowerdLipcTransport for &MockTransport {
        type Error = &'static str;

        fn get_powerd_raw(&self, property: &str) -> Result<String, Self::Error> {
            self.reads
                .borrow()
                .get(property)
                .cloned()
                .unwrap_or(Err("missing"))
        }

        fn set_powerd_int(&self, property: &str, value: i32) -> Result<(), Self::Error> {
            if self.fail_writes {
                return Err("write failed");
            }
            self.writes.borrow_mut().push((property.to_string(), value));
            Ok(())
        }
    }

    #[test]
    fn reads_writes_and_validates_powerd_ranges() {
        let mock = MockTransport::default();
        mock.reads
            .borrow_mut()
            .insert(PROP_FL_INTENSITY, Ok(" 14\n".into()));
        mock.reads
            .borrow_mut()
            .insert(PROP_AMBER_LEVEL, Ok("8".into()));
        mock.reads
            .borrow_mut()
            .insert(PROP_BATT_LEVEL, Ok("92\r\n".into()));

        let props = PowerdProps::new(&mock);
        assert_eq!(props.brightness(), Ok(14));
        assert_eq!(props.warmth(), Ok(8));
        assert_eq!(props.battery_percentage(), Ok(92));

        assert_eq!(props.set_brightness(24), Ok(()));
        assert_eq!(props.set_warmth(0), Ok(()));
        assert_eq!(props.reset_idle_timer(), Ok(()));
        assert_eq!(
            *mock.writes.borrow(),
            vec![
                (PROP_FL_INTENSITY.to_string(), 24),
                (PROP_AMBER_LEVEL.to_string(), 0),
                (PROP_TOUCH_SCREENSAVER_TIMEOUT.to_string(), 1),
            ]
        );

        assert_eq!(
            props.set_brightness(25),
            Err(PowerdPropError::OutOfRange {
                property: PROP_FL_INTENSITY,
                value: 25,
                max: 24,
            })
        );
        assert_eq!(
            props.set_warmth(99),
            Err(PowerdPropError::OutOfRange {
                property: PROP_AMBER_LEVEL,
                value: 99,
                max: 24,
            })
        );
    }

    #[test]
    fn rejects_nonnumeric_and_out_of_range_battery() {
        let mock = MockTransport::default();
        mock.reads
            .borrow_mut()
            .insert(PROP_BATT_LEVEL, Ok("105".into()));
        mock.reads
            .borrow_mut()
            .insert(PROP_FL_INTENSITY, Ok("abc".into()));

        let props = PowerdProps::new(&mock);
        assert_eq!(
            props.battery_percentage(),
            Err(PowerdPropError::OutOfRange {
                property: PROP_BATT_LEVEL,
                value: 105,
                max: 100,
            })
        );
        assert_eq!(
            props.brightness(),
            Err(PowerdPropError::NonNumeric {
                property: PROP_FL_INTENSITY,
            })
        );
        assert_eq!(props.warmth(), Err(PowerdPropError::Transport("missing")));
    }
}
