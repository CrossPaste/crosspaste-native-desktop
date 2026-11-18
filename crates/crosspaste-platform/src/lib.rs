//! Operating system integration. Each platform module exists only on the platform it wraps;
//! [`pasteboard`] is the interface they share.

#[cfg(windows)]
pub mod dpapi;
#[cfg(target_os = "macos")]
pub mod keychain;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod pasteboard;
