//! Port of Kotlin `GeneralSyncManager` (with its `SyncManager` and `SyncRoutingApi`
//! interfaces, which have no other desktop implementation).
//!
//! Only `trustSyncInfo` so far, which the server routes need to record a paired peer's
//! addresses. The per-device sync handlers, the resolver events, and the guard against a
//! write racing a device removal come with the connection state machine.

use std::sync::Arc;

use crosspaste_core::dto::sync::SyncInfo;
use crosspaste_storage::sync::{ConnectInfo, SqlSyncRuntimeInfoDao};

pub struct SyncManager {
    sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
}

impl SyncManager {
    pub fn new(sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>) -> Self {
        Self {
            sync_runtime_info_dao,
        }
    }

    /// Records a trusted peer's `SyncInfo`. With the `host` it reached us at, the peer is
    /// marked connected on its own address in that subnet.
    ///
    /// Kotlin also remembers which pairing credential the peer supports, for the v2 and QR
    /// pairing dialogs; with pairing v3 only, there is nothing to choose.
    pub fn trust_sync_info(&self, sync_info: &SyncInfo, host: Option<&str>) {
        let connect_info = host.and_then(|host| {
            sync_info
                .endpoint_info
                .host_info_list
                .iter()
                .find(|host_info| host_info.filter(host))
                .map(|host_info| ConnectInfo {
                    network_prefix_length: host_info.network_prefix_length,
                    host_address: host_info.host_address.clone(),
                })
        });
        if let Err(e) = self
            .sync_runtime_info_dao
            .insert_or_update_sync_info(sync_info, connect_info.as_ref())
        {
            tracing::error!(
                "failed to save the sync info of {}: {e}",
                sync_info.app_info.app_instance_id
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::dto::sync::{EndpointInfo, HostInfo};
    use crosspaste_storage::Database;
    use crosspaste_storage::sync::sync_state;

    use super::*;

    fn host(address: &str, prefix: i16) -> HostInfo {
        HostInfo {
            network_prefix_length: prefix,
            host_address: address.into(),
            last_seen: 0,
        }
    }

    fn sync_info(app_instance_id: &str, hosts: Vec<HostInfo>) -> SyncInfo {
        SyncInfo {
            app_info: AppInfo {
                app_instance_id: app_instance_id.into(),
                app_version: "1.0.0".into(),
                app_revision: "Unknown".into(),
                user_name: "user".into(),
                pairing_version: Some(3),
            },
            endpoint_info: EndpointInfo {
                device_id: "device".into(),
                device_name: "Phone".into(),
                platform: crate::platform_utils::platform().clone(),
                host_info_list: hosts,
                port: 13129,
            },
        }
    }

    #[test]
    fn trusting_marks_the_peer_connected_on_the_dialed_subnet() {
        let dao = Arc::new(SqlSyncRuntimeInfoDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let manager = SyncManager::new(dao.clone());
        let peer = sync_info("phone", vec![host("10.0.0.7", 8), host("192.168.1.20", 24)]);

        manager.trust_sync_info(&peer, Some("192.168.1.5"));
        let stored = dao.get_sync_runtime_info("phone").unwrap().unwrap();
        assert_eq!(stored.connect_host_address.as_deref(), Some("192.168.1.20"));
        assert_eq!(stored.connect_network_prefix_length, Some(24));
        assert_eq!(stored.connect_state, sync_state::CONNECTED);

        // No host: the addresses are saved, the connect state is not touched.
        let other = sync_info("tablet", vec![host("192.168.1.30", 24)]);
        manager.trust_sync_info(&other, None);
        let stored = dao.get_sync_runtime_info("tablet").unwrap().unwrap();
        assert_eq!(stored.connect_host_address, None);
        assert_eq!(stored.host_info_list.len(), 1);
    }
}
