//! Receive sessions for Kotlin's chunked HTTP push protocol.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock, TryLockError};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use crosspaste_core::dto::push::PushPrepareResponse;
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_crypto::SecureKeyPair;
use crosspaste_crypto::pairing::key_schedule::constant_time_equals;
use crosspaste_crypto::signature::{sign_data, verify_data};
use crosspaste_storage::paste::files::{file_push_directories, file_receive_directories};
use crosspaste_storage::paste::{FileReceivePrepare, SourceIcon, SqlPasteDao};
use crosspaste_storage::path::UserDataPathProvider;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::pairing::lock;
use crate::sync::files_index::{
    CHUNK_SIZE, FilesIndex, discard_file_receive, validate_file_transfer_metadata,
};

const MAX_ACTIVE: usize = 16;
const SESSION_TTL: Duration = Duration::from_secs(90);
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(15);

pub struct PushSessionManager {
    dao: Arc<SqlPasteDao>,
    paths: Arc<UserDataPathProvider>,
    identity: Arc<SecureKeyPair>,
    accepting: RwLock<bool>,
    slots: Arc<Semaphore>,
    sessions: Mutex<HashMap<i64, Arc<PushSession>>>,
    interrupted: Mutex<Vec<(i64, Vec<PathBuf>)>>,
}

struct PushSession {
    paste: PasteData,
    receipt: Option<i64>,
    token: String,
    files: FilesIndex,
    directories: Vec<PathBuf>,
    // Chunks may write concurrently. Finalization and discard take this lock exclusively.
    transfer: RwLock<()>,
    chunk_writes: Vec<Mutex<()>>,
    progress: Mutex<Progress>,
    _slot: OwnedSemaphorePermit,
}

struct Progress {
    received: Vec<bool>,
    remaining: usize,
    last_activity: Instant,
    state: SessionState,
}

#[derive(PartialEq, Eq)]
enum SessionState {
    Active,
    Complete,
    Discarding,
}

impl PushSessionManager {
    pub fn new(
        dao: Arc<SqlPasteDao>,
        paths: Arc<UserDataPathProvider>,
        identity: Arc<SecureKeyPair>,
    ) -> Self {
        Self {
            dao,
            paths,
            identity,
            accepting: RwLock::new(true),
            slots: Arc::new(Semaphore::new(MAX_ACTIVE)),
            sessions: Mutex::default(),
            interrupted: Mutex::default(),
        }
    }

    pub fn prepare(&self, mut paste: PasteData) -> Result<PushPrepareResponse, Code> {
        let accepting = self.accepting.read().unwrap_or_else(|e| e.into_inner());
        if !*accepting {
            return Err(Code::PUSH_SESSION_REJECTED);
        }
        if !paste.is_file_type() {
            return Err(Code::PUSH_NOT_FILE_TYPE);
        }
        let slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Code::PUSH_SESSION_REJECTED)?;
        validate_file_transfer_metadata(&paste).map_err(|error| rejected(&paste, error))?;
        let remote_id = paste.id;
        let receipt = match self
            .dao
            .prepare_file_push(&mut paste)
            .map_err(|error| rejected(&paste, error))?
        {
            FileReceivePrepare::Prepared { receipt_bound } => receipt_bound.then_some(remote_id),
            FileReceivePrepare::UnknownPeer => return Err(Code::NOT_FOUND_APP_INSTANCE_ID),
            FileReceivePrepare::ReceiveDisabled => {
                return Err(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER);
            }
            FileReceivePrepare::AlreadyReceiving | FileReceivePrepare::NoPendingReceipt => {
                return Err(Code::PUSH_SESSION_REJECTED);
            }
        };

