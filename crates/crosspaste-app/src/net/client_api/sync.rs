//! Port of Kotlin `SyncClientApi` (`syncInfo` and `showPairingCode` so far; the rest comes with
//! sync).

use std::sync::Arc;

use crosspaste_core::dto::sync::SyncInfo;

use super::{ClientApiResult, request_json, request_unit};
use crate::net::HostAndPort;
use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient};

pub struct SyncClientApi {
    paste_client: Arc<PasteClient>,
}

impl SyncClientApi {
    pub fn new(paste_client: Arc<PasteClient>) -> Self {
        Self { paste_client }
    }

    /// The peer's app and endpoint description.
    pub async fn sync_info(&self, to: &HostAndPort) -> ClientApiResult<SyncInfo> {
        let url = to.url("sync/syncInfo");
        request_json(self.paste_client.get(None, &url, DEFAULT_TIMEOUT).await)
    }

    /// Asks the peer to show its pairing code, which also opens its acceptance window.
    pub async fn show_pairing_code(&self, to: &HostAndPort) -> ClientApiResult<()> {
        let url = to.url("sync/showPairingCode");
        request_unit(self.paste_client.get(None, &url, DEFAULT_TIMEOUT).await)
    }
}
