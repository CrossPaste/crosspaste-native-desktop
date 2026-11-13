//! Tracks pending handshakes and the current authenticated connection per peer.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::{Notify, oneshot};

use crate::pairing::lock;

#[derive(Default)]
pub struct WsSessionManager {
    state: Mutex<State>,
    finished: Notify,
}

#[derive(Default)]
struct State {
    stopped: bool,
    next_id: u64,
    connections: HashMap<u64, Option<oneshot::Sender<()>>>,
    outbound: HashMap<String, u64>,
    current: HashMap<String, u64>,
}

impl WsSessionManager {
    pub(super) fn reserve(
        self: &Arc<Self>,
        peer: String,
        outbound: bool,
    ) -> Option<(Connection, oneshot::Receiver<()>)> {
        let mut state = lock(&self.state);
        if state.stopped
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

    #[cfg(test)]
    pub(super) fn is_connected(&self, peer: &str) -> bool {
        lock(&self.state).current.contains_key(peer)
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
    pub(super) fn register(&self) -> bool {
        let mut state = lock(&self.sessions.state);
        if state.stopped {
            return false;
        }
        if let Some(old) = state.current.insert(self.peer.clone(), self.id)
            && let Some(stop) = state.connections.get_mut(&old).and_then(Option::take)
        {
            let _ = stop.send(());
        }
        true
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut state = lock(&self.sessions.state);
        if state.current.get(&self.peer) == Some(&self.id) {
            state.current.remove(&self.peer);
        }
        if state.outbound.get(&self.peer) == Some(&self.id) {
            state.outbound.remove(&self.peer);
        }
        state.connections.remove(&self.id);
        self.sessions.finished.notify_waiters();
    }
}
