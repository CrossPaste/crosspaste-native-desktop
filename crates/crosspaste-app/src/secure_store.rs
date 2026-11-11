//! Port of the desktop `*SecureStoreFactory` classes: load this device's `SecureKeyPair` from
//! `encrypt/secure.data`, or generate and save a new one.
//!
//! The file is protected per platform, as in Kotlin:
//! - macOS: AES-256-CBC with a key kept in the login keychain (`secure_data`).
//! - Windows: DPAPI, current user.
//! - Linux: plain bytes, readable by the owner only.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crosspaste_crypto::SecureKeyPair;

use crate::persist::OneFilePersist;

pub const SECURE_DATA_FILE_NAME: &str = "secure.data";

/// Kotlin: `AppFileType.ENCRYPT`.
pub fn encrypt_dir(user_dir: &Path) -> PathBuf {
    user_dir.join("encrypt")
}

/// How `secure.data` is protected on this platform.
pub trait Protector {
    /// `Ok(None)` when the data cannot be recovered on this machine (no key, wrong key); like
    /// Kotlin, a new identity is then generated. `Err` when the key store could not be asked at
    /// all (for example, access was denied); startup then stops and leaves the file alone, so a
    /// recoverable identity is never replaced.
    fn unprotect(&self, data: &[u8]) -> io::Result<Option<Vec<u8>>>;

    fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>>;
}

/// An unreadable or undecodable file is moved aside to `secure.data.corrupt` (Kotlin deletes
/// it) and a new key pair is generated, which forces peers to re-pair.
pub fn load_or_create(
    persist: &OneFilePersist,
    protector: &dyn Protector,
) -> io::Result<SecureKeyPair> {
    if persist.exists() {
        tracing::info!("Found secureKeyPair encrypt file");
        let data = fs::read(persist.path()).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("failed to read {}: {e}", persist.path().display()),
            )
        })?;
        match protector.unprotect(&data)? {
            Some(plain) => match SecureKeyPair::from_bytes(&plain) {
                Ok(key_pair) => return Ok(key_pair),
                Err(e) => tracing::error!("Failed to decode secureKeyPair: {e}"),
            },
            None => tracing::error!("Failed to decrypt secureKeyPair"),
        }
        if let Some(backup) = persist.quarantine()? {
            tracing::warn!("Moved secureKeyPair encrypt file to {}", backup.display());
        }
    } else {
        tracing::info!("Not found secureKeyPair encrypt file");
    }

    tracing::info!("Generate secureKeyPair");
    let key_pair = SecureKeyPair::generate();
    persist.save_private_bytes(&protector.protect(&key_pair.to_bytes())?)?;
    Ok(key_pair)
}

/// The protector for this platform.
pub fn platform_protector(app_instance_id: &str) -> io::Result<Box<dyn Protector>> {
    #[cfg(target_os = "macos")]
    {
        let account = crate::paths::home_dir_name()?;
        Ok(Box::new(keychain::KeychainProtector::new(
            app_instance_id,
            account,
            keychain::SystemKeychain,
        )))
    }
    #[cfg(windows)]
    {
        let _ = app_instance_id;
        Ok(Box::new(DpapiProtector))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = app_instance_id;
        Ok(Box::new(PlainProtector))
    }
}

/// Linux: Kotlin stores the key pair unencrypted, relying on file permissions.
#[cfg_attr(any(target_os = "macos", windows), allow(dead_code))]
pub struct PlainProtector;

impl Protector for PlainProtector {
    fn unprotect(&self, data: &[u8]) -> io::Result<Option<Vec<u8>>> {
        Ok(Some(data.to_vec()))
    }

    fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>> {
        Ok(data.to_vec())
    }
}

#[cfg(windows)]
struct DpapiProtector;

#[cfg(windows)]
impl Protector for DpapiProtector {
    /// DPAPI failing means another user or machine encrypted the file; Kotlin regenerates.
    fn unprotect(&self, data: &[u8]) -> io::Result<Option<Vec<u8>>> {
        match crosspaste_platform::dpapi::unprotect(data) {
            Ok(plain) => Ok(Some(plain)),
            Err(e) => {
                tracing::error!("DPAPI decryption failed: {e}");
                Ok(None)
            }
        }
    }

    fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>> {
        crosspaste_platform::dpapi::protect(data)
    }
}

