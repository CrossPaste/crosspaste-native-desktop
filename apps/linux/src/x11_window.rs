//! Pure-Rust X11 active-pointer and bottom-docked window positioning helpers (`x11rb`).
//!
//! GTK4 intentionally dropped `gtk_window_move`, so on X11 sessions (Openbox, KWin X11, XFCE,
//! etc.) we locate the mapped `"CrossPaste Search"` window owned by this process and position it
//! at the bottom edge of the active monitor using X11 `ConfigureWindow` + EWMH
//! `_NET_MOVERESIZE_WINDOW`. Wayland sessions without global positioning skip this cleanly and
//! keep the normal-window fallback.

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt, EventMask, PropMode,
    StackMode, Window,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as WrapperConnectionExt;

use crate::layout_metrics::WindowBounds;
use crate::paste_panel_model::{StackedWindow, is_fullscreen_on_top};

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

/// Queries the current root-space geometry `(x, y, width, height)` in X11 device pixels for the
/// mapped window owned by `pid` with `title`.
pub fn query_x11_window_bounds(title: &str, pid: u32) -> Option<WindowBounds> {
    let (conn, screen_num) = RustConnection::connect(None).ok()?;
    let root = conn.setup().roots.get(screen_num)?.root;

    let net_wm_pid = intern_atom(&conn, b"_NET_WM_PID");
    let net_wm_name = intern_atom(&conn, b"_NET_WM_NAME");
    let utf8_string = intern_atom(&conn, b"UTF8_STRING");
    let win = find_window_by_pid_and_title(
        &conn,
        root,
        pid,
        title,
        net_wm_pid,
        net_wm_name,
        utf8_string,
    )?;
    query_window_root_bounds(&conn, root, win)
}

/// Applies ICCCM "No Input" hints (`WM_HINTS.input = 0`, removing `WM_TAKE_FOCUS` from
/// `WM_PROTOCOLS`), `_NET_WM_WINDOW_TYPE_UTILITY`, and initial `_NET_WM_STATE` properties on an
/// unmapped (realized) X11 window BEFORE it is mapped so window managers like Openbox and KWin
/// never transfer keyboard focus away from the target application.
pub fn prepare_x11_non_activating_window(title: &str, pid: u32, bounds: WindowBounds) -> bool {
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

    apply_non_activating_hints(&conn, win);

    if let Some(win_type_atom) = intern_atom(&conn, b"_NET_WM_WINDOW_TYPE")
        && let Some(utility) = intern_atom(&conn, b"_NET_WM_WINDOW_TYPE_UTILITY")
    {
        let _ = conn.change_property32(
            PropMode::REPLACE,
            win,
            win_type_atom,
            AtomEnum::ATOM,
            &[utility],
        );
    }

    if let Some(net_wm_state) = intern_atom(&conn, b"_NET_WM_STATE") {
        let mut states = Vec::with_capacity(3);
        if let Some(a) = intern_atom(&conn, b"_NET_WM_STATE_ABOVE") {
            states.push(a);
        }
        if let Some(a) = intern_atom(&conn, b"_NET_WM_STATE_SKIP_TASKBAR") {
            states.push(a);
        }
        if let Some(a) = intern_atom(&conn, b"_NET_WM_STATE_SKIP_PAGER") {
            states.push(a);
        }
        if !states.is_empty() {
            let _ = conn.change_property32(
                PropMode::REPLACE,
                win,
                net_wm_state,
                AtomEnum::ATOM,
                &states,
            );
        }
    }

    let width = u32::try_from(bounds.width.max(1)).unwrap_or(1);
    let height = u32::try_from(bounds.height.max(1)).unwrap_or(1);
    let aux = ConfigureWindowAux::new()
        .x(bounds.x)
        .y(bounds.y)
        .width(width)
        .height(height);
    let _ = conn.configure_window(win, &aux);
    let _ = conn.flush();
    true
}

