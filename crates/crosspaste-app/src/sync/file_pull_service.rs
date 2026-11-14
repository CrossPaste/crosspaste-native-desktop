//! Downloads reserved history files into managed storage.

use std::fmt::Display;
use std::path::PathBuf;
use std::sync::Arc;

use crosspaste_core::dto::pull::PullFileRequest;
use crosspaste_core::paste::PasteData;
use crosspaste_storage::paste::SqlPasteDao;
use futures_util::{StreamExt, stream};
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};

use crate::net::HostAndPort;
use crate::net::client_api::pull::PullClientApi;
use crate::sync::files_index::{FilesIndex, remove_receive_directory};

const MAX_DOWNLOADS: usize = 4;
const CHUNKS_PER_DOWNLOAD: usize = 4;

pub(super) struct FilePullService {
    dao: Arc<SqlPasteDao>,
    slots: Arc<Semaphore>,
}

impl FilePullService {
    pub(super) fn new(dao: Arc<SqlPasteDao>) -> Self {
        Self {
            dao,
            slots: Arc::new(Semaphore::new(MAX_DOWNLOADS)),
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
        let dao = self.dao.clone();
        let remote_id = paste.id;
        let peer = paste.app_instance_id.clone();
        let Some(mut download) = tokio::task::spawn_blocking(move || {
            if !dao.prepare_file_pull(&mut paste).map_err(describe)? {
                return Ok::<_, String>(None);
            }
            let mut landing = Landing {
                id: paste.id,
                dao,
                directories: Vec::new(),
                cleanup: Some((guard, slot)),
            };
            let files = match FilesIndex::prepare(
                &paste,
                landing.dao.user_data_path_provider(),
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
                        .dao
                        .complete_file_pull(&download.paste, remote_id)
                        .map_err(describe)
                }) {
                Ok(true) => {
                    download.landing.cleanup.take();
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
    dao: Arc<SqlPasteDao>,
    directories: Vec<PathBuf>,
    // Keep the per-peer guard and download slot until the row no longer owns the receipt.
    cleanup: Option<(Arc<OwnedMutexGuard<()>>, OwnedSemaphorePermit)>,
}

impl Landing {
    fn discard(&mut self) {
        if let Some(_permit) = self.cleanup.take() {
            discard(&self.dao, self.id, &self.directories);
        }
    }
}

impl Drop for Landing {
    fn drop(&mut self) {
        if let Some(permit) = self.cleanup.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let id = self.id;
            let dao = self.dao.clone();
            let directories = std::mem::take(&mut self.directories);
            runtime.spawn_blocking(move || {
                let _permit = permit;
                discard(&dao, id, &directories);
            });
        }
    }
}

fn discard(dao: &SqlPasteDao, id: i64, directories: &[PathBuf]) {
    let result = directories
        .iter()
        .try_for_each(|path| remove_receive_directory(path));
    if let Err(error) = result
        .map_err(describe)
        .and_then(|()| dao.discard_file_receive(id).map_err(describe))
    {
        // Leave the loading row for startup recovery if cleanup itself cannot finish.
        tracing::warn!(id, %error, "Failed to discard interrupted file pull");
    }
}

fn describe(error: impl Display) -> String {
    error.to_string()
}
