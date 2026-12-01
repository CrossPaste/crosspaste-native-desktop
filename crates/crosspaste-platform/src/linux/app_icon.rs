//! Linux application icon extraction from freedesktop desktop entries (`hicolor`/`pixmaps` PNG)
//! and X11 `_NET_WM_ICON` properties.
//!
//! Freedesktop lookup is ported from Kotlin `LinuxDesktopAppIcon.kt`; X11 `_NET_WM_ICON`
//! extraction reads the largest ARGB32 frame from the active window when an X11 window ID is
//! available.

use std::path::{Path, PathBuf};

use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, Window};
use x11rb::rust_connection::RustConnection;

use super::desktop_entry;
use super::image::encode_argb_icon_png;

const ICON_SIZES: &[u32] = &[512, 256, 192, 128, 96, 64, 48];
/// Upper bound on `_NET_WM_ICON` property length read (4 MiB = 1M 32-bit words).
const MAX_WM_ICON_WORDS: u32 = 1024 * 1024;
/// Maximum edge accepted from `_NET_WM_ICON` frames to avoid pathological allocations.
const MAX_WM_ICON_EDGE: u32 = 1024;

/// Resolves XDG data directories (`$XDG_DATA_HOME` or `$HOME/.local/share`, plus `$XDG_DATA_DIRS`
/// defaulting to `/usr/local/share:/usr/share`).
pub fn data_dirs<F>(get_env: F) -> Vec<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    let data_home = get_env("XDG_DATA_HOME")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            get_env("HOME")
                .filter(|s| !s.trim().is_empty())
                .map(|home| format!("{home}/.local/share"))
        });
    let system_dirs = get_env("XDG_DATA_DIRS")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());

    let mut dirs = Vec::new();
    if let Some(home) = data_home {
        dirs.push(PathBuf::from(home));
    }
    for entry in system_dirs.split(':') {
        if !entry.trim().is_empty() {
            dirs.push(PathBuf::from(entry));
        }
    }
    dirs
}

/// Finds the best PNG icon on disk for `app_id` across `data_dirs`.
pub fn find_icon_png(app_id: &str, data_dirs: &[PathBuf]) -> Option<PathBuf> {
    let icon_name = desktop_entry_icon_name(app_id, data_dirs).unwrap_or_else(|| app_id.to_owned());
    find_icon_png_by_name(&icon_name, data_dirs)
}

