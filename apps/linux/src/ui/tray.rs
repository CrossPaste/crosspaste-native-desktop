//! StatusNotifierItem (SNI) system tray integration for Linux.
//!
//! Uses `ksni` (pure-Rust D-Bus SNI) so it works on KDE Plasma, X11 trays, and GNOME with
//! AppIndicator without requiring C AppIndicator libraries. Left-clicking (activating) the tray
//! icon toggles the search window; right-clicking opens the context menu.

use std::sync::Arc;

use gtk4::gdk_pixbuf;
use gtk4::gdk_pixbuf::prelude::PixbufLoaderExt;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::StandardItem;
use ksni::{Icon, MenuItem, Tray};
use tracing::warn;

const TRAY_ICON_PNG: &[u8] = include_bytes!("../../../../assets/icons/app/crosspaste.png");
const TRAY_ICON_SIZES: [i32; 2] = [32, 64];

/// User action dispatched from the StatusNotifierItem tray onto the GTK main thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    /// Primary (left) click on the tray icon: toggle the search window.
    ToggleWindow { activation_token: Option<String> },
    /// Context menu "Open Search Window" item.
    OpenWindow { activation_token: Option<String> },
    /// Context menu "Quit CrossPaste" item.
    Quit,
}

type ActionCallback = Arc<dyn Fn(TrayAction) + Send + Sync>;

struct CrossPasteTray {
    pixmaps: Vec<Icon>,
    sync_status_label: String,
    on_action: ActionCallback,
}

impl Tray for CrossPasteTray {
    // Primary click must invoke `activate()` (toggle search window) rather than opening the menu.
    const MENU_ON_ACTIVATE: bool = false;

    fn id(&self) -> String {
        "com.crosspaste.desktop".into()
    }

