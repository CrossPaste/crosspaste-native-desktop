//! Shared desktop presentation layer for CrossPaste native shells.
//!
//! Currently exposes the minimal vertical-slice contract:
//! - [`AppHost`]: in-process GUI service host lifecycle handle (start / status / shutdown).
//! - [`HistoryQuery`], [`HistoryCursor`], [`HistorySnapshot`], [`PasteCardViewModel`]:
//!   bounded lightweight history & search snapshots with `(created_at_ms, id)` pagination.
//! - [`HistoryListener`] and [`SubscriptionHandle`]: `watch`-based latest-value coalesced
//!   subscriptions with generation-guarded out-of-order slow-query discarding.
//! - [`AppHost::copy_paste`] and [`AppHost::paste_selected`]: clipboard write / paste commands.

pub mod devices;
pub mod editor;
mod error;
mod history;
mod host;
pub mod i18n;
mod image_size;
mod model;
pub mod notifications;
mod relative_time;
pub mod rich_text;
pub mod settings;
pub mod shortcuts;
pub mod storage;
pub mod theme;

pub use crosspaste_app::{ServiceHostOptions, SingleInstanceBootstrap};
pub use devices::{
    AddDeviceOutcome, DeviceConnectState, DevicePlatformKind, DeviceVersionRelation,
    DevicesListener, DevicesService, DevicesSnapshot, DevicesSubscriptionHandle,
    LocalDeviceViewModel, NearbyDeviceViewModel, PairedDeviceViewModel, PairingRole,
    PairingSessionState, PairingSessionViewModel, PairingV3Recovery, PairingV3UiError,
    PairingV3UiResult, StickyDeviceGroups, filter_nearby_devices, is_valid_ipv4, is_valid_port,
    parse_blacklist,
};
pub use editor::{PasteEditOutcome, PasteEditSession};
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
pub use notifications::{
    DEFAULT_NOTIFICATION_DURATION_MS, NotificationListener, NotificationMessageType,
    NotificationService, NotificationSubscriptionHandle, UiNotification,
};
pub use relative_time::{
    RelativeTime, RelativeTimeUnit, format_relative_time, format_relative_times_now,
};
pub use rich_text::{
    RichTextDocument, RichTextParagraph, RichTextRun, RichTextStyle, parse_html_to_rich_text,
    rich_text_to_html, rich_text_to_plain_text,
};
pub use settings::{
    PastePanelButtonSize, SettingsListener, SettingsPatch, SettingsService, SettingsSnapshot,
    SettingsSubscriptionHandle, ThemeMode,
};
pub use shortcuts::{
    ShortcutAction, ShortcutBindingViewModel, ShortcutKeyViewModel, ShortcutPasteKind,
    ShortcutUpdateResult, ShortcutsListener, ShortcutsService, ShortcutsSnapshot,
    ShortcutsSubscriptionHandle, current_platform_key_catalog, default_shortcuts_snapshot,
};
pub use storage::{
    CleanTimeOptionViewModel, ExportRequest, ExportResult, ImportResult,
    StorageStatisticsViewModel, TransferProgressListener, clean_time_options, format_storage_bytes,
};
pub use theme::{
    AppUiColors, ArgbColor, BrandGradient, IconColorPair, IconColorSet, PasteTypeColorSet,
    PasteTypeIconColorSet, SemanticColorGroup, ThemeColorScheme, ThemePalette, resolve_is_dark,
    resolve_theme_palette, theme_palette, with_alpha,
};
