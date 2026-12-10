//! Compile-time shared Kindle E-ink application shell components and page
//! templates aligned with `docs/ui-ux-design-spec.md` (KS1 & KPW6).
//!
//! Each Kindle app remains an independent repository and standalone release
//! binary; `kindle-app-shell` eliminates duplicated non-reader UI chrome,
//! overlays, QR login/Wi-Fi cards, account cards, declarative settings,
//! bookshelves, work detail pages, search views, and transfer/managed/snippet
//! lists purely at compile time with zero runtime coupling.

pub mod account_card;
pub mod chrome;
pub mod detail;
pub mod lists;
pub mod qr_card;
pub mod search;
pub mod settings;
pub mod shelf;
pub mod sleep;

pub use account_card::{AccountSummaryCard, render_account_summary_card};
pub use chrome::{
    ShellHeader, ShellNavTab, ShellPageBar, render_empty_block, render_shell_bottom_nav,
    render_shell_frame, render_toast_overlay, render_toast_overlay_at, render_waiting_overlay,
};
pub use detail::{
    DetailChapterItem, DetailHeroModel, render_chapter_list, render_episode_grid,
    render_work_detail_hero,
};
pub use lists::{
    ManagedListItem, SnippetJumpItem, TransferQueueItem, render_managed_list, render_snippet_list,
    render_transfer_queue,
};
pub use qr_card::{
    QrActionButton, QrActionCardModel, qr_box_side, render_qr_action_card, render_white_backed_qr,
};
pub use search::{
    SearchBarModel, clamp_chip_label, render_keyword_chips, render_search_bar,
    render_search_results,
};
pub use settings::{
    FrontlightPreset, SettingsRow, SettingsSection, frontlight_panel, refresh_policy_panel,
    render_settings_sections,
};
pub use shelf::{
    ShelfCardItem, ShelfListItem, render_cover_grid, render_filter_chip_bar, render_shelf_list,
    shelf_grid_dims,
};
pub use sleep::{
    ConfirmDialogModel, PopoverOverlayModel, SleepCoverModel, render_confirm_dialog,
    render_popover_overlay, render_sleep_cover,
};
