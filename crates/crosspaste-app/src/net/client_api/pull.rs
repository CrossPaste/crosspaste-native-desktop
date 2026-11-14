//! Paste-record and file chunk requests from Kotlin `PullClientApi`.

use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::dto::pull::{FILE_PULL_PATH, PullFileRequest};
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::PasteData;
use reqwest::header::HeaderMap;

use super::{ClientApiError, ClientApiResult, check_response, request_json};
use crate::net::HostAndPort;
use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, Target};
use crate::net::response::has_content_type;
use crate::sync::files_index::CHUNK_SIZE;

const CHUNK_TIMEOUT: Duration = Duration::from_secs(50);
// Allow for encryption records smaller than 256 KiB, as the Kotlin server may emit.
const MAX_CHUNK_WIRE_BYTES: usize = 2 * CHUNK_SIZE;

pub struct PullClientApi {
    paste_client: Arc<PasteClient>,
    encrypt_sync: bool,
}

impl PullClientApi {
    pub fn new(paste_client: Arc<PasteClient>, encrypt_sync: bool) -> Self {
        Self {
            paste_client,
            encrypt_sync,
        }
    }

    pub async fn pull_file_chunk(
        &self,
        request: &PullFileRequest,
        peer: &str,
        address: &HostAndPort,
        expected_size: usize,
    ) -> ClientApiResult<Vec<u8>> {
        let target = Target {
            app_instance_id: peer,
            secure: self.encrypt_sync,
        };
        let response = check_response(
            self.paste_client
                .post_json(
                    request,
                    Some(target),
                    &address.url(FILE_PULL_PATH.trim_start_matches('/')),
                    CHUNK_TIMEOUT,
                    HeaderMap::new(),
                    Some(if target.secure {
                        MAX_CHUNK_WIRE_BYTES
                    } else {
                        CHUNK_SIZE
                    }),
                )
                .await,
        )?;
        if !has_content_type(&response.headers, "application/octet-stream") {
            return Err(ClientApiError::with_code(
                Code::PULL_FILE_CHUNK_TASK_FAIL,
                "Expected a binary file chunk",
            ));
        }
        if response.body.len() != expected_size {
            return Err(ClientApiError::with_code(
                Code::PULL_FILE_CHUNK_TASK_FAIL,
                format!(
                    "Expected {expected_size} bytes, received {}",
                    response.body.len()
                ),
            ));
        }
        Ok(response.body)
    }

    /// The legacy recent window has no timestamp filter. Our receive time has no meaning
    /// in the peer's database, and the same receipt IDs deduplicate the legacy response.
    pub async fn pull_paste_batch(
        &self,
        peer: &str,
        address: &HostAndPort,
        after_id: Option<i64>,
        limit: usize,
    ) -> ClientApiResult<Vec<PasteData>> {
        let path = match after_id {
            Some(id) => format!("pull/pasteBatchById?afterId={id}&limit={limit}"),
            None => format!("pull/pasteBatch?limit={limit}"),
        };
        let target = Target {
            app_instance_id: peer,
            secure: self.encrypt_sync,
        };
        request_json(
            self.paste_client
                .get(Some(target), &address.url(&path), DEFAULT_TIMEOUT)
                .await,
        )
    }
}
