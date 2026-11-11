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
    Ok(platform_user_dir(&home_dir()?))
}

/// `USERPROFILE` on Windows, `HOME` elsewhere. An empty value is rejected: it would
/// turn every path into one relative to the working directory.
fn home_dir() -> io::Result<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("home directory not found: {var} is not set"),
            )
        })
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

/// Root of stored paste data (`data`, `images`, `files`, ...).
///
/// Debug builds ignore a custom storage path: the snapshot's config may point at the
/// live data of the installed app, which development must never touch.
pub fn storage_root(user_dir: &Path, config: &StorageConfig) -> PathBuf {
    if cfg!(debug_assertions) {
        if !config.use_default_storage_path {
            tracing::warn!(
                "debug build: ignoring the configured storage path {} and using {}",
                config.storage_path,
                user_dir.display()
            );
        }
        return user_dir.to_path_buf();
    }
    configured_storage_root(user_dir, config)
}

/// The default storage path is the user directory on every desktop platform.
fn configured_storage_root(user_dir: &Path, config: &StorageConfig) -> PathBuf {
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

    #[cfg(target_os = "macos")]
    #[test]
    fn platform_user_dir_matches_kotlin() {
        assert_eq!(
            platform_user_dir(Path::new("/Users/u")),
            Path::new("/Users/u/Library/Application Support/CrossPaste")
        );
    }

    #[cfg(windows)]
    #[test]
    fn platform_user_dir_matches_kotlin() {
        assert_eq!(
            platform_user_dir(Path::new(r"C:\Users\u")),
            Path::new(r"C:\Users\u\.crosspaste")
        );
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn platform_user_dir_matches_kotlin() {
        assert_eq!(
            platform_user_dir(Path::new("/home/u")),
            Path::new("/home/u/.local/share/.crosspaste")
        );
    }

    #[test]
    fn configured_storage_root_follows_config() {
        let user = Path::new("/u");
        assert_eq!(
            configured_storage_root(user, &StorageConfig::default()),
            user
        );
        let custom = StorageConfig {
            use_default_storage_path: false,
            storage_path: "/mnt/cp".to_string(),
        };
        assert_eq!(configured_storage_root(user, &custom), Path::new("/mnt/cp"));
        assert_eq!(data_dir(Path::new("/mnt/cp")), Path::new("/mnt/cp/data"));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_build_storage_root_stays_in_the_user_dir() {
        let user = Path::new("/u");
        let custom = StorageConfig {
            use_default_storage_path: false,
            storage_path: "/live/data".to_string(),
        };
        assert_eq!(storage_root(user, &custom), user);
    }
}
