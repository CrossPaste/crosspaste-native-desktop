//! Port of Kotlin `SyncResolver` (with its single-implementation `SyncResolverApi`
//! interface): the connection state machine. Each event re-reads the device and moves it
//! along discover (telnet) → authenticate (heartbeat) → connected, one device at a time.
//!
//! Only the heartbeat path so far. Not ported yet: the token cache and the v1/v2 trust
//! handshakes (deferred with the v2 fallback), so a device without a trusted key goes
//! straight to UNVERIFIED; the mDNS refresh;
//! and the device lifecycle events (settings, exit, removal).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crosspaste_core::dto::sync::{HostInfo, SyncInfo};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, SyncRuntimeInfo, sync_state};

use crate::net::HostAndPort;
use crate::net::client_api::ClientApiError;
use crate::net::client_api::sync::SyncClientApi;
use crate::net::network_interface::NetworkInterfaceService;
use crate::net::sync_api::VersionRelation;
use crate::net::sync_info_factory::SyncInfoFactory;
use crate::net::telnet_helper::{FAST_TIMEOUT, SLOW_TIMEOUT, TelnetHelper};
use crate::net::ws::{WsClientConnector, WsSessionManager};
use crate::secure::SecureStore;
use crate::striped_mutex::StripedMutex;
use crate::sync::sync_event::{ResolveCallback, SyncEvent};

type Result<T> = std::result::Result<T, crosspaste_storage::Error>;

pub struct SyncResolver {
    network_interface_service: Arc<NetworkInterfaceService>,
    secure_store: Arc<SecureStore>,
    sync_client_api: Arc<SyncClientApi>,
    sync_info_factory: Arc<SyncInfoFactory>,
    sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    telnet_helper: Arc<TelnetHelper>,
    ws_connector: WsClientConnector,
    device_mutex: StripedMutex,
    /// The address set last advertised to each peer on a heartbeat, so a steady connection
    /// tells each peer its return address once (each advertisement reruns the peer's
    /// `trustSyncInfo`, a database write). A changed address computes a different set and is
    /// advertised again; any failed heartbeat forgets the entry so a reconnect re-advertises.
    last_heartbeat_advertised: Mutex<HashMap<String, Vec<HostInfo>>>,
}

impl SyncResolver {
    pub fn ws_sessions(&self) -> &Arc<WsSessionManager> {
        self.ws_connector.sessions()
    }

    pub fn new(
        network_interface_service: Arc<NetworkInterfaceService>,
        secure_store: Arc<SecureStore>,
        sync_client_api: Arc<SyncClientApi>,
        sync_info_factory: Arc<SyncInfoFactory>,
        sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
        telnet_helper: Arc<TelnetHelper>,
        ws_connector: WsClientConnector,
    ) -> Self {
        Self {
            network_interface_service,
            secure_store,
            sync_client_api,
            sync_info_factory,
            sync_runtime_info_dao,
            telnet_helper,
            ws_connector,
            device_mutex: StripedMutex::default(),
            last_heartbeat_advertised: Mutex::default(),
        }
    }

    /// Handles `event` under the device's lock, so events for that device run serially. The
    /// event's callback is dropped (completing its waiter) when this returns.
    pub async fn emit_event(&self, event: SyncEvent) {
        tracing::debug!("Event: {} {}", event_name(&event), event.app_instance_id());
        let _guard = self.device_mutex.lock(event.app_instance_id()).await;
        if let Err(e) = self.process_event(&event).await {
            tracing::error!(
                "Failed to process event: {} {}: {e}",
                event_name(&event),
                event.app_instance_id()
            );
        }
    }

    async fn process_event(&self, event: &SyncEvent) -> Result<()> {
        // Re-read: the event was queued, and the device may have changed (or gone) since.
        let Some(info) = self
            .sync_runtime_info_dao
            .get_sync_runtime_info(event.app_instance_id())?
        else {
            return Ok(());
        };
        match event {
            SyncEvent::Resolve { callback, .. } => {
                // The backoff is settled once per pass, from where it landed: an unreachable
                // peer retries on the short schedule; CONNECTED resets it in the handler, and
                // INCOMPATIBLE/UNVERIFIED wait on the user at the default interval. Only the
                // polling callback moves it.
                if self.resolve(&info, callback).await? == sync_state::DISCONNECTED {
                    callback.mark_poll_failure();
                }
            }
            SyncEvent::ForceResolve { callback, .. } => {
                tracing::info!("Force resolve {}", info.app_instance_id);
                self.resolve(&info, callback).await?;
            }
        }
        Ok(())
    }

