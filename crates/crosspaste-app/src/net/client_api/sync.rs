//! Port of Kotlin `SyncClientApi` (`syncInfo`, `heartbeat`, and `showPairingCode` so far; the
//! exit and removal notices come with the device lifecycle, the v1/v2 trust calls with the v2
//! fallback).

use std::sync::Arc;

use crosspaste_core::dto::sync::SyncInfo;

use super::{ClientApiResult, check_response, request_json, request_unit};
use crate::net::HostAndPort;
use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, Target};
use crate::net::sync_api::{VersionRelation, parse_version_relation};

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

    /// Checks that the peer still trusts this device. With `sync_info`, the heartbeat also
    /// tells the peer this device's current addresses, encrypted (the decryption is what
    /// proves the sender); otherwise it is a plain GET. `None` when the peer's answer is not
    /// a version.
    pub async fn heartbeat(
        &self,
        sync_info: Option<&SyncInfo>,
        target_app_instance_id: &str,
        to: &HostAndPort,
    ) -> ClientApiResult<Option<VersionRelation>> {
        let sent = match sync_info {
            Some(sync_info) => {
                let target = Target {
                    app_instance_id: target_app_instance_id,
                    secure: true,
                };
                let url = to.url("sync/heartbeat/syncInfo");
                self.paste_client
                    .post(sync_info, Some(target), &url, DEFAULT_TIMEOUT)
                    .await
            }
            None => {
                let target = Target {
                    app_instance_id: target_app_instance_id,
                    secure: false,
                };
                let url = to.url("sync/heartbeat");
                self.paste_client
                    .get(Some(target), &url, DEFAULT_TIMEOUT)
                    .await
            }
        };
        let response = check_response(sent)?;
        let version_relation = parse_version_relation(&response.body);
        if version_relation.is_none() {
            tracing::warn!(
                "heartbeat response is not a valid version int: '{}'",
                String::from_utf8_lossy(&response.body)
            );
        }
        Ok(version_relation)
    }

    /// Asks the peer to show its pairing code, which also opens its acceptance window.
    pub async fn show_pairing_code(&self, to: &HostAndPort) -> ClientApiResult<()> {
        let url = to.url("sync/showPairingCode");
        request_unit(self.paste_client.get(None, &url, DEFAULT_TIMEOUT).await)
    }
}
