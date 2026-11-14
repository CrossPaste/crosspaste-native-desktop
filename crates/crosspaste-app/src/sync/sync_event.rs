//! Ports of Kotlin `SyncEvent` and `ResolveCallback`: what a device's handler asks the
//! resolver to do.
//!
//! Discovery supplies candidate endpoints for existing peers. Active mDNS lookup, pairing,
//! settings, exit, and removal are pending.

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
        match self {
            Self::Resolve {
                sync_runtime_info, ..
            }
            | Self::ForceResolve {
                sync_runtime_info, ..
            } => &sync_runtime_info.app_instance_id,
        }
    }
}

/// How the resolver reports back to the handler that asked.
///
/// Kotlin's `onComplete` runs in the resolver's `finally`; here it is a oneshot sender that
/// completes when the callback is dropped, which is when the resolver is done with the event
/// (however it ended).
#[derive(Debug)]
pub struct ResolveCallback {
    version_relation: Arc<watch::Sender<VersionRelation>>,
    /// Set for the polling callback only: a manual resolve never moves the backoff.
    poll_failure: Option<Arc<SyncPollingManager>>,
    _on_complete: Option<oneshot::Sender<()>>,
}

impl ResolveCallback {
    pub fn new(
        version_relation: Arc<watch::Sender<VersionRelation>>,
        poll_failure: Option<Arc<SyncPollingManager>>,
        on_complete: Option<oneshot::Sender<()>>,
    ) -> Self {
        Self {
            version_relation,
            poll_failure,
            _on_complete: on_complete,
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
