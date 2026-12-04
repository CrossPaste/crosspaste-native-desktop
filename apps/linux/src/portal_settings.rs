//! XDG Desktop Portal helpers for system color-scheme (`org.freedesktop.portal.Settings`)
//! and safe external URI/path launching (`org.freedesktop.portal.OpenURI` + `xdg-open --`).

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use futures_util::StreamExt;
use tracing::{debug, info, warn};
use zbus::zvariant::{OwnedValue, Value};

const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS_IFACE: &str = "org.freedesktop.portal.Settings";
const APPEARANCE_NAMESPACE: &str = "org.freedesktop.appearance";
const COLOR_SCHEME_KEY: &str = "color-scheme";

/// Freedesktop `org.freedesktop.appearance.color-scheme` preference value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortalColorScheme {
    /// 0: No preference (caller should keep GTK settings fallback).
    NoPreference,
    /// 1: Prefer dark appearance.
    PreferDark,
    /// 2: Prefer light appearance.
    PreferLight,
}

impl PortalColorScheme {
    pub const fn from_u32(value: u32) -> Self {
        match value {
            1 => Self::PreferDark,
            2 => Self::PreferLight,
            _ => Self::NoPreference,
        }
    }

    pub const fn as_dark_preference(self) -> Option<bool> {
        match self {
            Self::PreferDark => Some(true),
            Self::PreferLight => Some(false),
            Self::NoPreference => None,
        }
    }
}

/// Unwraps a portal `Read` / `SettingChanged` variant (which may be nested `v(v(u32))` or `v(u32)`).
fn extract_u32_variant(value: &Value<'_>) -> Option<u32> {
    match value {
        Value::U32(v) => Some(*v),
        Value::I32(v) if *v >= 0 => Some(*v as u32),
        Value::U64(v) => u32::try_from(*v).ok(),
        Value::Value(inner) => extract_u32_variant(inner),
        _ => None,
    }
}

/// Handle to the background `org.freedesktop.portal.Settings` color-scheme watcher.
pub struct PortalColorSchemeHandle {
    stop_flag: Arc<AtomicBool>,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl PortalColorSchemeHandle {
    /// Starts a background D-Bus watcher for `org.freedesktop.portal.Settings`
    /// (`org.freedesktop.appearance` / `color-scheme`).
    ///
    /// Invokes `on_change(is_dark)` with the initial portal preference (if explicit dark/light)
    /// and on every subsequent `SettingChanged` signal. Silently no-ops when D-Bus or
    /// `xdg-desktop-portal` is unavailable.
    pub fn start(on_change: Box<dyn Fn(bool) + Send + Sync>) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_for_thread = stop_flag.clone();
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();

        let thread = thread::Builder::new()
            .name("crosspaste-portal-settings".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                rt.block_on(async move {
                    if let Err(err) =
                        run_color_scheme_monitor(stop_for_thread, shutdown_rx, on_change).await
                    {
                        debug!("XDG portal Settings color-scheme monitor inactive: {err}");
                    }
                });
            })
            .ok();

        Self {
            stop_flag,
            shutdown_tx: Some(shutdown_tx),
            thread,
        }
    }

    pub fn shutdown(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PortalColorSchemeHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn run_color_scheme_monitor(
    stop_flag: Arc<AtomicBool>,
    mut shutdown_rx: tokio::sync::oneshot::Receiver<()>,
    on_change: Box<dyn Fn(bool) + Send + Sync>,
) -> zbus::Result<()> {
    let conn = zbus::Connection::session().await?;
    let proxy = zbus::Proxy::new(&conn, PORTAL_DEST, PORTAL_PATH, SETTINGS_IFACE).await?;

    // Subscribe to SettingChanged BEFORE initial Read so no transition is missed.
    let mut stream = proxy.receive_signal("SettingChanged").await?;

    // Portal v2 provides `ReadOne(namespace, key) -> v`; v1 provides `Read(namespace, key) -> v(v)`.
    let initial = match proxy
        .call::<_, _, OwnedValue>("ReadOne", &(APPEARANCE_NAMESPACE, COLOR_SCHEME_KEY))
        .await
    {
        Ok(val) => Some(val),
        Err(_) => proxy
            .call::<_, _, OwnedValue>("Read", &(APPEARANCE_NAMESPACE, COLOR_SCHEME_KEY))
            .await
            .ok(),
    };

    if let Some(val) = initial
        && let Some(raw) = extract_u32_variant(&Value::from(val))
        && let Some(is_dark) = PortalColorScheme::from_u32(raw).as_dark_preference()
    {
        info!(
            is_dark,
            "Initial system color-scheme loaded from XDG portal"
        );
        on_change(is_dark);
    }

    loop {
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        tokio::select! {
            _ = &mut shutdown_rx => break,
            maybe_msg = stream.next() => {
                let Some(msg) = maybe_msg else {
                    break;
                };
                if let Ok((ns, key, value)) = msg.body().deserialize::<(String, String, OwnedValue)>()
                    && ns == APPEARANCE_NAMESPACE
                    && key == COLOR_SCHEME_KEY
                    && let Some(raw) = extract_u32_variant(&Value::from(value))
                    && let Some(is_dark) = PortalColorScheme::from_u32(raw).as_dark_preference()
                {
                    info!(is_dark, "XDG portal system color-scheme changed");
                    on_change(is_dark);
                }
            }
        }
    }

    Ok(())
}

/// Opens a URL or local file/directory safely, using `org.freedesktop.portal.OpenURI` when
/// available (so Wayland compositors focus the launched app cleanly) and falling back to
/// `xdg-open -- <target>` (preventing leading `-` filenames from being parsed as options).
pub fn open_external_target(target: &str) -> Result<(), String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("Empty target".to_owned());
    }

    // Attempt `xdg-open -- <target>` directly when no D-Bus session is active or as fast fallback
    // if portal OpenURI is unavailable. Run OpenURI only for `http(s)://`/`mailto:` or existing
    // local files/directories so we never stall on missing paths.
    if try_open_via_portal(trimmed) {
        return Ok(());
    }

    let xdg_target = normalize_xdg_open_arg(trimmed);
    Command::new("xdg-open")
        .arg(&xdg_target)
        .spawn()
        .map(|_| ())
        .map_err(|err| err.to_string())
}

