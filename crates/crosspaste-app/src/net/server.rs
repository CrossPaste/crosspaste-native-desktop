//! Ports of Kotlin `DefaultServerModule.installModules` ([`server_module`]) and
//! `PasteServer` / `DesktopPasteServer` ([`PasteServer`]).
//!
//! Pairing v3, sync liveness, paste transfers, and authenticated WebSockets.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::connect_info::Connected;
use axum::extract::{ConnectInfo, Request};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::serve::IncomingStream;
use tokio::net::TcpListener;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

use crate::net::plugin::server_encryption::server_encryption;
use crate::net::routing::pairing_v3::pairing_v3_routing_with_sync;
use crate::net::routing::paste::{PasteRouting, paste_routing};
use crate::net::routing::pull::{PullRouting, pull_routing};
use crate::net::routing::sync::{SyncRouting, sync_routing};
use crate::net::ws::{WsClientConnector, ws_routing};
use crate::pairing::lock;
use crate::pairing::protocol_service::PairingProtocolV3Service;
use crate::pairing::version_coordinator::PairingVersionCoordinator;
use crate::secure::SecureStore;

/// How long `stop` waits for in-flight requests before dropping them (Ktor's default stop
/// grace period plus timeout).
const STOP_TIMEOUT: Duration = Duration::from_secs(1);

/// Local TCP socket address that accepted a connection, attached to request extensions by
/// [`PasteServer`] so `/sync/syncInfo` can identify which local interface a hostname-dialed
/// request arrived on (Kotlin `#5386`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalAddr(pub SocketAddr);

#[derive(Debug, Clone, Copy)]
struct ConnectionAddrs {
    remote: SocketAddr,
    local: Option<SocketAddr>,
}

impl Connected<IncomingStream<'_, TcpListener>> for ConnectionAddrs {
    fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
        Self {
            remote: *stream.remote_addr(),
            local: stream.io().local_addr().ok(),
        }
    }
}

/// Every route the paste server serves, behind the body encryption (Kotlin's
/// `ServerEncryptPlugin` and `ServerDecryptPlugin`, installed for every route).
pub fn server_module(
    pairing_protocol_v3_service: Arc<PairingProtocolV3Service>,
    secure_store: Arc<SecureStore>,
    sync: Arc<SyncRouting>,
    pull: Arc<PullRouting>,
    paste: Arc<PasteRouting>,
    ws_connector: WsClientConnector,
) -> Router {
    let version_coordinator = sync
        .version_coordinator
        .clone()
        .unwrap_or_else(|| Arc::new(PairingVersionCoordinator::new()));
    Router::new()
        .merge(sync_routing(sync.clone()))
        .merge(pairing_v3_routing_with_sync(
            pairing_protocol_v3_service,
            version_coordinator,
            Some(sync),
        ))
        .merge(pull_routing(pull))
        .merge(paste_routing(paste))
        .merge(ws_routing(ws_connector))
        .layer(middleware::from_fn_with_state(
            secure_store,
            server_encryption,
        ))
        .layer(middleware::from_fn(attach_connection_addrs))
        .layer(middleware::from_fn(log_request))
}

async fn attach_connection_addrs(mut request: Request, next: Next) -> Response {
    if let Some(ConnectInfo(addrs)) = request
        .extensions()
        .get::<ConnectInfo<ConnectionAddrs>>()
        .copied()
    {
        request.extensions_mut().insert(ConnectInfo(addrs.remote));
        if let Some(local) = addrs.local {
            request.extensions_mut().insert(LocalAddr(local));
        }
    }
    next.run(request).await
}

async fn log_request(request: Request, next: Next) -> Response {
    tracing::debug!(
        "Received request: {} {} {:?}",
        request.method(),
        request.uri(),
        request.headers().get(axum::http::header::CONTENT_TYPE)
    );
    next.run(request).await
}

