//! Pure-Rust X11 global hotkey registration and dispatch (`x11rb`).
//!
//! Mirrors Kotlin `DesktopGlobalListener` + `DesktopShortcutKeysListener` on X11 sessions:
//! - Maps CrossPaste's persisted `VC_*` logical key codes to X11 KeySyms and resolves actual
//!   keycodes against the active X server keyboard mapping (`GetKeyboardMapping`), refreshing
//!   automatically on `MappingNotify` (avoiding legacy XFree86 `raw_code` mismatches such as
//!   Enter=108 vs evdev Enter=36).
//! - Compiles [`ShortcutsSnapshot`] into X11 `GrabKey` registrations, skipping the reserved
//!   system `paste` shortcut, bare `Esc`, and any binding flagged `has_reserved_paste_conflict`,
//!   while supporting standalone function keys `F1..F20`.
//! - Grabs across all CapsLock/NumLock modifier permutations (`0`, `LOCK`, `M2`, `LOCK | M2`) and
//!   checks each `GrabKey` reply for `BadAccess` conflicts, reporting failed actions back to the
//!   Shortcuts settings page.
//! - Filters X11 auto-repeat key presses so holding a shortcut fires once per physical press, and
//!   includes both the trigger primary keycode and all modifier keycodes in
//!   `watched_release_keycodes` so synthetic paste waits until the passive X11 grab fully ends.
//! - Supports live re-registration, temporary pause during the shortcut-capture dialog
//!   (`set_paused`), and a paste-injection suppression window (`begin_paste_suppression`).

use std::collections::{HashMap, HashSet, VecDeque};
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
const VC_ESCAPE: i32 = 1;
const VC_1: i32 = 2;
const VC_2: i32 = 3;
const VC_3: i32 = 4;
const VC_4: i32 = 5;
const VC_5: i32 = 6;
const VC_6: i32 = 7;
const VC_7: i32 = 8;
const VC_8: i32 = 9;
const VC_9: i32 = 10;
const VC_0: i32 = 11;
const VC_MINUS: i32 = 12;
const VC_EQUALS: i32 = 13;
const VC_BACKSPACE: i32 = 14;
const VC_TAB: i32 = 15;
const VC_Q: i32 = 16;
const VC_W: i32 = 17;
const VC_E: i32 = 18;
const VC_R: i32 = 19;
const VC_T: i32 = 20;
const VC_Y: i32 = 21;
const VC_U: i32 = 22;
const VC_I: i32 = 23;
const VC_O: i32 = 24;
const VC_P: i32 = 25;
const VC_OPEN_BRACKET: i32 = 26;
const VC_CLOSE_BRACKET: i32 = 27;
const VC_ENTER: i32 = 28;
const VC_CONTROL: i32 = 29;
const VC_A: i32 = 30;
const VC_S: i32 = 31;
const VC_D: i32 = 32;
const VC_F: i32 = 33;
const VC_G: i32 = 34;
const VC_H: i32 = 35;
const VC_J: i32 = 36;
const VC_K: i32 = 37;
const VC_L: i32 = 38;
const VC_SEMICOLON: i32 = 39;
const VC_QUOTE: i32 = 40;
const VC_BACKQUOTE: i32 = 41;
const VC_SHIFT: i32 = 42;
const VC_BACK_SLASH: i32 = 43;
const VC_Z: i32 = 44;
const VC_X: i32 = 45;
const VC_C: i32 = 46;
const VC_V: i32 = 47;
const VC_B: i32 = 48;
const VC_N: i32 = 49;
const VC_M: i32 = 50;
const VC_COMMA: i32 = 51;
const VC_PERIOD: i32 = 52;
const VC_SLASH: i32 = 53;
const VC_ALT: i32 = 56;
const VC_SPACE: i32 = 57;
const VC_F1: i32 = 59;
const VC_F2: i32 = 60;
const VC_F3: i32 = 61;
const VC_F4: i32 = 62;
const VC_F5: i32 = 63;
const VC_F6: i32 = 64;
const VC_F7: i32 = 65;
const VC_F8: i32 = 66;
const VC_F9: i32 = 67;
const VC_F10: i32 = 68;
const VC_F11: i32 = 87;
const VC_F12: i32 = 88;
const VC_F13: i32 = 91;
const VC_F14: i32 = 92;
const VC_F15: i32 = 93;
const VC_F16: i32 = 99;
const VC_F17: i32 = 100;
const VC_F18: i32 = 101;
const VC_F19: i32 = 102;
const VC_F20: i32 = 103;
const VC_DELETE: i32 = 3667;
const VC_META: i32 = 3675;
const VC_UP: i32 = 57416;
const VC_LEFT: i32 = 57419;
const VC_RIGHT: i32 = 57421;
const VC_DOWN: i32 = 57424;

// Standard X11 KeySyms (`X11/keysymdef.h`).
const XK_BACKSPACE: u32 = 0xFF08;
const XK_TAB: u32 = 0xFF09;
const XK_RETURN: u32 = 0xFF0D;
const XK_ESCAPE: u32 = 0xFF1B;
const XK_DELETE: u32 = 0xFFFF;
const XK_LEFT: u32 = 0xFF51;
const XK_UP: u32 = 0xFF52;
const XK_RIGHT: u32 = 0xFF53;
const XK_DOWN: u32 = 0xFF54;
const XK_F1: u32 = 0xFFBE;
const XK_F2: u32 = 0xFFBF;
const XK_F3: u32 = 0xFFC0;
const XK_F4: u32 = 0xFFC1;
const XK_F5: u32 = 0xFFC2;
const XK_F6: u32 = 0xFFC3;
const XK_F7: u32 = 0xFFC4;
const XK_F8: u32 = 0xFFC5;
const XK_F9: u32 = 0xFFC6;
const XK_F10: u32 = 0xFFC7;
const XK_F11: u32 = 0xFFC8;
const XK_F12: u32 = 0xFFC9;
const XK_F13: u32 = 0xFFCA;
const XK_F14: u32 = 0xFFCB;
const XK_F15: u32 = 0xFFCC;
const XK_F16: u32 = 0xFFCD;
const XK_F17: u32 = 0xFFCE;
const XK_F18: u32 = 0xFFCF;
const XK_F19: u32 = 0xFFD0;
const XK_F20: u32 = 0xFFD1;
const XK_SHIFT_L: u32 = 0xFFE1;
const XK_SHIFT_R: u32 = 0xFFE2;
const XK_CONTROL_L: u32 = 0xFFE3;
const XK_CONTROL_R: u32 = 0xFFE4;
const XK_ALT_L: u32 = 0xFFE9;
const XK_ALT_R: u32 = 0xFFEA;
const XK_SUPER_L: u32 = 0xFFEB;
const XK_SUPER_R: u32 = 0xFFEC;

