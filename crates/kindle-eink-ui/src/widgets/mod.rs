//! Modular Kindle Suite E-ink widget library aligned to
//! `docs/design-handoff/03-components.md` (Step 1).
//!
//! Organized into focused submodules with zero hardcoded user-visible UI copy:
//! - [`primitives`]: A1–A9 atomic controls (`action_button`, `icon_button`,
//!   `segmented_control`, `square_switch`, `switch_row`, `inline_switch`,
//!   `keyword_tag`, `continuous_slider`, `cell_slider`, `download_progress_bar`).
//! - [`nav`]: B1–B4 navigation & shell (`status_bar`, `page_header`,
//!   `page_header_multi`, `bottom_nav`, `tab_strip`, `filter_tab_strip`).
//! - [`list_kit`]: C1–C8 shared List Kit (`bar_button`, `section_header`,
//!   `selection_bar`, `list_toolbar`, `pager`, `jump_list`, `chapter_row`,
//!   `episode_cell`, `bookmark_row`, `cover_card`, `virtual_list`).
//! - [`overlays`]: E1–E5 system overlays (`modal_backdrop`, `modal_dialog`,
//!   `modal_option_dialog`, `popover_menu`, `toast`, `toast_overlay`,
//!   `waiting_indicator`, `empty_state`, `sleep_screen`).
//! - [`keyboard`]: D2 offline Pinyin/English/Numeric soft keyboard.

pub mod keyboard;
pub mod list_kit;
pub mod nav;
pub mod overlays;
pub mod primitives;

#[cfg(test)]
mod tests;

pub use keyboard::{KeyboardAction, KeyboardOutcome, apply_keyboard_action, touch_keyboard};
pub use list_kit::{
    ChapterRowModel, ChapterTrailing, EpisodeCellModel, JumpPageEntry, SelectionBarModel,
    VirtualListWindow, bar_button, bookmark_row, chapter_row, cover_card, episode_cell, jump_list,
    list_toolbar, pager, section_header, selection_bar, virtual_list, virtual_list_range,
};
pub use nav::{
    FilterOverflowPlan, HeaderAction, bottom_nav, filter_tab_strip, page_header, page_header_multi,
    plan_filter_tabs, status_bar, tab_strip, tab_strip_borderless, tab_strip_styled,
};
pub use overlays::{
    ModalOptionItem, PopoverItem, empty_state, empty_state_with_actions, modal_backdrop,
    modal_dialog, modal_option_dialog, popover_menu, sleep_screen, toast, toast_overlay,
    waiting_indicator,
};
pub use primitives::{
    ButtonVariant, SegmentMode, action_button, action_button_styled, cell_slider,
    continuous_slider, continuous_slider_with_value_width, download_progress_bar, icon_button,
    icon_button_opt, inline_switch, keyword_tag, segmented_control, segmented_control_with_mode,
    square_switch, switch_row,
};
