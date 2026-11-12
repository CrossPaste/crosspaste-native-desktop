//! Port of Kotlin `SqlPasteDao` (`PasteDatabase.sq`), with its `PasteDao` and `SearchPasteData`
//! interfaces, which have no other implementation.
//!
//! Ported so far: reading rows, the list and search queries, the size and cleanup lookups, and
//! the state and time updates. Still in Kotlin only:
//! - creating and editing rows (`createPasteData`, `updateFilePath`, `updatePasteContent`,
//!   `updatePasteAppearItemIfUnchanged`): they need the item reader's search text;
//! - deleting rows (`markDelete*`, `cutPasteData`, `deletePasteData`, `markDeleteByCleanTime`):
//!   they queue tasks and clear files;
//! - the pull cursors and pending receives, export, and `getPasteResourceInfo`.
//!
//! The `Flow` variants (`getPasteDataFlow`, `searchPasteDataFlow`,
//! `getNoDeletePasteDataFlow`) are plain queries until the UI needs change notifications.

use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::paste::{PasteCollection, PasteData, PasteItem, PasteType, paste_state};
use crosspaste_core::time::now_epoch_millis;
use rusqlite::types::Value;
use rusqlite::{OptionalExtension, Result, Row, params, params_from_iter};

use super::{in_list, paste_search_fts_query};
use crate::Database;

const DAY_MILLIS: i64 = 24 * 60 * 60 * 1000;

/// The `WHERE` filters shared by `simpleSearch`, `simpleSearchAsc`, and `complexSearch`.
const SEARCH_FILTERS: &str = "CASE WHEN :appInstanceId IS NOT NULL
        THEN CASE WHEN :local
            THEN appInstanceId = :appInstanceId
            ELSE appInstanceId != :appInstanceId
        END
        ELSE TRUE
    END AND
    (:filterByPasteType OR (pasteType IN {types})) AND
    CASE WHEN :tagId IS NOT NULL
        THEN EXISTS (
            SELECT 1 FROM PasteTagEntity
            WHERE PasteTagEntity.pasteId = PasteDataEntity.id
            AND PasteTagEntity.tagId = :tagId
        )
        ELSE TRUE
    END";

/// The filters of a paste search (Kotlin `searchPasteData` parameters).
#[derive(Debug, Clone)]
pub struct PasteSearch {
    /// Words every result's search content must have a word starting with; empty lists all.
    pub search_terms: Vec<String>,
    /// `Some(true)`: only this device's pastes; `Some(false)`: only other devices'.
    pub local: Option<bool>,
    /// Paste type codes to OR-match; empty means every type.
    pub paste_type_list: Vec<i32>,
    /// `true`: newest first.
    pub sort: bool,
    pub tag: Option<i64>,
    pub limit: i64,
}

impl PasteSearch {
    /// Kotlin's defaults: every device and type, newest first, no tag.
    pub fn new(search_terms: Vec<String>, limit: i64) -> Self {
        Self {
            search_terms,
            local: None,
            paste_type_list: Vec::new(),
            sort: true,
            tag: None,
            limit,
        }
    }
}

pub struct SqlPasteDao {
    app_info: AppInfo,
    database: Arc<Database>,
}

impl SqlPasteDao {
    pub fn new(app_info: AppInfo, database: Arc<Database>) -> Self {
        Self { app_info, database }
    }

    /// Kotlin `getNoDeletePasteData`: a loading or loaded row.
    pub fn get_no_delete_paste_data(&self, id: i64) -> Result<Option<PasteData>> {
        self.get_paste_data(id, &[paste_state::LOADING, paste_state::LOADED])
    }

    pub fn get_loading_paste_data(&self, id: i64) -> Result<Option<PasteData>> {
        self.get_paste_data(id, &[paste_state::LOADING])
    }

    /// Kotlin `getLoadedPasteDataBlock`.
    pub fn get_loaded_paste_data(&self, id: i64) -> Result<Option<PasteData>> {
        self.get_paste_data(id, &[paste_state::LOADED])
    }

    /// A row marked deleted and not yet removed.
    pub fn get_delete_paste_data(&self, id: i64) -> Result<Option<PasteData>> {
        self.get_paste_data(id, &[paste_state::DELETED])
    }

    fn get_paste_data(&self, id: i64, states: &[i32]) -> Result<Option<PasteData>> {
        let sql = format!(
            "SELECT * FROM PasteDataEntity WHERE id = ?1 AND pasteState IN {}",
            in_list(2, states.len())
        );
        let params: Vec<Value> = std::iter::once(Value::Integer(id))
            .chain(states.iter().map(|s| Value::Integer(i64::from(*s))))
            .collect();
        self.database
            .connection()
            .query_row(&sql, params_from_iter(params), paste_data_from_row)
            .optional()
    }