// Standard Linux evdev X11 fallback keycodes (used when X server keymap is unavailable).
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

/// Modifier bits relevant to shortcut matching (ignores CapsLock, NumLock, ScrollLock, pointer bits).
const RELEVANT_MOD_MASK: u16 = MOD_SHIFT | MOD_CONTROL | MOD_ALT | MOD_SUPER;

/// Lock-key permutations grabbed for every shortcut so CapsLock/NumLock never break hotkeys.
const IGNORED_LOCK_PERMUTATIONS: [u16; 4] = [0, MOD_LOCK, MOD_NUMLOCK, MOD_LOCK | MOD_NUMLOCK];

/// Snapshot of an X server's keyboard mapping (`GetKeyboardMapping`) for resolving logical `VC_*`
/// shortcut keys to the live server's physical keycodes.
#[derive(Debug, Clone, Default)]
pub struct X11KeymapResolver {
    min_keycode: u8,
    keysyms_per_keycode: usize,
    keysyms: Vec<u32>,
}

impl X11KeymapResolver {
    /// Builds a resolver from raw X11 `GetKeyboardMapping` data (also used by unit tests).
    pub fn from_raw(min_keycode: u8, keysyms_per_keycode: usize, keysyms: Vec<u32>) -> Self {
        Self {
            min_keycode,
            keysyms_per_keycode,
            keysyms,
        }
    }

    /// Queries the live keyboard mapping from an existing X11 connection.
    pub fn from_connection(conn: &RustConnection) -> Option<Self> {
        let min_kc = conn.setup().min_keycode;
        let max_kc = conn.setup().max_keycode;
        if max_kc < min_kc {
            return None;
        }
        let count = max_kc - min_kc + 1;
        let reply = conn
            .get_keyboard_mapping(min_kc, count)
            .ok()?
            .reply()
            .ok()?;
        let per_kc = usize::from(reply.keysyms_per_keycode);
        if per_kc == 0 {
            return None;
        }
        Some(Self {
            min_keycode: min_kc,
            keysyms_per_keycode: per_kc,
            keysyms: reply.keysyms,
        })
    }

    /// Connects briefly to the current X11 server to snapshot its keyboard mapping.
    pub fn connect_current() -> Option<Self> {
        let (conn, _) = RustConnection::connect(None).ok()?;
        Self::from_connection(&conn)
    }

    /// Resolves an X11 keycode for `keysym` matching only the specified X11 keymap column(s).
    ///
    /// Restricting columns prevents a shifted/AltGr symbol (e.g. `4` on French AZERTY keycode 13
    /// column 1, where column 0 is `'`) from being silently collapsed into an unshifted grab.
    pub fn keycode_for_keysym_in_columns(&self, keysym: u32, columns: &[usize]) -> Option<u8> {
        if self.keysyms_per_keycode == 0 || keysym == 0 {
            return None;
        }
        let num_codes = self.keysyms.len() / self.keysyms_per_keycode;
        for &col in columns {
            if col >= self.keysyms_per_keycode {
                continue;
            }
            for idx in 0..num_codes {
                if self.keysyms[idx * self.keysyms_per_keycode + col] == keysym {
                    return u8::try_from(usize::from(self.min_keycode) + idx).ok();
                }
            }
        }
        None
    }

    /// Collects all X11 keycodes bound to any keysym in `targets` (used for left+right modifier pairs).
    pub fn keycodes_for_keysyms(&self, targets: &[u32]) -> Vec<u8> {
        let mut out = Vec::new();
        if self.keysyms_per_keycode == 0 {
            return out;
        }
        let num_codes = self.keysyms.len() / self.keysyms_per_keycode;
        for idx in 0..num_codes {
            let start = idx * self.keysyms_per_keycode;
            let row = &self.keysyms[start..start + self.keysyms_per_keycode];
            if targets.iter().any(|&ks| ks != 0 && row.contains(&ks))
                && let Ok(kc) = u8::try_from(usize::from(self.min_keycode) + idx)
                && !out.contains(&kc)
            {
                out.push(kc);
            }
        }
        out
    }

    /// Resolves a CrossPaste logical `VC_*` code to a live X11 keycode respecting whether the
    /// shortcut combination includes `Shift` (`has_shift`):
    /// - ASCII letters (`a`–`z`) always resolve on the base column (`col 0`, matching lowercase or
    ///   uppercase keysym) regardless of `has_shift`, because `Ctrl+V` and `Ctrl+Shift+V` target
    ///   the same physical key.
    /// - Non-letter symbols (digits, punctuation) require `col 0` when `has_shift` is `false` so
    ///   symbols that need Shift or AltGr on layouts such as French AZERTY are never collapsed
    ///   onto an unshifted keycode. When `has_shift` is `true`, prefers `col 1` (shifted level)
    ///   and falls back to `col 0` (e.g. `Ctrl+Shift+4` on US QWERTY), never matching AltGr
    ///   levels (`col >= 2`).
    /// - Special/control/function/modifier keys resolve on `col 0`.
    /// - Falls back to standard Linux evdev keycodes only when no live X11 keymap was loaded.
    pub fn resolve_vc_keycode(&self, vc_code: i32, has_shift: bool) -> Option<u8> {
        let ks = vc_to_x11_keysym(vc_code)?;
        if self.keysyms_per_keycode == 0 {
            return evdev_fallback_keycode(vc_code);
        }
        if (b'a' as u32..=b'z' as u32).contains(&ks) {
            return self
                .keycode_for_keysym_in_columns(ks, &[0])
                .or_else(|| self.keycode_for_keysym_in_columns(ks - 32, &[0]));
        }
        if is_layout_shiftable_symbol_keysym(ks) {
            return if has_shift {
                self.keycode_for_keysym_in_columns(ks, &[1, 0])
            } else {
                self.keycode_for_keysym_in_columns(ks, &[0])
            };
        }
        self.keycode_for_keysym_in_columns(ks, &[0])
    }

