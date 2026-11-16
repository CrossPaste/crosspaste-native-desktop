//! Port of Kotlin `SyncClientApi` (`syncInfo`, `heartbeat`, and `showPairingCode` so far; the
//! exit and removal notices come with the device lifecycle, the v1/v2 trust calls with the v2
//! fallback).

use std::sync::Arc;

use crosspaste_core::dto::sync::SyncInfo;
use crosspaste_crypto::SecureMessageProcessor;

use super::{ClientApiResult, check_response, request_json, request_unit};
use crate::net::HostAndPort;
use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, Target};
use crate::net::sync_api::{
    ENDPOINT_PROOF_PREFIX, VersionRelation, endpoint_proof_message, parse_version_relation,
};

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

    /// Verify a fresh proof from an HTTP endpoint using the current pairing key.
    pub async fn verify_endpoint(
        &self,
        peer: &str,
        to: &HostAndPort,
        key: &SecureMessageProcessor,
    ) -> bool {
        let nonce = uuid::Uuid::new_v4();
        let path = format!("{}{nonce}", ENDPOINT_PROOF_PREFIX.trim_start_matches('/'));
        let Ok(url) = to.url(&path).parse() else {
            return false;
        };
        let target = Target {
            app_instance_id: peer,
            secure: false,
        };
        self.paste_client
            .get_bounded(target, url, DEFAULT_TIMEOUT, 32)
            .await
            .is_ok_and(|response| {
                response.status == reqwest::StatusCode::OK
                    && key.verify_authentication(
                        &endpoint_proof_message(self.paste_client.app_instance_id(), peer, nonce),
                        &response.body,
                    )
            })
    }

    /// Asks the peer to show its pairing code, which also opens its acceptance window.
    pub async fn show_pairing_code(&self, to: &HostAndPort) -> ClientApiResult<()> {
        let url = to.url("sync/showPairingCode");
        request_unit(self.paste_client.get(None, &url, DEFAULT_TIMEOUT).await)
    }
}