    /// Returns the connect state the pass left the device in.
    async fn resolve(&self, info: &SyncRuntimeInfo, callback: &ResolveCallback) -> Result<i32> {
        tracing::debug!(
            "Resolve {} (state={})",
            info.app_instance_id,
            info.connect_state
        );
        // Extensions are client-only and are only reachable over the WebSocket they open.
        if info.platform.is_extension() {
            let connected = self.ws_sessions().is_connected(&info.app_instance_id);
            let state = if connected
                && self
                    .secure_store
                    .exist_crypt_public_key(&info.app_instance_id)?
            {
                callback.update_version_relation(VersionRelation::EqualTo);
                sync_state::CONNECTED
            } else {
                if connected {
                    self.ws_sessions().close_peer(&info.app_instance_id);
                }
                sync_state::DISCONNECTED
            };
            return if state == info.connect_state {
                Ok(state)
            } else {
                self.update_connect_state(info, state)
            };
        }
        match info.connect_state {
            sync_state::DISCONNECTED | sync_state::INCOMPATIBLE => {
                self.discover_and_connect(info, callback).await
            }
            sync_state::CONNECTING | sync_state::UNMATCHED => match &info.connect_host_address {
                Some(host) => {
                    self.authenticate(info, host, info.connect_network_prefix_length, callback)
                        .await
                }
                None => self.discover_and_connect(info, callback).await,
            },
            sync_state::UNVERIFIED => self.resolve_unverified(info, callback).await,
            sync_state::CONNECTED => self.verify_connection(info, callback).await,
            state => Ok(state),
        }
    }

    /// Finds a reachable address and connects in the same pass (telnet, then heartbeat).
    async fn discover_and_connect(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        // With no usable local interface (startup before the network, sleep, cable pulled)
        // every probe would fail: skip them all and stay DISCONNECTED until the network is
        // back, instead of logging a failure on every poll.
        if self
            .network_interface_service
            .get_current_use_network_interfaces()
            .is_empty()
        {
            tracing::debug!(
                "{} offline (no local interface), skipping discovery",
                info.app_instance_id
            );
            if info.connect_state != sync_state::DISCONNECTED {
                self.update_connect_state(info, sync_state::DISCONNECTED)?;
            }
            return Ok(sync_state::DISCONNECTED);
        }

        let Some((host_info, version_relation)) = self.discover_reachable_host(info).await else {
            // Logged and written only on the way into DISCONNECTED: rewriting it every poll
            // would churn the handler and flood the log.
            if info.connect_state != sync_state::DISCONNECTED {
                tracing::info!(
                    "{} no reachable host, hostInfoList: {:?}",
                    info.app_instance_id,
                    info.host_info_list
                );
                self.update_connect_state(info, sync_state::DISCONNECTED)?;
            }
            return Ok(sync_state::DISCONNECTED);
        };
        callback.update_version_relation(version_relation);
        let host = host_info.host_address;
        let prefix = Some(host_info.network_prefix_length);

        if version_relation != VersionRelation::EqualTo {
            if info.connect_state != sync_state::INCOMPATIBLE {
                tracing::info!(
                    "{} version incompatible: {version_relation:?}",
                    info.app_instance_id
                );
            }
            return self.update_connect_state_at(info, sync_state::INCOMPATIBLE, &host, prefix);
        }

        tracing::info!("{} {host} to connecting", info.app_instance_id);
        self.update_connect_state_at(info, sync_state::CONNECTING, &host, prefix)?;
        self.authenticate(info, &host, prefix, callback).await
    }

