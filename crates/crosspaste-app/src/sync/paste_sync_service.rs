//! Local and relayed clipboard delivery over the same HTTP and WebSocket routes used by Kotlin.

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, SyncRuntimeInfo, sync_state};
use reqwest::header::{HeaderMap, HeaderValue};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::config::PasteSyncConfig;
use crate::net::HostAndPort;
use crate::net::client_api::{ClientApiError, ClientApiResult, request_unit};
use crate::net::paste_client::{PasteClient, Target};
use crate::net::sync_api::VersionRelation;
use crate::net::ws::WsSessionManager;
use crate::pairing::lock;
use crate::striped_mutex::StripedMutex;

use super::file_push_service::FilePushService;
use super::paste_pull_service::PastePullService;
use super::paste_receive::{non_file_limit_bytes, store_live};
use super::sync_manager::SyncManager;

pub const RELAY_SEEN_HEADER: &str = "x-relay-seen";
const MAX_RELAY_IDS: usize = 256;
const MAX_CONCURRENT_SYNCS: usize = 8;
const MAX_SYNC_ATTEMPTS: usize = 3;
const DEFAULT_RETRY_BASE_DELAY: Duration = Duration::from_secs(1);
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
    retry_base_delay: Duration,
    sync_jobs: mpsc::UnboundedSender<SyncJob>,
    receive_locks: Arc<StripedMutex>,
    recent: Arc<Mutex<RecentReceipts>>,
    sync_manager: OnceLock<Weak<SyncManager>>,
    paste_pull: OnceLock<Weak<PastePullService>>,
    file_push: OnceLock<Arc<FilePushService>>,
    open_graph: OnceLock<Weak<crate::rendering::OpenGraphScheduler>>,
    config_manager: OnceLock<Arc<crate::config::ConfigManager>>,
    pasteboard: Option<Arc<crate::paste::macos_pasteboard_service::MacosPasteboardService>>,
    auto_sync_enabled: AtomicBool,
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

pub enum SyncJob {
    Relay(Relay),
    Local(LocalSync),
}

pub struct Relay {
    local_paste_id: i64,
    source: String,
    seen: BTreeSet<String>,
}

pub struct LocalSync {
    paste_id: i64,
    target_app_instance_ids: Option<HashSet<String>>,
}

