//! Ports of Kotlin `PairingV3Transport` and `PairingV3ClientApi`.
//!
//! The transport only moves DTOs and maps transport failures; every cryptographic check
//! (offer signature, confirmation MACs, receipt) happens in `PairingProtocolV3Service`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crosspaste_core::dto::pairing_v3::{
    PairingCancelV3, PairingCommitAckV3, PairingCommitV3, PairingIntentV3, PairingOfferV3,
    PairingProofResponseV3, PairingProofV3,
};

use super::{ClientApiResult, request_json, request_unit};
use crate::net::HostAndPort;
use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, PasteResponse};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The initiator → acceptor calls of pairing v3. Implemented by [`PairingV3ClientApi`] over
/// HTTP; tests route the calls straight into a peer service's `handle_*` methods.
pub trait PairingV3Transport: Send + Sync {
    fn send_intent<'a>(
        &'a self,
        intent: &'a PairingIntentV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingOfferV3>>;

    fn send_proof<'a>(
        &'a self,
        proof: &'a PairingProofV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingProofResponseV3>>;

    fn send_commit<'a>(
        &'a self,
        commit: &'a PairingCommitV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingCommitAckV3>>;

    fn send_cancel<'a>(
        &'a self,
        cancel: &'a PairingCancelV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<()>>;
}

/// The HTTP transport. Kotlin also attaches a sync-info header to the commit so the acceptor
/// learns this device's address without mDNS; that comes with `SyncInfoHeaderCodec`.
pub struct PairingV3ClientApi {
    paste_client: Arc<PasteClient>,
}

impl PairingV3ClientApi {
    pub fn new(paste_client: Arc<PasteClient>) -> Self {
        Self { paste_client }
    }

    async fn post<T: serde::Serialize>(
        &self,
        message: &T,
        to: &HostAndPort,
        endpoint: &str,
    ) -> ClientApiResult<PasteResponse> {
        let url = to.url(&format!("sync/pairing/v3/{endpoint}"));
        self.paste_client
            .post(message, None, &url, DEFAULT_TIMEOUT)
            .await
    }
}

