//! Compile-time shared Kindle Suite E-ink application frame and reusable page
//! templates aligned with `docs/design-handoff/` (KS1 930x1240 & KPW6 636x848,
//! 2026-12-25 handoff).
//!
//! Each Kindle app remains an independent repository and standalone release
//! binary; `kindle-app-shell` owns the shared frame (B1 status bar, B2 header,
//! B3 bottom nav, Bookshelf, Settings, Global Search, In-Book Search,
//! Book/Comic Detail, Sleep Cover, White-Backed QR Card, and Phase 2 list
//! building blocks) while apps declare typed slots via [`AppFrameConfig`] and
//! inject all UI copy via [`ShellStrings`] (Decision D1=C).

pub mod book_search;
pub mod chrome;
pub mod detail;
pub mod frame;
pub mod i18n;
pub mod lists;
pub mod qr_card;
pub mod search;
pub mod settings;
pub mod shelf;
pub mod sleep;

pub use book_search::{
    BookSearchBodyState, BookSearchPageModel, book_search_results_per_page,
    render_in_book_search_page,
};
pub use chrome::{
    ShellHeader, ShellNavTab, render_empty_block, render_empty_block_with_actions,
    render_shell_bottom_nav, render_shell_frame, render_toast_overlay, render_toast_overlay_at,
    render_waiting_overlay,
};
pub use detail::{
    DetailBookmarkItem, DetailCatalogContent, WorkDetailModel, detail_chapters_per_page,
    detail_episode_grid_cols, detail_episodes_per_page, render_work_detail_page,
};
pub use frame::{AppFrameConfig, AppKind, AppNavSlot, FrameConfigError};
pub use i18n::{
    CommonStrings, DetailStrings, NavStrings, QrStrings, SearchStrings, SettingsStrings,
    ShelfStrings, ShellStrings, SleepStrings, TapZoneStrings,
};
pub use lists::{
    ManagedListItem, SnippetJumpItem, TransferQueueItem, render_managed_list, render_snippet_list,
    render_transfer_queue,
};
pub use qr_card::{
    QrActionButton, QrActionCardModel, qr_box_side, render_qr_action_card, render_white_backed_qr,
};
pub use search::{
    SearchBodyState, SearchPageModel, SearchResultItem, clamp_chip_label, render_search_page,
    search_results_per_page,
};
pub use settings::{
    FULL_REFRESH_INTERVALS, SettingRow, SettingsGroup, SettingsPageModel, SharedSettingsState,
    ValueKind, build_shared_settings_groups, full_refresh_interval_to_index,
    index_to_refresh_preset, refresh_preset_to_index, render_setting_rows,
    render_setting_rows_with_padding, render_settings_page, render_settings_page_with_pager,
    render_tap_zone_dialog,
};
pub use shelf::{
    ShelfCardItem, ShelfMoreMenuModel, ShelfPageModel, ShelfSort, render_cover_grid,
    render_shelf_more_menu, render_shelf_page, shelf_grid_dims, shelf_items_per_page,
};
pub use sleep::{
    ConfirmDialogModel, PopoverOverlayModel, SleepCoverModel, render_confirm_dialog,
    render_popover_overlay, render_sleep_cover,
};
