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
mod model;

pub use crosspaste_app::{ServiceHostOptions, SingleInstanceBootstrap};
pub use error::UiError;
pub use history::{HistoryListener, SubscriptionHandle};
pub use host::AppHost;
pub use model::{
    DEFAULT_HISTORY_LIMIT, HistoryCursor, HistoryQuery, HistorySnapshot, MAX_HISTORY_LIMIT,
    MAX_PREVIEW_CHARS, PasteCardViewModel, PasteKind, PasteWriteMode, PasteWriteOutcome,
    SyncStatus,
};