struct Running {
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

pub struct PasteServer {
    configured_port: i32,
    router: Router,
    /// Kotlin `portFlow`: the bound port, published once the server listens.
    port: watch::Sender<u16>,
    running: Mutex<Option<Running>>,
}

impl PasteServer {
    pub fn new(configured_port: i32, router: Router, port: watch::Sender<u16>) -> Self {
        Self {
            configured_port,
            router,
            port,
            running: Mutex::default(),
        }
    }

    /// Binds every IPv4 interface on the configured port, or on a random port when that one
    /// is taken, and serves in the background. Returns the bound port.
    pub async fn start(&self) -> io::Result<u16> {
        let configured_port = u16::try_from(self.configured_port).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid server port {}", self.configured_port),
            )
        })?;
        let listener = match bind(configured_port).await {
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
                tracing::warn!("Port {configured_port} is already in use, retrying on random port");
                bind(0).await?
            }
            result => result?,
        };
        let port = listener.local_addr()?.port();
        self.port.send_replace(port);
        let (shutdown, shutdown_signal) = oneshot::channel();
        let service = self
            .router
            .clone()
            .into_make_service_with_connect_info::<ConnectionAddrs>();
        let task = tokio::spawn(async move {
            let served = axum::serve(listener, service)
                .with_graceful_shutdown(async {
                    let _ = shutdown_signal.await;
                })
                .await;
            if let Err(e) = served {
                tracing::error!("paste server failed: {e}");
            }
        });
        let previous = lock(&self.running).replace(Running { shutdown, task });
        debug_assert!(previous.is_none(), "the paste server was started twice");
        tracing::info!("Server started at port {port}");
        Ok(port)
    }

    /// Stops accepting connections and waits briefly for in-flight requests.
    pub async fn stop(&self) {
        let Some(mut running) = lock(&self.running).take() else {
            return;
        };
        let _ = running.shutdown.send(());
        if tokio::time::timeout(STOP_TIMEOUT, &mut running.task)
            .await
            .is_err()
        {
            running.task.abort();
        }
        tracing::info!("Server stopped");
    }
}

async fn bind(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await
}

#[cfg(test)]
mod tests {
    use crosspaste_core::dto::pairing_v3::{PairingIntentV3, PairingOfferV3};
    use crosspaste_core::exception::StandardErrorCode;
    use crosspaste_core::net::fail::FailResponse;
    use crosspaste_crypto::SecureKeyPair;
    use crosspaste_crypto::pairing::{PairingV3InitiatorEngine, Spake2PakeProvider};
    use serde_json::{Value, json};

    use super::*;
    use crate::net::HostAndPort;
    use crate::net::client_api::pairing_v3::PairingV3ClientApi;
    use crate::net::paste_client::PasteClient;
    use crate::pairing::protocol_service::PairingV3PinResult;
    use crate::pairing::protocol_service::PairingV3StartResult;
    use crate::pairing::test_support::{Options, service};

    const ACCEPTOR_ID: &str = "acceptor-app";
    const INITIATOR_ID: &str = "initiator-app";

    /// A plain client that, like `PasteClient`, ignores any proxy configured on this machine.
    fn http() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    fn http_transport(app_instance_id: &str) -> Arc<PairingV3ClientApi> {
        Arc::new(PairingV3ClientApi::new(Arc::new(PasteClient::new(
            app_instance_id.into(),
            Arc::new(SecureStore::in_memory()),
        ))))
    }

    /// An acceptor behind a running paste server on a random port.
    struct Acceptor {
        server: PasteServer,
        service: Arc<PairingProtocolV3Service>,
        secure_io: Arc<crosspaste_storage::secure::SqlSecureDao>,
        sync_runtime_info_dao: Arc<crosspaste_storage::sync::SqlSyncRuntimeInfoDao>,
        to: HostAndPort,
    }

