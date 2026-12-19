//! Navigation & shell widgets (`03-components.md` §B: B1–B4).
//!
//! - B1 [`status_bar`]: `32 / 28` system bar (`HH:MM`, Wi-Fi, battery `%`).
//! - B2 [`page_header`] / [`page_header_multi`]: `72 / 60`, `2px ink` bottom rule.
//! - B3 [`bottom_nav`]: `74 / 64`, `2px accent_bg` top rule, `4px` selected bar,
//!   zero pressed state (P18).
//! - B4 [`tab_strip`] / [`filter_tab_strip`]: `56 / 48`, fixed per-tab width
//!   (P15), `4px accent_bg` underline, zero pressed state (P18), single-line
//!   overflow into `more_overflow` (`更多…`) slot (never horizontal scroll).

use kindle_hw::status::SystemStatusSnapshot;

use crate::arena::{NodeId, Ui};
use crate::icons::IconId;
use crate::types::{
    Align, BoxStyle, Edges, Justify, LayoutStyle, PressStyle, Size, SurfaceClass, TextAlign,
    TextStyle,
};
use crate::widgets::primitives::icon_button;

/// B1 · System status bar (`32` KS1 / `28` KPW6) displaying `HH:MM` on the left
/// and Wi-Fi + battery icon + `%` on the right in bold `meta` text (P11 / P23).
pub fn status_bar<A>(ui: &mut Ui<'_, A>, status: &SystemStatusSnapshot) -> NodeId {
    let t = *ui.theme();
    let icon_px = (t.meta_size + 3).min(t.status_height.saturating_sub(6));
    let batt_label = status
        .battery_percent
        .map(|p| format!("{}%", p.min(100)));

    ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.status_height))
            .with_padding(Edges::vh(0, t.margin)),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween),
                |ui| {
                    ui.text(
                        &status.time_hhmm,
                        TextStyle::new(t.meta_size, t.palette.ink)
                            .with_bold(true)
                            .with_max_lines(1),
                    );
                    ui.hstack(
                        LayoutStyle::default()
                            .with_align(Align::Center)
                            .with_gap(t.gap_sm),
                        |ui| {
                            if status.wifi_connected {
                                ui.icon(IconId::Wifi, icon_px, t.palette.ink, false);
                            }
                            if let Some(pct) = batt_label.as_deref() {
                                ui.icon(IconId::Battery, icon_px, t.palette.ink, false);
                                ui.text(
                                    pct,
                                    TextStyle::new(t.meta_size, t.palette.ink)
                                        .with_bold(true)
                                        .with_max_lines(1),
                                );
                            }
                        },
                    );
                },
            );
        },
    )
}

/// One right-hand action slot inside [`page_header_multi`].
#[derive(Clone)]
pub enum HeaderAction<'a, A> {
    /// Square icon button (`active = true` draws active stroke / inverted anchor).
    Icon {
        icon: IconId,
        active: bool,
        inverted: bool,
        action: A,
    },
    /// Frameless text button matching L5 bar-button style.
    Text {
        label: &'a str,
        icon: Option<IconId>,
        action: A,
    },
}

