//! Port of Kotlin `SyncInfoAdvertiser`: the `crosspaste-sync-info` hint piggybacked on a
//! request so a peer learns where to reach this device without waiting for an mDNS round.
//! Used by the `/sync/telnet` probe; the pairing v3 commit does not send it yet (see
//! divergences).

use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_core::net::sync_info_header;

use crate::net::network_interface::NetworkInterfaceService;
use crate::net::sync_info_factory::SyncInfoFactory;

/// Building the hint waits for this device's server port, which is instant once the server
/// listens but stalls during startup; a probe then simply goes without a hint.
pub const PROBE_BUILD_TIMEOUT: Duration = Duration::from_millis(100);

pub struct SyncInfoAdvertiser {
    network_interface_service: Arc<NetworkInterfaceService>,
    sync_info_factory: Arc<SyncInfoFactory>,
}

impl SyncInfoAdvertiser {
    pub fn new(
        network_interface_service: Arc<NetworkInterfaceService>,
        sync_info_factory: Arc<SyncInfoFactory>,
    ) -> Self {
        Self {
            network_interface_service,
            sync_info_factory,
        }
    }

    /// This device's address(es) on `peer_address`'s subnet.
    pub fn subnet_matched_host_info(&self, peer_address: &str) -> Vec<HostInfo> {
        self.network_interface_service
            .subnet_matched_host_info(peer_address)
    }

    /// The header value advertising `host_info_list`, or `None` when it cannot be built in
    /// time: the hint is best-effort and never holds up the request it rides on.
    pub async fn build_header(&self, host_info_list: Vec<HostInfo>) -> Option<String> {
        let sync_info = tokio::time::timeout(
            PROBE_BUILD_TIMEOUT,
            self.sync_info_factory.create_sync_info(host_info_list),
        )
        .await
        .ok()?;
        sync_info_header::encode(&sync_info)
            .inspect_err(|e| tracing::debug!("failed to build advertise header: {e}"))
            .ok()
    }
}
