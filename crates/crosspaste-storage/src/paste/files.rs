//! Port of the Kotlin extension functions that find and delete a paste's files:
//! `PasteData.clear` (`PasteDataExt.kt`), `PasteCollection.clear` (`PasteCollectionExt.kt`),
//! `PasteItem.clear` and `UrlPasteItem.clearRenderingFiles` (`PasteItemExt.kt`), and
//! `PasteFiles.getAppFileType`/`resolveBasePath`/`getFilePaths` (`PasteFilesExt.kt`).
//! Also binds incoming HTTP file transfers to dedicated receive directories.

use std::path::{Path, PathBuf};

use crosspaste_core::paste::{PasteCoordinate, PasteData, PasteItem};

use crate::path::{
    AppFileType, UserDataPathProvider, create_paste_relative_path, delete_file_under,
    stored_path_segments,
};

/// Kotlin `UrlPasteItem.OPEN_GRAPH_IMAGE`: the preview image name older versions wrote.
const OPEN_GRAPH_IMAGE: &str = "openGraphImage.png";
const PUSH_DIRECTORY: &str = ".crosspaste-push";
const PULL_DIRECTORY: &str = ".crosspaste-pull";
pub const EXTERNAL_RECEIVE_PARENT: &str = "CrossPaste";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExternalReceiveKind {
    Push,
    Pull,
}

impl ExternalReceiveKind {
    pub fn directory_prefix(self) -> &'static str {
        match self {
            Self::Push => "receive-push-",
            // Keep recognizing paths written by the original pull receiver.
            Self::Pull => "receive-",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FileReceiveMode {
    Push,
    Pull,
    LivePull,
}

pub(super) fn bind_file_receive_paths(paste: &mut PasteData, mode: FileReceiveMode) {
    let marker = match mode {
        FileReceiveMode::Push => PUSH_DIRECTORY,
        FileReceiveMode::Pull | FileReceiveMode::LivePull => PULL_DIRECTORY,
    };
    let coordinate = paste.paste_coordinate();
    let directory = create_paste_relative_path(&coordinate, marker).replace('\\', "/");
    bind_receive_paths(paste, None, &directory);
}

pub(super) fn bind_external_receive_paths(paste: &mut PasteData, directory: &str) {
    bind_receive_paths(paste, Some(directory), "");
}

fn bind_receive_paths(paste: &mut PasteData, base: Option<&str>, prefix: &str) {
    for (index, item) in paste
        .paste_appear_item
        .iter_mut()
        .chain(&mut paste.paste_collection.paste_items)
        .enumerate()
    {
        if let PasteItem::Files(files) | PasteItem::Images(files) = item {
            files.base_path = base.map(str::to_owned);
            for path in &mut files.relative_path_list {
                // The receiver checks the basename against the file tree before binding.
                let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
                *path = if base.is_some() {
                    format!("{index}/{name}")
                } else {
                    format!("{prefix}/{index}/{name}")
                };
            }
        }
    }
}

pub fn file_push_directories(paste: &PasteData, provider: &UserDataPathProvider) -> Vec<PathBuf> {
    let mut directories = receive_directories(paste, provider, &[PUSH_DIRECTORY]);
    if let Some((directory, ExternalReceiveKind::Push)) = external_receive_directory(paste) {
        directories.push(directory);
    }
    directories
}

/// Managed receive directories and any external landing recorded by a Rust file receive.
/// Recovery also checks the on-disk ownership record before deleting external files.
pub fn file_receive_directories(
    paste: &PasteData,
    provider: &UserDataPathProvider,
) -> Vec<PathBuf> {
    let mut directories = receive_directories(paste, provider, &[PUSH_DIRECTORY, PULL_DIRECTORY]);
    directories.extend(external_receive_directory(paste).map(|(directory, _)| directory));
    directories
}

pub fn is_external_receive_directory(directory: &Path) -> bool {
    external_receive_kind(directory).is_some()
}

fn external_receive_kind(directory: &Path) -> Option<ExternalReceiveKind> {
    if !directory.is_absolute() || directory.parent()?.file_name()? != EXTERNAL_RECEIVE_PARENT {
        return None;
    }
    let name = directory.file_name()?.to_str()?;
    [ExternalReceiveKind::Push, ExternalReceiveKind::Pull]
        .into_iter()
        .find(|kind| {
            name.strip_prefix(kind.directory_prefix())
                .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        })
}

fn external_receive_directory(paste: &PasteData) -> Option<(PathBuf, ExternalReceiveKind)> {
    let mut directory = None;
    for (index, item) in paste.appear_items().enumerate() {
        let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
            continue;
        };
        let base = Path::new(files.base_path.as_deref()?);
        if directory.is_some_and(|existing| existing != base)
            || files.relative_path_list.iter().any(|path| {
                let segments = stored_path_segments(path);
                !matches!(segments.as_slice(), [slot, name]
                    if slot.parse::<usize>() == Ok(index) && safe_storage_component(name))
            })
        {
            return None;
        }
        directory = Some(base);
    }
    let directory = directory?;
    Some((directory.to_path_buf(), external_receive_kind(directory)?))
}

fn receive_directories(
    paste: &PasteData,
    provider: &UserDataPathProvider,
    markers: &[&str],
) -> Vec<PathBuf> {
    let id = paste.id.to_string();
    let mut directories = Vec::new();
    for item in paste.appear_items() {
        let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
            continue;
        };
        if files.base_path.is_some() {
            continue;
        }
        for path in &files.relative_path_list {
            let segments = stored_path_segments(path);
            let [peer, date, local_id, marker, item_index, _] = segments.as_slice() else {
                continue;
            };
            if *peer != paste.app_instance_id
                || !safe_storage_component(peer)
                || *local_id != id
                || !markers.contains(marker)
                || date.len() != 10
                || !date.bytes().all(|b| b.is_ascii_digit() || b == b'-')
                || item_index.parse::<usize>().is_err()
            {
                continue;
            }
            let directory = provider
                .resolve(app_file_type(item))
                .join(peer)
                .join(date)
                .join(local_id)
                .join(marker);
            if !directories.contains(&directory) {
                directories.push(directory);
            }
        }
    }
    directories
}

