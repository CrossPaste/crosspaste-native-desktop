//! Startup steps that run before any service (Kotlin `CrossPaste.bootstrap` and
//! `DesktopBootstrap.preClassLoad`): user directory, identity, app config, data dir, and
//! the device key pair. Kotlin creates the key pair lazily, after the single-instance lock is
//! acquired; Rust has no lock yet, and the lock must come before this step when it lands.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::config::{self, AppConfig, CONFIG_FILE_NAME};
use crate::device;
use crate::metadata::{self, METADATA_FILE_NAME};
use crate::paths;
use crate::persist::OneFilePersist;
use crate::secure_store::{self, Protector, SECURE_DATA_FILE_NAME};
use crosspaste_crypto::SecureKeyPair;

/// What startup resolved.
pub struct Bootstrap {
    pub user_dir: PathBuf,
    pub data_dir: PathBuf,
    pub app_instance_id: String,
    pub secure_key_pair: SecureKeyPair,
    /// `appConfig.json`, read once at startup.
    pub config: AppConfig,
}

pub fn bootstrap() -> io::Result<Bootstrap> {
    bootstrap_in(
        paths::user_dir()?,
        device::create_app_instance_id,
        secure_store::platform_protector,
    )
}

/// Same order as Kotlin: the legacy id is migrated before the identity is read, so a
/// recoverable identity is never replaced by a new one.
fn bootstrap_in(
    user_dir: PathBuf,
    create_id: impl FnOnce() -> io::Result<String>,
    protector: impl FnOnce(&str) -> io::Result<Box<dyn Protector>>,
) -> io::Result<Bootstrap> {
    create_dir(&user_dir)?;
    let config_persist = OneFilePersist::new(user_dir.join(CONFIG_FILE_NAME));
    let metadata_persist = OneFilePersist::new(user_dir.join(METADATA_FILE_NAME));

    metadata::migrate_app_instance_id_if_needed(&metadata_persist, &config_persist)?;
    let app_instance_id = metadata::load_or_create_app_instance_id(&metadata_persist, create_id)?;
    let app_config = config::load_app_config(&config_persist);
    let data_dir = paths::data_dir(&paths::storage_root(&user_dir, &app_config));
    create_dir(&data_dir)?;

    // The keychain item is named after the appInstanceId, so it must be resolved first.
    let secure_persist =
        OneFilePersist::new(secure_store::encrypt_dir(&user_dir).join(SECURE_DATA_FILE_NAME));
    let secure_key_pair =
        secure_store::load_or_create(&secure_persist, protector(&app_instance_id)?.as_ref())?;

    Ok(Bootstrap {
        user_dir,
        data_dir,
        app_instance_id,
        secure_key_pair,
        config: app_config,
    })
}

fn create_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
        .map_err(|e| io::Error::new(e.kind(), format!("failed to create {}: {e}", dir.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generated() -> io::Result<String> {
        Ok("generated-id".to_string())
    }

    fn must_not_generate() -> io::Result<String> {
        panic!("a new identity must not be generated")
    }

    fn plain(_: &str) -> io::Result<Box<dyn Protector>> {
        Ok(Box::new(secure_store::PlainProtector))
    }

    fn write(dir: &Path, name: &str, content: &str) {
        fs::write(dir.join(name), content).unwrap();
    }

    fn read(dir: &Path, name: &str) -> String {
        fs::read_to_string(dir.join(name)).unwrap()
    }

    #[test]
    fn first_start_creates_the_identity_and_directories() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().join("CrossPaste");

        let bootstrap = bootstrap_in(user_dir.clone(), generated, plain).unwrap();

        assert_eq!(bootstrap.app_instance_id, "generated-id");
        assert_eq!(
            read(&user_dir, METADATA_FILE_NAME),
            r#"{"appInstanceId":"generated-id"}"#
        );
        assert_eq!(bootstrap.user_dir, user_dir);
        assert_eq!(bootstrap.data_dir, user_dir.join("data"));
        assert!(bootstrap.data_dir.is_dir());
    }

    #[test]
    fn second_start_reuses_the_identity() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().to_path_buf();
        bootstrap_in(user_dir.clone(), generated, plain).unwrap();

        let first_key = fs::read(user_dir.join("encrypt").join(SECURE_DATA_FILE_NAME)).unwrap();
        let second = bootstrap_in(user_dir.clone(), must_not_generate, plain).unwrap();

        assert_eq!(second.app_instance_id, "generated-id");
        assert_eq!(second.secure_key_pair.to_bytes(), first_key);
    }

    #[test]
    fn legacy_config_identity_is_migrated() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().to_path_buf();
        write(
            &user_dir,
            CONFIG_FILE_NAME,
            r#"{"appInstanceId":"legacy-id","language":"en"}"#,
        );

        let bootstrap = bootstrap_in(user_dir.clone(), must_not_generate, plain).unwrap();

        assert_eq!(bootstrap.app_instance_id, "legacy-id");
        assert_eq!(
            read(&user_dir, METADATA_FILE_NAME),
            r#"{"appInstanceId":"legacy-id"}"#
        );
        // The config file is not rewritten.
        assert_eq!(
            read(&user_dir, CONFIG_FILE_NAME),
            r#"{"appInstanceId":"legacy-id","language":"en"}"#
        );
    }

    #[test]
    fn corrupt_metadata_is_restored_from_the_legacy_config() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().to_path_buf();
        write(&user_dir, METADATA_FILE_NAME, "{ broken");
        write(
            &user_dir,
            CONFIG_FILE_NAME,
            r#"{"appInstanceId":"legacy-id"}"#,
        );

        let bootstrap = bootstrap_in(user_dir.clone(), must_not_generate, plain).unwrap();

        assert_eq!(bootstrap.app_instance_id, "legacy-id");
        assert_eq!(read(&user_dir, ".metadata.corrupt"), "{ broken");
    }

    #[test]
    fn corrupt_metadata_without_legacy_id_is_quarantined_and_regenerated() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().to_path_buf();
        write(&user_dir, METADATA_FILE_NAME, "{ broken");
        write(&user_dir, CONFIG_FILE_NAME, r#"{"language":"en"}"#);

        let bootstrap = bootstrap_in(user_dir.clone(), generated, plain).unwrap();

        assert_eq!(bootstrap.app_instance_id, "generated-id");
        assert_eq!(read(&user_dir, ".metadata.corrupt"), "{ broken");
        let again = bootstrap_in(user_dir, must_not_generate, plain).unwrap();
        assert_eq!(again.app_instance_id, "generated-id");
    }

    #[test]
    fn unreadable_metadata_fails_without_touching_the_identity() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().to_path_buf();
        fs::create_dir(user_dir.join(METADATA_FILE_NAME)).unwrap();

        let error = bootstrap_in(user_dir.clone(), must_not_generate, plain)
            .err()
            .unwrap();

        assert!(error.to_string().contains(METADATA_FILE_NAME));
        assert!(!user_dir.join(".metadata.corrupt").exists());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_build_keeps_data_in_the_user_dir_despite_a_custom_storage_path() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().join("user");
        let live = root.path().join("live");
        fs::create_dir(&user_dir).unwrap();
        let config = format!(
            r#"{{"appInstanceId":"id","useDefaultStoragePath":false,"storagePath":"{}"}}"#,
            live.display().to_string().replace('\\', "\\\\")
        );
        write(&user_dir, CONFIG_FILE_NAME, &config);

        let bootstrap = bootstrap_in(user_dir.clone(), must_not_generate, plain).unwrap();

        assert_eq!(bootstrap.data_dir, user_dir.join("data"));
        assert!(!live.exists());
    }
}