/// macOS: the AES key for `secure.data` lives in the keychain as item
/// `crosspaste-<AppEnv>-<appInstanceId>` with the home directory name as the account.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod keychain {
    use std::io;

    use crosspaste_crypto::secure_data;

    use super::Protector;

    /// Seam over the system keychain so the lookup rules can be tested anywhere.
    pub trait Keychain {
        /// `Ok(None)` only when the item does not exist.
        fn get(&self, service: &str, account: &str) -> io::Result<Option<String>>;
        fn set(&self, service: &str, account: &str, password: &str) -> io::Result<()>;
    }

    #[cfg(target_os = "macos")]
    pub struct SystemKeychain;

    #[cfg(target_os = "macos")]
    impl Keychain for SystemKeychain {
        fn get(&self, service: &str, account: &str) -> io::Result<Option<String>> {
            crosspaste_platform::keychain::get_password(service, account)
        }

        fn set(&self, service: &str, account: &str, password: &str) -> io::Result<()> {
            crosspaste_platform::keychain::set_password(service, account, password)
        }
    }

    pub fn service(app_env: &str, app_instance_id: &str) -> String {
        format!("crosspaste-{app_env}-{app_instance_id}")
    }

    pub struct KeychainProtector<K> {
        /// Tried in order when decrypting.
        read_services: Vec<String>,
        /// The only item this app ever writes.
        write_service: String,
        account: String,
        keychain: K,
    }

    impl<K: Keychain> KeychainProtector<K> {
        /// Release builds use the `PRODUCTION` item, like the installed Kotlin app. Debug builds
        /// read `.dev-data`, a snapshot of production data, so they try the `PRODUCTION` item
        /// first, but only ever write `DEVELOPMENT`: a debug build must never replace the
        /// installed app's key. (Kotlin development builds on the same machine share the
        /// appInstanceId and may already own that `DEVELOPMENT` item; it is reused, not replaced.)
        pub fn new(app_instance_id: &str, account: String, keychain: K) -> Self {
            let production = service("PRODUCTION", app_instance_id);
            let (read_services, write_service) = if cfg!(debug_assertions) {
                let development = service("DEVELOPMENT", app_instance_id);
                (vec![production, development.clone()], development)
            } else {
                (vec![production.clone()], production)
            };
            Self {
                read_services,
                write_service,
                account,
                keychain,
            }
        }

        fn key(&self, service: &str) -> io::Result<Option<secure_data::AesKey>> {
            let Some(password) = self.keychain.get(service, &self.account)? else {
                return Ok(None);
            };
            tracing::info!("Found password in keychain by {service} {}", self.account);
            match secure_data::key_from_string(&password) {
                Ok(key) => Ok(Some(key)),
                Err(e) => {
                    tracing::error!("Keychain item {service} holds an {e}");
                    Ok(None)
                }
            }
        }
    }

    impl<K: Keychain> Protector for KeychainProtector<K> {
        fn unprotect(&self, data: &[u8]) -> io::Result<Option<Vec<u8>>> {
            for service in &self.read_services {
                if let Some(key) = self.key(service)? {
                    match secure_data::decrypt(&key, data) {
                        Ok(plain) => return Ok(Some(plain)),
                        Err(e) => tracing::warn!("Decrypt secureKeyPair with {service}: {e}"),
                    }
                }
            }
            Ok(None)
        }

        /// Reuses the existing key, as Kotlin does; creates one only when the item is missing
        /// or unusable.
        fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>> {
            let key = match self.key(&self.write_service)? {
                Some(key) => key,
                None => {
                    tracing::info!(
                        "Not found password in keychain by {} {}",
                        self.write_service,
                        self.account
                    );
                    let key = secure_data::generate_key();
                    self.keychain.set(
                        &self.write_service,
                        &self.account,
                        &secure_data::key_to_string(&key),
                    )?;
                    key
                }
            };
            Ok(secure_data::encrypt(&key, data))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use super::keychain::{Keychain, KeychainProtector, service};
    use super::*;

    struct Failing;

    impl Protector for Failing {
        fn unprotect(&self, _: &[u8]) -> io::Result<Option<Vec<u8>>> {
            Err(io::Error::other("access denied"))
        }

        fn protect(&self, _: &[u8]) -> io::Result<Vec<u8>> {
            Err(io::Error::other("access denied"))
        }
    }

    struct Unrecoverable;

    impl Protector for Unrecoverable {
        fn unprotect(&self, _: &[u8]) -> io::Result<Option<Vec<u8>>> {
            Ok(None)
        }

        fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>> {
            Ok(data.to_vec())
        }
    }

    fn persist(dir: &Path) -> OneFilePersist {
        OneFilePersist::new(encrypt_dir(dir).join(SECURE_DATA_FILE_NAME))
    }

    #[test]
    fn first_start_generates_and_second_start_loads() {
        let dir = tempfile::tempdir().unwrap();
        let persist = persist(dir.path());

        let first = load_or_create(&persist, &PlainProtector).unwrap();
        let second = load_or_create(&persist, &PlainProtector).unwrap();

        assert_eq!(second.to_bytes(), first.to_bytes());
        assert_eq!(fs::read(persist.path()).unwrap(), first.to_bytes());
    }

    #[cfg(unix)]
    #[test]
    fn saved_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let persist = persist(dir.path());
        load_or_create(&persist, &PlainProtector).unwrap();
        let mode = fs::metadata(persist.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn undecodable_file_is_quarantined_and_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let persist = persist(dir.path());
        persist.save_bytes(b"garbage").unwrap();

        let key_pair = load_or_create(&persist, &PlainProtector).unwrap();

        assert_eq!(fs::read(persist.path()).unwrap(), key_pair.to_bytes());
        let backup = encrypt_dir(dir.path()).join("secure.data.corrupt");
        assert_eq!(fs::read(backup).unwrap(), b"garbage");
    }

    #[test]
    fn unrecoverable_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let persist = persist(dir.path());
        let old = SecureKeyPair::generate().to_bytes();
        persist.save_bytes(&old).unwrap();

        let key_pair = load_or_create(&persist, &Unrecoverable).unwrap();

        assert_ne!(key_pair.to_bytes(), old);
    }

    #[test]
    fn key_store_failure_stops_and_keeps_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let persist = persist(dir.path());
        persist.save_bytes(b"protected").unwrap();

        assert!(load_or_create(&persist, &Failing).is_err());
        assert_eq!(fs::read(persist.path()).unwrap(), b"protected");
    }

    #[derive(Default)]
    struct FakeKeychain {
        items: RefCell<HashMap<String, String>>,
        denied: bool,
    }

    impl Keychain for &FakeKeychain {
        fn get(&self, service: &str, _: &str) -> io::Result<Option<String>> {
            if self.denied {
                return Err(io::Error::other("denied"));
            }
            Ok(self.items.borrow().get(service).cloned())
        }

        fn set(&self, service: &str, _: &str, password: &str) -> io::Result<()> {
            self.items
                .borrow_mut()
                .insert(service.to_string(), password.to_string());
            Ok(())
        }
    }

    fn write_service() -> String {
        let env = if cfg!(debug_assertions) {
            "DEVELOPMENT"
        } else {
            "PRODUCTION"
        };
        service(env, "id")
    }

    #[test]
    fn keychain_creates_a_key_once_and_reuses_it() {
        let keychain = FakeKeychain::default();
        let protector = KeychainProtector::new("id", "user".into(), &keychain);

        let first = protector.protect(b"key pair").unwrap();
        let password = keychain.items.borrow()[&write_service()].clone();
        let second = protector.protect(b"key pair").unwrap();

        assert_eq!(keychain.items.borrow()[&write_service()], password);
        assert_eq!(keychain.items.borrow().len(), 1);
        assert_eq!(protector.unprotect(&first).unwrap().unwrap(), b"key pair");
        assert_eq!(protector.unprotect(&second).unwrap().unwrap(), b"key pair");
    }

    #[test]
    fn keychain_without_the_item_is_unrecoverable() {
        let keychain = FakeKeychain::default();
        let protector = KeychainProtector::new("id", "user".into(), &keychain);
        assert_eq!(protector.unprotect(&[0; 48]).unwrap(), None);
    }

    #[test]
    fn keychain_access_denied_is_an_error() {
        let keychain = FakeKeychain {
            denied: true,
            ..Default::default()
        };
        let protector = KeychainProtector::new("id", "user".into(), &keychain);
        assert!(protector.unprotect(&[0; 48]).is_err());
        assert!(protector.protect(b"x").is_err());
        assert!(keychain.items.borrow().is_empty());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_build_reads_production_but_never_writes_it() {
        let keychain = FakeKeychain::default();
        let production = service("PRODUCTION", "id");
        let key = crosspaste_crypto::secure_data::generate_key();
        let password = crosspaste_crypto::secure_data::key_to_string(&key);
        keychain
            .items
            .borrow_mut()
            .insert(production.clone(), password.clone());
        let data = crosspaste_crypto::secure_data::encrypt(&key, b"installed app key pair");
        let protector = KeychainProtector::new("id", "user".into(), &keychain);

        assert_eq!(
            protector.unprotect(&data).unwrap().unwrap(),
            b"installed app key pair"
        );
        protector.protect(b"new key pair").unwrap();

        assert_eq!(keychain.items.borrow()[&production], password);
        assert!(
            keychain
                .items
                .borrow()
                .contains_key(&service("DEVELOPMENT", "id"))
        );
    }
}
