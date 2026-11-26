//! Cross-platform HTTP/HTTPS resource fetcher for web previews and external metadata.
//!
//! Port of Kotlin `ResourcesClient`, `AbstractResourcesClient`, and `DesktopResourcesClient`:
//! - Uses `reqwest` with `rustls` (OS certificate verifier across macOS, Windows, and Linux) and
//!   optional manual HTTP/SOCKS proxy from [`ConfigManager`].
//! - Enforces hard response-body byte limits (`Content-Length` pre-check plus bounded chunk
//!   streaming) so remote pages cannot exhaust memory.
//! - Rejects non-HTTP(S) URLs and non-HTTP(S) redirect targets.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::header::{
    ACCEPT, ACCEPT_LANGUAGE, CONTENT_TYPE, DNT, HeaderMap, HeaderValue, USER_AGENT,
};
use tracing::warn;

use crate::config::ConfigManager;

const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
    (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
const DEFAULT_ACCEPT: &str =
    "text/html,application/xhtml+xml,application/xml;q=0.9,image/webp,*/*;q=0.8";
const DEFAULT_ACCEPT_LANGUAGE: &str = "en-US,en;q=0.9";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REDIRECTS: usize = 10;
const MAX_CACHED_PROXY_CLIENTS: usize = 8;

/// Kotlin `ResourceRequestLimits`: byte caps applied before decoding external responses.
pub mod limits {
    /// Small JSON, properties, and checksum documents.
    pub const METADATA: usize = 1024 * 1024;
    /// HTML parsed for a URL preview.
    pub const HTML: usize = 8 * 1024 * 1024;
    /// Encoded OpenGraph / favicon image bytes before decoding.
    pub const IMAGE: usize = 16 * 1024 * 1024;
}

/// Kotlin `UrlUtils.isHttpUrl`: accepts only absolute `http://` or `https://` URLs with a
/// non-empty host (rejecting `file://`, `data:`, `ftp:`, relative paths, and empty-authority URLs
/// like `https:///favicon.ico`).
pub fn is_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed != raw {
        return false;
    }
    let Some((scheme, rest)) = raw.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    // Reject empty authority (`https:///path`, `http://`, `https://?q`, `https://#frag`) that
    // WHATWG URL parsing would otherwise normalize by turning the first path segment into a host.
    if rest.is_empty() || rest.starts_with(['/', '?', '#']) {
        return false;
    }
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https")
        && parsed.host_str().is_some_and(|host| !host.is_empty())
}

/// Fetched HTTP resource body and its optional `Content-Type` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceResponse {
    pub body: Vec<u8>,
    pub content_type: Option<String>,
}

impl ResourceResponse {
    /// Returns `true` when `Content-Type` matches `text/html`, `application/xml`, or
    /// `application/xhtml+xml` (matching Kotlin `OpenGraphService`).
    pub fn is_html_or_xml(&self) -> bool {
        let Some(raw) = self.content_type.as_deref() else {
            return false;
        };
        let essence = raw.split(';').next().map(str::trim).unwrap_or_default();
        essence.eq_ignore_ascii_case("text/html")
            || essence.eq_ignore_ascii_case("application/xml")
            || essence.eq_ignore_ascii_case("application/xhtml+xml")
    }

    /// Decodes the response body honoring any `charset=...` parameter in `Content-Type`, falling
    /// back to UTF-8.
    pub fn decode_text(&self) -> String {
        if let Some(charset) = self.charset()
            && let Some(encoding) = encoding_rs::Encoding::for_label(charset.as_bytes())
        {
            let (decoded, _, _) = encoding.decode(&self.body);
            return decoded.into_owned();
        }
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn charset(&self) -> Option<&str> {
        let raw = self.content_type.as_deref()?;
        for param in raw.split(';').skip(1) {
            let (key, value) = param.split_once('=')?;
            if key.trim().eq_ignore_ascii_case("charset") {
                let cleaned = value.trim().trim_matches('"').trim_matches('\'');
                if !cleaned.is_empty() {
                    return Some(cleaned);
                }
            }
        }
        None
    }
}

/// Errors returned by [`ResourcesClient::request`].
#[derive(Debug)]
pub enum ResourceError {
    InvalidUrl(String),
    TooLarge { max_bytes: usize },
    HttpStatus(u16),
    Transport(String),
}

impl std::fmt::Display for ResourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidUrl(url) => write!(f, "invalid resource URL: {url}"),
            Self::TooLarge { max_bytes } => {
                write!(f, "resource response exceeds {max_bytes} bytes")
            }
            Self::HttpStatus(code) => write!(f, "HTTP error: {code}"),
            Self::Transport(msg) => write!(f, "resource request failed: {msg}"),
        }
    }
}

impl std::error::Error for ResourceError {}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Abstraction over external HTTP fetches so [`crate::rendering::OpenGraphService`] can be tested
/// offline with deterministic fixtures.
pub trait ResourcesClient: Send + Sync {
    fn request<'a>(
        &'a self,
        url: &'a str,
        max_bytes: usize,
    ) -> BoxFuture<'a, Result<ResourceResponse, ResourceError>>;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProxyKey {
    is_socks: bool,
    host: String,
    port: u16,
}

/// Production cross-platform resource client backed by `reqwest` + `rustls`, honoring live manual
/// proxy settings from [`ConfigManager`].
pub struct DesktopResourcesClient {
    config_manager: Arc<ConfigManager>,
    no_proxy_client: reqwest::Client,
    proxy_clients: Mutex<HashMap<ProxyKey, reqwest::Client>>,
}

impl DesktopResourcesClient {
    pub fn new(config_manager: Arc<ConfigManager>) -> Self {
        let no_proxy_client =
            build_client(None).expect("default reqwest client for resources should build");
        Self {
            config_manager,
            no_proxy_client,
            proxy_clients: Mutex::new(HashMap::new()),
        }
    }

