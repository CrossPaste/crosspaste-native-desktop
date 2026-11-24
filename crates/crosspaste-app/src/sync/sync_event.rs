//! Ports of Kotlin `SyncEvent` and `ResolveCallback`: what a device's handler asks the
//! resolver to do.
//!
//! Discovery supplies candidate endpoints for existing peers. Active mDNS lookup and the v2
//! pairing events are pending.

use std::sync::Arc;

use crosspaste_storage::sync::SyncRuntimeInfo;
use std::net::IpAddr;
use tokio::sync::{oneshot, watch};

use crate::net::sync_api::VersionRelation;
use crate::sync::sync_polling_manager::SyncPollingManager;

#[derive(Debug)]
pub enum SyncEvent {
    /// Bring the device's connection up to date from its current state.
    Resolve {
        sync_runtime_info: SyncRuntimeInfo,
        callback: ResolveCallback,
    },
    /// The same, asked for explicitly (a user refresh, a reachability edge).
    ForceResolve {
        sync_runtime_info: SyncRuntimeInfo,
        callback: ResolveCallback,
    },
    UpdateAllowSend {
        sync_runtime_info: SyncRuntimeInfo,
        allow_send: bool,
    },
    UpdateAllowReceive {
        sync_runtime_info: SyncRuntimeInfo,
        allow_receive: bool,
    },
    UpdateNoteName {
        sync_runtime_info: SyncRuntimeInfo,
        note_name: String,
    },
    /// Tell the peer this device is going offline. `completion` is dropped when done.
    NotifyExit {
        sync_runtime_info: SyncRuntimeInfo,
        completion: oneshot::Sender<()>,
    },
    /// The peer said it is going offline.
    MarkExit { sync_runtime_info: SyncRuntimeInfo },
    /// Forget the device, telling it first.
    RemoveDevice { sync_runtime_info: SyncRuntimeInfo },
}

/// Discovery data used for probing. Other advertised metadata remains unverified.
#[derive(Debug)]
pub struct DiscoveryHint {
    pub peer: String,
    pub port: u16,
    pub addresses: Vec<IpAddr>,
}

impl SyncEvent {
    pub fn app_instance_id(&self) -> &str {
        &self.sync_runtime_info().app_instance_id
    }

    pub fn sync_runtime_info(&self) -> &SyncRuntimeInfo {
        match self {
            Self::Resolve {
                sync_runtime_info, ..
            }
            | Self::ForceResolve {
                sync_runtime_info, ..
            }
            | Self::UpdateAllowSend {
                sync_runtime_info, ..
            }
            | Self::UpdateAllowReceive {
                sync_runtime_info, ..
            }
            | Self::UpdateNoteName {
                sync_runtime_info, ..
            }
            | Self::NotifyExit {
                sync_runtime_info, ..
            }
            | Self::MarkExit { sync_runtime_info }
            | Self::RemoveDevice { sync_runtime_info } => sync_runtime_info,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Resolve { .. } => "Resolve",
            Self::ForceResolve { .. } => "ForceResolve",
            Self::UpdateAllowSend { .. } => "UpdateAllowSend",
            Self::UpdateAllowReceive { .. } => "UpdateAllowReceive",
            Self::UpdateNoteName { .. } => "UpdateNoteName",
            Self::NotifyExit { .. } => "NotifyExit",
            Self::MarkExit { .. } => "MarkExit",
            Self::RemoveDevice { .. } => "RemoveDevice",
        }
    }
}

/// How the resolver reports back to the handler that asked.
///
/// Kotlin's `onComplete` runs in the resolver's `finally`; here it is a oneshot sender that
/// carries the resulting `connect_state` when the resolver finishes a pass, or drops without
/// sending when the event is skipped (deleted device), fails with an error, or is cancelled.
#[derive(Debug)]
pub struct ResolveCallback {
    version_relation: Arc<watch::Sender<VersionRelation>>,
    /// Set for the polling callback only: a manual resolve never moves the backoff.
    poll_failure: Option<Arc<SyncPollingManager>>,
    on_complete: std::sync::Mutex<Option<oneshot::Sender<i32>>>,
}

impl ResolveCallback {
    pub fn new(
        version_relation: Arc<watch::Sender<VersionRelation>>,
        poll_failure: Option<Arc<SyncPollingManager>>,
        on_complete: Option<oneshot::Sender<i32>>,
    ) -> Self {
        Self {
            version_relation,
            poll_failure,
            on_complete: std::sync::Mutex::new(on_complete),
        }
    }

    pub fn complete(&self, final_state: i32) {
        if let Some(tx) = self
            .on_complete
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = tx.send(final_state);
        }
    }

    pub fn update_version_relation(&self, relation: VersionRelation) {
        self.version_relation.send_if_modified(|current| {
            let changed = *current != relation;
            *current = relation;
            changed
        });
    }

    pub fn mark_poll_failure(&self) {
        if let Some(polling) = &self.poll_failure {
            polling.fail();
        }
    }
}