impl PasteSyncService {
    pub fn new(
        local_id: String,
        dao: Arc<SqlPasteDao>,
        peers: Arc<SqlSyncRuntimeInfoDao>,
        client: Arc<PasteClient>,
        sessions: Arc<WsSessionManager>,
        config: &crate::config::AppConfig,
    ) -> (Self, mpsc::UnboundedReceiver<SyncJob>) {
        let (sync_jobs, incoming) = mpsc::unbounded_channel();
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
                retry_base_delay: DEFAULT_RETRY_BASE_DELAY,
                sync_jobs,
                receive_locks: Arc::default(),
                recent: Arc::default(),
                sync_manager: OnceLock::new(),
                paste_pull: OnceLock::new(),
                file_push: OnceLock::new(),
                open_graph: OnceLock::new(),
                config_manager: OnceLock::new(),
                pasteboard: None,
                auto_sync_enabled: AtomicBool::new(true),
            },
            incoming,
        )
    }

    #[cfg(test)]
    pub(crate) fn with_retry_base_delay(mut self, delay: Duration) -> Self {
        self.retry_base_delay = delay;
        self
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

    pub fn attach_paste_pull(&self, pull: &Arc<PastePullService>) {
        let _ = self.paste_pull.set(Arc::downgrade(pull));
    }

    pub fn attach_file_push(&self, file_push: Arc<FilePushService>) {
        let _ = self.file_push.set(file_push);
    }

    pub fn attach_open_graph(&self, open_graph: &Arc<crate::rendering::OpenGraphScheduler>) {
        let _ = self.open_graph.set(Arc::downgrade(open_graph));
    }

    pub fn attach_config_manager(&self, manager: &Arc<crate::config::ConfigManager>) {
        let _ = self.config_manager.set(manager.clone());
    }

    fn live_paste_sync_config(&self) -> PasteSyncConfig {
        self.config_manager
            .get()
            .map_or_else(|| self.config.clone(), |m| m.current().paste_sync)
    }

    fn live_encrypt(&self) -> bool {
        self.config_manager
            .get()
            .map_or(self.encrypt, |m| m.current().enable_encrypt_sync)
    }

    fn live_enable_relay(&self) -> bool {
        self.config_manager
            .get()
            .map_or(self.enable_relay, |m| m.current().enable_clipboard_relay)
    }

    /// Disables local auto-sync enqueueing (used when sync degrades to unavailable in GUI mode).
    pub fn disable_auto_sync(&self) {
        self.auto_sync_enabled.store(false, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn is_auto_sync_enabled(&self) -> bool {
        self.auto_sync_enabled.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn is_sync_queue_closed(&self) -> bool {
        self.sync_jobs.is_closed()
    }

    /// Queues a newly released local paste for automatic delivery to eligible connected peers.
    pub fn enqueue_local_sync(
        &self,
        paste_id: i64,
        target_app_instance_ids: Option<HashSet<String>>,
    ) {
        if !self.auto_sync_enabled.load(Ordering::Relaxed) {
            return;
        }
        if self
            .sync_jobs
            .send(SyncJob::Local(LocalSync {
                paste_id,
                target_app_instance_ids,
            }))
            .is_err()
        {
            tracing::warn!(
                paste_id,
                "Local paste released without auto-sync because the worker has stopped"
            );
        }
    }

    /// Queues a landed remote paste (including file/image pastes after chunk receive or pull
    /// completes) for relay to eligible downstream peers when `enable_clipboard_relay` is enabled.
    pub fn enqueue_relay(&self, local_paste_id: i64, source: String, seen: BTreeSet<String>) {
        if !self.live_enable_relay() {
            return;
        }
        if self
            .sync_jobs
            .send(SyncJob::Relay(Relay {
                local_paste_id,
                source,
                seen,
            }))
            .is_err()
        {
            tracing::warn!(
                local_paste_id,
                "Landed remote paste was not relayed because the worker has stopped"
            );
        }
    }

    pub async fn receive_live<'a>(
        &self,
        paste: PasteData,
        seen: impl Iterator<Item = &'a str>,
    ) -> Result<(), Code> {
        let source = paste.app_instance_id.clone();
        let icon_source = paste.source.clone();
        let has_url_item = paste
            .appear_items()
            .any(|item| matches!(item, crosspaste_core::paste::PasteItem::Url(_)));
        let seen: BTreeSet<_> = seen
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .take(MAX_RELAY_IDS)
            .map(str::to_owned)
            .collect();
        let dao = self.dao.clone();
        let peers = self.peers.clone();
        let max_non_file_bytes = self
            .config_manager
            .get()
            .map_or(self.max_non_file_bytes, |m| {
                non_file_limit_bytes(m.current().max_non_file_paste_size)
            });
        let enable_relay = self.live_enable_relay();
        let sync_jobs = self.sync_jobs.clone();
        let recent = self.recent.clone();
        let locks = self.receive_locks.clone();
        let pasteboard = self.pasteboard.clone();
        let paste_pull = self.paste_pull.get().cloned();
        let open_graph = self.open_graph.get().cloned();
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
            if let Some(local_paste_id) = local_id {
                if has_url_item && let Some(open_graph) = open_graph.and_then(|weak| weak.upgrade())
                {
                    open_graph.enqueue(local_paste_id);
                }
                if let Some(icon_source) = icon_source
                    && let Some(pull) = paste_pull.and_then(|weak| weak.upgrade())
                {
                    pull.schedule_live_icon(&source, icon_source);
                }
                if let Some(pasteboard) = pasteboard
                    && let Some(mut stored) = clipboard_paste
                {
                    stored.id = local_paste_id;
                    pasteboard.enqueue_remote_paste(stored);
                }
                if enable_relay
                    && sync_jobs
                        .send(SyncJob::Relay(Relay {
                            local_paste_id,
                            source,
                            seen,
                        }))
                        .is_err()
                {
                    tracing::warn!(
                        local_paste_id,
                        "Live paste stored without relay because the worker has stopped"
                    );
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| Code::SYNC_PASTE_ERROR)?
    }

    pub async fn run_sync_jobs(self: Arc<Self>, mut incoming: mpsc::UnboundedReceiver<SyncJob>) {
        let mut active = JoinSet::new();
        loop {
            tokio::select! {
                Some(result) = active.join_next(), if !active.is_empty() => {
                    if let Err(error) = result {
                        tracing::warn!(%error, "Sync worker task panicked");
                    }
                }
                Some(job) = incoming.recv(), if active.len() < MAX_CONCURRENT_SYNCS => {
                    match job {
                        SyncJob::Relay(relay) => {
                            let service = self.clone();
                            active.spawn(async move {
                                if let Err(error) = service.relay(relay).await {
                                    tracing::warn!(?error, "Unable to relay live paste");
                                }
                            });
                        }
                        SyncJob::Local(local) => {
                            let service = self.clone();
                            active.spawn(async move {
                                if let Err(error) = service.sync_local(local).await {
                                    tracing::warn!(?error, "Unable to sync local paste");
                                }
                            });
                        }
                    }
                }
            }
        }
    }

    async fn sync_local(&self, job: LocalSync) -> ClientApiResult<()> {
        let Some(manager) = self.sync_manager.get().and_then(Weak::upgrade) else {
            return Ok(());
        };
        let dao = self.dao.clone();
        let paste_id = job.paste_id;
        let paste = tokio::task::spawn_blocking(move || dao.get_no_delete_paste_data(paste_id))
            .await
            .map_err(storage_error)?
            .map_err(storage_error)?;
        let Some(paste) = paste.filter(|paste| !paste.remote) else {
            return Ok(());
        };
        if !self.live_paste_sync_config().allows_paste(&paste) {
            return Ok(());
        }
        let mut pending =
            self.eligible_local_targets(&manager, &paste, job.target_app_instance_ids.as_ref());
        if pending.is_empty() {
            return Ok(());
        }
        // Every candidate of this round counts as seen, including ones reached in an earlier
        // attempt, so a receiver never relays back to them (Kotlin `SyncPasteTaskExecutor`).
        let mut seen = BTreeSet::new();
        seen.insert(self.local_id.clone());
        seen.extend(pending.iter().map(|peer| peer.app_instance_id.clone()));
        if seen.len() > MAX_RELAY_IDS {
            return Ok(());
        }
        let seen: Vec<_> = seen.into_iter().collect();

        for attempt in 0..MAX_SYNC_ATTEMPTS {
            let sends = std::mem::take(&mut pending).into_iter().map(|peer| {
                let paste = &paste;
                let seen = &seen;
                async move {
                    let result = self.send(paste, &peer, seen).await;
                    (peer.app_instance_id, result)
                }
            });
            use futures_util::StreamExt;
            let results: Vec<_> = futures_util::stream::iter(sends)
                .buffer_unordered(4)
                .collect()
                .await;

            let mut retriable_ids = Vec::new();
            for (peer_id, result) in results {
                if let Err(error) = result {
                    if is_non_retriable(&error) {
                        tracing::debug!(
                            paste_id,
                            peer = %peer_id,
                            ?error,
                            "Local paste sync rejected (non-retriable)"
                        );
                    } else {
                        tracing::debug!(
                            paste_id,
                            peer = %peer_id,
                            attempt = attempt + 1,
                            ?error,
                            "Local paste sync failed"
                        );
                        retriable_ids.push(peer_id);
                    }
                }
            }

            if retriable_ids.is_empty() || attempt + 1 >= MAX_SYNC_ATTEMPTS {
                break;
            }
            if !self.retry_base_delay.is_zero() {
                tokio::time::sleep(self.retry_base_delay * (1 << attempt)).await;
            }
            // Stop retrying if the user deleted the row while waiting.
            let dao = self.dao.clone();
            let still_present =
                tokio::task::spawn_blocking(move || dao.get_no_delete_paste_data(paste_id))
                    .await
                    .map_err(storage_error)?
                    .map_err(storage_error)?
                    .is_some();
            if !still_present {
                break;
            }
            let failed_set: HashSet<_> = retriable_ids.into_iter().collect();
            pending = self.eligible_local_targets(&manager, &paste, Some(&failed_set));
            if pending.is_empty() {
                break;
            }
        }
        Ok(())
    }

    fn eligible_local_targets(
        &self,
        manager: &SyncManager,
        paste: &PasteData,
        allowed: Option<&HashSet<String>>,
    ) -> Vec<SyncRuntimeInfo> {
        let is_file = paste.is_file_type();
        manager
            .get_sync_handlers()
            .into_values()
            .filter_map(|handler| {
                let info = handler.current_sync_runtime_info();
                is_eligible_local_target(
                    &self.local_id,
                    &info,
                    handler.current_version_relation(),
                    is_file,
                    allowed,
                )
                .then_some(info)
            })
            .collect()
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
        if !self.live_paste_sync_config().allows_paste(&paste) {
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
                    && !(paste.is_file_type() && peer.platform.is_extension())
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
        if !self.live_paste_sync_config().allows_paste(&paste) {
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
        if paste.remote && paste.is_file_type() {
            if is_extension {
                return Err(fail(Code::SYNC_PASTE_NOT_FOUND_RESOURCE));
            }
            let Some(address) = http_address(peer) else {
                return Err(fail(Code::CANT_GET_SYNC_ADDRESS));
            };
            let Some(file_push) = self.file_push.get() else {
                return Err(fail(Code::SYNC_PASTE_NOT_FOUND_RESOURCE));
            };
            file_push
                .push_files_with_seen(paste.clone(), id, &address, seen)
                .await?;
            return Ok(());
        }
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
                        secure: self.live_encrypt(),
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
            .send_paste(id, paste, seen, self.live_encrypt(), is_extension)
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

fn is_eligible_local_target(
    local_id: &str,
    info: &SyncRuntimeInfo,
    version_relation: VersionRelation,
    is_file: bool,
    allowed: Option<&HashSet<String>>,
) -> bool {
    if info.app_instance_id == local_id {
        return false;
    }
    if allowed.is_some_and(|targets| !targets.contains(&info.app_instance_id)) {
        return false;
    }
    if !info.allow_send
        || info.connect_state != sync_state::CONNECTED
        || version_relation != VersionRelation::EqualTo
    {
        return false;
    }
    // Desktop-to-extension file sends are post-first-release work.
    if info.platform.is_extension() && is_file {
        tracing::debug!(
            peer = %info.app_instance_id,
            "Skipping file-type paste sync to browser extension"
        );
        return false;
    }
    true
}

/// Kotlin `SyncPasteTaskExecutor.isNonRetriable`: permanent policy, auth, or peer-identity
/// rejections that must not be retried.
fn is_non_retriable(error: &ClientApiError) -> bool {
    error.error_code().is_some_and(|code| {
        code == Code::SYNC_NOT_ALLOW_RECEIVE_BY_APP.code()
            || code == Code::SYNC_NOT_ALLOW_SEND_BY_APP.code()
            || code == Code::DECRYPT_FAIL.code()
            || code == Code::SYNC_PASTE_REJECTED_BY_PEER.code()
            || code == Code::NOT_MATCH_APP_INSTANCE_ID.code()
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

    #[tokio::test(flavor = "multi_thread")]
    async fn local_release_auto_syncs_to_eligible_peers_and_honors_targets_and_retries() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use axum::Router;
        use axum::body::to_bytes;
        use axum::extract::Request;
        use axum::routing::post;

        use crate::net::response::{fail_response, success_response};
        use crate::paste::paste_release_service::PasteReleaseService;
        use crate::paste::plugin::process_plugin::process_plugins;
        use crate::sync::test_support::{LOOPBACK, serve, wait_until};

        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        let dev_a = Device::new("peer-a");
        let dev_b = Device::new("peer-b");
        desktop.pair(&dev_a);
        desktop.pair(&dev_b);

        // Peer A: fails once with a retriable error, then succeeds and records headers + body.
        let a_attempts = Arc::new(AtomicUsize::new(0));
        let a_received: Arc<Mutex<Vec<(PasteData, String)>>> = Arc::default();
        let peer_a = {
            let attempts = a_attempts.clone();
            let received = a_received.clone();
            dev_a
                .serve_routes(
                    dev_a.sync_manager(),
                    Router::new().route(
                        "/sync/paste",
                        post(move |request: Request| {
                            let attempts = attempts.clone();
                            let received = received.clone();
                            async move {
                                let attempt = attempts.fetch_add(1, Ordering::Relaxed);
                                if attempt == 0 {
                                    return fail_response(Code::SYNC_PASTE_ERROR);
                                }
                                let seen = request
                                    .headers()
                                    .get(RELAY_SEEN_HEADER)
                                    .and_then(|v| v.to_str().ok())
                                    .unwrap_or("")
                                    .to_owned();
                                let body = to_bytes(request.into_body(), 64 * 1024).await.unwrap();
                                let paste: PasteData = serde_json::from_slice(&body).unwrap();
                                received.lock().unwrap().push((paste, seen));
                                success_response()
                            }
                        }),
                    ),
                )
                .await
        };

        // Peer B: rejects with a non-retriable code; must be called only once.
        let b_attempts = Arc::new(AtomicUsize::new(0));
        let peer_b = {
            let attempts = b_attempts.clone();
            dev_b
                .serve_routes(
                    dev_b.sync_manager(),
                    Router::new().route(
                        "/sync/paste",
                        post(move || {
                            let attempts = attempts.clone();
                            async move {
                                attempts.fetch_add(1, Ordering::Relaxed);
                                fail_response(Code::SYNC_NOT_ALLOW_RECEIVE_BY_APP)
                            }
                        }),
                    ),
                )
                .await
        };

        // Peer C: disconnected; must never be called.
        let c_attempts = Arc::new(AtomicUsize::new(0));
        let peer_c = {
            let attempts = c_attempts.clone();
            serve(Router::new().route(
                "/sync/paste",
                post(move || {
                    let attempts = attempts.clone();
                    async move {
                        attempts.fetch_add(1, Ordering::Relaxed);
                        success_response()
                    }
                }),
            ))
            .await
        };

        desktop.know(
            &dev_a,
            peer_a.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        desktop.know(
            &dev_b,
            peer_b.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        desktop.know_as(
            "peer-c",
            peer_c.port,
            Vec::new(),
            sync_state::DISCONNECTED,
            Some(LOOPBACK),
        );

        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| {
            manager.get_sync_handler("peer-a").is_some()
                && manager.get_sync_handler("peer-b").is_some()
                && manager.get_sync_handler("peer-c").is_some()
        })
        .await;

        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            storage.clone(),
        ));
        let client = Arc::new(PasteClient::new(
            desktop.id().into(),
            desktop.secure_store.clone(),
        ));
        let (service, queue) = PasteSyncService::new(
            desktop.id().into(),
            dao.clone(),
            desktop.dao.clone(),
            client,
            Arc::new(WsSessionManager::default()),
            &AppConfig::default(),
        );
        let service = Arc::new(service.with_retry_base_delay(Duration::from_millis(10)));
        service.attach_sync_manager(&manager);
        let worker = tokio::spawn(service.clone().run_sync_jobs(queue));

        let release = PasteReleaseService::new(
            dao.clone(),
            storage.clone(),
            process_plugins(1 << 20, storage),
        );
        release.attach_paste_sync(&service);

        let loading = PasteData {
            app_instance_id: desktop.id().into(),
            paste_type: PasteType::INVALID.code,
            paste_state: paste_state::LOADING,
            ..PasteData::default()
        };
        let id = dao.create_paste_data(&loading, None).unwrap();
        let item = PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            "auto synced".into(),
            None,
        ));
        release
            .release_local_paste_data(id, vec![item], None)
            .unwrap();

        wait_until(|| !a_received.lock().unwrap().is_empty()).await;
        assert_eq!(a_attempts.load(Ordering::Relaxed), 2);
        assert_eq!(b_attempts.load(Ordering::Relaxed), 1);
        assert_eq!(c_attempts.load(Ordering::Relaxed), 0);
        {
            let received = a_received.lock().unwrap();
            assert_eq!(received.len(), 1);
            assert_eq!(received[0].0.id, id);
            assert_eq!(received[0].1, "desktop,peer-a,peer-b");
        }

        // Empty target set (e.g. Universal Clipboard with only Apple peers) skips sync.
        let id_skipped = dao.create_paste_data(&loading, None).unwrap();
        let item_skipped = PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            "universal only".into(),
            None,
        ));
        release
            .release_local_paste_data(id_skipped, vec![item_skipped], Some(HashSet::new()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(a_received.lock().unwrap().len(), 1);

        worker.abort();
        let _ = worker.await;
        manager.stop();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn receive_live_schedules_source_icon_pull_for_non_file_pastes() {
        use axum::Router;
        use axum::http::header;
        use axum::routing::get;
        use crosspaste_storage::paste::SourceIcon;

        use crate::net::client_api::pull::PullClientApi;
        use crate::sync::test_support::{LOOPBACK, wait_until};

        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);

        let phone_manager = phone.sync_manager();
        let peer_server = phone
            .serve_routes(
                phone_manager.clone(),
                Router::new().route(
                    "/pull/icon/Notes",
                    get(|| async {
                        (
                            [(header::CONTENT_TYPE, "application/octet-stream")],
                            "notes-icon-bytes",
                        )
                    }),
                ),
            )
            .await;
        desktop.know(
            &phone,
            peer_server.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| manager.get_sync_handler("phone").is_some()).await;

        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            storage.clone(),
        ));
        let client = Arc::new(PasteClient::new(
            desktop.id().into(),
            desktop.secure_store.clone(),
        ));
        let pull_service = Arc::new(PastePullService::new(
            dao.clone(),
            PullClientApi::new(client.clone(), false),
            manager.clone(),
            &AppConfig::default(),
        ));
        let (service, _queue) = PasteSyncService::new(
            desktop.id().into(),
            dao,
            desktop.dao.clone(),
            client,
            Arc::new(WsSessionManager::default()),
            &AppConfig::default(),
        );
        service.attach_paste_pull(&pull_service);

        let mut paste = text_paste("phone", 42, "hello from Notes");
        paste.source = Some("Notes".into());
        service
            .receive_live(paste, std::iter::empty())
            .await
            .unwrap();

        let icon = SourceIcon::new(&storage, "phone", "Notes").unwrap();
        wait_until(|| icon.is_cached().unwrap_or(false)).await;
        assert_eq!(icon.read().unwrap(), b"notes-icon-bytes");

        pull_service.stop_downloads().await;
        manager.stop();
        phone_manager.stop();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn local_release_honors_sync_policy_delivers_file_metadata_and_skips_extension_files() {
        use axum::Router;
        use axum::body::to_bytes;
        use axum::extract::Request;
        use axum::routing::post;
        use crosspaste_core::dto::sync::{EndpointInfo, SyncInfo};
        use crosspaste_core::paste::FileInfoTree;
        use crosspaste_core::platform::Platform;
        use indexmap::IndexMap;

        use crate::net::response::success_response;
        use crate::paste::paste_release_service::PasteReleaseService;
        use crate::paste::plugin::process_plugin::process_plugins;
        use crate::sync::test_support::{LOOPBACK, wait_until};

        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        let peer = Device::new("peer");
        desktop.pair(&peer);

        let received: Arc<Mutex<Vec<PasteData>>> = Arc::default();
        let peer_manager = peer.sync_manager();
        let peer_server = {
            let received = received.clone();
            peer.serve_routes(
                peer_manager.clone(),
                Router::new().route(
                    "/sync/paste",
                    post(move |request: Request| {
                        let received = received.clone();
                        async move {
                            let body = to_bytes(request.into_body(), 64 * 1024).await.unwrap();
                            let paste: PasteData = serde_json::from_slice(&body).unwrap();
                            received.lock().unwrap().push(paste);
                            success_response()
                        }
                    }),
                ),
            )
            .await
        };
        desktop.know(
            &peer,
            peer_server.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );

        // Pure target-eligibility checks with an explicitly CONNECTED extension peer so the
        // `platform.is_extension() && is_file` rule is exercised directly rather than masked by
        // connection state.
        let mut ext_platform = crate::platform_utils::platform().clone();
        ext_platform.name = Platform::CHROME_EXTENSION.into();
        let mut ext_runtime = SyncRuntimeInfo::from_sync_info(&SyncInfo {
            app_info: crate::app_info_factory::create_app_info("ext".into()),
            endpoint_info: EndpointInfo {
                device_id: "ext-device".into(),
                device_name: "Chrome".into(),
                platform: ext_platform,
                host_info_list: Vec::new(),
                port: 0,
            },
        });
        ext_runtime.connect_state = sync_state::CONNECTED;
        ext_runtime.allow_send = true;
        assert!(is_eligible_local_target(
            desktop.id(),
            &ext_runtime,
            VersionRelation::EqualTo,
            false,
            None,
        ));
        assert!(!is_eligible_local_target(
            desktop.id(),
            &ext_runtime,
            VersionRelation::EqualTo,
            true,
            None,
        ));

        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| manager.get_sync_handler("peer").is_some()).await;

        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            storage.clone(),
        ));
        let client = Arc::new(PasteClient::new(
            desktop.id().into(),
            desktop.secure_store.clone(),
        ));
        let mut config = AppConfig::default();
        config.paste_sync.enable_sync_text = false;
        let (service, queue) = PasteSyncService::new(
            desktop.id().into(),
            dao.clone(),
            desktop.dao.clone(),
            client,
            Arc::new(WsSessionManager::default()),
            &config,
        );
        let service = Arc::new(service.with_retry_base_delay(Duration::from_millis(10)));
        service.attach_sync_manager(&manager);
        let worker = tokio::spawn(service.clone().run_sync_jobs(queue));

        let release = PasteReleaseService::new(
            dao.clone(),
            storage.clone(),
            process_plugins(1 << 20, storage.clone()),
        );
        release.attach_paste_sync(&service);

        let loading = PasteData {
            app_instance_id: desktop.id().into(),
            paste_type: PasteType::INVALID.code,
            paste_state: paste_state::LOADING,
            ..PasteData::default()
        };

        // 1. Text sync is disabled in config -> release must not deliver to peer.
        let text_id = dao.create_paste_data(&loading, None).unwrap();
        let text_item = PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            "policy blocked".into(),
            None,
        ));
        release
            .release_local_paste_data(text_id, vec![text_item], None)
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(received.lock().unwrap().is_empty());

        // 2. File paste release delivers file metadata to the regular connected peer.
        let file_dir = dir.path().join("files");
        std::fs::create_dir_all(&file_dir).unwrap();
        std::fs::write(file_dir.join("note.txt"), b"hello").unwrap();
        let file_id = dao.create_paste_data(&loading, None).unwrap();
        let file_item = PasteItem::Files(create::files(
            vec!["application/x-java-file-list".into()],
            Some(file_dir.to_string_lossy().into_owned()),
            vec!["note.txt".into()],
            IndexMap::from([(
                "note.txt".into(),
                FileInfoTree::File {
                    size: 5,
                    hash: "file-hash".into(),
                },
            )]),
            None,
        ));
        release
            .release_local_paste_data(file_id, vec![file_item], None)
            .unwrap();
        wait_until(|| !received.lock().unwrap().is_empty()).await;
        {
            let got = received.lock().unwrap();
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].id, file_id);
            assert_eq!(got[0].paste_type(), PasteType::FILE);
        }

        worker.abort();
        let _ = worker.await;
        manager.stop();
        peer_manager.stop();
    }
}
