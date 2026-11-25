//! Storage path migration and large-file destination validation.
//!
//! Ports Kotlin `DesktopMigration.kt` and `LargeFileDestination.kt`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crosspaste_core::file_utils::copy_path;
use crosspaste_storage::DB_NAME;
use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
use tracing::{error, info, warn};

use crate::config::{AppConfig, ConfigManager, ConfigValue};
use crate::paths;

/// Every managed storage subdirectory copied during a storage migration (matching Kotlin
/// `DesktopMigration.types`).
const MIGRATION_FILE_TYPES: [AppFileType; 12] = [
    AppFileType::File,
    AppFileType::Image,
    AppFileType::Html,
    AppFileType::Rtf,
    AppFileType::Icon,
    AppFileType::Favicon,
    AppFileType::FileExtIcon,
    AppFileType::OpenGraph,
    AppFileType::Video,
    AppFileType::Temp,
    AppFileType::Marketing,
    AppFileType::Plugin,
];

/// Kotlin `AppConfig.resolveLargeFileDestination`: returns the configured large-file folder, or
/// the platform Downloads directory when unconfigured.
pub fn resolve_large_file_destination(config: &AppConfig) -> PathBuf {
    let trimmed = config.large_file_destination_path.trim();
    if !trimmed.is_empty() {
        return PathBuf::from(trimmed);
    }
    paths::downloads_dir().unwrap_or_else(|_| PathBuf::from("Downloads"))
}

/// Kotlin `validateLargeFileDestination`: returns the i18n error key when `destination` cannot
/// hold received large files, or `None` when usable.
///
/// Unlike storage migration, a non-empty directory is allowed (e.g., `Downloads`).
pub fn validate_large_file_destination(
    destination: &Path,
    managed_storage_path: &Path,
) -> Option<&'static str> {
    if !destination.exists() {
        return Some("directory_not_exist");
    }
    if !destination.is_dir() {
        return Some("not_a_directory");
    }
    if is_inside(destination, managed_storage_path) {
        return Some("cant_select_child_directory");
    }
    if !has_write_permission(destination) {
        return Some("no_write_permission");
    }
    None
}

/// Kotlin `DesktopMigration.checkMigrationPath`: returns the i18n error key when `migration_path`
/// cannot be selected as a new storage root, or `None` when usable.
pub fn check_migration_path(
    migration_path: &Path,
    current_storage_path: &Path,
) -> Option<&'static str> {
    if !migration_path.exists() {
        return Some("directory_not_exist");
    }
    if !migration_path.is_dir() {
        return Some("not_a_directory");
    }

    let migration_norm = normalize_dir_string(migration_path);
    let current_norm = normalize_dir_string(current_storage_path);

    // Match Kotlin's order:
    // 1. currentStoragePath inside migrationPath (or same dir) -> cant_select_child_directory
    //    Wait: Kotlin compares `currentStoragePathString.startsWith(migrationPathString)` first
    //    (where migrationPathString has trailing sep), then `migrationPathString.startsWith(currentStoragePathString)`.
    if current_norm.starts_with(&migration_norm) && current_norm != migration_norm {
        return Some("cant_select_child_directory");
    }
    if migration_norm.starts_with(&current_norm) {
        return Some("cant_select_parent_directory");
    }

    let has_visible_entries = match fs::read_dir(migration_path) {
        Ok(entries) => entries
            .flatten()
            .any(|entry| !entry.file_name().to_string_lossy().starts_with('.')),
        Err(_) => return Some("no_write_permission"),
    };
    if has_visible_entries {
        return Some("directory_not_empty");
    }

    if !has_write_permission(migration_path) {
        return Some("no_write_permission");
    }
    None
}

/// Kotlin `DesktopMigration.migration`: copies the SQLite database (plus any lingering `-wal`)
/// and every managed asset directory from `current_storage_root` into `target_path`, durably
/// points `appConfig.json` at `target_path`, and finally deletes the copied origin directories.
///
/// Caller MUST stop all services and close SQLite before invoking this, while still holding
/// `app.lock`.
pub fn migrate_storage(
    current_storage_root: &Path,
    target_path: &Path,
    config_manager: &ConfigManager,
) -> Result<(), String> {
    if let Some(error_key) = check_migration_path(target_path, current_storage_root) {
        return Err(error_key.to_owned());
    }

    let origin_provider = UserDataPathProvider::new(current_storage_root.to_path_buf());
    let target_provider = UserDataPathProvider::new(target_path.to_path_buf());

    let origin_data_dir = origin_provider.resolve(AppFileType::Data);
    let origin_db = origin_data_dir.join(DB_NAME);
    let origin_wal = origin_data_dir.join(format!("{DB_NAME}-wal"));

    let origin_type_dirs: Vec<(AppFileType, PathBuf)> = MIGRATION_FILE_TYPES
        .iter()
        .map(|&ty| (ty, origin_provider.resolve(ty)))
        .collect();

    let copy_result: io::Result<()> = (|| {
        info!(from = %current_storage_root.display(), to = %target_path.display(), "Migrating storage data");
        if origin_db.exists() {
            let target_data_dir = target_provider.resolve(AppFileType::Data);
            fs::create_dir_all(&target_data_dir)?;
            copy_path(&origin_db, &target_data_dir.join(DB_NAME))?;
            if origin_wal.exists() {
                copy_path(&origin_wal, &target_data_dir.join(format!("{DB_NAME}-wal")))?;
            }
        }

        for (ty, origin_dir) in &origin_type_dirs {
            if !origin_dir.exists() {
                continue;
            }
            let target_dir = target_provider.resolve(*ty);
            copy_path(origin_dir, &target_dir)?;
        }

        config_manager.update_fields(&[
            (
                "storagePath",
                ConfigValue::String(target_path.to_string_lossy().into_owned()),
            ),
            ("useDefaultStoragePath", ConfigValue::Bool(false)),
        ])?;
        Ok(())
    })();

    if let Err(err) = copy_result {
        error!(%err, "Storage migration failed; rolling back target directory");
        if let Ok(entries) = fs::read_dir(target_path) {
            for entry in entries.flatten() {
                delete_quietly(&entry.path());
            }
        }
        return Err(err.to_string());
    }

    // Config now points at the target copy; clean up origin data and managed asset directories.
    if origin_data_dir.exists() {
        delete_quietly(&origin_data_dir);
    }
    for (_, origin_dir) in &origin_type_dirs {
        if origin_dir.exists() {
            delete_quietly(origin_dir);
        }
    }

    Ok(())
}

