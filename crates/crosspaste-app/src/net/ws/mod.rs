//! Authenticated Kotlin WebSocket connections. Clipboard messages are dispatched in a later part.

mod authentication;
mod frames;
mod session_manager;

#[cfg(test)]
mod tests;

pub use session_manager::WsSessionManager;

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocketUpgrade, close_code};
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::{Engine, engine::general_purpose::STANDARD};
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::net::ws::{
    WS_MAX_PAYLOAD_CHUNK_COUNT, WsAuthChallenge, WsAuthProof, WsEnvelopeHeader, message_type,
};
use crosspaste_core::platform::Platform;
use crosspaste_crypto::{SecureMessageProcessor, random_bytes};
use serde::Deserialize;
use tokio::sync::oneshot;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::net::HostAndPort;
use crate::secure::SecureStore;

use authentication::{
    CLIENT_PROOF, SERVER_PROOF, VERSION, WsAuthenticationContext, handshake_payload,
};
use frames::{ClientSocket, FRAME_LIMIT, KeepAlive, Socket, read_envelope, write_envelope};
use session_manager::Connection;

const PATH: &str = "/ws/sync";
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(5);
const CLOSE_TIMEOUT: Duration = Duration::from_millis(250);

type Result<T> = std::result::Result<T, WsError>;

#[derive(Debug)]
enum WsError {
    Transport(axum::BoxError),
    Json(serde_json::Error),
    Malformed(&'static str),
    Policy(&'static str),
    TooLarge,
    Timeout,
    KeepAliveTimeout,
}

#[derive(Clone, Copy)]
enum Role {
    Initiator,
    Acceptor,
}

impl From<serde_json::Error> for WsError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl fmt::Display for WsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => error.fmt(f),
            Self::Json(error) => error.fmt(f),
            Self::Malformed(reason) | Self::Policy(reason) => f.write_str(reason),
            Self::TooLarge => f.write_str("WebSocket size limit exceeded"),
            Self::Timeout => f.write_str("WebSocket handshake or heartbeat timed out"),
            Self::KeepAliveTimeout => f.write_str("WebSocket transport keepalive timed out"),
        }
    }
}

#[derive(Clone)]
pub struct WsClientConnector {
    app: AppInfo,
    secure_store: Arc<SecureStore>,
    sessions: Arc<WsSessionManager>,
}

impl WsClientConnector {
    pub fn new(
        app: AppInfo,
        secure_store: Arc<SecureStore>,
        sessions: Arc<WsSessionManager>,
    ) -> Self {
        Self {
            app,
            secure_store,
            sessions,
        }
    }

    pub fn connect_after_heartbeat(&self, peer: &str, platform: &Platform, address: HostAndPort) {
        let local = &self.app.app_instance_id;
        let local_weight = platform_weight(crate::platform_utils::platform());
        let remote_weight = platform_weight(platform);
        if local_weight > remote_weight || (local_weight == remote_weight && local.as_str() < peer)
        {
            self.connect_in_background(peer, address);
        }
    }

    fn connect_in_background(&self, peer: &str, address: HostAndPort) {
        let Some((connection, mut stopped)) = self.sessions.reserve(peer.to_owned(), true) else {
            return;
        };
        let connector = self.clone();
        let peer = peer.to_owned();
        tokio::spawn(async move {
            let result = tokio::select! {
                _ = &mut stopped => return,
                result = timeout(AUTH_TIMEOUT, connector.open(&peer, &address)) => result,
            };
            match result {
                Ok(Ok((socket, processor))) => {
                    connector
                        .run(
                            socket,
                            &peer,
                            processor,
                            connection,
                            stopped,
                            Role::Initiator,
                        )
                        .await;
                }
                Ok(Err(error)) => tracing::debug!(%peer, %error, "WebSocket upgrade failed"),
                Err(_) => tracing::debug!(%peer, "WebSocket upgrade timed out"),
            }
        });
    }

    async fn open(
        &self,
        peer: &str,
        address: &HostAndPort,
    ) -> Result<(ClientSocket, Arc<SecureMessageProcessor>)> {
        let processor = self
            .secure_store
            .get_message_processor(peer)
            .map_err(|_| WsError::Policy("WebSocket peer is not paired"))?;
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("appInstanceId", &self.app.app_instance_id)
            .append_pair("targetAppInstanceId", peer)
            .append_pair("authVersion", VERSION)
            .finish();
        let config = WebSocketConfig::default()
            .max_message_size(Some(FRAME_LIMIT))
            .max_frame_size(Some(FRAME_LIMIT));
        let (socket, _) = tokio_tungstenite::connect_async_with_config(
            format!("ws://{address}{PATH}?{query}"),
            Some(config),
            true,
        )
        .await
        .map_err(|error| WsError::Transport(Box::new(error)))?;
        Ok((socket, processor))
    }

