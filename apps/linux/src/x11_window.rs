//! Pure-Rust X11 active-pointer and bottom-docked window positioning helpers (`x11rb`).
//!
//! GTK4 intentionally dropped `gtk_window_move`, so on X11 sessions (Openbox, KWin X11, XFCE,
//! etc.) we locate the mapped `"CrossPaste Search"` window owned by this process and position it
//! at the bottom edge of the active monitor using X11 `ConfigureWindow` + EWMH
//! `_NET_MOVERESIZE_WINDOW`. Wayland sessions without global positioning skip this cleanly and
//! keep the normal-window fallback.

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt, EventMask, Window,
};
use x11rb::rust_connection::RustConnection;

use crate::layout_metrics::WindowBounds;

/// Returns the current global X11 pointer `(root_x, root_y)` if an X11 server is reachable.
pub fn query_x11_pointer_position() -> Option<(i32, i32)> {
    let (conn, screen_num) = RustConnection::connect(None).ok()?;
    let root = conn.setup().roots.get(screen_num)?.root;
    let reply = conn.query_pointer(root).ok()?.reply().ok()?;
    Some((i32::from(reply.root_x), i32::from(reply.root_y)))
}

/// Returns the active EWMH `_NET_WORKAREA` rectangle `(x, y, width, height)` in X11 device pixels
/// for the current desktop, if published by the window manager.
pub fn query_x11_workarea() -> Option<(i32, i32, i32, i32)> {
    let (conn, screen_num) = RustConnection::connect(None).ok()?;
    let root = conn.setup().roots.get(screen_num)?.root;

    let net_workarea = intern_atom(&conn, b"_NET_WORKAREA")?;
    let current_desktop = intern_atom(&conn, b"_NET_CURRENT_DESKTOP")
        .and_then(|atom| {
            conn.get_property(false, root, atom, AtomEnum::CARDINAL, 0, 1)
                .ok()?
                .reply()
                .ok()?
                .value32()?
                .next()
        })
        .unwrap_or(0) as usize;

    let reply = conn
        .get_property(false, root, net_workarea, AtomEnum::CARDINAL, 0, 64)
        .ok()?
        .reply()
        .ok()?;
    let values: Vec<u32> = reply.value32()?.collect();
    if values.len() < 4 {
        return None;
    }
    let base = if (current_desktop + 1) * 4 <= values.len() {
        current_desktop * 4
    } else {
        0
    };
    let x = values[base] as i32;
    let y = values[base + 1] as i32;
    let w = values[base + 2] as i32;
    let h = values[base + 3] as i32;
    (w > 0 && h > 0).then_some((x, y, w, h))
}

/// Moves and resizes the X11 window matching `title` and `pid` to `bounds` (in X11 device/physical
/// pixels).
///
/// Sends both `ConfigureWindow` and an EWMH `_NET_MOVERESIZE_WINDOW` client message so
/// reparenting window managers (such as Openbox, KWin X11, and Xfwm4) honor exact bottom-edge
/// placement. Returns `true` if a matching window was found and configured.
pub fn dock_x11_window(title: &str, pid: u32, bounds: WindowBounds) -> bool {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return false;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return false;
    };
    let root = screen.root;

    let net_wm_pid = intern_atom(&conn, b"_NET_WM_PID");
    let net_wm_name = intern_atom(&conn, b"_NET_WM_NAME");
    let utf8_string = intern_atom(&conn, b"UTF8_STRING");
    let net_moveresize = intern_atom(&conn, b"_NET_MOVERESIZE_WINDOW");

    let Some(win) = find_window_by_pid_and_title(
        &conn,
        root,
        pid,
        title,
        net_wm_pid,
        net_wm_name,
        utf8_string,
    ) else {
        return false;
    };

    let width = u32::try_from(bounds.width.max(1)).unwrap_or(1);
    let height = u32::try_from(bounds.height.max(1)).unwrap_or(1);

    let aux = ConfigureWindowAux::new()
        .x(bounds.x)
        .y(bounds.y)
        .width(width)
        .height(height);
    let _ = conn.configure_window(win, &aux);

    if let Some(moveresize_atom) = net_moveresize {
        // Gravity NorthWest (1) | X(1<<8) | Y(1<<9) | W(1<<10) | H(1<<11) | source=application(1<<12)
        let flags: u32 = 1 | (1 << 8) | (1 << 9) | (1 << 10) | (1 << 11) | (1 << 12);
        let msg = ClientMessageEvent::new(
            32,
            win,
            moveresize_atom,
            [flags, bounds.x as u32, bounds.y as u32, width, height],
        );
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = conn.send_event(false, root, mask, msg);
    }

    let _ = conn.flush();
    true
}