    /// Resolves all physical keycodes (left + right) for a modifier `VC_*` code.
    pub fn resolve_modifier_keycodes(&self, vc_code: i32) -> Vec<u8> {
        let pair: &[u32] = match vc_code {
            VC_CONTROL => &[XK_CONTROL_L, XK_CONTROL_R],
            VC_SHIFT => &[XK_SHIFT_L, XK_SHIFT_R],
            VC_ALT => &[XK_ALT_L, XK_ALT_R],
            VC_META => &[XK_SUPER_L, XK_SUPER_R],
            _ => return Vec::new(),
        };
        if self.keysyms_per_keycode > 0 {
            let resolved = self.keycodes_for_keysyms(pair);
            if !resolved.is_empty() {
                return resolved;
            }
        }
        match vc_code {
            VC_CONTROL => vec![X11_KEYCODE_CTRL_L, X11_KEYCODE_CTRL_R],
            VC_SHIFT => vec![X11_KEYCODE_SHIFT_L, X11_KEYCODE_SHIFT_R],
            VC_ALT => vec![X11_KEYCODE_ALT_L, X11_KEYCODE_ALT_R],
            VC_META => vec![X11_KEYCODE_SUPER_L, X11_KEYCODE_SUPER_R],
            _ => Vec::new(),
        }
    }
}

/// Maps CrossPaste's persisted `VC_*` code to its standard X11 KeySym (`X11/keysymdef.h`).
pub const fn vc_to_x11_keysym(vc_code: i32) -> Option<u32> {
    match vc_code {
        VC_ESCAPE => Some(XK_ESCAPE),
        VC_ENTER => Some(XK_RETURN),
        VC_DELETE => Some(XK_DELETE),
        VC_BACKSPACE => Some(XK_BACKSPACE),
        VC_TAB => Some(XK_TAB),
        VC_SPACE => Some(b' ' as u32),
        VC_BACKQUOTE => Some(b'`' as u32),
        VC_UP => Some(XK_UP),
        VC_DOWN => Some(XK_DOWN),
        VC_LEFT => Some(XK_LEFT),
        VC_RIGHT => Some(XK_RIGHT),
        VC_CONTROL => Some(XK_CONTROL_L),
        VC_ALT => Some(XK_ALT_L),
        VC_SHIFT => Some(XK_SHIFT_L),
        VC_META => Some(XK_SUPER_L),
        VC_COMMA => Some(b',' as u32),
        VC_PERIOD => Some(b'.' as u32),
        VC_SLASH => Some(b'/' as u32),
        VC_SEMICOLON => Some(b';' as u32),
        VC_QUOTE => Some(b'\'' as u32),
        VC_OPEN_BRACKET => Some(b'[' as u32),
        VC_CLOSE_BRACKET => Some(b']' as u32),
        VC_BACK_SLASH => Some(b'\\' as u32),
        VC_EQUALS => Some(b'=' as u32),
        VC_MINUS => Some(b'-' as u32),
        VC_F1 => Some(XK_F1),
        VC_F2 => Some(XK_F2),
        VC_F3 => Some(XK_F3),
        VC_F4 => Some(XK_F4),
        VC_F5 => Some(XK_F5),
        VC_F6 => Some(XK_F6),
        VC_F7 => Some(XK_F7),
        VC_F8 => Some(XK_F8),
        VC_F9 => Some(XK_F9),
        VC_F10 => Some(XK_F10),
        VC_F11 => Some(XK_F11),
        VC_F12 => Some(XK_F12),
        VC_F13 => Some(XK_F13),
        VC_F14 => Some(XK_F14),
        VC_F15 => Some(XK_F15),
        VC_F16 => Some(XK_F16),
        VC_F17 => Some(XK_F17),
        VC_F18 => Some(XK_F18),
        VC_F19 => Some(XK_F19),
        VC_F20 => Some(XK_F20),
        VC_0 => Some(b'0' as u32),
        VC_1 => Some(b'1' as u32),
        VC_2 => Some(b'2' as u32),
        VC_3 => Some(b'3' as u32),
        VC_4 => Some(b'4' as u32),
        VC_5 => Some(b'5' as u32),
        VC_6 => Some(b'6' as u32),
        VC_7 => Some(b'7' as u32),
        VC_8 => Some(b'8' as u32),
        VC_9 => Some(b'9' as u32),
        VC_A => Some(b'a' as u32),
        VC_B => Some(b'b' as u32),
        VC_C => Some(b'c' as u32),
        VC_D => Some(b'd' as u32),
        VC_E => Some(b'e' as u32),
        VC_F => Some(b'f' as u32),
        VC_G => Some(b'g' as u32),
        VC_H => Some(b'h' as u32),
        VC_I => Some(b'i' as u32),
        VC_J => Some(b'j' as u32),
        VC_K => Some(b'k' as u32),
        VC_L => Some(b'l' as u32),
        VC_M => Some(b'm' as u32),
        VC_N => Some(b'n' as u32),
        VC_O => Some(b'o' as u32),
        VC_P => Some(b'p' as u32),
        VC_Q => Some(b'q' as u32),
        VC_R => Some(b'r' as u32),
        VC_S => Some(b's' as u32),
        VC_T => Some(b't' as u32),
        VC_U => Some(b'u' as u32),
        VC_V => Some(b'v' as u32),
        VC_W => Some(b'w' as u32),
        VC_X => Some(b'x' as u32),
        VC_Y => Some(b'y' as u32),
        VC_Z => Some(b'z' as u32),
        _ => None,
    }
}

