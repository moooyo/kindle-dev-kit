//! Compile-and-render smoke verification crate for `@kindle-ui` (T3-A + T3-B).
//!
//! Consuming applications do not depend on this crate; they point `slint-build`
//! directly at `third_party/kindle-dev-kit/ui` via `with_library_paths`.

slint::include_modules!();

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
    use slint::platform::{Platform, WindowAdapter};
    use slint::{ComponentHandle, PhysicalSize};
    use std::cell::RefCell;
    use std::rc::Rc;

    struct SmokePlatform {
        last_window: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>,
    }

    impl Platform for SmokePlatform {
        fn create_window_adapter(
            &self,
        ) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            *self.last_window.borrow_mut() = Some(win.clone());
            Ok(win)
        }
    }

    #[test]
    fn all_four_ui_kit_layers_render_on_ksc_and_kpw6_light_and_dark() {
        let last_window: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>> =
            Rc::new(RefCell::new(None));
        slint::platform::set_platform(Box::new(SmokePlatform {
            last_window: last_window.clone(),
        }))
        .expect("Install MinimalSoftwareWindow test platform");

        let ui = KindleUiSmokeWindow::new().expect("Instantiate KindleUiSmokeWindow");
        let adapter = last_window
            .borrow()
            .clone()
            .expect("Platform must create MinimalSoftwareWindow");

        let sleep = ui.global::<KindleSleepModel>();
        sleep.set_title("Kindle Dev Kit".into());
        sleep.set_author("Shared UI Smoke".into());

        let profiles = [
            (true, false, 930u32, 1240u32),  // KSC light
            (true, true, 930u32, 1240u32),   // KSC software dark
            (false, false, 618u32, 824u32),  // KPW6 light
            (false, true, 618u32, 824u32),   // KPW6 software dark
        ];
        // (scene, panel, text_subtool, comic_tab, text_tab)
        let states = [
            ("reader", "frontlight", "", "all", "toc"),
            ("reader", "progress", "", "all", "toc"),
            ("reader", "comic-reading", "", "all", "toc"),
            ("reader", "comic-picture", "", "all", "toc"),
            ("reader", "text-type", "", "all", "toc"),
            ("reader", "text-type", "font", "all", "toc"),
            ("reader", "text-type", "indent", "all", "toc"),
            ("reader", "text-type", "turn", "all", "toc"),
            ("comic-catalog", "frontlight", "", "all", "toc"),
            ("comic-catalog", "frontlight", "", "thumbnails", "toc"),
            ("text-catalog", "frontlight", "", "all", "toc"),
            ("text-catalog", "frontlight", "", "all", "marks"),
            ("text-catalog", "frontlight", "", "all", "notes"),
            ("overlay", "frontlight", "", "all", "toc"),
            ("sleep", "frontlight", "", "all", "toc"),
        ];

        for (scribe, dark, width, height) in profiles {
            let theme = ui.global::<KindleTheme>();
            theme.set_scribe(scribe);
            theme.set_dark_surface(dark);
            adapter.set_size(PhysicalSize::new(width, height));

            let mut buffer = vec![Rgb565Pixel(0); (width * height) as usize];
            for (scene, panel, subtool, comic_tab, text_tab) in states {
                ui.set_active_scene(scene.into());
                ui.set_active_panel(panel.into());
                ui.set_text_subtool(subtool.into());
                ui.set_comic_catalog_tab(comic_tab.into());
                ui.set_text_catalog_tab(text_tab.into());
                adapter.request_redraw();
                slint::platform::update_timers_and_animations();
                let drew = adapter.draw_if_needed(|renderer| {
                    renderer.render(&mut buffer, width as usize);
                });
                assert!(
                    drew,
                    "Expected draw for scribe={scribe} dark={dark} state={scene}/{panel}/{subtool}/{comic_tab}/{text_tab}"
                );
                let first = buffer[0];
                assert!(
                    buffer.iter().any(|&px| px != first),
                    "Expected visible contrast in scribe={scribe} dark={dark} state={scene}/{panel}/{subtool}/{comic_tab}/{text_tab}"
                );
            }
        }
    }
}
