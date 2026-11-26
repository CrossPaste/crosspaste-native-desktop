//! Axum HTTP transport for CrossPaste MCP Server:
//! - Streamable HTTP on `/mcp` (`POST`, `GET`, `DELETE`) with `Mcp-Session-Id`
//! - Legacy HTTP+SSE on `/` (`GET /` SSE stream + `POST /?sessionId=<id>`) matching Kotlin Ktor
//!   `mcp { server }`, plus `/sse` + `/message?sessionId=<id>` aliases for older clients
//! - DNS-rebinding protection (`Origin` and `Host` loopback checks, matching `McpHttpTransportTest.kt`)

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use axum::Router;
use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::header::{ACCEPT, CACHE_CONTROL, CONNECTION, CONTENT_TYPE, HOST, ORIGIN};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::Stream;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::HTTP_PATH;
use super::protocol::{
    ERR_INVALID_REQUEST, ERR_PARSE, JsonRpcRequest, JsonRpcResponse, McpDispatcher,
};

const MCP_SESSION_ID_HEADER: &str = "Mcp-Session-Id";

#[derive(Clone)]
pub(crate) struct TransportState {
    dispatcher: Arc<McpDispatcher>,
    streamable_sessions: Arc<Mutex<HashSet<String>>>,
    sse_sessions: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<String>>>>,
    streamable_streams: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<String>>>>,
}

impl TransportState {
    pub(crate) fn new(dispatcher: Arc<McpDispatcher>) -> Self {
        Self {
            dispatcher,
            streamable_sessions: Arc::new(Mutex::new(HashSet::new())),
            sse_sessions: Arc::new(Mutex::new(HashMap::new())),
            streamable_streams: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Closes all active SSE streams immediately by dropping every channel sender.
    pub(crate) fn close_all_streams(&self) {
        self.sse_sessions.lock().unwrap().clear();
        self.streamable_streams.lock().unwrap().clear();
        self.streamable_sessions.lock().unwrap().clear();
    }
}

pub(crate) fn mcp_router(state: TransportState) -> Router {
    Router::new()
        .route(
            HTTP_PATH,
            post(handle_streamable_post)
                .get(handle_streamable_get)
                .delete(handle_streamable_delete),
        )
        // Legacy Ktor `mcp { server }` mounts SSE on `GET /` and messages on `POST /?sessionId=...`
        .route("/", get(handle_legacy_sse_root).post(handle_legacy_post))
        // Common legacy SSE aliases for clients configured with `/sse`
        .route("/sse", get(handle_legacy_sse_alias))
        .route("/message", post(handle_legacy_post))
        .layer(middleware::from_fn(validate_loopback_origin_and_host))
        .with_state(state)
}

/// Rejects cross-origin browser requests and non-loopback `Host` headers to prevent DNS rebinding
/// against the local unauthenticated MCP server (matching Kotlin MCP SDK's origin validation).
async fn validate_loopback_origin_and_host(request: Request, next: Next) -> Response {
    if let Some(origin) = request.headers().get(ORIGIN) {
        let valid = origin.to_str().ok().is_some_and(is_loopback_origin);
        if !valid {
            return (StatusCode::FORBIDDEN, "Invalid Origin header").into_response();
        }
    }
    if let Some(host) = request.headers().get(HOST) {
        let valid = host.to_str().ok().is_some_and(is_loopback_host);
        if !valid {
            return (StatusCode::FORBIDDEN, "Invalid Host header").into_response();
        }
    }
    next.run(request).await
}

fn is_loopback_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    if trimmed.eq_ignore_ascii_case("null") {
        return false;
    }
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"));
    let Some(rest) = rest else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    is_loopback_host(authority)
}

fn is_loopback_host(authority: &str) -> bool {
    let authority = authority.trim();
    if authority.is_empty() {
        return false;
    }
    if let Some(rest) = authority.strip_prefix("[::1]") {
        return rest.is_empty()
            || rest
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(port) = port
        && (port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()))
    {
        return false;
    }
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1"
}

// MARK: - Streamable HTTP (`/mcp`)

async fn handle_streamable_post(
    State(state): State<TransportState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let parsed: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(e) => {
            let err = JsonRpcResponse::err(None, ERR_PARSE, format!("Parse error: {e}"));
            return json_response(StatusCode::BAD_REQUEST, &err, None);
        }
    };

