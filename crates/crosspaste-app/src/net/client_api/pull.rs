//! Paste-record and file chunk requests from Kotlin `PullClientApi`.

use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::dto::pull::{FILE_PULL_PATH, ICON_PULL_PREFIX, PullFileRequest};
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::PasteData;
use crosspaste_core::paste::file_transfer_limits::MAX_ICON_SIZE;
use reqwest::Url;
use reqwest::header::HeaderMap;

use super::{ClientApiError, ClientApiResult, check_response, request_json};
use crate::net::HostAndPort;
use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, Target};
use crate::net::plugin::encrypted_http_body::MAX_FILE_PULL_WIRE_BYTES;
use crate::net::response::has_content_type;
use crate::sync::files_index::CHUNK_SIZE;

const CHUNK_TIMEOUT: Duration = Duration::from_secs(50);

pub struct PullClientApi {
    paste_client: Arc<PasteClient>,
    encrypt_sync: bool,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
}

impl PullClientApi {
    pub fn new(paste_client: Arc<PasteClient>, encrypt_sync: bool) -> Self {
        Self {
            paste_client,
            encrypt_sync,
            config_manager: None,
        }
    }

    pub fn with_config_manager(mut self, manager: Arc<crate::config::ConfigManager>) -> Self {
        self.config_manager = Some(manager);
        self
    }

    fn encrypt_sync(&self) -> bool {
        self.config_manager
            .as_ref()
            .map_or(self.encrypt_sync, |m| m.current().enable_encrypt_sync)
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
            secure: self.encrypt_sync(),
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
                        MAX_FILE_PULL_WIRE_BYTES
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

    pub(crate) async fn pull_icon(
        &self,
        source: &str,
        peer: &str,
        address: &HostAndPort,
    ) -> ClientApiResult<Vec<u8>> {
        let mut url =
            Url::parse(&address.url(ICON_PULL_PREFIX.trim_matches('/'))).map_err(|error| {
                ClientApiError::with_code(Code::PULL_ICON_TASK_FAIL, error.to_string())
            })?;
        url.path_segments_mut()
            .map_err(|()| ClientApiError::with_code(Code::PULL_ICON_TASK_FAIL, "Invalid icon URL"))?
            .push(source);
        let target = Target {
            app_instance_id: peer,
            secure: self.encrypt_sync(),
        };
        let limit = MAX_ICON_SIZE as usize;
        // Allow framing overhead from short Kotlin records, as on the file pull route.
        let wire_limit = if target.secure { 2 * limit } else { limit };
        let response = check_response(
            self.paste_client
                .get_bounded(target, url, CHUNK_TIMEOUT, wire_limit)
                .await,
        )?;
        if !has_content_type(&response.headers, "application/octet-stream")
            || !(1..=limit).contains(&response.body.len())
        {
            return Err(ClientApiError::with_code(
                Code::PULL_ICON_TASK_FAIL,
                "Expected a nonempty binary icon within the size limit",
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
            secure: self.encrypt_sync(),
        };
        request_json(
            self.paste_client
                .get(Some(target), &address.url(&path), DEFAULT_TIMEOUT)
                .await,
        )
    }
}
