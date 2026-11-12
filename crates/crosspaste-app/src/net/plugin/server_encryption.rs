//! Ports of Kotlin `ServerDecryptionPluginFactory` and `ServerEncryptPluginFactory` as one axum
//! middleware: a request carrying `appInstanceId` and `secure` has its body decrypted with that
//! peer's key before the route sees it, and a successful response is encrypted for the peer.
//!
//! A JSON (or any non-binary) response is encrypted whole; an `application/octet-stream`
//! response is encrypted as it streams, in length-prefixed records.

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_crypto::SecureMessageProcessor;
use futures_util::StreamExt;

use super::encrypted_http_body::{encrypt_records, request_ciphertext_limit, too_large};
use crate::net::paste_client::{HEADER_APP_INSTANCE_ID, HEADER_SECURE};
use crate::net::response::{fail_response, fail_response_with, has_content_type};
use crate::secure::SecureStore;

pub async fn server_encryption(
    State(secure_store): State<Arc<SecureStore>>,
    request: Request,
    next: Next,
) -> Response {
    let Some(app_instance_id) = secure_peer(request.headers()) else {
        return next.run(request).await;
    };
    // Kotlin looks the key up only when it first decrypts or encrypts, so a GET from an
    // untrusted peer runs its route before failing; failing first is simpler and runs nothing.
    let processor = match secure_store.get_message_processor(&app_instance_id) {
        Ok(processor) => processor,
        Err(e) => {
            tracing::error!("Encrypt fail for {app_instance_id}: {e}");
            return fail_response(StandardErrorCode::ENCRYPT_FAIL);
        }
    };
    let request = match decrypt_request(request, &processor).await {
        Ok(request) => request,
        Err(refusal) => return refusal.into_response(),
    };
    let response = next.run(request).await;
    if !response.status().is_success() {
        return response;
    }
    encrypt_response(response, processor).await
}

/// The peer a request is encrypted for: both headers must be present, whatever `secure` says.
fn secure_peer(headers: &HeaderMap) -> Option<String> {
    if !headers.contains_key(HEADER_SECURE) {
        return None;
    }
    let app_instance_id = headers.get(HEADER_APP_INSTANCE_ID)?.to_str().ok()?;
    Some(app_instance_id.to_owned())
}

/// Kotlin decrypts only when a route reads the body; a request without one (a GET) passes
/// through as is.
async fn decrypt_request(
    request: Request,
    processor: &SecureMessageProcessor,
) -> Result<Request, Refusal> {
    let max_bytes = request_ciphertext_limit(request.uri().path());
    let (mut parts, body) = request.into_parts();
    let declared_length = parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<i64>().ok());
    if declared_length.is_some_and(|length| length > max_bytes) {
        return Err(Refusal::TooLarge(max_bytes));
    }
    let encrypted = read_limited(body, max_bytes).await?;
    if encrypted.is_empty() {
        return Ok(Request::from_parts(parts, Body::empty()));
    }
    let decrypted = processor.decrypt(&encrypted).map_err(|_| {
        // Expected when the peers' keys have diverged: the peer re-pairs on DECRYPT_FAIL.
        tracing::warn!("Decrypt fail: {}", parts.uri.path());
        Refusal::Decrypt
    })?;
    parts
        .headers
        .insert(header::CONTENT_LENGTH, HeaderValue::from(decrypted.len()));
    Ok(Request::from_parts(parts, Body::from(decrypted)))
}

/// Kotlin `readLimitedByteArray`: the body, refused once it passes `max_bytes`.
async fn read_limited(body: Body, max_bytes: i64) -> Result<Vec<u8>, Refusal> {
    let mut stream = body.into_data_stream();
    let mut bytes = Vec::new();
    while let Some(frame) = stream.next().await {
        let frame = frame.map_err(|e| {
            tracing::warn!("Encrypted request body unreadable: {e}");
            Refusal::Unreadable
        })?;
        if (bytes.len() + frame.len()) as i64 > max_bytes {
            return Err(Refusal::TooLarge(max_bytes));
        }
        bytes.extend_from_slice(&frame);
    }
    Ok(bytes)
}

/// Why an encrypted request body is refused.
enum Refusal {
    /// Kotlin `EncryptedPayloadException`, with the route's limit.
    TooLarge(i64),
    Unreadable,
    Decrypt,
}

