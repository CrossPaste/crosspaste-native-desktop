//! Pure-Rust X11 global hotkey registration and dispatch (`x11rb`).
//!
//! Mirrors Kotlin `DesktopGlobalListener` + `DesktopShortcutKeysListener` on X11 sessions:
//! - Compiles [`ShortcutsSnapshot`] into X11 `GrabKey` registrations, skipping the reserved
//!   system `paste` shortcut and any legacy binding flagged with `has_reserved_paste_conflict`.
//! - Grabs across all CapsLock/NumLock modifier permutations (`0`, `LOCK`, `M2`, `LOCK | M2`) so
//!   shortcuts remain responsive regardless of lock-key state.
//! - Supports live re-registration when the user edits shortcuts in Settings and a paste-injection
//!   suppression window (`begin_paste_suppression`) so synthetic `XTest` paste chords never
//!   re-trigger CrossPaste hotkeys.
//! - Exits cleanly on Wayland sessions without X11/XWayland reachability or on application quit.

use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crosspaste_ui_core::{ShortcutAction, ShortcutKeyViewModel, ShortcutsSnapshot};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{ConnectionExt, GrabMode, ModMask};
use x11rb::rust_connection::RustConnection;

// Virtual key codes matching `crosspaste_app::shortcut_keys::VC_*`.
const VC_CONTROL: i32 = 29;
const VC_SHIFT: i32 = 42;
const VC_ALT: i32 = 56;
const VC_META: i32 = 3675;

// Standard Linux evdev X11 keycodes (left + right pairs) for modifier release waits and XTEST.
pub const X11_KEYCODE_CTRL_L: u8 = 37;
pub const X11_KEYCODE_CTRL_R: u8 = 105;
pub const X11_KEYCODE_SHIFT_L: u8 = 50;
pub const X11_KEYCODE_SHIFT_R: u8 = 62;
pub const X11_KEYCODE_ALT_L: u8 = 64;
pub const X11_KEYCODE_ALT_R: u8 = 108;
pub const X11_KEYCODE_SUPER_L: u8 = 133;
pub const X11_KEYCODE_SUPER_R: u8 = 134;
const X11_KEYCODE_V: u8 = 55;

/// Default suppression duration while CrossPaste injects a synthetic paste keystroke
/// (matches Kotlin `ShortcutKeysListener.PASTE_INJECTION_SUPPRESS_TIMEOUT`).
pub const PASTE_INJECTION_SUPPRESS_DURATION: Duration = Duration::from_millis(500);

const MOD_SHIFT: u16 = 1 << 0; // X11 ShiftMask
const MOD_LOCK: u16 = 1 << 1; // X11 LockMask (CapsLock)
const MOD_CONTROL: u16 = 1 << 2; // X11 ControlMask
const MOD_ALT: u16 = 1 << 3; // X11 Mod1Mask (Alt)
const MOD_NUMLOCK: u16 = 1 << 4; // X11 Mod2Mask (NumLock)
const MOD_SUPER: u16 = 1 << 6; // X11 Mod4Mask (Super)

/// Modifier bits relevant to shortcut matching (ignores CapsLock, NumLock, ScrollLock, mouse buttons).
const RELEVANT_MOD_MASK: u16 = MOD_SHIFT | MOD_CONTROL | MOD_ALT | MOD_SUPER;

/// Lock-key permutations grabbed for every shortcut so CapsLock/NumLock never break hotkeys.
const IGNORED_LOCK_PERMUTATIONS: [u16; 4] = [0, MOD_LOCK, MOD_NUMLOCK, MOD_LOCK | MOD_NUMLOCK];

/// One compiled X11 global hotkey registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct X11HotkeySpec {
    pub action: ShortcutAction,
    pub keycode: u8,
    pub modifier_mask: u16,
    /// Left + right X11 keycodes for all modifiers in this chord (used to wait for release before
    /// injecting synthetic paste keystrokes).
    pub watched_modifier_keycodes: Vec<u8>,
}

/// Event delivered to the GTK main thread when a global X11 hotkey fires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalHotkeyTrigger {
    pub action: ShortcutAction,
    pub watched_modifier_keycodes: Vec<u8>,
}

