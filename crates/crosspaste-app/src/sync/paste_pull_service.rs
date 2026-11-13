//! Pulls one recent window for a connected peer and commits its receipts to local history.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};

use crate::net::HostAndPort;
use crate::net::client_api::pull::PullClientApi;
use crate::net::sync_api::VersionRelation;
use crate::striped_mutex::StripedMutex;
use crate::sync::sync_manager::SyncManager;

const MAX_PULL_BATCH_LIMIT: usize = 50;

pub struct PastePullService {
    paste_dao: Arc<SqlPasteDao>,
    pull_client: PullClientApi,
    sync_manager: Arc<SyncManager>,
    max_non_file_paste_bytes: i64,
    pull_mutex: StripedMutex,
    /// Retry the ID route when a legacy peer changes version or endpoint.
    legacy_peers: Mutex<HashMap<String, (String, HostAndPort)>>,
}

impl PastePullService {
    pub fn new(
        paste_dao: Arc<SqlPasteDao>,
        pull_client: PullClientApi,
        sync_manager: Arc<SyncManager>,
        max_non_file_paste_size: i64,
    ) -> Self {
        Self {
            paste_dao,
            pull_client,
            sync_manager,
            max_non_file_paste_bytes: max_non_file_paste_size.max(0).saturating_mul(1024 * 1024),
            pull_mutex: StripedMutex::default(),
            legacy_peers: Mutex::default(),
        }
    }

