//! Port of Kotlin `GeneralSyncManager` (with its `SyncManager` and `SyncRoutingApi`
//! interfaces, which have no other desktop implementation): keeps one [`SyncHandler`] per
//! known device, following the stored device list, and feeds their events to the
//! [`SyncResolver`].
//!
//! Not ported yet: the device lifecycle (settings, removal and its guard against a racing
//! write, exit notices on stop), the unverified-device and
//! pairing-credential state for the UI, and `refresh`.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crosspaste_core::dto::sync::{HostInfo, SyncInfo};
use crosspaste_storage::sync::{ConnectInfo, SqlSyncRuntimeInfoDao, SyncRuntimeInfo};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::sync::sync_event::{DiscoveryHint, SyncEvent};
use crate::sync::sync_handler::{EventSender, SyncHandler};
use crate::sync::sync_resolver::SyncResolver;

const DISCOVERY_QUEUE_CAPACITY: usize = 32;
const MAX_DISCOVERY_PROBES: usize = 4;

pub struct SyncManager {
    sync_resolver: Arc<SyncResolver>,
    sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    real_time_sync_runtime_infos: watch::Sender<Vec<SyncRuntimeInfo>>,
    internal_sync_handlers: Mutex<HashMap<String, Arc<SyncHandler>>>,
    event_sender: EventSender,
    /// Taken by `start`, which runs the event loop on it.
    event_receiver: Mutex<Option<mpsc::UnboundedReceiver<SyncEvent>>>,
    discovery_sender: mpsc::Sender<DiscoveryHint>,
    discovery_receiver: Mutex<Option<mpsc::Receiver<DiscoveryHint>>>,
    started: AtomicBool,
    /// The event loop and the device-list watcher. This lock also serializes `start` and `stop`.
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl SyncManager {
    pub fn new(
        sync_resolver: Arc<SyncResolver>,
        sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    ) -> Self {
        let (event_sender, event_receiver) = mpsc::unbounded_channel();
        let (discovery_sender, discovery_receiver) = mpsc::channel(DISCOVERY_QUEUE_CAPACITY);
        Self {
            sync_resolver,
            sync_runtime_info_dao,
            real_time_sync_runtime_infos: watch::Sender::new(Vec::new()),
            internal_sync_handlers: Mutex::default(),
            event_sender,
            event_receiver: Mutex::new(Some(event_receiver)),
            discovery_sender,
            discovery_receiver: Mutex::new(Some(discovery_receiver)),
            started: AtomicBool::new(false),
            tasks: Mutex::default(),
        }
    }

    /// Starts resolving events and following the device list. Only the first call does
    /// anything; a stopped manager does not start again.
    pub fn start(self: &Arc<Self>) {
        let mut tasks = lock(&self.tasks);
        let Some(mut events) = lock(&self.event_receiver).take() else {
            return;
        };
        self.started.store(true, Ordering::SeqCst);
        let resolver = self.sync_resolver.clone();
        let event_loop = tokio::spawn(async move {
            // Each event runs in its own task. The resolver handles a device's events
            // serially. Dropping the set aborts the events still running.
            let mut running = JoinSet::new();
            loop {
                tokio::select! {
                    event = events.recv() => {
                        let Some(event) = event else { break };
                        let resolver = resolver.clone();
                        running.spawn(async move { resolver.emit_event(event).await });
                    }
                    Some(_) = running.join_next() => {}
                }
            }
        });
        let manager = self.clone();
        let watcher = tokio::spawn(async move { manager.collect_sync_runtime_infos().await });
        let mut hints = lock(&self.discovery_receiver).take().expect("first start");
        let resolver = self.sync_resolver.clone();
        let discovery = tokio::spawn(async move {
            // Discovery is best effort. Bound its work independently of normal resolves.
            let mut probes = JoinSet::new();
            loop {
                tokio::select! {
                    hint = hints.recv(), if probes.len() < MAX_DISCOVERY_PROBES => {
                        let Some(hint) = hint else { break };
                        let resolver = resolver.clone();
                        probes.spawn(async move { resolver.refresh_discovered_peer(hint).await });
                    }
                    Some(_) = probes.join_next() => {}
                }
            }
        });
        let sessions = self.sync_resolver.ws_sessions().clone();
        let mut session_changes = sessions.subscribe();
        let manager = self.clone();
        let sessions = tokio::spawn(async move {
            use crate::net::ws::SessionChange;
            use tokio::sync::broadcast::error::RecvError;

            loop {
                match session_changes.recv().await {
                    Ok(SessionChange::Opened(peer)) => {
                        if let Some(handler) = manager.get_sync_handler(&peer) {
                            handler.fast_reconnect();
                        }
                    }
                    Ok(SessionChange::Closed(peer)) => {
                        if let Some(handler) = manager.get_sync_handler(&peer) {
                            handler.force_resolve();
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        for (peer, handler) in manager.get_sync_handlers() {
                            if sessions.is_connected(&peer) {
                                handler.fast_reconnect();
                            } else {
                                handler.force_resolve();
                            }
                        }
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });
        tasks.extend([event_loop, watcher, discovery, sessions]);
    }

    /// Queue a discovery hint. Telnet supplies the request IP and Bonjour supplies resolved
    /// addresses, so the untrusted payload cannot nominate unrelated hosts for probing.
    pub fn refresh_from_discovery(&self, info: SyncInfo, source_addresses: &[IpAddr]) {
        let Ok(port) = u16::try_from(info.endpoint_info.port) else {
            return;
        };
        if port == 0
            || info.app_info.app_instance_id.is_empty()
            || !self.started.load(Ordering::SeqCst)
        {
            return;
        }
        let mut seen = HashSet::new();
        let addresses = info
            .endpoint_info
            .host_info_list
            .iter()
            .filter_map(|host| host.host_address.parse::<IpAddr>().ok())
            .filter(|address| {
                source_addresses.contains(address)
                    && !address.is_unspecified()
                    && !address.is_multicast()
                    && seen.insert(*address)
            })
            .take(HostInfo::MAX_RECENT)
            .collect::<Vec<_>>();
        if !addresses.is_empty() {
            let _ = self.discovery_sender.try_send(DiscoveryHint {
                peer: info.app_info.app_instance_id,
                port,
                addresses,
            });
        }
    }

    /// Stops the event loop, the device-list watcher, and every handler. Kotlin first tells
    /// connected peers this device is leaving (comes with the device lifecycle).
    pub fn stop(&self) {
        let mut tasks = lock(&self.tasks);
        if !self.started.swap(false, Ordering::SeqCst) {
            return;
        }
        for task in tasks.drain(..) {
            task.abort();
        }
        for (_, handler) in lock(&self.internal_sync_handlers).drain() {
            handler.cancel_scope();
        }
    }

    /// Kotlin's collector of `getAllSyncRuntimeInfosFlow`: re-reads the device list on every
    /// change and keeps one handler per device.
    async fn collect_sync_runtime_infos(&self) {
        // Subscribed before the first read, so no write between the two is missed
        let mut changes = self.sync_runtime_info_dao.subscribe();
        loop {
            match self.sync_runtime_info_dao.get_all_sync_runtime_infos() {
                Ok(list) => self.apply_sync_runtime_infos(list),
                Err(e) => tracing::error!("failed to read the devices: {e}"),
            }
            if changes.changed().await.is_err() {
                return;
            }
        }
    }

    fn apply_sync_runtime_infos(&self, list: Vec<SyncRuntimeInfo>) {
        let current: HashSet<&str> = list
            .iter()
            .map(|info| info.app_instance_id.as_str())
            .collect();
        let mut handlers = lock(&self.internal_sync_handlers);
        // A watcher refresh can reach this lock after `stop` has drained the handlers.
        if !self.started.load(Ordering::SeqCst) {
            return;
        }
        handlers.retain(|app_instance_id, handler| {
            let keep = current.contains(app_instance_id.as_str());
            if !keep {
                handler.cancel_scope();
                self.sync_resolver.ws_sessions().close_peer(app_instance_id);
            }
            keep
        });
        for info in &list {
            match handlers.get(&info.app_instance_id) {
                Some(handler) => handler.update_sync_runtime_info(info.clone()),
                None => {
                    let handler = self.create_sync_handler(info.clone());
                    handlers.insert(info.app_instance_id.clone(), Arc::new(handler));
                }
            }
        }
        drop(handlers);
        self.real_time_sync_runtime_infos.send_replace(list);
    }

    pub fn create_sync_handler(&self, sync_runtime_info: SyncRuntimeInfo) -> SyncHandler {
        SyncHandler::new(sync_runtime_info, self.event_sender.clone())
    }

    /// The known devices, as last read.
    pub fn subscribe_real_time_sync_runtime_infos(&self) -> watch::Receiver<Vec<SyncRuntimeInfo>> {
        self.real_time_sync_runtime_infos.subscribe()
    }

    pub fn get_sync_handlers(&self) -> HashMap<String, Arc<SyncHandler>> {
        lock(&self.internal_sync_handlers).clone()
    }

    pub fn get_sync_handler(&self, app_instance_id: &str) -> Option<Arc<SyncHandler>> {
        lock(&self.internal_sync_handlers)
            .get(app_instance_id)
            .cloned()
    }

    /// Records a trusted peer's `SyncInfo`. With the `host` it reached us at, the peer is
    /// marked connected on its own address in that subnet.
    ///
    /// Kotlin also remembers which pairing credential the peer supports, for the v2 and QR
    /// pairing dialogs; with pairing v3 only, there is nothing to choose. Kotlin writes on its
    /// sync scope; here the write is done before returning.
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

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::net::network_interface::NetworkInterfaceService;
    use crate::net::sync_info_factory::SyncInfoFactory;
    use crate::secure::SecureStore;

    /// A manager wired as `AppModule` wires it, for the device `app_instance_id`.
    pub fn sync_manager(
        app_instance_id: &str,
        dao: Arc<SqlSyncRuntimeInfoDao>,
        secure_store: Arc<SecureStore>,
        network_interface_service: Arc<NetworkInterfaceService>,
        sync_info_factory: Arc<SyncInfoFactory>,
    ) -> Arc<SyncManager> {
        Arc::new(SyncManager::new(
            Arc::new(crate::sync::sync_resolver::test_support::sync_resolver(
                app_instance_id,
                dao.clone(),
                secure_store,
                network_interface_service,
                sync_info_factory,
            )),
            dao,
        ))
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::dto::sync::{EndpointInfo, HostInfo};
    use crosspaste_storage::sync::sync_state;

    use super::*;
    use crate::sync::test_support::{Device, LOOPBACK, host, wait_until};

    fn host_at(address: &str, prefix: i16) -> HostInfo {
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
        let desktop = Device::new("desktop");
        let manager = desktop.sync_manager();
        let peer = sync_info(
            "phone",
            vec![host_at("10.0.0.7", 8), host_at("192.168.1.20", 24)],
        );

        manager.trust_sync_info(&peer, Some("192.168.1.5"));
        let stored = desktop.stored("phone");
        assert_eq!(stored.connect_host_address.as_deref(), Some("192.168.1.20"));
        assert_eq!(stored.connect_network_prefix_length, Some(24));
        assert_eq!(stored.connect_state, sync_state::CONNECTED);

        // No host: the addresses are saved, the connect state is not touched.
        let other = sync_info("tablet", vec![host_at("192.168.1.30", 24)]);
        manager.trust_sync_info(&other, None);
        let stored = desktop.stored("tablet");
        assert_eq!(stored.connect_host_address, None);
        assert_eq!(stored.host_info_list.len(), 1);
    }

    #[tokio::test]
    async fn handlers_follow_the_stored_devices() {
        let desktop = Device::new("desktop");
        desktop.know_as("phone", 1, Vec::new(), sync_state::UNVERIFIED, None);
        let manager = desktop.sync_manager();
        let mut devices = manager.subscribe_real_time_sync_runtime_infos();
        manager.start();
        manager.start();

        wait_until(|| manager.get_sync_handler("phone").is_some()).await;
        devices
            .wait_for(|devices| devices.len() == 1)
            .await
            .unwrap();

        desktop.know_as("tablet", 1, Vec::new(), sync_state::UNVERIFIED, None);
        wait_until(|| manager.get_sync_handlers().len() == 2).await;

        // A changed record reaches the existing handler
        let phone = manager.get_sync_handler("phone").unwrap();
        let renamed = SyncRuntimeInfo {
            note_name: Some("Mine".into()),
            ..desktop.stored("phone")
        };
        desktop.dao.update_note_name(&renamed).unwrap();
        wait_until(|| phone.current_sync_runtime_info().note_name.is_some()).await;

        desktop.dao.delete_sync_runtime_info("phone").unwrap();
        wait_until(|| manager.get_sync_handler("phone").is_none()).await;
        assert!(manager.get_sync_handler("tablet").is_some());

        manager.stop();
        assert!(manager.get_sync_handlers().is_empty());

        // A refresh already in flight can reach the handler table after stop has drained it.
        manager.apply_sync_runtime_infos(vec![desktop.stored("tablet")]);
        assert!(manager.get_sync_handlers().is_empty());

        manager.start();
        assert!(!manager.started.load(Ordering::SeqCst));
    }

    /// End to end: a started manager connects a paired peer it knows as disconnected, and the
    /// heartbeat tells the peer where this device is.
    #[tokio::test]
    async fn a_started_manager_connects_a_paired_peer() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );

        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| desktop.state_of("phone") == sync_state::CONNECTED).await;
        assert_eq!(
            desktop.stored("phone").connect_host_address.as_deref(),
            Some(LOOPBACK)
        );
        let handler = manager.get_sync_handler("phone").unwrap();
        assert_eq!(
            handler.get_connect_host_address().await.as_deref(),
            Some(LOOPBACK)
        );

        // The peer learned this device's address from the heartbeat
        assert_eq!(phone.state_of("desktop"), sync_state::CONNECTED);
        assert_eq!(
            phone.stored("desktop").connect_host_address.as_deref(),
            Some(LOOPBACK)
        );
        manager.stop();
    }
}