        let mut created_directories = Vec::new();
        let files = match FilesIndex::prepare(&paste, &self.paths, &mut created_directories) {
            Ok(files) => files,
            Err(error) => {
                if !self.discard(paste.id, &created_directories) {
                    lock(&self.interrupted).push((paste.id, created_directories));
                }
                return Err(rejected(&paste, error));
            }
        };
        let token = URL_SAFE_NO_PAD.encode(sign_data(
            &self.identity.sign.secret,
            &token_payload(&paste),
        ));
        let chunk_count = files.chunks.len();
        let response = PushPrepareResponse {
            paste_id: paste.id,
            chunk_count: chunk_count as i32,
            chunk_size: CHUNK_SIZE as i64,
            session_token: token.clone(),
            need_icon: self.missing_source_icon(&paste).is_some(),
        };
        lock(&self.sessions).insert(
            paste.id,
            Arc::new(PushSession {
                paste,
                receipt,
                token,
                files,
                directories: created_directories,
                transfer: RwLock::new(()),
                chunk_writes: (0..chunk_count).map(|_| Mutex::new(())).collect(),
                progress: Mutex::new(Progress {
                    received: vec![false; chunk_count],
                    remaining: chunk_count,
                    last_activity: Instant::now(),
                    state: SessionState::Active,
                }),
                _slot: slot,
            }),
        );
        Ok(response)
    }

    fn missing_source_icon<'a>(&self, paste: &'a PasteData) -> Option<&'a str> {
        let source = paste.source.as_deref()?;
        let icon = SourceIcon::new(&self.paths, &paste.app_instance_id, source)?;
        match icon.is_cached() {
            Ok(cached) => (!cached).then_some(source),
            Err(error) => {
                tracing::debug!(peer = %paste.app_instance_id, %error, "Could not inspect pushed paste icon cache");
                None
            }
        }
    }

    pub fn upload_chunk(
        &self,
        id: i64,
        peer: &str,
        token: &str,
        index: i32,
        bytes: &[u8],
    ) -> Result<(), Code> {
        let Some(session) = self.authorized_session(id, peer, token)? else {
            let paste = self.completed_on_disk(id, peer, token)?;
            return check_length(bytes, completed_chunk_size(&paste, index)?);
        };
        let index = index as usize;
        let chunk = session
            .files
            .chunks
            .get(index)
            .ok_or(Code::OUT_RANGE_CHUNK_INDEX)?;
        check_length(bytes, chunk.size)?;
        let ready = {
            // A retry of this chunk must observe the first successful write before
            // deciding whether to write. Other offsets can proceed independently.
            let _chunk = lock(&session.chunk_writes[index]);
            let _transfer = session.transfer.read().unwrap_or_else(|e| e.into_inner());
            let mut progress = lock(&session.progress);
            match progress.state {
                SessionState::Discarding => return Err(Code::NOT_FOUND_PUSH_SESSION),
                SessionState::Complete => return Ok(()),
                SessionState::Active => {}
            }
            if !progress.received[index] {
                progress.last_activity = Instant::now();
                drop(progress);
                chunk.write(bytes).map_err(|error| {
                    tracing::warn!(id, index, %error, "Failed to write push chunk");
                    Code::UNKNOWN_ERROR
                })?;
                progress = lock(&session.progress);
                progress.received[index] = true;
                progress.remaining -= 1;
            }
            progress.last_activity = Instant::now();
            progress.remaining == 0
        };
        if ready {
            let _transfer = session.transfer.write().unwrap_or_else(|e| e.into_inner());
            self.finalize(&session)?;
        }
        Ok(())
    }

    pub fn check_chunk(&self, id: i64, peer: &str, token: &str, index: i32) -> Result<(), Code> {
        let session = self.authorized_session(id, peer, token)?;
        if let Some(session) = session {
            if lock(&session.progress).state == SessionState::Discarding {
                return Err(Code::NOT_FOUND_PUSH_SESSION);
            }
            session
                .files
                .chunks
                .get(index as usize)
                .ok_or(Code::OUT_RANGE_CHUNK_INDEX)?;
        } else {
            let paste = self.completed_on_disk(id, peer, token)?;
            completed_chunk_size(&paste, index)?;
        }
        Ok(())
    }

    /// Returns missing chunks and, once committed, the source if its icon still needs a pull.
    /// Recheck the cache even when the last chunk already removed the in-memory session.
    pub fn complete(
        &self,
        id: i64,
        peer: &str,
        token: &str,
    ) -> Result<(Vec<i32>, Option<String>), Code> {
        let Some(session) = self.authorized_session(id, peer, token)? else {
            let paste = self.completed_on_disk(id, peer, token)?;
            return Ok((
                Vec::new(),
                self.missing_source_icon(&paste).map(str::to_owned),
            ));
        };
        let progress = lock(&session.progress);
        if progress.state == SessionState::Discarding {
            return Err(Code::NOT_FOUND_PUSH_SESSION);
        }
        let missing: Vec<_> = progress
            .received
            .iter()
            .enumerate()
            .filter_map(|(index, received)| (!received).then_some(index as i32))
            .collect();
        drop(progress);
        if missing.is_empty() {
            let _transfer = session.transfer.write().unwrap_or_else(|e| e.into_inner());
            self.finalize(&session)?;
            return Ok((
                missing,
                self.missing_source_icon(&session.paste).map(str::to_owned),
            ));
        }
        Ok((missing, None))
    }

    fn authorized_session(
        &self,
        id: i64,
        peer: &str,
        token: &str,
    ) -> Result<Option<Arc<PushSession>>, Code> {
        let session = lock(&self.sessions).get(&id).cloned();
        if session.as_ref().is_some_and(|session| {
            session.paste.app_instance_id != peer
                || !constant_time_equals(session.token.as_bytes(), token.as_bytes())
        }) {
            return Err(Code::NOT_FOUND_PUSH_SESSION);
        }
        Ok(session)
    }

    fn completed_on_disk(&self, id: i64, peer: &str, token: &str) -> Result<PasteData, Code> {
        let signature = URL_SAFE_NO_PAD
            .decode(token)
            .map_err(|_| Code::NOT_FOUND_PUSH_SESSION)?;
        let paste = self.dao.get_loaded_paste_data(id).map_err(|error| {
            tracing::warn!(id, %error, "Failed to check durable push completion");
            Code::PUSH_COMPLETE_FAIL
        })?;
        if let Some(paste) = paste
            && paste.remote
            && paste.app_instance_id == peer
            && !file_push_directories(&paste, &self.paths).is_empty()
            && verify_data(
                &self.identity.sign.public,
                &signature,
                &token_payload(&paste),
            )
        {
            return Ok(paste);
        }
        Err(Code::NOT_FOUND_PUSH_SESSION)
    }

    /// Called with exclusive access to the transfer, after every chunk has landed.
    fn finalize(&self, session: &PushSession) -> Result<(), Code> {
        match lock(&session.progress).state {
            SessionState::Complete => return Ok(()),
            SessionState::Discarding => return Err(Code::NOT_FOUND_PUSH_SESSION),
            SessionState::Active => {}
        }
        let id = session.paste.id;
        session
            .files
            .sync_files(&session.directories)
            .map_err(|error| {
                tracing::warn!(id, %error, "Failed to sync pushed files");
                Code::PUSH_COMPLETE_FAIL
            })?;
        let committed = self
            .dao
            .complete_file_push(&session.paste, session.receipt)
            .map_err(|error| {
                tracing::warn!(id, %error, "Failed to commit pushed files");
                Code::PUSH_COMPLETE_FAIL
            })?;
        if !committed {
            return Err(Code::NOT_FOUND_PUSH_SESSION);
        }
        lock(&session.progress).state = SessionState::Complete;
        lock(&self.sessions).remove(&id);
        Ok(())
    }

    pub fn recover_interrupted(&self) -> Result<(), crosspaste_storage::Error> {
        let mut accepting = self.accepting.write().unwrap_or_else(|e| e.into_inner());
        *lock(&self.interrupted) = self
            .dao
            .discard_interrupted_receives()?
            .into_iter()
            .map(|paste| (paste.id, file_receive_directories(&paste, &self.paths)))
            .collect();
        self.retry_interrupted_cleanup();
        *accepting = true;
        Ok(())
    }

    pub fn sweep_expired(&self) {
        self.sweep(false);
    }

    pub fn stop(&self) {
        *self.accepting.write().unwrap_or_else(|e| e.into_inner()) = false;
        self.sweep(true);
    }

    fn sweep(&self, stopping: bool) {
        self.retry_interrupted_cleanup();
        let sessions: Vec<_> = lock(&self.sessions).values().cloned().collect();
        for session in sessions {
            let transfer = if stopping {
                session.transfer.write().unwrap_or_else(|e| e.into_inner())
            } else {
                match session.transfer.try_write() {
                    Ok(transfer) => transfer,
                    Err(TryLockError::Poisoned(error)) => error.into_inner(),
                    Err(TryLockError::WouldBlock) => continue,
                }
            };
            let mut progress = lock(&session.progress);
            if progress.state != SessionState::Active
                || (!stopping && progress.last_activity.elapsed() < SESSION_TTL)
            {
                continue;
            }
            if progress.remaining == 0 {
                drop(progress);
                if self.finalize(&session).is_ok() {
                    continue;
                }
                progress = lock(&session.progress);
            }
            progress.state = SessionState::Discarding;
            drop(progress);
            lock(&self.sessions).remove(&session.paste.id);
            let id = session.paste.id;
            let directories = session.directories.clone();
            drop(transfer);
            drop(session);
            if !self.discard(id, &directories) {
                lock(&self.interrupted).push((id, directories));
            }
        }
    }

    fn retry_interrupted_cleanup(&self) {
        let mut interrupted = std::mem::take(&mut *lock(&self.interrupted));
        interrupted.retain(|(id, directories)| !self.discard(*id, directories));
        lock(&self.interrupted).append(&mut interrupted);
    }

    fn discard(&self, id: i64, directories: &[PathBuf]) -> bool {
        discard_file_receive(&self.dao, id, directories)
    }
}

