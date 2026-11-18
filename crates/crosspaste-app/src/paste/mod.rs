//! Local clipboard capture: the shared layer that turns what a platform's [`Pasteboard`] read
//! into a stored paste.
//!
//! The flow follows Kotlin's: [`MacosPasteboardService`] polls the change count and decides
//! whether a change is recorded, [`TransferableConsumer`] gives each representation to its type
//! plugin, [`PasteCollector`] creates the LOADING row and collects the items, and
//! [`PasteReleaseService`] runs the process plugins and makes the row LOADED.
//!
//! [`Pasteboard`]: crosspaste_platform::pasteboard::Pasteboard
//! [`MacosPasteboardService`]: macos_pasteboard_service::MacosPasteboardService
//! [`TransferableConsumer`]: transferable_consumer::TransferableConsumer
//! [`PasteCollector`]: paste_collector::PasteCollector
//! [`PasteReleaseService`]: paste_release_service::PasteReleaseService

pub mod macos_pasteboard_service;
pub mod paste_collector;
pub mod paste_release_service;
pub mod plugin;
pub mod source_exclusion;
pub mod transferable_consumer;

#[cfg(all(test, target_os = "macos"))]
mod capture_golden_tests;

use std::sync::Arc;

use crosspaste_platform::pasteboard::Pasteboard;

/// This platform's clipboard, or `None` where no reader exists yet (Windows and Linux).
pub fn system_pasteboard() -> Option<Arc<dyn Pasteboard>> {
    #[cfg(target_os = "macos")]
    {
        Some(Arc::new(
            crosspaste_platform::macos::pasteboard::MacosPasteboard::general(),
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Kotlin `PasteSourceContext` for a local capture: the application the content came from.
/// (`remote` is a paste received from a peer, never a capture; drag and drop and sync targets
/// come with those features.)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PasteSourceContext {
    pub source: Option<String>,
    pub remote: bool,
}
