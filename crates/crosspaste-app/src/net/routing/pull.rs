//! Kotlin `PullRouting`'s HTTP endpoints for paste records.

use std::sync::Arc;

use axum::Router;
use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::paste::{PasteData, PasteItem, PasteType};
use crosspaste_storage::paste::SqlPasteDao;

use crate::config::PasteSyncConfig;
use crate::net::paste_client::HEADER_TARGET_APP_INSTANCE_ID;
use crate::net::plugin::encrypted_http_body::MAX_JSON_RESPONSE_PLAINTEXT_SIZE;
use crate::net::response::{AppInstanceId, fail_response, success_json};
use crate::sync::sync_manager::SyncManager;

const DEFAULT_BATCH_LIMIT: i64 = 10;
const MAX_BATCH_LIMIT: i64 = 50;

pub struct PullRouting {
    app_instance_id: String,
    paste_dao: Arc<SqlPasteDao>,
    sync_manager: Arc<SyncManager>,
    config: PasteSyncConfig,
    batch_byte_budget: usize,
}

pub fn pull_routing(routing: Arc<PullRouting>) -> Router {
    Router::new()
        .route("/pull/pasteBatchById", get(paste_batch_by_id))
        .route("/pull/pasteBatch", get(paste_batch))
        .route("/pull/paste", get(latest_paste))
        .with_state(routing)
}

/// Check the caller, target, and send permission before reading any paste data.
struct AuthorizedPull;

impl FromRequestParts<Arc<PullRouting>> for AuthorizedPull {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        routing: &Arc<PullRouting>,
    ) -> Result<Self, Self::Rejection> {
        let AppInstanceId(caller) = AppInstanceId::from_request_parts(parts, routing).await?;
        let target = parts
            .headers
            .get(HEADER_TARGET_APP_INSTANCE_ID)
            .and_then(|value| value.to_str().ok());
        if target != Some(routing.app_instance_id.as_str()) {
            return Err(fail_response(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID));
        }
        let handler = routing
            .sync_manager
            .get_sync_handler(&caller)
            .ok_or_else(|| fail_response(StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID))?;
        if !handler.current_sync_runtime_info().allow_send {
            return Err(fail_response(
                StandardErrorCode::SYNC_NOT_ALLOW_SEND_BY_USER,
            ));
        }
        Ok(Self)
    }
}

enum PullWindow {
    Latest,
    Recent { after_time: Option<i64>, limit: i64 },
    AfterId { after_id: i64, limit: i64 },
}

async fn paste_batch_by_id(
    State(routing): State<Arc<PullRouting>>,
    _: AuthorizedPull,
    uri: Uri,
) -> Response {
    let Some(after_id) = number_param(&uri, "afterId").filter(|&id| id >= 0) else {
        return (StatusCode::BAD_REQUEST, "Invalid afterId").into_response();
    };
    serve(
        routing,
        PullWindow::AfterId {
            after_id,
            limit: batch_limit(&uri),
        },
    )
    .await
}

async fn paste_batch(
    State(routing): State<Arc<PullRouting>>,
    _: AuthorizedPull,
    uri: Uri,
) -> Response {
    serve(
        routing,
        PullWindow::Recent {
            after_time: number_param(&uri, "createTime"),
            limit: batch_limit(&uri),
        },
    )
    .await
}

async fn latest_paste(State(routing): State<Arc<PullRouting>>, _: AuthorizedPull) -> Response {
    serve(routing, PullWindow::Latest).await
}

fn number_param(uri: &Uri, key: &str) -> Option<i64> {
    form_urlencoded::parse(uri.query()?.as_bytes())
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| value.parse().ok())
}

fn batch_limit(uri: &Uri) -> i64 {
    number_param(uri, "limit")
        .unwrap_or(DEFAULT_BATCH_LIMIT)
        .clamp(1, MAX_BATCH_LIMIT)
}

async fn serve(routing: Arc<PullRouting>, window: PullWindow) -> Response {
    // SQLite and serialization of a batch can both take time on the request path.
    match tokio::task::spawn_blocking(move || routing.respond(window)).await {
        Ok(response) => response,
        Err(error) => {
            tracing::error!("Pull worker failed: {error}");
            fail_response(StandardErrorCode::UNKNOWN_ERROR)
        }
    }
}

