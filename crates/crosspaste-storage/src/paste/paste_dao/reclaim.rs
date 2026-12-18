//! Soft-delete marking, batch cleanup marking, Cut delayed deletes, orphaned-delete startup
//! reconciliation, and decoupled managed-storage file reclamation.
//!
//! Physical deletion separates three phases so filesystem I/O never runs while holding a SQLite
//! connection lock:
//! 1. **Plan** ([`plan_managed_file_reclaim`]): reads SQLite reference/owner state and
//!    unexpired Cut deadlines into a pure [`ManagedFileReclaimPlan`].
//! 2. **Execute** ([`ManagedFileReclaimPlan::execute`]): removes unprotected managed files and
//!    orphaned owner references from disk with no database handle held.
//! 3. **Commit** ([`delete_paste_row`]): removes `PasteTagEntity` and `PasteDataEntity` rows in
//!    an `IMMEDIATE` transaction.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crosspaste_core::paste::{PasteCollection, PasteData, PasteItem, paste_state};
use crosspaste_core::time::now_epoch_millis;
use rusqlite::{Connection, OptionalExtension, Result, params, params_from_iter};

use super::query::PasteCursor;
use super::sync_repo::settle_deleted_receipts;
use super::{
    BASE_PATH_JSON_FILTER, MARK_DELETE_BATCH_NUM, SqlPasteDao, mark_delete_paste_data,
    mark_deleted_and_queue_delete_tasks, paste_data_from_row,
};
use crate::database::immediate;
use crate::paste::files::{
    clear_paste_data_except, extract_managed_owner_paste_dir, file_receive_directories,
    get_file_paths, managed_reference_file_paths,
};
use crate::paste::in_list;
use crate::path::{
    AppFileType, UserDataPathProvider, create_paste_relative_path, delete_path_under_except,
};
use crate::task::{PasteTaskExtraInfo, TaskBuilder, task_status, task_type};

/// Per-drain incremental cache of latest delayed-delete deadlines for `PasteState::DELETED` rows,
/// avoiding repeated full-table scans of `PasteTaskEntity` during bulk reclamation.
///
/// Lazily initializes on the first deletion that actually overlaps a `DELETED` managed file
/// reference (or a `DELETED` original owner), and tracks the highest `taskId` observed so
/// subsequent checks only read newly inserted tasks via `INTEGER PRIMARY KEY (taskId > ?)`.
#[derive(Debug, Default)]
pub struct DeleteReclaimCache {
    pub(super) initialized: bool,
    max_task_id: i64,
    deadlines: HashMap<i64, i64>,
}

