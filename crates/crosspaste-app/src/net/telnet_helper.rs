//! Port of Kotlin `TelnetHelper` and `TelnetResult`: probing a peer's `/sync/telnet` for its
//! protocol version and identity, one address or a race over several.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_core::net::sync_info_header;
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use reqwest::StatusCode;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

use crate::net::HostAndPort;
use crate::net::network_interface::NetworkInterfaceService;
use crate::net::paste_client::{HEADER_APP_INSTANCE_ID, PasteClient};
use crate::net::sync_api::{VersionRelation, parse_version_relation};
use crate::net::sync_info_advertiser::SyncInfoAdvertiser;
use crate::net::sync_info_factory::SyncInfoFactory;

pub const FAST_TIMEOUT: Duration = Duration::from_millis(500);
pub const SLOW_TIMEOUT: Duration = Duration::from_millis(2000);

/// What a `/sync/telnet` probe learned: the peer's protocol version relation, and the identity
/// it answered with (`None` from an older peer that does not send it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelnetResult {
    pub version_relation: VersionRelation,
    pub peer_app_instance_id: Option<String>,
}

impl TelnetResult {
    /// Whether this peer may be a connection candidate for `expected`. The identity is
    /// unauthenticated and only filters candidates (the encrypted heartbeat grants trust): an
    /// unknown identity is admitted, only a different one is refused, which is another device
    /// now holding a historical address. `None` disables the filter.
    pub fn identity_accepted(&self, expected: Option<&str>) -> bool {
        match (expected, &self.peer_app_instance_id) {
            (Some(expected), Some(peer)) => peer == expected,
            _ => true,
        }
    }
}

pub struct TelnetHelper {
    advertiser: SyncInfoAdvertiser,
    paste_client: Arc<PasteClient>,
    /// The address set last advertised to each probed address, so each peer is told once
    /// and again when this device's address changes or the peer listens on a different port.
    /// The peer's identity is only known from the response.
    last_advertised: Mutex<HashMap<HostAndPort, Vec<HostInfo>>>,
}

impl TelnetHelper {
    pub fn new(
        network_interface_service: Arc<NetworkInterfaceService>,
        paste_client: Arc<PasteClient>,
        sync_info_factory: Arc<SyncInfoFactory>,
    ) -> Self {
        Self {
            advertiser: SyncInfoAdvertiser::new(network_interface_service, sync_info_factory),
            paste_client,
            last_advertised: Mutex::default(),
        }
    }

    /// Probes every address at once and returns the first that answers with an accepted
    /// identity, or `None` when none does within `timeout`. Returns as soon as every probe
    /// has failed, without waiting out the timeout; the losing probes are dropped.
    pub async fn switch_host(
        &self,
        host_info_list: &[HostInfo],
        port: u16,
        expected_app_instance_id: Option<&str>,
        timeout: Duration,
    ) -> Option<(HostInfo, TelnetResult)> {
        if host_info_list.is_empty() {
            return None;
        }
        let mut probes: FuturesUnordered<_> = host_info_list
            .iter()
            .map(|host_info| async move {
                let result = self.telnet(&host_info.host_address, port, timeout).await;
                (host_info, result)
            })
            .collect();
        let race = async {
            while let Some((host_info, result)) = probes.next().await {
                let Some(result) = result else { continue };
                // Filtered inside the race: a reachable device with the wrong identity must
                // not win over the right one.
                if result.identity_accepted(expected_app_instance_id) {
                    return Some((host_info.clone(), result));
                }
                tracing::info!(
                    "switchHost skip {}:{port} identity mismatch ({:?} != {:?})",
                    host_info.host_address,
                    result.peer_app_instance_id,
                    expected_app_instance_id
                );
            }
            None
        };
        tokio::time::timeout(timeout, race).await.ok().flatten()
    }

    /// Probes one address. `None` when it does not answer 200 with a version in time.
    pub async fn telnet(
        &self,
        host_address: &str,
        port: u16,
        timeout: Duration,
    ) -> Option<TelnetResult> {
        self.probe(host_address, port, timeout, true).await
    }

    /// Check the version without sending another discovery hint back to the candidate.
    pub async fn probe_endpoint(&self, address: &HostAndPort) -> Option<TelnetResult> {
        self.probe(&address.host, address.port, FAST_TIMEOUT, false)
            .await
    }

