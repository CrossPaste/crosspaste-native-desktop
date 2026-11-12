//! Port of Kotlin `PasteClient` with its `ClientEncryptPlugin` and `ClientDecryptPlugin`: the
//! shared HTTP client every client API sends through.
//!
//! A request for a [`Target`] with `secure` set has its JSON body encrypted for that peer, and
//! a successful response decrypted: a JSON one whole, an `application/octet-stream` one record
//! by record. Pairing v3 requests have no target and are never encrypted.
//!
//! An encrypted request body is always sent as `application/json`, as Kotlin's encrypt plugin
//! does even for `postBinary`: a route cannot tell binary from JSON by the request type. A
//! binary response, on the other hand, must be `application/octet-stream`, or neither side
//! decrypts it as records.
//!
//! Bodies are read whole before they are returned, as Kotlin's decrypt plugin and every Kotlin
//! caller do; the largest is a 16 MiB file chunk.

use std::sync::Arc;
use std::time::Duration;

use crosspaste_crypto::SecureMessageProcessor;
use reqwest::header::{ACCEPT_ENCODING, CONTENT_TYPE, HeaderMap, HeaderValue};
use reqwest::{RequestBuilder, StatusCode};
use serde::Serialize;

use crate::net::client_api::{ClientApiError, ClientApiResult, classify};
use crate::net::plugin::encrypted_http_body::{
    ChunkedResponseDecoder, EncryptedBodyError, MAX_JSON_RESPONSE_CIPHERTEXT_SIZE,
    decrypt_json_response, too_large,
};
use crate::net::response::has_content_type;
use crate::secure::SecureStore;

/// Kotlin `HEADER_APP_INSTANCE_ID`: identifies the caller on every request.
pub const HEADER_APP_INSTANCE_ID: &str = "appInstanceId";
/// The peer a request is meant for.
pub const HEADER_TARGET_APP_INSTANCE_ID: &str = "targetAppInstanceId";
/// Present (as `1`) when the request and response bodies are encrypted.
pub const HEADER_SECURE: &str = "secure";

/// Kotlin `HttpTimeout.requestTimeoutMillis` and the `post`/`get` default.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(3000);

/// The peer a sync request is for: Kotlin's `targetAppInstanceId` header, plus `secure: 1`
/// when encrypted sync is enabled.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    pub app_instance_id: &'a str,
    pub secure: bool,
}

/// A response whose body has been read, and decrypted when it was encrypted.
#[derive(Debug)]
pub struct PasteResponse {
    pub url: String,
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

pub struct PasteClient {
    app_instance_id: String,
    secure_store: Arc<SecureStore>,
    client: reqwest::Client,
}

impl PasteClient {
    pub fn new(app_instance_id: String, secure_store: Arc<SecureStore>) -> Self {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        let client = reqwest::Client::builder()
            .default_headers(headers)
            .timeout(DEFAULT_TIMEOUT)
            .no_proxy()
            .build()
            .expect("an HTTP client without TLS always builds");
        Self {
            app_instance_id,
            secure_store,
            client,
        }
    }

    /// Posts `message` as JSON to `url`.
    pub async fn post<T: Serialize + ?Sized>(
        &self,
        message: &T,
        target: Option<Target<'_>>,
        url: &str,
        timeout: Duration,
    ) -> ClientApiResult<PasteResponse> {
        let json = serde_json::to_vec(message).map_err(|e| {
            tracing::error!("request body does not serialize: {e}");
            ClientApiError::UnknownError
        })?;
        let request = self.client.post(url).timeout(timeout);
        self.send(request, Some(json), target).await
    }

    pub async fn get(
        &self,
        target: Option<Target<'_>>,
        url: &str,
        timeout: Duration,
    ) -> ClientApiResult<PasteResponse> {
        self.get_with_headers(target, HeaderMap::new(), url, timeout)
            .await
    }

    /// A GET with extra request headers (Kotlin's `headersBuilder`).
    pub async fn get_with_headers(
        &self,
        target: Option<Target<'_>>,
        headers: HeaderMap,
        url: &str,
        timeout: Duration,
    ) -> ClientApiResult<PasteResponse> {
        let request = self.client.get(url).headers(headers).timeout(timeout);
        self.send(request, None, target).await
    }

    async fn send(
        &self,
        mut request: RequestBuilder,
        json: Option<Vec<u8>>,
        target: Option<Target<'_>>,
    ) -> ClientApiResult<PasteResponse> {
        request = request.header(HEADER_APP_INSTANCE_ID, &self.app_instance_id);
        let mut processor = None;
        if let Some(target) = target {
            request = request.header(HEADER_TARGET_APP_INSTANCE_ID, target.app_instance_id);
            if target.secure {
                request = request.header(HEADER_SECURE, "1");
                processor = Some(self.message_processor(target.app_instance_id)?);
            }
        }
        if let Some(json) = json {
            let body = match &processor {
                Some(processor) => processor.encrypt(&json),
                None => json,
            };
            request = request.header(CONTENT_TYPE, "application/json").body(body);
        }
        let response = request.send().await.map_err(classify)?;
        let url = response.url().to_string();
        let status = response.status();
        let headers = response.headers().clone();
        let body = match processor {
            Some(processor) if status.is_success() => read_decrypted(response, &processor).await?,
            _ => response.bytes().await.map_err(classify)?.to_vec(),
        };
        Ok(PasteResponse {
            url,
            status,
            headers,
            body,
        })
    }

    fn message_processor(
        &self,
        target_app_instance_id: &str,
    ) -> ClientApiResult<Arc<SecureMessageProcessor>> {
        self.secure_store
            .get_message_processor(target_app_instance_id)
            .map_err(|e| {
                tracing::error!("Encrypt fail for {target_app_instance_id}: {e}");
                ClientApiError::EncryptFail
            })
    }
}

/// Kotlin `ClientDecryptPlugin`: other content types are left as they are.
async fn read_decrypted(
    mut response: reqwest::Response,
    processor: &SecureMessageProcessor,
) -> ClientApiResult<Vec<u8>> {
    let decrypted = if has_content_type(response.headers(), "application/json") {
        let mut encrypted = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(classify)? {
            encrypted.extend_from_slice(&chunk);
            if encrypted.len() as i64 > MAX_JSON_RESPONSE_CIPHERTEXT_SIZE {
                return Err(body_error(too_large(
                    "encrypted JSON response",
                    MAX_JSON_RESPONSE_CIPHERTEXT_SIZE,
                )));
            }
        }
        decrypt_json_response(processor, &encrypted)
    } else if has_content_type(response.headers(), "application/octet-stream") {
        let mut decoder = ChunkedResponseDecoder::new(processor);
        while let Some(chunk) = response.chunk().await.map_err(classify)? {
            decoder.push(&chunk).map_err(body_error)?;
        }
        decoder.finish()
    } else {
        return Ok(response.bytes().await.map_err(classify)?.to_vec());
    };
    decrypted.map_err(body_error)
}

/// Kotlin `safeApiCall`: a key mismatch is `DecryptFail`; an oversized or truncated body is an
/// `IOException`, so `UnknownError`.
fn body_error(error: EncryptedBodyError) -> ClientApiError {
    tracing::warn!("encrypted response refused: {error}");
    match error {
        EncryptedBodyError::Decrypt => ClientApiError::DecryptFail,
        EncryptedBodyError::Payload(_) => ClientApiError::UnknownError,
    }
}