    async fn acceptor() -> Acceptor {
        let (service, secure_io, key_pair) =
            service(ACCEPTOR_ID, Options::default(), http_transport(ACCEPTOR_ID));
        let secure_store = Arc::new(SecureStore::new(key_pair, secure_io.clone()));
        let sync = crate::net::routing::sync::test_support::fixture_with_pairing(
            ACCEPTOR_ID,
            secure_store.clone(),
            true,
            true,
            service.acceptance_window().clone(),
        );
        let paths = Arc::new(crosspaste_storage::path::UserDataPathProvider::new(
            "unused".into(),
        ));
        let paste_dao = Arc::new(crosspaste_storage::paste::SqlPasteDao::new(
            sync.routing.app_info.clone(),
            Arc::new(crosspaste_storage::Database::open_in_memory().unwrap()),
            paths.clone(),
        ));
        let pull = Arc::new(PullRouting::new(
            ACCEPTOR_ID.into(),
            paste_dao.clone(),
            sync.routing.sync_manager.clone(),
            crate::config::PasteSyncConfig::default(),
        ));
        let paste = Arc::new(PasteRouting::new(
            ACCEPTOR_ID.into(),
            sync.routing.sync_manager.clone(),
            paste_dao.clone(),
            8,
            Arc::new(crate::sync::push_session_manager::PushSessionManager::new(
                paste_dao,
                paths,
                secure_store.secure_key_pair().clone(),
                &crate::config::AppConfig::default(),
            )),
        ));
        let ws_connector = WsClientConnector::new(
            sync.routing.app_info.clone(),
            secure_store.clone(),
            Arc::default(),
        );
        let sync_runtime_info_dao = sync.sync_runtime_info_dao.clone();
        let server = PasteServer::new(
            0,
            server_module(
                service.clone(),
                secure_store,
                sync.routing,
                pull,
                paste,
                ws_connector,
            ),
            sync.port,
        );
        let port = server.start().await.unwrap();
        Acceptor {
            server,
            service,
            secure_io,
            sync_runtime_info_dao,
            to: HostAndPort::new("127.0.0.1", port),
        }
    }

    impl Acceptor {
        fn displayed_pin(&self) -> String {
            let cards = self.service.session_store().subscribe_ui_sessions();
            let card = cards.borrow().iter().find_map(|card| card.pin.clone());
            card.expect("no PIN on screen")
        }

        /// Posts `body` as is, with the caller header when given.
        async fn post(
            &self,
            endpoint: &str,
            caller: Option<&str>,
            content_type: &str,
            body: String,
        ) -> (u16, String) {
            let mut request = http()
                .post(self.to.url(&format!("sync/pairing/v3/{endpoint}")))
                .header("content-type", content_type)
                .body(body);
            if let Some(caller) = caller {
                request = request.header("appInstanceId", caller);
            }
            let response = request.send().await.unwrap();
            (response.status().as_u16(), response.text().await.unwrap())
        }

        async fn post_json(&self, endpoint: &str, body: &Value) -> (u16, String) {
            self.post(
                endpoint,
                Some(INITIATOR_ID),
                "application/json",
                body.to_string(),
            )
            .await
        }
    }

    /// What a refused request receives.
    fn fail(code: StandardErrorCode) -> (u16, String) {
        let body = FailResponse {
            error_code: code.code(),
            message: code.name().into(),
        };
        (400, serde_json::to_string(&body).unwrap())
    }

    fn signed_intent() -> PairingIntentV3 {
        let mut engine = PairingV3InitiatorEngine::new(
            INITIATOR_ID.into(),
            Arc::new(SecureKeyPair::generate()),
            Arc::new(Spake2PakeProvider::new()),
        );
        engine.create_intent(ACCEPTOR_ID, "Phone").unwrap()
    }

    #[tokio::test]
    async fn initiator_pairs_with_the_acceptor_over_http() {
        let acceptor = acceptor().await;
        let (initiator, initiator_io, _) = service(
            INITIATOR_ID,
            Options::default(),
            http_transport(INITIATOR_ID),
        );

        let started = initiator
            .start_pairing(ACCEPTOR_ID, "Acceptor", &acceptor.to)
            .await;
        let PairingV3StartResult::Started { session_id, .. } = started else {
            panic!("not started: {started:?}");
        };
        let result = initiator
            .submit_pin(&session_id, &acceptor.displayed_pin(), &acceptor.to)
            .await;

        assert_eq!(
            result,
            PairingV3PinResult::Paired {
                peer_app_instance_id: ACCEPTOR_ID.into()
            }
        );
        assert!(
            acceptor
                .secure_io
                .exist_crypt_public_key(INITIATOR_ID)
                .unwrap()
        );
        assert!(initiator_io.exist_crypt_public_key(ACCEPTOR_ID).unwrap());
    }

