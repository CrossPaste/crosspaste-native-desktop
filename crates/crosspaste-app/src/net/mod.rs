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
}
