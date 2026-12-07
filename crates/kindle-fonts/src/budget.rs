//! Resource-bounded allowances for user custom font payloads, face counts,
//! reads, and directory inventories (`data/fonts/*.{ttf,otf}`).

use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub const MAX_FAMILY_BYTES: usize = 4096;
pub const MAX_VARIATION_AXES: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FontLimits {
    pub per_file_faces: usize,
    pub faces: usize,
    pub payload_and_metrics: usize,
    pub read_work: usize,
    pub inventory_entries: usize,
    pub inventory_path_bytes: usize,
}

impl Default for FontLimits {
    fn default() -> Self {
        Self {
            per_file_faces: 16,
            faces: 128,
            payload_and_metrics: 256 * 1024 * 1024,
            read_work: 128 * 1024 * 1024,
            inventory_entries: 256,
            inventory_path_bytes: 1024 * 1024,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FontUsage {
    pub faces: usize,
    pub payload_and_metrics: usize,
    pub read_work: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FontLimitError {
    Faces,
    Payload,
    Metadata,
    ReadWork,
    Inventory,
}

impl fmt::Display for FontLimitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Faces => "font face allowance is exhausted",
            Self::Payload => "font payload and metric-copy allowance is exhausted",
            Self::Metadata => "font metadata allowance is exhausted",
            Self::ReadWork => "font initialization read-work allowance is exhausted",
            Self::Inventory => "font directory inventory allowance is exhausted",
        })
    }
}

impl std::error::Error for FontLimitError {}

#[derive(Debug)]
pub enum FontBudgetError {
    Limit(FontLimitError),
    Io(io::Error),
}

impl fmt::Display for FontBudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Limit(e) => e.fmt(f),
            Self::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for FontBudgetError {}

impl From<FontLimitError> for FontBudgetError {
    fn from(value: FontLimitError) -> Self {
        Self::Limit(value)
    }
}

impl From<io::Error> for FontBudgetError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

pub struct FontBudget {
    pub limits: FontLimits,
    usage: FontUsage,
}

impl Default for FontBudget {
    fn default() -> Self {
        Self::new(FontLimits::default())
    }
}

impl FontBudget {
    pub const fn new(limits: FontLimits) -> Self {
        Self {
            limits,
            usage: FontUsage {
                faces: 0,
                payload_and_metrics: 0,
                read_work: 0,
            },
        }
    }

    pub const fn usage(&self) -> FontUsage {
        self.usage
    }

    /// Reserve before parsing metadata, copying metrics, or registering a source
    /// globally. Failed attempts and overwritten sources are not refunded.
    pub fn reserve_font(&mut self, bytes: usize, raw_faces: usize) -> Result<(), FontLimitError> {
        if raw_faces == 0 || raw_faces > self.limits.per_file_faces {
            return Err(FontLimitError::Faces);
        }
        let faces = self
            .usage
            .faces
            .checked_add(raw_faces)
            .filter(|faces| *faces <= self.limits.faces)
            .ok_or(FontLimitError::Faces)?;
        let copies = raw_faces
            .checked_add(1)
            .and_then(|count| bytes.checked_mul(count))
            .ok_or(FontLimitError::Payload)?;
        let payload_and_metrics = self
            .usage
            .payload_and_metrics
            .checked_add(copies)
            .filter(|bytes| *bytes <= self.limits.payload_and_metrics)
            .ok_or(FontLimitError::Payload)?;
        self.usage.faces = faces;
        self.usage.payload_and_metrics = payload_and_metrics;
        Ok(())
    }

    pub fn can_read_file(&self, bytes: usize) -> bool {
        bytes
            .checked_mul(2)
            .and_then(|bytes| self.usage.payload_and_metrics.checked_add(bytes))
            .is_some_and(|bytes| bytes <= self.limits.payload_and_metrics)
            && bytes <= self.remaining_read_work()
    }

    pub const fn remaining_read_work(&self) -> usize {
        self.limits.read_work.saturating_sub(self.usage.read_work)
    }

