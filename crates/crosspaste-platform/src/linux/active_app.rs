//! Linux active application resolution across X11, Hyprland IPC, Sway IPC, and XWayland.
//!
//! Ported from Kotlin `LinuxActiveAppResolver.kt`, `HyprlandActiveAppResolver.kt`, and
//! `SwayActiveAppResolver.kt`.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use tracing::{debug, info, warn};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, InputFocus, Window};
use x11rb::rust_connection::RustConnection;

const IPC_IO_TIMEOUT: Duration = Duration::from_millis(500);
const HYPRLAND_MAX_REPLY_BYTES: usize = 1024 * 1024;
const SWAY_MAX_REPLY_BYTES: usize = 16 * 1024 * 1024;
const SWAY_IPC_MAGIC: &[u8; 6] = b"i3-ipc";
const SWAY_GET_TREE: u32 = 4;

/// The focused Linux application resolved for a clipboard change.
///
/// `x11_window` is `Some` only when resolved through X11 (`_NET_ACTIVE_WINDOW`), allowing
/// `_NET_WM_ICON` extraction; Wayland-resolved apps fall back to freedesktop desktop-entry
/// icon lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxActiveApp {
    pub app_name: String,
    pub x11_window: Option<Window>,
}

/// Returns whether the environment indicates a Wayland session (matching Kotlin
/// `LinuxActiveAppResolver.isWaylandSession`).
pub fn is_wayland_session<F>(get_env: F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(session_type) = get_env("XDG_SESSION_TYPE")
        && session_type.trim().eq_ignore_ascii_case("wayland")
    {
        return true;
    }
    get_env("WAYLAND_DISPLAY").is_some_and(|v| !v.trim().is_empty())
}

/// Strategy for querying the currently focused Linux application.
#[derive(Debug, Clone)]
pub enum ActiveAppResolver {
    Hyprland { socket_path: PathBuf },
    Sway { socket_path: PathBuf },
    X11 { guard_against_stale_focus: bool },
}

impl ActiveAppResolver {
    /// Selects the best resolver for the current process environment.
    pub fn detect_current() -> Self {
        Self::detect(|key| std::env::var(key).ok())
    }

    /// Deterministic resolver selection from an injected environment lookup.
    pub fn detect<F>(get_env: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        if !is_wayland_session(&get_env) {
            info!("Active app resolver: X11 (X11 session)");
            return Self::X11 {
                guard_against_stale_focus: false,
            };
        }
        if let Some(socket_path) = detect_hyprland_socket(&get_env) {
            info!("Active app resolver: Hyprland IPC");
            return Self::Hyprland { socket_path };
        }
        if let Some(socket_path) = detect_sway_socket(&get_env) {
            info!("Active app resolver: Sway IPC");
            return Self::Sway { socket_path };
        }
        info!(
            "Active app resolver: X11 via XWayland (focus-guarded); \
             native Wayland windows cannot be identified on this compositor"
        );
        Self::X11 {
            guard_against_stale_focus: true,
        }
    }

    /// Queries the currently focused application, returning `None` if unavailable or withdrawn.
    pub fn get_active_app(&self) -> Option<LinuxActiveApp> {
        match self {
            Self::Hyprland { socket_path } => query_hyprland_active_app(socket_path),
            Self::Sway { socket_path } => query_sway_active_app(socket_path),
            Self::X11 {
                guard_against_stale_focus,
            } => query_x11_active_app(*guard_against_stale_focus),
        }
    }
}

fn detect_hyprland_socket<F>(get_env: &F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    let sig = get_env("HYPRLAND_INSTANCE_SIGNATURE")?;
    if sig.trim().is_empty() {
        return None;
    }
    let mut candidates = Vec::new();
    if let Some(runtime_dir) = get_env("XDG_RUNTIME_DIR")
        && !runtime_dir.trim().is_empty()
    {
        candidates.push(PathBuf::from(format!(
            "{runtime_dir}/hypr/{sig}/.socket.sock"
        )));
    }
    candidates.push(PathBuf::from(format!("/tmp/hypr/{sig}/.socket.sock")));
    candidates.into_iter().find(|p| p.exists())
}

