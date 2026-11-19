//! Headless non-file delivery over the same HTTP and WebSocket routes used by Kotlin.

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, SyncRuntimeInfo, sync_state};
use reqwest::header::{HeaderMap, HeaderValue};
use tokio::sync::mpsc;

use crate::config::PasteSyncConfig;
use crate::net::HostAndPort;
use crate::net::client_api::{ClientApiError, ClientApiResult, request_unit};
use crate::net::paste_client::{PasteClient, Target};
use crate::net::sync_api::VersionRelation;
use crate::net::ws::WsSessionManager;
use crate::pairing::lock;
use crate::striped_mutex::StripedMutex;

use super::paste_receive::{non_file_limit_bytes, store_live};
use super::sync_manager::SyncManager;

pub const RELAY_SEEN_HEADER: &str = "x-relay-seen";
const MAX_RELAY_IDS: usize = 256;
const RELAY_QUEUE_CAPACITY: usize = 32;
const HTTP_SEND_TIMEOUT: Duration = Duration::from_secs(10);
const RECENT_RECEIPT_LIMIT: usize = 4096;

pub struct PasteSyncService {
    local_id: String,
    dao: Arc<SqlPasteDao>,
    peers: Arc<SqlSyncRuntimeInfoDao>,
    client: Arc<PasteClient>,
    sessions: Arc<WsSessionManager>,
    config: PasteSyncConfig,
    encrypt: bool,
    enable_relay: bool,
    max_non_file_bytes: i64,
    relay: mpsc::Sender<Relay>,
    receive_locks: Arc<StripedMutex>,
    recent: Arc<Mutex<RecentReceipts>>,
    sync_manager: OnceLock<Weak<SyncManager>>,
    pasteboard: Option<Arc<crate::paste::macos_pasteboard_service::MacosPasteboardService>>,
}

/// A numbered delivery and a digest of its wire payload. Peers can reuse an ID for new
/// content, so only an identical payload under the same ID counts as a retry. The wire
/// form omits receive-local timestamps and state.
type Receipt = (String, i64, [u8; 32]);

fn receipt(paste: &PasteData) -> Option<Receipt> {
    use sha2::{Digest, Sha256};

    if paste.id <= 0 {
        return None;
    }
    let payload = serde_json::to_vec(paste).ok()?;
    Some((
        paste.app_instance_id.clone(),
        paste.id,
        Sha256::digest(payload).into(),
    ))
}

#[derive(Default)]
struct RecentReceipts {
    order: VecDeque<Receipt>,
    ids: HashSet<Receipt>,
}

impl RecentReceipts {
    fn insert(&mut self, receipt: Receipt) {
        if self.ids.insert(receipt.clone()) {
            self.order.push_back(receipt);
        }
        if self.order.len() > RECENT_RECEIPT_LIMIT
            && let Some(expired) = self.order.pop_front()
        {
            self.ids.remove(&expired);
        }
    }
}

pub struct Relay {
    local_paste_id: i64,
    source: String,
    seen: BTreeSet<String>,
}

impl PasteSyncService {
    pub fn new(
        local_id: String,
        dao: Arc<SqlPasteDao>,
        peers: Arc<SqlSyncRuntimeInfoDao>,
        client: Arc<PasteClient>,
        sessions: Arc<WsSessionManager>,
        config: &crate::config::AppConfig,
    ) -> (Self, mpsc::Receiver<Relay>) {
        let (relay, incoming) = mpsc::channel(RELAY_QUEUE_CAPACITY);
        (
            Self {
                local_id,
                dao,
                peers,
                client,
                sessions,
                config: config.paste_sync.clone(),
                encrypt: config.enable_encrypt_sync,
                enable_relay: config.enable_clipboard_relay,
                max_non_file_bytes: non_file_limit_bytes(config.max_non_file_paste_size),
                relay,
                receive_locks: Arc::default(),
                recent: Arc::default(),
                sync_manager: OnceLock::new(),
                pasteboard: None,
            },
            incoming,
        )
    }