    pub async fn pull_device(&self, peer: &str) {
        let guard = self.pull_mutex.lock_owned(peer).await;
        let Some(handler) = self.sync_manager.get_sync_handler(peer) else {
            return;
        };
        if !can_pull_from(&handler.current_sync_runtime_info())
            || handler.current_version_relation() != VersionRelation::EqualTo
        {
            return;
        }
        if handler.get_connect_host_address().await.is_none() {
            return;
        }
        let info = handler.current_sync_runtime_info();
        if !can_pull_from(&info) || handler.current_version_relation() != VersionRelation::EqualTo {
            return;
        }
        let (Some(host), Ok(port)) = (info.connect_host_address, u16::try_from(info.port)) else {
            return;
        };
        let dao = self.paste_dao.clone();
        let peer_id = peer.to_owned();
        let after_id = match tokio::task::spawn_blocking(move || dao.pull_after_id(&peer_id)).await
        {
            Ok(Ok(Some(after_id))) => after_id,
            Ok(Ok(None)) => return,
            Ok(Err(error)) => {
                tracing::warn!("Failed to read the pull cursor for {peer}: {error}");
                return;
            }
            Err(error) => {
                tracing::warn!("Pull cursor worker for {peer} failed: {error}");
                return;
            }
        };

        let address = HostAndPort::new(host, port);
        let endpoint = (info.app_version, address);
        let legacy = {
            let mut peers = self
                .legacy_peers
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if peers.get(peer) == Some(&endpoint) {
                true
            } else {
                peers.remove(peer);
                false
            }
        };
        let mut result = self
            .pull_client
            .pull_paste_batch(
                peer,
                &endpoint.1,
                (!legacy).then_some(after_id),
                MAX_PULL_BATCH_LIMIT,
            )
            .await;
        if !legacy
            && result.as_ref().err().and_then(|error| error.error_code())
                == Some(StandardErrorCode::NOT_FOUND_API.code())
        {
            result = self
                .pull_client
                .pull_paste_batch(peer, &endpoint.1, None, MAX_PULL_BATCH_LIMIT)
                .await;
            self.legacy_peers
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(peer.to_owned(), endpoint);
        }
        let mut pastes = match result {
            Ok(pastes) => pastes,
            Err(error) => {
                tracing::warn!("Failed to pull pastes from {peer}: {error:?}");
                return;
            }
        };
        pastes.truncate(MAX_PULL_BATCH_LIMIT);
        if pastes.is_empty() {
            return;
        }
        pastes.sort_by_key(|paste| paste.id);
        pastes.dedup_by_key(|paste| paste.id);
        let dao = self.paste_dao.clone();
        let peer_id = peer.to_owned();
        let max_bytes = self.max_non_file_paste_bytes;
        match tokio::task::spawn_blocking(move || {
            // A blocking SQLite operation can finish after its async worker is cancelled.
            let _guard = guard;
            receive_batch(&dao, &peer_id, pastes, max_bytes)
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!("Failed to store the pull batch from {peer}: {error}"),
            Err(error) => tracing::warn!("Pull receive worker for {peer} failed: {error}"),
        }
    }
}

pub(super) fn can_pull_from(info: &SyncRuntimeInfo) -> bool {
    info.connect_state == sync_state::CONNECTED && info.allow_receive
}

fn receive_batch(
    dao: &SqlPasteDao,
    peer: &str,
    mut pastes: Vec<PasteData>,
    max_non_file_bytes: i64,
) -> Result<(), crosspaste_storage::Error> {
    let ids: Vec<_> = pastes.iter().map(|paste| paste.id).collect();
    let selected = dao.reserve_pull_receipts(peer, &ids)?;
    pastes.retain(|paste| selected.contains(&paste.id));
    // Keep the order of the remote IDs in local history, independent of the peer's clock.
    let first_time = now_epoch_millis() - pastes.len() as i64 + 1;
    for (index, mut paste) in pastes.into_iter().enumerate() {
        paste.app_instance_id = peer.to_owned();
        paste.remote = true;
        paste.create_time = first_time + index as i64;
        let mut file_items = paste
            .appear_items()
            .filter(|item| is_file_item(item))
            .peekable();
        let requires_download = paste.is_file_type() || file_items.peek().is_some();
        let keep = if !paste.has_valid_content() || file_items.any(|item| !item.is_valid()) {
            tracing::debug!(
                peer,
                remote_paste_id = paste.id,
                "Discarding pulled paste with invalid content"
            );
            false
        } else if paste
            .appear_items()
            .any(|item| !is_file_item(item) && item.size() > max_non_file_bytes)
        {
            tracing::debug!(
                peer,
                remote_paste_id = paste.id,
                max_non_file_bytes,
                "Discarding pulled paste with an oversized non-file item"
            );
            false
        } else if requires_download {
            // The pending ID keeps the item eligible once file downloads are supported.
            continue;
        } else {
            true
        };
        dao.complete_pull_receipt(&paste, keep)?;
    }
    Ok(())
}

fn is_file_item(item: &PasteItem) -> bool {
    matches!(item, PasteItem::Files(_) | PasteItem::Images(_))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::http::{StatusCode, Uri};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use crosspaste_core::paste::{FileInfoTree, PasteType, create, paste_state};
    use crosspaste_storage::Database;
    use crosspaste_storage::path::UserDataPathProvider;
    use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;

    use super::*;
    use crate::config::PasteSyncConfig;
    use crate::net::paste_client::PasteClient;
    use crate::net::response::{fail_response, success_json};
    use crate::net::routing::pull::{PullRouting, pull_routing};
    use crate::sync::paste_pull_trigger::PastePullTrigger;
    use crate::sync::test_support::{Device, LOOPBACK, host, wait_until};

    fn paste_dao(device: &Device, database: Arc<Database>) -> Arc<SqlPasteDao> {
        Arc::new(SqlPasteDao::new(
            device.app_info.clone(),
            database,
            Arc::new(UserDataPathProvider::new("unused".into())),
        ))
    }

    fn text(owner: &str, id: i64) -> PasteData {
        PasteData {
            id,
            app_instance_id: owner.into(),
            paste_appear_item: Some(PasteItem::Text(create::text(
                Vec::new(),
                format!("paste {id}"),
                None,
            ))),
            paste_type: PasteType::TEXT.code,
            ..PasteData::default()
        }
    }

    fn file_paste(id: i64, image: bool) -> PasteData {
        let item = create::files(
            Vec::new(),
            None,
            vec!["image.png".into()],
            [(
                "image.png".into(),
                FileInfoTree::File {
                    size: 3,
                    hash: "hash".into(),
                },
            )]
            .into_iter()
            .collect(),
            None,
        );
        let (paste_type, item) = if image {
            (PasteType::IMAGE, PasteItem::Images(item))
        } else {
            (PasteType::FILE, PasteItem::Files(item))
        };
        PasteData {
            id,
            paste_type: paste_type.code,
            paste_appear_item: Some(item),
            ..PasteData::default()
        }
    }

    fn service(
        device: &Device,
        dao: Arc<SqlPasteDao>,
        manager: Arc<SyncManager>,
        secure: bool,
    ) -> Arc<PastePullService> {
        let client = Arc::new(PasteClient::new(
            device.id().into(),
            device.secure_store.clone(),
        ));
        Arc::new(PastePullService::new(
            dao,
            PullClientApi::new(client, secure),
            manager,
            8,
        ))
    }

    #[tokio::test]
    async fn first_connection_and_reconnect_pull_a_bounded_encrypted_window() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let local = paste_dao(&desktop, desktop.database.clone());
        let remote = paste_dao(&phone, phone.database.clone());
        for id in 1..=55 {
            remote
                .create_paste_data(&text(phone.id(), id), Some(paste_state::LOADED))
                .unwrap();
        }
        phone.know_as(desktop.id(), 1, Vec::new(), sync_state::DISCONNECTED, None);
        let phone_manager = phone.sync_manager();
        phone_manager.start();
        wait_until(|| phone_manager.get_sync_handler(desktop.id()).is_some()).await;
        let server = phone
            .serve_routes(
                phone_manager.clone(),
                pull_routing(Arc::new(PullRouting::new(
                    phone.id().into(),
                    remote.clone(),
                    phone_manager.clone(),
                    PasteSyncConfig::default(),
                ))),
            )
            .await;

        desktop.know(
            &phone,
            server.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );
        let manager = desktop.sync_manager();
        let service = service(&desktop, local.clone(), manager.clone(), true);
        let mut trigger = PastePullTrigger::new(manager.clone(), service, true);
        manager.start();
        trigger.start();
        wait_until(|| local.pull_after_id(phone.id()).unwrap() == Some(55)).await;
        let rows = local.get_paste_data_list(60).unwrap();
        assert_eq!(rows.len(), 50);
        for (row, id) in rows.iter().zip((6..=55).rev()) {
            assert_eq!(
                row.paste_appear_item,
                text(phone.id(), id).paste_appear_item
            );
            assert!(row.remote && row.app_instance_id == phone.id());
        }

        // The peer stops listening, and a normal resolve takes it offline.
        drop(server);
        let handler = manager.get_sync_handler(phone.id()).unwrap();
        handler.force_resolve();
        wait_until(|| desktop.state_of(phone.id()) == sync_state::DISCONNECTED).await;
        remote
            .create_paste_data(&text(phone.id(), 56), Some(paste_state::LOADED))
            .unwrap();
        let server = phone
            .serve_routes(
                phone_manager.clone(),
                pull_routing(Arc::new(PullRouting::new(
                    phone.id().into(),
                    remote,
                    phone_manager.clone(),
                    PasteSyncConfig::default(),
                ))),
            )
            .await;
        desktop.know(
            &phone,
            server.port,
            vec![host(LOOPBACK, 2)],
            sync_state::DISCONNECTED,
            None,
        );
        handler.force_resolve();
        wait_until(|| local.pull_after_id(phone.id()).unwrap() == Some(56)).await;
        let rows = local.get_paste_data_list(60).unwrap();
        assert_eq!(rows.len(), 51);
        assert_eq!(
            rows[0].paste_appear_item,
            text(phone.id(), 56).paste_appear_item
        );
        trigger.stop().await;
        manager.stop();
        phone_manager.stop();
    }