    /// Kotlin `PairingV3UiController.startPairing`: the initiator first asks the acceptor to show
    /// its pairing code, which opens the window its intent needs.
    #[tokio::test]
    async fn show_pairing_code_opens_the_window_for_the_initiator() {
        let acceptor = acceptor().await;
        acceptor.service.acceptance_window().close();
        let (initiator, _, _) = service(
            INITIATOR_ID,
            Options::default(),
            http_transport(INITIATOR_ID),
        );

        let refused = initiator
            .start_pairing(ACCEPTOR_ID, "Acceptor", &acceptor.to)
            .await;
        assert_eq!(
            refused,
            PairingV3StartResult::Refused(
                crosspaste_core::dto::pairing_v3::PairingV3ErrorCode::PairingDisabled
            )
        );

        let shown = http()
            .get(acceptor.to.url("sync/showPairingCode"))
            .header("appInstanceId", INITIATOR_ID)
            .send()
            .await
            .unwrap();
        assert_eq!(shown.status(), 200);
        let started = initiator
            .start_pairing(ACCEPTOR_ID, "Acceptor", &acceptor.to)
            .await;
        let PairingV3StartResult::Started { session_id, .. } = started else {
            panic!("not started: {started:?}");
        };
        let result = initiator
            .submit_pin(&session_id, &acceptor.displayed_pin(), &acceptor.to)
            .await;
        assert_eq!(
            result,
            PairingV3PinResult::Paired {
                peer_app_instance_id: ACCEPTOR_ID.into()
            }
        );
    }

    #[tokio::test]
    async fn unknown_intent_fields_are_ignored() {
        let acceptor = acceptor().await;
        let mut intent = serde_json::to_value(signed_intent()).unwrap();
        intent["fieldFromTheFuture"] = json!({"nested": [1, 2]});

        let (status, body) = acceptor.post_json("intent", &intent).await;
        assert_eq!(status, 200, "{body}");
        let offer: PairingOfferV3 = serde_json::from_str(&body).unwrap();
        assert_eq!(offer.initiator_app_instance_id, INITIATOR_ID);
    }

    #[tokio::test]
    async fn refusals_carry_the_pairing_error_code() {
        let acceptor = acceptor().await;
        acceptor.service.acceptance_window().close();
        let intent = serde_json::to_value(signed_intent()).unwrap();
        assert_eq!(
            acceptor.post_json("intent", &intent).await,
            fail(StandardErrorCode::PAIRING_DISABLED)
        );
    }

    #[tokio::test]
    async fn malformed_requests_are_refused_per_endpoint() {
        let acceptor = acceptor().await;
        let cases = [
            ("intent", StandardErrorCode::PAIRING_IDENTITY_INVALID),
            ("proof", StandardErrorCode::PAIRING_PROOF_INVALID),
            ("commit", StandardErrorCode::PAIRING_PROOF_INVALID),
            ("cancel", StandardErrorCode::PAIRING_SESSION_NOT_FOUND),
        ];
        for (endpoint, code) in cases {
            let caller = Some(INITIATOR_ID);
            let broken = acceptor
                .post(endpoint, caller, "application/json", "{".into())
                .await;
            assert_eq!(broken, fail(code), "{endpoint}");
            let not_json = acceptor
                .post(endpoint, caller, "text/plain", "{}".into())
                .await;
            assert_eq!(not_json, fail(code), "{endpoint}");
            let anonymous = acceptor
                .post(endpoint, None, "application/json", "{}".into())
                .await;
            assert_eq!(
                anonymous,
                fail(StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID),
                "{endpoint}"
            );
        }
        let unknown = acceptor
            .post(
                "nothing",
                Some(INITIATOR_ID),
                "application/json",
                "{}".into(),
            )
            .await;
        assert_eq!(unknown.0, 404);
    }

