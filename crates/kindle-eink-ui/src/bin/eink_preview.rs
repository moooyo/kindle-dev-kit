//! Zero-dependency interactive desktop preview binary showcasing standard
//! `kindle-eink-ui` widgets, virtualized scrolling lists, and modal barriers.
//!
//! Run with: `cargo run -p kindle-eink-ui --bin eink_preview`

use kindle_eink_ui::preview::{PreviewConfig, serve_preview};
use kindle_eink_ui::{
    Align, AppContext, BoxStyle, Edges, EinkApp, FontRegistry, IconId, Justify, LayoutStyle,
    PressStyle, RefreshIntent, Size, TextStyle, Ui, bottom_nav, modal_backdrop, modal_dialog,
    page_header, tab_strip, virtual_list,
};
use kindle_hw::refresh::SwipeDirection;

#[derive(Clone, Debug)]
enum DemoAction {
    SelectTab(usize),
    SelectRow(usize),
    ScrollBy(i32),
    ToggleModal,
    ToggleDark,
    CloseModal,
}

struct PreviewShowcaseApp {
    active_tab: usize,
    selected_row: usize,
    scroll_y: i32,
    show_modal: bool,
    dark_mode: bool,
}

impl EinkApp for PreviewShowcaseApp {
    type Action = DemoAction;

    fn update(&mut self, action: DemoAction, ctx: &mut AppContext<DemoAction>) {
        match action {
            DemoAction::SelectTab(t) => {
                self.active_tab = t;
                self.scroll_y = 0;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::SelectRow(idx) => {
                self.selected_row = idx;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::ScrollBy(delta) => {
                self.scroll_y = (self.scroll_y + delta).max(0);
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::ToggleModal => {
                self.show_modal = !self.show_modal;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::ToggleDark => {
                self.dark_mode = !self.dark_mode;
                ctx.set_dark_mode(self.dark_mode);
                ctx.request_refresh(RefreshIntent::CleanFlash);
            }
            DemoAction::CloseModal => {
                self.show_modal = false;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
        }
    }

    fn on_gesture(&mut self, gesture: kindle_eink_ui::Gesture, ctx: &mut AppContext<DemoAction>) {
        if let kindle_eink_ui::Gesture::Swipe { direction, .. } = gesture {
            match direction {
                SwipeDirection::Up => ctx.dispatch(DemoAction::ScrollBy(240)),
                SwipeDirection::Down => ctx.dispatch(DemoAction::ScrollBy(-240)),
                _ => {}
            }
        }
    }

    fn view(&self, ui: &mut Ui<'_, DemoAction>) {
        let t = *ui.theme();
        let viewport_h = (t.logical_height as i32)
            .saturating_sub(t.header_height as i32)
            .saturating_sub(t.tab_strip_height as i32)
            .saturating_sub(t.bottom_nav_height as i32)
            .max(200);

        ui.zstack(LayoutStyle::fill(), |ui| {
            ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
                page_header(
                    ui,
                    "Kindle E-Ink Preview",
                    Some((IconId::Light, DemoAction::ToggleDark)),
                    Some((IconId::Settings, DemoAction::ToggleModal)),
                );
                tab_strip(
                    ui,
                    &[
                        ("Catalog", DemoAction::SelectTab(0)),
                        ("Bookmarks", DemoAction::SelectTab(1)),
                        ("Sources", DemoAction::SelectTab(2)),
                    ],
                    self.active_tab,
                );
                virtual_list(
                    ui,
                    500,
                    t.row_height,
                    0,
                    self.scroll_y,
                    viewport_h,
                    LayoutStyle::fill(),
                    |ui, idx| {
                        let active = idx == self.selected_row;
                        let row = ui.panel(
                            LayoutStyle::fill_width()
                                .with_height(Size::Fixed(t.row_height))
                                .with_padding(Edges::vh(0, t.margin)),
                            BoxStyle::bordered(
                                Some(if active {
                                    t.palette.pale
                                } else {
                                    t.palette.paper
                                }),
                                t.palette.weak_line,
                                t.rule_width,
                            ),
                            |ui| {
                                ui.hstack(
                                    LayoutStyle::fill()
                                        .with_align(Align::Center)
                                        .with_justify(Justify::SpaceBetween),
                                    |ui| {
                                        ui.text(
                                            &format!("Chapter {} - Tab {}", idx + 1, self.active_tab + 1),
                                            TextStyle::new(t.body_size, t.palette.ink)
                                                .with_bold(active),
                                        );
                                        ui.text(
                                            &format!("p. {}", (idx + 1) * 12),
                                            TextStyle::new(t.meta_size, t.palette.muted),
                                        );
                                    },
                                );
                            },
                        );
                        ui.on_touch(row, DemoAction::SelectRow(idx), PressStyle::InvertBinary);
                    },
                );
                bottom_nav(
                    ui,
                    &[
                        (IconId::Book, "Shelf", DemoAction::SelectTab(0)),
                        (IconId::Toc, "Chapters", DemoAction::SelectTab(1)),
                        (IconId::Settings, "Modal", DemoAction::ToggleModal),
                    ],
                    self.active_tab.min(2),
                );
            });

            if self.show_modal {
                modal_backdrop(ui, Some(DemoAction::CloseModal), |ui| {
                    modal_dialog(
                        ui,
                        "Modal Barrier Demo",
                        "Taps and swipes outside this card are captured by the modal barrier and never leak to rows behind it.",
                        Some(("OK", DemoAction::CloseModal)),
                        Some(("Dark Mode", DemoAction::ToggleDark)),
                    );
                });
            }
        });
    }
}

fn main() -> std::io::Result<()> {
    let mut bind_addr = "127.0.0.1:7878".to_owned();
    let mut initial_dark_mode = false;
    let mut initial_profile = kindle_hw::profile::DeviceProfile::Scribe;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--addr" | "--preview-addr" => {
                bind_addr = args.next().ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "--addr requires <host:port>",
                    )
                })?;
            }
            "--dark" => initial_dark_mode = true,
            "--profile" | "--device" => {
                let raw = args.next().ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "--profile requires ksc|kpw6",
                    )
                })?;
                if raw.eq_ignore_ascii_case("kpw6") || raw.eq_ignore_ascii_case("pw6") {
                    initial_profile = kindle_hw::profile::DeviceProfile::Paperwhite6;
                } else {
                    initial_profile = kindle_hw::profile::DeviceProfile::Scribe;
                }
            }
            "-h" | "--help" => {
                println!(
                    "Usage: eink_preview [--addr <host:port>] [--profile ksc|kpw6] [--dark] [<host:port>]"
                );
                return Ok(());
            }
            other if !other.starts_with('-') => {
                bind_addr = other.to_owned();
            }
            other => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("unknown argument: {other}"),
                ));
            }
        }
    }

    let config = PreviewConfig {
        bind_addr,
        initial_profile,
        initial_dark_mode,
        ..PreviewConfig::default()
    };
    let app = PreviewShowcaseApp {
        active_tab: 0,
        selected_row: 0,
        scroll_y: 0,
        show_modal: false,
        dark_mode: initial_dark_mode,
    };
    serve_preview(app, FontRegistry::new_fallback(), config)
}
