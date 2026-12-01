//! Wayland `org.freedesktop.portal.RemoteDesktop` keyboard injection client.
//!
//! 1:1 port of Kotlin `com.crosspaste.platform.linux.api.RemoteDesktopPortal` / `PortalHandles`:
//! - The RemoteDesktop portal is the only standard mechanism that can deliver synthetic paste
//!   keystrokes into native Wayland windows (XTest stops at the XWayland boundary).
//! - Requests a persistent keyboard session (`types = 1`, `persist_mode = 2`) and persists the
//!   single-use `restore_token` in `AppConfig.linuxRemoteDesktopRestoreToken` so subsequent
//!   sessions — including across app restarts — skip the desktop permission dialog.
//! - Failure semantics match Kotlin 1:1:
//!   - User denial (`Start` response != 0): drops any spent restore token and stops prompting for
//!     the remainder of the process (`given_up = true`).
//!   - Timeout waiting for a Request response: calls `org.freedesktop.portal.Request.Close` to
//!     dismiss the system dialog and allows the next paste attempt to retry.
//!   - Failure while a restore token was supplied: clears the token so the next paste starts clean.
//!   - Failure without a restore token (portal absent / broken): marks `given_up = true`.
//!   - Any failure resolves to `false` so `PasteActionController` degrades cleanly to manual paste.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use zbus::MatchRule;
use zbus::message::Type as MessageType;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

/// Freedesktop xdg-desktop-portal bus name.
pub const PORTAL_BUS_NAME: &str = "org.freedesktop.portal.Desktop";
/// Freedesktop xdg-desktop-portal object path.
pub const PORTAL_OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
/// RemoteDesktop portal D-Bus interface.
pub const REMOTE_DESKTOP_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";
/// Portal Request D-Bus interface.
pub const PORTAL_REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
/// Portal Session D-Bus interface.
pub const PORTAL_SESSION_IFACE: &str = "org.freedesktop.portal.Session";

/// Bitmask value `1` = keyboard device in `RemoteDesktop.SelectDevices`.
const KEYBOARD_DEVICE: u32 = 1;
/// `persist_mode = 2` = persist until explicitly revoked by the user.
const PERSIST_UNTIL_REVOKED: u32 = 2;
/// `NotifyKeyboardKeycode` state for key press.
const KEY_PRESSED: u32 = 1;
/// `NotifyKeyboardKeycode` state for key release.
const KEY_RELEASED: u32 = 0;

/// Hold duration between pressing and releasing a chord (matches Kotlin `KEY_HOLD = 100ms`).
pub const PORTAL_KEY_HOLD: Duration = Duration::from_millis(100);
/// Delay after hiding CrossPaste's own window so the compositor hands focus back to the user's app
/// before sending the portal keystroke (matches Kotlin `LinuxAppWindowManager.FOCUS_RETURN_DELAY`).
pub const WAYLAND_FOCUS_RETURN_DELAY: Duration = Duration::from_millis(150);
const CREATE_TIMEOUT: Duration = Duration::from_secs(10);
/// `Start` may wait on a desktop consent dialog the user needs time to read.
const START_TIMEOUT: Duration = Duration::from_secs(60);

/// Pure path and keycode helpers matching Kotlin `PortalHandles`.
pub struct PortalHandles;

impl PortalHandles {
    /// Formats a D-Bus unique name (`:1.42`) as embedded in portal Request/Session paths (`1_42`).
    pub fn sender(unique_name: &str) -> String {
        unique_name.trim_start_matches(':').replace('.', "_")
    }

    /// Expected `org.freedesktop.portal.Request` object path for `unique_name` + `token`.
    pub fn request_path(unique_name: &str, token: &str) -> String {
        format!(
            "{PORTAL_OBJECT_PATH}/request/{}/{}",
            Self::sender(unique_name),
            token
        )
    }

