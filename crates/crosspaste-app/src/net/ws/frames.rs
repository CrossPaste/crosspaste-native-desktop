//! The Kotlin wire envelope is a JSON text message followed by zero or more binary messages.

use std::future::Future;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use crosspaste_core::net::ws::{
    WS_MAX_FRAME_SIZE, WS_MAX_PAYLOAD_SIZE, WS_PAYLOAD_CHUNK_SIZE, WsEnvelopeHeader,
};
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, sleep_until, timeout};
use tokio_tungstenite::tungstenite::{self, protocol::CloseFrame as TungsteniteClose};

use super::{Result, WsError};

pub(super) const FRAME_LIMIT: usize = WS_MAX_FRAME_SIZE as usize;
pub(super) type ClientSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

/// Both transports use tungstenite, but axum exposes its own message types.
pub(super) trait Socket: Send {
    fn receive(&mut self) -> impl Future<Output = Result<Option<Message>>> + Send;
    fn send(&mut self, message: Message) -> impl Future<Output = Result<()>> + Send;
}

impl Socket for WebSocket {
    async fn receive(&mut self) -> Result<Option<Message>> {
        self.recv().await.transpose().map_err(|error| {
            match error.into_inner().downcast::<tungstenite::Error>() {
                Ok(error) => transport_error(*error),
                Err(error) => WsError::Transport(error),
            }
        })
    }

    async fn send(&mut self, message: Message) -> Result<()> {
        self.send(message)
            .await
            .map_err(|error| WsError::Transport(error.into_inner()))
    }
}

impl Socket for ClientSocket {
    async fn receive(&mut self) -> Result<Option<Message>> {
        use tungstenite::Message as Wire;
        while let Some(message) = self.next().await {
            let message = match message.map_err(transport_error)? {
                Wire::Text(text) => Message::Text(text.as_str().into()),
                Wire::Binary(bytes) => Message::Binary(bytes),
                Wire::Ping(bytes) => Message::Ping(bytes),
                Wire::Pong(bytes) => Message::Pong(bytes),
                Wire::Close(close) => Message::Close(close.map(|frame| CloseFrame {
                    code: frame.code.into(),
                    reason: frame.reason.as_str().into(),
                })),
                Wire::Frame(_) => continue,
            };
            return Ok(Some(message));
        }
        Ok(None)
    }

    async fn send(&mut self, message: Message) -> Result<()> {
        use tungstenite::Message as Wire;
        let message = match message {
            Message::Text(text) => Wire::Text(text.as_str().into()),
            Message::Binary(bytes) => Wire::Binary(bytes),
            Message::Ping(bytes) => Wire::Ping(bytes),
            Message::Pong(bytes) => Wire::Pong(bytes),
            Message::Close(close) => Wire::Close(close.map(|frame| TungsteniteClose {
                code: frame.code.into(),
                reason: frame.reason.as_str().into(),
            })),
        };
        SinkExt::send(self, message).await.map_err(transport_error)
    }
}

fn transport_error(error: tungstenite::Error) -> WsError {
    match error {
        tungstenite::Error::Capacity(_) => WsError::TooLarge,
        error => WsError::Transport(Box::new(error)),
    }
}

pub(super) const PING_INTERVAL: Duration = Duration::from_secs(30);
pub(super) const PONG_TIMEOUT: Duration = Duration::from_secs(10);

/// Drive transport ping/pong between frames, including while reading a chunked
/// envelope. Browsers answer at the protocol layer without invoking application code.
pub(super) struct KeepAlive<'a, S> {
    socket: &'a mut S,
    deadline: Instant,
    ping: Option<Bytes>,
}

impl<'a, S: Socket> KeepAlive<'a, S> {
    pub(super) fn new(socket: &'a mut S) -> Self {
        Self {
            socket,
            deadline: Instant::now() + PING_INTERVAL,
            ping: None,
        }
    }
}

