//! Tracks pending handshakes and the current authenticated connection per peer.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};

use crate::pairing::lock;

use super::delivery::{OutgoingPaste, SessionCapabilities};

pub struct WsSessionManager {
    state: Mutex<State>,
    finished: Notify,
    changes: broadcast::Sender<SessionChange>,
    probe_tx: watch::Sender<u64>,
    notices: mpsc::Sender<PeerNotice>,
    notice_receiver: Mutex<Option<mpsc::Receiver<PeerNotice>>>,
}

/// A device lifecycle message an authenticated peer sent over its session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerNotice {
    /// `notify_exit`: the peer is going offline.
    Exit(String),
    /// `notify_remove`: the peer removed this device.
    Remove(String),
}

/// Notices are rare; a peer flooding them only loses its own.
const NOTICE_CAPACITY: usize = 64;

#[derive(Clone)]
pub enum SessionChange {
    Opened(String),
    Closed(String),
}

impl Default for WsSessionManager {
    fn default() -> Self {
        let (notices, notice_receiver) = mpsc::channel(NOTICE_CAPACITY);
        let (probe_tx, _) = watch::channel(0u64);
        Self {
            state: Mutex::default(),
            finished: Notify::new(),
            changes: broadcast::channel(128).0,
            probe_tx,
            notices,
            notice_receiver: Mutex::new(Some(notice_receiver)),
        }
    }
}

#[derive(Clone)]
pub(super) struct Session {
    id: u64,
    pub(super) capabilities: SessionCapabilities,
    pub(super) outgoing: mpsc::Sender<OutgoingPaste>,
}

#[derive(Default)]
struct State {
    stopped: bool,
    paused: bool,
    next_id: u64,
    connections: HashMap<u64, Option<oneshot::Sender<()>>>,
    outbound: HashMap<String, u64>,
    current: HashMap<String, Session>,
}

impl WsSessionManager {
    /// Whether new handshakes and session registrations are currently accepted.
    pub fn is_accepting_sessions(&self) -> bool {
        let state = lock(&self.state);
        !state.stopped && !state.paused
    }

    /// Whether the session manager is currently paused (as opposed to permanently stopped).
    pub fn is_paused(&self) -> bool {
        let state = lock(&self.state);
        state.paused && !state.stopped
    }

    pub(super) fn reserve(
        self: &Arc<Self>,
        peer: String,
        outbound: bool,
    ) -> Option<(Connection, oneshot::Receiver<()>)> {
        let mut state = lock(&self.state);
        if state.stopped
            || state.paused
            || (outbound
                && (state.outbound.contains_key(&peer) || state.current.contains_key(&peer)))
        {
            return None;
        }
        let id = state.next_id;
        state.next_id += 1;
        let (stop, stopped) = oneshot::channel();
        state.connections.insert(id, Some(stop));
        if outbound {
            state.outbound.insert(peer.clone(), id);
        }
        Some((
            Connection {
                sessions: self.clone(),
                peer,
                id,
            },
            stopped,
        ))
    }

    /// Stops accepting new sessions or handshakes, cancels all in-flight dials/handshakes,
    /// and closes all active sessions until [`Self::resume`] is called (Kotlin `#5346`).
    pub async fn pause(&self) {
        {
            let mut state = lock(&self.state);
            state.paused = true;
            for stop in state.connections.values_mut().filter_map(Option::take) {
                let _ = stop.send(());
            }
        }
        loop {
            let finished = self.finished.notified();
            if lock(&self.state).connections.is_empty() {
                return;
            }
            finished.await;
        }
    }

    /// Re-enables accepting WebSocket handshakes and session registrations after [`Self::pause`].
    pub fn resume(&self) {
        let mut state = lock(&self.state);
        if !state.stopped {
            state.paused = false;
        }
    }

    pub async fn stop(&self) {
        {
            let mut state = lock(&self.state);
            state.stopped = true;
            for stop in state.connections.values_mut().filter_map(Option::take) {
                let _ = stop.send(());
            }
        }
        loop {
            let finished = self.finished.notified();
            if lock(&self.state).connections.is_empty() {
                return;
            }
            finished.await;
        }
    }

    pub fn is_connected(&self, peer: &str) -> bool {
        lock(&self.state).current.contains_key(peer)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SessionChange> {
        self.changes.subscribe()
    }

    /// Triggers an immediate keepalive ping on every active WebSocket session (used after
    /// system wake so half-open sockets fail promptly and reconnect without dropping live ones).
    pub fn probe_all(&self) {
        self.probe_tx.send_modify(|seq| *seq = seq.wrapping_add(1));
    }

    pub(super) fn subscribe_probe(&self) -> watch::Receiver<u64> {
        self.probe_tx.subscribe()
    }

    /// The peers' lifecycle notices. Only the first caller (the sync manager) gets them.
    pub fn take_notices(&self) -> Option<mpsc::Receiver<PeerNotice>> {
        lock(&self.notice_receiver).take()
    }

    pub(super) fn notice(&self, notice: PeerNotice) {
        if let Err(error) = self.notices.try_send(notice) {
            tracing::warn!(%error, "Dropped a WebSocket lifecycle notice");
        }
    }

    pub(super) fn session(&self, peer: &str) -> Option<Session> {
        lock(&self.state).current.get(peer).cloned()
    }

    pub fn close_peer(&self, peer: &str) {
        let mut state = lock(&self.state);
        let current = state.current.remove(peer);
        let ids = [
            current.as_ref().map(|session| session.id),
            state.outbound.get(peer).copied(),
        ];
        for id in ids.into_iter().flatten() {
            if let Some(stop) = state.connections.get_mut(&id).and_then(Option::take) {
                let _ = stop.send(());
            }
        }
        if current.is_some() {
            let _ = self.changes.send(SessionChange::Closed(peer.to_owned()));
        }
    }

    #[cfg(test)]
    pub(super) fn connection_counts(&self) -> (usize, usize) {
        let state = lock(&self.state);
        (state.connections.len(), state.outbound.len())
    }
}

pub(super) struct Connection {
    sessions: Arc<WsSessionManager>,
    peer: String,
    id: u64,
}

impl Connection {
    pub(super) fn register(
        &self,
        capabilities: SessionCapabilities,
        outgoing: mpsc::Sender<OutgoingPaste>,
        replace_existing: bool,
    ) -> bool {
        let mut state = lock(&self.sessions.state);
        if state.stopped
            || state.paused
            || !state.connections.get(&self.id).is_some_and(Option::is_some)
            || (!replace_existing && state.current.contains_key(&self.peer))
        {
            return false;
        }
        let session = Session {
            id: self.id,
            capabilities,
            outgoing,
        };
        if let Some(old) = state.current.insert(self.peer.clone(), session)
            && let Some(stop) = state.connections.get_mut(&old.id).and_then(Option::take)
        {
            let _ = stop.send(());
        }
        let _ = self
            .sessions
            .changes
            .send(SessionChange::Opened(self.peer.clone()));
        true
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut state = lock(&self.sessions.state);
        if state
            .current
            .get(&self.peer)
            .is_some_and(|session| session.id == self.id)
        {
            state.current.remove(&self.peer);
            let _ = self
                .sessions
                .changes
                .send(SessionChange::Closed(self.peer.clone()));
        }
        if state.outbound.get(&self.peer) == Some(&self.id) {
            state.outbound.remove(&self.peer);
        }
        state.connections.remove(&self.id);
        self.sessions.finished.notify_waiters();
    }
}