/// B2 · Page header (`72 / 60`) with `2px ink` bottom border, bold `title`
/// text, optional left icon button (e.g. `Back`), and 0..N right actions.
pub fn page_header_multi<A: Clone>(
    ui: &mut Ui<'_, A>,
    title: &str,
    left_action: Option<(IconId, A)>,
    right_actions: &[HeaderAction<'_, A>],
) -> NodeId {
    let t = *ui.theme();
    ui.vstack(
        LayoutStyle::fill_width().with_height(Size::Fixed(t.header_height)),
        |ui| {
            ui.panel(
                LayoutStyle::fill()
                    .with_padding(Edges::vh(0, t.margin)),
                BoxStyle::solid(t.palette.paper),
                |ui| {
                    ui.hstack(
                        LayoutStyle::fill()
                            .with_align(Align::Center)
                            .with_justify(Justify::SpaceBetween)
                            .with_gap(t.gap_sm),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::fill_width()
                                    .with_align(Align::Center)
                                    .with_gap(t.gap_sm),
                                |ui| {
                                    if let Some((icon, action)) = left_action {
                                        icon_button(ui, icon, false, action);
                                    }
                                    ui.text_with_layout(
                                        title,
                                        TextStyle::new(t.title_size, t.palette.ink)
                                            .with_bold(true)
                                            .with_max_lines(1),
                                        LayoutStyle::fill_width(),
                                    );
                                },
                            );

                            if !right_actions.is_empty() {
                                ui.hstack(
                                    LayoutStyle::default()
                                        .with_align(Align::Center)
                                        .with_gap(t.gap_sm),
                                    |ui| {
                                        for act in right_actions {
                                            match act {
                                                HeaderAction::Icon {
                                                    icon,
                                                    active,
                                                    inverted,
                                                    action,
                                                } => {
                                                    if *inverted {
                                                        let btn = ui.panel(
                                                            LayoutStyle::fixed(t.touch, t.touch)
                                                                .with_align(Align::Center)
                                                                .with_justify(Justify::Center),
                                                            BoxStyle::solid(t.palette.accent_bg)
                                                                .with_surface_class(
                                                                    SurfaceClass::Binary,
                                                                ),
                                                            |ui| {
                                                                ui.icon(
                                                                    *icon,
                                                                    t.icon_size,
                                                                    t.palette.accent_fg,
                                                                    *active,
                                                                );
                                                            },
                                                        );
                                                        ui.on_touch(
                                                            btn,
                                                            action.clone(),
                                                            PressStyle::InvertBinary,
                                                        );
                                                    } else {
                                                        icon_button(
                                                            ui,
                                                            *icon,
                                                            *active,
                                                            action.clone(),
                                                        );
                                                    }
                                                }
                                                HeaderAction::Text {
                                                    label,
                                                    icon,
                                                    action,
                                                } => {
                                                    let btn = ui.panel(
                                                        LayoutStyle::default()
                                                            .with_width(Size::Min(t.touch))
                                                            .with_height(Size::Fixed(t.touch))
                                                            .with_padding(Edges::vh(0, t.gap_sm))
                                                            .with_align(Align::Center)
                                                            .with_justify(Justify::Center),
                                                        BoxStyle::solid(t.palette.paper)
                                                            .with_surface_class(
                                                                SurfaceClass::Binary,
                                                            ),
                                                        |ui| {
                                                            ui.hstack(
                                                                LayoutStyle::default()
                                                                    .with_align(Align::Center)
                                                                    .with_gap(6),
                                                                |ui| {
                                                                    if let Some(ic) = icon {
                                                                        ui.icon(
                                                                            *ic,
                                                                            t.icon_size,
                                                                            t.palette.ink,
                                                                            false,
                                                                        );
                                                                    }
                                                                    ui.text(
                                                                        label,
                                                                        TextStyle::new(
                                                                            t.caption_size,
                                                                            t.palette.ink,
                                                                        )
                                                                        .with_max_lines(1),
                                                                    );
                                                                },
                                                            );
                                                        },
                                                    );
                                                    ui.on_touch(
                                                        btn,
                                                        action.clone(),
                                                        PressStyle::InvertBinary,
                                                    );
                                                }
                                            }
                                        }
                                    },
                                );
                            }
                        },
                    );
                },
            );
            // 2px `ink` bottom border (08-spec-delta.md).
            ui.panel(
                LayoutStyle::fill_width().with_height(Size::Fixed(t.control_border)),
                BoxStyle::solid(t.palette.ink),
                |_| {},
            );
        },
    )
}

/// B2 · Convenience single-right-action page header.
pub fn page_header<A: Clone>(
    ui: &mut Ui<'_, A>,
    title: &str,
    left_action: Option<(IconId, A)>,
    right_action: Option<(IconId, A)>,
) -> NodeId {
    let right: Vec<HeaderAction<'_, A>> = right_action
        .into_iter()
        .map(|(icon, action)| HeaderAction::Icon {
            icon,
            active: false,
            inverted: false,
            action,
        })
        .collect();
    page_header_multi(ui, title, left_action, &right)
}