/// Finds a PNG icon file by freedesktop icon name (or absolute `.png` path).
pub fn find_icon_png_by_name(icon_name: &str, data_dirs: &[PathBuf]) -> Option<PathBuf> {
    if icon_name.starts_with('/') {
        let path = PathBuf::from(icon_name);
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("png"))
            && path.is_file()
        {
            return Some(path);
        }
        return None;
    }

    for &size in ICON_SIZES {
        for dir in data_dirs {
            let candidate = dir.join(format!("icons/hicolor/{size}x{size}/apps/{icon_name}.png"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    for dir in data_dirs {
        let candidate = dir.join(format!("pixmaps/{icon_name}.png"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

/// Reads the best PNG icon bytes for `app_id` using freedesktop XDG data dirs.
pub fn read_desktop_icon_png(app_id: &str) -> Option<Vec<u8>> {
    let dirs = data_dirs(|key| std::env::var(key).ok());
    let path = find_icon_png(app_id, &dirs)?;
    std::fs::read(path).ok()
}

/// Reads the PNG icon bytes referenced by a specific `.desktop` file's `Icon=` entry
/// across `data_dirs` (matching Kotlin `LinuxDesktopAppIcon.saveAppIconFromDesktopFile`).
pub fn read_desktop_file_icon_png(desktop_file: &Path, data_dirs: &[PathBuf]) -> Option<Vec<u8>> {
    let content = std::fs::read_to_string(desktop_file).ok()?;
    let icon_name = desktop_entry::parse_icon_name(&content)?;
    let path = find_icon_png_by_name(&icon_name, data_dirs)?;
    std::fs::read(path).ok()
}

/// Extracts the PNG icon referenced by `desktop_file` and writes it to `dest_icon_path`.
/// Returns `true` when an icon PNG was found and saved.
pub fn save_app_icon_from_desktop_file(desktop_file: &Path, dest_icon_path: &Path) -> bool {
    let dirs = data_dirs(|key| std::env::var(key).ok());
    let Some(bytes) = read_desktop_file_icon_png(desktop_file, &dirs) else {
        return false;
    };
    if let Some(parent) = dest_icon_path.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        return false;
    }
    std::fs::write(dest_icon_path, bytes).is_ok()
}

/// Reads `_NET_WM_ICON` from an X11 window and encodes the largest valid frame as PNG bytes.
pub fn read_x11_window_icon_png(window: Window) -> Option<Vec<u8>> {
    let (conn, _screen_num) = RustConnection::connect(None).ok()?;
    let atom = conn
        .intern_atom(false, b"_NET_WM_ICON")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let reply = conn
        .get_property(
            false,
            window,
            atom,
            AtomEnum::CARDINAL,
            0,
            MAX_WM_ICON_WORDS,
        )
        .ok()?
        .reply()
        .ok()?;
    if reply.format != 32 {
        return None;
    }
    let words: Vec<u32> = reply.value32()?.collect();
    let (width, height, pixels) = select_largest_wm_icon_frame(&words)?;
    encode_argb_icon_png(width, height, pixels)
}

/// Selects the largest valid `(width, height, argb_slice)` frame from a `_NET_WM_ICON` payload.
///
/// `_NET_WM_ICON` is a concatenated sequence of `[width, height, pixel_0, ..., pixel_(w*h-1)]`.
pub(crate) fn select_largest_wm_icon_frame(words: &[u32]) -> Option<(u32, u32, &[u32])> {
    let mut best: Option<(u32, u32, &[u32])> = None;
    let mut idx = 0usize;
    while idx + 2 <= words.len() {
        let w = words[idx];
        let h = words[idx + 1];
        idx += 2;
        if w == 0 || h == 0 || w > MAX_WM_ICON_EDGE || h > MAX_WM_ICON_EDGE {
            break;
        }
        let count = usize::try_from(w)
            .ok()
            .and_then(|w| usize::try_from(h).ok().and_then(|h| w.checked_mul(h)))?;
        if idx.checked_add(count).is_none_or(|end| end > words.len()) {
            break;
        }
        let pixels = &words[idx..idx + count];
        idx += count;
        let area = u64::from(w) * u64::from(h);
        let best_area = best.map_or(0, |(bw, bh, _)| u64::from(bw) * u64::from(bh));
        if area > best_area {
            best = Some((w, h, pixels));
        }
    }
    best
}

fn desktop_entry_icon_name(app_id: &str, data_dirs: &[PathBuf]) -> Option<String> {
    let lower = app_id.to_ascii_lowercase();
    let mut names = vec![format!("{app_id}.desktop")];
    let lower_name = format!("{lower}.desktop");
    if lower_name != names[0] {
        names.push(lower_name);
    }

    for dir in data_dirs {
        let apps_dir = dir.join("applications");
        for file_name in &names {
            let desktop_file = apps_dir.join(file_name);
            if desktop_file.is_file()
                && let Ok(content) = std::fs::read_to_string(&desktop_file)
                && let Some(icon) = desktop_entry::parse_icon_name(&content)
            {
                return Some(icon);
            }
        }
    }
    None
}

/// Reads an application's icon PNG, preferring X11 `_NET_WM_ICON` when `x11_window` is available
/// and falling back to freedesktop `.desktop` / `hicolor` / `pixmaps` PNG lookup.
pub fn resolve_app_icon_png(app_id: &str, x11_window: Option<Window>) -> Option<Vec<u8>> {
    if let Some(window) = x11_window
        && let Some(png) = read_x11_window_icon_png(window)
    {
        return Some(png);
    }
    read_desktop_icon_png(app_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_largest_hicolor_icon_via_desktop_entry() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        std::fs::create_dir_all(share.join("applications")).unwrap();
        std::fs::write(
            share.join("applications/org.example.Editor.desktop"),
            "[Desktop Entry]\nName=Editor\nIcon=example-editor\n",
        )
        .unwrap();

        let small = share.join("icons/hicolor/48x48/apps/example-editor.png");
        let large = share.join("icons/hicolor/256x256/apps/example-editor.png");
        std::fs::create_dir_all(small.parent().unwrap()).unwrap();
        std::fs::create_dir_all(large.parent().unwrap()).unwrap();
        std::fs::write(&small, b"small").unwrap();
        std::fs::write(&large, b"large").unwrap();

        assert_eq!(find_icon_png("org.example.Editor", &[share]), Some(large));
    }

    #[test]
    fn falls_back_to_pixmaps_and_app_id_directly() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        let pixmap = share.join("pixmaps/alacritty.png");
        std::fs::create_dir_all(pixmap.parent().unwrap()).unwrap();
        std::fs::write(&pixmap, b"png").unwrap();

        assert_eq!(find_icon_png("alacritty", &[share]), Some(pixmap));
    }

    #[test]
    fn selects_largest_net_wm_icon_frame() {
        // Frame 1: 1x1; Frame 2: 2x2
        let words = vec![1, 1, 0xFFFF_0000, 2, 2, 1, 2, 3, 4];
        let (w, h, pixels) = select_largest_wm_icon_frame(&words).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(pixels, &[1, 2, 3, 4]);
    }

    #[test]
    fn ignores_truncated_net_wm_icon_frame() {
        let words = vec![2, 2, 1, 2]; // claims 4 pixels, only 2 present
        assert!(select_largest_wm_icon_frame(&words).is_none());
    }

    #[test]
    fn reads_icon_png_directly_from_desktop_file() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        let desktop = dir.path().join("custom.desktop");
        std::fs::write(
            &desktop,
            "[Desktop Entry]\nName=Custom\nStartupWMClass=CustomApp\nIcon=custom-app\n",
        )
        .unwrap();
        let icon = share.join("icons/hicolor/128x128/apps/custom-app.png");
        std::fs::create_dir_all(icon.parent().unwrap()).unwrap();
        std::fs::write(&icon, b"png-bytes").unwrap();

        assert_eq!(
            read_desktop_file_icon_png(&desktop, &[share]),
            Some(b"png-bytes".to_vec())
        );
    }
}