/// Standard Linux evdev X11 keycodes (`evdev + 8`), used only when no live X server keymap is
/// available (e.g. offline unit tests or Wayland-only fallback).
pub const fn evdev_fallback_keycode(vc_code: i32) -> Option<u8> {
    match vc_code {
        VC_ESCAPE => Some(9),
        VC_1 => Some(10),
        VC_2 => Some(11),
        VC_3 => Some(12),
        VC_4 => Some(13),
        VC_5 => Some(14),
        VC_6 => Some(15),
        VC_7 => Some(16),
        VC_8 => Some(17),
        VC_9 => Some(18),
        VC_0 => Some(19),
        VC_MINUS => Some(20),
        VC_EQUALS => Some(21),
        VC_BACKSPACE => Some(22),
        VC_TAB => Some(23),
        VC_Q => Some(24),
        VC_W => Some(25),
        VC_E => Some(26),
        VC_R => Some(27),
        VC_T => Some(28),
        VC_Y => Some(29),
        VC_U => Some(30),
        VC_I => Some(31),
        VC_O => Some(32),
        VC_P => Some(33),
        VC_OPEN_BRACKET => Some(34),
        VC_CLOSE_BRACKET => Some(35),
        VC_ENTER => Some(36),
        VC_CONTROL => Some(X11_KEYCODE_CTRL_L),
        VC_A => Some(38),
        VC_S => Some(39),
        VC_D => Some(40),
        VC_F => Some(41),
        VC_G => Some(42),
        VC_H => Some(43),
        VC_J => Some(44),
        VC_K => Some(45),
        VC_L => Some(46),
        VC_SEMICOLON => Some(47),
        VC_QUOTE => Some(48),
        VC_BACKQUOTE => Some(49),
        VC_SHIFT => Some(X11_KEYCODE_SHIFT_L),
        VC_BACK_SLASH => Some(51),
        VC_Z => Some(52),
        VC_X => Some(53),
        VC_C => Some(54),
        VC_V => Some(X11_KEYCODE_V),
        VC_B => Some(56),
        VC_N => Some(57),
        VC_M => Some(58),
        VC_COMMA => Some(59),
        VC_PERIOD => Some(60),
        VC_SLASH => Some(61),
        VC_ALT => Some(X11_KEYCODE_ALT_L),
        VC_SPACE => Some(65),
        VC_F1 => Some(67),
        VC_F2 => Some(68),
        VC_F3 => Some(69),
        VC_F4 => Some(70),
        VC_F5 => Some(71),
        VC_F6 => Some(72),
        VC_F7 => Some(73),
        VC_F8 => Some(74),
        VC_F9 => Some(75),
        VC_F10 => Some(76),
        VC_F11 => Some(95),
        VC_F12 => Some(96),
        VC_UP => Some(111),
        VC_LEFT => Some(113),
        VC_RIGHT => Some(114),
        VC_DOWN => Some(116),
        VC_DELETE => Some(119),
        VC_META => Some(X11_KEYCODE_SUPER_L),
        VC_F13 => Some(191),
        VC_F14 => Some(192),
        VC_F15 => Some(193),
        VC_F16 => Some(194),
        VC_F17 => Some(195),
        VC_F18 => Some(196),
        VC_F19 => Some(197),
        VC_F20 => Some(198),
        _ => None,
    }
}

/// Returns `true` when `vc_code` is a standalone function key (`F1..F20`) that Settings allows
/// binding without modifier keys (matching `is_valid_shortcut_combination`).
pub const fn is_standalone_function_key(vc_code: i32) -> bool {
    matches!(
        vc_code,
        VC_F1
            | VC_F2
            | VC_F3
            | VC_F4
            | VC_F5
            | VC_F6
            | VC_F7
            | VC_F8
            | VC_F9
            | VC_F10
            | VC_F11
            | VC_F12
            | VC_F13
            | VC_F14
            | VC_F15
            | VC_F16
            | VC_F17
            | VC_F18
            | VC_F19
            | VC_F20
    )
}

/// One compiled X11 global hotkey registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct X11HotkeySpec {
    pub action: ShortcutAction,
    pub keycode: u8,
    pub modifier_mask: u16,
    /// Primary trigger keycode + left/right modifier keycodes to wait on before injecting
    /// synthetic paste keystrokes (prevents passive X11 grab from swallowing XTEST paste keys).
    pub watched_release_keycodes: Vec<u8>,
}

/// Event delivered to the GTK main thread when a global X11 hotkey fires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalHotkeyTrigger {
    pub action: ShortcutAction,
    pub watched_release_keycodes: Vec<u8>,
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

const fn is_layout_shiftable_symbol_keysym(keysym: u32) -> bool {
    matches!(
        keysym,
        0x30..=0x39 /* 0..=9 */
            | 0x27 /* ' */
            | 0x2C /* , */
            | 0x2D /* - */
            | 0x2E /* . */
            | 0x2F /* / */
            | 0x3B /* ; */
            | 0x3D /* = */
            | 0x5B /* [ */
            | 0x5C /* \ */
            | 0x5D /* ] */
            | 0x60 /* ` */
    )
}

/// Output of compiling a [`ShortcutsSnapshot`] against a live [`X11KeymapResolver`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompiledX11Hotkeys {
    pub specs: Vec<X11HotkeySpec>,
    /// Actions that could not be mapped cleanly under the current keyboard layout (e.g. symbol
    /// requires a modifier absent from the binding, or two bindings collapse to the same
    /// `(keycode, modifier_mask)` on the active layout).
    pub failed: HashSet<ShortcutAction>,
}

/// Extracts the configured system `paste` shortcut's X11 XTEST keycodes and display label using
/// `resolver` (defaults to `Ctrl+V` when missing or empty).
pub fn extract_paste_shortcut_with_resolver(
    snapshot: &ShortcutsSnapshot,
    resolver: &X11KeymapResolver,
) -> (Vec<u8>, String) {
    if let Some(binding) = snapshot
        .bindings
        .iter()
        .find(|b| b.action == ShortcutAction::Paste)
        && !binding.keys.is_empty()
    {
        let has_shift = binding
            .keys
            .iter()
            .any(|k| k.is_modifier && k.code == VC_SHIFT);
        let keycodes: Vec<u8> = binding
            .keys
            .iter()
            .filter_map(|k| resolver.resolve_vc_keycode(k.code, has_shift))
            .collect();
        let label = binding
            .keys
            .iter()
            .map(|k| k.label.as_str())
            .collect::<Vec<_>>()
            .join("+");
        if keycodes.len() == binding.keys.len() && !label.is_empty() {
            return (keycodes, label);
        }
    }
    let ctrl = resolver
        .resolve_vc_keycode(VC_CONTROL, false)
        .unwrap_or(X11_KEYCODE_CTRL_L);
    let v = resolver
        .resolve_vc_keycode(VC_V, false)
        .unwrap_or(X11_KEYCODE_V);
    (vec![ctrl, v], "Ctrl+V".to_owned())
}