    async fn run(
        &self,
        mut socket: impl Socket,
        peer: &str,
        processor: Arc<SecureMessageProcessor>,
        connection: Connection,
        mut stopped: oneshot::Receiver<()>,
        role: Role,
    ) {
        let result = tokio::select! {
            _ = &mut stopped => Ok(()),
            result = self.authenticate_and_run(&mut socket, peer, processor, &connection, role) => result,
        };
        let (code, reason) = match result {
            Ok(()) => (close_code::NORMAL, "Connection closed"),
            Err(error) => {
                if matches!(error, WsError::Policy(_)) {
                    tracing::warn!(%peer, %error, "WebSocket authentication rejected");
                } else {
                    tracing::debug!(%peer, %error, "WebSocket closed with an error");
                }
                match error {
                    WsError::Policy(_) | WsError::Timeout => {
                        (close_code::POLICY, "Authentication or heartbeat failed")
                    }
                    WsError::TooLarge => (close_code::SIZE, "Size limit exceeded"),
                    WsError::KeepAliveTimeout => {
                        (close_code::AWAY, "Transport keepalive timed out")
                    }
                    _ => (close_code::PROTOCOL, "Invalid WebSocket message"),
                }
            }
        };
        close(&mut socket, code, reason).await;
    }

    async fn authenticate_and_run(
        &self,
        socket: &mut impl Socket,
        peer: &str,
        processor: Arc<SecureMessageProcessor>,
        connection: &Connection,
        role: Role,
    ) -> Result<()> {
        let session_id = timeout(AUTH_TIMEOUT, async {
            match role {
                Role::Acceptor => self.authenticate_client(socket, peer, &processor).await,
                Role::Initiator => self.authenticate_server(socket, peer, &processor).await,
            }
        })
        .await
        .map_err(|_| WsError::Timeout)??;
        if !connection.register() {
            return Ok(());
        }
        tracing::debug!(%peer, "Authenticated WebSocket connected");
        let mut auth = WsAuthenticationContext::new(
            session_id,
            self.app.app_instance_id.clone(),
            peer.to_owned(),
            processor,
        );
        // A browser client can still be verifying AUTH_ACK when we finish the
        // handshake. Like Kotlin's acceptor, let the client send the first heartbeat.
        if matches!(role, Role::Initiator) {
            let acknowledged = timeout(HEARTBEAT_TIMEOUT, async {
                send_heartbeat(socket, &mut auth, message_type::HEARTBEAT).await?;
                while let Some(ack) = handle_envelope(socket, &mut auth).await? {
                    if ack {
                        return Ok::<_, WsError>(true);
                    }
                }
                Ok(false)
            })
            .await
            .map_err(|_| WsError::Timeout)??;
            if !acknowledged {
                return Ok(());
            }
            tracing::debug!(%peer, "Authenticated WebSocket heartbeat acknowledged");
        }
        let mut socket = KeepAlive::new(socket);
        while handle_envelope(&mut socket, &mut auth).await?.is_some() {}
        Ok(())
    }

    async fn authenticate_client(
        &self,
        socket: &mut impl Socket,
        peer: &str,
        processor: &SecureMessageProcessor,
    ) -> Result<String> {
        let challenge = WsAuthChallenge {
            session_id: STANDARD.encode(random_bytes(16)),
            nonce: random_bytes(32),
            pairing_version: self.app.pairing_version,
            capabilities: Vec::new(),
        };
        self.answer_client_proof(socket, peer, processor, challenge)
            .await
    }

    async fn answer_client_proof(
        &self,
        socket: &mut impl Socket,
        peer: &str,
        processor: &SecureMessageProcessor,
        challenge: WsAuthChallenge,
    ) -> Result<String> {
        let local = &self.app.app_instance_id;
        write_auth(socket, message_type::AUTH_CHALLENGE, &challenge).await?;
        let proof: WsAuthProof = read_auth(socket, message_type::AUTH_PROOF).await?;
        let input = handshake_payload(CLIENT_PROOF, peer, local, &challenge);
        if !processor.verify_authentication(&input, &proof.authentication_code) {
            return Err(WsError::Policy("invalid WebSocket client proof"));
        }
        let input = handshake_payload(SERVER_PROOF, local, peer, &challenge);
        let ack = WsAuthProof {
            authentication_code: processor.authentication_code(&input).to_vec(),
            pairing_version: None,
            capabilities: Vec::new(),
        };
        write_auth(socket, message_type::AUTH_ACK, &ack).await?;
        Ok(challenge.session_id)
    }

