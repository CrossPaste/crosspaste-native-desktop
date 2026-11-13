//! Receive sessions for Kotlin's chunked HTTP push protocol.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use crosspaste_core::dto::push::PushPrepareResponse;
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_crypto::SecureKeyPair;
use crosspaste_crypto::pairing::key_schedule::constant_time_equals;
use crosspaste_crypto::signature::{sign_data, verify_data};
use crosspaste_storage::paste::files::file_push_directories;
use crosspaste_storage::paste::{FilePushPrepare, SqlPasteDao};
use crosspaste_storage::path::UserDataPathProvider;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::pairing::lock;
use crate::sync::files_index::{
    CHUNK_SIZE, FilesIndex, check_push_directory, validate_file_transfer_metadata,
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
    remote_id: i64,
    token: String,
    files: FilesIndex,
    directories: Vec<PathBuf>,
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
        match self
            .dao
            .prepare_file_push(&mut paste)
            .map_err(|error| rejected(&paste, error))?
        {
            FilePushPrepare::Prepared => {}
            FilePushPrepare::UnknownPeer => return Err(Code::NOT_FOUND_APP_INSTANCE_ID),
            FilePushPrepare::ReceiveDisabled => return Err(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER),
            FilePushPrepare::AlreadyReceiving => return Err(Code::PUSH_SESSION_REJECTED),
        }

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
            need_icon: false,
        };
        lock(&self.sessions).insert(
            paste.id,
            Arc::new(PushSession {
                paste,
                remote_id,
                token,
                files,
                directories: created_directories,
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
            let total = paste
                .appear_items()
                .filter_map(|item| match item {
                    PasteItem::Files(files) | PasteItem::Images(files) => {
                        u64::try_from(files.size).ok()
                    }
                    _ => None,
                })
                .fold(0, u64::saturating_add);
            let offset =
                u64::try_from(index).map_err(|_| Code::OUT_RANGE_CHUNK_INDEX)? * CHUNK_SIZE as u64;
            if offset >= total.max(1) {
                return Err(Code::OUT_RANGE_CHUNK_INDEX);
            }
            return check_length(bytes, (total - offset).min(CHUNK_SIZE as u64) as usize);
        };
        let index = index as usize;
        let chunk = session
            .files
            .chunks
            .get(index)
            .ok_or(Code::OUT_RANGE_CHUNK_INDEX)?;
        let mut progress = lock(&session.progress);
        if progress.state == SessionState::Discarding {
            return Err(Code::NOT_FOUND_PUSH_SESSION);
        }
        check_length(bytes, chunk.size)?;
        if progress.state == SessionState::Complete {
            return Ok(());
        }
        progress.last_activity = Instant::now();
        if !progress.received[index] {
            chunk.write(bytes).map_err(|error| {
                tracing::warn!(id, index, %error, "Failed to write push chunk");
                Code::UNKNOWN_ERROR
            })?;
            progress.received[index] = true;
            progress.remaining -= 1;
        }
        if progress.remaining == 0 {
            self.finalize(&session, &mut progress)?;
        }
        Ok(())
    }

    pub fn check_chunk(&self, id: i64, peer: &str, token: &str, index: i32) -> Result<(), Code> {
        let session = self.authorized_session(id, peer, token)?;
        if let Some(session) = session {
            session
                .files
                .chunks
                .get(index as usize)
                .ok_or(Code::OUT_RANGE_CHUNK_INDEX)?;
        } else if index < 0 {
            return Err(Code::OUT_RANGE_CHUNK_INDEX);
        }
        Ok(())
    }

    pub fn complete(&self, id: i64, peer: &str, token: &str) -> Result<Vec<i32>, Code> {
        let Some(session) = self.authorized_session(id, peer, token)? else {
            self.completed_on_disk(id, peer, token)?;
            return Ok(Vec::new());
        };
        let mut progress = lock(&session.progress);
        if progress.state == SessionState::Discarding {
            return Err(Code::NOT_FOUND_PUSH_SESSION);
        }
        let missing: Vec<_> = progress
            .received
            .iter()
            .enumerate()
            .filter_map(|(index, received)| (!received).then_some(index as i32))
            .collect();
        if missing.is_empty() {
            self.finalize(&session, &mut progress)?;
        }
        Ok(missing)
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

    fn finalize(&self, session: &PushSession, progress: &mut Progress) -> Result<(), Code> {
        if progress.state == SessionState::Complete {
            return Ok(());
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
            .complete_file_push(&session.paste, session.remote_id)
            .map_err(|error| {
                tracing::warn!(id, %error, "Failed to commit pushed files");
                Code::PUSH_COMPLETE_FAIL
            })?;
        if !committed {
            return Err(Code::NOT_FOUND_PUSH_SESSION);
        }
        progress.state = SessionState::Complete;
        lock(&self.sessions).remove(&id);
        Ok(())
    }

    pub fn recover_interrupted(&self) -> Result<(), crosspaste_storage::Error> {
        let mut accepting = self.accepting.write().unwrap_or_else(|e| e.into_inner());
        *lock(&self.interrupted) = self
            .dao
            .interrupted_file_pushes()?
            .into_iter()
            .map(|paste| (paste.id, file_push_directories(&paste, &self.paths)))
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
            let mut progress = lock(&session.progress);
            if progress.state == SessionState::Complete
                || (!stopping && progress.last_activity.elapsed() < SESSION_TTL)
            {
                continue;
            }
            if progress.state == SessionState::Active
                && progress.remaining == 0
                && self.finalize(&session, &mut progress).is_ok()
            {
                continue;
            }
            progress.state = SessionState::Discarding;
            if self.discard(session.paste.id, &session.directories) {
                lock(&self.sessions).remove(&session.paste.id);
            }
        }
    }

    fn retry_interrupted_cleanup(&self) {
        lock(&self.interrupted).retain(|(id, directories)| !self.discard(*id, directories));
    }

    fn discard(&self, id: i64, directories: &[PathBuf]) -> bool {
        for directory in directories {
            if let Err(error) = remove_push_directory(directory) {
                tracing::warn!(id, %error, "Failed to remove unfinished pushed files");
                return false;
            }
        }
        match self.dao.discard_file_push(id) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(id, %error, "Failed to discard unfinished push row");
                false
            }
        }
    }
}

fn check_length(bytes: &[u8], expected: usize) -> Result<(), Code> {
    if bytes.len() == expected {
        Ok(())
    } else {
        Err(Code::INVALID_PARAMETER)
    }
}

fn remove_push_directory(directory: &Path) -> io::Result<()> {
    check_push_directory(directory)?;
    match fs::remove_dir_all(directory) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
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
        tokio::time::advance(Duration::from_secs(1)).await;
        sessions.sweep_expired();
        assert!(!path.exists());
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
