//! Shared shell chrome: B1 status bar, B2 page header, B3 bottom navigation,
//! obstacle-aware floating toast overlay, static waiting banner, and empty
//! state wrappers.
//!
//! Enforces Principle P13 (no "double chin"): the shell frame never stacks a
//! pagination bar on top of the bottom navigation bar. Lists place their
//! borderless in-list [`kindle_eink_ui::widgets::pager`] directly under the
//! last row inside `body`.

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::types::{Align, BoxStyle, Edges, Justify, LayoutStyle};
use kindle_eink_ui::widgets::{
    HeaderAction, HeaderPager, bottom_nav, empty_state, empty_state_with_actions,
    page_header_with_pager, status_bar, toast_overlay, waiting_indicator,
};
use kindle_hw::status::SystemStatusSnapshot;

/// Top page header configuration for [`render_shell_frame`].
pub struct ShellHeader<'a, A> {
    pub title: &'a str,
    pub left: Option<(IconId, A)>,
    pub pager: Option<HeaderPager<A>>,
    pub right: Vec<HeaderAction<'a, A>>,
}

impl<'a, A> ShellHeader<'a, A> {
    pub fn simple(title: &'a str, left: Option<(IconId, A)>, right: Option<(IconId, A)>) -> Self {
        let right_vec = right
            .into_iter()
            .map(|(icon, action)| HeaderAction::Icon {
                icon,
                active: false,
                inverted: false,
                action,
            })
            .collect();
        Self {
            title,
            left,
            pager: None,
            right: right_vec,
        }
    }

    pub fn with_pager(mut self, pager: HeaderPager<A>) -> Self {
        self.pager = Some(pager);
        self
    }
}

/// One bottom navigation tab entry for [`render_shell_bottom_nav`] /
/// [`render_shell_frame`].
#[derive(Clone)]
pub struct ShellNavTab<'a, A> {
    pub icon: IconId,
    pub label: &'a str,
    pub action: A,
}

/// Render the standard monochrome bottom navigation bar (`74 / 64` px) with a
/// `4px` top indicator bar on the active tab and no pressed state (P18).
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

/// Render a centered, non-tappable inverted-binary toast floating exactly
/// `24px` (`t.toast_bottom_offset`) above `lowest_obstacle_height` (E3).
pub fn render_toast_overlay_at<A>(
    ui: &mut Ui<'_, A>,
    message: Option<&str>,
    lowest_obstacle_height: u16,
) {
    toast_overlay(ui, message, lowest_obstacle_height);
}

/// Render a centered, non-tappable toast above either the bottom nav bar or the
/// bottom edge of the screen.
pub fn render_toast_overlay<A>(
    ui: &mut Ui<'_, A>,
    message: Option<&str>,
    above_bottom_nav: bool,
) {
    let t = *ui.theme();
    let obstacle = if above_bottom_nav {
        t.bottom_nav_height
    } else {
        0
    };
    render_toast_overlay_at(ui, message, obstacle);
}

/// Render a centered, strictly non-animated dashed waiting card (E4).
pub fn render_waiting_overlay<A: Clone>(
    ui: &mut Ui<'_, A>,
    title: &str,
    detail: Option<&str>,
    cancel: Option<(&str, A)>,
) {
    let t = *ui.theme();
    ui.vstack(
        LayoutStyle::fill()
            .with_padding(Edges::all(t.margin))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        |ui| {
            waiting_indicator(ui, title, detail, cancel);
        },
    );
}

/// Render the standardized empty state placeholder with 0..=1 primary CTA (E5).
pub fn render_empty_block<A>(
    ui: &mut Ui<'_, A>,
    icon: IconId,
    title: &str,
    message: Option<&str>,
    cta: Option<(&str, A)>,
) {
    empty_state(ui, icon, title, message, cta);
}

/// Render an empty state with optional primary and secondary CTAs (E5).
pub fn render_empty_block_with_actions<A>(
    ui: &mut Ui<'_, A>,
    icon: IconId,
    title: &str,
    message: Option<&str>,
    primary_cta: Option<(&str, A)>,
    secondary_cta: Option<(&str, A)>,
) {
    empty_state_with_actions(ui, icon, title, message, primary_cta, secondary_cta);
}

/// Render a complete non-reader Kindle Suite frame:
/// `paper` background -> optional B1 `status_bar` -> optional B2 `page_header`
/// -> `body` -> optional single B3 `bottom_nav` (never a stacked page bar,
/// P13) -> obstacle-aware floating `toast`.
pub fn render_shell_frame<A: Clone>(
    ui: &mut Ui<'_, A>,
    status: Option<&SystemStatusSnapshot>,
    header: Option<ShellHeader<'_, A>>,
    nav: Option<(&[ShellNavTab<'_, A>], usize)>,
    toast_msg: Option<&str>,
    body: impl FnOnce(&mut Ui<'_, A>),
) {
    let t = *ui.theme();
    let has_bottom_nav = nav.is_some();

    ui.zstack(LayoutStyle::fill(), |ui| {
        ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
            if let Some(st) = status {
                status_bar(ui, st);
            }
            if let Some(hdr) = header {
                page_header_with_pager(ui, hdr.title, hdr.left, hdr.pager, &hdr.right);
            }

            ui.vstack(LayoutStyle::fill(), body);

            if let Some((tabs, active_idx)) = nav {
                render_shell_bottom_nav(ui, tabs, active_idx);
            }
        });

        render_toast_overlay(ui, toast_msg, has_bottom_nav);
    });
}