    async fn authenticate_server(
        &self,
        socket: &mut impl Socket,
        peer: &str,
        processor: &SecureMessageProcessor,
    ) -> Result<String> {
        let local = &self.app.app_instance_id;
        let challenge: WsAuthChallenge = read_auth(socket, message_type::AUTH_CHALLENGE).await?;
        let input = handshake_payload(CLIENT_PROOF, local, peer, &challenge);
        let proof = WsAuthProof {
            authentication_code: processor.authentication_code(&input).to_vec(),
            pairing_version: self.app.pairing_version,
            capabilities: Vec::new(),
        };
        write_auth(socket, message_type::AUTH_PROOF, &proof).await?;
        let ack: WsAuthProof = read_auth(socket, message_type::AUTH_ACK).await?;
        let input = handshake_payload(SERVER_PROOF, peer, local, &challenge);
        if !processor.verify_authentication(&input, &ack.authentication_code) {
            return Err(WsError::Policy("invalid WebSocket server proof"));
        }
        Ok(challenge.session_id)
    }
}

fn platform_weight(platform: &Platform) -> u8 {
    if platform.is_extension() {
        2
    } else {
        u8::from(!platform.is_desktop())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WsQuery {
    app_instance_id: Option<String>,
    target_app_instance_id: Option<String>,
    auth_version: Option<String>,
}

pub fn ws_routing(connector: WsClientConnector) -> Router {
    Router::new()
        .route(PATH, get(upgrade))
        .with_state(connector)
}

async fn upgrade(
    State(connector): State<WsClientConnector>,
    Query(query): Query<WsQuery>,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade
        .max_frame_size(FRAME_LIMIT)
        .max_message_size(FRAME_LIMIT)
        .on_upgrade(move |mut socket| async move {
            let accepted = query.app_instance_id.and_then(|peer| {
                if query.target_app_instance_id.as_deref() != Some(&connector.app.app_instance_id)
                    || peer == connector.app.app_instance_id
                    || query.auth_version.as_deref() != Some(VERSION)
                {
                    return None;
                }
                let processor = connector.secure_store.get_message_processor(&peer).ok()?;
                let (connection, stopped) = connector.sessions.reserve(peer.clone(), false)?;
                Some((peer, processor, connection, stopped))
            });
            let Some((peer, processor, connection, stopped)) = accepted else {
                close(
                    &mut socket,
                    close_code::POLICY,
                    "Paired peer authentication required",
                )
                .await;
                return;
            };
            connector
                .run(
                    socket,
                    &peer,
                    processor,
                    connection,
                    stopped,
                    Role::Acceptor,
                )
                .await;
        })
        .into_response()
}

async fn read_auth<T: serde::de::DeserializeOwned>(
    socket: &mut impl Socket,
    kind: &str,
) -> Result<T> {
    let Some((header, payload)) = read_envelope(socket, 1).await? else {
        return Err(WsError::Policy("WebSocket closed during authentication"));
    };
    if header.kind != kind || header.encrypted || header.payload_chunk_count != 1 {
        return Err(WsError::Policy(
            "unexpected WebSocket authentication message",
        ));
    }
    Ok(serde_json::from_slice(&payload)?)
}

async fn write_auth(
    socket: &mut impl Socket,
    kind: &str,
    body: &impl serde::Serialize,
) -> Result<()> {
    write_envelope(
        socket,
        WsEnvelopeHeader::new(kind),
        serde_json::to_vec(body)?,
        false,
    )
    .await
}

async fn send_heartbeat(
    socket: &mut impl Socket,
    auth: &mut WsAuthenticationContext,
    kind: &str,
) -> Result<()> {
    let mut header = WsEnvelopeHeader::new(kind);
    if !auth.sign(&mut header, &[]) {
        return Err(WsError::Policy("WebSocket sequence exhausted"));
    }
    write_envelope(socket, header, Vec::new(), false).await
}

async fn handle_envelope(
    socket: &mut impl Socket,
    auth: &mut WsAuthenticationContext,
) -> Result<Option<bool>> {
    let Some((header, payload)) = read_envelope(socket, WS_MAX_PAYLOAD_CHUNK_COUNT).await? else {
        return Ok(None);
    };
    if !auth.verify(&header, &payload) {
        return Err(WsError::Policy("invalid WebSocket message authentication"));
    }
    if header.kind == message_type::HEARTBEAT {
        send_heartbeat(socket, auth, message_type::HEARTBEAT_ACK).await?;
    }
    Ok(Some(header.kind == message_type::HEARTBEAT_ACK))
}

async fn close(socket: &mut impl Socket, code: u16, reason: &'static str) {
    let _ = timeout(
        CLOSE_TIMEOUT,
        socket.send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        }))),
    )
    .await;
}