    fn current_proxy_key(&self) -> Option<ProxyKey> {
        let cfg = self.config_manager.current();
        if !cfg.use_manual_proxy {
            return None;
        }
        let host = cfg.proxy_host.trim();
        if host.is_empty() {
            return None;
        }
        let port: u16 = cfg.proxy_port.trim().parse().ok()?;
        if port == 0 {
            return None;
        }
        Some(ProxyKey {
            is_socks: cfg.proxy_type.trim().eq_ignore_ascii_case("SOCKS"),
            host: host.to_owned(),
            port,
        })
    }

    fn client_for_request(&self) -> reqwest::Client {
        let Some(key) = self.current_proxy_key() else {
            return self.no_proxy_client.clone();
        };
        let mut cache = self
            .proxy_clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(client) = cache.get(&key) {
            return client.clone();
        }
        match build_client(Some(&key)) {
            Ok(client) => {
                if cache.len() >= MAX_CACHED_PROXY_CLIENTS {
                    cache.clear();
                }
                cache.insert(key, client.clone());
                client
            }
            Err(error) => {
                warn!(%error, "Failed to build proxied resources client; falling back to direct");
                self.no_proxy_client.clone()
            }
        }
    }
}

fn build_client(proxy: Option<&ProxyKey>) -> Result<reqwest::Client, reqwest::Error> {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(DEFAULT_USER_AGENT));
    headers.insert(ACCEPT, HeaderValue::from_static(DEFAULT_ACCEPT));
    headers.insert(
        ACCEPT_LANGUAGE,
        HeaderValue::from_static(DEFAULT_ACCEPT_LANGUAGE),
    );
    headers.insert(DNT, HeaderValue::from_static("1"));

    let redirect = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        if !is_http_url(attempt.url().as_str()) {
            return attempt.error("redirect to non-HTTP(S) URL blocked");
        }
        attempt.follow()
    });

    let mut builder = reqwest::Client::builder()
        .default_headers(headers)
        .timeout(REQUEST_TIMEOUT)
        .connect_timeout(REQUEST_TIMEOUT)
        .redirect(redirect);

    if let Some(proxy) = proxy {
        let scheme = if proxy.is_socks { "socks5h" } else { "http" };
        let host = if proxy.host.contains(':') && !proxy.host.starts_with('[') {
            format!("[{}]", proxy.host)
        } else {
            proxy.host.clone()
        };
        let proxy_url = format!("{scheme}://{host}:{}", proxy.port);
        builder = builder.proxy(reqwest::Proxy::all(&proxy_url)?);
    } else {
        builder = builder.no_proxy();
    }

    builder.build()
}

impl ResourcesClient for DesktopResourcesClient {
    fn request<'a>(
        &'a self,
        url: &'a str,
        max_bytes: usize,
    ) -> BoxFuture<'a, Result<ResourceResponse, ResourceError>> {
        Box::pin(async move {
            if !is_http_url(url) {
                return Err(ResourceError::InvalidUrl(url.to_owned()));
            }
            let client = self.client_for_request();
            let mut response = client
                .get(url)
                .send()
                .await
                .map_err(|e| ResourceError::Transport(e.to_string()))?;

            let status = response.status();
            if !status.is_success() {
                return Err(ResourceError::HttpStatus(status.as_u16()));
            }

            if let Some(content_length) = response.content_length()
                && content_length > max_bytes as u64
            {
                return Err(ResourceError::TooLarge { max_bytes });
            }

            let content_type = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned);

            let mut body = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| ResourceError::Transport(e.to_string()))?
            {
                if body.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(ResourceError::TooLarge { max_bytes });
                }
                body.extend_from_slice(&chunk);
            }

            Ok(ResourceResponse { body, content_type })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_http_url_matches_kotlin_web_url_rules() {
        for valid in [
            "http://example.com/page",
            "https://example.com/page",
            "HTTPS://example.com/page",
            "https://example.com:8443/path?a=1#frag",
            "http://[::1]:8080/test",
        ] {
            assert!(is_http_url(valid), "expected valid HTTP URL: {valid}");
        }

        for invalid in [
            "file:/tmp/example.txt",
            "file:///tmp/example.txt",
            "file://server/shared/example.txt",
            "ftp://files.example.com/readme.txt",
            "mailto:user@example.com",
            "data:text/plain,hello",
            "https:///favicon.ico",
            "http://",
            "https://example.com:invalid/page",
            "//example.com/page",
            "/relative/path",
            " https://example.com",
            "",
        ] {
            assert!(
                !is_http_url(invalid),
                "expected invalid HTTP URL: {invalid}"
            );
        }
    }

    #[test]
    fn resource_response_content_type_and_charset_decoding() {
        let html = ResourceResponse {
            body: b"hello".to_vec(),
            content_type: Some("text/html; charset=utf-8".into()),
        };
        assert!(html.is_html_or_xml());
        assert_eq!(html.decode_text(), "hello");

        let xml = ResourceResponse {
            body: b"<doc/>".to_vec(),
            content_type: Some("application/xml".into()),
        };
        assert!(xml.is_html_or_xml());

        let image = ResourceResponse {
            body: vec![1, 2, 3],
            content_type: Some("image/png".into()),
        };
        assert!(!image.is_html_or_xml());

        // GBK encoded "中文"
        let (gbk_bytes, _, _) = encoding_rs::GBK.encode("中文");
        let gbk = ResourceResponse {
            body: gbk_bytes.into_owned(),
            content_type: Some("text/html; charset=gbk".into()),
        };
        assert_eq!(gbk.decode_text(), "中文");
    }
}