/// Ensures non-URI paths starting with `-` are prefixed with `./` so `xdg-open` shell scripts
/// never misinterpret a filename as a CLI flag.
fn normalize_xdg_open_arg(target: &str) -> String {
    if !is_web_uri(target) && target.starts_with('-') {
        format!("./{target}")
    } else {
        target.to_owned()
    }
}

fn is_web_uri(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

fn try_open_via_portal(target: &str) -> bool {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        return false;
    }
    let target_owned = target.to_owned();
    let is_uri = is_web_uri(&target_owned);
    let path = Path::new(&target_owned);
    if !is_uri && !path.exists() {
        return false;
    }

    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return false;
    };

    rt.block_on(async move {
        let Ok(conn) = zbus::Connection::session().await else {
            return false;
        };
        let Ok(proxy) = zbus::Proxy::new(
            &conn,
            PORTAL_DEST,
            PORTAL_PATH,
            "org.freedesktop.portal.OpenURI",
        )
        .await
        else {
            return false;
        };

        let options: HashMap<&str, Value<'_>> = HashMap::new();
        if is_uri {
            match proxy
                .call::<_, _, zbus::zvariant::OwnedObjectPath>(
                    "OpenURI",
                    &("", target_owned.as_str(), options),
                )
                .await
            {
                Ok(_) => true,
                Err(err) => {
                    warn!("OpenURI portal failed for URL, falling back to xdg-open: {err}");
                    false
                }
            }
        } else {
            let Ok(file) = std::fs::File::open(&target_owned) else {
                return false;
            };
            let is_dir = file.metadata().map(|m| m.is_dir()).unwrap_or(false);
            let fd = zbus::zvariant::Fd::from(&file);
            let method = if is_dir { "OpenDirectory" } else { "OpenFile" };
            match proxy
                .call::<_, _, zbus::zvariant::OwnedObjectPath>(method, &("", fd, options))
                .await
            {
                Ok(_) => true,
                Err(err) => {
                    warn!("OpenURI portal {method} failed, falling back to xdg-open: {err}");
                    false
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_portal_color_scheme_values() {
        assert_eq!(PortalColorScheme::from_u32(0).as_dark_preference(), None);
        assert_eq!(
            PortalColorScheme::from_u32(1).as_dark_preference(),
            Some(true)
        );
        assert_eq!(
            PortalColorScheme::from_u32(2).as_dark_preference(),
            Some(false)
        );
        assert_eq!(PortalColorScheme::from_u32(99).as_dark_preference(), None);
    }

    #[test]
    fn unwraps_nested_u32_variants() {
        let direct = Value::U32(1);
        assert_eq!(extract_u32_variant(&direct), Some(1));

        let nested = Value::Value(Box::new(Value::U32(2)));
        assert_eq!(extract_u32_variant(&nested), Some(2));

        let non_numeric = Value::Str("dark".into());
        assert_eq!(extract_u32_variant(&non_numeric), None);
    }

    #[test]
    fn normalizes_leading_dash_paths_for_xdg_open() {
        assert_eq!(normalize_xdg_open_arg("-weird.png"), "./-weird.png");
        assert_eq!(normalize_xdg_open_arg("/tmp/-weird.png"), "/tmp/-weird.png");
        assert_eq!(
            normalize_xdg_open_arg("https://crosspaste.com"),
            "https://crosspaste.com"
        );
    }
}
