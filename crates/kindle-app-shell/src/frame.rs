//! Declarative Kindle Suite application frame configuration & validation
//! (`04-app-framework.md`, Principle P21).
//!
//! Each of the four host apps (`weread`, `legado-kindle`, `bilicomics`,
//! `aidokuForKindle`) declares an [`AppFrameConfig`] filling only the kit's
//! typed slots:
//! - `1..=3` middle App nav tabs (kit prepends Shelf and appends Settings ->
//!   `4..=5` total items).
//! - Shelf filters and `⋯`-menu management actions.
//! - App-specific settings groups placed before the fixed 5 shared kit groups.

use std::fmt;

use kindle_eink_ui::icons::IconId;

use crate::chrome::ShellNavTab;
use crate::i18n::ShellStrings;

/// High-level media modality of the host Kindle application.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum AppKind {
    Text,
    Comic,
}

/// One App-provided middle navigation tab placed between Shelf (always first)
/// and Settings (always last).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppNavSlot<A> {
    pub label: String,
    pub icon: IconId,
    pub action: A,
}

/// Configuration validation errors enforced by [`AppFrameConfig::validate`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FrameConfigError {
    InvalidAppNavCount(usize),
    EmptyNavLabel(usize),
    EmptyVersion,
}

impl fmt::Display for FrameConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidAppNavCount(n) => write!(
                f,
                "expected 2..=3 App nav tabs (4..=5 total with Shelf and Settings), got {n}"
            ),
            Self::EmptyNavLabel(idx) => write!(f, "App nav tab at index {idx} has empty label"),
            Self::EmptyVersion => f.write_str("AppFrameConfig.version must not be empty"),
        }
    }
}

impl std::error::Error for FrameConfigError {}

/// Declarative per-app frame configuration shared across the four Kindle Suite
/// applications (`04-app-framework.md`).
#[derive(Clone, Debug)]
pub struct AppFrameConfig<A> {
    pub kind: AppKind,
    /// Middle App tabs only (`2..=3` items). The kit always prepends Shelf
    /// (`IconId::Book`) and appends Settings (`IconId::Settings`) for `4..=5`
    /// total nav tabs.
    pub app_nav_tabs: Vec<AppNavSlot<A>>,
    /// Set `false` to hide the tap-zone preset row in Settings -> Reading
    /// (Legado).
    pub use_tap_zones: bool,
    /// Optional logout confirmation body copy (WeRead / BiliComics).
    pub logout_body: Option<String>,
    /// Application version string shown in About -> Version.
    pub version: String,
}

impl<A: Clone> AppFrameConfig<A> {
    /// Enforce P21 invariants (4..=5 total bottom-nav tabs, non-empty labels
    /// and version).
    pub fn validate(&self) -> Result<(), FrameConfigError> {
        if !(2..=3).contains(&self.app_nav_tabs.len()) {
            return Err(FrameConfigError::InvalidAppNavCount(
                self.app_nav_tabs.len(),
            ));
        }
        for (idx, tab) in self.app_nav_tabs.iter().enumerate() {
            if tab.label.trim().is_empty() {
                return Err(FrameConfigError::EmptyNavLabel(idx));
            }
        }
        if self.version.trim().is_empty() {
            return Err(FrameConfigError::EmptyVersion);
        }
        Ok(())
    }

    /// Total number of bottom navigation items (`4` or `5`).
    #[inline]
    pub fn total_nav_items(&self) -> usize {
        self.app_nav_tabs.len() + 2
    }

    /// Index of the fixed Settings tab (always the last item).
    #[inline]
    pub fn settings_nav_index(&self) -> usize {
        self.app_nav_tabs.len() + 1
    }

    /// Construct the complete 4- or 5-item bottom navigation slice with Shelf
    /// first and Settings last, using App-injected labels from `strings`.
    pub fn build_nav_tabs<'a>(
        &'a self,
        shelf_action: A,
        settings_action: A,
        strings: &'a ShellStrings,
    ) -> Vec<ShellNavTab<'a, A>> {
        let mut tabs = Vec::with_capacity(self.total_nav_items());
        tabs.push(ShellNavTab {
            icon: IconId::Book,
            label: &strings.nav.shelf,
            action: shelf_action,
        });
        for slot in &self.app_nav_tabs {
            tabs.push(ShellNavTab {
                icon: slot.icon,
                label: &slot.label,
                action: slot.action.clone(),
            });
        }
        tabs.push(ShellNavTab {
            icon: IconId::Settings,
            label: &strings.nav.settings,
            action: settings_action,
        });
        tabs
    }
}