/// Maps a CrossPaste [`ShortcutKeyViewModel`] modifier to its X11 modifier mask bit.
pub fn x11_modifier_mask_for_key(key: &ShortcutKeyViewModel) -> Option<u16> {
    if !key.is_modifier {
        return None;
    }
    match key.code {
        VC_CONTROL => Some(MOD_CONTROL),
        VC_SHIFT => Some(MOD_SHIFT),
        VC_ALT => Some(MOD_ALT),
        VC_META => Some(MOD_SUPER),
        _ => None,
    }
}

/// Maps a CrossPaste [`ShortcutKeyViewModel`] to the X11 keycode suitable for `XTestFakeKeyEvent`.
pub fn x11_xtest_keycode_for_key(key: &ShortcutKeyViewModel) -> Option<u8> {
    if key.is_modifier {
        return match key.code {
            VC_CONTROL => Some(X11_KEYCODE_CTRL_L),
            VC_SHIFT => Some(X11_KEYCODE_SHIFT_L),
            VC_ALT => Some(X11_KEYCODE_ALT_L),
            VC_META => Some(X11_KEYCODE_SUPER_L),
            _ => u8::try_from(key.raw_code).ok().filter(|&k| k != 0),
        };
    }
    u8::try_from(key.raw_code).ok().filter(|&k| k != 0)
}

/// Returns all left+right X11 modifier keycodes referenced by `keys` (for held-modifier release waits).
pub fn x11_watched_modifier_keycodes(keys: &[ShortcutKeyViewModel]) -> Vec<u8> {
    let mut out = Vec::new();
    for key in keys {
        if !key.is_modifier {
            continue;
        }
        let pair: &[u8] = match key.code {
            VC_CONTROL => &[X11_KEYCODE_CTRL_L, X11_KEYCODE_CTRL_R],
            VC_SHIFT => &[X11_KEYCODE_SHIFT_L, X11_KEYCODE_SHIFT_R],
            VC_ALT => &[X11_KEYCODE_ALT_L, X11_KEYCODE_ALT_R],
            VC_META => &[X11_KEYCODE_SUPER_L, X11_KEYCODE_SUPER_R],
            _ => continue,
        };
        for &kc in pair {
            if !out.contains(&kc) {
                out.push(kc);
            }
        }
    }
    out
}

/// Extracts the configured system `paste` shortcut's X11 XTEST keycodes and display label
/// (defaults to `Ctrl+V` when missing or empty).
pub fn extract_paste_shortcut(snapshot: &ShortcutsSnapshot) -> (Vec<u8>, String) {
    if let Some(binding) = snapshot
        .bindings
        .iter()
        .find(|b| b.action == ShortcutAction::Paste)
        && !binding.keys.is_empty()
    {
        let keycodes: Vec<u8> = binding
            .keys
            .iter()
            .filter_map(x11_xtest_keycode_for_key)
            .collect();
        let label = binding
            .keys
            .iter()
            .map(|k| k.label.as_str())
            .collect::<Vec<_>>()
            .join("+");
        if !keycodes.is_empty() && !label.is_empty() {
            return (keycodes, label);
        }
    }
    (vec![X11_KEYCODE_CTRL_L, X11_KEYCODE_V], "Ctrl+V".to_owned())
}

/// Compiles all registerable global hotkeys from a [`ShortcutsSnapshot`].
///
/// Skips:
/// - `ShortcutAction::Paste` (reserved system paste chord, never grabbed globally)
/// - Any binding with `has_reserved_paste_conflict == true` (issue #4500)
/// - Bindings without exactly one valid non-modifier trigger key or without any modifier
pub fn compile_x11_hotkeys(snapshot: &ShortcutsSnapshot) -> Vec<X11HotkeySpec> {
    let mut specs = Vec::new();
    for binding in &snapshot.bindings {
        if binding.action == ShortcutAction::Paste || binding.has_reserved_paste_conflict {
            continue;
        }
        let mut modifier_mask: u16 = 0;
        let mut primary_keycode: Option<u8> = None;
        let mut invalid = false;

        for key in &binding.keys {
            if key.is_modifier {
                if let Some(bit) = x11_modifier_mask_for_key(key) {
                    modifier_mask |= bit;
                } else {
                    invalid = true;
                    break;
                }
            } else {
                if primary_keycode.is_some() {
                    // X11 GrabKey takes a single non-modifier trigger keycode.
                    invalid = true;
                    break;
                }
                match x11_xtest_keycode_for_key(key) {
                    Some(kc) => primary_keycode = Some(kc),
                    None => {
                        invalid = true;
                        break;
                    }
                }
            }
        }

        if invalid || modifier_mask == 0 {
            continue;
        }
        let Some(keycode) = primary_keycode else {
            continue;
        };

        specs.push(X11HotkeySpec {
            action: binding.action,
            keycode,
            modifier_mask,
            watched_modifier_keycodes: x11_watched_modifier_keycodes(&binding.keys),
        });
    }
    specs
}