/// B3 · Bottom navigation bar (`74 / 64`, `2px accent_bg` top border, 4 or 5
/// equal items). Selected tab shows bold text, active icon stroke `2.2`, and a
/// `4px accent_bg` top bar. Uses `PressStyle::None` (no pressed state, P18).
pub fn bottom_nav<A: Clone>(
    ui: &mut Ui<'_, A>,
    items: &[(IconId, &str, A)],
    active_idx: usize,
) -> NodeId {
    let t = *ui.theme();
    let nav_h = t.bottom_nav_height.max(t.touch);
    ui.vstack(
        LayoutStyle::fill_width().with_height(Size::Fixed(nav_h)),
        |ui| {
            // 2px `accent_bg` top edge (02-foundations.md / B3).
            ui.panel(
                LayoutStyle::fill_width().with_height(Size::Fixed(t.control_border)),
                BoxStyle::solid(t.palette.accent_bg),
                |_| {},
            );
            ui.panel(
                LayoutStyle::fill(),
                BoxStyle::solid(t.palette.paper),
                |ui| {
                    ui.hstack(LayoutStyle::fill(), |ui| {
                        for (idx, (icon, label, action)) in items.iter().enumerate() {
                            let active = idx == active_idx;
                            let fg = if active {
                                t.palette.ink
                            } else {
                                t.palette.muted
                            };
                            let tab = ui.panel(
                                LayoutStyle::default()
                                    .with_width(Size::Flex(1))
                                    .with_height(Size::Flex(1)),
                                BoxStyle::solid(t.palette.paper)
                                    .with_surface_class(SurfaceClass::Binary),
                                |ui| {
                                    ui.vstack(
                                        LayoutStyle::fill().with_align(Align::Center),
                                        |ui| {
                                            ui.panel(
                                                LayoutStyle::fill_width().with_height(Size::Fixed(
                                                    if active {
                                                        t.selected_bar_width
                                                    } else {
                                                        0
                                                    },
                                                )),
                                                if active {
                                                    BoxStyle::solid(t.palette.accent_bg)
                                                } else {
                                                    BoxStyle::default()
                                                },
                                                |_| {},
                                            );
                                            ui.vstack(
                                                LayoutStyle::fill()
                                                    .with_align(Align::Center)
                                                    .with_justify(Justify::Center)
                                                    .with_gap(3),
                                                |ui| {
                                                    ui.icon(*icon, t.icon_size, fg, active);
                                                    ui.text(
                                                        label,
                                                        TextStyle::new(t.meta_size, fg)
                                                            .with_bold(active)
                                                            .with_align(TextAlign::Center)
                                                            .with_max_lines(1),
                                                    );
                                                },
                                            );
                                        },
                                    );
                                },
                            );
                            // P18: Nav items switch on tap-down with NO pressed state.
                            ui.on_touch(tab, action.clone(), PressStyle::None);
                        }
                    });
                },
            );
        },
    )
}

/// B4 · Equal-width underline tab strip (`56 / 48`, `1px` bottom rule, selected
/// = bold + `4px accent_bg` underline, no pressed state per P18).
pub fn tab_strip<A: Clone>(
    ui: &mut Ui<'_, A>,
    tabs: &[(&str, A)],
    active_idx: usize,
) -> NodeId {
    tab_strip_styled(ui, tabs, active_idx, false, None)
}

/// B4 · Underline tab strip with optional weak divider (shelf) and optional
/// fixed per-tab width (so bold selected text never shifts neighbours, P15).
pub fn tab_strip_styled<A: Clone>(
    ui: &mut Ui<'_, A>,
    tabs: &[(&str, A)],
    active_idx: usize,
    weak_bottom_rule: bool,
    fixed_tab_width: Option<u16>,
) -> NodeId {
    tab_strip_inner(ui, tabs, active_idx, Some(weak_bottom_rule), fixed_tab_width)
}

/// Variant of [`tab_strip_styled`] without its own bottom divider, for composite
/// rows (e.g. reader drawer header with tabs + sort button) that draw a single
/// continuous `1px` bottom rule across the entire row.
pub fn tab_strip_borderless<A: Clone>(
    ui: &mut Ui<'_, A>,
    tabs: &[(&str, A)],
    active_idx: usize,
    fixed_tab_width: Option<u16>,
) -> NodeId {
    tab_strip_inner(ui, tabs, active_idx, None, fixed_tab_width)
}