impl DeleteReclaimCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn refresh(&mut self, conn: &Connection) -> Result<()> {
        if !self.initialized {
            let latest_task_id: i64 = conn.query_row(
                "SELECT COALESCE(MAX(taskId), 0) FROM PasteTaskEntity",
                [],
                |row| row.get(0),
            )?;
            let sql = format!(
                "SELECT t.pasteDataId, t.taskType, t.extraInfo
FROM PasteTaskEntity t
CROSS JOIN PasteDataEntity p ON p.id = t.pasteDataId
WHERE p.pasteState = {}
  AND t.taskType IN ({}, {})
ORDER BY t.taskId DESC",
                paste_state::DELETED,
                task_type::DELETE_PASTE_TASK,
                task_type::DELAYED_DELETE_PASTE_TASK,
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i32>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            let mut seen = HashSet::new();
            self.deadlines.clear();
            for row in rows {
                let (paste_data_id, task_kind, extra_info) = row?;
                if !seen.insert(paste_data_id) {
                    continue;
                }
                if task_kind == task_type::DELAYED_DELETE_PASTE_TASK
                    && let Ok(PasteTaskExtraInfo::DelayedDelete(info)) =
                        PasteTaskExtraInfo::from_json(&extra_info)
                {
                    self.deadlines.insert(paste_data_id, info.execute_after);
                }
            }
            self.max_task_id = latest_task_id;
            self.initialized = true;
            return Ok(());
        }

        // Incremental delta using `INTEGER PRIMARY KEY (taskId > ?)` so concurrent Cuts or
        // immediate deletes are reflected immediately without re-scanning `PasteTaskEntity`.
        let sql = format!(
            "SELECT taskId, pasteDataId, taskType, extraInfo
FROM PasteTaskEntity
WHERE taskId > ?1
  AND taskType IN ({}, {})
ORDER BY taskId ASC",
            task_type::DELETE_PASTE_TASK,
            task_type::DELAYED_DELETE_PASTE_TASK,
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([self.max_task_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, i32>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (task_id, paste_data_id, task_kind, extra_info) = row?;
            if task_id > self.max_task_id {
                self.max_task_id = task_id;
            }
            let Some(paste_data_id) = paste_data_id else {
                continue;
            };
            if task_kind == task_type::DELAYED_DELETE_PASTE_TASK {
                if let Ok(PasteTaskExtraInfo::DelayedDelete(info)) =
                    PasteTaskExtraInfo::from_json(&extra_info)
                {
                    self.deadlines.insert(paste_data_id, info.execute_after);
                } else {
                    self.deadlines.remove(&paste_data_id);
                }
            } else {
                self.deadlines.remove(&paste_data_id);
            }
        }
        Ok(())
    }

    fn deadline(&self, paste_id: i64) -> Option<i64> {
        self.deadlines.get(&paste_id).copied()
    }
}

/// Pure filesystem cleanup plan derived from SQLite state for a single `DELETED` paste row.
#[derive(Debug, Default)]
pub(super) struct ManagedFileReclaimPlan {
    pub(super) protected_paths: Vec<PathBuf>,
    pub(super) orphan_reclaims: Vec<OrphanManagedRef>,
}

#[derive(Debug)]
pub(super) struct OrphanManagedRef {
    pub(super) root: PathBuf,
    pub(super) ref_path: PathBuf,
    pub(super) owner_dir: PathBuf,
}

impl ManagedFileReclaimPlan {
    /// Executes filesystem deletion for `paste_data` and any orphaned managed references with no
    /// SQLite connection held.
    pub(super) fn execute(&self, paste_data: &PasteData, provider: &UserDataPathProvider) {
        clear_paste_data_except(paste_data, provider, &self.protected_paths);
        for orphan in &self.orphan_reclaims {
            delete_path_under_except(&orphan.ref_path, &orphan.root, &self.protected_paths);
            remove_empty_dirs_up_to(orphan.ref_path.parent(), &orphan.owner_dir);
        }
    }
}

impl SqlPasteDao {
    /// Kotlin `getPendingDelayedDeleteDeadlines`: for each paste id in `paste_ids`, inspects its
    /// latest delete task (`DELETE_PASTE_TASK` or `DELAYED_DELETE_PASTE_TASK`, ordered by
    /// `taskId DESC`) and returns `execute_after` when that latest task is a delayed delete.
    pub fn get_pending_delayed_delete_deadlines(
        &self,
        paste_ids: &[i64],
    ) -> Result<HashMap<i64, i64>> {
        pending_delayed_delete_deadlines(&self.database.connection(), paste_ids)
    }

    /// Marks deleted, in batches, every untagged loaded row at or before `boundary` in
    /// `(createTime ASC, id ASC)` order. Used by threshold cleanup so the boundary row that
    /// reached the target clean size is included. Returns the queued delete tasks.
    pub fn mark_delete_up_to_boundary(&self, boundary: PasteCursor) -> Result<Vec<i64>> {
        self.batch_mark_delete(
            "SELECT id
FROM PasteDataEntity
WHERE (createTime < ?1 OR (createTime = ?1 AND id <= ?2))
  AND pasteState = 1
  AND NOT EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )
ORDER BY createTime ASC, id ASC
LIMIT ?3",
            params![boundary.created_at_ms, boundary.id, MARK_DELETE_BATCH_NUM],
        )
    }

    /// Kotlin `markAllDeleteExceptTagged`: marks every untagged row deleted, in batches.
    /// Returns the queued delete tasks.
    pub fn mark_all_delete_except_tagged(&self) -> Result<Vec<i64>> {
        self.batch_mark_delete(
            "SELECT id FROM PasteDataEntity
WHERE pasteState != -1
  AND NOT EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )
ORDER BY createTime DESC
LIMIT ?1",
            params![MARK_DELETE_BATCH_NUM],
        )
    }