/// Matches an incoming X11 `KeyPress` `(keycode, raw_state)` against `specs`, ignoring CapsLock,
/// NumLock, ScrollLock, and pointer button bits.
pub fn match_x11_keypress(
    specs: &[X11HotkeySpec],
    keycode: u8,
    raw_state: u16,
) -> Option<GlobalHotkeyTrigger> {
    let normalized_state = raw_state & RELEVANT_MOD_MASK;
    specs
        .iter()
        .find(|s| s.keycode == keycode && s.modifier_mask == normalized_state)
        .map(|s| GlobalHotkeyTrigger {
            action: s.action,
            watched_modifier_keycodes: s.watched_modifier_keycodes.clone(),
        })
}

/// Shared suppression state preventing synthetic `XTest` paste injections from re-triggering
/// CrossPaste global hotkeys.
#[derive(Default)]
pub struct HotkeySuppression {
    until: Mutex<Option<Instant>>,
}

impl HotkeySuppression {
    pub fn new() -> Self {
        Self {
            until: Mutex::new(None),
        }
    }

    pub fn suppress_for(&self, duration: Duration) {
        let deadline = Instant::now() + duration;
        let mut guard = self.until.lock().unwrap_or_else(|p| p.into_inner());
        let replace = guard.is_none_or(|prev| deadline > prev);
        if replace {
            *guard = Some(deadline);
        }
    }

    pub fn is_suppressed(&self) -> bool {
        self.is_suppressed_at(Instant::now())
    }

    pub fn is_suppressed_at(&self, now: Instant) -> bool {
        let mut guard = self.until.lock().unwrap_or_else(|p| p.into_inner());
        match *guard {
            Some(deadline) if now < deadline => true,
            Some(_) => {
                *guard = None;
                false
            }
            None => false,
        }
    }
}

/// Background X11 global hotkey service.
pub struct X11HotkeyService {
    stop: Arc<AtomicBool>,
    desired_specs: Arc<Mutex<Vec<X11HotkeySpec>>>,
    desired_version: Arc<AtomicU64>,
    suppression: Arc<HotkeySuppression>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl X11HotkeyService {
    /// Spawns the X11 global hotkey thread with `initial_snapshot`.
    ///
    /// If no X11 display is reachable, the background thread exits immediately without error so
    /// native Wayland sessions keep working smoothly.
    pub fn start<F>(initial_snapshot: &ShortcutsSnapshot, on_trigger: F) -> Arc<Self>
    where
        F: Fn(GlobalHotkeyTrigger) + Send + Sync + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let desired_specs = Arc::new(Mutex::new(compile_x11_hotkeys(initial_snapshot)));
        let desired_version = Arc::new(AtomicU64::new(1));
        let suppression = Arc::new(HotkeySuppression::new());

        let stop_bg = stop.clone();
        let specs_bg = desired_specs.clone();
        let ver_bg = desired_version.clone();
        let sup_bg = suppression.clone();
        let callback: Arc<dyn Fn(GlobalHotkeyTrigger) + Send + Sync> = Arc::new(on_trigger);

        let handle = std::thread::Builder::new()
            .name("crosspaste-x11-hotkeys".into())
            .spawn(move || {
                run_x11_hotkey_loop(stop_bg, specs_bg, ver_bg, sup_bg, callback);
            })
            .ok();

        Arc::new(Self {
            stop,
            desired_specs,
            desired_version,
            suppression,
            thread: Mutex::new(handle),
        })
    }

