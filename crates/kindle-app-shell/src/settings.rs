//! Declarative grouped settings & dynamic form rows shared across all four
//! apps (General Settings, Aidoku per-source plugin forms, Legado backup/web
//! config, BiliComics account toggles).

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::types::{Align, BoxStyle, Edges, Justify, LayoutStyle, Size, TextStyle};
use kindle_eink_ui::widgets::{action_button, radio_row, slider, toggle_row};

pub use kindle_eink_ui::widgets::{FrontlightPreset, frontlight_panel, refresh_policy_panel};

/// One declarative row inside a [`SettingsSection`].
#[derive(Clone)]
pub enum SettingsRow<'a, A> {
    Toggle {
        label: &'a str,
        description: Option<&'a str>,
        checked: bool,
        on_toggle: A,
    },
    Radio {
        label: &'a str,
        description: Option<&'a str>,
        selected: bool,
        on_select: A,
    },
    Action {
        label: &'a str,
        description: Option<&'a str>,
        button_label: &'a str,
        icon: Option<IconId>,
        primary: bool,
        enabled: bool,
        on_tap: Option<A>,
    },
    Info {
        label: &'a str,
        value: &'a str,
    },
    Slider {
        label: &'a str,
        value: i32,
        min: i32,
        max: i32,
        step: i32,
        value_text: Option<&'a str>,
        on_change: fn(i32) -> A,
    },
}

/// One titled group of [`SettingsRow`]s.
pub struct SettingsSection<'a, A> {
    pub title: Option<&'a str>,
    pub rows: &'a [SettingsRow<'a, A>],
}

/// Render a list of declarative settings sections with uniform E-ink borders,
/// typography, and KS1 / KPW6 touch targets.
pub fn render_settings_sections<A: Clone>(
    ui: &mut Ui<'_, A>,
    sections: &[SettingsSection<'_, A>],
) {
    let t = *ui.theme();
    ui.vstack(LayoutStyle::fill_width().with_gap(t.gap_md), |ui| {
        for section in sections {
            ui.vstack(LayoutStyle::fill_width().with_gap(t.gap_sm), |ui| {
                if let Some(title) = section.title
                    && !title.is_empty()
                {
                    ui.text(
                        title,
                        TextStyle::new(t.caption_size, t.palette.muted).with_bold(true),
                    );
                }

                for row in section.rows {
                    match row {
                        SettingsRow::Toggle {
                            label,
                            description,
                            checked,
                            on_toggle,
                        } => {
                            toggle_row(ui, label, *description, *checked, on_toggle.clone());
                        }
                        SettingsRow::Radio {
                            label,
                            description,
                            selected,
                            on_select,
                        } => {
                            radio_row(ui, label, *description, *selected, on_select.clone());
                        }
                        SettingsRow::Action {
                            label,
                            description,
                            button_label,
                            icon,
                            primary,
                            enabled,
                            on_tap,
                        } => {
                            let row_h = (t.row_height + 8).max(t.touch);
                            ui.panel(
                                LayoutStyle::fill_width()
                                    .with_height(Size::Fixed(row_h))
                                    .with_padding(Edges::vh(t.gap_sm, t.gap_md)),
                                BoxStyle::bordered(
                                    Some(t.palette.paper),
                                    t.palette.weak_line,
                                    t.rule_width,
                                ),
                                |ui| {
                                    ui.hstack(
                                        LayoutStyle::fill()
                                            .with_align(Align::Center)
                                            .with_justify(Justify::SpaceBetween)
                                            .with_gap(t.gap_sm),
                                        |ui| {
                                            ui.vstack(LayoutStyle::fill_width().with_gap(2), |ui| {
                                                ui.text(
                                                    label,
                                                    TextStyle::new(t.body_size, t.palette.ink)
                                                        .with_bold(true)
                                                        .with_max_lines(1),
                                                );
                                                if let Some(desc) = description {
                                                    ui.text(
                                                        desc,
                                                        TextStyle::new(
                                                            t.caption_size,
                                                            t.palette.secondary,
                                                        )
                                                        .with_max_lines(1),
                                                    );
                                                }
                                            });
                                            action_button(
                                                ui,
                                                button_label,
                                                *icon,
                                                *primary,
                                                *enabled,
                                                on_tap.clone(),
                                            );
                                        },
                                    );
                                },
                            );
                        }
                        SettingsRow::Info { label, value } => {
                            ui.panel(
                                LayoutStyle::fill_width()
                                    .with_height(Size::Fixed(t.row_height.max(t.touch)))
                                    .with_padding(Edges::vh(t.gap_sm, t.gap_md)),
                                BoxStyle::bordered(
                                    Some(t.palette.paper),
                                    t.palette.weak_line,
                                    t.rule_width,
                                ),
                                |ui| {
                                    ui.hstack(
                                        LayoutStyle::fill()
                                            .with_align(Align::Center)
                                            .with_justify(Justify::SpaceBetween)
                                            .with_gap(t.gap_sm),
                                        |ui| {
                                            ui.text(
                                                label,
                                                TextStyle::new(t.body_size, t.palette.ink)
                                                    .with_bold(true),
                                            );
                                            ui.text(
                                                value,
                                                TextStyle::new(
                                                    t.caption_size,
                                                    t.palette.secondary,
                                                )
                                                .with_max_lines(1),
                                            );
                                        },
                                    );
                                },
                            );
                        }
                        SettingsRow::Slider {
                            label,
                            value,
                            min,
                            max,
                            step,
                            value_text,
                            on_change,
                        } => {
                            slider(ui, label, *value, *min, *max, *step, *value_text, *on_change);
                        }
                    }
                }
            });
        }
    });
}