    /// Heartbeats `host` with the trusted key, or, without one, offers the device for pairing.
    async fn authenticate(
        &self,
        info: &SyncRuntimeInfo,
        host: &str,
        prefix: Option<i16>,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        let app_instance_id = &info.app_instance_id;
        if !self.secure_store.exist_crypt_public_key(app_instance_id)? {
            tracing::info!("{app_instance_id} no public key");
            return self.to_unverified(info, host, prefix).await;
        }
        match self
            .heartbeat(host, port(info), app_instance_id, callback)
            .await
        {
            sync_state::CONNECTED => {
                tracing::info!("heartbeat success {app_instance_id} {host} {}", info.port);
                let state =
                    self.update_connect_state_at(info, sync_state::CONNECTED, host, prefix)?;
                self.attempt_websocket_upgrade(info, host);
                Ok(state)
            }
            sync_state::UNMATCHED => {
                tracing::info!("heartbeat key mismatch {app_instance_id}, re-authenticating");
                self.secure_store.delete_crypt_public_key(app_instance_id)?;
                self.to_unverified(info, host, prefix).await
            }
            sync_state::INCOMPATIBLE => {
                self.update_connect_state_at(info, sync_state::INCOMPATIBLE, host, prefix)
            }
            // At the address actually tried: reverting to the snapshot's address would make
            // the address flip within one pass, which the handler reads as a change.
            _ => self.update_connect_state_at(info, sync_state::DISCONNECTED, host, prefix),
        }
    }

    /// Kotlin `tryTokenCacheOrUnverified` without the token cache (v1 QR pairing is not
    /// ported): offer the device for pairing if it still answers with this version.
    async fn to_unverified(
        &self,
        info: &SyncRuntimeInfo,
        host: &str,
        prefix: Option<i16>,
    ) -> Result<i32> {
        let telnet = self
            .telnet_helper
            .telnet(host, port(info), FAST_TIMEOUT)
            .await;
        match telnet.map(|result| result.version_relation) {
            Some(VersionRelation::EqualTo) => {
                tracing::info!(
                    "{} to unverified {host} {}",
                    info.app_instance_id,
                    info.port
                );
                self.update_connect_state_at(info, sync_state::UNVERIFIED, host, prefix)
            }
            Some(_) => self.update_connect_state_at(info, sync_state::INCOMPATIBLE, host, prefix),
            None => self.update_connect_state(info, sync_state::DISCONNECTED),
        }
    }

    /// An UNVERIFIED device on a poll: connect if pairing has since saved its key, otherwise
    /// check it is still there.
    async fn resolve_unverified(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        let Some(host) = &info.connect_host_address else {
            return self.update_connect_state(info, sync_state::DISCONNECTED);
        };
        let prefix = info.connect_network_prefix_length;
        // Pairing v3 saves the peer's key outside the resolver; the refresh that follows
        // finds the device still UNVERIFIED.
        if self
            .secure_store
            .exist_crypt_public_key(&info.app_instance_id)?
        {
            return self.authenticate(info, host, prefix, callback).await;
        }
        let telnet = self
            .telnet_helper
            .telnet(host, port(info), FAST_TIMEOUT)
            .await;
        match telnet.map(|result| result.version_relation) {
            Some(version_relation) => {
                callback.update_version_relation(version_relation);
                if version_relation == VersionRelation::EqualTo {
                    // Still UNVERIFIED: nothing to write
                    Ok(info.connect_state)
                } else {
                    self.update_connect_state_at(info, sync_state::INCOMPATIBLE, host, prefix)
                }
            }
            None => self.update_connect_state(info, sync_state::DISCONNECTED),
        }
    }

