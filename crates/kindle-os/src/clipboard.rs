//! Application-local text clipboard (no OS clipboard daemon required).

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClipboardKind {
    Default,
    Selection,
}

/// Separate owned text slots retained only for the current process's lifetime.
#[derive(Default, Debug)]
pub struct ClipboardStore {
    default_text: Option<String>,
    selection_text: Option<String>,
}

impl ClipboardStore {
    pub fn set(&mut self, kind: ClipboardKind, text: &str) {
        let destination = match kind {
            ClipboardKind::Default => &mut self.default_text,
            ClipboardKind::Selection => &mut self.selection_text,
        };
        *destination = Some(text.to_owned());
    }

    pub fn text(&self, kind: ClipboardKind) -> Option<String> {
        match kind {
            ClipboardKind::Default => self.default_text.clone(),
            ClipboardKind::Selection => self.selection_text.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_selection_slots_are_independent() {
        let mut store = ClipboardStore::default();
        assert_eq!(store.text(ClipboardKind::Default), None);
        assert_eq!(store.text(ClipboardKind::Selection), None);
        store.set(ClipboardKind::Default, "Explicit copy");
        store.set(ClipboardKind::Selection, "Selected text");
        assert_eq!(store.text(ClipboardKind::Default).as_deref(), Some("Explicit copy"));
        assert_eq!(store.text(ClipboardKind::Selection).as_deref(), Some("Selected text"));
        store.set(ClipboardKind::Default, "");
        assert_eq!(store.text(ClipboardKind::Default).as_deref(), Some(""));
    }
}
