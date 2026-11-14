//! Downloads reserved history files into managed storage.

use std::collections::HashMap;
use std::fmt::Display;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crosspaste_core::dto::pull::PullFileRequest;
use crosspaste_core::paste::PasteData;
use crosspaste_storage::paste::SqlPasteDao;
use futures_util::{StreamExt, stream};
use tokio::runtime::Handle;
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};

use crate::net::HostAndPort;
use crate::net::client_api::pull::PullClientApi;
use crate::pairing::lock;
use crate::sync::files_index::{FilesIndex, discard_file_receive};

const MAX_DOWNLOADS: usize = 4;
const CHUNKS_PER_DOWNLOAD: usize = 4;

pub(super) struct FilePullService {
    cleanup: Arc<PullCleanup>,
    slots: Arc<Semaphore>,
}

impl FilePullService {
    pub(super) fn new(dao: Arc<SqlPasteDao>) -> Self {
        Self {
            cleanup: Arc::new(PullCleanup {
                dao,
                pending: Mutex::default(),
            }),
            slots: Arc::new(Semaphore::new(MAX_DOWNLOADS)),
        }
    }

    pub(super) fn retry_cleanup(&self, peer: &str) {
        let pending = lock(&self.cleanup.pending).remove(peer).unwrap_or_default();
        for (id, directories) in pending {
            self.cleanup.discard(peer, id, directories);
        }
    }

    pub(super) async fn download(
        &self,
        client: &PullClientApi,
        address: &HostAndPort,
        mut paste: PasteData,
        guard: Arc<OwnedMutexGuard<()>>,
    ) -> Result<(), String> {
        let slot = self
            .slots
            .clone()
            .acquire_owned()
            .await
            .expect("download slots stay open");
        let cleanup = self.cleanup.clone();
        let runtime = Handle::current();
        let remote_id = paste.id;
        let peer = paste.app_instance_id.clone();
        let Some(mut download) = tokio::task::spawn_blocking(move || {
            if !cleanup
                .dao
                .prepare_file_pull(&mut paste)
                .map_err(describe)?
            {
                return Ok::<_, String>(None);
            }
            let mut landing = Landing {
                id: paste.id,
                peer: paste.app_instance_id.clone(),
                cleanup,
                runtime,
                directories: Vec::new(),
                permits: Some((guard, slot)),
            };
            let files = match FilesIndex::prepare(
                &paste,
                landing.cleanup.dao.user_data_path_provider(),
                &mut landing.directories,
            ) {
                Ok(files) => files,
                Err(error) => {
                    landing.discard();
                    return Err(describe(error));
                }
            };
            Ok(Some(Download {
                landing,
                paste,
                files,
            }))
        })
        .await
        .map_err(describe)??
        else {
            return Ok(());
        };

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
                    Ok(())
                }
                Ok(false) => {
                    download.landing.discard();
                    Ok(())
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

struct Landing {
    id: i64,
    peer: String,
    cleanup: Arc<PullCleanup>,
    runtime: Handle,
    directories: Vec<PathBuf>,
    // Keep the per-peer guard and download slot until the row no longer owns the receipt.
    permits: Option<(Arc<OwnedMutexGuard<()>>, OwnedSemaphorePermit)>,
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