fn detect_sway_socket<F>(get_env: &F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    let raw = get_env("SWAYSOCK")?;
    if raw.trim().is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    path.exists().then_some(path)
}

fn query_hyprland_active_app(socket_path: &Path) -> Option<LinuxActiveApp> {
    let mut stream = UnixStream::connect(socket_path)
        .inspect_err(|e| warn!("Failed to connect to Hyprland IPC socket: {e}"))
        .ok()?;
    let _ = stream.set_read_timeout(Some(IPC_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IPC_IO_TIMEOUT));
    stream.write_all(b"j/activewindow").ok()?;
    let mut buf = Vec::new();
    let _ = stream
        .take(HYPRLAND_MAX_REPLY_BYTES as u64)
        .read_to_end(&mut buf);
    let reply = String::from_utf8(buf).ok()?;
    let app_name = parse_hyprland_active_window_class(&reply)?;
    Some(LinuxActiveApp {
        app_name,
        x11_window: None,
    })
}

/// Extracts the `"class"` field from a Hyprland `j/activewindow` JSON reply.
pub fn parse_hyprland_active_window_class(reply: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(reply).ok()?;
    let class = parsed.get("class")?.as_str()?.trim();
    if class.is_empty() {
        None
    } else {
        Some(class.to_owned())
    }
}

fn query_sway_active_app(socket_path: &Path) -> Option<LinuxActiveApp> {
    let mut stream = UnixStream::connect(socket_path)
        .inspect_err(|e| warn!("Failed to connect to Sway IPC socket: {e}"))
        .ok()?;
    let _ = stream.set_read_timeout(Some(IPC_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IPC_IO_TIMEOUT));

    let mut req = [0u8; 14];
    req[..6].copy_from_slice(SWAY_IPC_MAGIC);
    req[6..10].copy_from_slice(&0u32.to_le_bytes());
    req[10..14].copy_from_slice(&SWAY_GET_TREE.to_le_bytes());
    stream.write_all(&req).ok()?;

    let mut header = [0u8; 14];
    stream.read_exact(&mut header).ok()?;
    if &header[..6] != SWAY_IPC_MAGIC {
        warn!("Sway IPC reply has invalid magic");
        return None;
    }
    let len = u32::from_le_bytes([header[6], header[7], header[8], header[9]]) as usize;
    if len == 0 || len > SWAY_MAX_REPLY_BYTES {
        warn!("Sway IPC reply has implausible length {len}");
        return None;
    }

    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).ok()?;
    let tree_json = String::from_utf8(payload).ok()?;
    let app_name = parse_sway_focused_app_name(&tree_json)?;
    Some(LinuxActiveApp {
        app_name,
        x11_window: None,
    })
}

