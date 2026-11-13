//! The composition module (Kotlin `DesktopModule` and its Koin modules): wires every
//! long-lived service, grouped like the Kotlin modules, and owns the start and shutdown orders.
//!
//! Construction order: `bootstrap` has already resolved the identity and key pair (Kotlin's
//! pre-Koin startup); everything below only reads them.

use std::io;
use std::sync::Arc;

use crosspaste_crypto::pairing::{PROTOCOL_VERSION, Spake2PakeProvider};

use crate::app_info_factory::{PAIRING_VERSION, create_app_info};
use crate::bootstrap::Bootstrap;
use crate::endpoint_info_factory::EndpointInfoFactory;
use crate::net::client_api::pairing_v3::PairingV3ClientApi;
use crate::net::client_api::pull::PullClientApi;
use crate::net::client_api::sync::SyncClientApi;
use crate::net::network_interface::{DiscoverySelection, NetworkInterfaceService};
use crate::net::paste_client::PasteClient;
use crate::net::routing::paste::PasteRouting;
use crate::net::routing::pull::PullRouting;
use crate::net::routing::sync::SyncRouting;
use crate::net::server::{PasteServer, server_module};
use crate::net::sync_info_factory::SyncInfoFactory;
use crate::net::telnet_helper::TelnetHelper;
use crate::pairing::acceptance_window::PairingAcceptanceWindow;
use crate::pairing::protocol_service::{PairingProtocolV3Service, PairingV3Timings};
use crate::pairing::rate_limiter::PairingRateLimiter;
use crate::pairing::receipt_cache::PairingReceiptCache;
use crate::pairing::session_store::PairingSessionStore;
use crate::pairing::system_clock;
use crate::paths;
use crate::platform_utils::platform;
use crate::secure::SecureStore;
use crate::sync::paste_pull_service::PastePullService;
use crate::sync::paste_pull_trigger::PastePullTrigger;
use crate::sync::push_session_manager::{PushSessionManager, SWEEP_INTERVAL};
use crate::sync::sync_manager::SyncManager;
use crate::sync::sync_resolver::SyncResolver;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::secure::SqlSecureDao;
use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;
use crosspaste_storage::{DB_NAME, Database};

/// The services this run created.
pub struct AppModule {
    pub pairing_protocol_v3_service: Arc<PairingProtocolV3Service>,
    pub sync_client_api: Arc<SyncClientApi>,
    sync_manager: Arc<SyncManager>,
    paste_pull_trigger: PastePullTrigger,
    push_sessions: Arc<PushSessionManager>,
    push_sweep: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    )>,
    paste_server: PasteServer,
}

