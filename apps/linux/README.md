# CrossPaste Linux Shell Prototype (`apps/linux`)

Minimal native GTK4 (`gtk4-rs`) prototype for CrossPaste Desktop on Linux, wired directly to `crosspaste-ui-core`.

## Workspace & Dependency Boundary

- `apps/linux` (`crosspaste-linux`) is a member of the root Cargo workspace, while `default-members` stays `["crates/*"]` so root builds, tests, and cross-target lints do not require GTK system packages.
- Its **only** direct CrossPaste crate dependency is `crosspaste-ui-core` (enforced in CI via `apps/linux/scripts/check-deps.py`).
- All history snapshots flow from `crosspaste-ui-core` through a latest-value coalescing mailbox (`LatestValueMailbox`) onto the GLib main context, discarding queued updates when the view closes.

## Prerequisites (Linux)

Install GTK4 development headers and `pkg-config`:

- **Ubuntu / Debian**: `sudo apt-get install -y libgtk-4-dev pkg-config`
- **Fedora**: `sudo dnf install -y gtk4-devel pkgconf-pkg-config`
- **Arch Linux**: `sudo pacman -S gtk4 pkgconf`

## Build, Test & Run

```bash
# Verify dependency boundary
python3 apps/linux/scripts/check-deps.py

# Lint and unit-test the Linux shell
cargo clippy -p crosspaste-linux --all-targets -- -D warnings
cargo test -p crosspaste-linux

# Probe detected session capabilities (runs without a display server)
cargo run -p crosspaste-linux -- --probe-session

# Launch the GTK4 history window (debug build uses <repo>/.dev-data)
cargo run -p crosspaste-linux

# Launch minimized (starts service host without opening the window)
cargo run -p crosspaste-linux -- --minimize
```

## Controls

- `Tab` / `Shift+Tab`: cycle the 5 Search Window focus zones (`Search Input` → `Type Filter` → `Tag Bar` → `Settings` → `Paste List`)
- `←` / `→` (or `Ctrl+P` / `Ctrl+N`): move selection across the horizontal card strip
- `↑` / `↓`: move focus between the search input and card strip (or move type filter highlight when open)
- `↵` (`Enter`) / double-click / `QuickPasteView` keycaps: paste/copy selected item (`Shift`+click toggles ordered multi-selection; in manual Ctrl+V sessions, copying a multi-selection copies the first item and notifies instead of overwriting earlier items)
- Hold `Ctrl` / `Ctrl+1..9`: display `#1..#9` badges and quick-paste top-9 cards
- `Ctrl+Y`: open the full detail preview dialog for the selected item
- `Esc`: dismiss open popups/inline editors/detail dialog, or hide the Search Window and cancel active history subscriptions
- `Ctrl+Q`: quit CrossPaste cleanly (cancels subscriptions, shuts down `AppHost`, releases `app.lock`)

## System Tray & Desktop Launcher Entry

CrossPaste registers a Freedesktop StatusNotifierItem (SNI) tray icon with `MENU_ON_ACTIVATE = false`:

- **Left-click (`Activate`)**: toggles the search window (supported directly on KDE Plasma and SNI hosts that dispatch single-click `Activate`).
- **Right-click**: opens the full localized tray context menu (`Open Search Window`, `Devices`, `Settings`, `Extension`, `Shortcuts`, `About`, `Check for Updates`, `FAQ`, `Quit`).
- **GNOME AppIndicator note**: GNOME Shell's Ubuntu AppIndicator extension maps single left-click to opening the menu by design; on that host, double-click the tray icon (or select `Open Search Window` from the menu) to open the search window.

For sessions without a built-in system tray or global shortcut portal (such as GNOME on Wayland without extensions), install both the desktop entry and the application icon after placing `crosspaste-linux` on your `PATH`:

```bash
install -Dm644 apps/linux/data/com.crosspaste.desktop.desktop \
  ~/.local/share/applications/com.crosspaste.desktop.desktop
install -Dm644 apps/linux/data/icons/hicolor/512x512/apps/com.crosspaste.desktop.png \
  ~/.local/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png
```

## Linux Session Validation Checklist

Per `docs/rewrite/ui-architecture.md`, validate this prototype separately on **X11**, **GNOME on Wayland**, and **KDE Plasma on Wayland**:

1. **Session probe**: run `crosspaste-linux --probe-session` and confirm display server, desktop environment, and fallback modes are detected accurately.
2. **Lifecycle, minimized relaunch & single-instance lock**:
   - Start with `crosspaste-linux --minimize`, then launch via the desktop entry (or run `crosspaste-linux` again) and confirm the existing GTK process opens its window and attaches live history. Close (`Esc`) and reopen it via the launcher, then quit with `Ctrl+Q` and confirm `app.lock` is released.
   - Start the headless host (`cargo run -p crosspaste-app -- --headless`) first, then launch `crosspaste-linux` and confirm the `AlreadyRunning` diagnostic prints and exits cleanly.
3. **Window placement & launcher fallback**: confirm the normal GTK4 window opens, focuses the search box, and stays usable without layer-shell on X11 and GNOME Wayland.
4. **Search, coalescing & IME**: type in the search box (including CJK/IME composition) and verify `↑`/`↓`/`↵`/`Esc` work without breaking preedit, and that rapid updates keep selection stable by ID.
5. **Clipboard capture & manual-paste fallback**: confirm background capture works via Wayland `ext-data-control-v1`/`zwlr-data-control-v1` (KDE Plasma / wlroots) or X11 `XFixes` (X11 / GNOME XWayland), GNOME Wayland surfaces its XWayland limitation cleanly, and pressing `Enter` copies to the system clipboard for manual `Ctrl+V` paste.
