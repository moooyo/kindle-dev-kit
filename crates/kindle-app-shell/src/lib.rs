//! Compile-time shared Kindle E-ink application shell components and page
//! templates aligned with `docs/ui-ux-design-spec.md` (KS1 & KPW6).
//!
//! Each Kindle app remains an independent repository and standalone release
//! binary; `kindle-app-shell` eliminates duplicated non-reader UI chrome,
//! overlays, QR login/Wi-Fi cards, account cards, and declarative settings
//! purely at compile time with zero runtime coupling.

pub mod account_card;
pub mod chrome;
pub mod qr_card;
pub mod settings;
pub mod sleep;

pub use account_card::{AccountSummaryCard, render_account_summary_card};
pub use chrome::{
    ShellHeader, ShellNavTab, ShellPageBar, render_empty_block, render_shell_bottom_nav,
    render_shell_frame, render_toast_overlay, render_waiting_overlay,
};
pub use qr_card::{
    QrActionButton, QrActionCardModel, qr_box_side, render_qr_action_card, render_white_backed_qr,
};
pub use settings::{
    FrontlightPreset, SettingsRow, SettingsSection, frontlight_panel, refresh_policy_panel,
    render_settings_sections,
};
pub use sleep::{
    ConfirmDialogModel, PopoverOverlayModel, SleepCoverModel, render_confirm_dialog,
    render_popover_overlay, render_sleep_cover,
};