fn tab_strip_inner<A: Clone>(
    ui: &mut Ui<'_, A>,
    tabs: &[(&str, A)],
    active_idx: usize,
    bottom_rule_weak: Option<bool>,
    fixed_tab_width: Option<u16>,
) -> NodeId {
    let t = *ui.theme();
    let strip_h = t.tab_strip_height.max(t.touch);
    let rule_color = bottom_rule_weak.map(|weak| {
        if weak {
            t.palette.weak_line
        } else {
            t.palette.ink
        }
    });

    ui.vstack(
        LayoutStyle::fill_width().with_height(Size::Fixed(strip_h)),
        |ui| {
            ui.panel(
                LayoutStyle::fill(),
                BoxStyle::solid(t.palette.paper),
                |ui| {
                    ui.hstack(LayoutStyle::fill(), |ui| {
                        for (idx, (label, action)) in tabs.iter().enumerate() {
                            let active = idx == active_idx;
                            let fg = if active {
                                t.palette.ink
                            } else {
                                t.palette.secondary
                            };
                            let mut tab_layout = LayoutStyle::default().with_height(Size::Flex(1));
                            tab_layout.width = match fixed_tab_width {
                                Some(w) => Size::Fixed(w.max(t.touch)),
                                None => Size::Flex(1),
                            };
                            let tab = ui.panel(
                                tab_layout,
                                BoxStyle::solid(t.palette.paper)
                                    .with_surface_class(SurfaceClass::Binary),
                                |ui| {
                                    ui.vstack(
                                        LayoutStyle::fill().with_align(Align::Center),
                                        |ui| {
                                            ui.vstack(
                                                LayoutStyle::fill()
                                                    .with_align(Align::Center)
                                                    .with_justify(Justify::Center),
                                                |ui| {
                                                    ui.text(
                                                        label,
                                                        TextStyle::new(t.caption_size, fg)
                                                            .with_bold(active)
                                                            .with_align(TextAlign::Center)
                                                            .with_max_lines(1),
                                                    );
                                                },
                                            );
                                            ui.panel(
                                                LayoutStyle::fill_width().with_height(Size::Fixed(
                                                    if active {
                                                        t.selected_bar_width
                                                    } else {
                                                        0
                                                    },
                                                )),
                                                if active {
                                                    BoxStyle::solid(t.palette.accent_bg)
                                                } else {
                                                    BoxStyle::default()
                                                },
                                                |_| {},
                                            );
                                        },
                                    );
                                },
                            );
                            // P18: Tab strips have no pressed state.
                            ui.on_touch(tab, action.clone(), PressStyle::None);
                        }
                    });
                },
            );
            if let Some(rc) = rule_color {
                ui.panel(
                    LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                    BoxStyle::solid(rc),
                    |_| {},
                );
            }
        },
    )
}

/// Computed single-line filter tab layout for [`filter_tab_strip`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilterOverflowPlan {
    /// Indices into the original filter slice displayed directly in the strip.
    pub visible_indices: Vec<usize>,
    /// Indices hidden inside the `more_overflow` (`更多…`) popover.
    pub overflow_indices: Vec<usize>,
    /// Fixed pixel width applied to every tab in the strip (P15).
    pub tab_width: u16,
}

/// Compute single-line fixed-width filter slots without horizontal scrolling
/// (B4 / `05-pages.md` §1). When the active filter lives in the overflow set,
/// it is swapped into the last visible slot so exactly one tab shows selected.
pub fn plan_filter_tabs(
    labels: &[&str],
    active_idx: usize,
    available_width: u16,
    caption_px: u16,
    min_touch: u16,
    more_label: &str,
) -> FilterOverflowPlan {
    if labels.is_empty() {
        return FilterOverflowPlan {
            visible_indices: Vec::new(),
            overflow_indices: Vec::new(),
            tab_width: min_touch,
        };
    }
    let estimate_w = |s: &str| -> u16 {
        let mut units = 0u32;
        for ch in s.chars() {
            units += if ch.is_ascii() { 6 } else { 11 };
        }
        let px = (units * u32::from(caption_px)).div_ceil(10) as u16;
        px.saturating_add(24).max(min_touch)
    };
    let max_label_w = labels
        .iter()
        .copied()
        .chain(std::iter::once(more_label))
        .map(estimate_w)
        .max()
        .unwrap_or(min_touch);
    let tab_width = max_label_w.min(available_width.max(min_touch));
    let max_slots = ((available_width / tab_width) as usize).max(1);

    if labels.len() <= max_slots {
        return FilterOverflowPlan {
            visible_indices: (0..labels.len()).collect(),
            overflow_indices: Vec::new(),
            tab_width,
        };
    }

    // Reserve the final slot for `more_overflow` (`更多…`).
    let visible_slots = max_slots.saturating_sub(1).max(1);
    let mut visible: Vec<usize> = (0..visible_slots).collect();
    let mut overflow: Vec<usize> = (visible_slots..labels.len()).collect();

    if active_idx < labels.len() && !visible.contains(&active_idx) {
        let swapped_out = visible[visible_slots - 1];
        visible[visible_slots - 1] = active_idx;
        if let Some(pos) = overflow.iter().position(|&i| i == active_idx) {
            overflow[pos] = swapped_out;
        }
    }

    FilterOverflowPlan {
        visible_indices: visible,
        overflow_indices: overflow,
        tab_width,
    }
}

