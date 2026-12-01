//! Wayland `org.freedesktop.portal.GlobalShortcuts` listener.
//!
//! Enables CrossPaste global hotkeys across native Wayland windows on compositors exposing the
//! Freedesktop GlobalShortcuts portal (KDE Plasma 6, Hyprland, GNOME 48+, etc.):
//! - Opens a portal session (`CreateSession`), checks existing bindings (`ListShortcuts`) so
//!   compositors do not re-prompt on every launch when bindings are already stored, and calls
//!   `BindShortcuts` for any missing CrossPaste actions with XDG Shortcuts Spec `preferred_trigger`
//!   hints (`CTRL+ALT+v`, `LOGO+SHIFT+c`, ...).
//! - Streams `org.freedesktop.portal.GlobalShortcuts.Activated` signals on a dedicated background
//!   thread and dispatches [`GlobalHotkeyTrigger`] into the same handler used by X11 `GrabKey`,
//!   honoring [`HotkeySuppression`] during synthetic paste injection.
//! - Degrades cleanly with no error dialog when the session compositor does not implement the
//!   GlobalShortcuts portal.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crosspaste_ui_core::{ShortcutAction, ShortcutBindingViewModel, ShortcutsSnapshot};
use futures_util::StreamExt;
use tokio::sync::Notify;
use zbus::MatchRule;
use zbus::message::Type as MessageType;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use crate::wayland_portal::{
    PORTAL_BUS_NAME, PORTAL_OBJECT_PATH, PORTAL_SESSION_IFACE, PortalError, PortalHandles,
    extract_string_result, portal_request,
};
use crate::x11_hotkeys::{GlobalHotkeyTrigger, HotkeySuppression};

pub const GLOBAL_SHORTCUTS_IFACE: &str = "org.freedesktop.portal.GlobalShortcuts";

const PORTAL_CALL_TIMEOUT: Duration = Duration::from_secs(10);
const BIND_TIMEOUT: Duration = Duration::from_secs(60);

/// All global shortcut actions exposed to `org.freedesktop.portal.GlobalShortcuts`
/// (excluding `ShortcutAction::Paste`, which is the system paste chord).
pub const PORTAL_SHORTCUT_ACTIONS: &[ShortcutAction] = &[
    ShortcutAction::ShowSearch,
    ShortcutAction::ShowMain,
    ShortcutAction::ShowPastePanel,
    ShortcutAction::HideWindow,
    ShortcutAction::PastePlainText,
    ShortcutAction::PastePrimaryType,
    ShortcutAction::PasteLocalLast,
    ShortcutAction::PasteRemoteLast,
    ShortcutAction::TogglePasteboardMonitoring,
    ShortcutAction::ToggleEncrypt,
];

/// Stable XDG portal shortcut ID for a CrossPaste [`ShortcutAction`].
pub const fn portal_shortcut_id(action: ShortcutAction) -> Option<&'static str> {
    match action {
        ShortcutAction::Paste => None,
        ShortcutAction::ShowSearch => Some("show_search"),
        ShortcutAction::ShowMain => Some("show_main"),
        ShortcutAction::ShowPastePanel => Some("show_paste_panel"),
        ShortcutAction::HideWindow => Some("hide_window"),
        ShortcutAction::PastePlainText => Some("paste_plain_text"),
        ShortcutAction::PastePrimaryType => Some("paste_primary_type"),
        ShortcutAction::PasteLocalLast => Some("paste_local_last"),
        ShortcutAction::PasteRemoteLast => Some("paste_remote_last"),
        ShortcutAction::TogglePasteboardMonitoring => Some("toggle_pasteboard_monitoring"),
        ShortcutAction::ToggleEncrypt => Some("toggle_encrypt"),
    }
}

