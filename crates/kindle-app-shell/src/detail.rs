//! Shared Work Detail hero header, paged chapter list, and multi-column
//! episode grid (supporting free / unlocked / locked states).

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, GrayImageRef, ImageFit, Justify, LayoutStyle, PressStyle, Size,
    TextStyle,
};
use kindle_eink_ui::widgets::action_button;

use crate::qr_card::QrActionButton;

/// Data model for [`render_work_detail_hero`].
pub struct DetailHeroModel<'a, A> {
    pub title: &'a str,
    pub author: Option<&'a str>,
    pub status: Option<&'a str>,
    pub synopsis: Option<&'a str>,
    pub cover: Option<GrayImageRef>,
    pub buttons: &'a [QrActionButton<'a, A>],
}

/// One chapter or comic episode item for [`render_chapter_list`] /
/// [`render_episode_grid`].
#[derive(Clone)]
pub struct DetailChapterItem<'a, A> {
    pub title: &'a str,
    pub meta: Option<&'a str>,
    pub active: bool,
    pub locked: bool,
    pub checked: bool,
    pub action: A,
}

/// Render the Work Detail hero block: left cover (`220x300` KS1 / `156x216` KPW6)
/// + right title, author/status metadata, synopsis, and primary/secondary CTAs.
pub fn render_work_detail_hero<A: Clone>(ui: &mut Ui<'_, A>, hero: DetailHeroModel<'_, A>) {
    let t = *ui.theme();
    let (cover_w, cover_h) = if t.scribe { (220, 300) } else { (156, 216) };

    ui.panel(
        LayoutStyle::fill_width().with_padding(Edges::vh(t.gap_md, t.margin)),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.weak_line, t.rule_width),
        |ui| {
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_align(Align::Start)
                    .with_gap(t.gap_md),
                |ui| {
                    ui.panel(
                        LayoutStyle::fixed(cover_w, cover_h)
                            .with_align(Align::Center)
                            .with_justify(Justify::Center),
                        BoxStyle::bordered(Some(t.palette.pale), t.palette.line, t.control_border),
                        |ui| {
                            if let Some(img) = hero.cover {
                                ui.image(img, ImageFit::Cover, LayoutStyle::fill());
                            } else {
                                ui.icon(IconId::Book, 48, t.palette.muted, false);
                            }
                        },
                    );

                    ui.vstack(LayoutStyle::fill_width().with_gap(t.gap_sm), |ui| {
                        ui.text_with_layout(
                            hero.title,
                            TextStyle::new(t.title_size, t.palette.ink)
                                .with_bold(true)
                                .with_max_lines(2),
                            LayoutStyle::fill_width(),
                        );

                        if let Some(author) = hero.author
                            && !author.is_empty()
                        {
                            ui.text(
                                author,
                                TextStyle::new(t.body_size, t.palette.secondary).with_max_lines(1),
                            );
                        }

                        if let Some(status) = hero.status
                            && !status.is_empty()
                        {
                            ui.text(
                                status,
                                TextStyle::new(t.caption_size, t.palette.muted).with_max_lines(1),
                            );
                        }

                        if let Some(synopsis) = hero.synopsis
                            && !synopsis.is_empty()
                        {
                            ui.text_with_layout(
                                synopsis,
                                TextStyle::new(t.caption_size, t.palette.secondary)
                                    .with_max_lines(if t.scribe { 4 } else { 3 }),
                                LayoutStyle::fill_width(),
                            );
                        }

                        if !hero.buttons.is_empty() {
                            ui.hstack(
                                LayoutStyle::fill_width()
                                    .with_align(Align::Center)
                                    .with_gap(t.gap_sm),
                                |ui| {
                                    for btn in hero.buttons {
                                        action_button(
                                            ui,
                                            btn.label,
                                            btn.icon,
                                            btn.primary,
                                            btn.enabled,
                                            btn.action.clone(),
                                        );
                                    }
                                },
                            );
                        }
                    });
                },
            );
        },
    );
}