impl PairingV3Transport for PairingV3ClientApi {
    fn send_intent<'a>(
        &'a self,
        intent: &'a PairingIntentV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingOfferV3>> {
        Box::pin(async move { request_json(self.post(intent, to, "intent").await) })
    }

    fn send_proof<'a>(
        &'a self,
        proof: &'a PairingProofV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingProofResponseV3>> {
        Box::pin(async move { request_json(self.post(proof, to, "proof").await) })
    }

    fn send_commit<'a>(
        &'a self,
        commit: &'a PairingCommitV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingCommitAckV3>> {
        Box::pin(async move { request_json(self.post(commit, to, "commit").await) })
    }

    fn send_cancel<'a>(
        &'a self,
        cancel: &'a PairingCancelV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<()>> {
        Box::pin(async move { request_unit(self.post(cancel, to, "cancel").await) })
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::exception::StandardErrorCode;
    use crosspaste_core::net::fail::FailResponse;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    use super::*;
    use crate::net::client_api::ClientApiError;
    use crate::pairing::error_mapping::pairing_v3_error_code_of;
    use crate::secure::SecureStore;
    use crosspaste_core::dto::pairing_v3::PairingV3ErrorCode;

    /// One request as the server saw it.
    #[derive(Debug)]
    struct Received {
        request_line: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl Received {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }
    }

    /// Serves one HTTP/1.1 request with a canned response and returns what it received.
    async fn serve_once(status: &'static str, body: String) -> (HostAndPort, JoinHandle<Received>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            let header_end = loop {
                let mut chunk = [0u8; 4096];
                let n = stream.read(&mut chunk).await.unwrap();
                buffer.extend_from_slice(&chunk[..n]);
                if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let head = String::from_utf8(buffer[..header_end].to_vec()).unwrap();
            let mut lines = head.split("\r\n");
            let request_line = lines.next().unwrap().to_owned();
            let headers: Vec<(String, String)> = lines
                .filter_map(|line| line.split_once(": "))
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect();
            let length: usize = headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, v)| v.parse().unwrap());
            while buffer.len() < header_end + length {
                let mut chunk = [0u8; 4096];
                let n = stream.read(&mut chunk).await.unwrap();
                buffer.extend_from_slice(&chunk[..n]);
            }
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            Received {
                request_line,
                headers,
                body: buffer[header_end..header_end + length].to_vec(),
            }
        });
        (HostAndPort::new("127.0.0.1", port), task)
    }

    fn api() -> PairingV3ClientApi {
        PairingV3ClientApi::new(Arc::new(PasteClient::new(
            "initiator-app".into(),
            Arc::new(SecureStore::in_memory()),
        )))
    }

    fn cancel() -> PairingCancelV3 {
        PairingCancelV3 {
            session_id: vec![7; 16],
        }
    }

    fn commit() -> PairingCommitV3 {
        PairingCommitV3 {
            session_id: vec![1; 16],
            transcript_hash: vec![2; 32],
            commit_mac: vec![3; 32],
        }
    }

    #[tokio::test]
    async fn posts_json_with_the_caller_id_and_decodes_the_response() {
        let ack = PairingCommitAckV3 {
            session_id: vec![1; 16],
            transcript_hash: vec![2; 32],
            receipt_mac: vec![4; 32],
        };
        let (to, server) = serve_once("200 OK", serde_json::to_string(&ack).unwrap()).await;
        let result = api().send_commit(&commit(), &to).await;
        assert_eq!(result, Ok(ack));
        let received = server.await.unwrap();
        assert_eq!(
            received.request_line,
            "POST /sync/pairing/v3/commit HTTP/1.1"
        );
        assert_eq!(received.header("appInstanceId"), Some("initiator-app"));
        assert_eq!(received.header("accept-encoding"), Some("identity"));
        assert_eq!(received.header("content-type"), Some("application/json"));
        assert_eq!(received.body, serde_json::to_vec(&commit()).unwrap());
    }

    #[tokio::test]
    async fn error_response_carries_the_pairing_code() {
        let fail = FailResponse {
            error_code: 3208,
            message: "PAIRING_PIN_EXPIRED".into(),
        };
        let (to, _server) =
            serve_once("400 Bad Request", serde_json::to_string(&fail).unwrap()).await;
        let error = api().send_cancel(&cancel(), &to).await.unwrap_err();
        assert_eq!(error, ClientApiError::Failure(fail));
        assert_eq!(
            pairing_v3_error_code_of(error.error_code().unwrap()),
            Some(PairingV3ErrorCode::PairingPinExpired)
        );
    }

    #[tokio::test]
    async fn unknown_error_code_becomes_unknown_error() {
        let (to, _server) = serve_once(
            "400 Bad Request",
            r#"{"errorCode":9999,"message":"x"}"#.into(),
        )
        .await;
        let error = api().send_cancel(&cancel(), &to).await.unwrap_err();
        assert_eq!(
            error.error_code(),
            Some(StandardErrorCode::UNKNOWN_ERROR.code())
        );
    }

    #[tokio::test]
    async fn not_found_is_not_found_api() {
        let (to, _server) = serve_once("404 Not Found", String::new()).await;
        let error = api().send_cancel(&cancel(), &to).await.unwrap_err();
        assert_eq!(
            error.error_code(),
            Some(StandardErrorCode::NOT_FOUND_API.code())
        );
    }

    #[tokio::test]
    async fn cancel_ignores_the_success_body() {
        let (to, _server) = serve_once("200 OK", String::new()).await;
        assert_eq!(api().send_cancel(&cancel(), &to).await, Ok(()));
    }

    #[tokio::test]
    async fn closed_port_is_connection_refused() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let to = HostAndPort::new("127.0.0.1", listener.local_addr().unwrap().port());
        drop(listener);
        assert_eq!(
            api().send_cancel(&cancel(), &to).await,
            Err(ClientApiError::ConnectionRefused)
        );
    }
}