    /// Expected `org.freedesktop.portal.Session` object path for `unique_name` + `token`.
    pub fn session_path(unique_name: &str, token: &str) -> String {
        format!(
            "{PORTAL_OBJECT_PATH}/session/{}/{}",
            Self::sender(unique_name),
            token
        )
    }

    /// Converts an X11 keycode (`evdev + 8`) to the Linux kernel evdev keycode expected by
    /// `RemoteDesktop.NotifyKeyboardKeycode`.
    pub const fn evdev_keycode(x11_keycode: u8) -> i32 {
        let raw = x11_keycode as i32 - 8;
        if raw < 0 { 0 } else { raw }
    }
}

/// Errors produced by [`RemoteDesktopBackend`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortalError {
    /// Portal did not answer within timeout (the request dialog was closed).
    Timeout(String),
    /// User declined the desktop permission prompt (`Start` response != 0).
    Denied(String),
    /// Portal unavailable, D-Bus error, or session revoked.
    Unavailable(String),
}

impl std::fmt::Display for PortalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout(msg) | Self::Denied(msg) | Self::Unavailable(msg) => f.write_str(msg),
        }
    }
}

/// Result of establishing a `RemoteDesktop` keyboard session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedPortalSession {
    pub session_path: String,
    pub new_restore_token: String,
}

/// Low-level portal transport abstracted for unit testing.
pub trait RemoteDesktopBackend: Send + 'static {
    /// Returns `true` if a previously created session was closed asynchronously by the compositor.
    fn take_session_closed_flag(&mut self) -> bool;

    /// Creates, selects keyboard device (optionally with `restore_token`), and starts a session.
    fn open_session(
        &mut self,
        restore_token: Option<&str>,
    ) -> Result<StartedPortalSession, PortalError>;

    /// Sends one `NotifyKeyboardKeycode` press (`pressed = true`) or release (`pressed = false`).
    fn notify_key(
        &mut self,
        session_path: &str,
        evdev_keycode: i32,
        pressed: bool,
    ) -> Result<(), PortalError>;

    /// Sleeps for the key-hold duration between keydown and keyup.
    fn hold_delay(&self, duration: Duration) {
        std::thread::sleep(duration);
    }

    /// Closes an active session (best-effort).
    fn close_session(&mut self, session_path: &str);
}

/// Token persistence callbacks (wired to `AppConfig.linuxRemoteDesktopRestoreToken`).
pub trait RestoreTokenStore: Send + Sync + 'static {
    fn load(&self) -> String;
    fn save(&self, token: String);
}

/// Production `zbus` D-Bus backend talking to `org.freedesktop.portal.RemoteDesktop`.
pub struct DbusRemoteDesktopBackend {
    runtime: tokio::runtime::Runtime,
    connection: Option<zbus::Connection>,
    token_counter: AtomicU32,
    closed_flag: Arc<AtomicBool>,
    closed_watcher: Option<tokio::task::JoinHandle<()>>,
}

impl DbusRemoteDesktopBackend {
    pub fn new() -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("failed to build RemoteDesktop portal tokio runtime: {e}"))?;
        Ok(Self {
            runtime,
            connection: None,
            token_counter: AtomicU32::new(0),
            closed_flag: Arc::new(AtomicBool::new(false)),
            closed_watcher: None,
        })
    }

    fn next_token(&self) -> String {
        let n = self.token_counter.fetch_add(1, Ordering::Relaxed) + 1;
        format!("crosspaste_rd_{n}")
    }

    fn abort_closed_watcher(&mut self) {
        if let Some(handle) = self.closed_watcher.take() {
            handle.abort();
        }
        self.closed_flag.store(false, Ordering::Release);
    }
}

impl RemoteDesktopBackend for DbusRemoteDesktopBackend {
    fn take_session_closed_flag(&mut self) -> bool {
        self.closed_flag.swap(false, Ordering::AcqRel)
    }

