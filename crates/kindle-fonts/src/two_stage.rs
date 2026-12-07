//! Framework-agnostic two-stage Kindle startup font planner.
//!
//! Selects the smallest `.rodata.startup_hot` subset covering Frame #1's
//! visible text before Frame #1 renders, then promotes the deferred
//! `.rodata.cold_deferred` full Sans/Serif faces after Frame #1 completes.

use crate::ranges_cover_text;

/// Stage-1 face registration choice selected by Unicode coverage over Frame #1
/// visible text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage1Selection {
    /// Only the compact bold subset is needed (e.g. 164 KiB covers all shelf glyphs).
    BoldOnlySubset,
    /// Both compact regular and bold startup subsets are needed.
    RegularAndBoldSubsets,
    /// Visible text includes glyphs outside the startup subsets; register full Sans immediately.
    FullSans,
}

/// Static bundled face set participating in two-stage cold-start registration.
#[derive(Clone, Copy, Debug)]
pub struct TwoStageFontSet<'a> {
    pub startup_sans_family: &'a str,
    pub full_sans_family: &'a str,
    pub full_serif_family: &'a str,
    pub startup_sans_regular: &'static [u8],
    pub startup_sans_bold: &'static [u8],
    pub startup_sans_regular_ranges: &'a [(u32, u32)],
    pub startup_sans_bold_ranges: &'a [(u32, u32)],
    pub full_sans_regular: &'static [u8],
    pub full_sans_bold: &'static [u8],
    pub full_serif_regular: &'static [u8],
    pub full_serif_bold: &'static [u8],
}

/// Evaluate which Stage-1 Sans faces are required to cover `visible_text`.
pub fn select_stage1_sans(
    visible_text: &str,
    bold_ranges: &[(u32, u32)],
    regular_ranges: &[(u32, u32)],
) -> Stage1Selection {
    if ranges_cover_text(bold_ranges, visible_text) {
        Stage1Selection::BoldOnlySubset
    } else if ranges_cover_text(regular_ranges, visible_text) {
        Stage1Selection::RegularAndBoldSubsets
    } else {
        Stage1Selection::FullSans
    }
}

/// Stateful tracker for two-stage startup vs post-Frame-1 font registration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TwoStageFontPlan {
    pub selection: Stage1Selection,
    pub using_startup_sans: bool,
    pub using_startup_serif: bool,
    pub sans_full_registered: bool,
    pub serif_full_registered: bool,
}

impl TwoStageFontPlan {
    /// Run Stage 1 before Frame #1: invokes `register_face(bytes, family_override)`
    /// for only the minimal Sans faces needed to render `visible_text`, returning
    /// the `(plan, stage1_family_name)` pair to bind onto `KindleTheme`.
    pub fn register_stage1<'a>(
        fonts: &TwoStageFontSet<'a>,
        visible_text: &str,
        mut register_face: impl FnMut(&'static [u8], Option<&str>),
    ) -> (Self, &'a str) {
        let selection = select_stage1_sans(
            visible_text,
            fonts.startup_sans_bold_ranges,
            fonts.startup_sans_regular_ranges,
        );
        let (using_startup_sans, sans_full_registered, stage1_family) = match selection {
            Stage1Selection::BoldOnlySubset => {
                register_face(fonts.startup_sans_bold, Some(fonts.startup_sans_family));
                (true, false, fonts.startup_sans_family)
            }
            Stage1Selection::RegularAndBoldSubsets => {
                register_face(fonts.startup_sans_regular, Some(fonts.startup_sans_family));
                register_face(fonts.startup_sans_bold, Some(fonts.startup_sans_family));
                (true, false, fonts.startup_sans_family)
            }
            Stage1Selection::FullSans => {
                register_face(fonts.full_sans_regular, None);
                register_face(fonts.full_sans_bold, None);
                (false, true, fonts.full_sans_family)
            }
        };
        let plan = Self {
            selection,
            using_startup_sans,
            using_startup_serif: true,
            sans_full_registered,
            serif_full_registered: false,
        };
        (plan, stage1_family)
    }