    #[tokio::test]
    async fn cancel_answers_with_an_empty_success() {
        let acceptor = acceptor().await;
        let cancel = json!({"sessionId": "AAAAAAAAAAAAAAAAAAAAAA=="});
        assert_eq!(
            acceptor.post_json("cancel", &cancel).await,
            (200, String::new())
        );
    }

    #[tokio::test]
    async fn taken_port_falls_back_to_a_random_one() {
        let taken = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await.unwrap();
        let taken_port = taken.local_addr().unwrap().port();
        let (port_sender, published) = watch::channel(0);
        let server = PasteServer::new(i32::from(taken_port), Router::new(), port_sender);
        let port = server.start().await.unwrap();
        assert_ne!(port, taken_port);
        assert_eq!(*published.borrow(), port, "the bound port is published");
        server.stop().await;
    }

    #[tokio::test]
    async fn invalid_port_fails_startup() {
        let error = PasteServer::new(70_000, Router::new(), watch::channel(0).0)
            .start()
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[tokio::test]
    async fn stopped_server_refuses_connections() {
        let acceptor = acceptor().await;
        acceptor.server.stop().await;
        let error = http()
            .post(acceptor.to.url("sync/pairing/v3/cancel"))
            .send()
            .await
            .unwrap_err();
        assert!(error.is_connect(), "{error}");
    }

    #[tokio::test]
    async fn pairing_v3_commit_registers_peer_immediately_from_sync_info_header() {
        use crate::app_info_factory::create_app_info;
        use crate::endpoint_info_factory::EndpointInfoFactory;
        use crate::net::network_interface::{
            DiscoverySelection, NetworkInterfaceInfo, NetworkInterfaceService,
        };
        use crate::net::sync_info_advertiser::SyncInfoAdvertiser;
        use crate::net::sync_info_factory::SyncInfoFactory;
        use crate::platform_utils::platform;

        let acceptor = acceptor().await;
        let (_port_tx, port_rx) = watch::channel(16789u16);
        let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: true,
                use_network_interfaces: "[]".into(),
            },
            Box::new(|| {
                vec![NetworkInterfaceInfo {
                    name: "en0".into(),
                    network_prefix_length: 24,
                    host_address: "192.168.10.55".into(),
                    is_likely_virtual: false,
                    kind: Default::default(),
                }]
            }),
        ));
        let advertiser = Arc::new(SyncInfoAdvertiser::new(
            interfaces,
            Arc::new(SyncInfoFactory::new(
                create_app_info(INITIATOR_ID.into()),
                EndpointInfoFactory::new(port_rx, platform().clone())
                    .with_device_id(format!("device-{INITIATOR_ID}")),
            )),
        ));
        let transport = Arc::new(
            PairingV3ClientApi::new(Arc::new(PasteClient::new(
                INITIATOR_ID.into(),
                Arc::new(SecureStore::in_memory()),
            )))
            .with_sync_info_advertiser(advertiser),
        );
        let (initiator, _, _) = service(INITIATOR_ID, Options::default(), transport);

        let PairingV3StartResult::Started { session_id, .. } = initiator
            .start_pairing(ACCEPTOR_ID, "Acceptor", &acceptor.to)
            .await
        else {
            panic!("expected started");
        };
        let result = initiator
            .submit_pin(&session_id, &acceptor.displayed_pin(), &acceptor.to)
            .await;
        assert_eq!(
            result,
            PairingV3PinResult::Paired {
                peer_app_instance_id: ACCEPTOR_ID.into()
            }
        );

        let registered = acceptor
            .sync_runtime_info_dao
            .get_sync_runtime_info(INITIATOR_ID)
            .unwrap()
            .expect("acceptor must immediately register initiator SyncInfo on commit");
        assert_eq!(registered.port, 16789);
        assert_eq!(registered.host_info_list.len(), 1);
        assert_eq!(registered.host_info_list[0].host_address, "192.168.10.55");
        acceptor.server.stop().await;
    }
}
