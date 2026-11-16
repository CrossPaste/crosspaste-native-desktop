//! Downloads files announced live or in a history batch.

use std::collections::HashMap;
use std::fmt::Display;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crosspaste_core::dto::pull::PullFileRequest;
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::PasteData;
use crosspaste_storage::paste::{FileReceivePrepare, SqlPasteDao};
use futures_util::{StreamExt, stream};
use tokio::runtime::Handle;
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};

use crate::net::HostAndPort;
use crate::net::client_api::pull::PullClientApi;
use crate::pairing::lock;
use crate::sync::files_index::{FilesIndex, discard_file_receive};
use crate::sync::pull_file_destination::PullFileDestination;

const MAX_DOWNLOADS: usize = 4;
const CHUNKS_PER_DOWNLOAD: usize = 4;

pub(super) struct FilePullService {
    cleanup: Arc<PullCleanup>,
    slots: Arc<Semaphore>,
    destination: PullFileDestination,
}

impl FilePullService {
    pub(super) fn new(dao: Arc<SqlPasteDao>, destination: PullFileDestination) -> Self {
        Self {
            cleanup: Arc::new(PullCleanup {
                dao,
                pending: Mutex::default(),
            }),
            slots: Arc::new(Semaphore::new(MAX_DOWNLOADS)),
            destination,
        }
    }

    pub(super) fn retry_cleanup(&self, peer: &str) {
        self.cleanup.retry(peer);
    }

    pub(super) async fn download(
        &self,
        client: &PullClientApi,
        address: &HostAndPort,
        paste: PasteData,
        guard: Arc<OwnedMutexGuard<()>>,
    ) -> Result<Option<String>, String> {
        let Some(download) = self
            .claim(paste, Some(guard))
            .await
            .map_err(|code| code.name().to_owned())?
        else {
            return Ok(None);
        };
        self.download_claimed(client, address, download).await
    }

    pub(super) async fn claim_live(
        &self,
        paste: PasteData,
    ) -> Result<Option<ClaimedDownload>, Code> {
        self.claim(paste, None).await
    }

    async fn claim(
        &self,
        mut paste: PasteData,
        guard: Option<Arc<OwnedMutexGuard<()>>>,
    ) -> Result<Option<ClaimedDownload>, Code> {
        let cleanup = self.cleanup.clone();
        let runtime = Handle::current();
        let remote_id = paste.id;
        tokio::task::spawn_blocking(move || {
            let failed = |error| {
                tracing::warn!(remote_id, %error, "Failed to claim file pull");
                Code::SYNC_PASTE_ERROR
            };
            if guard.is_none() {
                cleanup.retry(&paste.app_instance_id);
                match cleanup
                    .dao
                    .prepare_live_file_pull(&mut paste)
                    .map_err(failed)?
                {
                    FileReceivePrepare::Prepared { .. } => {}
                    FileReceivePrepare::AlreadyReceiving | FileReceivePrepare::NoPendingReceipt => {
                        return Ok(None);
                    }
                    FileReceivePrepare::UnknownPeer => {
                        return Err(Code::NOT_FOUND_APP_INSTANCE_ID);
                    }
                    FileReceivePrepare::ReceiveDisabled => {
                        return Err(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER);
                    }
                }
            } else if !cleanup.dao.prepare_file_pull(&mut paste).map_err(failed)? {
                return Ok(None);
            }
            let landing = Landing {
                id: paste.id,
                peer: paste.app_instance_id.clone(),
                cleanup,
                runtime,
                directories: Vec::new(),
                permits: Some(Permits {
                    _guard: guard,
                    slot: None,
                }),
            };
            Ok(Some(ClaimedDownload {
                landing,
                paste,
                remote_id,
            }))
        })
        .await
        .map_err(|error| {
            tracing::warn!(remote_id, %error, "File pull claim worker failed");
            Code::SYNC_PASTE_ERROR
        })?
    }