    /// A CONNECTED device on a poll: heartbeat its current address.
    async fn verify_connection(
        &self,
        info: &SyncRuntimeInfo,
        callback: &ResolveCallback,
    ) -> Result<i32> {
        if self.ws_sessions().is_connected(&info.app_instance_id) {
            if self
                .secure_store
                .exist_crypt_public_key(&info.app_instance_id)?
            {
                return Ok(info.connect_state);
            }
            self.ws_sessions().close_peer(&info.app_instance_id);
        }
        let Some(host) = &info.connect_host_address else {
            return self.discover_and_connect(info, callback).await;
        };
        let prefix = info.connect_network_prefix_length;
        let app_instance_id = &info.app_instance_id;
        // The address itself, whether or not it is still in the host list: with the list
        // capped, a live connect address can be evicted by newer ones.
        match self
            .heartbeat(host, port(info), app_instance_id, callback)
            .await
        {
            sync_state::CONNECTED => {
                self.attempt_websocket_upgrade(info, host);
                Ok(info.connect_state)
            }
            sync_state::UNMATCHED => {
                tracing::info!("connection key mismatch {app_instance_id}, re-authenticating");
                self.secure_store.delete_crypt_public_key(app_instance_id)?;
                self.to_unverified(info, host, prefix).await
            }
            sync_state::INCOMPATIBLE => {
                self.update_connect_state_at(info, sync_state::INCOMPATIBLE, host, prefix)
            }
            _ => {
                // Switch in the same pass instead of showing a disconnect first: an address
                // change goes CONNECTED → CONNECTING → CONNECTED, and with nothing reachable
                // discovery writes DISCONNECTED itself.
                tracing::info!(
                    "{app_instance_id} heartbeat failed on {host}, switching via discovery"
                );
                self.discover_and_connect(info, callback).await
            }
        }
    }

    /// The most recently advertised address first, alone and quickly (the connect address
    /// wins a tie), then the whole list raced with a longer timeout. Only an address
    /// answering with this device's identity (or none, from an older peer) is taken.
    async fn discover_reachable_host(
        &self,
        info: &SyncRuntimeInfo,
    ) -> Option<(HostInfo, VersionRelation)> {
        let app_instance_id = &info.app_instance_id;
        let mut ordered = info.host_info_list.clone();
        ordered.sort_by_key(|host_info| {
            std::cmp::Reverse((
                host_info.last_seen,
                Some(&host_info.host_address) == info.connect_host_address.as_ref(),
            ))
        });
        let port = port(info);

        if let Some(freshest) = ordered.first() {
            tracing::debug!(
                "{app_instance_id} fast probe {}:{port} (lastSeen={})",
                freshest.host_address,
                freshest.last_seen
            );
            if let Some(result) = self
                .telnet_helper
                .telnet(&freshest.host_address, port, FAST_TIMEOUT)
                .await
            {
                if result.identity_accepted(Some(app_instance_id)) {
                    return Some((freshest.clone(), result.version_relation));
                }
                // The only sign that tells "reached the wrong device" from "unreachable"
                tracing::info!(
                    "{app_instance_id} fast probe identity mismatch ({:?}), skipping {}",
                    result.peer_app_instance_id,
                    freshest.host_address
                );
            }
            tracing::debug!("{app_instance_id} fast probe failed, falling back to full list");
        }

        self.telnet_helper
            .switch_host(&ordered, port, Some(app_instance_id), SLOW_TIMEOUT)
            .await
            .map(|(host_info, result)| (host_info, result.version_relation))
    }

    fn attempt_websocket_upgrade(&self, info: &SyncRuntimeInfo, host: &str) {
        self.ws_connector.connect_after_heartbeat(
            &info.app_instance_id,
            &info.platform,
            HostAndPort::new(host, port(info)),
        );
    }