    /// Updates grabbed hotkeys dynamically after the user edits bindings in Settings.
    pub fn update_shortcuts(&self, snapshot: &ShortcutsSnapshot) {
        let compiled = compile_x11_hotkeys(snapshot);
        *self.desired_specs.lock().unwrap_or_else(|p| p.into_inner()) = compiled;
        self.desired_version.fetch_add(1, Ordering::AcqRel);
    }

    /// Returns the shared suppression controller so paste injectors can suppress hotkeys while
    /// synthesizing `Ctrl+V`.
    pub fn suppression(&self) -> Arc<HotkeySuppression> {
        self.suppression.clone()
    }

    /// Suppresses global hotkey dispatch for `duration`.
    pub fn begin_paste_suppression(&self, duration: Duration) {
        self.suppression.suppress_for(duration);
    }

    /// Stops the hotkey thread, releases all X11 grabs, and joins the worker thread.
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

impl Drop for X11HotkeyService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_x11_hotkey_loop(
    stop: Arc<AtomicBool>,
    desired_specs: Arc<Mutex<Vec<X11HotkeySpec>>>,
    desired_version: Arc<AtomicU64>,
    suppression: Arc<HotkeySuppression>,
    callback: Arc<dyn Fn(GlobalHotkeyTrigger) + Send + Sync>,
) {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        tracing::debug!("X11 global hotkeys inactive: no X11 display reachable");
        return;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return;
    };
    let root = screen.root;
    let fd = conn.stream().as_raw_fd();

    let mut applied_version: u64 = 0;
    let mut applied_specs: Vec<X11HotkeySpec> = Vec::new();