/// Kotlin `validateStorageComponent` for names placed under managed storage.
pub fn safe_storage_component(value: &str) -> bool {
    let safe = !value.is_empty()
        && value != "."
        && value != ".."
        && !value
            .chars()
            .any(|c| matches!(c, '/' | '\\' | ':') || c.is_ascii_control());
    #[cfg(windows)]
    {
        let stem = value
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        let reserved = matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|port| {
                matches!(
                    port,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            });
        safe && !reserved
            && !value.ends_with(['.', ' '])
            && !value.contains(['<', '>', '"', '|', '?', '*'])
    }
    #[cfg(not(windows))]
    safe
}

/// Kotlin `PasteData.clear`: deletes every file the paste owns in managed storage. Files under
/// a `basePath` belong to the user and stay, and nothing outside the managed roots is deleted
/// (see "Deleting a paste only deletes inside the managed roots" in `docs/REWRITE.md`).
/// Failures are ignored, as in Kotlin.
pub fn clear_paste_data(paste_data: &PasteData, provider: &UserDataPathProvider) {
    if let Some(item @ PasteItem::Url(_)) = &paste_data.paste_appear_item {
        clear_rendering_files(item, &paste_data.paste_coordinate(), provider);
    }
    if let Some(item) = &paste_data.paste_appear_item {
        clear_paste_item(item, true, provider);
    }
    for item in &paste_data.paste_collection.paste_items {
        clear_paste_item(item, true, provider);
    }
    provider.delete_paste_directories(paste_data);
}

/// Kotlin `PasteItem.clear`: deletes the files of a files or images item kept in managed
/// storage. Leaves the directory they sit in, which sibling items may share.
pub fn clear_paste_item(item: &PasteItem, clear_resource: bool, provider: &UserDataPathProvider) {
    if let PasteItem::Files(files) | PasteItem::Images(files) = item
        && clear_resource
        && files.base_path.is_none()
    {
        let root = provider.resolve(app_file_type(item));
        for path in get_file_paths(item, provider) {
            delete_file_under(&path, &root);
        }
    }
}

/// Kotlin `UrlPasteItem.clearRenderingFiles`, for a URL `item`: deletes the generated preview image, under its
/// current (`openGraphImage-<hash>.png`) and legacy (`openGraphImage.png`) names. A marketing
/// item's image is bundled, not generated, and stays. Kotlin deletes `getRenderingFilePath`
/// and the legacy path when they exist; `getRenderingFilePath` is one of those two, so this
/// is the same set.
pub fn clear_rendering_files(
    item: &PasteItem,
    coordinate: &PasteCoordinate,
    provider: &UserDataPathProvider,
) {
    if item.marketing_path().is_some() {
        return;
    }
    let content_addressed = generated_rendering_file_path(
        coordinate,
        provider,
        &format!("openGraphImage-{}.png", item.hash()),
    );
    let legacy = generated_rendering_file_path(coordinate, provider, OPEN_GRAPH_IMAGE);
    let root = provider.resolve(AppFileType::OpenGraph);
    for path in [content_addressed, legacy] {
        delete_file_under(&path, &root);
    }
}