/// Positions a floating utility window on X11, sets `_NET_WM_STATE_ABOVE` / `SKIP_TASKBAR` /
/// `SKIP_PAGER`, and when `non_activating` is `true`, enforces the ICCCM No-Input model
/// (`WM_HINTS.input = 0` and no `WM_TAKE_FOCUS`) so clicking the button or Quick Paste Panel
/// never steals focus from the target app.
pub fn configure_x11_floating_window(
    title: &str,
    pid: u32,
    bounds: WindowBounds,
    non_activating: bool,
) -> bool {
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

    if non_activating {
        apply_non_activating_hints(&conn, win);
    }

    if let Some(net_wm_state) = intern_atom(&conn, b"_NET_WM_STATE") {
        let above = intern_atom(&conn, b"_NET_WM_STATE_ABOVE").unwrap_or(0);
        let skip_taskbar = intern_atom(&conn, b"_NET_WM_STATE_SKIP_TASKBAR").unwrap_or(0);
        let skip_pager = intern_atom(&conn, b"_NET_WM_STATE_SKIP_PAGER").unwrap_or(0);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        if above != 0 || skip_taskbar != 0 {
            let msg =
                ClientMessageEvent::new(32, win, net_wm_state, [1, above, skip_taskbar, 1, 0]);
            let _ = conn.send_event(false, root, mask, msg);
        }
        if skip_pager != 0 {
            let msg = ClientMessageEvent::new(32, win, net_wm_state, [1, skip_pager, 0, 1, 0]);
            let _ = conn.send_event(false, root, mask, msg);
        }
    }

    let width = u32::try_from(bounds.width.max(1)).unwrap_or(1);
    let height = u32::try_from(bounds.height.max(1)).unwrap_or(1);
    let aux = ConfigureWindowAux::new()
        .x(bounds.x)
        .y(bounds.y)
        .width(width)
        .height(height)
        .stack_mode(StackMode::ABOVE);
    let _ = conn.configure_window(win, &aux);

    if let Some(moveresize_atom) = intern_atom(&conn, b"_NET_MOVERESIZE_WINDOW") {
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

/// Raises (and optionally activates) the X11 window matching `title` and `pid`.
pub fn raise_x11_window(title: &str, pid: u32, activate: bool) -> bool {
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

    let _ = conn.configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
    if activate && let Some(net_active) = intern_atom(&conn, b"_NET_ACTIVE_WINDOW") {
        // Source indication 2 (pager) avoids WM focus-stealing suppression when user clicks
        // the Search Window modal barrier or right-clicks the floating button.
        let msg = ClientMessageEvent::new(32, win, net_active, [2, 0, 0, 0, 0]);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = conn.send_event(false, root, mask, msg);
    }
    let _ = conn.flush();
    true
}

/// Returns `true` when another application's fullscreen window covers `target_bounds` (in X11
/// device pixels) on the current desktop, matching Kotlin `X11Api.isFullscreenOver`.
pub fn is_x11_fullscreen_over(target_bounds: WindowBounds, own_pid: u32) -> bool {
    const ALL_DESKTOPS: u32 = 0xFFFF_FFFF;

    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return false;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return false;
    };
    let root = screen.root;

    let Some(client_list_stacking) = intern_atom(&conn, b"_NET_CLIENT_LIST_STACKING") else {
        return false;
    };
    let Some(stacking_reply) = conn
        .get_property(false, root, client_list_stacking, AtomEnum::WINDOW, 0, 512)
        .ok()
        .and_then(|c| c.reply().ok())
    else {
        return false;
    };
    let Some(stacking_iter) = stacking_reply.value32() else {
        return false;
    };
    let stacking: Vec<Window> = stacking_iter.collect();
    if stacking.is_empty() {
        return false;
    }

    let current_desktop = intern_atom(&conn, b"_NET_CURRENT_DESKTOP").and_then(|atom| {
        conn.get_property(false, root, atom, AtomEnum::CARDINAL, 0, 1)
            .ok()?
            .reply()
            .ok()?
            .value32()?
            .next()
    });
    let net_wm_desktop = intern_atom(&conn, b"_NET_WM_DESKTOP");
    let net_wm_state = intern_atom(&conn, b"_NET_WM_STATE");
    let net_wm_state_hidden = intern_atom(&conn, b"_NET_WM_STATE_HIDDEN");
    let net_wm_state_fullscreen = intern_atom(&conn, b"_NET_WM_STATE_FULLSCREEN");
    let net_wm_state_above = intern_atom(&conn, b"_NET_WM_STATE_ABOVE");
    let net_wm_window_type = intern_atom(&conn, b"_NET_WM_WINDOW_TYPE");
    let type_desktop = intern_atom(&conn, b"_NET_WM_WINDOW_TYPE_DESKTOP");
    let type_dock = intern_atom(&conn, b"_NET_WM_WINDOW_TYPE_DOCK");
    let net_wm_pid = intern_atom(&conn, b"_NET_WM_PID");

    let mut windows = Vec::new();
    // _NET_CLIENT_LIST_STACKING runs bottom-to-top; walk front-to-back.
    for &win in stacking.iter().rev() {
        if let Some(pid_atom) = net_wm_pid
            && let Some(pid) = read_u32_prop(&conn, win, pid_atom, AtomEnum::CARDINAL)
            && pid == own_pid
        {
            continue;
        }
        if let (Some(desk_atom), Some(cur_desk)) = (net_wm_desktop, current_desktop)
            && let Some(win_desk) = read_u32_prop(&conn, win, desk_atom, AtomEnum::CARDINAL)
            && win_desk != ALL_DESKTOPS
            && win_desk != cur_desk
        {
            continue;
        }
        let states = net_wm_state
            .map(|a| read_u32_list(&conn, win, a, AtomEnum::ATOM))
            .unwrap_or_default();
        if net_wm_state_hidden.is_some_and(|a| states.contains(&a)) {
            continue;
        }
        let types = net_wm_window_type
            .map(|a| read_u32_list(&conn, win, a, AtomEnum::ATOM))
            .unwrap_or_default();
        if type_desktop.is_some_and(|a| types.contains(&a))
            || type_dock.is_some_and(|a| types.contains(&a))
        {
            continue;
        }
        let Some(bounds) = query_window_root_bounds(&conn, root, win) else {
            continue;
        };
        if !bounds_intersect(bounds, target_bounds) {
            continue;
        }
        let is_transient = read_u32_prop(
            &conn,
            win,
            AtomEnum::WM_TRANSIENT_FOR.into(),
            AtomEnum::WINDOW,
        )
        .is_some_and(|w| w != 0);
        let is_fullscreen = net_wm_state_fullscreen.is_some_and(|a| states.contains(&a));
        let is_above = net_wm_state_above.is_some_and(|a| states.contains(&a));
        windows.push(StackedWindow {
            fullscreen: is_fullscreen,
            ordinary: !is_transient && !is_above,
        });
    }

    is_fullscreen_on_top(&windows)
}

fn apply_non_activating_hints(conn: &RustConnection, win: Window) {
    // 1. ICCCM WM_HINTS: InputHint flag (bit 0) = 1, input = False (0).
    let mut hints = [0u32; 9];
    if let Some(existing) = conn
        .get_property(false, win, AtomEnum::WM_HINTS, AtomEnum::WM_HINTS, 0, 9)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().map(|it| it.collect::<Vec<u32>>()))
    {
        for (dst, src) in hints.iter_mut().zip(existing.iter()) {
            *dst = *src;
        }
    }
    hints[0] |= 1; // InputHint flag
    hints[1] = 0; // input = False
    let _ = conn.change_property32(
        PropMode::REPLACE,
        win,
        AtomEnum::WM_HINTS,
        AtomEnum::WM_HINTS,
        &hints,
    );

    // 2. Remove WM_TAKE_FOCUS from WM_PROTOCOLS so the window uses ICCCM "No Input" mode
    //    instead of "Globally Active" (which still lets WMs focus-switch on MapWindow).
    if let (Some(wm_protocols), Some(wm_take_focus)) = (
        intern_atom(conn, b"WM_PROTOCOLS"),
        intern_atom(conn, b"WM_TAKE_FOCUS"),
    ) {
        let protocols = read_u32_list(conn, win, wm_protocols, AtomEnum::ATOM);
        if protocols.contains(&wm_take_focus) {
            let filtered: Vec<u32> = protocols
                .into_iter()
                .filter(|&a| a != wm_take_focus)
                .collect();
            let _ = conn.change_property32(
                PropMode::REPLACE,
                win,
                wm_protocols,
                AtomEnum::ATOM,
                &filtered,
            );
        }
    }
}

fn query_window_root_bounds(
    conn: &RustConnection,
    root: Window,
    win: Window,
) -> Option<WindowBounds> {
    let geom = conn.get_geometry(win).ok()?.reply().ok()?;
    let translated = conn
        .translate_coordinates(win, root, 0, 0)
        .ok()?
        .reply()
        .ok()?;
    let width = i32::from(geom.width);
    let height = i32::from(geom.height);
    (width > 0 && height > 0).then_some(WindowBounds {
        x: i32::from(translated.dst_x),
        y: i32::from(translated.dst_y),
        width,
        height,
    })
}

fn bounds_intersect(a: WindowBounds, b: WindowBounds) -> bool {
    a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
}

fn read_u32_prop(
    conn: &RustConnection,
    win: Window,
    atom: u32,
    prop_type: AtomEnum,
) -> Option<u32> {
    conn.get_property(false, win, atom, prop_type, 0, 1)
        .ok()?
        .reply()
        .ok()?
        .value32()?
        .next()
}

fn read_u32_list(conn: &RustConnection, win: Window, atom: u32, prop_type: AtomEnum) -> Vec<u32> {
    conn.get_property(false, win, atom, prop_type, 0, 32)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().map(|it| it.collect()))
        .unwrap_or_default()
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