    fn title(&self) -> String {
        "CrossPaste".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.pixmaps.clone()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let activation_token = ksni::current_xdg_activation_token();
        (self.on_action)(TrayAction::ToggleWindow { activation_token });
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: "Open Search Window".into(),
                activate: Box::new(|tray: &mut Self| {
                    let activation_token = ksni::current_xdg_activation_token();
                    (tray.on_action)(TrayAction::OpenWindow { activation_token });
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.sync_status_label.clone(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit CrossPaste".into(),
                activate: Box::new(|tray: &mut Self| {
                    (tray.on_action)(TrayAction::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Handle to the active StatusNotifierItem tray service.
pub struct TrayHandle {
    handle: Handle<CrossPasteTray>,
}

impl TrayHandle {
    pub fn update_sync_status(&self, label: String) {
        self.handle.update(|tray| {
            tray.sync_status_label = label;
        });
    }

    pub fn shutdown(&self) {
        self.handle.shutdown();
    }
}

/// Spawns the StatusNotifierItem tray icon in a background thread.
///
/// Returns `None` if D-Bus / SNI registration fails (for example on headless environments or
/// sessions without a D-Bus session bus), allowing the normal GTK window to continue running.
pub fn spawn_tray(on_action: ActionCallback) -> Option<TrayHandle> {
    let pixmaps = decode_tray_icon_pixmaps();
    let tray = CrossPasteTray {
        pixmaps,
        sync_status_label: "Sync: starting…".into(),
        on_action,
    };

    match tray.spawn() {
        Ok(handle) => Some(TrayHandle { handle }),
        Err(err) => {
            warn!(error = %err, "Failed to register StatusNotifierItem tray; continuing without tray icon");
            None
        }
    }
}

/// Decodes the embedded CrossPaste PNG into ARGB32 pixmaps suitable for StatusNotifierItem hosts.
pub fn decode_tray_icon_pixmaps() -> Vec<Icon> {
    TRAY_ICON_SIZES
        .into_iter()
        .filter_map(|size| decode_png_to_argb_icon(TRAY_ICON_PNG, size))
        .collect()
}

fn decode_png_to_argb_icon(png_bytes: &[u8], target_size: i32) -> Option<Icon> {
    let loader = gdk_pixbuf::PixbufLoader::with_type("png").ok()?;
    loader.set_size(target_size, target_size);
    loader.write(png_bytes).ok()?;
    loader.close().ok()?;
    let pixbuf = loader.pixbuf()?;

    let width = usize::try_from(pixbuf.width()).ok()?;
    let height = usize::try_from(pixbuf.height()).ok()?;
    let rowstride = usize::try_from(pixbuf.rowstride()).ok()?;
    let has_alpha = pixbuf.has_alpha();
    let pixels = pixbuf.read_pixel_bytes();
    let argb = rgba_to_argb32(&pixels, width, height, rowstride, has_alpha)?;

    Some(Icon {
        width: i32::try_from(width).ok()?,
        height: i32::try_from(height).ok()?,
        data: argb,
    })
}

/// Converts packed RGB or RGBA pixel rows (with optional rowstride padding) into tightly packed
/// network-byte-order ARGB32 bytes as required by the StatusNotifierItem specification.
pub fn rgba_to_argb32(
    pixels: &[u8],
    width: usize,
    height: usize,
    rowstride: usize,
    has_alpha: bool,
) -> Option<Vec<u8>> {
    let channels = if has_alpha { 4 } else { 3 };
    let row_bytes = width.checked_mul(channels)?;
    if rowstride < row_bytes {
        return None;
    }
    let required_len = if height == 0 {
        0
    } else {
        (height - 1)
            .checked_mul(rowstride)?
            .checked_add(row_bytes)?
    };
    if pixels.len() < required_len {
        return None;
    }

    let mut out = Vec::with_capacity(width.checked_mul(height)?.checked_mul(4)?);
    for y in 0..height {
        let row_start = y * rowstride;
        let row = &pixels[row_start..row_start + row_bytes];
        for px in row.chunks_exact(channels) {
            let (r, g, b, a) = if has_alpha {
                (px[0], px[1], px[2], px[3])
            } else {
                (px[0], px[1], px[2], 0xFF)
            };
            out.extend_from_slice(&[a, r, g, b]);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_to_argb32_converts_alpha_and_handles_rowstride_padding() {
        // 2x2 RGBA image with 2 bytes of row padding (rowstride = 10).
        let pixels = vec![
            10, 20, 30, 40, 50, 60, 70, 80, 0xAA, 0xBB, // row 0 + padding
            1, 2, 3, 255, 9, 8, 7, 0, 0xCC, 0xDD, // row 1 + padding
        ];
        let argb = rgba_to_argb32(&pixels, 2, 2, 10, true).expect("valid RGBA conversion");
        assert_eq!(
            argb,
            vec![
                40, 10, 20, 30, 80, 50, 60, 70, // row 0
                255, 1, 2, 3, 0, 9, 8, 7, // row 1
            ]
        );
    }

    #[test]
    fn rgba_to_argb32_converts_opaque_rgb() {
        let pixels = vec![0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
        let argb = rgba_to_argb32(&pixels, 2, 1, 6, false).expect("valid RGB conversion");
        assert_eq!(argb, vec![0xFF, 0x11, 0x22, 0x33, 0xFF, 0x44, 0x55, 0x66]);
    }

    #[test]
    fn decode_tray_icon_pixmaps_produces_expected_argb_sizes() {
        let icons = decode_tray_icon_pixmaps();
        assert_eq!(icons.len(), 2);
        assert_eq!(icons[0].width, 32);
        assert_eq!(icons[0].height, 32);
        assert_eq!(icons[0].data.len(), 32 * 32 * 4);
        assert_eq!(icons[1].width, 64);
        assert_eq!(icons[1].height, 64);
        assert_eq!(icons[1].data.len(), 64 * 64 * 4);
        // Must contain non-transparent pixels.
        assert!(icons[0].data.as_chunks::<4>().0.iter().any(|px| px[0] > 0));
    }
}
