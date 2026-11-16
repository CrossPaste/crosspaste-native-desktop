//! Selects and owns external directories for incoming HTTP file transfers.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use crosspaste_core::paste::{PasteData, PasteItem, properties::SYNC_TO_DOWNLOAD};
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::paste::files::{EXTERNAL_RECEIVE_PARENT, ExternalReceiveKind};
use crosspaste_storage::path::UserDataPathProvider;
use uuid::Uuid;

use crate::{config::AppConfig, paths::downloads_dir};

const OWNER: &str = ".crosspaste-owner";

#[derive(Clone)]
pub(super) struct FileReceiveDestination {
    max_backup_bytes: i64,
    configured: Option<PathBuf>,
    downloads: Option<PathBuf>,
}

impl FileReceiveDestination {
    pub(super) fn new(config: &AppConfig) -> Self {
        Self {
            max_backup_bytes: config.max_backup_file_size.saturating_mul(1024 * 1024),
            configured: (!config.large_file_destination_path.trim().is_empty())
                .then(|| PathBuf::from(&config.large_file_destination_path)),
            downloads: downloads_dir().ok(),
        }
    }

    #[cfg(test)]
    pub(super) fn with_downloads(mut self, downloads: PathBuf) -> Self {
        self.downloads = Some(downloads);
        self
    }

    pub(super) fn bind(
        &self,
        paste: &mut PasteData,
        dao: &SqlPasteDao,
        kind: ExternalReceiveKind,
    ) -> io::Result<()> {
        if let Some(directory) = self.select(paste, dao.user_data_path_provider(), kind)?
            && !dao
                .bind_external_file_receive(
                    paste,
                    directory
                        .to_str()
                        .expect("external destination checked as UTF-8"),
                )
                .map_err(io::Error::other)?
        {
            return Err(io::Error::other(
                "File receive no longer owns its loading row",
            ));
        }
        Ok(())
    }

    pub(super) fn select(
        &self,
        paste: &PasteData,
        paths: &UserDataPathProvider,
        kind: ExternalReceiveKind,
    ) -> io::Result<Option<PathBuf>> {
        if !self.requires_external(paste) {
            return Ok(None);
        }
        if let Some(configured) = &self.configured {
            match configured
                .canonicalize()
                .and_then(|base| external_root(&base, paths))
            {
                Ok(root) => return Ok(Some(receive_path(root, kind))),
                Err(error) => tracing::warn!(path = %configured.display(), %error,
                    "Cannot use the configured file destination, trying Downloads"),
            }
        }
        let downloads = self
            .downloads
            .as_deref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Downloads is unavailable"))?;
        let base = downloads_base(downloads, paths)?;
        external_root(&base, paths)
            .map(|root| receive_path(root, kind))
            .map(Some)
    }

    fn requires_external(&self, paste: &PasteData) -> bool {
        let Some(item @ (PasteItem::Files(files) | PasteItem::Images(files))) =
            &paste.paste_appear_item
        else {
            return false;
        };
        files.size > self.max_backup_bytes
            || item
                .extra_info()
                .and_then(|extra| extra.get(SYNC_TO_DOWNLOAD))
                .is_some_and(|value| {
                    value.as_bool() == Some(true) || value.as_str() == Some("true")
                })
    }
}

fn downloads_base(downloads: &Path, paths: &UserDataPathProvider) -> io::Result<PathBuf> {
    let missing = match downloads.canonicalize() {
        Ok(base) => return Ok(base),
        Err(error) if error.kind() == io::ErrorKind::NotFound => error,
        Err(error) => return Err(error),
    };
    // Resolve symlinked ancestors before creating anything in the fallback location.
    for ancestor in downloads.ancestors().skip(1) {
        let parent = match ancestor.canonicalize() {
            Ok(parent) => parent,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let suffix = downloads
            .strip_prefix(ancestor)
            .expect("Downloads ancestor");
        if !suffix
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid Downloads path",
            ));
        }
        let base = parent.join(suffix);
        external_root_path(&base, paths)?;
        fs::create_dir_all(&base)?;
        return base.canonicalize();
    }
    Err(missing)
}