fn check_length(bytes: &[u8], expected: usize) -> Result<(), Code> {
    if bytes.len() == expected {
        Ok(())
    } else {
        Err(Code::INVALID_PARAMETER)
    }
}

fn completed_chunk_size(paste: &PasteData, index: i32) -> Result<usize, Code> {
    let total = paste
        .appear_items()
        .filter_map(|item| match item {
            PasteItem::Files(files) | PasteItem::Images(files) => u64::try_from(files.size).ok(),
            _ => None,
        })
        .fold(0, u64::saturating_add);
    let offset = u64::try_from(index).map_err(|_| Code::OUT_RANGE_CHUNK_INDEX)? * CHUNK_SIZE as u64;
    if offset >= total.max(1) {
        return Err(Code::OUT_RANGE_CHUNK_INDEX);
    }
    Ok((total - offset).min(CHUNK_SIZE as u64) as usize)
}

fn rejected(paste: &PasteData, error: impl std::fmt::Display) -> Code {
    tracing::warn!(peer = %paste.app_instance_id, %error, "Rejected file push preparation");
    Code::PUSH_SESSION_REJECTED
}

/// A token can be verified after a restart without adding a table to the Kotlin schema.
fn token_payload(paste: &PasteData) -> Vec<u8> {
    let mut data = b"crosspaste-http-file-push-v1\0".to_vec();
    data.extend(paste.id.to_be_bytes());
    data.extend(paste.create_time.to_be_bytes());
    data.extend(paste.app_instance_id.as_bytes());
    data
}