    pub(super) async fn download_claimed(
        &self,
        client: &PullClientApi,
        address: &HostAndPort,
        claimed: ClaimedDownload,
    ) -> Result<Option<String>, String> {
        let slot = self
            .slots
            .clone()
            .acquire_owned()
            .await
            .expect("download slots stay open");
        let ClaimedDownload {
            mut landing,
            mut paste,
            remote_id,
        } = claimed;
        let peer = paste.app_instance_id.clone();
        landing.permits.as_mut().expect("claimed file pull").slot = Some(slot);
        let destination = self.destination.clone();
        let mut download = tokio::task::spawn_blocking(move || {
            let mut prepare = || {
                let dao = &landing.cleanup.dao;
                let paths = dao.user_data_path_provider();
                if let Some(directory) = destination.select(&paste, paths).map_err(describe)?
                    && !dao
                        .bind_external_file_pull(
                            &mut paste,
                            directory
                                .to_str()
                                .expect("external destination checked as UTF-8"),
                        )
                        .map_err(describe)?
                {
                    return Err("File pull no longer owns its loading row".into());
                }
                FilesIndex::prepare(&paste, paths, &mut landing.directories).map_err(describe)
            };
            let files = match prepare() {
                Ok(files) => files,
                Err(error) => {
                    landing.discard();
                    return Err(error);
                }
            };
            Ok(Download {
                landing,
                paste,
                files,
            })
        })
        .await
        .map_err(describe)??;

        let sizes: Vec<_> = download
            .files
            .chunks
            .iter()
            .map(|chunk| chunk.size)
            .collect();
        let peer = peer.as_str();
        let mut responses = stream::iter(sizes.into_iter().enumerate())
            .map(|(index, expected)| async move {
                let request = PullFileRequest {
                    id: remote_id,
                    chunk_index: index as i32,
                };
                client
                    .pull_file_chunk(&request, peer, address, expected)
                    .await
                    .map(|bytes| (index, bytes))
                    .map_err(|error| format!("Chunk {index} request failed: {error:?}"))
            })
            .buffer_unordered(CHUNKS_PER_DOWNLOAD);
        while let Some(response) = responses.next().await {
            match response {
                Ok((index, bytes)) => {
                    // The blocking write owns the landing until it finishes, even if
                    // the async caller is cancelled while awaiting the write.
                    download = tokio::task::spawn_blocking(move || {
                        if let Err(error) = download.files.chunks[index].write(&bytes) {
                            download.landing.discard();
                            return Err(describe(error));
                        }
                        Ok(download)
                    })
                    .await
                    .map_err(describe)??;
                }
                Err(error) => {
                    drop(responses);
                    tokio::task::spawn_blocking(move || download.landing.discard())
                        .await
                        .map_err(describe)?;
                    return Err(error);
                }
            }
        }
        tokio::task::spawn_blocking(move || {
            match download
                .files
                .sync_files(&download.landing.directories)
                .map_err(describe)
                .and_then(|()| {
                    download
                        .landing
                        .cleanup
                        .dao
                        .complete_file_pull(&download.paste, remote_id)
                        .map_err(describe)
                }) {
                Ok(true) => {
                    download.landing.permits.take();
                    Ok(download.paste.source)
                }
                Ok(false) => {
                    download.landing.discard();
                    Ok(None)
                }
                Err(error) => {
                    download.landing.discard();
                    Err(error)
                }
            }
        })
        .await
        .map_err(describe)?
    }
}

struct Download {
    landing: Landing,
    paste: PasteData,
    files: FilesIndex,
}

pub(super) struct ClaimedDownload {
    landing: Landing,
    paste: PasteData,
    remote_id: i64,
}

struct Permits {
    _guard: Option<Arc<OwnedMutexGuard<()>>>,
    slot: Option<OwnedSemaphorePermit>,
}

struct Landing {
    id: i64,
    peer: String,
    cleanup: Arc<PullCleanup>,
    runtime: Handle,
    directories: Vec<PathBuf>,
    // Keep the per-peer guard and download slot until the row no longer owns the receipt.
    permits: Option<Permits>,
}

impl Landing {
    fn discard(&mut self) {
        if let Some(_permits) = self.permits.take() {
            self.cleanup
                .discard(&self.peer, self.id, std::mem::take(&mut self.directories));
        }
    }
}

impl Drop for Landing {
    fn drop(&mut self) {
        if let Some(permits) = self.permits.take() {
            let id = self.id;
            let peer = std::mem::take(&mut self.peer);
            let cleanup = self.cleanup.clone();
            let directories = std::mem::take(&mut self.directories);
            self.runtime.spawn_blocking(move || {
                let _permits = permits;
                cleanup.discard(&peer, id, directories);
            });
        }
    }
}

type InterruptedPulls = HashMap<String, Vec<(i64, Vec<PathBuf>)>>;

struct PullCleanup {
    dao: Arc<SqlPasteDao>,
    pending: Mutex<InterruptedPulls>,
}

impl PullCleanup {
    fn retry(&self, peer: &str) {
        let pending = lock(&self.pending).remove(peer).unwrap_or_default();
        for (id, directories) in pending {
            self.discard(peer, id, directories);
        }
    }

    fn discard(&self, peer: &str, id: i64, directories: Vec<PathBuf>) {
        if !discard_file_receive(&self.dao, id, &directories) {
            lock(&self.pending)
                .entry(peer.to_owned())
                .or_default()
                .push((id, directories));
        }
    }
}

fn describe(error: impl Display) -> String {
    error.to_string()
}
