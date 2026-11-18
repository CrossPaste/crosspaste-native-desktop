//! The local half of Kotlin `PasteReleaseService.releaseLocalPasteData`: a collected capture
//! runs through the process plugins and its LOADING row becomes LOADED, retiring older rows of
//! the same content.
//!
//! Not yet: the sync task (auto-sync on capture), the rendering task and `CurrentPaste` (UI),
//! and the file and image paths (reference files, the image dedup window), which come with
//! those features.

use std::sync::Arc;

use crosspaste_core::paste::search_content::create_search_content;
use crosspaste_core::paste::{PasteCollection, PasteItem, reader};
use crosspaste_storage::paste::SqlPasteDao;
use tracing::debug;

use super::plugin::process_plugin::PasteProcessPlugin;

pub struct PasteReleaseService {
    dao: Arc<SqlPasteDao>,
    plugins: Vec<Box<dyn PasteProcessPlugin>>,
}

impl PasteReleaseService {
    pub fn new(dao: Arc<SqlPasteDao>, plugins: Vec<Box<dyn PasteProcessPlugin>>) -> Self {
        Self { dao, plugins }
    }

    /// Finishes the LOADING row `id` with `items`. Nothing happens when the row is no longer
    /// loading (deleted meanwhile); an empty result after the plugins deletes it.
    pub fn release_local_paste_data(
        &self,
        id: i64,
        items: Vec<PasteItem>,
    ) -> Result<(), crosspaste_storage::Error> {
        let Some(paste_data) = self.dao.get_loading_paste_data(id)? else {
            // Kotlin clears the items' files here; non-file items own none.
            return Ok(());
        };
        let coordinate = paste_data.paste_coordinate();
        let source = paste_data.source.as_deref();
        let mut items = items;
        for plugin in &self.plugins {
            items = plugin.process(&coordinate, items, source);
        }
        if items.is_empty() {
            self.dao.mark_delete_paste_data(id)?;
            return Ok(());
        }

        let size = items.iter().map(PasteItem::size).sum();
        // The first item is the appear item, the rest the collection.
        let first = items.remove(0);
        let hash = first.hash().to_owned();
        let paste_type = first.paste_type();
        let search_content =
            create_search_content(source, reader::get_search_content(&first).as_deref());
        let changed = self.dao.update_paste_data_to_loaded(
            id,
            &first,
            &PasteCollection { paste_items: items },
            paste_type.code,
            &search_content,
            size,
            &hash,
        )?;
        if changed {
            let retired = self.dao.mark_delete_same_hash(id, paste_type.code, &hash)?;
            debug!("Released paste {id}; retired the same content in tasks {retired:?}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::{PasteData, PasteType, create, paste_state};
    use crosspaste_storage::Database;
    use crosspaste_storage::path::UserDataPathProvider;

    use super::*;
    use crate::paste::plugin::process_plugin::process_plugins;

    fn service() -> (Arc<SqlPasteDao>, PasteReleaseService) {
        let database = Arc::new(Database::open_in_memory().unwrap());
        let app_info = AppInfo {
            app_instance_id: "test-instance".into(),
            app_version: "1.0.0".into(),
            app_revision: "abc".into(),
            user_name: "testUser".into(),
            pairing_version: None,
        };
        let storage = Arc::new(UserDataPathProvider::new(
            std::env::temp_dir().join("crosspaste-test-unused-storage"),
        ));
        let dao = Arc::new(SqlPasteDao::new(app_info, database, storage));
        let release = PasteReleaseService::new(dao.clone(), process_plugins(1 << 20));
        (dao, release)
    }

    fn loading_row(dao: &SqlPasteDao) -> i64 {
        let paste = PasteData {
            app_instance_id: "test-instance".into(),
            paste_type: PasteType::INVALID.code,
            source: Some("Notes".into()),
            paste_state: paste_state::LOADING,
            ..PasteData::default()
        };
        dao.create_paste_data(&paste, None).unwrap()
    }

    fn text(value: &str) -> PasteItem {
        PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            value.into(),
            None,
        ))
    }

    #[test]
    fn a_release_loads_the_row_and_retires_the_same_content() {
        let (dao, release) = service();
        let first = loading_row(&dao);
        release
            .release_local_paste_data(first, vec![text("#FF0000")])
            .unwrap();
        let row = dao.get_loaded_paste_data(first).unwrap().unwrap();
        // TextToColor added a color, which Sort put first.
        assert_eq!(row.paste_type(), PasteType::COLOR);
        assert_eq!(row.paste_collection.paste_items, vec![text("#FF0000")]);
        assert_eq!(row.paste_search_content.as_deref(), Some("Notes FF0000FF"));

        let second = loading_row(&dao);
        release
            .release_local_paste_data(second, vec![text("#FF0000")])
            .unwrap();
        assert!(dao.get_loaded_paste_data(second).unwrap().is_some());
        assert!(dao.get_delete_paste_data(first).unwrap().is_some());
    }

    #[test]
    fn nothing_left_deletes_the_row_and_a_row_no_longer_loading_is_left_alone() {
        let (dao, release) = service();
        let empty = loading_row(&dao);
        release
            .release_local_paste_data(empty, vec![text("")])
            .unwrap();
        assert!(dao.get_delete_paste_data(empty).unwrap().is_some());

        let deleted = loading_row(&dao);
        dao.mark_delete_paste_data(deleted).unwrap();
        release
            .release_local_paste_data(deleted, vec![text("late")])
            .unwrap();
        assert!(dao.get_loaded_paste_data(deleted).unwrap().is_none());
    }
}
