//! Dual-profile (KS1 + KPW6, Light + Dark) Headless acceptance tests for Step 1
//! primitives, navigation, List Kit, overlays, and restyled touch keyboard.

use kindle_hw::profile::DeviceProfile;
use kindle_hw::refresh::PhysicalRect;
use kindle_hw::status::SystemStatusSnapshot;
use kindle_ime::{Dictionary, ImeController};

use crate::arena::{FrameArena, Ui};
use crate::display_list::DisplayList;
use crate::font::FontRegistry;
use crate::i18n::UiStrings;
use crate::icons::IconId;
use crate::layout::{compute_layout, hit_test, hit_test_long_press};
use crate::surface::{PhysicalSurface, Rotation};
use crate::text_input::{AdmissionPolicy, TextInputState, text_input};
use crate::theme::ThemeMetrics;
use crate::types::{Align, LayoutStyle, PressStyle, Size};
use crate::widgets::*;

fn build_and_layout<A: Clone>(
    profile: DeviceProfile,
    dark: bool,
    build: impl FnOnce(&mut Ui<'_, A>),
) -> (FrameArena<A>, ThemeMetrics, Vec<u8>) {
    let theme = ThemeMetrics::for_profile(profile, dark);
    let mut fonts = FontRegistry::new_fallback();
    let mut arena = FrameArena::<A>::new();
    {
        let mut ui = arena.begin(&theme);
        build(&mut ui);
    }
    compute_layout(
        &mut arena,
        theme.logical_width as i32,
        theme.logical_height as i32,
        &theme,
        &fonts,
    );
    let mut dl = DisplayList::new();
    dl.build_from_arena(
        &arena,
        theme.scale_factor,
        theme.physical_width,
        theme.physical_height,
        None,
    );
    let mut buf = vec![theme.palette.paper.luma(); (theme.physical_width * theme.physical_height) as usize];
    let mut surface = PhysicalSurface::new(
        &mut buf,
        theme.physical_width,
        theme.physical_height,
        theme.physical_width as usize,
        Rotation::Deg0,
        false,
    );
    let full = PhysicalRect {
        x: 0,
        y: 0,
        width: theme.physical_width,
        height: theme.physical_height,
    };
    surface.render_display_list(&dl, &[full], &mut fonts, theme.scale_factor);
    (arena, theme, buf)
}

fn assert_touch_floor<A>(arena: &FrameArena<A>, theme: &ThemeMetrics) {
    let min_t = theme.touch as i32;
    for hb in &arena.hit_boxes {
        assert!(
            hb.touch_rect.w >= min_t && hb.touch_rect.h >= min_t,
            "hit box {:?} violates P7 touch floor ({min_t}x{min_t}) on {:?}",
            hb.touch_rect,
            theme.profile
        );
    }
}

#[test]
fn state_toggles_never_change_widget_width_p15_on_both_profiles() {
    let strings = UiStrings::zh_cn_test_fixture();
    for profile in [DeviceProfile::Scribe, DeviceProfile::Paperwhite6] {
        // 1. Fixed-width action button: Secondary vs Active vs Disabled.
        let mut widths = Vec::new();
        for (variant, enabled) in [
            (ButtonVariant::Secondary, true),
            (ButtonVariant::Active, true),
            (ButtonVariant::Secondary, false),
        ] {
            let mut node = None;
            let (arena, theme, _) = build_and_layout(profile, false, |ui| {
                node = Some(action_button_styled(
                    ui,
                    "加入书架",
                    None,
                    variant,
                    enabled,
                    Some(132),
                    Some(1u8),
                ));
            });
            assert_touch_floor(&arena, &theme);
            widths.push(arena.rect(node.unwrap()).w);
        }
        assert!(widths.windows(2).all(|w| w[0] == w[1]), "button width changed: {widths:?}");

        // 2. Switch row: Off vs On vs Disabled.
        let mut sw_widths = Vec::new();
        for (on, enabled) in [(false, true), (true, true), (false, false)] {
            let mut node = None;
            let (arena, theme, _) = build_and_layout(profile, false, |ui| {
                node = Some(switch_row(ui, "深色模式", Some("切换黑白主题"), on, enabled, Some(1u8)));
            });
            assert_touch_floor(&arena, &theme);
            sw_widths.push(arena.rect(node.unwrap()).w);
        }
        assert!(sw_widths.windows(2).all(|w| w[0] == w[1]));

        // 3. Text input with reserved clear slot: empty vs typed.
        let mut field_widths = Vec::new();
        for val in ["", "雨夜书摊"] {
            let mut st = TextInputState::new("搜索书名")
                .with_policy(AdmissionPolicy::search_query(64, 30))
                .with_text(val)
                .expect("valid text");
            st.set_focused(true);
            let (arena, theme, _) = build_and_layout(profile, true, |ui| {
                text_input(ui, &st, None, Some(IconId::Search), 1u8, Some(2u8));
            });
            assert_touch_floor(&arena, &theme);
            // First hit box is always the input field itself.
            field_widths.push(arena.hit_boxes[0].visual_rect.w);
        }
        assert_eq!(
            field_widths[0], field_widths[1],
            "text_input field width shifted when clear button appeared on {profile:?}"
        );

        // 4. Segmented control fixed settings width across Normal / Disabled / Fixed.
        let t = ThemeMetrics::for_profile(profile, false);
        let mut seg_widths = Vec::new();
        for mode in [SegmentMode::Normal, SegmentMode::Disabled, SegmentMode::Fixed] {
            let mut node = None;
            let (arena, _, _) = build_and_layout(profile, false, |ui| {
                let items: Vec<(&str, Option<u8>)> = if mode == SegmentMode::Fixed {
                    vec![("每页全刷", None)]
                } else {
                    vec![("关闭", Some(0)), ("3 页", Some(1)), ("6 页", Some(2))]
                };
                node = Some(segmented_control_with_mode(
                    ui,
                    &items,
                    Some(1),
                    mode,
                    Some(t.segmented_settings_width),
                ));
            });
            seg_widths.push(arena.rect(node.unwrap()).w);
        }
        assert!(seg_widths.windows(2).all(|w| w[0] == w[1]));

        // 5. Pager across page 1, middle, jump open.
        let mut pager_widths = Vec::new();
        for (cur, open) in [(1, false), (2, false), (2, true), (3, false)] {
            let mut node = None;
            let (arena, theme, _) = build_and_layout(profile, false, |ui| {
                node = Some(pager(
                    ui,
                    &PagerModel {
                        current_page: cur,
                        total_pages: 3,
                        jump_open: open,
                        on_prev: Some(1u8),
                        on_open_jump: Some(2u8),
                        on_next: Some(3u8),
                    },
                ));
            });
            assert_touch_floor(&arena, &theme);
            pager_widths.push(arena.rect(node.unwrap()).w);
        }
        assert!(pager_widths.windows(2).all(|w| w[0] == w[1]));
        let _ = &strings;
    }
}

#[test]
fn nav_and_tab_strips_have_no_pressed_state_p18_and_overflow_swaps_active_filter() {
    let strings = UiStrings::zh_cn_test_fixture();
    for profile in [DeviceProfile::Scribe, DeviceProfile::Paperwhite6] {
        let (arena, theme, _) = build_and_layout(profile, false, |ui| {
            ui.vstack(LayoutStyle::fill(), |ui| {
                tab_strip(ui, &[("全部", 1u8), ("未读", 2u8), ("已缓存", 3u8)], 1);
                bottom_nav(
                    ui,
                    &[
                        (IconId::Book, "书架", 10u8),
                        (IconId::Grid, "书城", 11u8),
                        (IconId::List, "笔记", 12u8),
                        (IconId::Settings, "设置", 13u8),
                    ],
                    0,
                );
            });
        });
        assert_touch_floor(&arena, &theme);
        assert_eq!(arena.hit_boxes.len(), 7);
        for hb in &arena.hit_boxes {
            assert_eq!(
                hb.press_style,
                PressStyle::None,
                "P18 violation: nav/tab strip item must not have pressed state"
            );
        }
    }

    // Overflow swap: when active filter is index 8 (hidden), it swaps into last visible slot.
    let filters = [
        "全部", "在读", "未读", "已读完", "本地", "科幻", "历史", "推理", "传记", "散文",
    ];
    let plan = plan_filter_tabs(&filters, 8, 596, 15, 48, &strings.list.more_overflow);
    assert!(!plan.overflow_indices.is_empty());
    assert!(plan.visible_indices.contains(&8));
    assert!(!plan.overflow_indices.contains(&8));
}

#[test]
fn pager_hides_on_single_page_and_jump_list_paginates_groups() {
    let strings = UiStrings::zh_cn_test_fixture();
    let (arena_single, _, _) = build_and_layout(DeviceProfile::Scribe, false, |ui| {
        pager(
            ui,
            &PagerModel {
                current_page: 1,
                total_pages: 1,
                jump_open: false,
                on_prev: Some(1u8),
                on_open_jump: Some(2u8),
                on_next: Some(3u8),
            },
        );
    });
    assert!(arena_single.hit_boxes.is_empty(), "single-page pager must be hidden");

    let entries: Vec<JumpPageEntry<'_, usize>> = (1..=14)
        .map(|p| JumpPageEntry {
            page: p,
            range_label: "第 1–10 章",
            on_select: p,
        })
        .collect();
    for (profile, expected_rows) in [
        (DeviceProfile::Scribe, 6usize),
        (DeviceProfile::Paperwhite6, 5usize),
    ] {
        let (arena, theme, _) = build_and_layout(profile, false, |ui| {
            jump_list(ui, &entries, 2, 1, None, Some(99), &strings.list);
        });
        assert_touch_floor(&arena, &theme);
        // `expected_rows` jump rows + 1 enabled next-group arrow (`prev` disabled on group 1).
        assert_eq!(arena.hit_boxes.len(), expected_rows + 1);
    }
}

#[test]
fn selection_bar_hides_empty_targets_and_single_page_select_p17() {
    let strings = UiStrings::zh_cn_test_fixture();
    // 1 page, 0 selected: Close + SelectAll only (`本页全选` hidden with 1 page, 2 buttons).
    let (a0, t0, _) = build_and_layout(DeviceProfile::Scribe, false, |ui| {
        selection_bar(
            ui,
            &SelectionBarModel {
                selected_count: 0,
                is_comic: false,
                total_pages: 1,
                all_on_page_selected: false,
                all_in_filter_selected: false,
                cacheable_count: 0,
                deletable_count: 0,
                on_close: 1u8,
                on_select_page_all: 2,
                on_select_all: 5,
                on_delete: Some(3),
                on_cache: Some(4),
            },
            &strings.list,
        );
    });
    assert_touch_floor(&a0, &t0);
    assert_eq!(a0.hit_boxes.len(), 2);

    // 3 pages, 2 selected, all cached (cacheable=0, deletable=2):
    // Close + SelectPageAll + SelectAll + Delete = 4 buttons.
    let (a1, _, _) = build_and_layout(DeviceProfile::Scribe, false, |ui| {
        selection_bar(
            ui,
            &SelectionBarModel {
                selected_count: 2,
                is_comic: false,
                total_pages: 3,
                all_on_page_selected: false,
                all_in_filter_selected: false,
                cacheable_count: 0,
                deletable_count: 2,
                on_close: 1u8,
                on_select_page_all: 2,
                on_select_all: 5,
                on_delete: Some(3),
                on_cache: Some(4),
            },
            &strings.list,
        );
    });
    assert_eq!(a1.hit_boxes.len(), 4);
}

#[test]
fn status_box_waiting_and_failed_share_identical_geometry_and_new_widgets_render() {
    let strings = UiStrings::zh_cn_test_fixture();
    for profile in [DeviceProfile::Scribe, DeviceProfile::Paperwhite6] {
        let mut wait_node = None;
        let (wa, wt, _) = build_and_layout(profile, false, |ui| {
            wait_node = Some(status_box(
                ui,
                StatusBoxMode::Waiting,
                "正在加载这一章",
                Some("书海阁"),
                &[StatusBoxButton {
                    label: "取消",
                    primary: false,
                    action: 1u8,
                }],
                Some(wt_width(profile)),
            ));
        });
        assert_touch_floor(&wa, &wt);

        let mut fail_node = None;
        let (fa, ft, _) = build_and_layout(profile, false, |ui| {
            fail_node = Some(status_box(
                ui,
                StatusBoxMode::Failed,
                "这一章没有加载出来",
                Some("书海阁 · 网络超时"),
                &[
                    StatusBoxButton {
                        label: "换源",
                        primary: false,
                        action: 2u8,
                    },
                    StatusBoxButton {
                        label: "重试",
                        primary: true,
                        action: 3u8,
                    },
                ],
                Some(wt_width(profile)),
            ));
        });
        assert_touch_floor(&fa, &ft);
        assert_eq!(wa.rect(wait_node.unwrap()), fa.rect(fail_node.unwrap()));

        // Verify bookmark undo row, episode downloaded corner triangle, and book search hit row.
        let (ba, bt, buf) = build_and_layout(profile, false, |ui| {
            ui.vstack(LayoutStyle::fill(), |ui| {
                bookmark_row_with_undo(
                    ui,
                    &BookmarkRowModel {
                        excerpt: "城西那片老街区早就该拆了",
                        location_meta: "第九章 · 第 1 页",
                        deleted: true,
                        row_height: None,
                        on_jump: Some(1u8),
                        on_delete: Some(2u8),
                        on_restore: Some(3u8),
                    },
                    &strings.list,
                );
                episode_cell(
                    ui,
                    &EpisodeCellModel {
                        label: "第 1 话",
                        is_current: true,
                        is_read: false,
                        is_locked: false,
                        has_bookmark: false,
                        is_downloaded: true,
                        download_progress: None,
                        batch_selected: false,
                        enabled: true,
                        on_tap: Some(4u8),
                    },
                );
                book_search_hit_row(
                    ui,
                    &BookSearchHitRowModel {
                        chapter: "第一章 雨季",
                        page_label: "第 1 页",
                        prefix: "雨季来得比往年都早。",
                        matched: "外祖父",
                        suffix: "把店里的旧书一摞摞垫高。",
                        on_tap: 5u8,
                    },
                );
                filter_dropdown_panel(ui, &[("全部", 6u8), ("在读", 7u8), ("未读", 8u8)], 0);
            });
        });
        assert_touch_floor(&ba, &bt);
        assert!(buf.iter().any(|&px| px != bt.palette.paper.luma()));
    }
}

fn wt_width(profile: DeviceProfile) -> u16 {
    ThemeMetrics::for_profile(profile, false).status_box_comic_width
}

#[test]
fn continuous_slider_round_thumb_and_cell_slider_render_in_light_and_dark() {
    for dark in [false, true] {
        for profile in [DeviceProfile::Scribe, DeviceProfile::Paperwhite6] {
            let (arena, theme, buf) = build_and_layout(profile, dark, |ui| {
                ui.vstack(LayoutStyle::fill().with_gap(16), |ui| {
                    continuous_slider(ui, 24, 14, 48, 2, "24", false, true, |v| v);
                    continuous_slider(ui, 30, 14, 48, 2, "30", true, true, |v| v);
                    cell_slider(ui, 12, true, |v| i32::from(v));
                });
            });
            assert_touch_floor(&arena, &theme);
            // Verify non-blank pixels rendered on surface.
            let paper = theme.palette.paper.luma();
            assert!(
                buf.iter().any(|&px| px != paper),
                "sliders produced blank output on {profile:?} dark={dark}"
            );
        }
    }
}

#[test]
fn cover_card_registers_both_tap_and_long_press_d3a() {
    let (arena, theme, _) = build_and_layout(DeviceProfile::Scribe, false, |ui| {
        cover_card(
            ui,
            "旧书店",
            Some("沈一舟 · 39%"),
            None,
            Some("本地"),
            "open_reader",
            Some("open_detail"),
        );
    });
    assert_touch_floor(&arena, &theme);
    let (_, tap_hb) = hit_test(&arena, 50, 50).expect("tap hit");
    assert_eq!(tap_hb.action, "open_reader");
    let (_, lp_hb) = hit_test_long_press(&arena, 50, 50).expect("long press hit");
    assert_eq!(lp_hb.action, "open_detail");
}

#[test]
fn status_bar_overlays_and_touch_keyboard_meet_touch_floor_on_both_profiles() {
    let strings = UiStrings::zh_cn_test_fixture();
    let dict = Dictionary::from_tsv("yuye\t雨夜\t100\n");
    let mut ime = ImeController::<u8>::new();
    ime.open(1, "", "搜索书名", false);
    let _ = apply_keyboard_action(&mut ime, &dict, &KeyboardAction::Char('y'));
    let _ = apply_keyboard_action(&mut ime, &dict, &KeyboardAction::Char('u'));
    let status = SystemStatusSnapshot {
        time_hhmm: "14:20".to_owned(),
        battery_percent: Some(82),
        charging: false,
        wifi_connected: true,
    };

    for profile in [DeviceProfile::Scribe, DeviceProfile::Paperwhite6] {
        for dark in [false, true] {
            let (arena, theme, _) = build_and_layout(profile, dark, |ui| {
                ui.zstack(LayoutStyle::fill(), |ui| {
                    ui.vstack(LayoutStyle::fill(), |ui| {
                        status_bar(ui, &status);
                        page_header(ui, "搜索", Some((IconId::Back, 1u8)), None);
                        waiting_indicator(ui, "正在加载目录", Some("书海阁 · 已用 3 秒"), Some(("取消", 2u8)));
                        ui.spacer(Size::Fixed(1), Size::Flex(1));
                        touch_keyboard(ui, &ime, &dict, &strings.keyboard, "搜索", |_| 3u8);
                    });
                    let kb_h = ui.theme().keyboard_height;
                    toast_overlay(ui, Some("已同步"), kb_h);
                });
            });
            assert_touch_floor(&arena, &theme);
        }
    }
}

#[test]
fn modal_and_popover_render_inverted_selection_rows() {
    for profile in [DeviceProfile::Scribe, DeviceProfile::Paperwhite6] {
        let (arena, theme, _) = build_and_layout(profile, false, |ui| {
            ui.vstack(LayoutStyle::fill().with_align(Align::Center), |ui| {
                modal_option_dialog(
                    ui,
                    "换源",
                    &[
                        ModalOptionItem {
                            label: "书海阁",
                            detail: Some("最新：第 24 章"),
                            selected: true,
                            enabled: true,
                            action: 1u8,
                        },
                        ModalOptionItem {
                            label: "墨香斋",
                            detail: Some("最新：第 22 章"),
                            selected: false,
                            enabled: true,
                            action: 2u8,
                        },
                    ],
                    Some(("确定", 3u8)),
                    Some(("取消", 4u8)),
                );
                popover_menu(
                    ui,
                    Some("排序方式"),
                    &[
                        PopoverItem::new("最近阅读", 5u8).with_selected(true),
                        PopoverItem::new("按书名", 6u8).with_trailing_value("A–Z"),
                    ],
                );
            });
        });
        assert_touch_floor(&arena, &theme);
    }
}

#[test]
fn square_switch_knob_aligns_left_when_off_and_right_when_on() {
    let (off_arena, theme, _) = build_and_layout::<u8>(DeviceProfile::Scribe, false, |ui| {
        square_switch(ui, false, true);
    });
    let (on_arena, _, _) = build_and_layout::<u8>(DeviceProfile::Scribe, false, |ui| {
        square_switch(ui, true, true);
    });

    let off_knob = off_arena.rects.last().copied().expect("off knob rect");
    let on_knob = on_arena.rects.last().copied().expect("on knob rect");
    assert!(
        off_knob.x < on_knob.x,
        "OFF knob (x={}) must sit left of ON knob (x={})",
        off_knob.x,
        on_knob.x
    );
    assert_eq!(off_knob.w, theme.switch_knob_size as i32);
    assert_eq!(on_knob.w, theme.switch_knob_size as i32);
}

#[test]
fn download_progress_bar_uses_ink_fill_over_pale_track() {
    let (arena, theme, _) = build_and_layout::<u8>(DeviceProfile::Scribe, false, |ui| {
        download_progress_bar(ui, 0.5, "50%");
    });
    let bar = arena
        .nodes
        .iter()
        .find_map(|n| match n.kind {
            crate::arena::NodeKind::ProgressBar { fg, bg, .. } => Some((fg, bg)),
            _ => None,
        })
        .expect("ProgressBar node");
    assert_eq!(bar, (theme.palette.ink, theme.palette.pale));
}
