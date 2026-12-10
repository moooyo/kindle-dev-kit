//! Shared Search bar, clamped keyword/history chip strip, and search result
//! list template.

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::text_input::{TextInputState, text_input};
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, Justify, LayoutStyle, PressStyle, Size, TextStyle,
};
use kindle_eink_ui::widgets::action_button;

use crate::shelf::{ShelfListItem, render_shelf_list};

/// Data model for [`render_search_bar`].
pub struct SearchBarModel<'a, A> {
    pub state: &'a TextInputState,
    pub composition: Option<&'a str>,
    pub submit_label: &'a str,
    pub submit_enabled: bool,
    pub on_focus: A,
    pub on_clear: Option<A>,
    pub on_submit: A,
}

/// Truncate a chip label to at most `max_chars` Unicode scalar values with a
/// trailing ellipsis (`…`) when truncated.
pub fn clamp_chip_label(raw: &str, max_chars: usize) -> String {
    let mut chars = raw.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

/// Render the standard horizontal search bar (`text_input` + primary submit button).
pub fn render_search_bar<A>(ui: &mut Ui<'_, A>, model: SearchBarModel<'_, A>) {
    let t = *ui.theme();
    ui.hstack(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.touch))
            .with_align(Align::Center)
            .with_gap(t.gap_sm),
        |ui| {
            text_input(
                ui,
                model.state,
                model.composition,
                Some(IconId::Search),
                model.on_focus,
                model.on_clear,
            );
            action_button(
                ui,
                model.submit_label,
                None,
                true,
                model.submit_enabled,
                Some(model.on_submit),
            );
        },
    );
}

/// Render a titled keyword/history chip group (e.g. Recent Searches or Hot Tags)
/// bounded cleanly to viewport grid columns.
pub fn render_keyword_chips<A: Clone>(
    ui: &mut Ui<'_, A>,
    title: &str,
    clear_btn: Option<(&str, A)>,
    chips: &[(&str, A)],
) {
    let t = *ui.theme();
    let cols: u16 = if t.scribe { 4 } else { 3 };
    let max_chars = if t.scribe { 12 } else { 8 };

    ui.vstack(LayoutStyle::fill_width().with_gap(t.gap_sm), |ui| {
        ui.hstack(
            LayoutStyle::fill_width()
                .with_align(Align::Center)
                .with_justify(Justify::SpaceBetween),
            |ui| {
                ui.text(
                    title,
                    TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
                );
                if let Some((lbl, action)) = clear_btn {
                    action_button(ui, lbl, Some(IconId::Trash), false, true, Some(action));
                }
            },
        );

        ui.grid_with_gaps(cols, t.gap_sm, t.gap_sm, LayoutStyle::fill_width(), |ui| {
            for (label, action) in chips {
                let text = clamp_chip_label(label, max_chars);
                let chip = ui.panel(
                    LayoutStyle::fill_width()
                        .with_height(Size::Fixed(t.touch))
                        .with_padding(Edges::vh(0, t.gap_sm))
                        .with_align(Align::Center)
                        .with_justify(Justify::Center),
                    BoxStyle::bordered(Some(t.palette.pale), t.palette.line, t.rule_width),
                    |ui| {
                        ui.text(
                            &text,
                            TextStyle::new(t.caption_size, t.palette.ink).with_max_lines(1),
                        );
                    },
                );
                ui.on_touch(chip, action.clone(), PressStyle::InvertBinary);
            }
        });
    });
}

/// Render paged search result rows (reusing [`render_shelf_list`]'s crisp
/// monochrome row layout with right-aligned source/status badge).
pub fn render_search_results<A: Clone>(ui: &mut Ui<'_, A>, items: &[ShelfListItem<'_, A>]) {
    render_shelf_list(ui, items);
}
