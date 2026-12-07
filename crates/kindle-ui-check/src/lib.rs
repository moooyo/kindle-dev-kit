//! Compile-and-render smoke verification crate for `@kindle-ui` (T3-A + T3-B),
//! driven by `kindle-ui-harness` (T4-D), plus reusable static E-ink UI
//! constraint checks in [`constraints`].
//!
//! Consuming applications do not depend on this crate for runtime rendering;
//! they point `slint-build` directly at `third_party/kindle-dev-kit/ui` via
//! `with_library_paths`, and may depend on `kindle-ui-check` as a dev-dependency
//! to reuse [`constraints`].

pub mod constraints;

slint::include_modules!();

#[cfg(test)]
mod tests {
    use super::*;
    use kindle_ui_harness::{HeadlessHarness, HeadlessProfile};
    use slint::ComponentHandle;

    #[test]
    fn all_four_ui_kit_layers_render_on_ksc_and_kpw6_light_and_dark() {
        let harness = HeadlessHarness::install().expect("Install HeadlessHarness platform");
        let ui = KindleUiSmokeWindow::new().expect("Instantiate KindleUiSmokeWindow");
        let window = harness
            .active_window()
            .expect("Harness must capture instantiated Slint window");

        let sleep = ui.global::<KindleSleepModel>();
        sleep.set_title("Kindle Dev Kit".into());
        sleep.set_author("Shared UI Smoke".into());

        let profiles = [
            (HeadlessProfile::KSC, false),
            (HeadlessProfile::KSC, true),
            (HeadlessProfile::KPW6, false),
            (HeadlessProfile::KPW6, true),
        ];
        // (scene, panel, text_subtool, comic_tab, text_tab, keyboard_mode)
        let states = [
            ("reader", "frontlight", "", "all", "toc", "pinyin"),
            ("reader", "progress", "", "all", "toc", "pinyin"),
            ("reader", "comic-reading", "", "all", "toc", "pinyin"),
            ("reader", "comic-picture", "", "all", "toc", "pinyin"),
            ("reader", "text-type", "", "all", "toc", "pinyin"),
            ("reader", "text-type", "font", "all", "toc", "pinyin"),
            ("reader", "text-type", "indent", "all", "toc", "pinyin"),
            ("reader", "text-type", "turn", "all", "toc", "pinyin"),
            ("comic-catalog", "frontlight", "", "all", "toc", "pinyin"),
            ("comic-catalog", "frontlight", "", "thumbnails", "toc", "pinyin"),
            ("text-catalog", "frontlight", "", "all", "toc", "pinyin"),
            ("text-catalog", "frontlight", "", "all", "marks", "pinyin"),
            ("text-catalog", "frontlight", "", "all", "notes", "pinyin"),
            ("overlay", "frontlight", "", "all", "toc", "pinyin"),
            ("keyboard", "frontlight", "", "all", "toc", "pinyin"),
            ("keyboard", "frontlight", "", "all", "toc", "numbers"),
            ("shell-library", "frontlight", "", "all", "toc", "pinyin"),
            ("shell-settings", "frontlight", "", "all", "toc", "pinyin"),
            ("shell-dialog", "frontlight", "", "all", "toc", "pinyin"),
            ("shell-qr", "frontlight", "", "all", "toc", "pinyin"),
            ("shell-search-list", "frontlight", "", "all", "toc", "pinyin"),
            ("shell-t7a-controls", "frontlight", "", "all", "toc", "pinyin"),
            ("shell-t7c-rows", "frontlight", "", "all", "toc", "pinyin"),
            ("shell-wave4-detail", "frontlight", "", "all", "toc", "pinyin"),
            ("shell-wave4-settings-popover", "frontlight", "", "all", "toc", "pinyin"),
            ("shell-wave4-settings-tabs", "frontlight", "", "all", "toc", "pinyin"),
            ("sleep", "frontlight", "", "all", "toc", "pinyin"),
        ];

        let mut png_checked = false;
        for (profile, dark) in profiles {
            let theme = ui.global::<KindleTheme>();
            theme.set_scribe(profile.is_scribe());
            theme.set_dark_surface(dark);
            window.set_profile(profile);

            let mut prev_frame = None;
            for (scene, panel, subtool, comic_tab, text_tab, kb_mode) in states {
                ui.set_active_scene(scene.into());
                ui.set_active_panel(panel.into());
                ui.set_text_subtool(subtool.into());
                ui.set_comic_catalog_tab(comic_tab.into());
                ui.set_text_catalog_tab(text_tab.into());
                ui.set_keyboard_mode(kb_mode.into());

                let frame = window.capture_gray8();
                assert_eq!((frame.width, frame.height), (profile.width, profile.height));
                assert!(
                    frame.stats().has_contrast,
                    "Expected visible contrast in profile={} dark={dark} state={scene}/{panel}/{subtool}/{comic_tab}/{text_tab}",
                    profile.id
                );

                if !png_checked {
                    let png = frame.encode_png().expect("Encode Gray8 PNG");
                    assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
                    png_checked = true;
                }
                if let Some(prev) = prev_frame.as_ref() {
                    let diff = frame.diff(prev).expect("Same-size frame diff");
                    assert!(
                        diff.changed_pixels > 0,
                        "Expected visual transition into {scene}/{panel}/{subtool}/{comic_tab}/{text_tab}/{kb_mode}"
                    );
                }
                prev_frame = Some(frame);
            }
        }

        // Verify synthetic pointer tap replay executes cleanly without panicking.
        window.tap(100.0, 100.0);
        window.swipe(400.0, 400.0, 120.0, 400.0, 4);
    }

    #[test]
    fn shared_ui_kit_passes_static_eink_constraints() {
        let ui_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui");
        let files = constraints::collect_slint_files(&ui_root).expect("collect kit ui/*.slint");
        assert!(!files.is_empty());

        let forbidden = constraints::check_forbidden_eink_primitives_with_options(
            &ui_root,
            &files,
            constraints::EinkConstraintOptions {
                forbid_scrolling_containers: false,
                ..constraints::EinkConstraintOptions::default()
            },
        )
        .expect("check forbidden primitives");
        assert!(
            forbidden.is_empty(),
            "Kit @kindle-ui forbidden primitive violations:\n{}",
            forbidden.join("\n")
        );

        let palette = constraints::check_monochrome_palette(&ui_root, &files)
            .expect("check monochrome palette");
        assert!(
            palette.is_empty(),
            "Kit @kindle-ui non-monochrome hex violations:\n{}",
            palette.join("\n")
        );

        let touch = constraints::check_touch_targets(
            &ui_root,
            &files,
            &["KindleSwitch", "KindleCheckbox", "KindleChip"],
            constraints::DEFAULT_MIN_TOUCH_TARGET_PX,
        )
        .expect("check touch targets");
        assert!(
            touch.is_empty(),
            "Kit @kindle-ui touch target violations:\n{}",
            touch.join("\n")
        );
    }
}
