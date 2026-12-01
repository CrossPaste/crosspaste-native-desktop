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

pub mod capture_policy;
pub mod export_import;
pub mod image_handler;
pub mod macos_pasteboard_service;
pub mod paste_collector;
pub mod paste_release_service;
pub mod plugin;
pub mod source_exclusion;
pub mod transferable_consumer;
pub mod transferable_producer;

#[cfg(all(test, target_os = "macos"))]
mod capture_golden_tests;

use std::collections::HashSet;
use std::sync::Arc;

use crosspaste_platform::image::ImageWriter;
use crosspaste_platform::pasteboard::Pasteboard;

/// This platform's clipboard, or `None` when no display/clipboard service is reachable.
pub fn system_pasteboard() -> Option<Arc<dyn Pasteboard>> {
    #[cfg(target_os = "macos")]
    {
        Some(Arc::new(
            crosspaste_platform::macos::pasteboard::MacosPasteboard::general(),
        ))
    }
    #[cfg(windows)]
    {
        Some(Arc::new(
            crosspaste_platform::windows::pasteboard::WindowsPasteboard::system(),
        ))
    }
    #[cfg(target_os = "linux")]
    {
        crosspaste_platform::linux::pasteboard::LinuxPasteboard::try_system()
            .map(|pb| Arc::new(pb) as Arc<dyn Pasteboard>)
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        None
    }
}

/// This platform's image codecs, or one that writes nothing where none exists yet.
pub fn system_image_writer() -> Arc<dyn ImageWriter> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(crosspaste_platform::macos::image::MacosImageWriter)
    }
    #[cfg(windows)]
    {
        Arc::new(crosspaste_platform::windows::image::WindowsImageWriter)
    }
    #[cfg(target_os = "linux")]
    {
        Arc::new(crosspaste_platform::linux::image::LinuxImageWriter)
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        struct NoImageWriter;
        impl ImageWriter for NoImageWriter {
            fn write_image(&self, _: &[u8], _: &str, _: &std::path::Path) -> bool {
                false
            }

            fn decode_rgba(&self, _: &[u8]) -> Option<crosspaste_platform::image::RgbaImage> {
                None
            }

            fn encode_png(&self, _: &[u8]) -> Option<Vec<u8>> {
                None
            }
        }
        Arc::new(NoImageWriter)
    }
}

/// Kotlin `PasteSourceContext` for a local capture: the application the content came from and
/// the peers it should sync to (`None` = all eligible peers; `Some(empty)` = skip syncing, e.g.
/// Universal Clipboard content when only Apple peers are paired).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PasteSourceContext {
    pub source: Option<String>,
    pub remote: bool,
    pub target_app_instance_ids: Option<HashSet<String>>,
    /// Matches Kotlin `PasteSourceContext.dragAndDrop`: marks dropped file/image items with
    /// `extraInfo.syncToDownload = true` so paired peers save them to the Downloads destination.
    pub drag_and_drop: bool,
}

/// Content dropped onto a native shell window (`DragTargetContentView`) to be recorded into
/// clipboard history and synced to paired devices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DroppedPastePayload {
    pub source: Option<String>,
    pub file_paths: Vec<std::path::PathBuf>,
    pub text: Option<String>,
    pub html: Option<String>,
    pub rtf: Option<String>,
    pub url: Option<String>,
    pub image_bytes: Option<Vec<u8>>,
}

impl DroppedPastePayload {
    pub fn into_pasteboard_contents(self) -> crosspaste_platform::pasteboard::PasteboardContents {
        use crosspaste_platform::pasteboard::{PasteboardContents, Representation};

        let mut representations = Vec::new();
        if !self.file_paths.is_empty() {
            representations.push(Representation::Files(self.file_paths));
        }
        if let Some(bytes) = self.image_bytes
            && !bytes.is_empty()
        {
            representations.push(Representation::Image(bytes));
        }
        if let Some(html) = self.html
            && !html.is_empty()
        {
            representations.push(Representation::Html(html));
        }
        if let Some(rtf) = self.rtf
            && !rtf.is_empty()
        {
            representations.push(Representation::Rtf(rtf));
        }
        if let Some(url) = self.url
            && !url.is_empty()
        {
            representations.push(Representation::Url(url));
        }
        if let Some(text) = self.text
            && !text.is_empty()
        {
            representations.push(Representation::Text(text));
        }
        PasteboardContents { representations }
    }
}
