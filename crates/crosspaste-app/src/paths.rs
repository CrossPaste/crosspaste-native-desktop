//! Port of the desktop path providers (`DesktopAppPathProvider`,
//! `DesktopUserDataPathProvider`, `UserDataPathProvider`).

use std::io;
use std::path::{Path, PathBuf};

use crate::config::StorageConfig;

/// The user directory: config, identity, logs, keys.
///
/// Debug builds always use `<repo>/.dev-data`, a copy of real Kotlin data, so
/// development never touches the installed app's data.
pub fn user_dir() -> io::Result<PathBuf> {
    if cfg!(debug_assertions) {
        return Ok(dev_data_dir());
    }
    let home = std::env::home_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "home directory not found"))?;
    Ok(platform_user_dir(&home))
}

fn dev_data_dir() -> PathBuf {
    // crates/crosspaste-app -> repository root
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .ancestors()
        .nth(2)
        .unwrap_or(manifest_dir)
        .join(".dev-data")
}

fn platform_user_dir(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/CrossPaste")
    } else if cfg!(windows) {
        home.join(".crosspaste")
    } else {
        home.join(".local/share/.crosspaste")
    }
}

/// Root of stored paste data (`data`, `images`, `files`, ...). The default storage
/// path is the user directory on every desktop platform.
pub fn storage_root(user_dir: &Path, config: &StorageConfig) -> PathBuf {
    if config.use_default_storage_path {
        user_dir.to_path_buf()
    } else {
        PathBuf::from(&config.storage_path)
    }
}

/// Directory holding `crosspaste.db` (Kotlin `AppFileType.DATA`).
pub fn data_dir(storage_root: &Path) -> PathBuf {
    storage_root.join("data")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_data_dir_is_at_the_repository_root() {
        let dir = dev_data_dir();
        assert!(dir.ends_with(".dev-data"));
        assert!(dir.parent().unwrap().join("Cargo.toml").exists());
        assert!(dir.parent().unwrap().join("crates").is_dir());
    }

    #[test]
    fn platform_user_dir_matches_kotlin() {
        let home = Path::new("/home/u");
        let expected = if cfg!(target_os = "macos") {
            "/home/u/Library/Application Support/CrossPaste"
        } else if cfg!(windows) {
            "/home/u/.crosspaste"
        } else {
            "/home/u/.local/share/.crosspaste"
        };
        assert_eq!(platform_user_dir(home), PathBuf::from(expected));
    }

    #[test]
    fn storage_root_follows_config() {
        let user = Path::new("/u");
        assert_eq!(storage_root(user, &StorageConfig::default()), user);
        let custom = StorageConfig {
            use_default_storage_path: false,
            storage_path: "/mnt/cp".to_string(),
        };
        assert_eq!(storage_root(user, &custom), Path::new("/mnt/cp"));
        assert_eq!(data_dir(Path::new("/mnt/cp")), Path::new("/mnt/cp/data"));
    }
}