#[cfg(test)]
mod tests {
    use crosspaste_core::paste::{FileInfoTree, PasteType, create};
    use crosspaste_storage::paste::files::get_file_paths;
    use crosspaste_storage::sync::sync_state;

    use super::*;
    use crate::sync::test_support::Device;

    #[tokio::test(start_paused = true)]
    async fn expired_upload_releases_its_slot_and_pending_receipt_is_retryable() {
        let desktop = Device::new("desktop");
        desktop.know_as("phone", 1, Vec::new(), sync_state::DISCONNECTED, None);
        let storage = tempfile::tempdir().unwrap();
        let paths = Arc::new(UserDataPathProvider::new(storage.path().into()));
        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            paths.clone(),
        ));
        let sessions = PushSessionManager::new(
            dao.clone(),
            paths.clone(),
            desktop.secure_store.secure_key_pair().clone(),
        );
        let files = create::files(
            Vec::new(),
            None,
            vec!["test.bin".into()],
            [(
                "test.bin".into(),
                FileInfoTree::File {
                    size: 2,
                    hash: "file".into(),
                },
            )]
            .into_iter()
            .collect(),
            None,
        );
        let paste = PasteData {
            id: 11,
            app_instance_id: "phone".into(),
            remote: true,
            paste_type: PasteType::FILE.code,
            hash: files.hash.clone(),
            size: files.size,
            paste_appear_item: Some(PasteItem::Files(files)),
            ..PasteData::default()
        };
        let first = sessions.prepare(paste.clone()).unwrap();
        let loading = dao.get_loading_paste_data(first.paste_id).unwrap().unwrap();
        let path = &get_file_paths(loading.paste_appear_item.as_ref().unwrap(), &paths)[0];
        tokio::time::advance(SESSION_TTL - Duration::from_secs(1)).await;
        sessions.sweep_expired();
        assert!(path.exists());
        desktop
            .database
            .connection()
            .execute_batch(
                "CREATE TRIGGER fail_push_cleanup BEFORE DELETE ON PasteDataEntity
BEGIN SELECT RAISE(ABORT, 'injected push cleanup failure'); END;",
            )
            .unwrap();
        tokio::time::advance(Duration::from_secs(1)).await;
        sessions.sweep_expired();
        assert!(!path.exists());
        assert_eq!(sessions.slots.available_permits(), MAX_ACTIVE);
        assert!(
            !sessions
                .sessions
                .lock()
                .unwrap()
                .contains_key(&first.paste_id)
        );
        assert_eq!(sessions.interrupted.lock().unwrap().len(), 1);
        desktop
            .database
            .connection()
            .execute_batch("DROP TRIGGER fail_push_cleanup")
            .unwrap();
        sessions.sweep_expired();
        assert!(sessions.interrupted.lock().unwrap().is_empty());
        let id_directory = path.ancestors().nth(3).unwrap();
        assert!(!id_directory.exists());
        assert!(
            dao.get_no_delete_paste_data(first.paste_id)
                .unwrap()
                .is_none()
        );
        assert_eq!(sessions.slots.available_permits(), MAX_ACTIVE);
        assert_eq!(
            sessions.complete(first.paste_id, "phone", &first.session_token),
            Err(Code::NOT_FOUND_PUSH_SESSION)
        );
        assert_eq!(
            dao.reserve_pull_receipts("phone", &[paste.id]).unwrap(),
            [paste.id]
        );
        let retry = sessions.prepare(paste).unwrap();
        assert_ne!(first.paste_id, retry.paste_id);
        assert!(
            sessions
                .upload_chunk(retry.paste_id, "phone", &retry.session_token, 0, b"ok")
                .is_ok()
        );
        assert_eq!(dao.pull_after_id("phone").unwrap(), Some(11));
    }
}
