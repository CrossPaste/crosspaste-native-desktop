use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::app_info::AppInfo;
use crate::codec::base64_bytes;
use crate::platform::Platform;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlChallenge {
    #[serde(with = "base64_bytes")]
    pub id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub nonce: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlOperation {
    NotifyExit,
    NotifyRemove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticatedControlRequest {
    #[serde(with = "base64_bytes")]
    pub challenge_id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub challenge_nonce: Vec<u8>,
    pub target_app_instance_id: String,
    pub operation: ControlOperation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostInfo {
    pub network_prefix_length: i16,
    pub host_address: String,
    /// Receive-side recency stamp; the value carried on the wire is meaningless across clocks.
    #[serde(default)]
    pub last_seen: i64,
}

impl HostInfo {
    /// Cap on retained addresses per peer: covers several interfaces plus a little history.
    pub const MAX_RECENT: usize = 8;

    /// Merges freshly advertised `incoming` addresses into `existing`, newest first.
    ///
    /// Incoming entries are de-duplicated by address and stamped `now`; they replace
    /// existing entries with the same address. The result is ordered by `last_seen`
    /// descending, de-duplicated by address and capped at `max`. Eviction is purely
    /// capacity-based, so a still-advertised address is never aged out by a clock.
    pub fn merge_recent(
        existing: &[HostInfo],
        incoming: &[HostInfo],
        now: i64,
        max: usize,
    ) -> Vec<HostInfo> {
        let fresh: Vec<HostInfo> = distinct_by_address(incoming.iter().cloned())
            .into_iter()
            .map(|h| HostInfo {
                last_seen: now,
                ..h
            })
            .collect();
        let incoming_addresses: HashSet<&str> =
            fresh.iter().map(|h| h.host_address.as_str()).collect();
        let retained = existing
            .iter()
            .filter(|h| !incoming_addresses.contains(h.host_address.as_str()))
            .cloned();
        let mut merged: Vec<HostInfo> = fresh.iter().cloned().chain(retained).collect();
        merged.sort_by_key(|h| std::cmp::Reverse(h.last_seen));
        let mut merged = distinct_by_address(merged);
        merged.truncate(max);
        merged
    }
}

fn distinct_by_address(hosts: impl IntoIterator<Item = HostInfo>) -> Vec<HostInfo> {
    let mut seen = HashSet::new();
    hosts
        .into_iter()
        .filter(|h| seen.insert(h.host_address.clone()))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointInfo {
    pub device_id: String,
    pub device_name: String,
    pub platform: Platform,
    pub host_info_list: Vec<HostInfo>,
    pub port: i32,
}

/// What a peer advertises about itself (mDNS TXT record, sync handshake).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncInfo {
    pub app_info: AppInfo,
    pub endpoint_info: EndpointInfo,
}

impl SyncInfo {
    /// Takes `other`'s metadata and merges host lists (`other`'s addresses stamped `now`).
    pub fn merge(&self, other: &SyncInfo, now: i64) -> SyncInfo {
        let host_info_list = HostInfo::merge_recent(
            &self.endpoint_info.host_info_list,
            &other.endpoint_info.host_info_list,
            now,
            HostInfo::MAX_RECENT,
        );
        SyncInfo {
            app_info: other.app_info.clone(),
            endpoint_info: EndpointInfo {
                host_info_list,
                ..other.endpoint_info.clone()
            },
        }
    }

    /// First sight of a peer: stamp and cap its advertised host list.
    pub fn with_stamped_host_info(&self, now: i64) -> SyncInfo {
        let host_info_list = HostInfo::merge_recent(
            &[],
            &self.endpoint_info.host_info_list,
            now,
            HostInfo::MAX_RECENT,
        );
        SyncInfo {
            app_info: self.app_info.clone(),
            endpoint_info: EndpointInfo {
                host_info_list,
                ..self.endpoint_info.clone()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::HostInfo;

    fn host(address: &str, last_seen: i64) -> HostInfo {
        HostInfo {
            network_prefix_length: 24,
            host_address: address.into(),
            last_seen,
        }
    }

    fn merge(existing: &[HostInfo], incoming: &[HostInfo], now: i64) -> Vec<HostInfo> {
        HostInfo::merge_recent(existing, incoming, now, HostInfo::MAX_RECENT)
    }

    fn addresses(hosts: &[HostInfo]) -> Vec<&str> {
        hosts.iter().map(|h| h.host_address.as_str()).collect()
    }

    #[test]
    fn incoming_first_and_stamped_now() {
        let merged = merge(&[host("192.168.1.1", 100)], &[host("192.168.1.2", 0)], 5000);
        assert_eq!(
            merged,
            vec![host("192.168.1.2", 5000), host("192.168.1.1", 100)]
        );
    }

    #[test]
    fn same_address_refreshed() {
        let merged = merge(&[host("192.168.1.1", 100)], &[host("192.168.1.1", 0)], 5000);
        assert_eq!(merged, vec![host("192.168.1.1", 5000)]);
    }

    #[test]
    fn capped_by_evicting_oldest() {
        let existing: Vec<_> = (1..=8).map(|i| host(&format!("10.0.0.{i}"), i)).collect();
        let merged = merge(&existing, &[host("10.0.0.99", 0)], 1000);
        assert_eq!(merged.len(), HostInfo::MAX_RECENT);
        assert_eq!(merged[0].host_address, "10.0.0.99");
        assert!(!addresses(&merged).contains(&"10.0.0.1"));
    }

    #[test]
    fn repeated_incoming_address_does_not_crowd_out_history() {
        let incoming = vec![host("10.0.0.5", 0); HostInfo::MAX_RECENT];
        let merged = merge(&[host("10.0.0.1", 1)], &incoming, 100);
        assert_eq!(addresses(&merged), vec!["10.0.0.5", "10.0.0.1"]);
    }

    #[test]
    fn legacy_duplicates_in_existing_collapse_to_freshest() {
        let existing = vec![
            host("10.0.0.1", 5),
            HostInfo {
                network_prefix_length: 16,
                ..host("10.0.0.1", 9)
            },
        ];
        let merged = merge(&existing, &[], 100);
        assert_eq!(
            merged,
            vec![HostInfo {
                network_prefix_length: 16,
                ..host("10.0.0.1", 9)
            }]
        );
    }

    #[test]
    fn stale_but_present_address_is_never_time_pruned() {
        let merged = merge(&[host("10.0.0.1", 1)], &[], i64::MAX);
        assert_eq!(addresses(&merged), vec!["10.0.0.1"]);
    }
}
