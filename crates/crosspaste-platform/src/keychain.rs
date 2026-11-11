//! Generic passwords in the macOS login keychain, the same items the Kotlin app reads and
//! writes through `MacosKeychainHelper` (`SecItemCopyMatching` / `SecItemAdd`, falling back to
//! `SecItemUpdate` when the item exists).

use std::io;

use security_framework::base::Error;
use security_framework::passwords;

/// `errSecItemNotFound`.
const ITEM_NOT_FOUND: i32 = -25300;

/// `Ok(None)` only when no such item exists. Any other failure, such as the user denying
/// access, is an error: callers must not treat it as "no password" and overwrite the item.
pub fn get_password(service: &str, account: &str) -> io::Result<Option<String>> {
    match passwords::get_generic_password(service, account) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "keychain password is not UTF-8")
        }),
        Err(e) if e.code() == ITEM_NOT_FOUND => Ok(None),
        Err(e) => Err(keychain_error("read", service, e)),
    }
}

/// Adds the item, or replaces its password when it already exists.
pub fn set_password(service: &str, account: &str, password: &str) -> io::Result<()> {
    passwords::set_generic_password(service, account, password.as_bytes())
        .map_err(|e| keychain_error("write", service, e))
}

fn keychain_error(action: &str, service: &str, e: Error) -> io::Error {
    io::Error::other(format!("failed to {action} keychain item {service}: {e}"))
}