impl AppModule {
    /// Fails only when the database cannot be opened, created, or migrated.
    pub fn new(bootstrap: Bootstrap) -> Result<Self, crosspaste_storage::Error> {
        let clock = system_clock();
        let app_info = create_app_info(bootstrap.app_instance_id);

        // SQL module
        let database = Arc::new(Database::open(&bootstrap.data_dir.join(DB_NAME))?);
        let sync_runtime_info_dao = Arc::new(SqlSyncRuntimeInfoDao::new(database.clone()));
        let user_data_path_provider = Arc::new(UserDataPathProvider::new(paths::storage_root(
            &bootstrap.user_dir,
            &bootstrap.config,
        )));
        let paste_dao = Arc::new(SqlPasteDao::new(
            app_info.clone(),
            database.clone(),
            user_data_path_provider.clone(),
        ));

        // App module. Kotlin's `EndpointInfoFactory` reads the port from the lazily created
        // paste server; here the server publishes it on this channel once it listens.
        let (server_port, server_port_receiver) = tokio::sync::watch::channel(0);
        let endpoint_info_factory =
            EndpointInfoFactory::new(server_port_receiver, platform().clone());

        // Security module
        let secure_store = Arc::new(SecureStore::new(
            Arc::new(bootstrap.secure_key_pair),
            Arc::new(SqlSecureDao::new(database)),
        ));

        // Network module: discovery and self-description
        let network_interface_service =
            Arc::new(NetworkInterfaceService::new(DiscoverySelection {
                enable_discovery: bootstrap.config.enable_discovery,
                use_network_interfaces: bootstrap.config.use_network_interfaces.clone(),
            }));
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            app_info.clone(),
            endpoint_info_factory,
        ));

        // Network module: client
        let paste_client = Arc::new(PasteClient::new(
            app_info.app_instance_id.clone(),
            secure_store.clone(),
        ));
        let pairing_v3_client_api = Arc::new(PairingV3ClientApi::new(paste_client.clone()));
        let sync_client_api = Arc::new(SyncClientApi::new(paste_client.clone()));
        let pull_client_api =
            PullClientApi::new(paste_client.clone(), bootstrap.config.enable_encrypt_sync);
        let telnet_helper = Arc::new(TelnetHelper::new(
            network_interface_service.clone(),
            paste_client,
            sync_info_factory.clone(),
        ));

        // Sync module
        let sync_resolver = Arc::new(SyncResolver::new(
            network_interface_service.clone(),
            secure_store.clone(),
            sync_client_api.clone(),
            sync_info_factory.clone(),
            sync_runtime_info_dao.clone(),
            telnet_helper,
        ));
        let sync_manager = Arc::new(SyncManager::new(sync_resolver, sync_runtime_info_dao));
        let paste_pull_service = Arc::new(PastePullService::new(
            paste_dao.clone(),
            pull_client_api,
            sync_manager.clone(),
            bootstrap.config.max_non_file_paste_size,
        ));
        let paste_pull_trigger = PastePullTrigger::new(
            sync_manager.clone(),
            paste_pull_service,
            bootstrap.config.enable_auto_paste_pull,
        );

        // Network module: pairing v3. Kotlin `PairingCapabilityFlag`: one immutable
        // snapshot for the process, derived from the advertised pairing version.
        let pairing_v3_enabled = PAIRING_VERSION >= PROTOCOL_VERSION;
        let pairing_protocol_v3_service = Arc::new(PairingProtocolV3Service::new(
            app_info.clone(),
            pairing_v3_client_api,
            Arc::new(Spake2PakeProvider::new()),
            Arc::new(PairingReceiptCache::with_defaults(clock.clone())),
            Arc::new(PairingRateLimiter::with_defaults(clock.clone())),
            secure_store.clone(),
            Arc::new(PairingSessionStore::with_defaults(clock.clone())),
            Arc::new(PairingAcceptanceWindow::with_defaults(clock.clone())),
            Arc::new(move || pairing_v3_enabled),
            PairingV3Timings::default(),
            clock,
        ));

        // Network module: server
        let pull_routing = Arc::new(PullRouting::new(
            app_info.app_instance_id.clone(),
            paste_dao.clone(),
            sync_manager.clone(),
            bootstrap.config.paste_sync,
        ));
        let push_sessions = Arc::new(PushSessionManager::new(
            paste_dao.clone(),
            user_data_path_provider,
            secure_store.secure_key_pair().clone(),
        ));
        let paste_routing = Arc::new(PasteRouting::new(
            app_info.app_instance_id.clone(),
            sync_manager.clone(),
            paste_dao,
            bootstrap.config.max_non_file_paste_size,
            push_sessions.clone(),
        ));
        let sync_routing = Arc::new(SyncRouting {
            app_info,
            network_interface_service,
            secure_store: secure_store.clone(),
            sync_info_factory,
            sync_manager: sync_manager.clone(),
        });
        let paste_server = PasteServer::new(
            bootstrap.config.port,
            server_module(
                pairing_protocol_v3_service.clone(),
                secure_store,
                sync_routing,
                pull_routing,
                paste_routing,
            ),
            server_port,
        );

        Ok(Self {
            pairing_protocol_v3_service,
            sync_client_api,
            sync_manager,
            paste_pull_trigger,
            push_sessions,
            push_sweep: None,
            paste_server,
        })
    }

    /// Kotlin `startApplication()`. Its order: pasteboard service, sync manager, pull trigger,
    /// paste server, CLI server, mDNS, clean scheduler. The sync manager's first heartbeats that advertise this device's
    /// address wait for the server's port.
    /// In headless mode a server that cannot bind fails startup, as in Kotlin (the GUI keeps
    /// running without it).
    /// Returns the port the paste server bound, which differs from the configured one after a
    /// fallback.
    pub async fn start(&mut self) -> io::Result<u16> {
        if self.push_sweep.is_none() {
            let push_sessions = self.push_sessions.clone();
            match tokio::task::spawn_blocking(move || push_sessions.recover_interrupted()).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(%error, "Failed to recover interrupted receives"),
                Err(error) => tracing::warn!(%error, "Push recovery worker failed"),
            }
        }
        self.sync_manager.start();
        self.paste_pull_trigger.start();
        let port = self.paste_server.start().await?;
        if self.push_sweep.is_some() {
            return Ok(port);
        }
        let (stop, mut stopped) = tokio::sync::oneshot::channel();
        let push_sessions = self.push_sessions.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut stopped => break,
                    _ = tokio::time::sleep(SWEEP_INTERVAL) => {
                        let push_sessions = push_sessions.clone();
                        if let Err(error) = tokio::task::spawn_blocking(move || push_sessions.sweep_expired()).await {
                            tracing::warn!(%error, "Push sweep worker failed");
                        }
                    }
                }
            }
        });
        self.push_sweep = Some((stop, task));
        Ok(port)
    }

    /// Kotlin `shutdownAllServices()`. Its order: task executor, renderer, pasteboard, mDNS,
    /// paste server, CLI server, MCP server, pull trigger, sync manager.
    pub async fn shutdown(&mut self) {
        self.paste_server.stop().await;
        if let Some((stop, task)) = self.push_sweep.take() {
            let _ = stop.send(());
            let _ = task.await;
        }
        let push_sessions = self.push_sessions.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || push_sessions.stop()).await {
            tracing::warn!(%error, "Push shutdown worker failed");
        }
        self.paste_pull_trigger.stop().await;
        self.sync_manager.stop();
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crosspaste_core::exception::StandardErrorCode;
    use crosspaste_core::net::fail::FailResponse;
    use crosspaste_crypto::SecureKeyPair;

    use crate::config::AppConfig;

    use super::*;

    /// A started module serves the pairing routes on the port it reports, and stops serving on
    /// shutdown. No platform key store is touched: the key pair is generated here.
    #[tokio::test]
    async fn starts_serves_and_shuts_down() {
        let data_dir = tempfile::tempdir().unwrap();
        let mut app = AppModule::new(Bootstrap {
            user_dir: PathBuf::from("unused"),
            data_dir: data_dir.path().to_path_buf(),
            app_instance_id: "module-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            config: AppConfig {
                port: 0,
                ..AppConfig::default()
            },
        })
        .unwrap();
        let port = app.start().await.unwrap();
        assert_ne!(port, 0);

        // A new client per request: a pooled connection would outlive the shutdown and fail
        // as a closed connection, not a refused one.
        let cancel = || {
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .post(format!("http://127.0.0.1:{port}/sync/pairing/v3/cancel"))
                .header("appInstanceId", "peer")
                .json(&serde_json::json!({"sessionId": "AAAAAAAAAAAAAAAAAAAAAA=="}))
                .send()
        };
        assert_eq!(cancel().await.unwrap().status(), 200);

        let pull = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!(
                "http://127.0.0.1:{port}/pull/pasteBatchById?afterId=0"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(pull.status(), 400);
        assert_eq!(
            pull.json::<FailResponse>().await.unwrap().error_code,
            StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID.code(),
        );

        app.shutdown().await;
        let error = cancel().await.unwrap_err();
        assert!(error.is_connect(), "{error}");
    }

    #[tokio::test]
    async fn starts_when_interrupted_receive_cleanup_fails() {
        let data_dir = tempfile::tempdir().unwrap();
        let mut app = AppModule::new(Bootstrap {
            user_dir: data_dir.path().to_path_buf(),
            data_dir: data_dir.path().to_path_buf(),
            app_instance_id: "module-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            config: AppConfig {
                port: 0,
                ..AppConfig::default()
            },
        })
        .unwrap();
        let database = Arc::new(Database::open(&data_dir.path().join(DB_NAME)).unwrap());
        let dao = SqlPasteDao::new(
            create_app_info("module-test".into()),
            database.clone(),
            Arc::new(UserDataPathProvider::new(data_dir.path().to_path_buf())),
        );
        let id = dao
            .create_paste_data(
                &crosspaste_core::paste::PasteData {
                    app_instance_id: "phone".into(),
                    remote: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        database
            .connection()
            .execute_batch(
                "CREATE TRIGGER fail_startup_cleanup BEFORE UPDATE OF pasteState ON PasteDataEntity
BEGIN SELECT RAISE(ABORT, 'injected startup cleanup failure'); END;",
            )
            .unwrap();

        assert_ne!(app.start().await.unwrap(), 0);
        assert!(dao.get_loading_paste_data(id).unwrap().is_some());
        app.shutdown().await;
    }
}