    /// Kotlin `markDeleteByCleanTime`: marks deleted, in batches, the untagged loaded rows
    /// created before `clean_time` (of `paste_type` only, if given). Rows still loading are
    /// left alone: deleting one mid-receive orphans the files written after it. Returns the
    /// queued delete tasks.
    pub fn mark_delete_by_clean_time(
        &self,
        clean_time: i64,
        paste_type: Option<i32>,
    ) -> Result<Vec<i64>> {
        self.batch_mark_delete(
            "SELECT id
FROM PasteDataEntity
WHERE createTime < ?1
  AND pasteState = 1
  AND (?2 IS NULL OR pasteType = ?2)
  AND NOT EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )
ORDER BY createTime ASC
LIMIT ?3",
            params![clean_time, paste_type, MARK_DELETE_BATCH_NUM],
        )
    }

    /// Kotlin `batchMarkDelete`: one transaction per batch of ids `query` selects, until it
    /// selects none. The query must not select rows already marked deleted.
    fn batch_mark_delete(
        &self,
        query: &str,
        params: impl rusqlite::Params + Copy,
    ) -> Result<Vec<i64>> {
        let mut task_ids = Vec::new();
        loop {
            let mut conn = self.database.connection();
            let tx = immediate(&mut conn)?;
            let ids: Vec<i64> = tx
                .prepare(query)?
                .query_map(params, |row| row.get(0))?
                .collect::<Result<_>>()?;
            if ids.is_empty() {
                return Ok(task_ids);
            }
            task_ids.extend(mark_deleted_and_queue_tasks(&tx, &ids, true)?);
            tx.commit()?;
        }
    }

    /// Kotlin `markDeletePasteData`: the user deleted the row. It is marked deleted, a receive
    /// it was the landing row of is settled (so the remote paste is not pulled again), and its
    /// delete task is queued. Returns the queued task.
    pub fn mark_delete_paste_data(&self, id: i64) -> Result<Vec<i64>> {
        self.mark_delete(id, true)
    }

    /// Kotlin `markDeleteFailedReceive`: as `mark_delete_paste_data`, but the pending receive
    /// stays, so a failed receive may be retried.
    pub fn mark_delete_failed_receive(&self, id: i64) -> Result<Vec<i64>> {
        self.mark_delete(id, false)
    }

    fn mark_delete(&self, id: i64, settle_receipt: bool) -> Result<Vec<i64>> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        let task_ids = mark_deleted_and_queue_tasks(&tx, &[id], settle_receipt)?;
        tx.commit()?;
        Ok(task_ids)
    }

    /// Kotlin `cutPasteData`: as `mark_delete_paste_data`, but the delete runs only after
    /// `delay_millis`. Returns the queued task.
    ///
    /// By product design, CrossPaste only supports a single active cut operation at a time:
    /// if a `PREPARING` or `EXECUTING` delayed-delete task already exists for `id`, this is a
    /// no-op and returns an empty list so duplicate cut tasks can never race with `cancel_cut`.
    pub fn cut_paste_data(&self, id: i64, delay_millis: i64) -> Result<Vec<i64>> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        let has_active_cut: bool = tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM PasteTaskEntity
                WHERE pasteDataId = ?1 AND taskType = ?2 AND status IN (?3, ?4)
            )",
            params![
                id,
                task_type::DELAYED_DELETE_PASTE_TASK,
                task_status::PREPARING,
                task_status::EXECUTING,
            ],
            |row| row.get(0),
        )?;
        if has_active_cut {
            tx.commit()?;
            return Ok(Vec::new());
        }
        settle_deleted_receipts(&tx, &[id])?;
        mark_delete_paste_data(&tx, &[id])?;
        let mut builder = TaskBuilder::new(&tx);
        builder.add_delayed_delete_paste_task(id, delay_millis)?;
        let task_ids = builder.into_tasks();
        tx.commit()?;
        Ok(task_ids)
    }

    /// Kotlin `discardInterruptedReceives`: schedules background reclamation for any rows left
    /// in `PasteState::DELETED` whose delete task did not finish before exit (preserving
    /// unexpired Cut delayed-delete deadlines across restarts), marks interrupted legacy remote
    /// `LOADING` rows deleted and queues file cleanup while leaving their pending receipts
    /// available for retry, and returns the rows whose receive paths were bound by Rust's file
    /// receivers.
    pub fn discard_interrupted_receives(&self) -> Result<Vec<PasteData>> {
        let mut conn = self.database.connection();
        let tx = immediate(&mut conn)?;
        schedule_orphaned_deleted_reclamation(&tx)?;
        let candidates = tx
            .prepare("SELECT * FROM PasteDataEntity WHERE remote = 1 AND pasteState = ?")?
            .query_map([paste_state::LOADING], paste_data_from_row)?
            .collect::<Result<Vec<_>>>()?;
        let mut rust_receives = Vec::new();
        let mut legacy_ids = Vec::new();
        for paste in candidates {
            if file_receive_directories(&paste, &self.user_data_path_provider).is_empty() {
                legacy_ids.push(paste.id);
            } else {
                rust_receives.push(paste);
            }
        }
        for ids in legacy_ids.chunks(MARK_DELETE_BATCH_NUM as usize) {
            mark_deleted_and_queue_tasks(&tx, ids, false)?;
        }
        tx.commit()?;
        Ok(rust_receives)
    }

    /// Kotlin `deletePasteData`: removes a row already marked deleted, with its files in
    /// managed storage and its tag links. A row not marked deleted is left alone.
    ///
    /// Managed files still referenced via `basePath` by another active (`pasteState != -1`) row
    /// or unexpired Cut row are preserved until the last reference is deleted, at which point
    /// orphaned managed files whose original owner row is already gone are reclaimed.
    pub fn delete_paste_data(&self, id: i64) -> Result<()> {
        self.delete_paste_data_inner(id, None)
    }

    /// Like [`Self::delete_paste_data`], reusing a caller-owned [`DeleteReclaimCache`] across a
    /// bulk cleanup pass so overlapping unexpired Cut deadlines are tracked incrementally instead
    /// of re-scanning `PasteTaskEntity` for every row.
    pub fn delete_paste_data_with_cache(
        &self,
        id: i64,
        reclaim_cache: &mut DeleteReclaimCache,
    ) -> Result<()> {
        self.delete_paste_data_inner(id, Some(reclaim_cache))
    }

    pub(super) fn plan_managed_file_reclaim(
        &self,
        paste_data: &PasteData,
        mut reclaim_cache: Option<&mut DeleteReclaimCache>,
    ) -> Result<ManagedFileReclaimPlan> {
        let managed_refs = managed_reference_file_paths(paste_data, &self.user_data_path_provider);
        let touches_managed = !managed_refs.is_empty()
            || paste_touches_managed_paths(paste_data, &self.user_data_path_provider);
        if !touches_managed {
            return Ok(ManagedFileReclaimPlan::default());
        }

        let conn = self.database.connection();
        let protected_paths = active_managed_reference_paths(
            &conn,
            paste_data.id,
            &self.user_data_path_provider,
            reclaim_cache.as_deref_mut(),
        )?;

        let mut orphan_reclaims = Vec::new();
        if !managed_refs.is_empty() {
            let now = now_epoch_millis();
            for (root_type, ref_path) in managed_refs {
                let root = self.user_data_path_provider.resolve(root_type);
                let Some((owner_id, owner_dir)) = extract_managed_owner_paste_dir(&ref_path, &root)
                else {
                    continue;
                };
                if owner_id == paste_data.id {
                    continue;
                }
                let owner_state: Option<i32> = conn
                    .query_row(
                        "SELECT pasteState FROM PasteDataEntity WHERE id = ?1",
                        [owner_id],
                        |row| row.get(0),
                    )
                    .optional()?;
                let owner_still_holds_files = match owner_state {
                    Some(state) if state != paste_state::DELETED => true,
                    Some(_) => {
                        if let Some(cache) = reclaim_cache.as_deref_mut() {
                            cache.refresh(&conn)?;
                            cache
                                .deadline(owner_id)
                                .is_some_and(|deadline| deadline > now)
                        } else {
                            pending_delayed_delete_deadlines(&conn, &[owner_id])?
                                .get(&owner_id)
                                .is_some_and(|&deadline| deadline > now)
                        }
                    }
                    None => false,
                };
                if !owner_still_holds_files {
                    orphan_reclaims.push(OrphanManagedRef {
                        root,
                        ref_path,
                        owner_dir,
                    });
                }
            }
        }

        Ok(ManagedFileReclaimPlan {
            protected_paths,
            orphan_reclaims,
        })
    }

    fn delete_paste_data_inner(
        &self,
        id: i64,
        mut reclaim_cache: Option<&mut DeleteReclaimCache>,
    ) -> Result<()> {
        let Some(paste_data) = self.get_delete_paste_data(id)? else {
            return Ok(());
        };
        let plan = self.plan_managed_file_reclaim(&paste_data, reclaim_cache.as_deref_mut())?;
        plan.execute(&paste_data, &self.user_data_path_provider);
        delete_paste_row(&mut self.database.connection(), id)?;
        if let Some(cache) = reclaim_cache {
            cache.deadlines.remove(&id);
        }
        Ok(())
    }
}