impl PullRouting {
    pub fn new(
        app_instance_id: String,
        paste_dao: Arc<SqlPasteDao>,
        sync_manager: Arc<SyncManager>,
        config: PasteSyncConfig,
    ) -> Self {
        Self {
            app_instance_id,
            paste_dao,
            sync_manager,
            config,
            batch_byte_budget: MAX_JSON_RESPONSE_PLAINTEXT_SIZE as usize,
        }
    }

    fn respond(&self, window: PullWindow) -> Response {
        let pastes = match window {
            PullWindow::Latest => self.paste_dao.get_recent_paste_data(None, 1),
            PullWindow::Recent { after_time, limit } => {
                self.paste_dao.get_recent_paste_data(after_time, limit)
            }
            PullWindow::AfterId { after_id, limit } => self
                .paste_dao
                .get_recent_paste_data_after_id(after_id, limit),
        };
        let pastes = match pastes {
            Ok(pastes) => pastes,
            Err(error) => {
                tracing::error!("Failed to read pastes for pull: {error}");
                return fail_response(StandardErrorCode::UNKNOWN_ERROR);
            }
        };
        // Kotlin applies the sender's sync policy after selecting the recent window.
        let mut allowed = pastes
            .iter()
            .filter(|paste| sync_allowed(paste, &self.config));
        if matches!(window, PullWindow::Latest) {
            return match allowed.next() {
                Some(paste) => success_json(paste),
                None => fail_response(StandardErrorCode::SYNC_PASTE_NOT_FOUND_DATA),
            };
        }
        match encode_batch(allowed, self.batch_byte_budget) {
            Ok(body) => ([(header::CONTENT_TYPE, "application/json")], body).into_response(),
            Err(error) => {
                tracing::error!("Failed to encode paste batch: {error}");
                fail_response(StandardErrorCode::UNKNOWN_ERROR)
            }
        }
    }
}