/// Inverse of [`portal_shortcut_id`].
pub fn action_from_portal_shortcut_id(id: &str) -> Option<ShortcutAction> {
    match id {
        "show_search" => Some(ShortcutAction::ShowSearch),
        "show_main" => Some(ShortcutAction::ShowMain),
        "show_paste_panel" => Some(ShortcutAction::ShowPastePanel),
        "hide_window" => Some(ShortcutAction::HideWindow),
        "paste_plain_text" => Some(ShortcutAction::PastePlainText),
        "paste_primary_type" => Some(ShortcutAction::PastePrimaryType),
        "paste_local_last" => Some(ShortcutAction::PasteLocalLast),
        "paste_remote_last" => Some(ShortcutAction::PasteRemoteLast),
        "toggle_pasteboard_monitoring" => Some(ShortcutAction::TogglePasteboardMonitoring),
        "toggle_encrypt" => Some(ShortcutAction::ToggleEncrypt),
        _ => None,
    }
}

/// Human-readable description passed to `GlobalShortcuts.BindShortcuts`.
pub const fn portal_shortcut_description(action: ShortcutAction) -> &'static str {
    match action {
        ShortcutAction::Paste => "Paste",
        ShortcutAction::ShowSearch => "Show CrossPaste Search Window",
        ShortcutAction::ShowMain => "Show CrossPaste Main Window",
        ShortcutAction::ShowPastePanel => "Toggle CrossPaste Floating Paste Panel",
        ShortcutAction::HideWindow => "Hide CrossPaste Window",
        ShortcutAction::PastePlainText => "Paste Latest Item as Plain Text",
        ShortcutAction::PastePrimaryType => "Paste Primary Type Only",
        ShortcutAction::PasteLocalLast => "Paste Latest Local Item",
        ShortcutAction::PasteRemoteLast => "Paste Latest Remote Item",
        ShortcutAction::TogglePasteboardMonitoring => "Toggle Clipboard Monitoring",
        ShortcutAction::ToggleEncrypt => "Toggle Encrypted Sync",
    }
}

/// Formats a CrossPaste shortcut binding into the XDG Shortcuts Spec v1 trigger string
/// (e.g. `CTRL+ALT+v`, `LOGO+SHIFT+c`), returning `None` for empty/invalid/reserved bindings.
///
/// Per the XDG GlobalShortcuts specification:
/// - Modifiers use uppercase names: `CTRL`, `ALT`, `SHIFT`, `LOGO` (for Super/Meta).
/// - Keys use XKB keysym names (`a`..`z`, `0`..`9`, `F1`..`F12`, `Escape`, `space`, ...).
pub fn format_xdg_preferred_trigger(binding: &ShortcutBindingViewModel) -> Option<String> {
    if binding.action == ShortcutAction::Paste
        || binding.has_reserved_paste_conflict
        || binding.keys.is_empty()
    {
        return None;
    }

    let mut has_ctrl = false;
    let mut has_alt = false;
    let mut has_shift = false;
    let mut has_logo = false;
    let mut primary_key: Option<String> = None;

    for key in &binding.keys {
        if key.is_modifier {
            match key.label.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => has_ctrl = true,
                "alt" | "option" => has_alt = true,
                "shift" => has_shift = true,
                "super" | "meta" | "win" | "cmd" | "command" | "logo" => has_logo = true,
                _ => match key.code {
                    29 => has_ctrl = true,
                    56 => has_alt = true,
                    42 => has_shift = true,
                    3675 => has_logo = true,
                    _ => {}
                },
            }
        } else {
            let sym = xkb_keysym_name_for_key(key.code, &key.label)?;
            primary_key = Some(sym);
        }
    }

    let primary = primary_key?;
    let has_modifier = has_ctrl || has_alt || has_shift || has_logo;
    // Do not request bare non-function keys (such as bare Escape) globally.
    if !has_modifier && !primary.starts_with('F') {
        return None;
    }

    let mut parts: Vec<&str> = Vec::with_capacity(5);
    if has_ctrl {
        parts.push("CTRL");
    }
    if has_alt {
        parts.push("ALT");
    }
    if has_shift {
        parts.push("SHIFT");
    }
    if has_logo {
        parts.push("LOGO");
    }
    parts.push(&primary);
    Some(parts.join("+"))
}

