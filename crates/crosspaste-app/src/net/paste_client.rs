//! Port of Kotlin `PasteClient`: the shared HTTP client every client API posts through.
//!
//! The Kotlin client also installs the encrypt/decrypt plugins for `secure: 1` requests; they
//! come with sync (phase 5). Pairing v3 requests are never encrypted.

use std::time::Duration;

use reqwest::header::{ACCEPT_ENCODING, HeaderMap, HeaderValue};
use serde::Serialize;

/// Kotlin `HEADER_APP_INSTANCE_ID`: identifies the caller on every request.
pub const HEADER_APP_INSTANCE_ID: &str = "appInstanceId";

/// Kotlin `HttpTimeout.requestTimeoutMillis` and the `post` default.
const REQUEST_TIMEOUT: Duration = Duration::from_millis(3000);

pub struct PasteClient {
    app_instance_id: String,
    client: reqwest::Client,
}

impl PasteClient {
    pub fn new(app_instance_id: String) -> Self {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        let client = reqwest::Client::builder()
            .default_headers(headers)
            .timeout(REQUEST_TIMEOUT)
            .no_proxy()
            .build()
            .expect("an HTTP client without TLS always builds");
        Self {
            app_instance_id,
            client,
        }
    }

    /// Posts `message` as JSON to `url`.
    pub async fn post<T: Serialize + ?Sized>(
        &self,
        message: &T,
        url: &str,
    ) -> reqwest::Result<reqwest::Response> {
        self.client
            .post(url)
            .header(HEADER_APP_INSTANCE_ID, &self.app_instance_id)
            .json(message)
            .send()
            .await
    }

    pub async fn get(&self, url: &str) -> reqwest::Result<reqwest::Response> {
        self.client
            .get(url)
            .header(HEADER_APP_INSTANCE_ID, &self.app_instance_id)
            .send()
            .await
    }
}