/// Extracts the configured system `paste` shortcut resolved against the live X11 keyboard mapping
/// (falling back to standard evdev keycodes if X11 is unreachable).
pub fn extract_paste_shortcut(snapshot: &ShortcutsSnapshot) -> (Vec<u8>, String) {
    let resolver = X11KeymapResolver::connect_current().unwrap_or_default();
    extract_paste_shortcut_with_resolver(snapshot, &resolver)
}

/// Resolves all physical X11 keycodes for Ctrl (left + right) using the live keyboard mapping.
pub fn ctrl_release_keycodes() -> Vec<u8> {
    let resolver = X11KeymapResolver::connect_current().unwrap_or_default();
    resolver.resolve_modifier_keycodes(VC_CONTROL)
}

/// Compiles all registerable global hotkeys from a [`ShortcutsSnapshot`] using `resolver`.
///
/// - Skips `ShortcutAction::Paste`, `has_reserved_paste_conflict`, empty bindings, and bare
///   non-function keys (such as bare `Esc`, which stays local to CrossPaste windows).
/// - Marks any otherwise valid binding whose primary symbol cannot be produced on the current
///   keyboard layout with the binding's modifiers in [`CompiledX11Hotkeys::failed`].
/// - Detects duplicate `(keycode, modifier_mask)` collisions produced by layout remapping (which
///   X11 would otherwise silently overwrite within the same client connection), dropping colliding
///   grabs and reporting all colliding actions in [`CompiledX11Hotkeys::failed`].
pub fn compile_x11_hotkeys_with_resolver(
    snapshot: &ShortcutsSnapshot,
    resolver: &X11KeymapResolver,
) -> CompiledX11Hotkeys {
    let mut candidate_specs = Vec::new();
    let mut failed = HashSet::new();

    for binding in &snapshot.bindings {
        if binding.action == ShortcutAction::Paste
            || binding.has_reserved_paste_conflict
            || binding.keys.is_empty()
        {
            continue;
        }
        let mut modifier_mask: u16 = 0;
        let mut primary_vc: Option<i32> = None;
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
                if primary_vc.is_some() {
                    invalid = true;
                    break;
                }
                primary_vc = Some(key.code);
            }
        }

        if invalid {
            continue;
        }
        let Some(primary_vc) = primary_vc else {
            continue;
        };
        // Require at least one modifier EXCEPT for standalone function keys (F1..F20).
        // Bare Esc remains handled locally inside CrossPaste windows.
        if modifier_mask == 0 && !is_standalone_function_key(primary_vc) {
            continue;
        }

        let has_shift = (modifier_mask & MOD_SHIFT) != 0;
        let Some(keycode) = resolver
            .resolve_vc_keycode(primary_vc, has_shift)
            .filter(|&kc| kc != 0)
        else {
            failed.insert(binding.action);
            continue;
        };

        let mut watched_release_keycodes = vec![keycode];
        for key in &binding.keys {
            if key.is_modifier {
                for kc in resolver.resolve_modifier_keycodes(key.code) {
                    if !watched_release_keycodes.contains(&kc) {
                        watched_release_keycodes.push(kc);
                    }
                }
            }
        }

        candidate_specs.push(X11HotkeySpec {
            action: binding.action,
            keycode,
            modifier_mask,
            watched_release_keycodes,
        });
    }

    // Detect duplicate `(keycode, modifier_mask)` pairs within our own connection: X11 allows a
    // client to silently overwrite its own passive grab without returning `BadAccess`.
    let mut counts: HashMap<(u8, u16), usize> = HashMap::new();
    for spec in &candidate_specs {
        *counts
            .entry((spec.keycode, spec.modifier_mask))
            .or_insert(0) += 1;
    }

    let mut specs = Vec::with_capacity(candidate_specs.len());
    for spec in candidate_specs {
        if counts
            .get(&(spec.keycode, spec.modifier_mask))
            .copied()
            .unwrap_or(0)
            > 1
        {
            failed.insert(spec.action);
        } else {
            specs.push(spec);
        }
    }

    CompiledX11Hotkeys { specs, failed }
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
            watched_release_keycodes: s.watched_release_keycodes.clone(),
        })
}

/// Tracks physically held hotkey trigger keys so X11 key auto-repeat never fires an action
/// multiple times during a single physical press.
#[derive(Debug, Default)]
pub struct RepeatFilter {
    pressed: HashSet<u8>,
}

impl RepeatFilter {
    /// Records a `KeyPress` for `keycode`; returns `true` only on the initial physical press.
    pub fn on_key_press(&mut self, keycode: u8) -> bool {
        self.pressed.insert(keycode)
    }

    /// Records a real (non-auto-repeat) `KeyRelease` for `keycode`.
    pub fn on_key_release(&mut self, keycode: u8) {
        self.pressed.remove(&keycode);
    }