fn generated_rendering_file_path(
    coordinate: &PasteCoordinate,
    provider: &UserDataPathProvider,
    file_name: &str,
) -> PathBuf {
    provider
        .resolve(AppFileType::OpenGraph)
        .join(create_paste_relative_path(coordinate, file_name))
}

/// Kotlin `PasteFiles.getAppFileType`.
fn app_file_type(item: &PasteItem) -> AppFileType {
    match item {
        PasteItem::Images(_) => AppFileType::Image,
        _ => AppFileType::File,
    }
}

/// Kotlin `PasteFiles.getFilePaths`: each listed file of a files or images item, under the
/// item's `basePath` or else its managed-storage root. Other items list none.
pub fn get_file_paths(item: &PasteItem, provider: &UserDataPathProvider) -> Vec<PathBuf> {
    let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
        return Vec::new();
    };
    let base_path = file_base_path(item, provider).expect("a file item has a base path");
    files
        .relative_path_list
        .iter()
        .map(|relative_path| {
            stored_path_segments(relative_path)
                .into_iter()
                .fold(base_path.clone(), |path, segment| path.join(segment))
        })
        .collect()
}

/// Kotlin `resolveBasePath`, with the managed directory as the default.
pub fn file_base_path(item: &PasteItem, provider: &UserDataPathProvider) -> Option<PathBuf> {
    let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
        return None;
    };
    Some(
        files
            .base_path
            .as_deref()
            .map_or_else(|| provider.resolve(app_file_type(item)), PathBuf::from),
    )
}

