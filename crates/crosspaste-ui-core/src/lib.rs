//! Shared desktop presentation layer for CrossPaste native shells.
//!
//! Currently exposes the minimal vertical-slice contract:
//! - [`AppHost`]: in-process GUI service host lifecycle handle (start / status / shutdown).
//! - [`HistoryQuery`], [`HistoryCursor`], [`HistorySnapshot`], [`PasteCardViewModel`]:
//!   bounded lightweight history & search snapshots with `(created_at_ms, id)` pagination.
//! - [`HistoryListener`] and [`SubscriptionHandle`]: `watch`-based latest-value coalesced
//!   subscriptions with generation-guarded out-of-order slow-query discarding.
//! - [`AppHost::copy_paste`] and [`AppHost::paste_selected`]: clipboard write / paste commands.

mod error;
mod history;
mod host;
pub mod i18n;
mod image_size;
mod model;
mod relative_time;
pub mod settings;
pub mod theme;

pub use crosspaste_app::{ServiceHostOptions, SingleInstanceBootstrap};
pub use error::UiError;
pub use history::{HistoryListener, SubscriptionHandle};
pub use host::AppHost;
pub use i18n::{
    DEFAULT_LOCALE, I18nCatalog, LayoutDirection, LocaleInfo, LocaleListener, LocaleSnapshot,
    LocaleSubscriptionHandle, LocalizationService, TextArg, resolve_supported_locale,
    supported_locales, translate_for_locale,
};
pub use model::{
    ConnectedDeviceViewModel, DEFAULT_HISTORY_LIMIT, DEFAULT_SEARCH_WINDOW_HEIGHT, HistoryCursor,
    HistoryQuery, HistorySnapshot, MAX_HISTORY_LIMIT, MAX_PREVIEW_CHARS, MAX_RICH_PREVIEW_BYTES,
    MAX_SEARCH_WINDOW_HEIGHT, MIN_SEARCH_WINDOW_HEIGHT, PasteCardViewModel, PasteDetailViewModel,
    PasteKind, PasteTagViewModel, PasteWriteMode, PasteWriteOutcome, SyncStatus,
};
pub use relative_time::{
    RelativeTime, RelativeTimeUnit, format_relative_time, format_relative_times_now,
};
pub use settings::{
    PastePanelButtonSize, SettingsListener, SettingsPatch, SettingsService, SettingsSnapshot,
    SettingsSubscriptionHandle, ThemeMode,
};
pub use theme::{
    AppUiColors, ArgbColor, BrandGradient, IconColorPair, IconColorSet, PasteTypeColorSet,
    PasteTypeIconColorSet, SemanticColorGroup, ThemeColorScheme, ThemePalette, resolve_is_dark,
    resolve_theme_palette, theme_palette, with_alpha,
};