impl<S: Socket> Socket for KeepAlive<'_, S> {
    async fn receive(&mut self) -> Result<Option<Message>> {
        loop {
            tokio::select! {
                biased;
                _ = sleep_until(self.deadline) => {
                    if self.ping.is_some() {
                        return Err(WsError::KeepAliveTimeout);
                    }
                    let ping = Bytes::from(crosspaste_crypto::random_bytes(8));
                    self.deadline = Instant::now() + PONG_TIMEOUT;
                    self.send(Message::Ping(ping.clone())).await?;
                    self.ping = Some(ping);
                }
                message = self.socket.receive() => match message? {
                    Some(Message::Pong(pong)) => {
                        if self.ping.as_ref() == Some(&pong) {
                            self.ping = None;
                            self.deadline = Instant::now() + PING_INTERVAL;
                        }
                    }
                    message => return Ok(message),
                },
            }
        }
    }

    async fn send(&mut self, message: Message) -> Result<()> {
        timeout(PONG_TIMEOUT, self.socket.send(message))
            .await
            .map_err(|_| WsError::KeepAliveTimeout)?
    }
}

pub(super) async fn read_envelope(
    socket: &mut impl Socket,
    max_chunks: i32,
) -> Result<Option<(WsEnvelopeHeader, Vec<u8>)>> {
    let Some(message) = read_data(socket).await? else {
        return Ok(None);
    };
    let Message::Text(text) = message else {
        return Err(WsError::Malformed("expected a WebSocket text header"));
    };
    let header: WsEnvelopeHeader = serde_json::from_str(text.as_str())?;
    let mut payload = Vec::new();
    if !(1..=max_chunks).contains(&header.payload_chunk_count)
        || (!header.has_payload && header.payload_chunk_count != 1)
    {
        return Err(WsError::Malformed("invalid WebSocket chunk count"));
    }
    if header.has_payload {
        for _ in 0..header.payload_chunk_count {
            let Some(Message::Binary(bytes)) = read_data(socket).await? else {
                return Err(WsError::Malformed("expected a WebSocket binary chunk"));
            };
            if bytes.len() > FRAME_LIMIT
                || bytes.len() > WS_MAX_PAYLOAD_SIZE as usize - payload.len()
            {
                return Err(WsError::TooLarge);
            }
            payload.extend_from_slice(&bytes);
        }
    }
    Ok(Some((header, payload)))
}

async fn read_data(socket: &mut impl Socket) -> Result<Option<Message>> {
    loop {
        match socket.receive().await? {
            Some(Message::Ping(_) | Message::Pong(_)) => {
                // Tungstenite sends the automatic reply when read is polled again.
            }
            Some(Message::Close(_)) | None => return Ok(None),
            message => return Ok(message),
        }
    }
}

pub(super) async fn write_envelope(
    socket: &mut impl Socket,
    mut header: WsEnvelopeHeader,
    payload: Vec<u8>,
    peer_supports_chunks: bool,
) -> Result<()> {
    let limit = if peer_supports_chunks {
        WS_MAX_PAYLOAD_SIZE as usize
    } else {
        FRAME_LIMIT
    };
    if payload.len() > limit {
        return Err(WsError::TooLarge);
    }
    header.has_payload = !payload.is_empty();
    header.payload_chunk_count = payload
        .len()
        .div_ceil(WS_PAYLOAD_CHUNK_SIZE as usize)
        .max(1) as i32;
    let text = serde_json::to_string(&header)?;
    if text.len() > FRAME_LIMIT {
        return Err(WsError::TooLarge);
    }
    socket.send(Message::Text(text.into())).await?;
    let bytes = axum::body::Bytes::from(payload);
    for offset in (0..bytes.len()).step_by(WS_PAYLOAD_CHUNK_SIZE as usize) {
        let end = (offset + WS_PAYLOAD_CHUNK_SIZE as usize).min(bytes.len());
        socket
            .send(Message::Binary(bytes.slice(offset..end)))
            .await?;
    }
    Ok(())
}