    #[tokio::test]
    async fn legacy_fallback_is_cached_and_only_used_for_a_missing_route() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let local = paste_dao(&desktop, desktop.database.clone());
        let manager = desktop.sync_manager();
        let id_calls = Arc::new(AtomicUsize::new(0));
        let legacy_calls = Arc::new(AtomicUsize::new(0));
        let server = phone
            .serve_routes(
                phone.sync_manager(),
                Router::new()
                    .route(
                        "/pull/pasteBatchById",
                        get({
                            let calls = id_calls.clone();
                            move || {
                                let calls = calls.clone();
                                async move {
                                    match calls.fetch_add(1, Ordering::Relaxed) {
                                        0 => StatusCode::NOT_FOUND.into_response(),
                                        1 => fail_response(
                                            StandardErrorCode::SYNC_NOT_ALLOW_SEND_BY_USER,
                                        ),
                                        2 => {
                                            tokio::time::sleep(
                                                crate::net::paste_client::DEFAULT_TIMEOUT * 2,
                                            )
                                            .await;
                                            StatusCode::NOT_FOUND.into_response()
                                        }
                                        _ => success_json(vec![text("another-identity", 42)]),
                                    }
                                }
                            }
                        }),
                    )
                    .route(
                        "/pull/pasteBatch",
                        get({
                            let calls = legacy_calls.clone();
                            move |uri: Uri| {
                                let calls = calls.clone();
                                async move {
                                    assert_eq!(uri.query(), Some("limit=50"));
                                    calls.fetch_add(1, Ordering::Relaxed);
                                    success_json(vec![text("another-identity", 41)])
                                }
                            }
                        }),
                    ),
            )
            .await;

