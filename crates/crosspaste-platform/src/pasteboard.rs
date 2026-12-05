//! The platform layer of clipboard capture, shared by every OS.
//!
//! Each platform reads its clipboard with its own native API behind [`Pasteboard`]: change
//! detection, the markers that decide whether a change is recorded at all, the content
//! normalized into [`PasteboardContents`], and the application in front. The capture pipeline
//! in `crosspaste-app` turns the contents into `PasteData` the same way on every platform, so
//! platform formats (a macOS URL, a Windows `CF_HTML` header) are unwrapped here.

/// Content another Apple device put on the pasteboard (Kotlin `getPasteboardChangeCount`'s
/// `remote` value).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteSource {
    /// Copied on this device.
    Local,
    /// Universal Clipboard (`com.apple.is-remote-clipboard`).
    UniversalClipboard,
    /// Xcode's pasteboard sync with an attached device (`com.apple.coredevice.dtpasteboardd.sync`).
    DeviceSync,
}

impl RemoteSource {
    pub fn is_remote(self) -> bool {
        self != RemoteSource::Local
    }
}

/// One look at the clipboard's change counter, with the markers and raw format/type identifiers
/// of the content it counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteboardChange {
    pub change_count: i64,
    /// The markers below are scanned only when the count moved; otherwise they are unset.
    pub remote: RemoteSource,
    /// CrossPaste wrote this content itself (`com.crosspaste` / `CrossPaste` /
    /// `application/x-crosspaste-origin`).
    pub from_crosspaste: bool,
    /// Lock-free concealment hint (macOS concealed UTI types, Linux `x-kde-passwordManagerHint`,
    /// or Windows lock-free `ExcludeClipboardContentFromMonitorProcessing` /
    /// `Clipboard Viewer Ignore`). Windows `CanIncludeInClipboardHistory` is evaluated lazily
    /// via [`Pasteboard::read_clipboard_dword`] after source-exclusion checks pass.
    pub concealed: bool,
    /// Platform format/type identifiers present on the clipboard when the count moved:
    /// macOS UTI types, Linux Wayland MIME types / X11 `TARGETS`, or Windows lock-free
    /// registered marker format names.
    pub types: Vec<String>,
}

/// One representation of the clipboard content: text decoded, files as paths, an image as the
/// bytes the pasteboard holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Representation {
    Text(String),
    Html(String),
    Rtf(String),
    Url(String),
    /// The files of every item, in order (Kotlin `javaFileListFlavor`).
    Files(Vec<std::path::PathBuf>),
    /// Encoded image data the platform's [`ImageWriter`] decodes (Kotlin `imageFlavor`).
    ///
    /// [`ImageWriter`]: crate::image::ImageWriter
    Image(Vec<u8>),
}

/// What the capture pipeline reads from the clipboard. At most one representation of each
/// kind; an empty list is content of types CrossPaste does not record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PasteboardContents {
    pub representations: Vec<Representation>,
}

impl PasteboardContents {
    pub fn html(&self) -> Option<&str> {
        self.representations.iter().find_map(|r| match r {
            Representation::Html(html) => Some(html.as_str()),
            _ => None,
        })
    }

    pub fn has_files(&self) -> bool {
        self.representations
            .iter()
            .any(|r| matches!(r, Representation::Files(_)))
    }
}

/// The application in front when a clipboard change occurred.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveApp {
    pub bundle_id: String,
    pub name: String,
}

/// Outcome of probing whether another application currently owns a fullscreen window via the
/// platform resolver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullscreenState {
    /// Another application's fullscreen window is currently active.
    Active,
    /// No other application's fullscreen window is currently active.
    Inactive,
    /// The active compositor supports fullscreen queries, but this probe failed transiently
    /// (e.g. a temporary IPC timeout or socket glitch); callers should keep retrying.
    TransientError,
    /// The active session does not expose fullscreen state through the platform resolver;
    /// callers may stop polling.
    Unsupported,
}

/// One platform's clipboard. Every method is cheap enough to call from a polling loop, but may
/// block on the window server, so callers run it off the async executor.
pub trait Pasteboard: Send + Sync {
    /// The change counter alone.
    fn change_count(&self) -> i64;

    /// The change counter, with the markers scanned when it differs from `known`.
    fn change(&self, known: i64) -> PasteboardChange;

    /// The content, or `None` while the clipboard has no item with a type yet (an app that
    /// cleared it has not written the new content), which the caller retries.
    fn read(&self) -> Option<PasteboardContents>;

    /// The application in front, the source of a capture.
    fn active_app(&self) -> Option<ActiveApp>;

    /// Resolves an explicit source declared on the clipboard itself (for example, macOS
    /// `org.nspasteboard.source`), guarded against races by `expected_change_count`.
    /// Returns `None` when absent, stale, or the bundle cannot be resolved.
    fn explicit_source(&self, _expected_change_count: i64) -> Option<ActiveApp> {
        None
    }

    /// Reads a DWORD-valued platform clipboard format (used on Windows for
    /// `CanIncludeInClipboardHistory` after source-exclusion checks pass).
    /// Returns `None` when absent, unsupported, or unreadable.
    fn read_clipboard_dword(&self, _format_name: &str) -> Option<u32> {
        None
    }

    /// Renders a running application's icon as PNG bytes (Kotlin `MacosApi.saveAppIcon`).
    fn app_icon_png(&self, _bundle_id: &str) -> Option<Vec<u8>> {
        None
    }

    /// Lists distinct running desktop application identifiers exposed by the active windowing
    /// session (e.g. Wayland compositor IPC or `zwlr_foreign_toplevel_management_v1` on Linux).
    fn running_app_names(&self) -> Vec<String> {
        Vec::new()
    }

    /// Probes whether another application currently owns a fullscreen window on the active
    /// Wayland compositor, distinguishing transient IPC errors from unsupported sessions.
    fn fullscreen_state(&self) -> FullscreenState {
        FullscreenState::Unsupported
    }

    /// Replaces the clipboard with `contents`, returning the new change count on success, or
    /// `None` when `contents` has nothing writable or the OS write failed. When `local_only` is
    /// true, marks the content as written by CrossPaste so the capture loop skips it.
    fn write(&self, contents: &PasteboardContents, local_only: bool) -> Option<i64>;

    /// Replaces the clipboard with `contents`, optionally supplementing legacy ANSI `CF_TEXT`
    /// (and `CF_LOCALE`) alongside `CF_UNICODETEXT` on Windows when `supplement_ansi_text` is
    /// true (Kotlin `DesktopAppConfig.legacySoftwareCompatibility`).
    ///
    /// Non-Windows platforms ignore `supplement_ansi_text` and delegate to [`Self::write`].
    fn write_with_options(
        &self,
        contents: &PasteboardContents,
        local_only: bool,
        _supplement_ansi_text: bool,
    ) -> Option<i64> {
        self.write(contents, local_only)
    }

    /// Subscribes to real-time OS clipboard change notifications (for example, Windows
    /// `AddClipboardFormatListener` / `WM_CLIPBOARDUPDATE`) when the platform supports push
    /// delivery.
    ///
    /// Returns a RAII guard whose `Drop` stops the subscription, or `None` on polling-only
    /// platforms (such as macOS).
    fn subscribe_changes(
        &self,
        _on_change: Box<dyn Fn() + Send + Sync>,
    ) -> Option<Box<dyn Send + Sync>> {
        None
    }
}