fn xkb_keysym_name_for_key(vc_code: i32, label: &str) -> Option<String> {
    let fixed = match vc_code {
        1 => Some("Escape"),
        14 => Some("BackSpace"),
        15 => Some("Tab"),
        28 => Some("Return"),
        57 => Some("space"),
        12 => Some("minus"),
        13 => Some("equal"),
        26 => Some("bracketleft"),
        27 => Some("bracketright"),
        39 => Some("semicolon"),
        40 => Some("apostrophe"),
        41 => Some("grave"),
        43 => Some("backslash"),
        51 => Some("comma"),
        52 => Some("period"),
        53 => Some("slash"),
        59 => Some("F1"),
        60 => Some("F2"),
        61 => Some("F3"),
        62 => Some("F4"),
        63 => Some("F5"),
        64 => Some("F6"),
        65 => Some("F7"),
        66 => Some("F8"),
        67 => Some("F9"),
        68 => Some("F10"),
        87 => Some("F11"),
        88 => Some("F12"),
        3655 => Some("Home"),
        3657 => Some("Page_Up"),
        3663 => Some("End"),
        3665 => Some("Page_Down"),
        3666 => Some("Insert"),
        3667 => Some("Delete"),
        57416 => Some("Up"),
        57419 => Some("Left"),
        57421 => Some("Right"),
        57424 => Some("Down"),
        _ => None,
    };
    if let Some(name) = fixed {
        return Some(name.to_owned());
    }

    let trimmed = label.trim();
    if trimmed.len() == 1 {
        let ch = trimmed.chars().next()?;
        if ch.is_ascii_alphanumeric() {
            return Some(ch.to_ascii_lowercase().to_string());
        }
    }
    None
}

/// Prepared portal shortcut definition for `BindShortcuts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalShortcutSpec {
    pub id: &'static str,
    pub description: &'static str,
    pub preferred_trigger: Option<String>,
}

/// Builds the full list of portal shortcut specifications from a [`ShortcutsSnapshot`].
pub fn build_portal_shortcut_specs(snapshot: &ShortcutsSnapshot) -> Vec<PortalShortcutSpec> {
    PORTAL_SHORTCUT_ACTIONS
        .iter()
        .filter_map(|&action| {
            let id = portal_shortcut_id(action)?;
            let preferred_trigger = snapshot
                .bindings
                .iter()
                .find(|b| b.action == action)
                .and_then(format_xdg_preferred_trigger);
            Some(PortalShortcutSpec {
                id,
                description: portal_shortcut_description(action),
                preferred_trigger,
            })
        })
        .collect()
}

/// Background listener for Wayland `org.freedesktop.portal.GlobalShortcuts`.
pub struct WaylandGlobalShortcutsListener {
    stop_flag: Arc<AtomicBool>,
    stop_notify: Arc<Notify>,
    active: Arc<AtomicBool>,
    join_handle: Option<JoinHandle<()>>,
}