fn external_root_path(base: &Path, paths: &UserDataPathProvider) -> io::Result<PathBuf> {
    let root = base.join(EXTERNAL_RECEIVE_PARENT);
    if paths.contains(base) || paths.contains(&root) || root.to_str().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "external file destination must be outside managed storage and use UTF-8",
        ));
    }
    Ok(root)
}

fn external_root(base: &Path, paths: &UserDataPathProvider) -> io::Result<PathBuf> {
    let root = external_root_path(base, paths)?;
    tempfile::tempfile_in(base)?;
    match fs::create_dir(&root) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    check_directory(&root)?;
    tempfile::tempfile_in(&root)?;
    Ok(root)
}

fn receive_path(root: PathBuf, kind: ExternalReceiveKind) -> PathBuf {
    root.join(format!(
        "{}{}",
        kind.directory_prefix(),
        Uuid::new_v4().simple()
    ))
}

fn check_directory(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() && path.canonicalize()? == path {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "external receive path is no longer its original directory",
    ))
}

pub(super) fn create_directory(
    directory: PathBuf,
    id: i64,
    created: &mut Vec<PathBuf>,
) -> io::Result<()> {
    check_directory(directory.parent().expect("external receive has a parent"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&directory)?;
    }
    #[cfg(not(unix))]
    fs::create_dir(&directory)?;
    created.push(directory.clone());
    let owner_path = directory.join(OWNER);
    let mut owner = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&owner_path)
        .inspect_err(|_| {
            // We just created this directory. Only remove it if it is still empty.
            let _ = fs::remove_dir(&directory);
        })?;
    if let Err(error) = writeln!(owner, "{id}").and_then(|()| owner.sync_all()) {
        drop(owner);
        fs::remove_file(owner_path)?;
        let _ = fs::remove_dir(&directory);
        return Err(error);
    }
    // Make the ownership record durable before creating any payload paths.
    #[cfg(unix)]
    for path in directory.ancestors().take(3) {
        fs::File::open(path)?.sync_all()?;
    }
    Ok(())
}