    /// One heartbeat, as the state it shows: CONNECTED, INCOMPATIBLE, UNMATCHED (the keys
    /// differ), or DISCONNECTED.
    async fn heartbeat(
        &self,
        host: &str,
        port: u16,
        target_app_instance_id: &str,
        callback: &ResolveCallback,
    ) -> i32 {
        let to = HostAndPort::new(host, port);
        // Carry this device's return address (on the peer's subnet) when it differs from
        // what the peer was last told; otherwise a plain GET.
        let advertise_host_info = self
            .network_interface_service
            .subnet_matched_host_info(host);
        let advertise = !advertise_host_info.is_empty()
            && self.last_advertised(target_app_instance_id).as_ref() != Some(&advertise_host_info);
        let advertise_sync_info: Option<SyncInfo> = if advertise {
            Some(
                self.sync_info_factory
                    .create_sync_info(advertise_host_info.clone())
                    .await,
            )
        } else {
            None
        };

        let result = self
            .sync_client_api
            .heartbeat(advertise_sync_info.as_ref(), target_app_instance_id, &to)
            .await;

        {
            let mut advertised = self
                .last_heartbeat_advertised
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if result.is_ok() {
                if advertise_sync_info.is_some() {
                    advertised.insert(target_app_instance_id.to_owned(), advertise_host_info);
                }
            } else {
                advertised.remove(target_app_instance_id);
            }
        }

        match result {
            Ok(Some(version_relation)) => {
                callback.update_version_relation(version_relation);
                if version_relation == VersionRelation::EqualTo {
                    sync_state::CONNECTED
                } else {
                    sync_state::INCOMPATIBLE
                }
            }
            Ok(None) => {
                tracing::info!("heartbeat success but versionRelation is null {to}");
                sync_state::DISCONNECTED
            }
            Err(ClientApiError::Failure(fail)) => {
                if fail.error_code == StandardErrorCode::DECRYPT_FAIL.code() {
                    tracing::info!("heartbeat decrypt fail, state to unmatched {to}");
                    sync_state::UNMATCHED
                } else {
                    // NOT_MATCH_APP_INSTANCE_ID included: another device holds the address
                    tracing::info!("heartbeat fail, errorCode: {} {to}", fail.error_code);
                    sync_state::DISCONNECTED
                }
            }
            Err(ClientApiError::EncryptFail) => {
                tracing::info!("heartbeat encrypt fail {to}");
                sync_state::UNMATCHED
            }
            Err(ClientApiError::DecryptFail) => {
                tracing::info!("heartbeat decrypt fail {to}");
                sync_state::UNMATCHED
            }
            Err(_) => {
                tracing::info!("heartbeat connect fail, state to disconnected {to}");
                sync_state::DISCONNECTED
            }
        }
    }

    fn last_advertised(&self, app_instance_id: &str) -> Option<Vec<HostInfo>> {
        self.last_heartbeat_advertised
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(app_instance_id)
            .cloned()
    }

    /// Kotlin `updateConnectState(state)`: the state at the snapshot's own address.
    fn update_connect_state(&self, info: &SyncRuntimeInfo, state: i32) -> Result<i32> {
        self.write_connect_state(
            info,
            state,
            info.connect_host_address.clone(),
            info.connect_network_prefix_length,
        )
    }

    /// Kotlin `updateConnectState(state, hostAddress, networkPrefixLength)`.
    fn update_connect_state_at(
        &self,
        info: &SyncRuntimeInfo,
        state: i32,
        host: &str,
        prefix: Option<i16>,
    ) -> Result<i32> {
        self.write_connect_state(info, state, Some(host.to_owned()), prefix)
    }

    fn write_connect_state(
        &self,
        info: &SyncRuntimeInfo,
        state: i32,
        host: Option<String>,
        prefix: Option<i16>,
    ) -> Result<i32> {
        self.sync_runtime_info_dao
            .update_connect_info(&SyncRuntimeInfo {
                connect_host_address: host,
                connect_network_prefix_length: prefix,
                connect_state: state,
                ..info.clone()
            })?;
        Ok(state)
    }
}

/// The device's server port. A stored port out of range can only fail to connect.
fn port(info: &SyncRuntimeInfo) -> u16 {
    u16::try_from(info.port).unwrap_or(0)
}

