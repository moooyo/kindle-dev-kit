//! Two-stage startup/deferred font bootstrap orchestrator (`libc` + `std` only).
//!
//! Coordinates the common Kindle startup pattern across `aidokuForKindle`,
//! `bilicomics`, `weread`, and `legado-kindle`:
//! 1. Frame #1 registers lightweight startup subsets immediately.
//! 2. After Frame #1 submits (or on first missing-glyph encounter), deferred
//!    full CJK/serif faces are staged and mapped read-only via [`MappedFont`]
//!    without duplicating bitmask tracking or coverage checks per app.

use std::io;
use std::path::{Path, PathBuf};

use crate::{
    DeferredFaceSpec, DeferredFontPlan, MappedFont, is_staged_font_fresh, ranges_cover_char,
    ranges_cover_text, stage_font_if_needed,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FontFaceRole {
    StartupSubset,
    DeferredFull,
}

#[derive(Clone, Debug)]
pub struct FontFaceSpec {
    pub id: String,
    pub file_name: String,
    pub role: FontFaceRole,
    pub coverage: &'static [(u32, u32)],
    /// Optional known byte length of the staged font file. When `Some`,
    /// warm startups verify and `mmap` an existing fresh staged file directly
    /// without invoking `provide_bytes` or allocating a temporary `Vec<u8>`.
    pub expected_len: Option<usize>,
}

/// Reusable two-stage font loading orchestrator backed by [`DeferredFontPlan`].
pub struct FontBootstrap {
    stage_dir: PathBuf,
    faces: Vec<FontFaceSpec>,
    plan: DeferredFontPlan,
    mapped: Vec<Option<MappedFont>>,
}

impl FontBootstrap {
    pub fn new(stage_dir: impl Into<PathBuf>, faces: Vec<FontFaceSpec>) -> Self {
        let specs: Vec<DeferredFaceSpec> = faces
            .iter()
            .map(|f| DeferredFaceSpec {
                family: "",
                weight: 400.0,
                needed_on_frame1: f.role == FontFaceRole::StartupSubset,
            })
            .collect();
        let plan = DeferredFontPlan::from_specs(&specs);
        let mut mapped = Vec::with_capacity(faces.len());
        for _ in 0..faces.len() {
            mapped.push(None);
        }
        Self {
            stage_dir: stage_dir.into(),
            faces,
            plan,
            mapped,
        }
    }

    pub fn stage_dir(&self) -> &Path {
        &self.stage_dir
    }

    pub fn faces(&self) -> &[FontFaceSpec] {
        &self.faces
    }

    pub fn is_loaded(&self, index: usize) -> bool {
        self.plan.is_registered(index)
    }

    pub fn frame1_complete(&self) -> bool {
        self.plan.frame1_complete()
    }

    pub fn all_loaded(&self) -> bool {
        self.plan.next_pending_any().is_none()
    }

    /// Returns `true` if `text` is completely covered by already-loaded faces;
    /// returns `false` when at least one deferred full face should be promoted
    /// to avoid missing-glyph boxes.
    pub fn text_covered_by_loaded(&self, text: &str) -> bool {
        text.chars().all(|ch| {
            if ch.is_whitespace() || ch.is_ascii_control() {
                return true;
            }
            self.faces.iter().enumerate().any(|(idx, face)| {
                self.plan.is_registered(idx)
                    && !face.coverage.is_empty()
                    && ranges_cover_char(face.coverage, ch)
            })
        })
    }

    /// Load and register every `StartupSubset` face synchronously for Frame #1.
    pub fn load_startup_stage<E>(
        &mut self,
        mut provide_bytes: impl FnMut(usize, &FontFaceSpec) -> Result<Vec<u8>, E>,
        mut register: impl FnMut(usize, &FontFaceSpec, &MappedFont) -> Result<(), E>,
    ) -> Result<usize, Result<io::Error, E>> {
        let mut loaded = 0usize;
        while let Some(idx) = self.plan.next_pending_frame1() {
            self.load_face_at(idx, &mut provide_bytes, &mut register)?;
            loaded += 1;
        }
        Ok(loaded)
    }

    /// Load and register the next pending `DeferredFull` face (for incremental
    /// idle scheduling after Frame #1), returning `Ok(Some(index))` if one was
    /// loaded or `Ok(None)` when all faces are already loaded.
    pub fn load_next_deferred<E>(
        &mut self,
        mut provide_bytes: impl FnMut(usize, &FontFaceSpec) -> Result<Vec<u8>, E>,
        mut register: impl FnMut(usize, &FontFaceSpec, &MappedFont) -> Result<(), E>,
    ) -> Result<Option<usize>, Result<io::Error, E>> {
        if let Some(idx) = self.plan.next_pending_any() {
            self.load_face_at(idx, &mut provide_bytes, &mut register)?;
            return Ok(Some(idx));
        }
        Ok(None)
    }

    /// Ensure `text` has glyph coverage by promoting pending faces whose
    /// `coverage` includes `text`.
    pub fn ensure_text_coverage<E>(
        &mut self,
        text: &str,
        mut provide_bytes: impl FnMut(usize, &FontFaceSpec) -> Result<Vec<u8>, E>,
        mut register: impl FnMut(usize, &FontFaceSpec, &MappedFont) -> Result<(), E>,
    ) -> Result<usize, Result<io::Error, E>> {
        if self.text_covered_by_loaded(text) {
            return Ok(0);
        }
        let mut promoted = 0usize;
        for idx in 0..self.faces.len() {
            if self.plan.is_registered(idx) {
                continue;
            }
            let cov = self.faces[idx].coverage;
            if cov.is_empty() || ranges_cover_text(cov, text) {
                self.load_face_at(idx, &mut provide_bytes, &mut register)?;
                promoted += 1;
                if self.text_covered_by_loaded(text) {
                    break;
                }
            }
        }
        Ok(promoted)
    }

    fn load_face_at<E>(
        &mut self,
        idx: usize,
        provide_bytes: &mut impl FnMut(usize, &FontFaceSpec) -> Result<Vec<u8>, E>,
        register: &mut impl FnMut(usize, &FontFaceSpec, &MappedFont) -> Result<(), E>,
    ) -> Result<(), Result<io::Error, E>> {
        let path = self.stage_dir.join(&self.faces[idx].file_name);
        let mapped = if let Some(expected_len) = self.faces[idx].expected_len
            && is_staged_font_fresh(&path, expected_len)
            && let Ok(existing) = MappedFont::open(&path, Some(expected_len))
        {
            existing
        } else {
            let bytes = provide_bytes(idx, &self.faces[idx]).map_err(Err)?;
            stage_font_if_needed(&bytes, &path).map_err(Ok)?;
            MappedFont::open(&path, Some(bytes.len())).map_err(Ok)?
        };
        register(idx, &self.faces[idx], &mapped).map_err(Err)?;
        self.mapped[idx] = Some(mapped);
        self.plan.mark_registered(idx);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static SUBSET_RANGES: &[(u32, u32)] = &[(0x0020, 0x007E), (0x4E00, 0x4E10)];
    static FULL_RANGES: &[(u32, u32)] = &[(0x0020, 0x007E), (0x4E00, 0x9FFF)];

    #[test]
    fn bootstrap_loads_startup_first_then_promotes_deferred_on_missing_glyph() {
        let dir = std::env::temp_dir().join(format!(
            "kindle-fonts-bootstrap-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let faces = vec![
            FontFaceSpec {
                id: "sans-startup".into(),
                file_name: "startup.otf".into(),
                role: FontFaceRole::StartupSubset,
                coverage: SUBSET_RANGES,
                expected_len: Some(8),
            },
            FontFaceSpec {
                id: "sans-full".into(),
                file_name: "full.otf".into(),
                role: FontFaceRole::DeferredFull,
                coverage: FULL_RANGES,
                expected_len: Some(9),
            },
        ];
        let mut boot = FontBootstrap::new(&dir, faces.clone());
        let mut registered = Vec::new();
        let n = boot
            .load_startup_stage::<()>(
                |_, _| Ok(vec![0x4F, 0x54, 0x54, 0x4F, 1, 2, 3, 4]),
                |_, spec, mapped| {
                    assert_eq!(mapped.as_ref().len(), 8);
                    registered.push(spec.id.clone());
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(n, 1);
        assert!(boot.frame1_complete());
        assert_eq!(registered, vec!["sans-startup"]);
        assert!(boot.text_covered_by_loaded("Hello \u{4E00}"));
        assert!(!boot.text_covered_by_loaded("Hello \u{6F22}"));

        let promoted = boot
            .ensure_text_coverage::<()>(
                "Hello \u{6F22}",
                |_, _| Ok(vec![0x4F, 0x54, 0x54, 0x4F, 9, 8, 7, 6, 5]),
                |_, spec, _| {
                    registered.push(spec.id.clone());
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(promoted, 1);
        assert!(boot.all_loaded());
        assert!(boot.text_covered_by_loaded("Hello \u{6F22}"));

        // Warm startup must mmap the already-staged fresh files without calling provide_bytes.
        let mut warm = FontBootstrap::new(&dir, faces);
        let warm_n = warm
            .load_startup_stage::<()>(
                |_, _| panic!("warm staged font must not invoke provide_bytes"),
                |_, spec, mapped| {
                    assert_eq!(spec.id, "sans-startup");
                    assert_eq!(mapped.as_ref(), &[0x4F, 0x54, 0x54, 0x4F, 1, 2, 3, 4]);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(warm_n, 1);
        let warm_deferred = warm
            .load_next_deferred::<()>(
                |_, _| panic!("warm staged deferred font must not invoke provide_bytes"),
                |_, spec, mapped| {
                    assert_eq!(spec.id, "sans-full");
                    assert_eq!(mapped.as_ref(), &[0x4F, 0x54, 0x54, 0x4F, 9, 8, 7, 6, 5]);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(warm_deferred, Some(1));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