    fn open_session(
        &mut self,
        restore_token: Option<&str>,
    ) -> Result<StartedPortalSession, PortalError> {
        self.abort_closed_watcher();

        let create_req_token = self.next_token();
        let session_token = self.next_token();
        let select_req_token = self.next_token();
        let start_req_token = self.next_token();
        let restore_owned = restore_token
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let closed_flag = self.closed_flag.clone();
        let existing_conn = self.connection.clone();

        let conn = match existing_conn {
            Some(c) => c,
            None => {
                let c = self.runtime.block_on(async {
                    zbus::Connection::session()
                        .await
                        .map_err(|e| PortalError::Unavailable(format!("session bus connect: {e}")))
                })?;
                self.connection = Some(c.clone());
                c
            }
        };

        let outcome: Result<
            (StartedPortalSession, Option<tokio::task::JoinHandle<()>>),
            PortalError,
        > = self.runtime.block_on(async {
            let unique_name = conn
                .unique_name()
                .map(|n| n.as_str().to_owned())
                .ok_or_else(|| {
                    PortalError::Unavailable("session bus connection has no unique name".into())
                })?;

            // 1. CreateSession
            let (create_code, create_results) = portal_request(
                &conn,
                &unique_name,
                &create_req_token,
                CREATE_TIMEOUT,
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
                                Some(REMOTE_DESKTOP_IFACE),
                                "CreateSession",
                                &(opts,),
                            )
                            .await
                            .map_err(|e| {
                                PortalError::Unavailable(format!("CreateSession call failed: {e}"))
                            })?;
                        reply.body().deserialize::<OwnedObjectPath>().map_err(|e| {
                            PortalError::Unavailable(format!(
                                "CreateSession reply decode failed: {e}"
                            ))
                        })
                    }
                },
            )
            .await?;

            if create_code != 0 {
                return Err(PortalError::Unavailable(format!(
                    "CreateSession refused ({create_code})"
                )));
            }

            let session_path = extract_string_result(&create_results, "session_handle")
                .unwrap_or_else(|| PortalHandles::session_path(&unique_name, &session_token));