    pub fn clear(&mut self) {
        self.pressed.clear();
    }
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
    paused: Arc<AtomicBool>,
    desired_snapshot: Arc<Mutex<ShortcutsSnapshot>>,
    desired_version: Arc<AtomicU64>,
    suppression: Arc<HotkeySuppression>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl X11HotkeyService {
    /// Spawns the X11 global hotkey thread with `initial_snapshot`.
    ///
    /// - `on_trigger` is called on the background thread when a grabbed hotkey fires.
    /// - `on_conflicts_changed` is called whenever the set of actions that failed `GrabKey`
    ///   (e.g. `BadAccess` due to a window manager conflict) changes.
    pub fn start<F, C>(
        initial_snapshot: &ShortcutsSnapshot,
        on_trigger: F,
        on_conflicts_changed: C,
    ) -> Arc<Self>
    where
        F: Fn(GlobalHotkeyTrigger) + Send + Sync + 'static,
        C: Fn(HashSet<ShortcutAction>) + Send + Sync + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let desired_snapshot = Arc::new(Mutex::new(initial_snapshot.clone()));
        let desired_version = Arc::new(AtomicU64::new(1));
        let suppression = Arc::new(HotkeySuppression::new());

        let stop_bg = stop.clone();
        let paused_bg = paused.clone();
        let snap_bg = desired_snapshot.clone();
        let ver_bg = desired_version.clone();
        let sup_bg = suppression.clone();
        let trigger_cb: Arc<dyn Fn(GlobalHotkeyTrigger) + Send + Sync> = Arc::new(on_trigger);
        let conflict_cb: Arc<dyn Fn(HashSet<ShortcutAction>) + Send + Sync> =
            Arc::new(on_conflicts_changed);

        let handle = std::thread::Builder::new()
            .name("crosspaste-x11-hotkeys".into())
            .spawn(move || {
                run_x11_hotkey_loop(
                    stop_bg,
                    paused_bg,
                    snap_bg,
                    ver_bg,
                    sup_bg,
                    trigger_cb,
                    conflict_cb,
                );
            })
            .ok();

        Arc::new(Self {
            stop,
            paused,
            desired_snapshot,
            desired_version,
            suppression,
            thread: Mutex::new(handle),
        })
    }

    /// Updates grabbed hotkeys dynamically after the user edits bindings in Settings.
    pub fn update_shortcuts(&self, snapshot: &ShortcutsSnapshot) {
        *self
            .desired_snapshot
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = snapshot.clone();
        self.desired_version.fetch_add(1, Ordering::AcqRel);
    }