impl WaylandGlobalShortcutsListener {
    /// Spawns a background thread that attempts to bind and listen for Wayland GlobalShortcuts.
    ///
    /// Never blocks the caller: if the compositor does not implement the portal, the background
    /// task logs once and exits cleanly without disturbing the UI.
    pub fn start<F>(
        initial_snapshot: ShortcutsSnapshot,
        suppression: Arc<HotkeySuppression>,
        on_trigger: F,
    ) -> Self
    where
        F: Fn(GlobalHotkeyTrigger) + Send + Sync + 'static,
    {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_notify = Arc::new(Notify::new());
        let active = Arc::new(AtomicBool::new(false));

        let stop_flag_bg = stop_flag.clone();
        let stop_notify_bg = stop_notify.clone();
        let active_bg = active.clone();
        let specs = build_portal_shortcut_specs(&initial_snapshot);

        let join_handle = std::thread::Builder::new()
            .name("crosspaste-wayland-shortcuts".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    tracing::warn!("Failed to build tokio runtime for Wayland GlobalShortcuts");
                    return;
                };
                rt.block_on(run_global_shortcuts_loop(
                    specs,
                    suppression,
                    stop_flag_bg,
                    stop_notify_bg,
                    active_bg,
                    on_trigger,
                ));
            })
            .ok();

        Self {
            stop_flag,
            stop_notify,
            active,
            join_handle,
        }
    }

    /// Returns `true` once the GlobalShortcuts portal session is established and streaming events.
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Stops the background listener and closes the portal session.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        self.stop_notify.notify_waiters();
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WaylandGlobalShortcutsListener {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn run_global_shortcuts_loop<F>(
    specs: Vec<PortalShortcutSpec>,
    suppression: Arc<HotkeySuppression>,
    stop_flag: Arc<AtomicBool>,
    stop_notify: Arc<Notify>,
    active_flag: Arc<AtomicBool>,
    on_trigger: F,
) where
    F: Fn(GlobalHotkeyTrigger) + Send + Sync + 'static,
{
    let Ok(conn) = zbus::Connection::session().await else {
        tracing::debug!("Session D-Bus unavailable; skipping Wayland GlobalShortcuts portal");
        return;
    };
    let Some(unique_name) = conn.unique_name().map(|n| n.as_str().to_owned()) else {
        return;
    };

    let counter = AtomicU32::new(0);
    let next_token = || {
        let n = counter.fetch_add(1, Ordering::Relaxed) + 1;
        format!("crosspaste_gs_{n}")
    };

    let session_token = next_token();
    let create_req_token = next_token();
    let create_res = portal_request(
        &conn,
        &unique_name,
        &create_req_token,
        PORTAL_CALL_TIMEOUT,
        |req_token| {
            let conn = conn.clone();
            let session_token = session_token.clone();
            async move {
                let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                opts.insert("handle_token", Value::from(req_token.as_str()));
                opts.insert("session_handle_token", Value::from(session_token.as_str()));
                let reply = conn
                    .call_method(
                        Some(PORTAL_BUS_NAME),
                        PORTAL_OBJECT_PATH,
                        Some(GLOBAL_SHORTCUTS_IFACE),
                        "CreateSession",
                        &(opts,),
                    )
                    .await
                    .map_err(|e| {
                        PortalError::Unavailable(format!("GlobalShortcuts.CreateSession: {e}"))
                    })?;
                reply.body().deserialize::<OwnedObjectPath>().map_err(|e| {
                    PortalError::Unavailable(format!("GlobalShortcuts.CreateSession decode: {e}"))
                })
            }
        },
    )
    .await;

    let (code, results) = match create_res {
        Ok(res) => res,
        Err(err) => {
            tracing::info!(
                "Wayland GlobalShortcuts portal unavailable on this compositor ({err}); \
                 configure compositor shortcuts or use the tray/launcher"
            );
            return;
        }
    };
    if code != 0 {
        tracing::info!("Wayland GlobalShortcuts CreateSession refused ({code})");
        return;
    }

    let session_path = extract_string_result(&results, "session_handle")
        .unwrap_or_else(|| PortalHandles::session_path(&unique_name, &session_token));
    let Ok(session_obj) = ObjectPath::try_from(session_path.as_str()) else {
        return;
    };

    if stop_flag.load(Ordering::Acquire) {
        close_portal_session(&conn, &session_path).await;
        return;
    }

    // Check which shortcut IDs are already bound by the compositor before calling BindShortcuts.
    let mut existing_ids: HashSet<String> = HashSet::new();
    let list_req_token = next_token();
    if let Ok((0, list_results)) = portal_request(
        &conn,
        &unique_name,
        &list_req_token,
        PORTAL_CALL_TIMEOUT,
        |req_token| {
            let conn = conn.clone();
            let session_obj = session_obj.clone();
            async move {
                let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                opts.insert("handle_token", Value::from(req_token.as_str()));
                let reply = conn
                    .call_method(
                        Some(PORTAL_BUS_NAME),
                        PORTAL_OBJECT_PATH,
                        Some(GLOBAL_SHORTCUTS_IFACE),
                        "ListShortcuts",
                        &(session_obj, opts),
                    )
                    .await
                    .map_err(|e| {
                        PortalError::Unavailable(format!("GlobalShortcuts.ListShortcuts: {e}"))
                    })?;
                reply.body().deserialize::<OwnedObjectPath>().map_err(|e| {
                    PortalError::Unavailable(format!("GlobalShortcuts.ListShortcuts decode: {e}"))
                })
            }
        },
    )
    .await
        && let Some(val) = list_results.get("shortcuts")
        && let Ok(entries) = <Vec<(String, HashMap<String, OwnedValue>)>>::try_from(val.clone())
    {
        for (id, _) in entries {
            existing_ids.insert(id);
        }
    }

    let needs_bind = specs.iter().any(|s| !existing_ids.contains(s.id));
    if needs_bind && !stop_flag.load(Ordering::Acquire) {
        let bind_req_token = next_token();
        let bind_specs = specs.clone();
        match portal_request(
            &conn,
            &unique_name,
            &bind_req_token,
            BIND_TIMEOUT,
            |req_token| {
                let conn = conn.clone();
                let session_obj = session_obj.clone();
                async move {
                    let shortcuts_arg: Vec<(&str, HashMap<&str, Value<'_>>)> = bind_specs
                        .iter()
                        .map(|spec| {
                            let mut dict: HashMap<&str, Value<'_>> = HashMap::new();
                            dict.insert("description", Value::from(spec.description));
                            if let Some(ref trig) = spec.preferred_trigger {
                                dict.insert("preferred_trigger", Value::from(trig.as_str()));
                            }
                            (spec.id, dict)
                        })
                        .collect();
                    let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                    opts.insert("handle_token", Value::from(req_token.as_str()));
                    let reply = conn
                        .call_method(
                            Some(PORTAL_BUS_NAME),
                            PORTAL_OBJECT_PATH,
                            Some(GLOBAL_SHORTCUTS_IFACE),
                            "BindShortcuts",
                            &(session_obj, shortcuts_arg, "", opts),
                        )
                        .await
                        .map_err(|e| {
                            PortalError::Unavailable(format!("GlobalShortcuts.BindShortcuts: {e}"))
                        })?;
                    reply.body().deserialize::<OwnedObjectPath>().map_err(|e| {
                        PortalError::Unavailable(format!(
                            "GlobalShortcuts.BindShortcuts decode: {e}"
                        ))
                    })
                }
            },
        )
        .await
        {
            Ok((0, _)) => {
                tracing::info!("Wayland GlobalShortcuts bound successfully");
            }
            Ok((code, _)) => {
                tracing::info!("Wayland GlobalShortcuts BindShortcuts declined ({code})");
            }
            Err(err) => {
                tracing::warn!("Wayland GlobalShortcuts BindShortcuts failed ({err})");
            }
        }
    }

    if stop_flag.load(Ordering::Acquire) {
        close_portal_session(&conn, &session_path).await;
        return;
    }

    let Ok(rule) = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(GLOBAL_SHORTCUTS_IFACE)
        .and_then(|b| b.member("Activated"))
        .map(zbus::match_rule::Builder::build)
    else {
        close_portal_session(&conn, &session_path).await;
        return;
    };

    let Ok(mut stream) = zbus::MessageStream::for_match_rule(rule, &conn, None).await else {
        close_portal_session(&conn, &session_path).await;
        return;
    };

    active_flag.store(true, Ordering::Release);
    tracing::info!(session = %session_path, "Listening for Wayland GlobalShortcuts signals");

    loop {
        tokio::select! {
            _ = stop_notify.notified() => {
                break;
            }
            maybe_msg = stream.next() => {
                let Some(msg) = maybe_msg else {
                    break;
                };
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                let Ok(msg) = msg else {
                    continue;
                };
                let Ok((sig_session, shortcut_id, _timestamp, _opts)) =
                    msg.body().deserialize::<(OwnedObjectPath, String, u64, HashMap<String, OwnedValue>)>()
                else {
                    continue;
                };
                if sig_session.as_str() != session_path {
                    continue;
                }
                if suppression.is_suppressed() {
                    continue;
                }
                if let Some(action) = action_from_portal_shortcut_id(&shortcut_id) {
                    on_trigger(GlobalHotkeyTrigger {
                        action,
                        watched_release_keycodes: Vec::new(),
                    });
                }
            }
        }
    }

    active_flag.store(false, Ordering::Release);
    close_portal_session(&conn, &session_path).await;
}

async fn close_portal_session(conn: &zbus::Connection, session_path: &str) {
    if let Ok(obj) = ObjectPath::try_from(session_path) {
        let _ = conn
            .call_method(
                Some(PORTAL_BUS_NAME),
                obj,
                Some(PORTAL_SESSION_IFACE),
                "Close",
                &(),
            )
            .await;
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_ui_core::{ShortcutKeyViewModel, default_shortcuts_snapshot};

    use super::*;

    #[test]
    fn portal_shortcut_ids_round_trip_all_non_paste_actions() {
        assert_eq!(portal_shortcut_id(ShortcutAction::Paste), None);
        for &action in PORTAL_SHORTCUT_ACTIONS {
            let id = portal_shortcut_id(action).expect("id exists");
            assert_eq!(action_from_portal_shortcut_id(id), Some(action));
            assert!(!portal_shortcut_description(action).is_empty());
        }
        assert_eq!(action_from_portal_shortcut_id("unknown"), None);
    }

    #[test]
    fn formats_xdg_preferred_triggers_according_to_spec() {
        let key = |code, label: &str, is_modifier| ShortcutKeyViewModel {
            code,
            raw_code: 0,
            label: label.into(),
            is_modifier,
        };
        let ctrl_alt_v = ShortcutBindingViewModel {
            action: ShortcutAction::ShowSearch,
            keys: vec![
                key(29, "Ctrl", true),
                key(56, "Alt", true),
                key(47, "V", false),
            ],
            has_reserved_paste_conflict: false,
        };
        assert_eq!(
            format_xdg_preferred_trigger(&ctrl_alt_v).as_deref(),
            Some("CTRL+ALT+v")
        );

        let super_shift_space = ShortcutBindingViewModel {
            action: ShortcutAction::ShowPastePanel,
            keys: vec![
                key(3675, "Super", true),
                key(42, "Shift", true),
                key(57, "Space", false),
            ],
            has_reserved_paste_conflict: false,
        };
        assert_eq!(
            format_xdg_preferred_trigger(&super_shift_space).as_deref(),
            Some("SHIFT+LOGO+space")
        );

        // Bare Escape must be skipped globally.
        let bare_esc = ShortcutBindingViewModel {
            action: ShortcutAction::HideWindow,
            keys: vec![key(1, "Esc", false)],
            has_reserved_paste_conflict: false,
        };
        assert_eq!(format_xdg_preferred_trigger(&bare_esc), None);

        // Reserved paste conflict must be skipped.
        let mut conflicting = ctrl_alt_v;
        conflicting.has_reserved_paste_conflict = true;
        assert_eq!(format_xdg_preferred_trigger(&conflicting), None);
    }

    #[test]
    fn builds_portal_specs_for_all_ten_actions_from_defaults() {
        let snap = default_shortcuts_snapshot();
        let specs = build_portal_shortcut_specs(&snap);
        assert_eq!(specs.len(), PORTAL_SHORTCUT_ACTIONS.len());
        assert!(specs.iter().any(|s| s.id == "show_search"));
        assert!(specs.iter().all(|s| s.id != "paste"));
    }
}