            let setup_result: Result<String, PortalError> = async {
                let session_obj = ObjectPath::try_from(session_path.as_str()).map_err(|e| {
                    PortalError::Unavailable(format!("invalid session object path: {e}"))
                })?;

                // 2. SelectDevices
                let (select_code, _select_results) = portal_request(
                    &conn,
                    &unique_name,
                    &select_req_token,
                    CREATE_TIMEOUT,
                    |req_token| {
                        let conn = conn.clone();
                        let session_obj = session_obj.clone();
                        let restore_ref = restore_owned.clone();
                        async move {
                            let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                            opts.insert("handle_token", Value::from(req_token.as_str()));
                            opts.insert("types", Value::from(KEYBOARD_DEVICE));
                            opts.insert("persist_mode", Value::from(PERSIST_UNTIL_REVOKED));
                            if let Some(ref tok) = restore_ref {
                                opts.insert("restore_token", Value::from(tok.as_str()));
                            }
                            let reply = conn
                                .call_method(
                                    Some(PORTAL_BUS_NAME),
                                    PORTAL_OBJECT_PATH,
                                    Some(REMOTE_DESKTOP_IFACE),
                                    "SelectDevices",
                                    &(session_obj, opts),
                                )
                                .await
                                .map_err(|e| {
                                    PortalError::Unavailable(format!(
                                        "SelectDevices call failed: {e}"
                                    ))
                                })?;
                            reply.body().deserialize::<OwnedObjectPath>().map_err(|e| {
                                PortalError::Unavailable(format!(
                                    "SelectDevices reply decode failed: {e}"
                                ))
                            })
                        }
                    },
                )
                .await?;

                if select_code != 0 {
                    return Err(PortalError::Unavailable(format!(
                        "SelectDevices refused ({select_code})"
                    )));
                }

                // 3. Start (may present a desktop consent dialog when no valid restore token exists)
                let (start_code, start_results) = portal_request(
                    &conn,
                    &unique_name,
                    &start_req_token,
                    START_TIMEOUT,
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
                                    Some(REMOTE_DESKTOP_IFACE),
                                    "Start",
                                    &(session_obj, "", opts),
                                )
                                .await
                                .map_err(|e| {
                                    PortalError::Unavailable(format!("Start call failed: {e}"))
                                })?;
                            reply.body().deserialize::<OwnedObjectPath>().map_err(|e| {
                                PortalError::Unavailable(format!("Start reply decode failed: {e}"))
                            })
                        }
                    },
                )
                .await?;

                if start_code != 0 {
                    return Err(PortalError::Denied(format!(
                        "RemoteDesktop session not granted ({start_code})"
                    )));
                }

                Ok(extract_string_result(&start_results, "restore_token").unwrap_or_default())
            }
            .await;

            match setup_result {
                Ok(new_restore_token) => {
                    let watcher = spawn_session_closed_watcher(&conn, &session_path, closed_flag);
                    Ok((
                        StartedPortalSession {
                            session_path,
                            new_restore_token,
                        },
                        watcher,
                    ))
                }
                Err(err) => {
                    close_session_async(&conn, &session_path).await;
                    Err(err)
                }
            }
        });

        let (started, watcher) = outcome?;
        self.closed_watcher = watcher;
        Ok(started)
    }

    fn notify_key(
        &mut self,
        session_path: &str,
        evdev_keycode: i32,
        pressed: bool,
    ) -> Result<(), PortalError> {
        let Some(conn) = self.connection.as_ref() else {
            return Err(PortalError::Unavailable(
                "RemoteDesktop session bus not connected".into(),
            ));
        };
        let state = if pressed { KEY_PRESSED } else { KEY_RELEASED };
        let session_obj = ObjectPath::try_from(session_path)
            .map_err(|e| PortalError::Unavailable(format!("invalid session path: {e}")))?;

        self.runtime.block_on(async {
            let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
            conn.call_method(
                Some(PORTAL_BUS_NAME),
                PORTAL_OBJECT_PATH,
                Some(REMOTE_DESKTOP_IFACE),
                "NotifyKeyboardKeycode",
                &(session_obj, empty_opts, evdev_keycode, state),
            )
            .await
            .map(|_| ())
            .map_err(|e| PortalError::Unavailable(format!("NotifyKeyboardKeycode failed: {e}")))
        })
    }

    fn close_session(&mut self, session_path: &str) {
        self.abort_closed_watcher();
        if let Some(conn) = self.connection.as_ref() {
            self.runtime
                .block_on(close_session_async(conn, session_path));
        }
    }
}

impl Drop for DbusRemoteDesktopBackend {
    fn drop(&mut self) {
        self.abort_closed_watcher();
    }
}