    let incoming_session_id = headers
        .get(MCP_SESSION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let (requests, is_batch) = match parsed {
        Value::Array(arr) => {
            if arr.is_empty() {
                let err = JsonRpcResponse::err(None, ERR_INVALID_REQUEST, "Empty JSON-RPC batch.");
                return json_response(StatusCode::BAD_REQUEST, &err, None);
            }
            (arr, true)
        }
        Value::Object(_) => (vec![parsed], false),
        _ => {
            let err = JsonRpcResponse::err(None, ERR_INVALID_REQUEST, "Expected JSON-RPC object.");
            return json_response(StatusCode::BAD_REQUEST, &err, None);
        }
    };

    let mut parsed_requests = Vec::with_capacity(requests.len());
    for item in requests {
        match serde_json::from_value::<JsonRpcRequest>(item) {
            Ok(req) => parsed_requests.push(req),
            Err(e) => {
                let err = JsonRpcResponse::err(
                    None,
                    ERR_INVALID_REQUEST,
                    format!("Invalid JSON-RPC request: {e}"),
                );
                return json_response(StatusCode::BAD_REQUEST, &err, None);
            }
        }
    }

    let is_initialize = parsed_requests.iter().any(|r| r.method == "initialize");

    let session_id = if is_initialize {
        let new_id = Uuid::new_v4().to_string();
        state
            .streamable_sessions
            .lock()
            .unwrap()
            .insert(new_id.clone());
        Some(new_id)
    } else if let Some(ref sid) = incoming_session_id {
        let exists = state.streamable_sessions.lock().unwrap().contains(sid);
        if !exists {
            return (StatusCode::NOT_FOUND, "Session not found").into_response();
        }
        Some(sid.clone())
    } else {
        None
    };

    let mut responses = Vec::new();
    for req in parsed_requests {
        if let Some(resp) = state.dispatcher.handle(req).await {
            responses.push(resp);
        }
    }

    if responses.is_empty() {
        let mut resp = StatusCode::ACCEPTED.into_response();
        if let Some(sid) = session_id
            && let Ok(val) = HeaderValue::from_str(&sid)
        {
            resp.headers_mut()
                .insert(HeaderName::from_static("mcp-session-id"), val);
        }
        return resp;
    }

    let wants_sse_only = headers
        .get(ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| {
            accept.contains("text/event-stream") && !accept.contains("application/json")
        });

    let payload = if is_batch {
        serde_json::to_string(&responses).unwrap_or_else(|_| "[]".to_owned())
    } else {
        serde_json::to_string(&responses[0]).unwrap_or_else(|_| "{}".to_owned())
    };

    if wants_sse_only {
        let sse_body = format!("event: message\ndata: {payload}\n\n");
        let mut builder = Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "text/event-stream")
            .header(CACHE_CONTROL, "no-cache");
        if let Some(sid) = session_id {
            builder = builder.header(MCP_SESSION_ID_HEADER, sid);
        }
        return builder
            .body(Body::from(sse_body))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/json");
    if let Some(sid) = session_id {
        builder = builder.header(MCP_SESSION_ID_HEADER, sid);
    }
    builder
        .body(Body::from(payload))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn handle_streamable_get(
    State(state): State<TransportState>,
    headers: HeaderMap,
) -> Response {
    let accepts_sse = headers
        .get(ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.contains("text/event-stream"));
    if !accepts_sse {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }

    if let Some(sid) = headers
        .get(MCP_SESSION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !state.streamable_sessions.lock().unwrap().contains(sid)
    {
        return (StatusCode::NOT_FOUND, "Session not found").into_response();
    }

    let stream_id = Uuid::new_v4().to_string();
    let (tx, rx) = mpsc::unbounded_channel::<String>();
    state
        .streamable_streams
        .lock()
        .unwrap()
        .insert(stream_id.clone(), tx);
    let stream = SseChannelStream {
        rx,
        cleanup: Some(SessionCleanup {
            session_id: stream_id,
            sessions: state.streamable_streams.clone(),
        }),
    };
    sse_stream_response(stream)
}

async fn handle_streamable_delete(
    State(state): State<TransportState>,
    headers: HeaderMap,
) -> Response {
    let Some(sid) = headers
        .get(MCP_SESSION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (StatusCode::BAD_REQUEST, "Missing Mcp-Session-Id header").into_response();
    };
    let removed = state.streamable_sessions.lock().unwrap().remove(sid);
    if removed {
        StatusCode::NO_CONTENT.into_response()
    } else {
        (StatusCode::NOT_FOUND, "Session not found").into_response()
    }
}

// MARK: - Legacy HTTP+SSE (`GET /` + `POST /?sessionId=...`, and `/sse` + `/message`)

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionQuery {
    session_id: Option<String>,
}

async fn handle_legacy_sse_root(State(state): State<TransportState>) -> Response {
    start_legacy_sse(state, "/")
}

async fn handle_legacy_sse_alias(State(state): State<TransportState>) -> Response {
    start_legacy_sse(state, "/message")
}

fn start_legacy_sse(state: TransportState, post_base: &str) -> Response {
    let session_id = Uuid::new_v4().to_string();
    let (tx, rx) = mpsc::unbounded_channel::<String>();
    let endpoint_event = format!("event: endpoint\ndata: {post_base}?sessionId={session_id}\n\n");
    let _ = tx.send(endpoint_event);
    state
        .sse_sessions
        .lock()
        .unwrap()
        .insert(session_id.clone(), tx);

    let sessions = state.sse_sessions.clone();
    let cleanup = Some(SessionCleanup {
        session_id,
        sessions,
    });
    let stream = SseChannelStream { rx, cleanup };
    sse_stream_response(stream)
}

async fn handle_legacy_post(
    State(state): State<TransportState>,
    Query(query): Query<SessionQuery>,
    body: String,
) -> Response {
    let Some(session_id) = query.session_id.filter(|s| !s.is_empty()) else {
        return (StatusCode::BAD_REQUEST, "Missing sessionId query parameter").into_response();
    };

    let sender = state.sse_sessions.lock().unwrap().get(&session_id).cloned();
    let Some(sender) = sender else {
        return (StatusCode::NOT_FOUND, "Session not found").into_response();
    };

    let req: JsonRpcRequest = match serde_json::from_str(&body) {
        Ok(r) => r,
        Err(e) => {
            let err = JsonRpcResponse::err(None, ERR_PARSE, format!("Parse error: {e}"));
            if let Ok(json) = serde_json::to_string(&err) {
                let _ = sender.send(format!("event: message\ndata: {json}\n\n"));
            }
            return (StatusCode::BAD_REQUEST, "Invalid JSON-RPC payload").into_response();
        }
    };

    if let Some(resp) = state.dispatcher.handle(req).await
        && let Ok(json) = serde_json::to_string(&resp)
    {
        let _ = sender.send(format!("event: message\ndata: {json}\n\n"));
    }

    (StatusCode::ACCEPTED, "Accepted").into_response()
}

fn json_response(status: StatusCode, body: &JsonRpcResponse, session_id: Option<&str>) -> Response {
    let payload = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_owned());
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json");
    if let Some(sid) = session_id {
        builder = builder.header(MCP_SESSION_ID_HEADER, sid);
    }
    builder
        .body(Body::from(payload))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn sse_stream_response(stream: SseChannelStream) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "text/event-stream")
        .header(CACHE_CONTROL, "no-cache")
        .header(CONNECTION, "keep-alive")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

struct SessionCleanup {
    session_id: String,
    sessions: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<String>>>>,
}

impl Drop for SessionCleanup {
    fn drop(&mut self) {
        self.sessions.lock().unwrap().remove(&self.session_id);
    }
}

struct SseChannelStream {
    rx: mpsc::UnboundedReceiver<String>,
    #[allow(dead_code)]
    cleanup: Option<SessionCleanup>,
}

impl Stream for SseChannelStream {
    type Item = Result<axum::body::Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(event)) => Poll::Ready(Some(Ok(axum::body::Bytes::from(event)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}