/// Ports of Kotlin `PasteDirectoryCleanupTest`, and the URL preview images.
#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use crosspaste_core::paste::{FileInfoTree, PasteCollection, create, paste_state};
    use serde_json::json;

    use super::*;

    const DAY: i64 = 1_700_000_000_000;

    fn relative_path(id: i64, create_time: i64, file_name: &str) -> String {
        create_paste_relative_path(
            &PasteCoordinate {
                id,
                app_instance_id: "app".into(),
                create_time,
            },
            file_name,
        )
    }

    fn files_item(relative_paths: &[String], base_path: Option<String>) -> PasteItem {
        let tree = relative_paths
            .iter()
            .map(|path| {
                let name = stored_path_segments(path)
                    .last()
                    .unwrap_or(&"_")
                    .to_string();
                (
                    name,
                    FileInfoTree::File {
                        size: 1,
                        hash: "h".into(),
                    },
                )
            })
            .collect();
        PasteItem::Files(create::files(
            Vec::new(),
            base_path,
            relative_paths.to_vec(),
            tree,
            None,
        ))
    }

    fn paste_data(id: i64, create_time: i64, item: PasteItem) -> PasteData {
        PasteData {
            id,
            app_instance_id: "app".into(),
            paste_type: item.paste_type().code,
            size: item.size(),
            hash: item.hash().into(),
            paste_appear_item: Some(item),
            paste_collection: PasteCollection::default(),
            create_time,
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        }
    }

    fn files_paste(id: i64, create_time: i64, relative_paths: &[String]) -> PasteData {
        paste_data(id, create_time, files_item(relative_paths, None))
    }

    fn write(root: &Path, relative_path: &str) -> PathBuf {
        let path = root.join(relative_path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "x").unwrap();
        path
    }

    fn setup() -> (tempfile::TempDir, UserDataPathProvider) {
        let storage = tempfile::tempdir().unwrap();
        let provider = UserDataPathProvider::new(storage.path().to_path_buf());
        (storage, provider)
    }

    #[test]
    fn deleting_a_paste_removes_its_whole_directory_under_every_per_paste_root() {
        let (storage, provider) = setup();
        let files = storage.path().join("files");
        let own = relative_path(7, DAY, "a.txt");
        let own_file = write(&files, &own);
        // Left next to the file by older versions; not part of the record
        let thumbnail = own_file.with_file_name("thumbnail_a.png");
        fs::write(&thumbnail, "x").unwrap();
        // The FILE-to-IMAGE move left this side's directory behind
        let image_side = write(
            &storage.path().join("images"),
            &relative_path(7, DAY, "b.png"),
        );
        let other_paste = write(&files, &relative_path(8, DAY, "a.txt"));

        clear_paste_data(&files_paste(7, DAY, &[own]), &provider);

        assert!(!own_file.parent().unwrap().exists());
        assert!(!thumbnail.exists());
        assert!(!image_side.parent().unwrap().exists());
        assert!(
            other_paste.exists(),
            "another paste's directory must survive"
        );
    }

    #[test]
    fn stored_paths_win_when_the_create_time_moved_to_another_day() {
        let (storage, provider) = setup();
        let stored = relative_path(7, DAY, "a.txt");
        let file = write(&storage.path().join("files"), &stored);

        clear_paste_data(&files_paste(7, DAY + 3 * 86_400_000, &[stored]), &provider);

        assert!(!file.parent().unwrap().exists());
    }

    #[test]
    fn placeholder_row_of_a_failed_copy_still_reclaims_the_copied_files() {
        let (storage, provider) = setup();
        let copied = write(
            &storage.path().join("files"),
            &relative_path(7, DAY, "first-of-three.txt"),
        );

        clear_paste_data(&files_paste(7, DAY, &[]), &provider);

        assert!(!copied.exists());
    }

    #[test]
    fn dropping_one_item_keeps_the_directory_its_siblings_live_in() {
        let (storage, provider) = setup();
        let files = storage.path().join("files");
        let dropped = relative_path(7, DAY, "dup.png");
        let dropped_file = write(&files, &dropped);
        let sibling = write(&files, &relative_path(7, DAY, "kept.png"));

        clear_paste_item(&files_item(&[dropped], None), true, &provider);

        assert!(!dropped_file.exists());
        assert!(sibling.exists());
    }

    #[test]
    fn deleting_a_paste_does_not_create_missing_roots() {
        let (storage, provider) = setup();
        write(
            &storage.path().join("files"),
            &relative_path(7, DAY, "a.txt"),
        );
        let url = PasteItem::Url(create::url(Vec::new(), "https://crosspaste.com", None));

        clear_paste_data(&files_paste(7, DAY, &[]), &provider);
        clear_paste_data(&paste_data(8, DAY, url), &provider);

        assert!(!storage.path().join("opengraph").exists());
        assert!(!storage.path().join("images").exists());
    }

    #[test]
    fn path_traversal_in_stored_paths_does_not_delete_outside_managed_storage() {
        let base = tempfile::tempdir().unwrap();
        let storage = base.path().join("storage");
        fs::create_dir_all(storage.join("files")).unwrap();
        let provider = UserDataPathProvider::new(storage);
        // files/../../7 resolves to base/7, outside managed storage
        let outside_file = write(base.path(), "7/keep.txt");
        let listed_outside = write(base.path(), "7/a.txt");

        clear_paste_data(&files_paste(7, DAY, &["../../7/a.txt".into()]), &provider);

        assert!(
            outside_file.exists(),
            "files outside managed storage must stay"
        );
        assert!(
            listed_outside.exists(),
            "a listed file outside managed storage must stay"
        );
    }

    #[test]
    fn an_absolute_stored_path_stays_under_the_root() {
        let (storage, provider) = setup();
        fs::create_dir_all(storage.path().join("files")).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = write(outside.path(), "a.txt");
        let absolute = outside_file.to_string_lossy().into_owned();
        let item = files_item(std::slice::from_ref(&absolute), None);

        // Kotlin's okio resolve would return the absolute path itself; Rust re-roots it
        let rerooted = stored_path_segments(&absolute)
            .into_iter()
            .fold(storage.path().join("files"), |path, segment| {
                path.join(segment)
            });
        assert_eq!(get_file_paths(&item, &provider), [rerooted]);

        clear_paste_item(&item, true, &provider);

        assert!(
            outside_file.exists(),
            "Kotlin would delete it; Rust keeps it"
        );
    }

    #[test]
    fn a_stored_path_naming_the_root_deletes_nothing() {
        let (storage, provider) = setup();
        let other = write(
            &storage.path().join("files"),
            &relative_path(8, DAY, "a.txt"),
        );

        for stored in ["", ".", "app/.."] {
            clear_paste_item(&files_item(&[stored.into()], None), true, &provider);
        }

        assert!(other.exists());
    }

    #[test]
    fn collection_items_are_cleared_too() {
        let (storage, provider) = setup();
        let files = storage.path().join("files");
        // Under another paste's id, so only the item cleanup (not the directory one) reaches it
        let foreign = relative_path(99, DAY, "a.txt");
        let foreign_file = write(&files, &foreign);
        let own = relative_path(7, DAY, "b.txt");
        let own_file = write(&files, &own);
        let mut paste = paste_data(
            7,
            DAY,
            PasteItem::Text(create::text(Vec::new(), "text".into(), None)),
        );
        paste.paste_collection.paste_items = vec![files_item(&[foreign, own], None)];

        clear_paste_data(&paste, &provider);

        assert!(!foreign_file.exists());
        assert!(!own_file.parent().unwrap().exists());
    }

    #[test]
    fn a_url_hash_cannot_climb_out_of_the_opengraph_root() {
        let base = tempfile::tempdir().unwrap();
        let storage = base.path().join("storage");
        let provider = UserDataPathProvider::new(storage.clone());
        let mut url = create::url(Vec::new(), "https://crosspaste.com", None);
        url.hash = "x/../../../../../../victim".into();
        // The directory the path climbs out of must exist for the OS to resolve `..`
        let start = storage
            .join("opengraph")
            .join(relative_path(7, DAY, "openGraphImage-x"));
        fs::create_dir_all(&start).unwrap();
        let victim = write(base.path(), "victim.png");
        let url = PasteItem::Url(url);

        clear_rendering_files(
            &url,
            &paste_data(7, DAY, url.clone()).paste_coordinate(),
            &provider,
        );

        assert!(victim.exists());
    }

    #[test]
    fn stored_paths_with_windows_backslashes_are_cleaned_up() {
        let (storage, provider) = setup();
        let file = write(&storage.path().join("files"), "app/20231114/7/a.txt");

        clear_paste_data(
            &files_paste(7, DAY + 3 * 86_400_000, &["app\\20231114\\7\\a.txt".into()]),
            &provider,
        );

        assert!(!file.parent().unwrap().exists());
    }

    #[test]
    fn files_under_a_base_path_belong_to_the_user_and_stay() {
        let (storage, provider) = setup();
        let user_dir = tempfile::tempdir().unwrap();
        let user_file = write(user_dir.path(), "report.pdf");
        let item = files_item(
            &["report.pdf".into()],
            Some(user_dir.path().to_string_lossy().into_owned()),
        );

        clear_paste_data(&paste_data(7, DAY, item), &provider);

        assert!(user_file.exists());
        assert!(storage.path().read_dir().unwrap().next().is_none());
    }

    #[test]
    fn images_resolve_under_the_images_root() {
        let (storage, provider) = setup();
        let path = relative_path(7, DAY, "a.png");
        let PasteItem::Files(files) = files_item(std::slice::from_ref(&path), None) else {
            unreachable!()
        };
        assert_eq!(
            get_file_paths(&PasteItem::Images(files), &provider),
            [storage.path().join("images").join(&path)]
        );
        assert!(
            get_file_paths(
                &PasteItem::Url(create::url(Vec::new(), "x", None)),
                &provider
            )
            .is_empty()
        );
    }

    #[test]
    fn url_preview_images_go_under_both_names_unless_bundled() {
        let (storage, provider) = setup();
        let opengraph = storage.path().join("opengraph");
        let url = PasteItem::Url(create::url(Vec::new(), "https://crosspaste.com", None));
        let current = write(
            &opengraph,
            &relative_path(7, DAY, &format!("openGraphImage-{}.png", url.hash())),
        );
        let legacy = write(&opengraph, &relative_path(7, DAY, OPEN_GRAPH_IMAGE));
        clear_rendering_files(
            &url,
            &paste_data(7, DAY, url.clone()).paste_coordinate(),
            &provider,
        );
        assert!(!current.exists());
        assert!(!legacy.exists());

        let extra_info = json!({"marketingPath": "bundled.png"});
        let marketing = PasteItem::Url(create::url(
            Vec::new(),
            "https://crosspaste.com",
            extra_info.as_object().cloned(),
        ));
        let kept = write(&opengraph, &relative_path(8, DAY, OPEN_GRAPH_IMAGE));
        clear_rendering_files(
            &marketing,
            &paste_data(8, DAY, marketing.clone()).paste_coordinate(),
            &provider,
        );
        assert!(kept.exists());
    }
}
