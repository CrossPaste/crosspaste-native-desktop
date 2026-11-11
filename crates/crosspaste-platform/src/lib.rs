//! Operating system integration. Each module exists only on the platform it wraps.

#[cfg(windows)]
pub mod dpapi;
#[cfg(target_os = "macos")]
pub mod keychain;
