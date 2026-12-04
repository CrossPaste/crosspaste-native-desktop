//! The network layer: ports of `app/.../net/*` (client APIs, paste client, paste server and
//! routes), `utils/ResponseUtils`, and `utils/HostAndPort` in crosspaste-desktop.

pub mod client_api;
pub mod mdns;
pub mod network_interface;
pub mod paste_client;
pub mod plugin;
pub mod resources_client;
pub mod response;
pub mod routing;
pub mod server;
pub mod sync_api;
pub mod sync_info_advertiser;
pub mod sync_info_factory;
pub mod telnet_helper;
pub mod ws;

use std::fmt;
use std::net::Ipv4Addr;

/// Normalizes an observed peer IP string into a non-loopback, non-unspecified IPv4 literal
/// suitable as a return-connection candidate, or returns `None` if not usable.
/// Unwraps IPv4-mapped IPv6 addresses (e.g. `::ffff:100.64.0.1` -> `100.64.0.1`).
///
/// Port of Kotlin `NetUtils.normalizeRoutableIpv4`.
pub fn normalize_routable_ipv4(address: Option<&str>) -> Option<String> {
    let trimmed = address?.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .unwrap_or(trimmed)
        .strip_suffix(']')
        .unwrap_or_else(|| trimmed.strip_prefix('[').unwrap_or(trimmed));
    let candidate = if unbracketed.len() >= 7 && unbracketed[..7].eq_ignore_ascii_case("::ffff:") {
        &unbracketed[7..]
    } else {
        unbracketed
    };
    let ipv4: Ipv4Addr = candidate.parse().ok()?;
    if ipv4.is_unspecified() || ipv4.is_loopback() {
        return None;
    }
    Some(ipv4.to_string())
}

/// Kotlin `HostAndPort`: where a peer's paste server listens.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HostAndPort {
    pub host: String,
    pub port: u16,
}

impl HostAndPort {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
        }
    }

    /// `http://host:port/<path>` (Kotlin `buildUrl(hostAndPort)` then `buildUrl(paths)`).
    pub fn url(&self, path: &str) -> String {
        format!("http://{self}/{path}")
    }
}

/// `host:port`, with an IPv6 literal in brackets.
impl fmt::Display for HostAndPort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') && !self.host.starts_with('[') {
            write!(f, "[{}]:{}", self.host, self.port)
        } else {
            write!(f, "{}:{}", self.host, self.port)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_brackets_ipv6_literals() {
        assert_eq!(
            HostAndPort::new("192.168.1.2", 13129).url("sync/pairing/v3/intent"),
            "http://192.168.1.2:13129/sync/pairing/v3/intent"
        );
        assert_eq!(
            HostAndPort::new("fe80::1", 80).url("a"),
            "http://[fe80::1]:80/a"
        );
    }

    #[test]
    fn normalize_routable_ipv4_handles_plain_mapped_loopback_and_invalid() {
        assert_eq!(
            normalize_routable_ipv4(Some("100.64.0.1")),
            Some("100.64.0.1".into())
        );
        assert_eq!(
            normalize_routable_ipv4(Some("  ::ffff:100.64.0.2  ")),
            Some("100.64.0.2".into())
        );
        assert_eq!(
            normalize_routable_ipv4(Some("[::FFFF:192.168.1.20]")),
            Some("192.168.1.20".into())
        );
        assert_eq!(normalize_routable_ipv4(Some("127.0.0.1")), None);
        assert_eq!(normalize_routable_ipv4(Some("::ffff:127.0.0.1")), None);
        assert_eq!(normalize_routable_ipv4(Some("0.0.0.0")), None);
        assert_eq!(normalize_routable_ipv4(Some("fe80::1")), None);
        assert_eq!(normalize_routable_ipv4(Some("not-an-ip")), None);
        assert_eq!(normalize_routable_ipv4(None), None);
    }
}
