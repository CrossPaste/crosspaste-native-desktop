//! Port of Kotlin `PairingV3Routing`: the `/sync/pairing/v3/...` endpoints. A thin transport
//! layer: every protocol and cryptographic decision lives in `PairingProtocolV3Service`; the
//! routes decode the DTOs, extract the caller identity, serialize protocol selection per peer
//! via [`PairingVersionCoordinator`], and map refusals to `FailResponse`.

use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, State};
use axum::http::{Extensions, HeaderMap};
use axum::response::Response;
use axum::routing::post;
use crosspaste_core::dto::pairing_v3::{
    PairingCancelV3, PairingCommitV3, PairingIntentV3, PairingProofV3, PairingV3ErrorCode,
};
use crosspaste_core::net::sync_info_header;
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use serde::Serialize;

use crate::net::response::{
    AppInstanceId, fail_response, receive_json, success_json, success_response,
};
use crate::net::routing::sync::SyncRouting;
use crate::pairing::error_mapping::to_standard_error_code;
use crate::pairing::protocol_service::PairingProtocolV3Service;
use crate::pairing::version_coordinator::PairingVersionCoordinator;

const MAX_SYNC_INFO_HEADER_BYTES: usize = 8192;

#[derive(Clone)]
struct RoutingState {
    service: Arc<PairingProtocolV3Service>,
    version_coordinator: Arc<PairingVersionCoordinator>,
    sync_routing: Option<Arc<SyncRouting>>,
}

type Peer = ConnectInfo<SocketAddr>;

pub fn pairing_v3_routing(
    service: Arc<PairingProtocolV3Service>,
    version_coordinator: Arc<PairingVersionCoordinator>,
) -> Router {
    pairing_v3_routing_with_sync(service, version_coordinator, None)
}

pub fn pairing_v3_routing_with_sync(
    service: Arc<PairingProtocolV3Service>,
    version_coordinator: Arc<PairingVersionCoordinator>,
    sync_routing: Option<Arc<SyncRouting>>,
) -> Router {
    let state = RoutingState {
        service,
        version_coordinator,
        sync_routing,
    };
    Router::new()
        .route("/sync/pairing/v3/intent", post(intent))
        .route("/sync/pairing/v3/proof", post(proof))
        .route("/sync/pairing/v3/commit", post(commit))
        .route("/sync/pairing/v3/cancel", post(cancel))
        .with_state(state)
}

async fn intent(
    State(state): State<RoutingState>,
    ConnectInfo(peer): Peer,
    AppInstanceId(caller): AppInstanceId,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(intent) = receive_json::<PairingIntentV3>(&headers, &body) else {
        return refused(PairingV3ErrorCode::PairingIdentityInvalid);
    };
    if state
        .sync_routing
        .as_ref()
        .is_some_and(|sync_routing| sync_routing.is_self_pairing_peer(&caller, None))
    {
        tracing::warn!("Rejecting pairing v3 intent from same-machine peer {caller}");
        return refused(PairingV3ErrorCode::PairingIdentityInvalid);
    }
    // The IP only: Kotlin uses `origin.remoteAddress`, never a reverse lookup.
    let remote_address = peer.ip().to_string();
    let _peer_guard = state.version_coordinator.lock_peer(&caller).await;
    respond(
        state
            .service
            .handle_intent(&intent, &caller, Some(&remote_address))
            .await,
    )
}

async fn proof(
    State(state): State<RoutingState>,
    ConnectInfo(peer): Peer,
    AppInstanceId(caller): AppInstanceId,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(proof) = receive_json::<PairingProofV3>(&headers, &body) else {
        return refused(PairingV3ErrorCode::PairingProofInvalid);
    };
    let remote_address = peer.ip().to_string();
    respond(
        state
            .service
            .handle_proof(&proof, &caller, Some(&remote_address))
            .await,
    )
}

