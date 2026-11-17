//! WebSocket sends wait for their reply on the session that sent them: a paste for its
//! acknowledgement, a request for its response.

use std::collections::HashMap;
use std::time::Duration;

use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::net::ws::{WsEnvelopeHeader, capability, message_type};
use crosspaste_core::paste::PasteData;
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::app_info_factory::PAIRING_VERSION;
use crate::net::client_api::{ClientApiError, ClientApiResult};

use super::frames::{EnvelopeWriter, PayloadMode, Socket};
use super::{WsSessionManager, authentication::WsAuthenticationContext};

const ACK_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const OUTGOING_CAPACITY: usize = 8;

#[derive(Clone, Copy, Default)]
pub(super) struct SessionCapabilities {
    pub(super) chunks: bool,
    paste_ack: bool,
}

impl SessionCapabilities {
    pub(super) fn new(pairing_version: Option<i32>, capabilities: &[String]) -> Self {
        Self {
            chunks: pairing_version.is_some_and(|version| version >= PAIRING_VERSION),
            paste_ack: capabilities
                .iter()
                .any(|capability| capability == capability::PASTE_PUSH_ACK),
        }
    }
}

pub(super) struct OutgoingPaste {
    pub(super) header: WsEnvelopeHeader,
    pub(super) payload: Vec<u8>,
    mode: PayloadMode,
    /// The message type that completes a correlated send. Any other reply fails it.
    reply: &'static str,
    /// The reply's payload, or empty once an uncorrelated message is written.
    pub(super) response: oneshot::Sender<ClientApiResult<Vec<u8>>>,
}

impl WsSessionManager {
    pub async fn send_paste(
        &self,
        peer: &str,
        paste: &PasteData,
        seen: Vec<String>,
        encrypt: bool,
        is_extension: bool,
    ) -> ClientApiResult<()> {
        self.send_paste_with_timeout(peer, paste, seen, encrypt, is_extension, ACK_TIMEOUT)
            .await
    }

    pub(super) async fn send_paste_with_timeout(
        &self,
        peer: &str,
        paste: &PasteData,
        seen: Vec<String>,
        encrypt: bool,
        is_extension: bool,
        deadline: Duration,
    ) -> ClientApiResult<()> {
        let unavailable = || ClientApiError::ConnectionRefused;
        let session = self.session(peer).ok_or_else(unavailable)?;
        let mut header = WsEnvelopeHeader::new(message_type::PASTE_PUSH);
        header.encrypted = encrypt;
        header.relay_seen = (!seen.is_empty()).then_some(seen);
        if session.capabilities.paste_ack {
            header.request_id = Some(uuid::Uuid::new_v4().to_string());
        }
        let mode = if session.capabilities.chunks {
            PayloadMode::Chunked
        } else if is_extension {
            // The browser supports large outgoing frames from us without negotiating chunks.
            // Tungstenite's frame and message limits apply only to incoming frames.
            PayloadMode::ExtensionSingleFrame
        } else {
            PayloadMode::SingleFrame
        };
        let (response, received) = oneshot::channel();
        timeout(deadline, async {
            // Acquire a bounded queue slot before allocating the serialized paste.
            let slot = session
                .outgoing
                .reserve()
                .await
                .map_err(|_| unavailable())?;
            let payload = serde_json::to_vec(paste).map_err(|_| ClientApiError::UnknownError)?;
            // AES-CBC prepends a 16-byte IV and pads to the next complete block.
            let wire_size = if encrypt {
                (payload.len() / 16 + 2) * 16
            } else {
                payload.len()
            };
            if wire_size > mode.limit() {
                return Err(ClientApiError::with_code(
                    Code::SYNC_PASTE_ERROR,
                    "Paste exceeds the peer's WebSocket payload limit",
                ));
            }
            slot.send(OutgoingPaste {
                header,
                payload,
                mode,
                reply: message_type::PASTE_PUSH_ACK,
                response,
            });
            received.await.map_err(|_| unavailable())?.map(drop)
        })
        .await
        .map_err(|_| ClientApiError::RequestTimeout)?
    }