fn sync_allowed(paste: &PasteData, config: &PasteSyncConfig) -> bool {
    let type_enabled = match paste.paste_type() {
        PasteType::TEXT => config.enable_sync_text,
        PasteType::URL => config.enable_sync_url,
        PasteType::HTML => config.enable_sync_html,
        PasteType::RTF => config.enable_sync_rtf,
        PasteType::IMAGE => config.enable_sync_image,
        PasteType::FILE => config.enable_sync_file,
        PasteType::COLOR => config.enable_sync_color,
        _ => true,
    };
    if !type_enabled || !config.enabled_sync_file_size_limit {
        return type_enabled;
    }
    let max_file_size = paste
        .appear_items()
        .filter_map(|item| match item {
            PasteItem::Files(files) | PasteItem::Images(files) => Some(files.size),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    // Kotlin stores the threshold in MiB and treats equality as over the limit.
    max_file_size < config.max_sync_file_size.wrapping_mul(1024 * 1024)
}

/// Keep the newest prefix that fits in the UTF-8 JSON budget. Kotlin always retains the
/// first eligible item so a batch has the same single-item capacity as `/pull/paste`.
fn encode_batch<'a>(
    pastes: impl Iterator<Item = &'a PasteData>,
    max_bytes: usize,
) -> Result<Vec<u8>, serde_json::Error> {
    let mut body = vec![b'['];
    for paste in pastes {
        let item = serde_json::to_vec(paste)?;
        if body.len() > 1 {
            // Count the comma and closing bracket before adding the next item.
            if body.len() + item.len() + 2 > max_bytes {
                break;
            }
            body.push(b',');
        }
        body.extend(item);
    }
    body.push(b']');
    Ok(body)
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, Bytes, to_bytes};
    use axum::http::Request;
    use axum::middleware;
    use crosspaste_core::net::fail::FailResponse;
    use crosspaste_core::paste::{FilesPasteItem, paste_state};
    use crosspaste_storage::Database;
    use crosspaste_storage::path::UserDataPathProvider;
    use crosspaste_storage::sync::sync_state;
    use tower::ServiceExt;

    use super::*;
    use crate::net::HostAndPort;
    use crate::net::paste_client::{DEFAULT_TIMEOUT, HEADER_APP_INSTANCE_ID, PasteClient, Target};
    use crate::net::plugin::server_encryption::server_encryption;
    use crate::sync::test_support::{Device, LOOPBACK, serve, wait_until};

    const LOCAL: &str = "desktop";
    const CALLER: &str = "phone";

    struct Fixture {
        desktop: Device,
        routing: Arc<PullRouting>,
        router: Router,
    }

    impl Fixture {
        async fn new(config: PasteSyncConfig) -> Self {
            Self::with_batch_byte_budget(config, MAX_JSON_RESPONSE_PLAINTEXT_SIZE as usize).await
        }

        async fn with_batch_byte_budget(config: PasteSyncConfig, batch_byte_budget: usize) -> Self {
            let desktop = Device::new(LOCAL);
            desktop.know_as(CALLER, 1, Vec::new(), sync_state::DISCONNECTED, None);
            let manager = desktop.sync_manager();
            manager.start();
            wait_until(|| manager.get_sync_handler(CALLER).is_some()).await;
            let routing = Arc::new(PullRouting {
                app_instance_id: LOCAL.into(),
                paste_dao: Arc::new(SqlPasteDao::new(
                    desktop.app_info.clone(),
                    Arc::new(Database::open_in_memory().unwrap()),
                    Arc::new(UserDataPathProvider::new("unused".into())),
                )),
                sync_manager: manager,
                config,
                batch_byte_budget,
            });
            let router = pull_routing(routing.clone()).layer(middleware::from_fn_with_state(
                desktop.secure_store.clone(),
                server_encryption,
            ));
            Self {
                desktop,
                routing,
                router,
            }
        }

        fn insert(&self, paste: PasteData) -> i64 {
            self.routing
                .paste_dao
                .create_paste_data(&paste, None)
                .unwrap()
        }

        async fn request(
            &self,
            path: &str,
            caller: Option<&str>,
            target: Option<&str>,
        ) -> (StatusCode, Bytes) {
            let mut request = Request::get(path);
            if let Some(caller) = caller {
                request = request.header(HEADER_APP_INSTANCE_ID, caller);
            }
            if let Some(target) = target {
                request = request.header(HEADER_TARGET_APP_INSTANCE_ID, target);
            }
            let response = self
                .router
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            let status = response.status();
            (
                status,
                to_bytes(response.into_body(), usize::MAX).await.unwrap(),
            )
        }

        async fn get(&self, path: &str) -> (StatusCode, Bytes) {
            self.request(path, Some(CALLER), Some(LOCAL)).await
        }

        async fn batch(&self, path: &str) -> Vec<i64> {
            let (status, body) = self.get(path).await;
            assert_eq!(status, StatusCode::OK, "{body:?}");
            serde_json::from_slice::<Vec<PasteData>>(&body)
                .unwrap()
                .into_iter()
                .map(|paste| paste.id)
                .collect()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.routing.sync_manager.stop();
        }
    }

    fn paste(source: &str) -> PasteData {
        PasteData {
            app_instance_id: LOCAL.into(),
            source: Some(source.into()),
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        }
    }

    fn assert_failure((status, body): (StatusCode, Bytes), expected: StandardErrorCode) {
        assert!(status.is_client_error(), "{status}: {body:?}");
        let failure = serde_json::from_slice::<FailResponse>(&body).unwrap();
        assert_eq!(failure.error_code, expected.code());
    }

    #[tokio::test]
    async fn recent_windows_use_distinct_cursors_and_only_serve_loaded_local_pastes() {
        let f = Fixture::new(PasteSyncConfig::default()).await;
        let ids: Vec<_> = (1..=60)
            .map(|time| {
                f.insert(PasteData {
                    create_time: time,
                    ..paste("local")
                })
            })
            .collect();
        let newest = f.insert(PasteData {
            create_time: 1,
            ..paste("new id, old time")
        });
        f.insert(PasteData {
            app_instance_id: CALLER.into(),
            remote: true,
            ..paste("remote")
        });
        f.insert(PasteData {
            paste_state: paste_state::LOADING,
            ..paste("loading")
        });
        f.insert(PasteData {
            paste_state: paste_state::DELETED,
            ..paste("deleted")
        });

        let by_id: Vec<_> = std::iter::once(newest)
            .chain(ids.iter().rev().copied())
            .collect();
        assert_eq!(
            f.batch("/pull/pasteBatchById?afterId=0&limit=100").await,
            by_id[..50]
        );
        assert_eq!(
            f.batch(&format!("/pull/pasteBatchById?afterId={}", ids[54]))
                .await,
            by_id[..6]
        );
        assert!(
            f.batch(&format!("/pull/pasteBatchById?afterId={newest}"))
                .await
                .is_empty()
        );
        assert_eq!(
            f.batch("/pull/pasteBatch?createTime=%35%35").await,
            by_id[1..6]
        );
        assert_eq!(f.batch("/pull/pasteBatch").await, by_id[..10]);
        assert_eq!(
            f.batch("/pull/pasteBatch?createTime=invalid&limit=invalid")
                .await,
            by_id[..10]
        );
        assert_eq!(f.batch("/pull/pasteBatch?limit=0").await, [newest]);

        let (status, body) = f.get("/pull/paste").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<PasteData>(&body).unwrap().id,
            newest
        );
        for query in [
            "",
            "?afterId=-1",
            "?afterId=invalid",
            "?afterId=9223372036854775808",
        ] {
            let (status, body) = f.get(&format!("/pull/pasteBatchById{query}")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(body, "Invalid afterId");
        }
    }

    #[tokio::test]
    async fn every_paste_route_checks_caller_target_and_send_permission() {
        let f = Fixture::new(PasteSyncConfig::default()).await;
        let not_found = StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID;
        let paths = [
            "/pull/pasteBatchById?afterId=0",
            "/pull/pasteBatch",
            "/pull/paste",
        ];
        for path in paths {
            assert_failure(f.request(path, None, Some(LOCAL)).await, not_found);
            assert_failure(
                f.request(path, Some("unknown"), Some(LOCAL)).await,
                not_found,
            );
            for wrong_target in [None, Some("other")] {
                assert_failure(
                    f.request(path, Some("unknown"), wrong_target).await,
                    StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID,
                );
            }
        }
        assert_failure(
            f.get("/pull/paste").await,
            StandardErrorCode::SYNC_PASTE_NOT_FOUND_DATA,
        );

        let handler = f.routing.sync_manager.get_sync_handler(CALLER).unwrap();
        f.desktop
            .dao
            .update_allow_send(&crosspaste_storage::sync::SyncRuntimeInfo {
                allow_send: false,
                ..handler.current_sync_runtime_info()
            })
            .unwrap();
        wait_until(|| !handler.current_sync_runtime_info().allow_send).await;
        for path in paths {
            assert_failure(
                f.get(path).await,
                StandardErrorCode::SYNC_NOT_ALLOW_SEND_BY_USER,
            );
        }
        assert_failure(
            f.get("/pull/pasteBatchById?afterId=invalid").await,
            StandardErrorCode::SYNC_NOT_ALLOW_SEND_BY_USER,
        );
    }

    #[tokio::test]
    async fn batch_policy_filters_the_selected_window_and_applies_to_legacy_single_pull() {
        let f = Fixture::new(PasteSyncConfig {
            enable_sync_url: false,
            max_sync_file_size: 1,
            ..PasteSyncConfig::default()
        })
        .await;
        let file = |size| FilesPasteItem {
            identifiers: Vec::new(),
            count: 0,
            hash: String::new(),
            size,
            base_path: None,
            file_info_tree_map: Default::default(),
            relative_path_list: Vec::new(),
            extra_info: None,
        };
        let small = f.insert(PasteData {
            paste_type: PasteType::FILE.code,
            paste_appear_item: Some(PasteItem::Files(file(1024 * 1024 - 1))),
            ..paste("small file")
        });
        let text = f.insert(paste("text"));
        f.insert(PasteData {
            paste_type: PasteType::URL.code,
            ..paste("disabled URL")
        });
        let mut large = paste("text with a large attachment");
        large
            .paste_collection
            .paste_items
            .push(PasteItem::Images(file(1024 * 1024)));
        f.insert(large.clone());

        assert_eq!(
            f.batch("/pull/pasteBatchById?afterId=0").await,
            [text, small]
        );
        assert_eq!(f.batch("/pull/pasteBatch").await, [text, small]);
        assert!(
            f.batch("/pull/pasteBatchById?afterId=0&limit=2")
                .await
                .is_empty()
        );
        assert_failure(
            f.get("/pull/paste").await,
            StandardErrorCode::SYNC_PASTE_NOT_FOUND_DATA,
        );

        let unlimited = Fixture::new(PasteSyncConfig {
            enabled_sync_file_size_limit: false,
            ..f.routing.config.clone()
        })
        .await;
        let large_id = unlimited.insert(large);
        assert_eq!(
            unlimited.batch("/pull/pasteBatchById?afterId=0").await,
            [large_id]
        );
        assert_eq!(unlimited.batch("/pull/pasteBatch").await, [large_id]);
    }

    #[test]
    fn byte_budget_keeps_the_newest_utf8_prefix_including_one_oversized_first_item() {
        let pastes = [paste("first"), paste(&"大".repeat(100)), paste("third")];
        let first_two = serde_json::to_vec(&pastes[..2]).unwrap();
        assert_eq!(
            encode_batch(pastes.iter(), first_two.len()).unwrap(),
            first_two
        );
        let first = serde_json::to_vec(&pastes[..1]).unwrap();
        assert_eq!(
            encode_batch(pastes.iter(), first_two.len() - 1).unwrap(),
            first
        );
        assert_eq!(encode_batch(pastes.iter(), 2).unwrap(), first);
        assert_eq!(encode_batch(pastes[..0].iter(), 2).unwrap(), b"[]");
    }

    #[tokio::test]
    async fn both_batch_routes_trim_to_the_same_byte_budget() {
        let f = Fixture::with_batch_byte_budget(PasteSyncConfig::default(), 512).await;
        f.insert(paste("old enough to fit on its own"));
        f.insert(paste(&"大".repeat(200)));
        let newest = f.insert(paste("newest"));

        for path in ["/pull/pasteBatchById?afterId=0", "/pull/pasteBatch"] {
            let (status, body) = f.get(path).await;
            assert_eq!(status, StatusCode::OK);
            assert!(body.len() <= 512);
            let pastes: Vec<PasteData> = serde_json::from_slice(&body).unwrap();
            assert_eq!(pastes.len(), 1);
            assert_eq!(pastes[0].id, newest);
        }
    }

    #[tokio::test]
    async fn paste_client_decrypts_all_three_response_shapes() {
        let f = Fixture::new(PasteSyncConfig::default()).await;
        let phone = Device::new(CALLER);
        f.desktop.pair(&phone);
        let id = f.insert(paste("encrypted paste"));
        let server = serve(f.router.clone()).await;
        let address = HostAndPort::new(LOOPBACK, server.port);
        let client = PasteClient::new(CALLER.into(), phone.secure_store.clone());
        let target = Some(Target {
            app_instance_id: LOCAL,
            secure: true,
        });
        for path in [
            "pull/pasteBatchById?afterId=0",
            "pull/pasteBatch",
            "pull/paste",
        ] {
            let response = client
                .get(target, &address.url(path), DEFAULT_TIMEOUT)
                .await
                .unwrap();
            assert_eq!(response.status, StatusCode::OK);
            if path == "pull/paste" {
                assert_eq!(
                    serde_json::from_slice::<PasteData>(&response.body)
                        .unwrap()
                        .id,
                    id
                );
            } else {
                let batch = serde_json::from_slice::<Vec<PasteData>>(&response.body).unwrap();
                assert_eq!(batch.len(), 1);
                assert_eq!(batch[0].id, id);
            }
        }
    }
}