/// Toggles EWMH `_NET_WM_STATE_ABOVE` (always-on-top) on the X11 window matching `title` and `pid`.
///
/// Returns `true` when the request was sent to the window manager; returns `false` cleanly on
/// Wayland or when no matching X11 window is mapped yet.
pub fn set_x11_always_on_top(title: &str, pid: u32, always_on_top: bool) -> bool {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return false;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return false;
    };
    let root = screen.root;

    let net_wm_pid = intern_atom(&conn, b"_NET_WM_PID");
    let net_wm_name = intern_atom(&conn, b"_NET_WM_NAME");
    let utf8_string = intern_atom(&conn, b"UTF8_STRING");
    let Some(net_wm_state) = intern_atom(&conn, b"_NET_WM_STATE") else {
        return false;
    };
    let Some(net_wm_state_above) = intern_atom(&conn, b"_NET_WM_STATE_ABOVE") else {
        return false;
    };

    let Some(win) = find_window_by_pid_and_title(
        &conn,
        root,
        pid,
        title,
        net_wm_pid,
        net_wm_name,
        utf8_string,
    ) else {
        return false;
    };

    // EWMH _NET_WM_STATE action: 0 = _NET_WM_STATE_REMOVE, 1 = _NET_WM_STATE_ADD
    let action: u32 = if always_on_top { 1 } else { 0 };
    let msg = ClientMessageEvent::new(32, win, net_wm_state, [action, net_wm_state_above, 0, 1, 0]);
    let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
    let _ = conn.send_event(false, root, mask, msg);
    let _ = conn.flush();
    true
}

fn intern_atom(conn: &RustConnection, name: &[u8]) -> Option<u32> {
    conn.intern_atom(false, name)
        .ok()?
        .reply()
        .ok()
        .map(|r| r.atom)
        .filter(|&a| a != 0)
}

fn find_window_by_pid_and_title(
    conn: &RustConnection,
    root: Window,
    target_pid: u32,
    target_title: &str,
    net_wm_pid: Option<u32>,
    net_wm_name: Option<u32>,
    utf8_string: Option<u32>,
) -> Option<Window> {
    let mut stack = vec![root];
    let mut visited = 0usize;
    while let Some(win) = stack.pop() {
        visited += 1;
        if visited > 4096 {
            break;
        }
        let Some(tree) = conn.query_tree(win).ok().and_then(|c| c.reply().ok()) else {
            continue;
        };
        for &child in &tree.children {
            if window_matches(
                conn,
                child,
                target_pid,
                target_title,
                net_wm_pid,
                net_wm_name,
                utf8_string,
            ) {
                return Some(child);
            }
            stack.push(child);
        }
    }
    None
}

fn window_matches(
    conn: &RustConnection,
    win: Window,
    target_pid: u32,
    target_title: &str,
    net_wm_pid: Option<u32>,
    net_wm_name: Option<u32>,
    utf8_string: Option<u32>,
) -> bool {
    let title_ok =
        read_window_title(conn, win, net_wm_name, utf8_string).is_some_and(|t| t == target_title);
    if !title_ok {
        return false;
    }
    if let Some(pid_atom) = net_wm_pid
        && let Some(reply) = conn
            .get_property(false, win, pid_atom, AtomEnum::CARDINAL, 0, 1)
            .ok()
            .and_then(|c| c.reply().ok())
        && let Some(pid) = reply.value32().and_then(|mut it| it.next())
    {
        return pid == target_pid;
    }
    // Fallback if WM did not set _NET_WM_PID yet: title matched uniquely.
    true
}

fn read_window_title(
    conn: &RustConnection,
    win: Window,
    net_wm_name: Option<u32>,
    utf8_string: Option<u32>,
) -> Option<String> {
    if let (Some(name_atom), Some(utf8_atom)) = (net_wm_name, utf8_string)
        && let Some(reply) = conn
            .get_property(false, win, name_atom, utf8_atom, 0, 256)
            .ok()
            .and_then(|c| c.reply().ok())
        && !reply.value.is_empty()
        && let Ok(s) = String::from_utf8(reply.value)
    {
        return Some(s);
    }
    if let Some(reply) = conn
        .get_property(false, win, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 256)
        .ok()
        .and_then(|c| c.reply().ok())
        && !reply.value.is_empty()
    {
        return Some(String::from_utf8_lossy(&reply.value).into_owned());
    }
    None
}