async fn commit(
    State(state): State<RoutingState>,
    AppInstanceId(caller): AppInstanceId,
    extensions: Extensions,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(commit) = receive_json::<PairingCommitV3>(&headers, &body) else {
        return refused(PairingV3ErrorCode::PairingProofInvalid);
    };
    let client_sync_info = headers
        .get(sync_info_header::HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|encoded| encoded.len() <= MAX_SYNC_INFO_HEADER_BYTES)
        .and_then(|encoded| match sync_info_header::decode(encoded) {
            Ok(info) => Some(info),
            Err(e) => {
                tracing::warn!("Failed to parse {} header: {e:?}", sync_info_header::HEADER);
                None
            }
        });
    if state.sync_routing.as_ref().is_some_and(|sync_routing| {
        sync_routing.is_self_pairing_peer(&caller, client_sync_info.as_ref())
    }) {
        tracing::warn!("Rejecting pairing v3 commit from same-machine peer {caller}");
        let _ = state
            .service
            .handle_cancel(
                &PairingCancelV3 {
                    session_id: commit.session_id.clone(),
                },
                &caller,
            )
            .await;
        return refused(PairingV3ErrorCode::PairingIdentityInvalid);
    }
    let result = state.service.handle_commit(&commit, &caller).await;
    match result {
        Ok(ack) => {
            tracing::info!("pairing v3 commit accepted, trusting {caller}");
            let response = success_json(ack);
            if let Some(sync_routing) = state.sync_routing.clone() {
                let remote_address = extensions
                    .get::<ConnectInfo<SocketAddr>>()
                    .map(|peer| peer.0.ip().to_string());
                // Write the commit ACK body before triggering `trust_peer_from_pairing` so the
                // initiator receives the receipt before our new `SyncHandler` fires its immediate
                // verification heartbeat. Still register on Drop if the response write fails so an
                // idempotent commit retry still converges (Kotlin `#5385`).
                let (parts, body) = response.into_parts();
                let wrapped = AfterResponseBody::new(body, move || {
                    sync_routing.trust_peer_from_pairing(
                        &caller,
                        remote_address.as_deref(),
                        client_sync_info,
                        remote_address.as_deref(),
                    );
                });
                Response::from_parts(parts, Body::new(wrapped))
            } else {
                response
            }
        }
        Err(code) => refused(code),
    }
}

async fn cancel(
    State(state): State<RoutingState>,
    AppInstanceId(caller): AppInstanceId,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(cancel) = receive_json::<PairingCancelV3>(&headers, &body) else {
        return refused(PairingV3ErrorCode::PairingSessionNotFound);
    };
    match state.service.handle_cancel(&cancel, &caller).await {
        Ok(()) => success_response(),
        Err(code) => refused(code),
    }
}

fn respond<T: Serialize>(result: Result<T, PairingV3ErrorCode>) -> Response {
    match result {
        Ok(value) => success_json(value),
        Err(code) => refused(code),
    }
}

fn refused(code: PairingV3ErrorCode) -> Response {
    fail_response(to_standard_error_code(code))
}

/// Wraps a response [`Body`] so `on_finish` runs once after all response frames have been drained
/// (or on [`Drop`] if the stream ends early due to a transport error), keeping the exact
/// `size_hint` intact so HTTP/1.1 `Content-Length` is preserved.
struct AfterResponseBody {
    inner: Body,
    on_finish: Option<Box<dyn FnOnce() + Send + 'static>>,
}

impl AfterResponseBody {
    fn new(inner: Body, on_finish: impl FnOnce() + Send + 'static) -> Self {
        Self {
            inner,
            on_finish: Some(Box::new(on_finish)),
        }
    }

    fn fire(&mut self) {
        if let Some(cb) = self.on_finish.take() {
            cb();
        }
    }
}

impl HttpBody for AfterResponseBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let poll = Pin::new(&mut self.inner).poll_frame(cx);
        if matches!(poll, Poll::Ready(None)) {
            self.fire();
        }
        poll
    }

    fn is_end_stream(&self) -> bool {
        self.on_finish.is_none() && self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for AfterResponseBody {
    fn drop(&mut self) {
        self.fire();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use http_body_util::BodyExt;

    use super::*;

    #[tokio::test]
    async fn after_response_body_fires_after_payload_frame_is_read() {
        let fired = Arc::new(AtomicBool::new(false));
        let fired_cb = fired.clone();
        let mut body = AfterResponseBody::new(Body::from("{\"ok\":true}"), move || {
            fired_cb.store(true, Ordering::SeqCst);
        });

        assert!(!body.is_end_stream());
        assert_eq!(body.size_hint().exact(), Some(11));

        let frame = body.frame().await.expect("expected data frame").unwrap();
        assert_eq!(
            frame.into_data().unwrap(),
            Bytes::from_static(b"{\"ok\":true}")
        );
        assert!(
            !fired.load(Ordering::SeqCst),
            "callback must not fire before the payload frame has been handed to the transport"
        );

        assert!(body.frame().await.is_none());
        assert!(
            fired.load(Ordering::SeqCst),
            "callback must fire once body draining completes"
        );
    }

    #[test]
    fn after_response_body_fires_once_on_early_drop() {
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count_cb = count.clone();
        {
            let _body = AfterResponseBody::new(Body::from("ack"), move || {
                count_cb.fetch_add(1, Ordering::SeqCst);
            });
            assert_eq!(count.load(Ordering::SeqCst), 0);
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }
}