    /// Charge read bytes immediately so oversized or invalid files cannot bypass
    /// the initialization read-work ceiling.
    pub fn record_read(&mut self, bytes: usize) -> Result<(), FontLimitError> {
        self.usage.read_work = self.usage.read_work.checked_add(bytes).unwrap_or(usize::MAX);
        if self.usage.read_work > self.limits.read_work {
            return Err(FontLimitError::ReadWork);
        }
        Ok(())
    }

    pub fn payload_read_limit(&self, maximum: u64) -> u64 {
        ((self
            .limits
            .payload_and_metrics
            .saturating_sub(self.usage.payload_and_metrics)
            / 2) as u64)
            .min(self.remaining_read_work() as u64)
            .min(maximum)
    }
}

/// Read a font payload bounded by both `maximum` and `budget`, using a +1
/// sentinel byte to reject growing/oversized files cleanly.
pub fn read_font_payload(
    reader: impl Read,
    maximum: u64,
    budget: &mut FontBudget,
) -> Result<Vec<u8>, FontBudgetError> {
    if budget.remaining_read_work() == 0 {
        return Err(FontLimitError::ReadWork.into());
    }
    let maximum = budget.payload_read_limit(maximum);
    if maximum == 0 {
        return Err(FontLimitError::Payload.into());
    }
    let mut reader = reader.take(maximum.checked_add(1).ok_or(FontLimitError::Payload)?);
    let mut bytes = Vec::new();
    let mut fragment = [0u8; 8192];
    loop {
        let read = reader.read(&mut fragment)?;
        if read == 0 {
            break;
        }
        budget.record_read(read)?;
        if bytes
            .len()
            .checked_add(read)
            .is_none_or(|length| length as u64 > maximum)
        {
            return Err(FontLimitError::Payload.into());
        }
        bytes.extend_from_slice(&fragment[..read]);
    }
    Ok(bytes)
}

/// Enumerate entries in `directory` subject to `limits.inventory_entries` and
/// `limits.inventory_path_bytes`, returning a deterministically sorted list.
pub fn font_inventory(directory: &Path, limits: FontLimits) -> Result<Vec<PathBuf>, FontBudgetError> {
    let mut paths = Vec::new();
    let mut bytes = 0usize;
    let prefix_bytes = directory.as_os_str().as_encoded_bytes().len();
    for entry in fs::read_dir(directory)? {
        if paths.len() >= limits.inventory_entries {
            return Err(FontLimitError::Inventory.into());
        }
        let entry = entry?;
        let name = entry.file_name();
        let path_bytes = prefix_bytes
            .checked_add(1)
            .and_then(|b| b.checked_add(name.as_encoded_bytes().len()))
            .ok_or(FontLimitError::Inventory)?;
        bytes = bytes
            .checked_add(path_bytes)
            .filter(|b| *b <= limits.inventory_path_bytes)
            .ok_or(FontLimitError::Inventory)?;
        paths.push(entry.path());
    }
    paths.sort();
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_budget_enforces_payload_faces_and_read_work_limits() {
        let mut budget = FontBudget::new(FontLimits {
            per_file_faces: 2,
            faces: 3,
            payload_and_metrics: 1000,
            read_work: 300,
            inventory_entries: 4,
            inventory_path_bytes: 1024,
        });

        let data = vec![0xABu8; 100];
        let got = read_font_payload(&data[..], 500, &mut budget).unwrap();
        assert_eq!(got.len(), 100);
        budget.reserve_font(got.len(), 2).unwrap();
        assert_eq!(budget.usage().faces, 2);

        // Exceeding per-file face cap is rejected.
        assert_eq!(budget.reserve_font(10, 3), Err(FontLimitError::Faces));

        // Oversized stream trips read-work / payload cap.
        let big = vec![0xCDu8; 250];
        assert!(matches!(
            read_font_payload(&big[..], 500, &mut budget),
            Err(FontBudgetError::Limit(FontLimitError::Payload | FontLimitError::ReadWork))
        ));
    }
}