/// Finds the `focused: true` node in a Sway `GET_TREE` JSON reply and returns its `app_id` or
/// `window_properties.class`.
pub fn parse_sway_focused_app_name(tree_json: &str) -> Option<String> {
    let root: Value = serde_json::from_str(tree_json).ok()?;
    let node = find_sway_focused_node(&root)?;
    if let Some(app_id) = node.get("app_id").and_then(Value::as_str) {
        let trimmed = app_id.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Some(class) = node
        .get("window_properties")
        .and_then(|props| props.get("class"))
        .and_then(Value::as_str)
    {
        let trimmed = class.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    None
}

fn find_sway_focused_node(node: &Value) -> Option<&Value> {
    if node.get("focused").and_then(Value::as_bool) == Some(true) {
        return Some(node);
    }
    for key in ["nodes", "floating_nodes"] {
        if let Some(children) = node.get(key).and_then(Value::as_array) {
            for child in children {
                if let Some(found) = find_sway_focused_node(child) {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn query_x11_active_app(guard_against_stale_focus: bool) -> Option<LinuxActiveApp> {
    let (conn, screen_num) = RustConnection::connect(None).ok()?;
    if guard_against_stale_focus {
        let focus = conn.get_input_focus().ok()?.reply().ok()?;
        let none_win: Window = InputFocus::NONE.into();
        let pointer_root: Window = InputFocus::POINTER_ROOT.into();
        if focus.focus == none_win || focus.focus == pointer_root {
            debug!("X input focus withdrawn (Wayland window focused), no source");
            return None;
        }
    }

    let root = conn.setup().roots.get(screen_num)?.root;
    let active_atom = conn
        .intern_atom(false, b"_NET_ACTIVE_WINDOW")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let active_reply = conn
        .get_property(false, root, active_atom, AtomEnum::WINDOW, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    let window = active_reply.value32()?.next()?;
    if window == 0 {
        return None;
    }

    let wm_class_reply = conn
        .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 1024)
        .ok()?
        .reply()
        .ok()?;
    let app_name = parse_wm_class(&wm_class_reply.value)?;
    Some(LinuxActiveApp {
        app_name,
        x11_window: Some(window),
    })
}

/// Parses an X11 `WM_CLASS` property (`<instance>\0<class>\0`), returning `<class>` (falling back
/// to `<instance>` if `<class>` is absent or empty).
pub fn parse_wm_class(bytes: &[u8]) -> Option<String> {
    let mut parts = bytes.split(|&b| b == 0);
    let instance = parts
        .next()
        .map(|s| String::from_utf8_lossy(s).trim().to_owned())
        .filter(|s| !s.is_empty());
    let class = parts
        .next()
        .map(|s| String::from_utf8_lossy(s).trim().to_owned())
        .filter(|s| !s.is_empty());
    class.or(instance)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_wayland_session_from_env() {
        assert!(is_wayland_session(|k| match k {
            "XDG_SESSION_TYPE" => Some("wayland".into()),
            _ => None,
        }));
        assert!(is_wayland_session(|k| match k {
            "WAYLAND_DISPLAY" => Some("wayland-0".into()),
            _ => None,
        }));
        assert!(!is_wayland_session(|k| match k {
            "XDG_SESSION_TYPE" => Some("x11".into()),
            "DISPLAY" => Some(":0".into()),
            _ => None,
        }));
    }

    #[test]
    fn parses_hyprland_active_window_reply() {
        assert_eq!(
            parse_hyprland_active_window_class(r#"{"class":"firefox","title":"Docs"}"#).as_deref(),
            Some("firefox")
        );
        assert_eq!(parse_hyprland_active_window_class("{}"), None);
        assert_eq!(parse_hyprland_active_window_class("Invalid"), None);
    }

    #[test]
    fn parses_sway_tree_for_native_and_xwayland_nodes() {
        let native = r#"{
            "focused": false,
            "nodes": [
                { "focused": true, "app_id": "Alacritty" }
            ]
        }"#;
        assert_eq!(
            parse_sway_focused_app_name(native).as_deref(),
            Some("Alacritty")
        );

        let xwayland = r#"{
            "focused": false,
            "floating_nodes": [
                { "focused": true, "app_id": null, "window_properties": { "class": "Code" } }
            ]
        }"#;
        assert_eq!(
            parse_sway_focused_app_name(xwayland).as_deref(),
            Some("Code")
        );
    }

    #[test]
    fn parses_x11_wm_class() {
        assert_eq!(
            parse_wm_class(b"navigator\0Firefox\0").as_deref(),
            Some("Firefox")
        );
        assert_eq!(parse_wm_class(b"xterm\0\0").as_deref(), Some("xterm"));
        assert_eq!(parse_wm_class(b""), None);
    }
}
