//! Paste-record requests from Kotlin `PullClientApi`.

use std::sync::Arc;

use crosspaste_core::paste::PasteData;

use super::{ClientApiResult, request_json};
use crate::net::HostAndPort;
use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, Target};

pub struct PullClientApi {
    paste_client: Arc<PasteClient>,
    encrypt_sync: bool,
}

impl PullClientApi {
    pub fn new(paste_client: Arc<PasteClient>, encrypt_sync: bool) -> Self {
        Self {
            paste_client,
            encrypt_sync,
        }
    }

    /// The legacy recent window has no timestamp filter. Our receive time has no meaning
    /// in the peer's database, and the same receipt IDs deduplicate the legacy response.
    pub async fn pull_paste_batch(
        &self,
        peer: &str,
        address: &HostAndPort,
        after_id: Option<i64>,
        limit: usize,
    ) -> ClientApiResult<Vec<PasteData>> {
        let path = match after_id {
            Some(id) => format!("pull/pasteBatchById?afterId={id}&limit={limit}"),
            None => format!("pull/pasteBatch?limit={limit}"),
        };
        let target = Target {
            app_instance_id: peer,
            secure: self.encrypt_sync,
        };
        request_json(
            self.paste_client
                .get(Some(target), &address.url(&path), DEFAULT_TIMEOUT)
                .await,
        )
    }
}
