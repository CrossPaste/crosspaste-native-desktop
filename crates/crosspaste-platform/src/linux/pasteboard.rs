//! The Linux system clipboard implementing [`Pasteboard`], selecting the best backend for the
//! active desktop session:
//!
//! 1. **Wayland (`ext-data-control-v1` / `zwlr-data-control-v1`)** on Wayland compositors that
//!    advertise data-control (KDE Plasma, Sway, Hyprland, wlroots compositors).
//! 2. **X11 (`XFixes` + ICCCM)** on X11 sessions and on Wayland compositors without data-control
//!    (such as GNOME Mutter via XWayland).
//!
//! When neither a Wayland data-control compositor nor an X11 display is reachable (for example,
//! headless servers without a desktop session), [`LinuxPasteboard::try_system`] returns `None`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tracing::info;
use x11rb::protocol::xproto::Window;

use crate::pasteboard::{ActiveApp, Pasteboard, PasteboardChange, PasteboardContents};

use super::active_app::{ActiveAppResolver, LinuxActiveApp, is_wayland_session};
use super::app_icon::resolve_app_icon_png;
use super::wayland::WaylandBackend;
use super::x11::X11Backend;

/// Active Linux clipboard transport chosen by [`LinuxPasteboard::try_system`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxClipboardBackendKind {
    WaylandDataControl,
    X11,
}

enum Backend {
    Wayland(WaylandBackend),
    X11(X11Backend),
}

/// The Linux system clipboard adapter.
pub struct LinuxPasteboard {
    backend: Backend,
    active_app_resolver: Arc<ActiveAppResolver>,
    /// Most recently seen X11 window per `bundle_id` / `WM_CLASS`, used to capture `_NET_WM_ICON`
    /// when `app_icon_png` runs asynchronously after a capture.
    known_x11_windows: Mutex<HashMap<String, Window>>,
}

impl LinuxPasteboard {
    /// Connects to the active Linux desktop session's clipboard backend, returning `None` if no
    /// Wayland data-control or X11 display server is reachable.
    pub fn try_system() -> Option<Self> {
        let active_app_resolver = Arc::new(ActiveAppResolver::detect_current());

        if is_wayland_session(|k| std::env::var(k).ok())
            && let Some(wayland) = WaylandBackend::try_start(active_app_resolver.clone())
        {
            info!("LinuxPasteboard initialized with Wayland data-control backend");
            return Some(Self {
                backend: Backend::Wayland(wayland),
                active_app_resolver,
                known_x11_windows: Mutex::new(HashMap::new()),
            });
        }

        if let Some(x11) = X11Backend::try_start(active_app_resolver.clone()) {
            info!("LinuxPasteboard initialized with X11 XFixes backend");
            return Some(Self {
                backend: Backend::X11(x11),
                active_app_resolver,
                known_x11_windows: Mutex::new(HashMap::new()),
            });
        }

        info!("LinuxPasteboard unavailable (no Wayland data-control or X11 display reachable)");
        None
    }

    pub fn backend_kind(&self) -> LinuxClipboardBackendKind {
        match &self.backend {
            Backend::Wayland(_) => LinuxClipboardBackendKind::WaylandDataControl,
            Backend::X11(_) => LinuxClipboardBackendKind::X11,
        }
    }

    fn record_active_app(&self, app: LinuxActiveApp) -> ActiveApp {
        if let Some(window) = app.x11_window {
            let mut map = self
                .known_x11_windows
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if map.len() >= 128 && !map.contains_key(&app.app_name) {
                map.clear();
            }
            map.insert(app.app_name.clone(), window);
        }
        ActiveApp {
            bundle_id: app.app_name.clone(),
            name: app.app_name,
        }
    }
}

impl Pasteboard for LinuxPasteboard {
    fn change_count(&self) -> i64 {
        match &self.backend {
            Backend::Wayland(w) => w.change_count(),
            Backend::X11(x) => x.change_count(),
        }
    }

    fn change(&self, known: i64) -> PasteboardChange {
        match &self.backend {
            Backend::Wayland(w) => w.change(known),
            Backend::X11(x) => x.change(known),
        }
    }

    fn read(&self) -> Option<PasteboardContents> {
        match &self.backend {
            Backend::Wayland(w) => w.read(),
            Backend::X11(x) => x.read(),
        }
    }

    fn active_app(&self) -> Option<ActiveApp> {
        let current_count = self.change_count();
        let cached = match &self.backend {
            Backend::Wayland(w) => w.cached_active_app(),
            Backend::X11(x) => x.cached_active_app(),
        };
        if let Some((count, app)) = cached
            && count == current_count
        {
            return Some(self.record_active_app(app));
        }
        self.active_app_resolver
            .get_active_app()
            .map(|app| self.record_active_app(app))
    }

    fn app_icon_png(&self, bundle_id: &str) -> Option<Vec<u8>> {
        let x11_window = self
            .known_x11_windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(bundle_id)
            .copied();
        resolve_app_icon_png(bundle_id, x11_window)
    }

    fn write(&self, contents: &PasteboardContents, local_only: bool) -> Option<i64> {
        match &self.backend {
            Backend::Wayland(w) => w.write(contents, local_only),
            Backend::X11(x) => x.write(contents, local_only),
        }
    }

    fn subscribe_changes(
        &self,
        on_change: Box<dyn Fn() + Send + Sync>,
    ) -> Option<Box<dyn Send + Sync>> {
        match &self.backend {
            Backend::Wayland(w) => Some(Box::new(w.subscribe_changes(on_change))),
            Backend::X11(x) => Some(Box::new(x.subscribe_changes(on_change))),
        }
    }
}