/// B4 · Single-line fixed-width underline filter strip with automatic
/// `more_label` (`更多…`) overflow button (no horizontal scrolling).
#[allow(clippy::too_many_arguments)]
pub fn filter_tab_strip<A: Clone>(
    ui: &mut Ui<'_, A>,
    filters: &[(&str, A)],
    active_idx: usize,
    available_width: u16,
    weak_bottom_rule: bool,
    more_label: &str,
    more_open: bool,
    on_open_more: Option<A>,
) -> (NodeId, FilterOverflowPlan) {
    let t = *ui.theme();
    let labels: Vec<&str> = filters.iter().map(|(l, _)| *l).collect();
    let plan = plan_filter_tabs(
        &labels,
        active_idx,
        available_width,
        t.caption_size,
        t.touch,
        more_label,
    );

    let mut rendered: Vec<(&str, A)> = plan
        .visible_indices
        .iter()
        .map(|&idx| (filters[idx].0, filters[idx].1.clone()))
        .collect();
    let active_pos = plan
        .visible_indices
        .iter()
        .position(|&idx| idx == active_idx)
        .unwrap_or(0);

    let has_more = !plan.overflow_indices.is_empty();
    let strip_h = t.tab_strip_height.max(t.touch);
    let rule_color = if weak_bottom_rule {
        t.palette.weak_line
    } else {
        t.palette.ink
    };

    let id = ui.vstack(
        LayoutStyle::fill_width().with_height(Size::Fixed(strip_h)),
        |ui| {
            ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
                ui.hstack(LayoutStyle::fill(), |ui| {
                    for (pos, (label, action)) in rendered.drain(..).enumerate() {
                        let active = pos == active_pos;
                        let fg = if active {
                            t.palette.ink
                        } else {
                            t.palette.secondary
                        };
                        let tab = ui.panel(
                            LayoutStyle::fixed(plan.tab_width, strip_h.saturating_sub(t.rule_width)),
                            BoxStyle::solid(t.palette.paper)
                                .with_surface_class(SurfaceClass::Binary),
                            |ui| {
                                ui.vstack(LayoutStyle::fill().with_align(Align::Center), |ui| {
                                    ui.vstack(
                                        LayoutStyle::fill()
                                            .with_align(Align::Center)
                                            .with_justify(Justify::Center),
                                        |ui| {
                                            ui.text(
                                                label,
                                                TextStyle::new(t.caption_size, fg)
                                                    .with_bold(active)
                                                    .with_align(TextAlign::Center)
                                                    .with_max_lines(1),
                                            );
                                        },
                                    );
                                    ui.panel(
                                        LayoutStyle::fill_width().with_height(Size::Fixed(
                                            if active { t.selected_bar_width } else { 0 },
                                        )),
                                        if active {
                                            BoxStyle::solid(t.palette.accent_bg)
                                        } else {
                                            BoxStyle::default()
                                        },
                                        |_| {},
                                    );
                                });
                            },
                        );
                        ui.on_touch(tab, action, PressStyle::None);
                    }

                    if has_more
                        && let Some(more_act) = on_open_more
                    {
                        let (bg, fg) = if more_open {
                            (t.palette.accent_bg, t.palette.accent_fg)
                        } else {
                            (t.palette.paper, t.palette.secondary)
                        };
                        let more_btn = ui.panel(
                            LayoutStyle::fixed(plan.tab_width, strip_h.saturating_sub(t.rule_width))
                                .with_align(Align::Center)
                                .with_justify(Justify::Center),
                            BoxStyle::solid(bg).with_surface_class(SurfaceClass::Binary),
                            |ui| {
                                ui.text(
                                    more_label,
                                    TextStyle::new(t.caption_size, fg)
                                        .with_bold(more_open)
                                        .with_align(TextAlign::Center)
                                        .with_max_lines(1),
                                );
                            },
                        );
                        ui.on_touch(more_btn, more_act, PressStyle::InvertBinary);
                    }
                });
            });
            ui.panel(
                LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                BoxStyle::solid(rule_color),
                |_| {},
            );
        },
    );
    (id, plan)
}