fn delete_paste_row(conn: &mut Connection, id: i64) -> Result<()> {
    let tx = immediate(conn)?;
    tx.execute("DELETE FROM PasteTagEntity WHERE pasteId IN (?1)", [id])?;
    tx.execute("DELETE FROM PasteDataEntity\nWHERE id IN (?1)", [id])?;
    tx.commit()
}

fn mark_deleted_and_queue_tasks(
    conn: &Connection,
    ids: &[i64],
    settle_receipts: bool,
) -> Result<Vec<i64>> {
    if settle_receipts {
        settle_deleted_receipts(conn, ids)?;
    }
    mark_deleted_and_queue_delete_tasks(conn, ids)
}

fn pending_delayed_delete_deadlines(
    conn: &Connection,
    paste_ids: &[i64],
) -> Result<HashMap<i64, i64>> {
    if paste_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let target_ids: HashSet<i64> = paste_ids.iter().copied().collect();
    let mut deadlines = HashMap::new();
    let mut seen_paste_ids = HashSet::new();

    // `PasteTaskEntity` has no index on `pasteDataId` (matching Kotlin's schema), so a single
    // reverse primary-key scan avoids repeated full-table scans when `paste_ids` is large.
    let sql = format!(
        "SELECT pasteDataId, taskType, extraInfo
FROM PasteTaskEntity
WHERE taskType IN ({}, {})
ORDER BY taskId DESC",
        task_type::DELETE_PASTE_TASK,
        task_type::DELAYED_DELETE_PASTE_TASK,
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, Option<i64>>(0)?,
            row.get::<_, i32>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (Some(paste_data_id), task_kind, extra_info) = row? else {
            continue;
        };
        if !target_ids.contains(&paste_data_id) || !seen_paste_ids.insert(paste_data_id) {
            continue;
        }
        if task_kind == task_type::DELAYED_DELETE_PASTE_TASK
            && let Ok(PasteTaskExtraInfo::DelayedDelete(info)) =
                PasteTaskExtraInfo::from_json(&extra_info)
        {
            deadlines.insert(paste_data_id, info.execute_after);
        }
        if seen_paste_ids.len() == target_ids.len() {
            break;
        }
    }
    Ok(deadlines)
}