fn event_name(event: &SyncEvent) -> &'static str {
    match event {
        SyncEvent::Resolve { .. } => "Resolve",
        SyncEvent::ForceResolve { .. } => "ForceResolve",
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::net::paste_client::PasteClient;

    /// A resolver wired as `AppModule` wires it, for the device `app_instance_id`.
    pub fn sync_resolver(
        app_instance_id: &str,
        dao: Arc<SqlSyncRuntimeInfoDao>,
        secure_store: Arc<SecureStore>,
        network_interface_service: Arc<NetworkInterfaceService>,
        sync_info_factory: Arc<SyncInfoFactory>,
    ) -> SyncResolver {
        let ws_connector = WsClientConnector::new(
            crate::app_info_factory::create_app_info(app_instance_id.into()),
            secure_store.clone(),
            Arc::default(),
        );
        sync_resolver_with_websocket(
            app_instance_id,
            dao,
            secure_store,
            network_interface_service,
            sync_info_factory,
            ws_connector,
        )
    }

    pub fn sync_resolver_with_websocket(
        app_instance_id: &str,
        dao: Arc<SqlSyncRuntimeInfoDao>,
        secure_store: Arc<SecureStore>,
        network_interface_service: Arc<NetworkInterfaceService>,
        sync_info_factory: Arc<SyncInfoFactory>,
        ws_connector: WsClientConnector,
    ) -> SyncResolver {
        let paste_client = Arc::new(PasteClient::new(
            app_instance_id.to_owned(),
            secure_store.clone(),
        ));
        SyncResolver::new(
            network_interface_service.clone(),
            secure_store,
            Arc::new(SyncClientApi::new(paste_client.clone())),
            sync_info_factory.clone(),
            dao,
            Arc::new(TelnetHelper::new(
                network_interface_service,
                paste_client,
                sync_info_factory,
            )),
            ws_connector,
        )
    }
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::http::HeaderValue;
    use axum::response::IntoResponse;
    use axum::routing::get;

    use super::*;
    use crate::net::paste_client::HEADER_APP_INSTANCE_ID;
    use crate::net::response::{fail_response, success_json};
    use crate::sync::test_support::{
        Callback, Device, LOOPBACK, REFUSING, closed_port, host, serve,
    };

    async fn resolve(device: &Device, peer_id: &str, callback: ResolveCallback) -> i32 {
        let resolver = device.resolver();
        let info = device.stored(peer_id);
        let state = resolver.resolve(&info, &callback).await.unwrap();
        if state == sync_state::DISCONNECTED {
            callback.mark_poll_failure();
        }
        state
    }

    /// A peer answering telnet with `version` as `identity`, and the heartbeat with `heartbeat`.
    fn fake_peer(
        version: i32,
        identity: &'static str,
        heartbeat: Option<StandardErrorCode>,
    ) -> Router {
        Router::new()
            .route(
                "/sync/telnet",
                get(move || async move {
                    let mut response = success_json(version);
                    response
                        .headers_mut()
                        .insert(HEADER_APP_INSTANCE_ID, HeaderValue::from_static(identity));
                    response
                }),
            )
            .route(
                "/sync/heartbeat",
                get(move || async move {
                    match heartbeat {
                        Some(code) => fail_response(code),
                        None => success_json(version).into_response(),
                    }
                }),
            )
    }

    #[tokio::test]
    async fn a_reachable_paired_peer_connects_in_one_pass() {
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

        let callback = Callback::new();
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::CONNECTED
        );
        let stored = desktop.stored("phone");
        assert_eq!(stored.connect_host_address.as_deref(), Some(LOOPBACK));
        assert_eq!(stored.connect_network_prefix_length, Some(8));
        assert_eq!(callback.version_relation(), VersionRelation::EqualTo);
        assert_eq!(callback.polling.current_fail_count(), 0);
    }

    #[tokio::test]
    async fn the_fast_probe_skips_another_device_and_the_race_finds_the_peer() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        // The freshest address refuses; the older one is the peer
        desktop.know(
            &phone,
            served.port,
            vec![host(REFUSING, 2), host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );
        assert_eq!(
            resolve(&desktop, "phone", Callback::new().manual()).await,
            sync_state::CONNECTED
        );
        assert_eq!(
            desktop.stored("phone").connect_host_address.as_deref(),
            Some(LOOPBACK)
        );

        // An address answering as another device is never taken
        let ghost = serve(fake_peer(VERSION_FOR_TESTS, "ghost", None)).await;
        desktop.know(
            &phone,
            ghost.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTING,
            None,
        );
        assert_eq!(
            resolve(&desktop, "phone", Callback::new().manual()).await,
            sync_state::DISCONNECTED
        );
    }

    const VERSION_FOR_TESTS: i32 = crate::net::sync_api::VERSION;

    #[tokio::test]
    async fn an_unreachable_peer_is_written_disconnected_once_and_backs_off() {
        let desktop = Device::new("desktop");
        let port = closed_port().await;
        desktop.know_as(
            "phone",
            port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTING,
            None,
        );

        let callback = Callback::new();
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::DISCONNECTED
        );
        assert_eq!(desktop.state_of("phone"), sync_state::DISCONNECTED);
        assert_eq!(callback.polling.current_fail_count(), 1);

        // Already DISCONNECTED: nothing is written
        let mut changes = desktop.dao.subscribe();
        changes.mark_unchanged();
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::DISCONNECTED
        );
        assert!(!changes.has_changed().unwrap());
        assert_eq!(callback.polling.current_fail_count(), 2);

        // A manual resolve never moves the backoff
        resolve(&desktop, "phone", callback.manual()).await;
        assert_eq!(callback.polling.current_fail_count(), 2);
    }

    #[tokio::test]
    async fn without_a_local_interface_nothing_is_probed() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTING,
            None,
        );
        desktop.interfaces.lock().unwrap().clear();

        assert_eq!(
            resolve(&desktop, "phone", Callback::new().manual()).await,
            sync_state::DISCONNECTED
        );
        assert_eq!(desktop.state_of("phone"), sync_state::DISCONNECTED);
        // The peer was never told about this device
        assert!(
            phone
                .dao
                .get_sync_runtime_info("desktop")
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn another_protocol_version_is_incompatible() {
        let desktop = Device::new("desktop");
        let older = serve(fake_peer(VERSION_FOR_TESTS - 1, "phone", None)).await;
        desktop.know_as(
            "phone",
            older.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );

        let callback = Callback::new();
        assert_eq!(
            resolve(&desktop, "phone", callback.manual()).await,
            sync_state::INCOMPATIBLE
        );
        assert_eq!(callback.version_relation(), VersionRelation::HigherThan);
        assert_eq!(
            desktop.stored("phone").connect_host_address.as_deref(),
            Some(LOOPBACK)
        );
    }

    #[tokio::test]
    async fn without_a_key_a_reachable_peer_waits_for_pairing() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );

        let callback = Callback::new();
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::UNVERIFIED
        );
        assert_eq!(
            desktop.stored("phone").connect_host_address.as_deref(),
            Some(LOOPBACK)
        );

        // Still there: stays UNVERIFIED without a write, and no backoff
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::UNVERIFIED
        );
        assert_eq!(callback.polling.current_fail_count(), 0);

        // Pairing saved the keys: the next pass connects
        desktop.pair(&phone);
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::CONNECTED
        );

        // Gone while unverified
        let desktop = Device::new("desktop");
        let port = closed_port().await;
        desktop.know_as(
            "phone",
            port,
            Vec::new(),
            sync_state::UNVERIFIED,
            Some(LOOPBACK),
        );
        assert_eq!(
            resolve(&desktop, "phone", Callback::new().manual()).await,
            sync_state::DISCONNECTED
        );
    }

    #[tokio::test]
    async fn a_peer_that_lost_this_device_s_key_is_unmatched_and_re_pairs() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.trust("phone", &phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            Vec::new(),
            sync_state::CONNECTING,
            Some(LOOPBACK),
        );

        assert_eq!(
            resolve(&desktop, "phone", Callback::new().manual()).await,
            sync_state::UNVERIFIED
        );
        assert!(!desktop.trusts("phone"), "the stale key is deleted");
    }

    /// The fake peer only answers plain heartbeats: no local interface, so nothing to
    /// advertise.
    #[tokio::test]
    async fn heartbeat_failures_map_to_states() {
        for (code, expected) in [
            (
                StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID,
                sync_state::DISCONNECTED,
            ),
            (StandardErrorCode::UNKNOWN_ERROR, sync_state::DISCONNECTED),
        ] {
            let desktop = Device::new("desktop");
            desktop.interfaces.lock().unwrap().clear();
            desktop.trust("phone", &Device::new("phone"));
            let peer = serve(fake_peer(VERSION_FOR_TESTS, "phone", Some(code))).await;
            desktop.know_as(
                "phone",
                peer.port,
                Vec::new(),
                sync_state::CONNECTING,
                Some(LOOPBACK),
            );
            assert_eq!(
                resolve(&desktop, "phone", Callback::new().manual()).await,
                expected,
                "{code:?}"
            );
            // At the address tried
            assert_eq!(
                desktop.stored("phone").connect_host_address.as_deref(),
                Some(LOOPBACK)
            );
        }

        // A heartbeat answered with another version
        let desktop = Device::new("desktop");
        desktop.interfaces.lock().unwrap().clear();
        desktop.trust("phone", &Device::new("phone"));
        let newer = serve(fake_peer(VERSION_FOR_TESTS + 1, "phone", None)).await;
        desktop.know_as(
            "phone",
            newer.port,
            Vec::new(),
            sync_state::CONNECTING,
            Some(LOOPBACK),
        );
        let callback = Callback::new();
        assert_eq!(
            resolve(&desktop, "phone", callback.manual()).await,
            sync_state::INCOMPATIBLE
        );
        assert_eq!(callback.version_relation(), VersionRelation::LowerThan);
    }

    #[tokio::test]
    async fn a_connected_peer_that_moved_is_switched_without_a_disconnect() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(REFUSING),
        );
        let changes = desktop.dao.subscribe();
        let before = *changes.borrow();

        let callback = Callback::new();
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::CONNECTED
        );
        assert_eq!(
            desktop.stored("phone").connect_host_address.as_deref(),
            Some(LOOPBACK)
        );
        // The successful switch writes CONNECTING and CONNECTED.
        assert_eq!(*changes.borrow(), before + 2);
        assert_eq!(callback.polling.current_fail_count(), 0);

        // Nothing reachable at all
        drop(served);
        let port = closed_port().await;
        desktop.know(
            &phone,
            port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        assert_eq!(
            resolve(&desktop, "phone", callback.polling()).await,
            sync_state::DISCONNECTED
        );
        assert_eq!(desktop.state_of("phone"), sync_state::DISCONNECTED);
        assert_eq!(callback.polling.current_fail_count(), 1);
    }

    #[tokio::test]
    async fn a_connected_peer_s_address_counts_even_when_evicted_from_its_list() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            vec![host(REFUSING, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let mut changes = desktop.dao.subscribe();
        changes.mark_unchanged();
        assert_eq!(
            resolve(&desktop, "phone", Callback::new().manual()).await,
            sync_state::CONNECTED
        );
        assert!(
            !changes.has_changed().unwrap(),
            "still connected: nothing written"
        );
    }

    #[tokio::test]
    async fn the_heartbeat_advertises_this_device_once_per_address_change() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            served.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let resolver = desktop.resolver();
        async fn pass_with(resolver: &SyncResolver, desktop: &Device) -> i32 {
            let info = desktop.stored("phone");
            resolver
                .resolve(&info, &Callback::new().manual())
                .await
                .unwrap()
        }
        let pass = |resolver| pass_with(resolver, &desktop);

        assert_eq!(pass(&resolver).await, sync_state::CONNECTED);
        assert_eq!(phone.state_of("desktop"), sync_state::CONNECTED);
        let advertised = resolver.last_advertised("phone").unwrap();
        assert_eq!(advertised[0].host_address, LOOPBACK);

        // The same address: a plain heartbeat, the peer's record is not rewritten
        let mut peer_changes = phone.dao.subscribe();
        peer_changes.mark_unchanged();
        pass(&resolver).await;
        assert!(!peer_changes.has_changed().unwrap());

        // A new local address (another prefix on the same subnet) is advertised again
        desktop.interfaces.lock().unwrap()[0].network_prefix_length = 16;
        pass(&resolver).await;
        assert_eq!(
            resolver.last_advertised("phone").unwrap()[0].network_prefix_length,
            16
        );

        // A failed heartbeat forgets it, so a reconnect advertises again
        drop(served);
        pass(&resolver).await;
        assert!(resolver.last_advertised("phone").is_none());
    }

    #[tokio::test]
    async fn an_event_for_a_removed_device_does_nothing_and_still_completes() {
        let desktop = Device::new("desktop");
        let resolver = desktop.resolver();
        let callback = Callback::new();
        let (on_complete, completed) = tokio::sync::oneshot::channel();
        let event = SyncEvent::Resolve {
            sync_runtime_info: desktop.know_as(
                "phone",
                1,
                Vec::new(),
                sync_state::UNVERIFIED,
                None,
            ),
            callback: ResolveCallback::new(
                callback.version_relation.clone(),
                None,
                Some(on_complete),
            ),
        };
        desktop.dao.delete_sync_runtime_info("phone").unwrap();
        resolver.emit_event(event).await;
        assert!(completed.await.is_err(), "completion is the dropped sender");
    }
}