    pub fn with_pasteboard(
        mut self,
        pasteboard: Arc<crate::paste::macos_pasteboard_service::MacosPasteboardService>,
    ) -> Self {
        self.pasteboard = Some(pasteboard);
        self
    }

    pub fn attach_sync_manager(&self, manager: &Arc<SyncManager>) {
        let _ = self.sync_manager.set(Arc::downgrade(manager));
    }

    pub async fn receive_live<'a>(
        &self,
        paste: PasteData,
        seen: impl Iterator<Item = &'a str>,
    ) -> Result<(), Code> {
        let source = paste.app_instance_id.clone();
        let seen: BTreeSet<_> = seen
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .take(MAX_RELAY_IDS)
            .map(str::to_owned)
            .collect();
        let dao = self.dao.clone();
        let peers = self.peers.clone();
        let max_non_file_bytes = self.max_non_file_bytes;
        let enable_relay = self.enable_relay;
        let relay = self.relay.clone();
        let recent = self.recent.clone();
        let locks = self.receive_locks.clone();
        let pasteboard = self.pasteboard.clone();
        // A dropped HTTP or WebSocket request can leave a blocking SQLite write
        // running. Keep the lock, receipt bookkeeping and relay handoff together.
        tokio::spawn(async move {
            let _guard = locks.lock(&source).await;
            let receipt = receipt(&paste);
            if receipt
                .as_ref()
                .is_some_and(|receipt| lock(&recent).ids.contains(receipt))
            {
                let info =
                    tokio::task::spawn_blocking(move || peers.get_sync_runtime_info(&source))
                        .await
                        .map_err(|_| Code::SYNC_PASTE_ERROR)?
                        .map_err(|_| Code::SYNC_PASTE_ERROR)?;
                return match info {
                    Some(info) if info.allow_receive => Ok(()),
                    Some(_) => Err(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER),
                    None => Err(Code::NOT_FOUND_APP_INSTANCE_ID),
                };
            }
            let clipboard_paste = pasteboard.as_ref().map(|_| paste.clone());
            let local_id = store_live(dao, paste, max_non_file_bytes).await?;
            if let Some(receipt) = receipt {
                lock(&recent).insert(receipt);
            }
            if let Some(local_paste_id) = local_id
                && let Some(pasteboard) = pasteboard
                && let Some(mut stored) = clipboard_paste
            {
                stored.id = local_paste_id;
                pasteboard.enqueue_remote_paste(stored);
            }
            if enable_relay
                && let Some(local_paste_id) = local_id
                && relay
                    .try_send(Relay {
                        local_paste_id,
                        source,
                        seen,
                    })
                    .is_err()
            {
                tracing::warn!(
                    local_paste_id,
                    "Live paste stored without relay because the queue is unavailable"
                );
            }
            Ok(())
        })
        .await
        .map_err(|_| Code::SYNC_PASTE_ERROR)?
    }

    pub async fn run_relays(&self, mut incoming: mpsc::Receiver<Relay>) {
        while let Some(relay) = incoming.recv().await {
            if let Err(error) = self.relay(relay).await {
                tracing::warn!(?error, "Unable to relay live paste");
            }
        }
    }

    async fn relay(&self, relay: Relay) -> ClientApiResult<()> {
        let Some(manager) = self.sync_manager.get().and_then(Weak::upgrade) else {
            return Ok(());
        };
        let dao = self.dao.clone();
        let peers = self.peers.clone();
        let (paste, peers) = tokio::task::spawn_blocking(move || {
            Ok::<_, crosspaste_storage::Error>((
                dao.get_no_delete_paste_data(relay.local_paste_id)?,
                peers.get_all_sync_runtime_infos()?,
            ))
        })
        .await
        .map_err(storage_error)?
        .map_err(storage_error)?;
        let Some(paste) = paste else {
            return Ok(());
        };
        if !self.config.allows_paste(&paste) {
            return Ok(());
        }
        let Some(source) = peers
            .iter()
            .find(|peer| peer.app_instance_id == relay.source)
        else {
            return Ok(());
        };
        let targets = peers
            .iter()
            .filter(|peer| {
                peer.app_instance_id != self.local_id
                    && peer.app_instance_id != source.app_instance_id
                    && !relay.seen.contains(&peer.app_instance_id)
                    && peer.allow_send
                    && peer.connect_state == sync_state::CONNECTED
                    && manager
                        .get_sync_handler(&peer.app_instance_id)
                        .is_some_and(|handler| {
                            handler.current_version_relation() == VersionRelation::EqualTo
                        })
                    && can_relay_to(source, peer)
            })
            .cloned()
            .collect::<Vec<_>>();
        let mut seen = relay.seen;
        seen.extend([self.local_id.clone(), relay.source]);
        seen.extend(targets.iter().map(|peer| peer.app_instance_id.clone()));
        // Truncating would forget earlier hops and allow the paste to loop.
        if seen.len() > MAX_RELAY_IDS {
            return Ok(());
        }
        let seen: Vec<_> = seen.into_iter().collect();
        let send = targets.into_iter().map(|peer| {
            let paste = &paste;
            let seen = &seen;
            async move {
                if let Err(error) = self.send(paste, &peer, seen).await {
                    tracing::debug!(peer = %peer.app_instance_id, ?error, "Paste relay failed");
                }
            }
        });
        use futures_util::StreamExt;
        futures_util::stream::iter(send)
            .buffer_unordered(4)
            .for_each(|()| async {})
            .await;
        Ok(())
    }

    pub async fn send_local(&self, paste_id: i64, peer: &str) -> ClientApiResult<()> {
        let dao = self.dao.clone();
        let peers = self.peers.clone();
        let peer_id = peer.to_owned();
        let (paste, info) = tokio::task::spawn_blocking(move || {
            Ok::<_, crosspaste_storage::Error>((
                dao.get_loaded_paste_data(paste_id)?,
                peers.get_sync_runtime_info(&peer_id)?,
            ))
        })
        .await
        .map_err(storage_error)?
        .map_err(storage_error)?;
        let info = info.ok_or_else(|| fail(Code::NOT_FOUND_APP_INSTANCE_ID))?;
        let paste = paste
            .filter(|paste| !paste.remote)
            .ok_or_else(|| fail(Code::SYNC_PASTE_NOT_FOUND_DATA))?;
        if paste.is_file_type()
            || paste
                .appear_items()
                .any(|item| matches!(item, PasteItem::Files(_) | PasteItem::Images(_)))
        {
            return Err(fail(Code::SYNC_PASTE_NOT_FOUND_RESOURCE));
        }
        if !self.config.allows_paste(&paste) {
            return Err(fail(Code::SYNC_NOT_ALLOW_SEND_BY_APP));
        }
        self.send(&paste, &info, &[self.local_id.clone(), peer.to_owned()])
            .await
    }

    async fn send(
        &self,
        paste: &PasteData,
        peer: &SyncRuntimeInfo,
        seen: &[String],
    ) -> ClientApiResult<()> {
        if !peer.allow_send {
            return Err(fail(Code::SYNC_NOT_ALLOW_SEND_BY_USER));
        }
        if peer.connect_state != sync_state::CONNECTED {
            return Err(fail(Code::CANT_GET_SYNC_ADDRESS));
        }
        let id = &peer.app_instance_id;
        let is_extension = peer.platform.is_extension();
        if !is_extension && let Some(address) = http_address(peer) {
            let mut headers = HeaderMap::new();
            if let Ok(value) = HeaderValue::from_str(&seen.join(",")) {
                headers.insert(RELAY_SEEN_HEADER, value);
            }
            let response = self
                .client
                .post_json(
                    paste,
                    Some(Target {
                        app_instance_id: id,
                        secure: self.encrypt,
                    }),
                    &address.url("sync/paste"),
                    HTTP_SEND_TIMEOUT,
                    headers,
                    Some(16 * 1024),
                )
                .await;
            if response
                .as_ref()
                .is_ok_and(|response| response.status == reqwest::StatusCode::UNPROCESSABLE_ENTITY)
            {
                return Ok(()); // Kotlin treats a peer's receive policy refusal as settled.
            }
            return request_unit(response);
        }
        let seen = if is_extension {
            Vec::new()
        } else {
            seen.to_vec()
        };
        self.sessions
            .send_paste(id, paste, seen, self.encrypt, is_extension)
            .await
    }
}