    async fn probe(
        &self,
        host_address: &str,
        port: u16,
        timeout: Duration,
        advertise: bool,
    ) -> Option<TelnetResult> {
        let host_and_port = HostAndPort::new(host_address, port);
        // Tell the peer where to reach this device back: only the address(es) on its subnet,
        // and only when they differ from what it was last told. Best-effort: a missing hint
        // never turns a reachable host into an unreachable one.
        let advertise_host_info = if advertise {
            self.advertiser.subnet_matched_host_info(host_address)
        } else {
            Vec::new()
        };
        let already_advertised = self
            .last_advertised
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&host_and_port)
            == Some(&advertise_host_info);
        let advertise_header = if advertise_host_info.is_empty() || already_advertised {
            None
        } else {
            self.advertiser
                .build_header(advertise_host_info.clone())
                .await
        };
        let mut headers = HeaderMap::new();
        if let Some(value) = advertise_header
            .as_deref()
            .and_then(|header| HeaderValue::from_str(header).ok())
        {
            headers.insert(HeaderName::from_static(sync_info_header::HEADER), value);
        }

        let url = host_and_port.url("sync/telnet");
        let response = match self
            .paste_client
            .get_with_headers(None, headers, &url, timeout)
            .await
        {
            Ok(response) => response,
            Err(e) => {
                tracing::debug!("telnet {host_address} fail: {e:?}");
                return None;
            }
        };
        // A 200 is the norm on every poll; any other status means the host answered
        // abnormally, which "no reachable host" alone would hide.
        if response.status == StatusCode::OK {
            tracing::debug!("telnet status {} {host_and_port}", response.status);
        } else {
            tracing::info!("telnet status {} {host_and_port}", response.status);
            return None;
        }
        // Delivered only on a 200 that carried the header, so a failed probe re-advertises.
        if advertise_header.is_some() {
            self.last_advertised
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(host_and_port, advertise_host_info);
        }
        let version_relation = parse_version_relation(&response.body)?;
        let peer_app_instance_id = response
            .headers
            .get(HEADER_APP_INSTANCE_ID)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        Some(TelnetResult {
            version_relation,
            peer_app_instance_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use axum::Router;
    use axum::http::HeaderMap as AxumHeaderMap;
    use axum::http::StatusCode as AxumStatusCode;
    use axum::response::IntoResponse;
    use axum::routing::get;

    use super::*;
    use crate::net::sync_api::VERSION;
    use crate::sync::test_support::{Device, LOOPBACK, REFUSING, closed_port, host, serve};

    fn telnet_helper(device: &Device) -> TelnetHelper {
        TelnetHelper::new(
            device.network_interface_service.clone(),
            Arc::new(PasteClient::new(
                device.id().to_owned(),
                device.secure_store.clone(),
            )),
            device.sync_info_factory.clone(),
        )
    }

    /// A peer answering `body` with `status`, as `identity`, recording the hints it is sent.
    fn peer(
        status: AxumStatusCode,
        body: impl Into<String>,
        identity: Option<&'static str>,
        hints: Arc<Mutex<Vec<Option<String>>>>,
    ) -> Router {
        let body = body.into();
        Router::new().route(
            "/sync/telnet",
            get(move |headers: AxumHeaderMap| async move {
                let hint = headers
                    .get(sync_info_header::HEADER)
                    .map(|value| value.to_str().unwrap().to_owned());
                hints.lock().unwrap().push(hint);
                let mut response = (status, body).into_response();
                if let Some(identity) = identity {
                    response
                        .headers_mut()
                        .insert(HEADER_APP_INSTANCE_ID, HeaderValue::from_static(identity));
                }
                response
            }),
        )
    }

    fn version_body() -> String {
        VERSION.to_string()
    }

    #[tokio::test]
    async fn telnet_reads_the_version_and_identity() {
        let desktop = Device::new("desktop");
        let helper = telnet_helper(&desktop);
        let hints = Arc::default();
        let phone = serve(peer(
            AxumStatusCode::OK,
            version_body(),
            Some("phone"),
            hints,
        ))
        .await;
        assert_eq!(
            helper.telnet(LOOPBACK, phone.port, FAST_TIMEOUT).await,
            Some(TelnetResult {
                version_relation: VersionRelation::EqualTo,
                peer_app_instance_id: Some("phone".into()),
            })
        );

        let older = serve(peer(AxumStatusCode::OK, "2", None, Arc::default())).await;
        assert_eq!(
            helper.telnet(LOOPBACK, older.port, FAST_TIMEOUT).await,
            Some(TelnetResult {
                version_relation: VersionRelation::HigherThan,
                peer_app_instance_id: None,
            })
        );
    }

    #[tokio::test]
    async fn telnet_fails_without_a_200_version() {
        let desktop = Device::new("desktop");
        let helper = telnet_helper(&desktop);
        let not_found = serve(peer(AxumStatusCode::NOT_FOUND, "3", None, Arc::default())).await;
        assert_eq!(
            helper.telnet(LOOPBACK, not_found.port, FAST_TIMEOUT).await,
            None
        );
        let text = serve(peer(AxumStatusCode::OK, "hello", None, Arc::default())).await;
        assert_eq!(helper.telnet(LOOPBACK, text.port, FAST_TIMEOUT).await, None);
        let closed = closed_port().await;
        assert_eq!(helper.telnet(LOOPBACK, closed, FAST_TIMEOUT).await, None);
    }

    #[tokio::test]
    async fn telnet_advertises_this_device_once_per_address_change() {
        let desktop = Device::new("desktop");
        let served = desktop.serve().await;
        let helper = telnet_helper(&desktop);
        let hints: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
        let phone = serve(peer(
            AxumStatusCode::OK,
            version_body(),
            None,
            hints.clone(),
        ))
        .await;

        helper
            .telnet(LOOPBACK, phone.port, FAST_TIMEOUT)
            .await
            .unwrap();
        helper
            .telnet(LOOPBACK, phone.port, FAST_TIMEOUT)
            .await
            .unwrap();
        desktop.interfaces.lock().unwrap()[0].network_prefix_length = 16;
        helper
            .telnet(LOOPBACK, phone.port, FAST_TIMEOUT)
            .await
            .unwrap();
        let new_port = serve(peer(
            AxumStatusCode::OK,
            version_body(),
            None,
            hints.clone(),
        ))
        .await;
        helper
            .telnet(LOOPBACK, new_port.port, FAST_TIMEOUT)
            .await
            .unwrap();

        let hints = hints.lock().unwrap().clone();
        assert_eq!(hints.len(), 4);
        let first = sync_info_header::decode(hints[0].as_deref().unwrap()).unwrap();
        assert_eq!(first.app_info.app_instance_id, "desktop");
        assert_eq!(first.endpoint_info.port, i32::from(served.port));
        assert_eq!(first.endpoint_info.host_info_list[0].host_address, LOOPBACK);
        assert_eq!(hints[1], None, "unchanged: not sent again");
        assert_eq!(
            hints[2], hints[3],
            "new destination port receives the current hint"
        );
        let third = sync_info_header::decode(hints[2].as_deref().unwrap()).unwrap();
        assert_eq!(
            third.endpoint_info.host_info_list[0].network_prefix_length,
            16
        );
    }

    #[tokio::test]
    async fn telnet_advertises_nothing_across_subnets() {
        let desktop = Device::new("desktop");
        desktop.interfaces.lock().unwrap()[0].host_address = "10.0.0.5".into();
        let helper = telnet_helper(&desktop);
        let hints: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
        let phone = serve(peer(
            AxumStatusCode::OK,
            version_body(),
            None,
            hints.clone(),
        ))
        .await;
        helper
            .telnet(LOOPBACK, phone.port, FAST_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(hints.lock().unwrap().clone(), vec![None]);
    }

    #[tokio::test]
    async fn switch_host_takes_the_first_accepted_identity() {
        let desktop = Device::new("desktop");
        let helper = telnet_helper(&desktop);
        assert_eq!(helper.switch_host(&[], 1, None, FAST_TIMEOUT).await, None);

        let phone = serve(peer(
            AxumStatusCode::OK,
            version_body(),
            Some("phone"),
            Arc::default(),
        ))
        .await;
        let hosts = [host(REFUSING, 2), host(LOOPBACK, 1)];
        let (found, result) = helper
            .switch_host(&hosts, phone.port, Some("phone"), SLOW_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(found.host_address, LOOPBACK);
        assert_eq!(result.version_relation, VersionRelation::EqualTo);

        // Another device at the address is refused; an unknown identity is admitted
        assert_eq!(
            helper
                .switch_host(&hosts, phone.port, Some("tablet"), SLOW_TIMEOUT)
                .await,
            None
        );
        let old = serve(peer(
            AxumStatusCode::OK,
            version_body(),
            None,
            Arc::default(),
        ))
        .await;
        assert!(
            helper
                .switch_host(&hosts, old.port, Some("tablet"), SLOW_TIMEOUT)
                .await
                .is_some()
        );
    }

    #[tokio::test]
    async fn switch_host_returns_once_every_probe_failed() {
        let desktop = Device::new("desktop");
        let helper = telnet_helper(&desktop);
        let closed = closed_port().await;
        let started = Instant::now();
        let hosts = [host(REFUSING, 2), host(LOOPBACK, 1)];
        assert_eq!(
            helper
                .switch_host(&hosts, closed, None, Duration::from_secs(30))
                .await,
            None
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn identity_filter() {
        let result = |peer: Option<&str>| TelnetResult {
            version_relation: VersionRelation::EqualTo,
            peer_app_instance_id: peer.map(str::to_owned),
        };
        assert!(result(Some("a")).identity_accepted(Some("a")));
        assert!(!result(Some("b")).identity_accepted(Some("a")));
        assert!(result(None).identity_accepted(Some("a")));
        assert!(result(Some("b")).identity_accepted(None));
    }
}