impl Refusal {
    fn into_response(self) -> Response {
        match self {
            // What Kotlin's `StatusPages` answers for an `EncryptedPayloadException`.
            Self::TooLarge(max_bytes) => {
                tracing::warn!(
                    "Rejected oversized encrypted request: {}",
                    too_large("encrypted request", max_bytes)
                );
                fail_response_with(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    StandardErrorCode::INVALID_PARAMETER,
                    "Encrypted payload exceeds route limit",
                )
            }
            Self::Unreadable => fail_response(StandardErrorCode::UNKNOWN_ERROR),
            Self::Decrypt => fail_response(StandardErrorCode::DECRYPT_FAIL),
        }
    }
}

async fn encrypt_response(response: Response, processor: Arc<SecureMessageProcessor>) -> Response {
    let (mut parts, body) = response.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    if has_content_type(&parts.headers, "application/octet-stream") {
        let records = body
            .into_data_stream()
            .map(move |frame| frame.map(|bytes| Bytes::from(encrypt_records(&processor, &bytes))));
        return Response::from_parts(parts, Body::from_stream(records));
    }
    let plaintext = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(plaintext) => plaintext,
        Err(e) => {
            tracing::error!("Response body unreadable: {e}");
            return fail_response(StandardErrorCode::UNKNOWN_ERROR);
        }
    };
    let encrypted = processor.encrypt(&plaintext);
    parts
        .headers
        .insert(header::CONTENT_LENGTH, HeaderValue::from(encrypted.len()));
    Response::from_parts(parts, Body::from(encrypted))
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use crosspaste_core::net::fail::FailResponse;
    use crosspaste_crypto::SecureKeyPair;
    use serde_json::{Value, json};

    use super::*;
    use crate::net::HostAndPort;
    use crate::net::client_api::{ClientApiError, ClientApiResult, request_json};
    use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, Target};
    use crate::net::server::PasteServer;

    const SERVER_ID: &str = "server-app";
    const CLIENT_ID: &str = "client-app";
    /// Over two 256 KiB records.
    const FILE_SIZE: usize = 600 * 1024;

    fn file() -> Vec<u8> {
        (0..FILE_SIZE).map(|i| (i % 251) as u8).collect()
    }

    async fn echo_json(body: Bytes) -> Response {
        ([(header::CONTENT_TYPE, "application/json")], body).into_response()
    }

    async fn stream_file() -> Response {
        let chunks = file()
            .chunks(100_000)
            .map(|chunk| Ok::<_, std::io::Error>(Bytes::copy_from_slice(chunk)))
            .collect::<Vec<_>>();
        let body = Body::from_stream(futures_util::stream::iter(chunks));
        ([(header::CONTENT_TYPE, "application/octet-stream")], body).into_response()
    }

    async fn refuse() -> Response {
        fail_response(StandardErrorCode::INVALID_PARAMETER)
    }

    struct Peers {
        server: PasteServer,
        client: PasteClient,
        client_store: Arc<SecureStore>,
        server_store: Arc<SecureStore>,
        to: HostAndPort,
    }

    /// A server and a client that trust each other.
    async fn peers() -> Peers {
        let server_store = Arc::new(SecureStore::in_memory());
        let client_store = Arc::new(SecureStore::in_memory());
        trust(&server_store, CLIENT_ID, client_store.secure_key_pair());
        trust(&client_store, SERVER_ID, server_store.secure_key_pair());
        let router = Router::new()
            .route("/echo", post(echo_json))
            .route("/file", get(stream_file))
            .route("/refuse", post(refuse))
            .layer(axum::middleware::from_fn_with_state(
                server_store.clone(),
                server_encryption,
            ));
        let server = PasteServer::new(0, router);
        let port = server.start().await.unwrap();
        Peers {
            server,
            client: PasteClient::new(CLIENT_ID.into(), client_store.clone()),
            client_store,
            server_store,
            to: HostAndPort::new("127.0.0.1", port),
        }
    }

    fn trust(store: &SecureStore, peer: &str, peer_key_pair: &SecureKeyPair) {
        store
            .save_crypt_public_key(peer, &peer_key_pair.crypt_public_key_bytes())
            .unwrap();
    }

    const SECURE: Option<Target> = Some(Target {
        app_instance_id: SERVER_ID,
        secure: true,
    });

    impl Peers {
        async fn echo(
            &self,
            target: Option<Target<'_>>,
            message: &Value,
        ) -> ClientApiResult<Value> {
            let url = self.to.url("echo");
            request_json(
                self.client
                    .post(message, target, &url, DEFAULT_TIMEOUT)
                    .await,
            )
        }

        /// Sends `body` as is, with the secure headers.
        async fn raw_secure(&self, path: &str, body: Vec<u8>) -> reqwest::Response {
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .post(self.to.url(path))
                .header(HEADER_APP_INSTANCE_ID, CLIENT_ID)
                .header(HEADER_SECURE, "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(body)
                .send()
                .await
                .unwrap()
        }
    }

    fn failure(code: StandardErrorCode, message: &str) -> ClientApiError {
        ClientApiError::Failure(FailResponse {
            error_code: code.code(),
            message: message.into(),
        })
    }

    #[tokio::test]
    async fn secure_json_round_trips_encrypted() {
        let peers = peers().await;
        let message = json!({"text": "hello", "n": 1});
        assert_eq!(peers.echo(SECURE, &message).await, Ok(message.clone()));

        // On the wire the server expects ciphertext and answers with ciphertext.
        let plaintext = serde_json::to_vec(&message).unwrap();
        let response = peers.raw_secure("echo", plaintext.clone()).await;
        assert_eq!(response.status(), 400);
        let processor = peers.client_store.get_message_processor(SERVER_ID).unwrap();
        let response = peers
            .raw_secure("echo", processor.encrypt(&plaintext))
            .await;
        assert_eq!(response.status(), 200);
        let encrypted = response.bytes().await.unwrap();
        assert_ne!(encrypted.as_ref(), plaintext.as_slice());
        assert_eq!(processor.decrypt(&encrypted).unwrap(), plaintext);
        peers.server.stop().await;
    }

    #[tokio::test]
    async fn binary_responses_stream_as_records() {
        let peers = peers().await;
        let url = peers.to.url("file");
        let response = peers
            .client
            .get(SECURE, &url, DEFAULT_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(response.body, file());

        let plain = peers.client.get(None, &url, DEFAULT_TIMEOUT).await.unwrap();
        assert_eq!(plain.body, file());
    }

    #[tokio::test]
    async fn plain_requests_pass_through() {
        let peers = peers().await;
        let message = json!({"text": "plain"});
        let not_secure = Some(Target {
            app_instance_id: SERVER_ID,
            secure: false,
        });
        assert_eq!(peers.echo(None, &message).await, Ok(message.clone()));
        assert_eq!(peers.echo(not_secure, &message).await, Ok(message));
    }

    #[tokio::test]
    async fn diverged_keys_are_decrypt_fail() {
        let peers = peers().await;
        trust(&peers.client_store, SERVER_ID, &SecureKeyPair::generate());
        assert_eq!(
            peers.echo(SECURE, &json!({})).await,
            Err(failure(StandardErrorCode::DECRYPT_FAIL, "DECRYPT_FAIL"))
        );
    }

    #[tokio::test]
    async fn untrusted_peers_are_encrypt_fail() {
        let peers = peers().await;
        let stranger = PasteClient::new(CLIENT_ID.into(), Arc::new(SecureStore::in_memory()));
        let url = peers.to.url("echo");
        // The client has no key for the server: nothing is sent.
        let sent = stranger
            .post(&json!({}), SECURE, &url, DEFAULT_TIMEOUT)
            .await;
        assert_eq!(sent.unwrap_err(), ClientApiError::EncryptFail);

        // The server has no key for the client.
        peers
            .server_store
            .delete_crypt_public_key(CLIENT_ID)
            .unwrap();
        let unknown = peers.raw_secure("echo", vec![0; 32]).await;
        assert_eq!(unknown.status(), 500);
        let body: FailResponse = unknown.json().await.unwrap();
        assert_eq!(body.error_code, StandardErrorCode::ENCRYPT_FAIL.code());
    }

    #[tokio::test]
    async fn oversized_requests_are_refused_before_decrypting() {
        let peers = peers().await;
        // Past the 1 MiB control-frame limit once encrypted.
        let large = json!({"text": "x".repeat(1024 * 1024 + 100)});
        // The server answers from the Content-Length without reading the body, so the client,
        // still writing, may see the connection close before it reads the 413.
        let refused = peers.echo(SECURE, &large).await.unwrap_err();
        let too_large = failure(
            StandardErrorCode::INVALID_PARAMETER,
            "Encrypted payload exceeds route limit",
        );
        assert!(
            refused == too_large || refused == ClientApiError::UnknownError,
            "{refused:?}"
        );
    }

    #[tokio::test]
    async fn failures_are_not_encrypted() {
        let peers = peers().await;
        let url = peers.to.url("refuse");
        let sent = peers
            .client
            .post(&json!({}), SECURE, &url, DEFAULT_TIMEOUT)
            .await;
        assert_eq!(
            request_json::<Value>(sent),
            Err(failure(
                StandardErrorCode::INVALID_PARAMETER,
                "INVALID_PARAMETER"
            ))
        );
    }
}