/// Runs a portal method returning a `Request` object path and awaits its `Response` signal.
///
/// Arms the `Request.Response` match rule **before** invoking `call` so a fast portal reply can
/// never race ahead of the listener. On timeout, calls `org.freedesktop.portal.Request.Close`.
pub(crate) async fn portal_request<F, Fut>(
    conn: &zbus::Connection,
    unique_name: &str,
    request_token: &str,
    timeout: Duration,
    call: F,
) -> Result<(u32, HashMap<String, OwnedValue>), PortalError>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<OwnedObjectPath, PortalError>>,
{
    let expected_path = PortalHandles::request_path(unique_name, request_token);
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(PORTAL_REQUEST_IFACE)
        .and_then(|b| b.member("Response"))
        .map_err(|e| PortalError::Unavailable(format!("build Request match rule: {e}")))?
        .build();
    let mut stream = zbus::MessageStream::for_match_rule(rule, conn, None)
        .await
        .map_err(|e| PortalError::Unavailable(format!("subscribe Request.Response: {e}")))?;

    let handle = call(request_token.to_owned()).await?;
    let actual_path = handle.as_str().to_owned();
    if actual_path != expected_path {
        tracing::warn!(
            actual = %actual_path,
            expected = %expected_path,
            "Portal request handle differs from expected path"
        );
    }

    let wait_res = tokio::time::timeout(timeout, async {
        while let Some(msg) = stream.next().await {
            let Ok(msg) = msg else {
                continue;
            };
            let header = msg.header();
            let path_matches = header
                .path()
                .is_some_and(|p| p.as_str() == expected_path || p.as_str() == actual_path);
            if !path_matches {
                continue;
            }
            let (code, results): (u32, HashMap<String, OwnedValue>) =
                msg.body().deserialize().map_err(|e| {
                    PortalError::Unavailable(format!("decode Request.Response body: {e}"))
                })?;
            return Ok((code, results));
        }
        Err(PortalError::Unavailable(
            "D-Bus signal stream ended before Request.Response arrived".into(),
        ))
    })
    .await;

    match wait_res {
        Ok(res) => res,
        Err(_) => {
            // Dismiss any pending portal dialog so a late answer does not land nowhere.
            let _ = conn
                .call_method(
                    Some(PORTAL_BUS_NAME),
                    handle.as_ref(),
                    Some(PORTAL_REQUEST_IFACE),
                    "Close",
                    &(),
                )
                .await;
            Err(PortalError::Timeout(format!(
                "no portal response within {timeout:?}"
            )))
        }
    }
}

pub(crate) fn extract_string_result(
    results: &HashMap<String, OwnedValue>,
    key: &str,
) -> Option<String> {
    let val: &Value<'_> = results.get(key)?;
    if let Value::Str(s) = val {
        return Some(s.as_str().to_owned());
    }
    if let Value::ObjectPath(p) = val {
        return Some(p.as_str().to_owned());
    }
    None
}