fn http_address(peer: &SyncRuntimeInfo) -> Option<HostAndPort> {
    let port = u16::try_from(peer.port).ok().filter(|&port| port > 0)?;
    let host = peer
        .connect_host_address
        .as_deref()
        .filter(|host| !host.is_empty())?;
    Some(HostAndPort::new(host, port))
}

fn can_relay_to(source: &SyncRuntimeInfo, target: &SyncRuntimeInfo) -> bool {
    if source.platform.is_extension() {
        return true;
    }
    let (Some(source_host), Some(prefix)) = (
        &source.connect_host_address,
        source.connect_network_prefix_length,
    ) else {
        return false;
    };
    target.platform.is_extension()
        || target
            .connect_host_address
            .as_deref()
            .is_some_and(|target_host| {
                !HostInfo {
                    network_prefix_length: prefix,
                    host_address: source_host.clone(),
                    last_seen: 0,
                }
                .filter(target_host)
            })
}

fn fail(code: Code) -> ClientApiError {
    ClientApiError::with_code(code, code.name())
}

fn storage_error(error: impl std::fmt::Display) -> ClientApiError {
    ClientApiError::with_code(Code::SYNC_PASTE_ERROR, error.to_string())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crosspaste_core::paste::{PasteItem, PasteType, create, paste_state};
    use crosspaste_platform::pasteboard::{PasteboardContents, Representation};
    use crosspaste_storage::path::UserDataPathProvider;
    use crosspaste_storage::sync::sync_state;

    use super::*;
    use crate::config::AppConfig;
    use crate::paste::macos_pasteboard_service::recording_pasteboard_service;
    use crate::sync::test_support::Device;

    fn text_paste(peer: &str, id: i64, text: &str) -> PasteData {
        let item = PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            text.into(),
            None,
        ));
        PasteData {
            id,
            app_instance_id: peer.into(),
            paste_type: PasteType::TEXT.code,
            size: item.size(),
            hash: item.hash().into(),
            paste_appear_item: Some(item),
            paste_state: paste_state::LOADED,
            remote: true,
            ..PasteData::default()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn receive_live_enqueues_valid_text_to_pasteboard_and_skips_duplicates_and_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        desktop.know_as("phone", 13129, Vec::new(), sync_state::CONNECTED, None);
        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            storage.clone(),
        ));

        let (pasteboard, writes) = recording_pasteboard_service(storage);
        pasteboard.start();

        let client = Arc::new(PasteClient::new(
            desktop.id().into(),
            desktop.secure_store.clone(),
        ));
        let (service, _relay) = PasteSyncService::new(
            desktop.id().into(),
            dao,
            desktop.dao.clone(),
            client,
            Arc::new(WsSessionManager::default()),
            &AppConfig::default(),
        );
        let service = service.with_pasteboard(pasteboard.clone());

        // Valid live paste writes to the clipboard with local_only = true.
        let valid = text_paste("phone", 10, "synced text");
        service
            .receive_live(valid.clone(), std::iter::empty())
            .await
            .unwrap();
        for _ in 0..30 {
            if !writes.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            *writes.lock().unwrap(),
            vec![(
                PasteboardContents {
                    representations: vec![Representation::Text("synced text".into())],
                },
                true,
            )]
        );

        // Exact duplicate receipt does not trigger another clipboard write.
        service
            .receive_live(valid, std::iter::empty())
            .await
            .unwrap();
        // Invalid (empty) content is discarded and does not write to the clipboard.
        let invalid = PasteData {
            id: 11,
            app_instance_id: "phone".into(),
            paste_type: PasteType::TEXT.code,
            paste_appear_item: None,
            remote: true,
            ..PasteData::default()
        };
        service
            .receive_live(invalid, std::iter::empty())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        pasteboard.stop();
        assert_eq!(writes.lock().unwrap().len(), 1);
    }
}