/// Render a vertical paged chapter list with a 6 px active indicator bar and
/// optional right status metadata / `Lock` / `Check` icon.
pub fn render_chapter_list<A: Clone>(ui: &mut Ui<'_, A>, chapters: &[DetailChapterItem<'_, A>]) {
    let t = *ui.theme();
    let row_h = t.row_height.max(t.touch);

    ui.vstack(LayoutStyle::fill().with_gap(t.gap_sm), |ui| {
        for ch in chapters {
            let row = ui.panel(
                LayoutStyle::fill_width()
                    .with_height(Size::Fixed(row_h))
                    .with_padding(Edges::vh(t.gap_sm, t.gap_md)),
                BoxStyle::bordered(
                    Some(if ch.active {
                        t.palette.pale
                    } else {
                        t.palette.paper
                    }),
                    if ch.active {
                        t.palette.ink
                    } else {
                        t.palette.weak_line
                    },
                    if ch.active {
                        t.control_border
                    } else {
                        t.rule_width
                    },
                ),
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
                                    if ch.active {
                                        ui.panel(
                                            LayoutStyle::fixed(6, row_h.saturating_sub(16)),
                                            BoxStyle::solid(t.palette.ink),
                                            |_| {},
                                        );
                                    }
                                    ui.text(
                                        ch.title,
                                        TextStyle::new(t.body_size, t.palette.ink)
                                            .with_bold(ch.active)
                                            .with_max_lines(1),
                                    );
                                },
                            );

                            ui.hstack(
                                LayoutStyle::default()
                                    .with_align(Align::Center)
                                    .with_gap(t.gap_sm),
                                |ui| {
                                    if let Some(meta) = ch.meta
                                        && !meta.is_empty()
                                    {
                                        ui.text(
                                            meta,
                                            TextStyle::new(t.meta_size, t.palette.muted)
                                                .with_max_lines(1),
                                        );
                                    }
                                    if ch.locked {
                                        ui.icon(IconId::Lock, t.icon_size, t.palette.secondary, false);
                                    } else if ch.checked {
                                        ui.icon(IconId::Check, t.icon_size, t.palette.ink, true);
                                    }
                                },
                            );
                        },
                    );
                },
            );
            ui.on_touch(row, ch.action.clone(), PressStyle::InvertBinary);
        }
    });
}

/// Render a multi-column episode grid (e.g. 4 cols on KS1, 3 cols on KPW6)
/// distinguishing active, locked, and unlocked episodes.
pub fn render_episode_grid<A: Clone>(
    ui: &mut Ui<'_, A>,
    cols: u16,
    episodes: &[DetailChapterItem<'_, A>],
) {
    let t = *ui.theme();
    let tile_h = (t.touch + 12).max(t.row_height);

    ui.grid_with_gaps(
        cols.max(1),
        t.gap_sm,
        t.gap_sm,
        LayoutStyle::fill_width(),
        |ui| {
            for ep in episodes {
                let bg = if ep.active {
                    t.palette.ink
                } else if ep.locked {
                    t.palette.pale
                } else {
                    t.palette.paper
                };
                let fg = if ep.active {
                    t.palette.paper
                } else {
                    t.palette.ink
                };
                let tile = ui.panel(
                    LayoutStyle::fill_width()
                        .with_height(Size::Fixed(tile_h))
                        .with_padding(Edges::vh(t.gap_sm, t.gap_sm)),
                    BoxStyle::bordered(
                        Some(bg),
                        if ep.active {
                            t.palette.ink
                        } else {
                            t.palette.line
                        },
                        t.control_border,
                    ),
                    |ui| {
                        ui.hstack(
                            LayoutStyle::fill()
                                .with_align(Align::Center)
                                .with_justify(Justify::SpaceBetween)
                                .with_gap(4),
                            |ui| {
                                ui.text(
                                    ep.title,
                                    TextStyle::new(t.caption_size, fg)
                                        .with_bold(ep.active)
                                        .with_max_lines(1),
                                );
                                if ep.locked {
                                    ui.icon(IconId::Lock, 16, fg, false);
                                } else if ep.checked {
                                    ui.icon(IconId::Check, 16, fg, true);
                                }
                            },
                        );
                    },
                );
                ui.on_touch(tile, ep.action.clone(), PressStyle::InvertBinary);
            }
        },
    );
}