async fn close_session_async(conn: &zbus::Connection, session_path: &str) {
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

fn spawn_session_closed_watcher(
    conn: &zbus::Connection,
    session_path: &str,
    closed_flag: Arc<AtomicBool>,
) -> Option<tokio::task::JoinHandle<()>> {
    let conn = conn.clone();
    let expected = session_path.to_owned();
    Some(tokio::spawn(async move {
        let Ok(rule) = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface(PORTAL_SESSION_IFACE)
            .and_then(|b| b.member("Closed"))
            .and_then(|b| b.path(expected.as_str()))
            .map(zbus::match_rule::Builder::build)
        else {
            return;
        };
        let Ok(mut stream) = zbus::MessageStream::for_match_rule(rule, &conn, None).await else {
            return;
        };
        while let Some(msg) = stream.next().await {
            if let Ok(msg) = msg
                && msg.header().path().is_some_and(|p| p.as_str() == expected)
            {
                tracing::info!("RemoteDesktop portal session closed by compositor");
                closed_flag.store(true, Ordering::Release);
                break;
            }
        }
    }))
}

struct PortalState<B: RemoteDesktopBackend> {
    backend: B,
    session_path: Option<String>,
    given_up: bool,
}

/// Thread-safe Wayland `RemoteDesktop` keyboard injector (1:1 port of Kotlin
/// `RemoteDesktopPortalKeyboard`).
pub struct RemoteDesktopPortalKeyboard<B: RemoteDesktopBackend = DbusRemoteDesktopBackend> {
    state: Mutex<PortalState<B>>,
    token_store: Arc<dyn RestoreTokenStore>,
}

impl RemoteDesktopPortalKeyboard<DbusRemoteDesktopBackend> {
    /// Creates a production portal keyboard backed by the user session D-Bus.
    pub fn new(token_store: Arc<dyn RestoreTokenStore>) -> Option<Self> {
        match DbusRemoteDesktopBackend::new() {
            Ok(backend) => Some(Self::with_backend(backend, token_store)),
            Err(err) => {
                tracing::warn!("{err}");
                None
            }
        }
    }
}

impl<B: RemoteDesktopBackend> RemoteDesktopPortalKeyboard<B> {
    pub fn with_backend(backend: B, token_store: Arc<dyn RestoreTokenStore>) -> Self {
        Self {
            state: Mutex::new(PortalState {
                backend,
                session_path: None,
                given_up: false,
            }),
            token_store,
        }
    }

    /// Converts X11 keycodes (`evdev + 8`) to evdev keycodes and injects them through the portal.
    pub fn press_and_release_x11_keycodes(&self, x11_keycodes: &[u8]) -> bool {
        let evdev: Vec<i32> = x11_keycodes
            .iter()
            .map(|&kc| PortalHandles::evdev_keycode(kc))
            .collect();
        self.press_and_release(&evdev)
    }

    /// Presses all `evdev_keycodes` in order, holds for [`PORTAL_KEY_HOLD`], and releases them in
    /// reverse order. Returns `true` iff every key press succeeded.
    pub fn press_and_release(&self, evdev_keycodes: &[i32]) -> bool {
        if evdev_keycodes.is_empty() {
            return false;
        }
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.given_up {
            return false;
        }

        if guard.backend.take_session_closed_flag() {
            guard.session_path = None;
        }

        let session_path = if let Some(existing) = guard.session_path.clone() {
            existing
        } else {
            let saved_token = self.token_store.load();
            let had_restore_token = !saved_token.trim().is_empty();
            let token_arg = had_restore_token.then_some(saved_token.as_str());
            match guard.backend.open_session(token_arg) {
                Ok(started) => {
                    self.token_store.save(started.new_restore_token);
                    guard.session_path = Some(started.session_path.clone());
                    started.session_path
                }
                Err(PortalError::Timeout(msg)) => {
                    tracing::warn!("RemoteDesktop portal timeout: {msg}");
                    return false;
                }
                Err(PortalError::Denied(msg)) => {
                    tracing::info!("RemoteDesktop portal denied: {msg}; not asking again this run");
                    if had_restore_token {
                        self.token_store.save(String::new());
                    }
                    guard.given_up = true;
                    return false;
                }
                Err(PortalError::Unavailable(msg)) => {
                    if had_restore_token {
                        tracing::warn!(
                            "RemoteDesktop portal failed with restore token ({msg}); dropping token for next attempt"
                        );
                        self.token_store.save(String::new());
                    } else {
                        tracing::warn!(
                            "RemoteDesktop portal unavailable ({msg}); not asking again this run"
                        );
                        guard.given_up = true;
                    }
                    return false;
                }
            }
        };

        let mut pressed: Vec<i32> = Vec::with_capacity(evdev_keycodes.len());
        let mut delivered = true;

        for &kc in evdev_keycodes {
            match guard.backend.notify_key(&session_path, kc, true) {
                Ok(()) => pressed.push(kc),
                Err(err) => {
                    tracing::warn!("RemoteDesktop portal keydown failed ({err}); dropping session");
                    guard.session_path = None;
                    delivered = false;
                    break;
                }
            }
        }

        if delivered {
            guard.backend.hold_delay(PORTAL_KEY_HOLD);
            tracing::info!("Paste shortcut delivered through RemoteDesktop portal");
        }

        // Always release every pressed key in reverse order so modifiers can never stick.
        for &kc in pressed.iter().rev() {
            if let Err(err) = guard.backend.notify_key(&session_path, kc, false) {
                tracing::warn!("RemoteDesktop portal keyup failed ({err}); dropping session");
                guard.session_path = None;
            }
        }

        delivered
    }

    /// Closes any active portal session cleanly on app shutdown.
    pub fn close(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(session) = guard.session_path.take() {
            guard.backend.close_session(&session);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    struct MemoryTokenStore {
        token: Mutex<String>,
        writes: Mutex<Vec<String>>,
    }

    impl MemoryTokenStore {
        fn new(initial: &str) -> Self {
            Self {
                token: Mutex::new(initial.to_owned()),
                writes: Mutex::new(Vec::new()),
            }
        }
    }

    impl RestoreTokenStore for MemoryTokenStore {
        fn load(&self) -> String {
            self.token.lock().unwrap().clone()
        }

        fn save(&self, token: String) {
            *self.token.lock().unwrap() = token.clone();
            self.writes.lock().unwrap().push(token);
        }
    }

    struct FakeBackend {
        open_results: VecDeque<Result<StartedPortalSession, PortalError>>,
        open_tokens_seen: Arc<Mutex<Vec<Option<String>>>>,
        key_events: Arc<Mutex<Vec<(i32, bool)>>>,
        fail_on_key: Option<(i32, bool)>,
        closed_flag: bool,
        closed_sessions: Arc<Mutex<Vec<String>>>,
    }

    impl FakeBackend {
        fn new(open_results: Vec<Result<StartedPortalSession, PortalError>>) -> Self {
            Self {
                open_results: VecDeque::from(open_results),
                open_tokens_seen: Arc::new(Mutex::new(Vec::new())),
                key_events: Arc::new(Mutex::new(Vec::new())),
                fail_on_key: None,
                closed_flag: false,
                closed_sessions: Arc::new(Mutex::new(Vec::new())),
            }
        }
    }

    impl RemoteDesktopBackend for FakeBackend {
        fn take_session_closed_flag(&mut self) -> bool {
            let v = self.closed_flag;
            self.closed_flag = false;
            v
        }

        fn open_session(
            &mut self,
            restore_token: Option<&str>,
        ) -> Result<StartedPortalSession, PortalError> {
            self.open_tokens_seen
                .lock()
                .unwrap()
                .push(restore_token.map(ToOwned::to_owned));
            self.open_results
                .pop_front()
                .unwrap_or_else(|| Err(PortalError::Unavailable("no more results".into())))
        }

        fn notify_key(
            &mut self,
            _session_path: &str,
            evdev_keycode: i32,
            pressed: bool,
        ) -> Result<(), PortalError> {
            if self.fail_on_key == Some((evdev_keycode, pressed)) {
                return Err(PortalError::Unavailable("revoked".into()));
            }
            self.key_events
                .lock()
                .unwrap()
                .push((evdev_keycode, pressed));
            Ok(())
        }

        fn hold_delay(&self, _duration: Duration) {}

        fn close_session(&mut self, session_path: &str) {
            self.closed_sessions
                .lock()
                .unwrap()
                .push(session_path.to_owned());
        }
    }

    #[test]
    fn portal_handles_format_sender_paths_and_evdev_keycodes() {
        assert_eq!(PortalHandles::sender(":1.42"), "1_42");
        assert_eq!(PortalHandles::sender("1.99.2"), "1_99_2");
        assert_eq!(
            PortalHandles::request_path(":1.42", "crosspaste_1"),
            "/org/freedesktop/portal/desktop/request/1_42/crosspaste_1"
        );
        assert_eq!(
            PortalHandles::session_path(":1.42", "crosspaste_2"),
            "/org/freedesktop/portal/desktop/session/1_42/crosspaste_2"
        );
        // X11 Ctrl_L=37 -> evdev 29 (KEY_LEFTCTRL), V=55 -> evdev 47 (KEY_V)
        assert_eq!(PortalHandles::evdev_keycode(37), 29);
        assert_eq!(PortalHandles::evdev_keycode(55), 47);
        assert_eq!(PortalHandles::evdev_keycode(0), 0);
        assert_eq!(PortalHandles::evdev_keycode(8), 0);
    }

    #[test]
    fn opens_session_persists_restore_token_and_releases_keys_in_reverse_order() {
        let store = Arc::new(MemoryTokenStore::new("old_tok"));
        let backend = FakeBackend::new(vec![Ok(StartedPortalSession {
            session_path: "/org/freedesktop/portal/desktop/session/1_1/s1".into(),
            new_restore_token: "new_tok".into(),
        })]);
        let seen = backend.open_tokens_seen.clone();
        let events = backend.key_events.clone();
        let closed = backend.closed_sessions.clone();

        let kb = RemoteDesktopPortalKeyboard::with_backend(backend, store.clone());
        assert!(kb.press_and_release_x11_keycodes(&[37, 55]));
        // Second call reuses the established session without reopening.
        assert!(kb.press_and_release_x11_keycodes(&[37, 55]));

        assert_eq!(*seen.lock().unwrap(), vec![Some("old_tok".to_owned())]);
        assert_eq!(store.load(), "new_tok");
        assert_eq!(
            *events.lock().unwrap(),
            vec![
                (29, true),
                (47, true),
                (47, false),
                (29, false),
                (29, true),
                (47, true),
                (47, false),
                (29, false),
            ]
        );

        kb.close();
        assert_eq!(
            *closed.lock().unwrap(),
            vec!["/org/freedesktop/portal/desktop/session/1_1/s1".to_owned()]
        );
    }

    #[test]
    fn denial_clears_restore_token_and_stops_prompting_for_this_run() {
        let store = Arc::new(MemoryTokenStore::new("spent_tok"));
        let backend = FakeBackend::new(vec![Err(PortalError::Denied("user cancelled".into()))]);
        let seen = backend.open_tokens_seen.clone();

        let kb = RemoteDesktopPortalKeyboard::with_backend(backend, store.clone());
        assert!(!kb.press_and_release(&[29, 47]));
        // Subsequent call must not reopen the portal.
        assert!(!kb.press_and_release(&[29, 47]));

        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(store.load(), "");
    }

    #[test]
    fn failure_with_restore_token_drops_token_and_retries_next_time() {
        let store = Arc::new(MemoryTokenStore::new("stale_tok"));
        let backend = FakeBackend::new(vec![
            Err(PortalError::Unavailable("bad token".into())),
            Ok(StartedPortalSession {
                session_path: "/org/freedesktop/portal/desktop/session/1_1/s2".into(),
                new_restore_token: "fresh_tok".into(),
            }),
        ]);
        let seen = backend.open_tokens_seen.clone();

        let kb = RemoteDesktopPortalKeyboard::with_backend(backend, store.clone());
        assert!(!kb.press_and_release(&[29, 47]));
        assert_eq!(store.load(), "");

        assert!(kb.press_and_release(&[29, 47]));
        assert_eq!(store.load(), "fresh_tok");
        assert_eq!(
            *seen.lock().unwrap(),
            vec![Some("stale_tok".to_owned()), None]
        );
    }

    #[test]
    fn timeout_does_not_give_up_and_allows_retry() {
        let store = Arc::new(MemoryTokenStore::new(""));
        let backend = FakeBackend::new(vec![
            Err(PortalError::Timeout("dialog timed out".into())),
            Ok(StartedPortalSession {
                session_path: "/org/freedesktop/portal/desktop/session/1_1/s3".into(),
                new_restore_token: "tok3".into(),
            }),
        ]);
        let kb = RemoteDesktopPortalKeyboard::with_backend(backend, store.clone());
        assert!(!kb.press_and_release(&[29, 47]));
        assert!(kb.press_and_release(&[29, 47]));
        assert_eq!(store.load(), "tok3");
    }

    #[test]
    fn partial_keydown_failure_still_releases_already_pressed_modifiers() {
        let store = Arc::new(MemoryTokenStore::new(""));
        let mut backend = FakeBackend::new(vec![Ok(StartedPortalSession {
            session_path: "/org/freedesktop/portal/desktop/session/1_1/s4".into(),
            new_restore_token: String::new(),
        })]);
        backend.fail_on_key = Some((47, true));
        let events = backend.key_events.clone();

        let kb = RemoteDesktopPortalKeyboard::with_backend(backend, store);
        assert!(!kb.press_and_release(&[29, 47]));
        assert_eq!(*events.lock().unwrap(), vec![(29, true), (29, false)]);
    }
}
