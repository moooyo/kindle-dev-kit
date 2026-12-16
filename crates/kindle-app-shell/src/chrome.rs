//! Shared shell chrome: top header, bottom navigation, page bar, floating
//! toast overlay, waiting banner, and empty state wrappers.

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::types::{Align, BoxStyle, Edges, Justify, LayoutStyle, PressStyle};
use kindle_eink_ui::widgets::{
    bottom_nav, empty_state, page_header, pager, toast, waiting_indicator,
};

/// Top page header configuration for [`render_shell_frame`].
pub struct ShellHeader<'a, A> {
    pub title: &'a str,
    pub left: Option<(IconId, A)>,
    pub right: Option<(IconId, A)>,
}

/// One bottom navigation tab entry for [`render_shell_bottom_nav`] / [`render_shell_frame`].
#[derive(Clone)]
pub struct ShellNavTab<'a, A> {
    pub icon: IconId,
    pub label: &'a str,
    pub action: A,
}

/// Bottom pagination bar configuration for [`render_shell_frame`].
pub struct ShellPageBar<'a, A> {
    pub current_page: usize,
    pub total_pages: usize,
    pub prev_label: &'a str,
    pub next_label: &'a str,
    pub on_prev: Option<A>,
    pub on_next: Option<A>,
}

/// Render the standard monochrome bottom navigation bar (`76 / 64` px) with a
/// 4 px top indicator rule on the active tab.
pub fn render_shell_bottom_nav<A: Clone>(
    ui: &mut Ui<'_, A>,
    tabs: &[ShellNavTab<'_, A>],
    active_idx: usize,
) {
    let items: Vec<(IconId, &str, A)> = tabs
        .iter()
        .map(|tab| (tab.icon, tab.label, tab.action.clone()))
        .collect();
    bottom_nav(ui, &items, active_idx);
}

/// Render a centered, non-blocking inverted-binary toast banner floating at an
/// explicit `bottom_pad` distance from the bottom edge, with an optional
/// tap-to-dismiss action.
pub fn render_toast_overlay_at<A>(
    ui: &mut Ui<'_, A>,
    message: Option<&str>,
    bottom_pad: u16,
    on_dismiss: Option<(A, PressStyle)>,
) {
    let Some(msg) = message else {
        return;
    };
    if msg.is_empty() {
        return;
    }
    let t = *ui.theme();
    ui.vstack(
        LayoutStyle::fill()
            .with_padding(Edges::new(0, t.margin, bottom_pad, t.margin))
            .with_align(Align::Center)
            .with_justify(Justify::End),
        |ui| {
            let banner = toast(ui, msg);
            if let Some((action, press)) = on_dismiss {
                ui.on_touch(banner, action, press);
            }
        },
    );
}

/// Render a centered, non-blocking inverted-binary toast banner floating above
/// either the bottom navigation bar or the bottom screen margin.
pub fn render_toast_overlay<A>(
    ui: &mut Ui<'_, A>,
    message: Option<&str>,
    above_bottom_nav: bool,
) {
    let t = *ui.theme();
    let bottom_pad = if above_bottom_nav {
        t.bottom_nav_height + t.gap_md
    } else {
        t.margin
    };
    render_toast_overlay_at(ui, message, bottom_pad, None);
}

/// Render a centered, strictly non-animated waiting card inside the active container.
pub fn render_waiting_overlay<A>(ui: &mut Ui<'_, A>, title: &str, detail: Option<&str>) {
    let t = *ui.theme();
    ui.vstack(
        LayoutStyle::fill()
            .with_padding(Edges::all(t.margin))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        |ui| {
            waiting_indicator(ui, title, detail, None);
        },
    );
}

/// Render the standardized full-area empty state placeholder with optional primary CTA.
pub fn render_empty_block<A>(
    ui: &mut Ui<'_, A>,
    icon: IconId,
    title: &str,
    message: Option<&str>,
    cta: Option<(&str, A)>,
) {
    empty_state(ui, icon, title, message, cta);
}

/// Render a complete non-reader application screen frame:
/// `paper` background -> optional `page_header` -> `body` slot -> optional `page_bar`
/// -> optional `bottom_nav`, with an optional floating `toast` overlay on top.
pub fn render_shell_frame<A: Clone>(
    ui: &mut Ui<'_, A>,
    header: Option<ShellHeader<'_, A>>,
    nav: Option<(&[ShellNavTab<'_, A>], usize)>,
    page_bar: Option<ShellPageBar<'_, A>>,
    toast_msg: Option<&str>,
    body: impl FnOnce(&mut Ui<'_, A>),
) {
    let t = *ui.theme();
    let has_bottom_nav = nav.is_some();

    ui.zstack(LayoutStyle::fill(), |ui| {
        ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
            if let Some(hdr) = header {
                page_header(ui, hdr.title, hdr.left, hdr.right);
            }

            ui.vstack(LayoutStyle::fill(), body);

            if let Some(bar) = page_bar {
                let _ = (bar.prev_label, bar.next_label);
                pager(
                    ui,
                    bar.current_page,
                    bar.total_pages,
                    false,
                    bar.on_prev,
                    None,
                    bar.on_next,
                );
            }

            if let Some((tabs, active_idx)) = nav {
                render_shell_bottom_nav(ui, tabs, active_idx);
            }
        });

        render_toast_overlay(ui, toast_msg, has_bottom_nav);
    });
}