    /// The ids among `ids` whose rows exist and are not marked deleted.
    pub fn filter_existing_ids(&self, ids: &[i64]) -> Result<Vec<i64>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT id FROM PasteDataEntity\nWHERE id IN {} AND pasteState != -1",
            in_list(1, ids.len())
        );
        self.query_ids(&sql, params_from_iter(ids))
    }

    pub fn get_remote_loading_paste_ids(&self) -> Result<Vec<i64>> {
        self.query_ids(
            "SELECT id FROM PasteDataEntity\nWHERE remote = 1 AND pasteState = 0",
            [],
        )
    }

    pub fn get_latest_loaded_paste_data(&self) -> Result<Option<PasteData>> {
        self.database
            .connection()
            .query_row(
                "SELECT * FROM PasteDataEntity WHERE pasteState = 1 ORDER BY createTime DESC, id DESC LIMIT 1",
                [],
                paste_data_from_row,
            )
            .optional()
    }

    /// The query behind Kotlin `getPasteDataFlow`: the newest rows not marked deleted.
    pub fn get_paste_data_list(&self, limit: i64) -> Result<Vec<PasteData>> {
        self.query_paste_data(
            "SELECT * FROM PasteDataEntity WHERE pasteState != -1 ORDER BY createTime DESC, id DESC LIMIT ?",
            [limit],
        )
    }

    /// Loaded, untagged rows from the last day with the same content, while `exclude_id` is
    /// itself still loaded: when two copies are released at once, the one retired first must
    /// not retire the other.
    pub fn get_same_hash_paste_data_ids(
        &self,
        hash: &str,
        paste_type: i32,
        exclude_id: i64,
    ) -> Result<Vec<i64>> {
        self.query_ids(
            "SELECT id FROM PasteDataEntity
WHERE hash = :hash AND
    pasteType = :pasteType AND
    pasteState != -1 AND
    pasteState = 1 AND
    createTime > :createTime AND
    id != :id AND
    NOT EXISTS (
        SELECT 1 FROM PasteTagEntity
        WHERE PasteTagEntity.pasteId = PasteDataEntity.id
    ) AND
    EXISTS (
        SELECT 1 FROM PasteDataEntity AS probe
        WHERE probe.id = :id AND probe.pasteState = 1
    )",
            rusqlite::named_params! {
                ":hash": hash,
                ":pasteType": paste_type,
                ":createTime": now_epoch_millis() - DAY_MILLIS,
                ":id": exclude_id,
            },
        )
    }

    /// A loaded, locally collected row with the same content created inside
    /// (`min_create_time`, `max_create_time`): the keep-first dedup probe.
    pub fn get_recent_same_hash_local_paste_id(
        &self,
        hash: &str,
        paste_type: i32,
        min_create_time: i64,
        max_create_time: i64,
        exclude_id: i64,
    ) -> Result<Option<i64>> {
        self.database
            .connection()
            .query_row(
                "SELECT id FROM PasteDataEntity
WHERE hash = ? AND
    pasteType = ? AND
    pasteState = 1 AND
    remote = 0 AND
    createTime > ? AND
    createTime < ? AND
    id != ?
LIMIT 1",
                params![
                    hash,
                    paste_type,
                    min_create_time,
                    max_create_time,
                    exclude_id
                ],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn get_active_count(&self) -> Result<i64> {
        self.query_i64(
            "SELECT count(*) FROM PasteDataEntity\nWHERE pasteState != -1",
            [],
        )
    }

    /// Total size of the rows not marked deleted: all of them, or only the tagged ones.
    pub fn get_size(&self, all_or_tagged: bool) -> Result<i64> {
        let sql = if all_or_tagged {
            "SELECT SUM(size) FROM PasteDataEntity\nWHERE pasteState != -1"
        } else {
            "SELECT SUM(size) FROM PasteDataEntity
WHERE pasteState != -1
  AND EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )"
        };
        self.query_sum(sql, [])
    }

    pub fn get_min_paste_data_create_time(&self) -> Result<Option<i64>> {
        self.database.connection().query_row(
            "SELECT MIN(createTime) FROM PasteDataEntity\nWHERE pasteState != -1",
            [],
            |row| row.get(0),
        )
    }

    pub fn get_size_by_time_less_than(&self, time: i64) -> Result<i64> {
        self.query_sum(
            "SELECT SUM(size) FROM PasteDataEntity\nWHERE createTime < ? AND pasteState != -1",
            [time],
        )
    }

    /// The `createTime` at which the oldest untagged rows add up to `target_size`, or `None`
    /// when they never do.
    pub fn find_clean_time_by_cumulative_size(&self, target_size: i64) -> Result<Option<i64>> {
        const BATCH_SIZE: i64 = 500;
        let conn = self.database.connection();
        let mut statement = conn.prepare(
            "SELECT id, createTime, size FROM PasteDataEntity
WHERE pasteState != -1
  AND NOT EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )
  AND (createTime > :afterTime OR (createTime = :afterTime AND id > :afterId))
ORDER BY createTime ASC, id ASC
LIMIT :limit",
        )?;
        let mut cumulative_size = 0;
        let (mut after_time, mut after_id) = (-1_i64, -1_i64);
        loop {
            let batch: Vec<(i64, i64, i64)> = statement
                .query_map(
                    rusqlite::named_params! {
                        ":afterTime": after_time,
                        ":afterId": after_id,
                        ":limit": BATCH_SIZE,
                    },
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?
                .collect::<Result<_>>()?;
            let Some(&(last_id, last_time, _)) = batch.last() else {
                return Ok(None);
            };
            for (_, create_time, size) in batch {
                cumulative_size += size;
                if cumulative_size >= target_size {
                    return Ok(Some(create_time));
                }
            }
            (after_time, after_id) = (last_time, last_id);
        }
    }

    /// Kotlin `updateCreateTime`: moves the row to now, so it lists first.
    pub fn update_create_time(&self, id: i64) -> Result<()> {
        self.database.connection().execute(
            "UPDATE PasteDataEntity\nSET createTime = ?\nWHERE id = ?",
            params![now_epoch_millis(), id],
        )?;
        Ok(())
    }

    pub fn update_paste_state(&self, id: i64, paste_state: i32) -> Result<()> {
        self.database.connection().execute(
            "UPDATE PasteDataEntity\nSET pasteState = ?\nWHERE id = ?",
            params![paste_state, id],
        )?;
        Ok(())
    }

    /// Kotlin `searchPasteData`. Without search terms the list walks the `createTime` index
    /// (`simpleSearch` / `simpleSearchAsc`); with terms the FTS index drives the query
    /// (`complexSearch`).
    pub fn search_paste_data(&self, search: &PasteSearch) -> Result<Vec<PasteData>> {
        // An empty type list skips the type filter. SQLDelight's IN needs a non-empty list,
        // so Kotlin passes a dummy type; so does this.
        let filter_by_paste_type = search.paste_type_list.is_empty();
        let paste_types = if filter_by_paste_type {
            vec![PasteType::INVALID.code]
        } else {
            search.paste_type_list.clone()
        };
        let type_names: Vec<String> = (0..paste_types.len())
            .map(|i| format!(":type{i}"))
            .collect();
        let filters = SEARCH_FILTERS.replace("{types}", &format!("({})", type_names.join(", ")));

        let mut params: Vec<(String, Value)> = vec![
            (
                ":appInstanceId".into(),
                search.local.map_or(Value::Null, |_| {
                    Value::Text(self.app_info.app_instance_id.clone())
                }),
            ),
            (":local".into(), Value::from(search.local == Some(true))),
            (
                ":filterByPasteType".into(),
                Value::from(filter_by_paste_type),
            ),
            (
                ":tagId".into(),
                search.tag.map_or(Value::Null, Value::Integer),
            ),
            (":number".into(), Value::Integer(search.limit)),
        ];
        params.extend(
            type_names
                .into_iter()
                .zip(paste_types)
                .map(|(name, code)| (name, Value::from(code))),
        );

        let sql = if search.search_terms.is_empty() {
            tracing::info!("Creating paste simpleSearch");
            // Two fixed-direction queries, so the list can use its createTime index.
            let direction = if search.sort { "DESC" } else { "ASC" };
            format!(
                "SELECT * FROM PasteDataEntity
WHERE
    pasteState != -1 AND
    {filters}
ORDER BY createTime {direction}, id {direction}
LIMIT :number"
            )
        } else {
            let search_query = paste_search_fts_query(&search.search_terms);
            tracing::info!("Creating paste query: {search_query}");
            params.push((":searchQuery".into(), Value::Text(search_query)));
            params.push((":sort".into(), Value::from(search.sort)));
            format!(
                "SELECT PasteDataEntity.*
FROM PasteDataEntity
JOIN PasteDataEntityFts ON PasteDataEntity.id = PasteDataEntityFts.rowid
WHERE
    pasteState != -1 AND
    PasteDataEntityFts MATCH (:searchQuery) AND
    {filters}
ORDER BY CASE WHEN :sort THEN createTime ELSE -createTime END DESC
LIMIT :number"
            )
        };
        let named: Vec<(&str, &dyn rusqlite::ToSql)> = params
            .iter()
            .map(|(name, value)| (name.as_str(), value as &dyn rusqlite::ToSql))
            .collect();
        self.query_paste_data(&sql, named.as_slice())
    }

    /// Rows not marked deleted that were copied from the app `source`.
    pub fn search_by_source(&self, source: &str) -> Result<Vec<PasteData>> {
        self.query_paste_data(
            "SELECT PasteDataEntity.*\nFROM PasteDataEntity\nWHERE\n    pasteState != -1 AND\n    source = :source",
            [source],
        )
    }

    /// The source apps of this device's rows not marked deleted.
    pub fn get_distinct_sources(&self) -> Result<Vec<String>> {
        let conn = self.database.connection();
        let mut statement = conn.prepare(
            "SELECT DISTINCT source FROM PasteDataEntity WHERE source IS NOT NULL AND pasteState != -1 AND appInstanceId = :appInstanceId",
        )?;
        statement
            .query_map([&self.app_info.app_instance_id], |row| row.get(0))?
            .collect()
    }

    fn query_paste_data(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<PasteData>> {
        let conn = self.database.connection();
        let mut statement = conn.prepare(sql)?;
        statement.query_map(params, paste_data_from_row)?.collect()
    }

    fn query_ids(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<i64>> {
        let conn = self.database.connection();
        let mut statement = conn.prepare(sql)?;
        statement.query_map(params, |row| row.get(0))?.collect()
    }

    fn query_i64(&self, sql: &str, params: impl rusqlite::Params) -> Result<i64> {
        self.database
            .connection()
            .query_row(sql, params, |row| row.get(0))
    }

    /// `SUM` is NULL over no rows; Kotlin reads that as 0.
    fn query_sum(&self, sql: &str, params: impl rusqlite::Params) -> Result<i64> {
        self.database
            .connection()
            .query_row(sql, params, |row| row.get::<_, Option<i64>>(0))
            .map(Option::unwrap_or_default)
    }
}

/// Kotlin `PasteData.mapper`, over the columns of `SELECT *` in table order. An appear item
/// that does not decode becomes `None` (logged); a collection keeps the items that decode.
fn paste_data_from_row(row: &Row) -> Result<PasteData> {
    let paste_appear_item = row.get::<_, Option<String>>(3)?.and_then(|stored| {
        let item = PasteItem::from_stored_json(&stored);
        if item.is_none() {
            tracing::error!("Unsupported or invalid stored pasteAppearItem; using null");
        }
        item
    });
    Ok(PasteData {
        id: row.get(0)?,
        app_instance_id: row.get(1)?,
        favorite: row.get(2)?,
        paste_appear_item,
        paste_collection: PasteCollection::from_stored_json_tolerant(&row.get::<_, String>(4)?),
        paste_type: row.get(5)?,
        source: row.get(6)?,
        size: row.get(7)?,
        hash: row.get(8)?,
        create_time: row.get(9)?,
        paste_search_content: row.get(10)?,
        paste_state: row.get(11)?,
        remote: row.get(12)?,
    })
}

#[cfg(test)]
pub(crate) mod test_support {
    use crosspaste_core::paste::search_content::create_search_content;
    use crosspaste_core::paste::{PasteItem, create};

    use super::*;

    /// A loaded text paste from this device, created now.
    pub fn text_paste(text: &str) -> PasteData {
        let item = create::text(vec!["text/plain".into()], text.into(), None);
        PasteData {
            app_instance_id: "test-instance".into(),
            paste_type: PasteType::TEXT.code,
            size: item.size,
            hash: item.hash.clone(),
            paste_appear_item: Some(PasteItem::Text(item)),
            create_time: now_epoch_millis(),
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        }
    }

    /// Stands in for `createPasteData` (part of a later port): writes the row with the
    /// `createPasteDataEntity` statement and the search text of a text item.
    pub fn insert(database: &Database, paste: &PasteData) -> i64 {
        let text = match &paste.paste_appear_item {
            Some(PasteItem::Text(item)) => item.text.to_lowercase(),
            _ => String::new(),
        };
        let conn = database.connection();
        conn.execute(
            "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteAppearItem, pasteCollection, pasteType, source, size, hash, createTime, pasteSearchContent, pasteState, remote)
VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                paste.app_instance_id,
                paste.favorite,
                paste.paste_appear_item.as_ref().map(PasteItem::to_stored_json),
                paste.paste_collection.to_stored_json(),
                paste.paste_type,
                paste.source,
                paste.size,
                paste.hash,
                paste.create_time,
                create_search_content(paste.source.as_deref(), [text.as_str()]),
                paste.paste_state,
                paste.remote,
            ],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    pub fn insert_text(database: &Database, text: &str) -> i64 {
        insert(database, &text_paste(text))
    }
}

/// Ports of the read, search, size, and lookup cases of Kotlin `PasteDaoTest`.
#[cfg(test)]
mod tests {
    use crosspaste_core::paste::{PasteItem, create};

    use super::test_support::{insert, insert_text, text_paste};
    use super::*;
    use crate::paste::SqlPasteTagDao;

    struct Fixture {
        database: Arc<Database>,
        dao: SqlPasteDao,
        tags: SqlPasteTagDao,
    }

    fn fixture() -> Fixture {
        let database = Arc::new(Database::open_in_memory().unwrap());
        let app_info = AppInfo {
            app_instance_id: "test-instance".into(),
            app_version: "1.0.0".into(),
            app_revision: "abc".into(),
            user_name: "testUser".into(),
            pairing_version: None,
        };
        Fixture {
            dao: SqlPasteDao::new(app_info, database.clone()),
            tags: SqlPasteTagDao::new(database.clone()),
            database,
        }
    }

    impl Fixture {
        fn insert(&self, paste: PasteData) -> i64 {
            insert(&self.database, &paste)
        }

        fn insert_text(&self, text: &str) -> i64 {
            insert_text(&self.database, text)
        }

        fn insert_at(&self, text: &str, create_time: i64) -> i64 {
            self.insert(PasteData {
                create_time,
                ..text_paste(text)
            })
        }

        fn insert_with_state(&self, text: &str, paste_state: i32) -> i64 {
            self.insert(PasteData {
                paste_state,
                ..text_paste(text)
            })
        }

        fn search(&self, search: PasteSearch) -> Vec<i64> {
            let results = self.dao.search_paste_data(&search).unwrap();
            results.iter().map(|p| p.id).collect()
        }

        fn total_changes(&self) -> u64 {
            self.database.connection().total_changes()
        }
    }

    fn all(limit: i64) -> PasteSearch {
        PasteSearch::new(Vec::new(), limit)
    }

    fn terms(terms: &[&str]) -> PasteSearch {
        PasteSearch::new(terms.iter().map(|t| t.to_string()).collect(), 100)
    }

    #[test]
    fn reads_a_row_back_by_state() {
        let f = fixture();
        let paste = text_paste("test retrieval");
        let id = f.insert(paste.clone());

        let read = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
        assert_eq!(read.id, id);
        assert_eq!(read.paste_appear_item, paste.paste_appear_item);
        assert_eq!(
            (read.paste_type, &read.hash),
            (paste.paste_type, &paste.hash)
        );
        assert_eq!(read.paste_state, paste_state::LOADED);
        assert!(f.dao.get_loaded_paste_data(id).unwrap().is_some());
        assert!(f.dao.get_loading_paste_data(id).unwrap().is_none());
        assert!(f.dao.get_delete_paste_data(id).unwrap().is_none());
        assert!(f.dao.get_no_delete_paste_data(99999).unwrap().is_none());

        let loading = f.insert_with_state("loading", paste_state::LOADING);
        assert_eq!(
            f.dao
                .get_loading_paste_data(loading)
                .unwrap()
                .unwrap()
                .paste_state,
            paste_state::LOADING
        );
    }

    #[test]
    fn state_updates_move_rows_between_lookups() {
        let f = fixture();
        let id = f.insert_with_state("hello", paste_state::LOADING);
        f.dao.update_paste_state(id, paste_state::LOADED).unwrap();
        assert!(f.dao.get_loaded_paste_data(id).unwrap().is_some());

        f.dao.update_paste_state(id, paste_state::DELETED).unwrap();
        assert!(f.dao.get_no_delete_paste_data(id).unwrap().is_none());
        assert_eq!(
            f.dao
                .get_delete_paste_data(id)
                .unwrap()
                .unwrap()
                .paste_state,
            paste_state::DELETED
        );
        assert!(f.dao.filter_existing_ids(&[id]).unwrap().is_empty());
    }

    #[test]
    fn update_create_time_moves_to_now() {
        let f = fixture();
        let id = f.insert_at("old", 1_000);
        f.dao.update_create_time(id).unwrap();
        assert!(
            f.dao
                .get_no_delete_paste_data(id)
                .unwrap()
                .unwrap()
                .create_time
                > 1_000
        );
    }

    #[test]
    fn unreadable_appear_item_reads_as_none() {
        let f = fixture();
        let id = f.insert_text("hello");
        f.database
            .connection()
            .execute(
                "UPDATE PasteDataEntity SET pasteAppearItem = '{\"type\":\"nope\"}' WHERE id = ?",
                [id],
            )
            .unwrap();
        assert_eq!(
            f.dao
                .get_no_delete_paste_data(id)
                .unwrap()
                .unwrap()
                .paste_appear_item,
            None
        );
    }

    #[test]
    fn search_without_terms_lists_everything() {
        let f = fixture();
        for text in ["apple", "banana", "cherry"] {
            f.insert_text(text);
        }
        assert_eq!(f.search(all(100)).len(), 3);
        assert_eq!(f.search(all(2)).len(), 2);
        assert_eq!(f.dao.get_paste_data_list(2).unwrap().len(), 2);
        assert_eq!(f.dao.get_active_count().unwrap(), 3);
    }

    #[test]
    fn search_orders_by_create_time_in_the_requested_direction() {
        let f = fixture();
        let older = f.insert_at("older", 1_000);
        let middle1 = f.insert_at("middle1", 2_000);
        let middle2 = f.insert_at("middle2", 2_000);
        let newest = f.insert_at("newest", 3_000);
        let deleted = f.insert_at("deleted", 4_000);
        f.dao
            .update_paste_state(deleted, paste_state::DELETED)
            .unwrap();

        // Newest first, with the larger id breaking ties
        assert_eq!(f.search(all(2)), [newest, middle2]);
        assert_eq!(f.search(all(10)), [newest, middle2, middle1, older]);
        // Oldest first, with the smaller id breaking ties
        let asc = |limit| PasteSearch {
            sort: false,
            ..all(limit)
        };
        assert_eq!(f.search(asc(2)), [older, middle1]);
        assert_eq!(f.search(asc(10)), [older, middle1, middle2, newest]);
        assert_eq!(f.dao.get_paste_data_list(10).unwrap()[0].id, newest);
    }

    #[test]
    fn search_with_terms_orders_both_ways() {
        let f = fixture();
        let old = f.insert_at("common old", 1_000);
        let new = f.insert_at("common new", 2_000);
        assert_eq!(f.search(terms(&["common"])), [new, old]);
        assert_eq!(
            f.search(PasteSearch {
                sort: false,
                ..terms(&["common"])
            }),
            [old, new]
        );
        // Terms match word prefixes, and all of them must match.
        assert_eq!(f.search(terms(&["comm", "ne"])), [new]);
    }

    #[test]
    fn search_treats_punctuation_in_terms_as_literals() {
        let f = fixture();
        let id = f.insert_text("mail foo@bar.com today");
        f.insert_text("unrelated note");

        for term in [
            "bar.com", "don't", "c++", "foo@bar", "3.14", "a-b", "say\"hi",
        ] {
            f.dao.search_paste_data(&terms(&[term])).unwrap();
        }
        assert_eq!(f.search(terms(&["bar.com"])), [id]);
    }

    #[test]
    fn search_filters_by_tag_type_and_device() {
        let f = fixture();
        // Distinct times: a term search orders by createTime alone, as in Kotlin.
        let tagged = f.insert_at("tagged item", 1_000);
        let text = f.insert_at("normal item", 2_000);
        let url_item = create::url(Vec::new(), "https://example.com", None);
        let url = f.insert(PasteData {
            paste_type: PasteType::URL.code,
            size: url_item.size,
            hash: url_item.hash.clone(),
            paste_appear_item: Some(PasteItem::Url(url_item)),
            ..text_paste("")
        });
        let remote = f.insert(PasteData {
            app_instance_id: "other-device".into(),
            remote: true,
            ..text_paste("remote item")
        });
        let tag = f.tags.create_paste_tag("Favorite", 0xFF007AFF).unwrap();
        f.tags.switch_pin_paste_tag(tagged, tag).unwrap();

        assert_eq!(
            f.search(PasteSearch {
                tag: Some(tag),
                ..all(100)
            }),
            [tagged]
        );
        assert_eq!(
            f.search(PasteSearch {
                paste_type_list: vec![PasteType::URL.code],
                ..all(100)
            }),
            [url]
        );
        assert_eq!(
            f.search(PasteSearch {
                paste_type_list: vec![PasteType::URL.code, PasteType::TEXT.code],
                ..all(100)
            })
            .len(),
            4
        );
        assert_eq!(
            f.search(PasteSearch {
                local: Some(false),
                ..all(100)
            }),
            [remote]
        );
        assert_eq!(
            f.search(PasteSearch {
                local: Some(true),
                tag: Some(tag),
                ..terms(&["item"])
            }),
            [tagged]
        );
        assert_eq!(
            f.search(PasteSearch {
                local: Some(true),
                ..terms(&["item"])
            }),
            [text, tagged]
        );
    }

    #[test]
    fn sizes_and_times() {
        let f = fixture();
        assert_eq!(f.dao.get_size(true).unwrap(), 0);
        assert_eq!(f.dao.get_min_paste_data_create_time().unwrap(), None);

        let old = text_paste("old");
        let new = text_paste("newer");
        let old_id = f.insert(PasteData {
            create_time: 1_000,
            ..old.clone()
        });
        f.insert(PasteData {
            create_time: 5_000,
            ..new.clone()
        });
        let tag = f.tags.create_paste_tag("Favorite", 0xFF007AFF).unwrap();
        f.tags.switch_pin_paste_tag(old_id, tag).unwrap();

        assert_eq!(f.dao.get_size(true).unwrap(), old.size + new.size);
        assert_eq!(f.dao.get_size(false).unwrap(), old.size);
        assert_eq!(f.dao.get_min_paste_data_create_time().unwrap(), Some(1_000));
        assert_eq!(f.dao.get_size_by_time_less_than(3_000).unwrap(), old.size);
    }

    #[test]
    fn deleting_a_tag_unlinks_its_pastes_from_the_tagged_size() {
        let f = fixture();
        let id = f.insert_text("hello world");
        let tag = f.tags.create_paste_tag("to_delete", 0xFF0000).unwrap();
        f.tags.switch_pin_paste_tag(id, tag).unwrap();
        f.tags.delete_paste_tag(tag).unwrap();
        assert_eq!(f.dao.get_size(false).unwrap(), 0);
    }

    #[test]
    fn clean_time_is_where_untagged_sizes_add_up() {
        let f = fixture();
        assert_eq!(f.dao.find_clean_time_by_cumulative_size(1).unwrap(), None);
        // Each "abcd" is 4 bytes.
        let tagged = f.insert_at("abcd", 500);
        f.insert_at("abcd", 1_000);
        f.insert_at("abcd", 2_000);
        f.insert_at("abcd", 2_000);
        let tag = f.tags.create_paste_tag("keep", 0).unwrap();
        f.tags.switch_pin_paste_tag(tagged, tag).unwrap();

        assert_eq!(
            f.dao.find_clean_time_by_cumulative_size(4).unwrap(),
            Some(1_000)
        );
        assert_eq!(
            f.dao.find_clean_time_by_cumulative_size(5).unwrap(),
            Some(2_000)
        );
        assert_eq!(f.dao.find_clean_time_by_cumulative_size(13).unwrap(), None);
    }

    #[test]
    fn same_hash_lookup_ignores_rows_that_are_still_loading() {
        let f = fixture();
        let paste = text_paste("same");
        let loaded = f.insert(paste.clone());
        f.insert(PasteData {
            paste_state: paste_state::LOADING,
            ..paste.clone()
        });
        let new = f.insert(paste.clone());

        assert_eq!(
            f.dao
                .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, new)
                .unwrap(),
            [loaded]
        );
    }

    /// Only rows from the last day are retired as duplicates.
    #[test]
    fn same_hash_lookup_ignores_rows_older_than_a_day() {
        let f = fixture();
        let paste = text_paste("same");
        f.insert(PasteData {
            create_time: now_epoch_millis() - 2 * DAY_MILLIS,
            ..paste.clone()
        });
        let new = f.insert(paste.clone());

        assert!(
            f.dao
                .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, new)
                .unwrap()
                .is_empty()
        );
    }

    /// A tagged copy is kept: the user chose to keep that row.
    #[test]
    fn same_hash_lookup_ignores_tagged_rows() {
        let f = fixture();
        let paste = text_paste("same");
        let tagged = f.insert(paste.clone());
        let tag = f.tags.create_paste_tag("keep", 0).unwrap();
        f.tags.switch_pin_paste_tag(tagged, tag).unwrap();
        let new = f.insert(paste.clone());

        assert!(
            f.dao
                .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, new)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn same_hash_lookup_from_a_row_already_retired_finds_nothing() {
        let f = fixture();
        let paste = text_paste("same");
        // Two concurrent releases of the same content: both rows land first
        let first = f.insert(paste.clone());
        let second = f.insert(paste.clone());

        // The first release retires the second row ...
        assert_eq!(
            f.dao
                .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, first)
                .unwrap(),
            [second]
        );
        f.dao
            .update_paste_state(second, paste_state::DELETED)
            .unwrap();

        // ... so the second release must not retire the first one in turn
        assert!(
            f.dao
                .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, second)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn recent_same_hash_local_lookup_is_bounded_on_both_sides() {
        let f = fixture();
        let paste = text_paste("shot");
        let kept = f.insert(PasteData {
            create_time: 1_000,
            ..paste.clone()
        });
        f.insert(PasteData {
            create_time: 1_100,
            remote: true,
            ..paste.clone()
        });
        let probe = |min, max, exclude| {
            f.dao
                .get_recent_same_hash_local_paste_id(
                    &paste.hash,
                    paste.paste_type,
                    min,
                    max,
                    exclude,
                )
                .unwrap()
        };
        assert_eq!(probe(900, 1_200, -1), Some(kept));
        assert_eq!(probe(1_000, 1_200, -1), None);
        assert_eq!(probe(900, 1_200, kept), None);
    }

    #[test]
    fn remote_loading_ids_exclude_local_and_finished_rows() {
        let f = fixture();
        let remote_loading = f.insert(PasteData {
            app_instance_id: "remote".into(),
            remote: true,
            paste_state: paste_state::LOADING,
            ..text_paste("a")
        });
        f.insert(PasteData {
            app_instance_id: "remote".into(),
            remote: true,
            ..text_paste("b")
        });
        f.insert_with_state("c", paste_state::LOADING);

        assert_eq!(
            f.dao.get_remote_loading_paste_ids().unwrap(),
            [remote_loading]
        );
    }

    #[test]
    fn latest_loaded_skips_loading_rows() {
        let f = fixture();
        assert!(f.dao.get_latest_loaded_paste_data().unwrap().is_none());
        let loaded = f.insert_at("loaded", 1_000);
        f.insert(PasteData {
            create_time: 2_000,
            paste_state: paste_state::LOADING,
            ..text_paste("loading")
        });
        assert_eq!(
            f.dao.get_latest_loaded_paste_data().unwrap().unwrap().id,
            loaded
        );
    }

    #[test]
    fn sources() {
        let f = fixture();
        let chrome = f.insert(PasteData {
            source: Some("Chrome".into()),
            ..text_paste("a")
        });
        f.insert(PasteData {
            source: Some("Remote App".into()),
            app_instance_id: "other".into(),
            ..text_paste("b")
        });
        f.insert_text("c");

        let ids: Vec<i64> = f
            .dao
            .search_by_source("Chrome")
            .unwrap()
            .iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(ids, [chrome]);
        assert!(f.dao.search_by_source("Nope").unwrap().is_empty());
        assert_eq!(f.dao.get_distinct_sources().unwrap(), ["Chrome"]);
    }

    /// Kotlin `PasteDaoTest`: "FTS is rebuilt only when the search content changes".
    #[test]
    fn fts_is_rebuilt_only_when_the_search_content_changes() {
        let f = fixture();
        let id = f.insert_text("original words");
        let changes_of = |run: &dyn Fn()| {
            let before = f.total_changes();
            run();
            f.total_changes() - before
        };
        let set_search_content = |content: &str| {
            f.database
                .connection()
                .execute(
                    "UPDATE PasteDataEntity SET pasteSearchContent = ? WHERE id = ?",
                    params![content, id],
                )
                .unwrap();
        };

        assert_eq!(changes_of(&|| f.dao.update_create_time(id).unwrap()), 1);
        assert_eq!(
            changes_of(&|| f.dao.update_paste_state(id, paste_state::LOADED).unwrap()),
            1
        );
        assert_eq!(f.search(terms(&["original"])), [id]);

        assert!(changes_of(&|| set_search_content("replaced words")) > 1);
        assert!(f.search(terms(&["original"])).is_empty());
        assert_eq!(f.search(terms(&["replaced"])), [id]);

        // Updating with the identical content does not rebuild the FTS row
        assert_eq!(changes_of(&|| set_search_content("replaced words")), 1);
        assert_eq!(f.search(terms(&["replaced"])), [id]);
    }
}