struct OrphanedDeleteTaskSummary {
    delayed_deadlines: HashMap<i64, i64>,
    active_immediate: HashSet<i64>,
    active_delayed_task_ids: HashMap<i64, Vec<i64>>,
}

/// Inspects delete tasks for all `PasteState::DELETED` rows in a single reverse primary-key scan
/// of `PasteTaskEntity` joined against `PasteDataEntity` by `INTEGER PRIMARY KEY`.
fn scan_deleted_paste_tasks(conn: &Connection) -> Result<OrphanedDeleteTaskSummary> {
    let mut delayed_deadlines = HashMap::new();
    let mut seen_latest = HashSet::new();
    let mut active_immediate = HashSet::new();
    let mut active_delayed_task_ids: HashMap<i64, Vec<i64>> = HashMap::new();

    let sql = format!(
        "SELECT t.taskId, t.pasteDataId, t.taskType, t.status, t.extraInfo
FROM PasteTaskEntity t
CROSS JOIN PasteDataEntity p ON p.id = t.pasteDataId
WHERE p.pasteState = {}
  AND t.taskType IN ({}, {})
ORDER BY t.taskId DESC",
        paste_state::DELETED,
        task_type::DELETE_PASTE_TASK,
        task_type::DELAYED_DELETE_PASTE_TASK,
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i32>(2)?,
            row.get::<_, i32>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;
    for row in rows {
        let (task_id, paste_data_id, task_kind, status, extra_info) = row?;
        if seen_latest.insert(paste_data_id)
            && task_kind == task_type::DELAYED_DELETE_PASTE_TASK
            && let Ok(PasteTaskExtraInfo::DelayedDelete(info)) =
                PasteTaskExtraInfo::from_json(&extra_info)
        {
            delayed_deadlines.insert(paste_data_id, info.execute_after);
        }
        if status == task_status::PREPARING || status == task_status::EXECUTING {
            if task_kind == task_type::DELETE_PASTE_TASK {
                active_immediate.insert(paste_data_id);
            } else if task_kind == task_type::DELAYED_DELETE_PASTE_TASK {
                active_delayed_task_ids
                    .entry(paste_data_id)
                    .or_default()
                    .push(task_id);
            }
        }
    }

    Ok(OrphanedDeleteTaskSummary {
        delayed_deadlines,
        active_immediate,
        active_delayed_task_ids,
    })
}

fn schedule_orphaned_deleted_reclamation(tx: &Connection) -> Result<()> {
    let orphaned_deleted_ids = tx
        .prepare("SELECT id FROM PasteDataEntity WHERE pasteState = ?")?
        .query_map([paste_state::DELETED], |row| row.get::<_, i64>(0))?
        .collect::<Result<Vec<_>>>()?;
    if orphaned_deleted_ids.is_empty() {
        return Ok(());
    }
    let now = now_epoch_millis();
    let summary = scan_deleted_paste_tasks(tx)?;

    let mut immediate_delete_ids = Vec::new();
    let mut superseded_delayed_task_ids = Vec::new();
    let mut deferred_deletes = Vec::new();
    let mut existing_immediate_count = 0usize;
    let mut existing_delayed_count = 0usize;

    for id in &orphaned_deleted_ids {
        let remaining = summary
            .delayed_deadlines
            .get(id)
            .map(|deadline| deadline - now)
            .unwrap_or(0);
        if remaining > 0 {
            if summary.active_delayed_task_ids.contains_key(id) {
                existing_delayed_count += 1;
            } else {
                deferred_deletes.push((*id, remaining));
            }
        } else {
            if let Some(task_ids) = summary.active_delayed_task_ids.get(id) {
                superseded_delayed_task_ids.extend_from_slice(task_ids);
            }
            if summary.active_immediate.contains(id) {
                existing_immediate_count += 1;
            } else {
                immediate_delete_ids.push(*id);
            }
        }
    }

    tracing::info!(
        total = orphaned_deleted_ids.len(),
        queued_immediate = immediate_delete_ids.len(),
        existing_immediate = existing_immediate_count,
        rescheduled_delayed = deferred_deletes.len(),
        existing_delayed = existing_delayed_count,
        "Scheduling reclamation for orphaned deleted paste(s)"
    );

    if !superseded_delayed_task_ids.is_empty() {
        for chunk in superseded_delayed_task_ids.chunks(500) {
            let sql = format!(
                "UPDATE PasteTaskEntity
SET status = {}, modifyTime = ?1
WHERE taskId IN {}",
                task_status::SUCCESS,
                in_list(2, chunk.len()),
            );
            let mut bound = Vec::with_capacity(chunk.len() + 1);
            bound.push(now);
            bound.extend_from_slice(chunk);
            tx.execute(&sql, params_from_iter(bound))?;
        }
    }

    for chunk in immediate_delete_ids.chunks(MARK_DELETE_BATCH_NUM as usize) {
        let mut builder = TaskBuilder::new(tx);
        builder.add_delete_paste_tasks(chunk)?;
    }

    if !deferred_deletes.is_empty() {
        let mut builder = TaskBuilder::new(tx);
        for (id, remaining) in deferred_deletes {
            builder.add_delayed_delete_paste_task(id, remaining)?;
        }
    }

    Ok(())
}

/// Returns `true` when deleting `paste_data` may remove any file or directory inside managed
/// storage (`files/`, `images/`, `opengraph/`, or an exported `<temp>/<id>.rtf` preview).
///
/// Plain text rows and external `basePath` file references that have no on-disk managed
/// directories or exported RTF file return `false` so bulk deletion skips reference lookups.
fn paste_touches_managed_paths(paste_data: &PasteData, provider: &UserDataPathProvider) -> bool {
    if paste_data.appear_items().any(|item| {
        matches!(
            item,
            PasteItem::Files(files) | PasteItem::Images(files) if files.base_path.is_none()
        )
    }) {
        return true;
    }
    if paste_data.id <= 0 {
        return false;
    }
    let coordinate_rel = create_paste_relative_path(&paste_data.paste_coordinate(), "_");
    if let Some(coordinate_dir) = Path::new(&coordinate_rel).parent()
        && [
            AppFileType::File,
            AppFileType::Image,
            AppFileType::OpenGraph,
        ]
        .into_iter()
        .any(|root_type| {
            std::fs::symlink_metadata(provider.resolve(root_type).join(coordinate_dir)).is_ok()
        })
    {
        return true;
    }
    let rtf_temp = provider
        .resolve(AppFileType::Temp)
        .join(format!("{}.rtf", paste_data.id));
    std::fs::symlink_metadata(&rtf_temp).is_ok()
}

/// Collects every resolved managed-storage file path referenced via explicit `basePath` by any
/// other row that still holds its files: either active (`pasteState != -1`), or `DELETED` with an
/// unexpired delayed-delete deadline (such as a Cut whose undo/clipboard window has not elapsed).
///
/// `DELETED` candidates are filtered by delayed-delete deadline *before* decoding JSON or touching
/// the filesystem, so bulk deletions with many queued `DELETED` reference rows never repeatedly
/// decode or canonicalize non-Cut paths. When `reclaim_cache` is supplied, deadline checks reuse
/// its incremental `taskId > max_task_id` primary-key range scan across the drain.
fn active_managed_reference_paths(
    conn: &Connection,
    excluding_paste_id: i64,
    provider: &UserDataPathProvider,
    reclaim_cache: Option<&mut DeleteReclaimCache>,
) -> Result<Vec<PathBuf>> {
    let sql = format!(
        "SELECT id, pasteState, pasteAppearItem, pasteCollection
FROM PasteDataEntity
WHERE id != ?1
  AND {BASE_PATH_JSON_FILTER}"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([excluding_paste_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i32>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    let mut protected = Vec::new();
    let mut deleted_candidates: Vec<(i64, Option<String>, String)> = Vec::new();
    for row in rows {
        let (row_id, state, appear_json, collection_json) = row?;
        if state == paste_state::DELETED {
            deleted_candidates.push((row_id, appear_json, collection_json));
            continue;
        }
        collect_managed_reference_paths(
            appear_json.as_deref(),
            &collection_json,
            provider,
            &mut protected,
        );
    }
    if !deleted_candidates.is_empty() {
        let now = now_epoch_millis();
        if let Some(cache) = reclaim_cache {
            cache.refresh(conn)?;
            for (row_id, appear_json, collection_json) in deleted_candidates {
                if cache
                    .deadline(row_id)
                    .is_some_and(|deadline| deadline > now)
                {
                    collect_managed_reference_paths(
                        appear_json.as_deref(),
                        &collection_json,
                        provider,
                        &mut protected,
                    );
                }
            }
        } else {
            let candidate_ids: Vec<i64> = deleted_candidates.iter().map(|(id, _, _)| *id).collect();
            let deadlines = pending_delayed_delete_deadlines(conn, &candidate_ids)?;
            for (row_id, appear_json, collection_json) in deleted_candidates {
                if deadlines
                    .get(&row_id)
                    .is_some_and(|&deadline| deadline > now)
                {
                    collect_managed_reference_paths(
                        appear_json.as_deref(),
                        &collection_json,
                        provider,
                        &mut protected,
                    );
                }
            }
        }
    }
    Ok(protected)
}

fn collect_managed_reference_paths(
    appear_json: Option<&str>,
    collection_json: &str,
    provider: &UserDataPathProvider,
    out: &mut Vec<PathBuf>,
) {
    let appear_item = appear_json.and_then(PasteItem::from_stored_json);
    let collection = PasteCollection::from_stored_json_tolerant(collection_json);
    for item in appear_item.iter().chain(&collection.paste_items) {
        if let PasteItem::Files(files) | PasteItem::Images(files) = item
            && files.base_path.is_some()
        {
            for path in get_file_paths(item, provider) {
                if provider.contains(&path) {
                    out.push(path);
                }
            }
        }
    }
}

/// Removes empty directories walking upward from `start` up to and including `stop_at`.
/// Stops immediately as soon as any directory is non-empty or outside `stop_at`.
fn remove_empty_dirs_up_to(start: Option<&Path>, stop_at: &Path) {
    let mut current = start;
    while let Some(dir) = current {
        if !dir.starts_with(stop_at) {
            break;
        }
        if std::fs::remove_dir(dir).is_err() {
            break;
        }
        if dir == stop_at {
            break;
        }
        current = dir.parent();
    }
}