    while !stop.load(Ordering::Acquire) {
        let target_version = desired_version.load(Ordering::Acquire);
        if target_version != applied_version {
            ungrab_specs(&conn, root, &applied_specs);
            applied_specs = desired_specs
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            grab_specs(&conn, root, &applied_specs);
            let _ = conn.flush();
            applied_version = target_version;
        }

        // Drain any already-buffered X11 events before polling the socket.
        loop {
            match conn.poll_for_event() {
                Ok(Some(Event::KeyPress(ev))) => {
                    if suppression.is_suppressed() {
                        continue;
                    }
                    if let Some(trigger) =
                        match_x11_keypress(&applied_specs, ev.detail, ev.state.bits())
                    {
                        callback(trigger);
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(err) => {
                    tracing::warn!("X11 global hotkey connection closed: {err}");
                    return;
                }
            }
        }

        // Bounded poll so stop() and shortcut updates are observed promptly without busy-waiting.
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` points to a single valid `pollfd` struct for the duration of the syscall.
        let ready = unsafe { libc::poll(&mut pfd, 1, 150) };
        if ready < 0 {
            let errno = std::io::Error::last_os_error().raw_os_error();
            if errno == Some(libc::EINTR) {
                continue;
            }
            break;
        }
        if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
            break;
        }
    }

    ungrab_specs(&conn, root, &applied_specs);
    let _ = conn.flush();
}

fn grab_specs(conn: &RustConnection, root: u32, specs: &[X11HotkeySpec]) {
    for spec in specs {
        for &lock_mask in &IGNORED_LOCK_PERMUTATIONS {
            let mods = ModMask::from(spec.modifier_mask | lock_mask);
            let _ = conn.grab_key(
                false,
                root,
                mods,
                spec.keycode,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            );
        }
    }
}

fn ungrab_specs(conn: &RustConnection, root: u32, specs: &[X11HotkeySpec]) {
    for spec in specs {
        for &lock_mask in &IGNORED_LOCK_PERMUTATIONS {
            let mods = ModMask::from(spec.modifier_mask | lock_mask);
            let _ = conn.ungrab_key(spec.keycode, root, mods);
        }
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_ui_core::ShortcutBindingViewModel;

    use super::*;

    fn mk_key(code: i32, raw_code: u32, label: &str, is_modifier: bool) -> ShortcutKeyViewModel {
        ShortcutKeyViewModel {
            code,
            raw_code,
            label: label.to_owned(),
            is_modifier,
        }
    }

    #[test]
    fn compile_skips_paste_and_reserved_conflicts_and_maps_modifiers() {
        let snapshot = ShortcutsSnapshot {
            revision: 1,
            bindings: vec![
                ShortcutBindingViewModel {
                    action: ShortcutAction::Paste,
                    keys: vec![
                        mk_key(VC_CONTROL, 37, "Ctrl", true),
                        mk_key(47, 55, "V", false),
                    ],
                    has_reserved_paste_conflict: false,
                },
                ShortcutBindingViewModel {
                    action: ShortcutAction::ShowSearch,
                    keys: vec![
                        mk_key(VC_CONTROL, 37, "Ctrl", true),
                        mk_key(VC_ALT, 64, "Alt", true),
                        mk_key(47, 55, "V", false),
                    ],
                    has_reserved_paste_conflict: false,
                },
                ShortcutBindingViewModel {
                    action: ShortcutAction::ShowMain,
                    keys: vec![
                        mk_key(VC_CONTROL, 37, "Ctrl", true),
                        mk_key(47, 55, "V", false),
                    ],
                    has_reserved_paste_conflict: true,
                },
                ShortcutBindingViewModel {
                    action: ShortcutAction::ToggleEncrypt,
                    keys: vec![
                        mk_key(VC_META, 117, "Super", true),
                        mk_key(18, 26, "E", false),
                    ],
                    has_reserved_paste_conflict: false,
                },
            ],
        };

        let specs = compile_x11_hotkeys(&snapshot);
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].action, ShortcutAction::ShowSearch);
        assert_eq!(specs[0].keycode, 55);
        assert_eq!(specs[0].modifier_mask, MOD_CONTROL | MOD_ALT);
        assert_eq!(
            specs[0].watched_modifier_keycodes,
            vec![
                X11_KEYCODE_CTRL_L,
                X11_KEYCODE_CTRL_R,
                X11_KEYCODE_ALT_L,
                X11_KEYCODE_ALT_R
            ]
        );
        assert_eq!(specs[1].action, ShortcutAction::ToggleEncrypt);
        assert_eq!(specs[1].keycode, 26);
        assert_eq!(specs[1].modifier_mask, MOD_SUPER);
    }

    #[test]
    fn match_x11_keypress_ignores_capslock_and_numlock() {
        let specs = vec![X11HotkeySpec {
            action: ShortcutAction::ShowSearch,
            keycode: 55,
            modifier_mask: MOD_CONTROL | MOD_ALT,
            watched_modifier_keycodes: vec![X11_KEYCODE_CTRL_L, X11_KEYCODE_ALT_L],
        }];

        // With CapsLock + NumLock active
        let state = MOD_CONTROL | MOD_ALT | MOD_LOCK | MOD_NUMLOCK;
        let hit = match_x11_keypress(&specs, 55, state).expect("should match with lock bits");
        assert_eq!(hit.action, ShortcutAction::ShowSearch);

        // Extra Shift bit must NOT match
        assert!(match_x11_keypress(&specs, 55, MOD_CONTROL | MOD_ALT | MOD_SHIFT).is_none());
    }

    #[test]
    fn extract_paste_shortcut_uses_custom_binding_and_maps_super_for_xtest() {
        let snapshot = ShortcutsSnapshot {
            revision: 2,
            bindings: vec![ShortcutBindingViewModel {
                action: ShortcutAction::Paste,
                keys: vec![
                    mk_key(VC_CONTROL, 37, "Ctrl", true),
                    mk_key(VC_SHIFT, 50, "Shift", true),
                    mk_key(47, 55, "V", false),
                ],
                has_reserved_paste_conflict: false,
            }],
        };
        let (kcs, label) = extract_paste_shortcut(&snapshot);
        assert_eq!(kcs, vec![X11_KEYCODE_CTRL_L, X11_KEYCODE_SHIFT_L, 55]);
        assert_eq!(label, "Ctrl+Shift+V");

        let super_key = mk_key(VC_META, 117, "Super", true);
        assert_eq!(
            x11_xtest_keycode_for_key(&super_key),
            Some(X11_KEYCODE_SUPER_L)
        );
    }

    #[test]
    fn suppression_window_expires_cleanly() {
        let sup = HotkeySuppression::new();
        assert!(!sup.is_suppressed());
        sup.suppress_for(Duration::from_millis(200));
        assert!(sup.is_suppressed());
        assert!(!sup.is_suppressed_at(Instant::now() + Duration::from_millis(500)));
    }
}