    /// Run Stage 2 after Frame #1 submits: registers any deferred full Sans and
    /// Serif faces and returns `true` when the caller should switch `KindleTheme`
    /// from the Stage-1 startup family to `(full_sans_family, full_serif_family)`.
    pub fn promote_stage2(
        &mut self,
        fonts: &TwoStageFontSet<'_>,
        mut register_face: impl FnMut(&'static [u8], Option<&str>),
    ) -> bool {
        if !self.sans_full_registered {
            register_face(fonts.full_sans_regular, None);
            register_face(fonts.full_sans_bold, None);
            self.sans_full_registered = true;
        }
        if !self.serif_full_registered {
            register_face(fonts.full_serif_regular, None);
            register_face(fonts.full_serif_bold, None);
            self.serif_full_registered = true;
        }
        let switched = self.using_startup_sans || self.using_startup_serif;
        self.using_startup_sans = false;
        self.using_startup_serif = false;
        switched
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOLD_RANGES: &[(u32, u32)] = &[(0x0020, 0x007E), (0x4E66, 0x4E66)]; // ASCII + '书'
    const REG_RANGES: &[(u32, u32)] = &[(0x0020, 0x007E), (0x4E66, 0x4E66), (0x67B6, 0x67B6)]; // + '架'

    fn sample_set() -> TwoStageFontSet<'static> {
        TwoStageFontSet {
            startup_sans_family: "Startup Sans",
            full_sans_family: "Noto Sans CJK SC",
            full_serif_family: "Noto Serif CJK SC",
            startup_sans_regular: b"sub-reg",
            startup_sans_bold: b"sub-bold",
            startup_sans_regular_ranges: REG_RANGES,
            startup_sans_bold_ranges: BOLD_RANGES,
            full_sans_regular: b"full-sans-reg",
            full_sans_bold: b"full-sans-bold",
            full_serif_regular: b"full-serif-reg",
            full_serif_bold: b"full-serif-bold",
        }
    }

    #[test]
    fn two_stage_plan_selects_minimal_subset_and_promotes_cleanly() {
        let set = sample_set();

        // 1. Bold-only fast path.
        let mut reg = Vec::new();
        let (mut plan, fam) = TwoStageFontPlan::register_stage1(&set, "书 123", |b, ov| {
            reg.push((b, ov.map(str::to_owned)));
        });
        assert_eq!(plan.selection, Stage1Selection::BoldOnlySubset);
        assert_eq!(fam, "Startup Sans");
        assert_eq!(reg.len(), 1);
        assert_eq!(reg[0].0, b"sub-bold");

        reg.clear();
        assert!(plan.promote_stage2(&set, |b, ov| reg.push((b, ov.map(str::to_owned)))));
        assert_eq!(reg.len(), 4);
        assert!(!plan.promote_stage2(&set, |_, _| {}));

        // 2. Regular+Bold subset path.
        let mut reg2 = Vec::new();
        let (plan2, fam2) = TwoStageFontPlan::register_stage1(&set, "书架", |b, ov| {
            reg2.push((b, ov.map(str::to_owned)));
        });
        assert_eq!(plan2.selection, Stage1Selection::RegularAndBoldSubsets);
        assert_eq!(fam2, "Startup Sans");
        assert_eq!(reg2.len(), 2);

        // 3. Full fallback when glyph is outside startup subsets.
        let mut reg3 = Vec::new();
        let (mut plan3, fam3) = TwoStageFontPlan::register_stage1(&set, "漫画", |b, ov| {
            reg3.push((b, ov.map(str::to_owned)));
        });
        assert_eq!(plan3.selection, Stage1Selection::FullSans);
        assert_eq!(fam3, "Noto Sans CJK SC");
        assert!(plan3.sans_full_registered);
        assert_eq!(reg3.len(), 2);

        let mut reg3_stage2 = Vec::new();
        assert!(plan3.promote_stage2(&set, |b, _| reg3_stage2.push(b)));
        // Only Serif faces remained deferred.
        assert_eq!(
            reg3_stage2,
            vec![b"full-serif-reg".as_slice(), b"full-serif-bold".as_slice()]
        );
    }
}