    /// Kotlin `wsSessionManager.request`: a correlated message whose answer is a `reply`
    /// message, returned as its payload. An `error` answer fails with the peer's detail.
    pub(crate) async fn request(
        &self,
        peer: &str,
        kind: &str,
        payload: Vec<u8>,
        reply: &'static str,
        deadline: Duration,
    ) -> ClientApiResult<Vec<u8>> {
        let unavailable = || ClientApiError::ConnectionRefused;
        let session = self.session(peer).ok_or_else(unavailable)?;
        let mut header = WsEnvelopeHeader::new(kind);
        header.request_id = Some(uuid::Uuid::new_v4().to_string());
        let (response, received) = oneshot::channel();
        timeout(deadline, async {
            let slot = session
                .outgoing
                .reserve()
                .await
                .map_err(|_| unavailable())?;
            slot.send(OutgoingPaste {
                header,
                payload,
                mode: PayloadMode::SingleFrame,
                reply,
                response,
            });
            received.await.map_err(|_| unavailable())?
        })
        .await
        .map_err(|_| ClientApiError::RequestTimeout)?
    }
}

impl WsSessionManager {
    /// Kotlin `wsSessionManager.send(peer, WsEnvelope(type = kind))` for an empty control
    /// message such as `notify_exit`. True once the message was written to the peer's
    /// current session; false when there is none or it did not go out within `deadline`.
    pub async fn send_control(&self, peer: &str, kind: &str, deadline: Duration) -> bool {
        let Some(session) = self.session(peer) else {
            return false;
        };
        let (response, received) = oneshot::channel();
        let sent = timeout(deadline, async {
            let slot = session.outgoing.reserve().await.ok()?;
            slot.send(OutgoingPaste {
                header: WsEnvelopeHeader::new(kind),
                payload: Vec::new(),
                mode: PayloadMode::SingleFrame,
                reply: "",
                response,
            });
            received.await.ok()
        })
        .await;
        matches!(sent, Ok(Some(Ok(_))))
    }
}

type Reply = oneshot::Sender<ClientApiResult<Vec<u8>>>;

#[derive(Default)]
pub(super) struct PendingRequests(HashMap<String, (&'static str, Reply)>);

impl PendingRequests {
    pub(super) async fn prepare(
        &mut self,
        auth: &mut WsAuthenticationContext,
        mut command: OutgoingPaste,
    ) -> super::Result<Option<SendingPaste>> {
        if command.response.is_closed() {
            return Ok(None);
        }
        self.0.retain(|_, (_, response)| !response.is_closed());
        // Only correlated sends wait here; an uncorrelated notice completes once written.
        if command.header.request_id.is_some() && self.0.len() >= OUTGOING_CAPACITY {
            let _ = command.response.send(Err(ClientApiError::with_code(
                Code::SYNC_PASTE_ERROR,
                "Too many pending WebSocket deliveries",
            )));
            return Ok(None);
        }
        if command.header.encrypted {
            let processor = auth.shared_processor();
            command.payload =
                tokio::task::spawn_blocking(move || processor.encrypt(&command.payload))
                    .await
                    .map_err(|_| super::WsError::Policy("WebSocket encryption failed"))?;
        }
        let request_id = command.header.request_id.clone();
        if !auth.sign(&mut command.header, &command.payload) {
            return Err(super::WsError::Policy("WebSocket sequence exhausted"));
        }
        let writer = EnvelopeWriter::new(command.header, command.payload, command.mode)?;
        // Track before writing the last frame. A full-duplex peer can answer as soon
        // as the transport accepts it.
        let response = if let Some(id) = request_id {
            self.0.insert(id, (command.reply, command.response));
            None
        } else {
            Some(command.response)
        };
        Ok(Some(SendingPaste { writer, response }))
    }

    pub(super) fn sent(&mut self, batch: SendingPaste) {
        if let Some(response) = batch.response {
            let _ = response.send(Ok(Vec::new()));
        }
    }

    pub(super) fn complete(&mut self, header: WsEnvelopeHeader, payload: Vec<u8>) {
        if let Some((reply, response)) = header.request_id.and_then(|id| self.0.remove(&id)) {
            let result = if header.kind == reply {
                Ok(payload)
            } else {
                let detail = String::from_utf8_lossy(&payload);
                Err(ClientApiError::with_code(
                    Code::SYNC_PASTE_REJECTED_BY_PEER,
                    detail.into_owned(),
                ))
            };
            let _ = response.send(result);
        }
    }
}

pub(super) struct SendingPaste {
    writer: EnvelopeWriter,
    response: Option<Reply>,
}

impl SendingPaste {
    pub(super) async fn send_next(&mut self, socket: &mut impl Socket) -> super::Result<bool> {
        self.writer.send_next(socket).await
    }
}