    /// Temporarily pauses or resumes global X11 grabs (used while the shortcut-capture modal is
    /// open so GTK receives already-assigned chords for conflict checking).
    pub fn set_paused(&self, paused: bool) {
        let prev = self.paused.swap(paused, Ordering::AcqRel);
        if prev != paused {
            self.desired_version.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// Returns the shared suppression controller so paste injectors can suppress hotkeys while
    /// synthesizing `Ctrl+V`.
    pub fn suppression(&self) -> Arc<HotkeySuppression> {
        self.suppression.clone()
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
    paused: Arc<AtomicBool>,
    desired_snapshot: Arc<Mutex<ShortcutsSnapshot>>,
    desired_version: Arc<AtomicU64>,
    suppression: Arc<HotkeySuppression>,
    trigger_cb: Arc<dyn Fn(GlobalHotkeyTrigger) + Send + Sync>,
    conflict_cb: Arc<dyn Fn(HashSet<ShortcutAction>) + Send + Sync>,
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

    let mut resolver = X11KeymapResolver::from_connection(&conn).unwrap_or_default();
    let mut applied_version: u64 = 0;
    let mut applied_specs: Vec<X11HotkeySpec> = Vec::new();
    let mut last_failed: HashSet<ShortcutAction> = HashSet::new();
    let mut repeat_filter = RepeatFilter::default();
    let mut pending_events: VecDeque<Event> = VecDeque::new();

    while !stop.load(Ordering::Acquire) {
        let target_version = desired_version.load(Ordering::Acquire);
        if target_version != applied_version {
            ungrab_specs(&conn, root, &applied_specs);
            applied_specs.clear();
            repeat_filter.clear();

            if !paused.load(Ordering::Acquire) {
                let snap = desired_snapshot
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                let compiled = compile_x11_hotkeys_with_resolver(&snap, &resolver);
                let (grabbed, mut failed) = grab_specs_checked(&conn, root, compiled.specs);
                failed.extend(compiled.failed);
                applied_specs = grabbed;
                if failed != last_failed {
                    last_failed = failed.clone();
                    conflict_cb(failed);
                }
            }
            let _ = conn.flush();
            applied_version = target_version;
        }

        // Drain all buffered events into our local queue so we can peek ahead for X11
        // auto-repeat KeyRelease+KeyPress pairs sharing the exact same (detail, time).
        loop {
            match conn.poll_for_event() {
                Ok(Some(ev)) => pending_events.push_back(ev),
                Ok(None) => break,
                Err(err) => {
                    tracing::warn!("X11 global hotkey connection closed: {err}");
                    return;
                }
            }
        }

        while let Some(ev) = pending_events.pop_front() {
            match ev {
                Event::MappingNotify(_) => {
                    if let Some(updated) = X11KeymapResolver::from_connection(&conn) {
                        resolver = updated;
                        // Force re-compile & re-grab on next iteration.
                        applied_version = 0;
                    }
                }
                Event::KeyRelease(rel) => {
                    // Standard X11 auto-repeat emits a synthetic KeyRelease immediately followed
                    // by a KeyPress with identical (detail, time). Ignore both to keep the key
                    // marked physically held until the genuine release arrives.
                    let is_autorepeat = matches!(
                        pending_events.front(),
                        Some(Event::KeyPress(next))
                            if next.detail == rel.detail && next.time == rel.time
                    );
                    if is_autorepeat {
                        let _ = pending_events.pop_front();
                    } else {
                        repeat_filter.on_key_release(rel.detail);
                    }
                }
                Event::KeyPress(press) => {
                    if suppression.is_suppressed() {
                        continue;
                    }
                    if let Some(trigger) =
                        match_x11_keypress(&applied_specs, press.detail, press.state.bits())
                        && repeat_filter.on_key_press(press.detail)
                    {
                        trigger_cb(trigger);
                    }
                }
                _ => {}
            }
        }

        // Bounded poll (60 ms) so pause/unpause, shortcut edits, and shutdown respond snappily.
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` points to a single valid `pollfd` struct for the duration of the syscall.
        let ready = unsafe { libc::poll(&mut pfd, 1, 60) };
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

/// Attempts to grab every compiled spec across all lock permutations, verifying each X11 reply.
/// If any permutation fails (e.g. `BadAccess` because the WM or another app already grabbed the
/// chord), rolls back partial grabs for that spec and records its `ShortcutAction` as failed.
fn grab_specs_checked(
    conn: &RustConnection,
    root: u32,
    specs: Vec<X11HotkeySpec>,
) -> (Vec<X11HotkeySpec>, HashSet<ShortcutAction>) {
    let mut grabbed = Vec::with_capacity(specs.len());
    let mut failed = HashSet::new();

    for spec in specs {
        let mut acquired_masks = Vec::with_capacity(IGNORED_LOCK_PERMUTATIONS.len());
        let mut spec_failed = false;

        for &lock_mask in &IGNORED_LOCK_PERMUTATIONS {
            let mods = ModMask::from(spec.modifier_mask | lock_mask);
            match conn.grab_key(
                false,
                root,
                mods,
                spec.keycode,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            ) {
                Ok(cookie) => match cookie.check() {
                    Ok(()) => acquired_masks.push(mods),
                    Err(err) => {
                        tracing::warn!(
                            action = spec.action.as_key(),
                            keycode = spec.keycode,
                            "X11 GrabKey conflict/failure: {err}"
                        );
                        spec_failed = true;
                        break;
                    }
                },
                Err(err) => {
                    tracing::warn!(
                        action = spec.action.as_key(),
                        keycode = spec.keycode,
                        "X11 GrabKey send failed: {err}"
                    );
                    spec_failed = true;
                    break;
                }
            }
        }

        if spec_failed {
            for mods in acquired_masks {
                let _ = conn.ungrab_key(spec.keycode, root, mods);
            }
            failed.insert(spec.action);
        } else {
            grabbed.push(spec);
        }
    }

    (grabbed, failed)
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

    fn fake_evdev_resolver() -> X11KeymapResolver {
        // Minimal X11 keymap matching modern Linux evdev:
        // keycode 36 = Return, 37 = Control_L, 50 = Shift_L, 55 = v, 64 = Alt_L,
        // 74 = F8, 105 = Control_R, 108 = Alt_R (NOT Return!), 111 = Up, 119 = Delete, 133 = Super_L
        let min_kc: u8 = 8;
        let max_kc: u8 = 140;
        let per_kc = 2usize;
        let count = usize::from(max_kc - min_kc + 1);
        let mut syms = vec![0u32; count * per_kc];
        let mut set = |kc: u8, ks: u32| {
            let idx = usize::from(kc - min_kc);
            syms[idx * per_kc] = ks;
        };
        set(9, XK_ESCAPE);
        set(26, b'e' as u32);
        set(36, XK_RETURN);
        set(37, XK_CONTROL_L);
        set(50, XK_SHIFT_L);
        set(55, b'v' as u32);
        set(62, XK_SHIFT_R);
        set(64, XK_ALT_L);
        set(74, XK_F8);
        set(105, XK_CONTROL_R);
        set(108, XK_ALT_R);
        set(111, XK_UP);
        set(119, XK_DELETE);
        set(133, XK_SUPER_L);
        set(134, XK_SUPER_R);
        X11KeymapResolver::from_raw(min_kc, per_kc, syms)
    }

    #[test]
    fn resolves_live_x11_keymap_instead_of_legacy_raw_code() {
        let resolver = fake_evdev_resolver();
        // Legacy catalog has raw_code 108 for Enter and 107 for Delete, which would collide with
        // Alt_R on evdev; resolver must return live server keycodes 36 and 119.
        let snapshot = ShortcutsSnapshot {
            revision: 1,
            bindings: vec![
                ShortcutBindingViewModel {
                    action: ShortcutAction::ShowSearch,
                    keys: vec![
                        mk_key(VC_CONTROL, 37, "Ctrl", true),
                        mk_key(VC_ENTER, 108, "Enter", false),
                    ],
                    has_reserved_paste_conflict: false,
                },
                ShortcutBindingViewModel {
                    action: ShortcutAction::ShowMain,
                    keys: vec![
                        mk_key(VC_CONTROL, 37, "Ctrl", true),
                        mk_key(VC_DELETE, 107, "Delete", false),
                    ],
                    has_reserved_paste_conflict: false,
                },
                ShortcutBindingViewModel {
                    action: ShortcutAction::Paste,
                    keys: vec![
                        mk_key(VC_CONTROL, 37, "Ctrl", true),
                        mk_key(VC_ENTER, 108, "Enter", false),
                    ],
                    has_reserved_paste_conflict: false,
                },
            ],
        };

        let compiled = compile_x11_hotkeys_with_resolver(&snapshot, &resolver);
        assert!(compiled.failed.is_empty());
        assert_eq!(compiled.specs.len(), 2);
        assert_eq!(compiled.specs[0].keycode, 36);
        // Must include BOTH trigger primary keycode (36) and left/right Ctrl (37, 105)
        assert_eq!(
            compiled.specs[0].watched_release_keycodes,
            vec![36, 37, 105]
        );
        assert_eq!(compiled.specs[1].keycode, 119);

        let (paste_kcs, label) = extract_paste_shortcut_with_resolver(&snapshot, &resolver);
        assert_eq!(paste_kcs, vec![37, 36]);
        assert_eq!(label, "Ctrl+Enter");
    }

    #[test]
    fn azerty_layout_does_not_collapse_shifted_digit_onto_unshifted_apostrophe() {
        // Model French AZERTY keycode 13: col 0 = '\'' (apostrophe), col 1 = '4' (requires Shift).
        let min_kc: u8 = 8;
        let max_kc: u8 = 140;
        let per_kc = 2usize;
        let mut syms = vec![0u32; usize::from(max_kc - min_kc + 1) * per_kc];
        let mut set_row = |kc: u8, col0: u32, col1: u32| {
            let idx = usize::from(kc - min_kc) * per_kc;
            syms[idx] = col0;
            syms[idx + 1] = col1;
        };
        set_row(13, b'\'' as u32, b'4' as u32);
        set_row(37, XK_CONTROL_L, 0);
        set_row(50, XK_SHIFT_L, 0);
        set_row(62, XK_SHIFT_R, 0);
        set_row(105, XK_CONTROL_R, 0);
        let azerty = X11KeymapResolver::from_raw(min_kc, per_kc, syms);

        let snapshot = ShortcutsSnapshot {
            revision: 3,
            bindings: vec![
                // Ctrl+4 (unshifted) cannot produce '4' on AZERTY -> must fail, NOT grab keycode 13!
                ShortcutBindingViewModel {
                    action: ShortcutAction::ShowMain,
                    keys: vec![
                        mk_key(VC_CONTROL, 37, "Ctrl", true),
                        mk_key(VC_4, 13, "4", false),
                    ],
                    has_reserved_paste_conflict: false,
                },
                // Ctrl+' (unshifted) maps cleanly to keycode 13 col 0 -> ShowSearch works!
                ShortcutBindingViewModel {
                    action: ShortcutAction::ShowSearch,
                    keys: vec![
                        mk_key(VC_CONTROL, 37, "Ctrl", true),
                        mk_key(VC_QUOTE, 48, "'", false),
                    ],
                    has_reserved_paste_conflict: false,
                },
                // Ctrl+Shift+4 matches keycode 13 col 1 with Shift -> works without colliding!
                ShortcutBindingViewModel {
                    action: ShortcutAction::ToggleEncrypt,
                    keys: vec![
                        mk_key(VC_CONTROL, 37, "Ctrl", true),
                        mk_key(VC_SHIFT, 50, "Shift", true),
                        mk_key(VC_4, 13, "4", false),
                    ],
                    has_reserved_paste_conflict: false,
                },
            ],
        };

        let compiled = compile_x11_hotkeys_with_resolver(&snapshot, &azerty);
        assert!(compiled.failed.contains(&ShortcutAction::ShowMain));
        assert!(!compiled.failed.contains(&ShortcutAction::ShowSearch));
        assert!(!compiled.failed.contains(&ShortcutAction::ToggleEncrypt));
        assert_eq!(compiled.specs.len(), 2);
        assert_eq!(compiled.specs[0].action, ShortcutAction::ShowSearch);
        assert_eq!(compiled.specs[0].keycode, 13);
        assert_eq!(compiled.specs[0].modifier_mask, MOD_CONTROL);
        assert_eq!(compiled.specs[1].action, ShortcutAction::ToggleEncrypt);
        assert_eq!(compiled.specs[1].keycode, 13);
        assert_eq!(compiled.specs[1].modifier_mask, MOD_CONTROL | MOD_SHIFT);

        // If two bindings collide on the same resolved (keycode, modifier_mask) — e.g. both
        // Ctrl+Shift+4 (col 1) and Ctrl+Shift+' (fallback col 0) on AZERTY keycode 13 — both
        // must be flagged as failed rather than silently shadowing each other.
        let colliding = ShortcutsSnapshot {
            revision: 4,
            bindings: vec![
                ShortcutBindingViewModel {
                    action: ShortcutAction::ShowMain,
                    keys: vec![
                        mk_key(VC_CONTROL, 37, "Ctrl", true),
                        mk_key(VC_SHIFT, 50, "Shift", true),
                        mk_key(VC_4, 13, "4", false),
                    ],
                    has_reserved_paste_conflict: false,
                },
                ShortcutBindingViewModel {
                    action: ShortcutAction::ShowSearch,
                    keys: vec![
                        mk_key(VC_CONTROL, 37, "Ctrl", true),
                        mk_key(VC_SHIFT, 50, "Shift", true),
                        mk_key(VC_QUOTE, 48, "'", false),
                    ],
                    has_reserved_paste_conflict: false,
                },
            ],
        };
        let col_res = compile_x11_hotkeys_with_resolver(&colliding, &azerty);
        assert!(col_res.specs.is_empty());
        assert!(col_res.failed.contains(&ShortcutAction::ShowMain));
        assert!(col_res.failed.contains(&ShortcutAction::ShowSearch));
    }

    #[test]
    fn allows_standalone_function_keys_while_skipping_bare_escape_and_conflicts() {
        let resolver = fake_evdev_resolver();
        let snapshot = ShortcutsSnapshot {
            revision: 2,
            bindings: vec![
                ShortcutBindingViewModel {
                    action: ShortcutAction::ShowSearch,
                    keys: vec![mk_key(VC_F8, 74, "F8", false)],
                    has_reserved_paste_conflict: false,
                },
                ShortcutBindingViewModel {
                    action: ShortcutAction::HideWindow,
                    keys: vec![mk_key(VC_ESCAPE, 9, "Esc", false)],
                    has_reserved_paste_conflict: false,
                },
                ShortcutBindingViewModel {
                    action: ShortcutAction::ShowMain,
                    keys: vec![
                        mk_key(VC_CONTROL, 37, "Ctrl", true),
                        mk_key(VC_V, 55, "V", false),
                    ],
                    has_reserved_paste_conflict: true,
                },
            ],
        };

        let compiled = compile_x11_hotkeys_with_resolver(&snapshot, &resolver);
        assert!(compiled.failed.is_empty());
        assert_eq!(compiled.specs.len(), 1);
        assert_eq!(compiled.specs[0].action, ShortcutAction::ShowSearch);
        assert_eq!(compiled.specs[0].keycode, 74);
        assert_eq!(compiled.specs[0].modifier_mask, 0);
        assert_eq!(compiled.specs[0].watched_release_keycodes, vec![74]);
    }

    #[test]
    fn repeat_filter_fires_once_per_physical_press() {
        let mut filter = RepeatFilter::default();
        assert!(filter.on_key_press(55));
        assert!(!filter.on_key_press(55));
        assert!(!filter.on_key_press(55));
        filter.on_key_release(55);
        assert!(filter.on_key_press(55));
    }

    #[test]
    fn match_x11_keypress_ignores_capslock_and_numlock() {
        let specs = vec![X11HotkeySpec {
            action: ShortcutAction::ShowSearch,
            keycode: 55,
            modifier_mask: MOD_CONTROL | MOD_ALT,
            watched_release_keycodes: vec![55, X11_KEYCODE_CTRL_L, X11_KEYCODE_ALT_L],
        }];

        let state = MOD_CONTROL | MOD_ALT | MOD_LOCK | MOD_NUMLOCK;
        let hit = match_x11_keypress(&specs, 55, state).expect("should match with lock bits");
        assert_eq!(hit.action, ShortcutAction::ShowSearch);
        assert!(match_x11_keypress(&specs, 55, MOD_CONTROL | MOD_ALT | MOD_SHIFT).is_none());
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