pub(super) fn remove_directory(directory: &Path, id: i64) -> io::Result<()> {
    match check_directory(directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // The receipt must be retryable even if its former destination never comes back.
            return Ok(());
        }
        Err(error) => return Err(error),
    }
    let owner = directory.join(OWNER);
    let owned = match fs::symlink_metadata(&owner) {
        Ok(metadata) if metadata.is_file() && metadata.len() <= 21 => {
            fs::read(&owner)? == format!("{id}\n").as_bytes()
        }
        Ok(_) => false,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    if !owned {
        tracing::warn!(id, path = %directory.display(), "Leaving external directory without a matching ownership record");
        return Ok(());
    }
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_name() == OWNER {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    // Keep proof of ownership until every payload entry has been removed.
    fs::remove_file(owner)?;
    fs::remove_dir(directory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crosspaste_core::paste::create;

    fn paste(size: i64, flag: Option<serde_json::Value>) -> PasteData {
        let mut item = create::files(Vec::new(), None, Vec::new(), Default::default(), None);
        item.size = size;
        item.extra_info =
            flag.map(|value| [(SYNC_TO_DOWNLOAD.into(), value)].into_iter().collect());
        PasteData {
            paste_appear_item: Some(PasteItem::Files(item)),
            ..PasteData::default()
        }
    }

    #[test]
    fn external_storage_requires_a_larger_file_item_or_the_explicit_flag() {
        let destination = FileReceiveDestination::new(&AppConfig::default());
        let limit = 32 * 1024 * 1024;
        assert!(!destination.requires_external(&paste(limit - 1, None)));
        assert!(!destination.requires_external(&paste(limit, None)));
        assert!(destination.requires_external(&paste(limit + 1, None)));
        assert!(destination.requires_external(&paste(1, Some(true.into()))));
        assert!(destination.requires_external(&paste(1, Some("true".into()))));
        assert!(!destination.requires_external(&paste(1, Some(false.into()))));
    }

    #[test]
    fn missing_or_managed_destination_falls_back_without_recreating_it() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let managed = base.join("managed");
        let downloads = base.join("Downloads");
        let missing = base.join("unmounted");
        fs::create_dir(&managed).unwrap();
        fs::create_dir(&downloads).unwrap();
        let paths = UserDataPathProvider::new(managed.clone());
        let mut destination = FileReceiveDestination {
            max_backup_bytes: 0,
            configured: Some(missing.clone()),
            downloads: Some(downloads.clone()),
        };
        let p = paste(1, None);
        let output = downloads.join(EXTERNAL_RECEIVE_PARENT);
        assert!(
            destination
                .select(&p, &paths, ExternalReceiveKind::Pull)
                .unwrap()
                .unwrap()
                .starts_with(&output)
        );
        assert!(!missing.exists());

        destination.configured = Some(managed.clone());
        assert!(
            destination
                .select(&p, &paths, ExternalReceiveKind::Pull)
                .unwrap()
                .unwrap()
                .starts_with(&output)
        );
        assert!(!paths.contains(&output));

        #[cfg(unix)]
        {
            let alias = base.join("alias");
            std::os::unix::fs::symlink(&managed, &alias).unwrap();
            destination.configured = Some(alias);
            assert!(
                destination
                    .select(&p, &paths, ExternalReceiveKind::Pull)
                    .unwrap()
                    .unwrap()
                    .starts_with(&output)
            );

            let custom = base.join("custom");
            fs::create_dir(&custom).unwrap();
            let linked_root = custom.join(EXTERNAL_RECEIVE_PARENT);
            std::os::unix::fs::symlink(&managed, &linked_root).unwrap();
            destination.configured = Some(custom);
            assert!(
                destination
                    .select(&p, &paths, ExternalReceiveKind::Pull)
                    .unwrap()
                    .unwrap()
                    .starts_with(&output)
            );
            assert!(fs::read_dir(managed).unwrap().next().is_none());
        }
    }

    #[test]
    fn default_destination_creates_missing_downloads() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let downloads = base.join("home/Downloads");
        let paths = UserDataPathProvider::new(base.join("managed"));
        let destination =
            FileReceiveDestination::new(&AppConfig::default()).with_downloads(downloads.clone());
        assert!(!downloads.exists());
        let receive = destination
            .select(
                &paste(1, Some(true.into())),
                &paths,
                ExternalReceiveKind::Pull,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            receive.parent().unwrap(),
            downloads.join(EXTERNAL_RECEIVE_PARENT)
        );
        assert!(downloads.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn missing_downloads_under_managed_storage_is_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let managed = base.join("managed");
        fs::create_dir(&managed).unwrap();
        let alias = base.join("alias");
        std::os::unix::fs::symlink(&managed, &alias).unwrap();
        let downloads = alias.join("missing/Downloads");
        let paths = UserDataPathProvider::new(managed.clone());
        let destination =
            FileReceiveDestination::new(&AppConfig::default()).with_downloads(downloads);
        assert_eq!(
            destination
                .select(
                    &paste(1, Some(true.into())),
                    &paths,
                    ExternalReceiveKind::Pull
                )
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(fs::read_dir(managed).unwrap().next().is_none());
    }

    #[test]
    fn cleanup_keeps_an_unowned_directory_and_its_payload() {
        let base = tempfile::tempdir().unwrap();
        let root = base
            .path()
            .canonicalize()
            .unwrap()
            .join(EXTERNAL_RECEIVE_PARENT);
        fs::create_dir(&root).unwrap();
        let directory = receive_path(root, ExternalReceiveKind::Pull);
        let mut created = Vec::new();
        create_directory(directory.clone(), 7, &mut created).unwrap();
        let existing = directory.join("existing.bin");
        fs::write(&existing, b"unrelated").unwrap();
        remove_directory(&directory, 8).unwrap();
        assert_eq!(fs::read(existing).unwrap(), b"unrelated");
        remove_directory(&directory, 7).unwrap();
        assert!(!directory.exists());
    }
}