fn delete_quietly(path: &Path) {
    let result = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    match result {
        Ok(()) => info!(path = %path.display(), "Deleted migrated origin path"),
        Err(err) => warn!(path = %path.display(), %err, "Failed to delete migrated path"),
    }
}

fn has_write_permission(dir: &Path) -> bool {
    tempfile::tempfile_in(dir).is_ok()
}

/// Whether `child` sits at or below `parent` (resolving symlinks and comparing case-insensitively,
/// matching Kotlin `LargeFileDestination.isInside`).
pub fn is_inside(child: &Path, parent: &Path) -> bool {
    let canonical_child = normalize_dir_string(child);
    let canonical_parent = normalize_dir_string(parent);
    canonical_child.starts_with(&canonical_parent)
}

fn normalize_dir_string(path: &Path) -> String {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut s = canonical.to_string_lossy().to_lowercase();
    if !s.ends_with(std::path::MAIN_SEPARATOR) {
        s.push(std::path::MAIN_SEPARATOR);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_large_file_destination_matches_kotlin_rules() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let managed_child = managed.join("sub");
        let external = dir.path().join("external");
        let missing = dir.path().join("missing");
        let file = dir.path().join("file.txt");
        fs::create_dir_all(&managed_child).unwrap();
        fs::create_dir_all(&external).unwrap();
        fs::write(&file, b"hi").unwrap();
        fs::write(external.join("existing.txt"), b"ok").unwrap();

        assert_eq!(
            validate_large_file_destination(&missing, &managed),
            Some("directory_not_exist")
        );
        assert_eq!(
            validate_large_file_destination(&file, &managed),
            Some("not_a_directory")
        );
        assert_eq!(
            validate_large_file_destination(&managed, &managed),
            Some("cant_select_child_directory")
        );
        assert_eq!(
            validate_large_file_destination(&managed_child, &managed),
            Some("cant_select_child_directory")
        );
        // Non-empty external directory is valid.
        assert_eq!(validate_large_file_destination(&external, &managed), None);
    }

    #[test]
    fn check_migration_path_rejects_invalid_targets_and_allows_hidden_only_dir() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("current");
        let child = current.join("nested");
        let non_empty = dir.path().join("non-empty");
        let target = dir.path().join("target");
        fs::create_dir_all(&child).unwrap();
        fs::create_dir_all(&non_empty).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(non_empty.join("data.txt"), b"x").unwrap();
        fs::write(target.join(".DS_Store"), b"ignored").unwrap();

        assert_eq!(
            check_migration_path(&dir.path().join("missing"), &current),
            Some("directory_not_exist")
        );
        assert_eq!(
            check_migration_path(dir.path(), &current),
            Some("cant_select_child_directory")
        );
        assert_eq!(
            check_migration_path(&child, &current),
            Some("cant_select_parent_directory")
        );
        assert_eq!(
            check_migration_path(&current, &current),
            Some("cant_select_parent_directory")
        );
        assert_eq!(
            check_migration_path(&non_empty, &current),
            Some("directory_not_empty")
        );
        assert_eq!(check_migration_path(&target, &current), None);
    }

    #[test]
    fn migrate_storage_copies_db_and_assets_updates_config_and_cleans_origin() {
        let dir = tempfile::tempdir().unwrap();
        let user_dir = dir.path().join("user");
        let origin = dir.path().join("origin");
        let target = dir.path().join("target");
        fs::create_dir_all(&user_dir).unwrap();
        fs::create_dir_all(origin.join("data")).unwrap();
        fs::create_dir_all(origin.join("images/peer")).unwrap();
        fs::create_dir_all(&target).unwrap();

        fs::write(origin.join("data").join(DB_NAME), b"sqlite-bytes").unwrap();
        fs::write(origin.join("images/peer/a.png"), b"png-bytes").unwrap();
        // Non-storage file in origin (e.g. .metadata) must remain untouched.
        fs::write(origin.join(".metadata"), b"keep-me").unwrap();

        let config_manager = ConfigManager::for_user_dir(&user_dir, AppConfig::default());
        migrate_storage(&origin, &target, &config_manager).unwrap();

        assert_eq!(
            fs::read(target.join("data").join(DB_NAME)).unwrap(),
            b"sqlite-bytes"
        );
        assert_eq!(
            fs::read(target.join("images/peer/a.png")).unwrap(),
            b"png-bytes"
        );
        assert!(!origin.join("data").exists());
        assert!(!origin.join("images").exists());
        assert!(origin.join(".metadata").exists());

        let updated = config_manager.current();
        assert!(!updated.use_default_storage_path);
        assert_eq!(updated.storage_path, target.to_string_lossy());
    }
}
