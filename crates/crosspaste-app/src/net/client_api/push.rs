//! Kotlin `PushClientApi` for preparing, uploading and completing a file push.

use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::dto::push::{
    FILE_PUSH_PATH, PUSH_COMPLETE_PATH, PUSH_PREPARE_PATH, PushCompleteResponse,
    PushPrepareResponse, headers,
};
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::PasteData;
use reqwest::header::{HeaderMap, HeaderValue};

use super::{ClientApiError, ClientApiResult, request_json, request_unit};
use crate::net::HostAndPort;
use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, Target};

const CHUNK_TIMEOUT: Duration = Duration::from_secs(50);
const COMPLETE_TIMEOUT: Duration = Duration::from_secs(10);
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(10);

pub struct PushClientApi {
    paste_client: Arc<PasteClient>,
    encrypt_sync: bool,
    chunk_timeout: Duration,
}

impl PushClientApi {
    pub fn new(paste_client: Arc<PasteClient>, encrypt_sync: bool) -> Self {
        Self {
            paste_client,
            encrypt_sync,
            chunk_timeout: CHUNK_TIMEOUT,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_chunk_timeout(mut self, timeout: Duration) -> Self {
        self.chunk_timeout = timeout;
        self
    }

    pub async fn prepare_push(
        &self,
        paste: &PasteData,
        peer: &str,
        address: &HostAndPort,
    ) -> ClientApiResult<PushPrepareResponse> {
        let mut request_headers = HeaderMap::new();
        request_headers.insert(
            headers::SYNC_MODE,
            HeaderValue::from_static(headers::SYNC_MODE_PUSH),
        );
        request_json(
            self.paste_client
                .post_push_json(
                    paste,
                    self.target(peer),
                    &address.url(PUSH_PREPARE_PATH.trim_start_matches('/')),
                    DEFAULT_TIMEOUT,
                    request_headers,
                )
                .await,
        )
    }

    pub async fn push_chunk(
        &self,
        session: &PushPrepareResponse,
        index: i32,
        bytes: Vec<u8>,
        peer: &str,
        address: &HostAndPort,
    ) -> ClientApiResult<()> {
        let mut request_headers = session_headers(session)?;
        request_headers.insert(headers::CHUNK_INDEX, index.into());
        request_unit(
            self.paste_client
                .post_binary(
                    bytes,
                    "application/octet-stream",
                    self.target(peer),
                    &address.url(FILE_PUSH_PATH.trim_start_matches('/')),
                    self.chunk_timeout,
                    request_headers,
                )
                .await,
        )
    }

    pub async fn notify_file_pull(
        &self,
        paste: &PasteData,
        peer: &str,
        address: &HostAndPort,
    ) -> ClientApiResult<()> {
        request_unit(
            self.paste_client
                .post_push_json(
                    paste,
                    self.target(peer),
                    &address.url(PUSH_PREPARE_PATH.trim_start_matches('/')),
                    NOTIFY_TIMEOUT,
                    HeaderMap::new(),
                )
                .await,
        )
    }

    pub async fn complete_push(
        &self,
        session: &PushPrepareResponse,
        peer: &str,
        address: &HostAndPort,
    ) -> ClientApiResult<PushCompleteResponse> {
        request_json(
            self.paste_client
                .post_binary(
                    Vec::new(),
                    "application/json",
                    self.target(peer),
                    &address.url(PUSH_COMPLETE_PATH.trim_start_matches('/')),
                    COMPLETE_TIMEOUT,
                    session_headers(session)?,
                )
                .await,
        )
    }

    fn target<'a>(&self, peer: &'a str) -> Target<'a> {
        Target {
            app_instance_id: peer,
            secure: self.encrypt_sync,
        }
    }
}

fn session_headers(session: &PushPrepareResponse) -> ClientApiResult<HeaderMap> {
    let token = HeaderValue::from_str(&session.session_token).map_err(|_| {
        ClientApiError::with_code(Code::PUSH_PREPARE_FAIL, "Invalid push session token")
    })?;
    let mut request_headers = HeaderMap::new();
    request_headers.insert(headers::SESSION_TOKEN, token);
    request_headers.insert(headers::PASTE_ID, session.paste_id.into());
    Ok(request_headers)
}