        desktop.know(
            &phone,
            server.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        manager.start();
        wait_until(|| manager.get_sync_handler(phone.id()).is_some()).await;
        let pull = service(&desktop, local.clone(), manager.clone(), false);
        let mut disabled = PastePullTrigger::new(manager.clone(), pull.clone(), false);
        disabled.start();
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        assert_eq!(id_calls.load(Ordering::Relaxed), 0);
        assert_eq!(legacy_calls.load(Ordering::Relaxed), 0);
        pull.pull_device(phone.id()).await;
        pull.pull_device(phone.id()).await;
        assert_eq!(id_calls.load(Ordering::Relaxed), 1);
        assert_eq!(legacy_calls.load(Ordering::Relaxed), 2);
        let stored = local.get_paste_data_list(5).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].app_instance_id, phone.id());

        // A changed peer version invalidates the old route capability cache.
        let mut updated = phone.sync_info_factory.create_sync_info(Vec::new()).await;
        updated.app_info.app_version = "2.0.0".into();
        desktop
            .dao
            .insert_or_update_sync_info(&updated, None)
            .unwrap();
        wait_until(|| {
            manager
                .get_sync_handler(phone.id())
                .unwrap()
                .current_sync_runtime_info()
                .app_version
                == "2.0.0"
        })
        .await;
        pull.pull_device(phone.id()).await;
        pull.pull_device(phone.id()).await;
        assert_eq!(id_calls.load(Ordering::Relaxed), 3);
        assert_eq!(legacy_calls.load(Ordering::Relaxed), 2);
        assert_eq!(local.pull_after_id(phone.id()).unwrap(), Some(41));
        pull.pull_device(phone.id()).await;
        assert_eq!(local.pull_after_id(phone.id()).unwrap(), Some(42));
        desktop
            .dao
            .update_allow_receive(&SyncRuntimeInfo {
                allow_receive: false,
                ..desktop.stored(phone.id())
            })
            .unwrap();
        // Also recheck the stored setting if the device-list watcher has yet to see the change.
        pull.pull_device(phone.id()).await;
        assert_eq!(id_calls.load(Ordering::Relaxed), 4);
        assert_eq!(legacy_calls.load(Ordering::Relaxed), 2);
        manager.stop();
    }

    #[tokio::test]
    async fn legacy_history_without_a_receipt_blocks_initial_pull_until_a_baseline_exists() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let local = paste_dao(&desktop, desktop.database.clone());
        let existing = local
            .create_paste_data(
                &PasteData {
                    remote: true,
                    ..text(phone.id(), 42)
                },
                Some(paste_state::LOADED),
            )
            .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let server = phone
            .serve_routes(
                phone.sync_manager(),
                Router::new().route(
                    "/pull/pasteBatchById",
                    get({
                        let calls = calls.clone();
                        move || {
                            calls.fetch_add(1, Ordering::Relaxed);
                            async { success_json(vec![text("phone", 42)]) }
                        }
                    }),
                ),
            )
            .await;
        desktop.know(
            &phone,
            server.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        desktop.know_as("new-peer", 1, Vec::new(), sync_state::DISCONNECTED, None);
        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| manager.get_sync_handler(phone.id()).is_some()).await;
        let pull = service(&desktop, local.clone(), manager.clone(), false);

        pull.pull_device(phone.id()).await;
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(local.get_paste_data_list(10).unwrap().len(), 1);
        assert_eq!(local.pull_after_id(phone.id()).unwrap(), None);
        local.mark_delete_paste_data(existing).unwrap();
        assert_eq!(local.pull_after_id(phone.id()).unwrap(), None);
        assert_eq!(local.pull_after_id("new-peer").unwrap(), Some(0));

        desktop
            .database
            .connection()
            .execute(
                "INSERT INTO PasteRemoteCursorEntity(appInstanceId, remotePasteId) VALUES (?, 41)",
                [phone.id()],
            )
            .unwrap();
        pull.pull_device(phone.id()).await;
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(local.pull_after_id(phone.id()).unwrap(), Some(42));
        assert_eq!(local.get_paste_data_list(10).unwrap().len(), 1);
        manager.stop();
    }

    #[tokio::test]
    async fn restart_keeps_failed_and_deferred_receipts_retryable_without_duplicate_rows() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("pull.db");
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        let peer = phone.id();
        let info = phone.sync_info_factory.create_sync_info(Vec::new()).await;
        let db = Arc::new(Database::open(&db_path).unwrap());
        SqlSyncRuntimeInfoDao::new(db.clone())
            .insert_or_update_sync_info(&info, None)
            .unwrap();
        let dao = paste_dao(&desktop, db.clone());
        assert_eq!(dao.pull_after_id(peer).unwrap(), Some(0));
        let file = file_paste(2, false);
        let image = file_paste(3, true);
        receive_batch(
            &dao,
            peer,
            vec![text(peer, 1), file.clone(), image.clone()],
            i64::MAX,
        )
        .unwrap();
        db.connection()
            .execute_batch(
                "CREATE TRIGGER fail_settlement BEFORE UPDATE ON PasteRemoteCursorEntity
WHEN NEW.remotePasteId = 4 BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
            )
            .unwrap();
        assert!(receive_batch(&dao, peer, vec![text(peer, 4), text(peer, 5)], i64::MAX).is_err());
        assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 1);
        receive_batch(&dao, peer, vec![text(peer, 6)], i64::MAX).unwrap();
        drop(dao);
        drop(db);

        let dao = paste_dao(&desktop, Arc::new(Database::open(&db_path).unwrap()));
        assert_eq!(dao.pull_after_id(peer).unwrap(), Some(1));
        assert_eq!(
            dao.reserve_pull_receipts(peer, &[1, 2, 3, 4, 5, 6])
                .unwrap(),
            [2, 3, 4, 5]
        );
        // Settling the older records now uses the existing higher cursor.
        receive_batch(
            &dao,
            peer,
            vec![
                text(peer, 1),
                file,
                image,
                text(peer, 4),
                text(peer, 5),
                text(peer, 6),
            ],
            i64::MAX,
        )
        .unwrap();
        assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 4);
        assert_eq!(
            dao.reserve_pull_receipts(peer, &[1, 2, 3, 4, 5, 6])
                .unwrap(),
            [2, 3]
        );
    }

    #[tokio::test]
    async fn invalid_and_oversized_non_file_records_settle_without_history_rows() {
        let desktop = Device::new("desktop");
        let peer = "phone";
        desktop.know_as(peer, 1, Vec::new(), sync_state::CONNECTED, Some(LOOPBACK));
        let dao = paste_dao(&desktop, desktop.database.clone());
        let valid = text(peer, 1);
        let max_bytes = valid.paste_appear_item.as_ref().unwrap().size();
        let oversized = text(peer, 2000);
        let invalid = PasteData {
            id: 2001,
            ..PasteData::default()
        };
        receive_batch(&dao, peer, vec![valid, oversized, invalid], max_bytes).unwrap();
        let rows = dao.get_paste_data_list(10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].paste_appear_item, text(peer, 1).paste_appear_item);
        assert_eq!(dao.pull_after_id(peer).unwrap(), Some(2001));
    }

    #[tokio::test]
    async fn malformed_file_records_settle_and_valid_files_remain_pending() {
        let desktop = Device::new("desktop");
        let peer = "phone";
        desktop.know_as(peer, 1, Vec::new(), sync_state::CONNECTED, Some(LOOPBACK));
        let dao = paste_dao(&desktop, desktop.database.clone());
        let invalid_file = PasteData {
            paste_type: PasteType::FILE.code,
            ..text(peer, 10)
        };
        let mut invalid_image = file_paste(11, true);
        invalid_image.paste_appear_item = None;
        let mut invalid_attachment = file_paste(12, true).paste_appear_item.unwrap();
        if let PasteItem::Images(files) = &mut invalid_attachment {
            files.relative_path_list.clear();
        }
        let mut mixed = text(peer, 12);
        mixed.paste_collection.paste_items.push(invalid_attachment);
        receive_batch(
            &dao,
            peer,
            vec![
                invalid_file,
                invalid_image,
                mixed,
                file_paste(13, false),
                file_paste(14, true),
            ],
            i64::MAX,
        )
        .unwrap();
        assert_eq!(dao.pull_after_id(peer).unwrap(), Some(12));
        assert_eq!(
            dao.reserve_pull_receipts(peer, &[10, 11, 12, 13, 14])
                .unwrap(),
            [13, 14]
        );
        assert!(dao.get_paste_data_list(10).unwrap().is_empty());
    }
}
