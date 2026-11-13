//! Port of Kotlin `SyncApi` (the protocol version and comparing it) and `VersionRelation`.
//! The pairing-version checks belong to the v2 fallback and are not ported.

/// The sync protocol version, answered by `/sync/telnet` and the heartbeats.
pub const VERSION: i32 = 3;

/// How this device's protocol version compares with a peer's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionRelation {
    /// This version is lower than the peer's.
    LowerThan,
    EqualTo,
    /// This version is higher than the peer's.
    HigherThan,
}

/// Kotlin `compareVersion`: this device's version against the peer's `connected_version`.
pub fn compare_version(connected_version: i32) -> VersionRelation {
    match VERSION.cmp(&connected_version) {
        std::cmp::Ordering::Less => VersionRelation::LowerThan,
        std::cmp::Ordering::Equal => VersionRelation::EqualTo,
        std::cmp::Ordering::Greater => VersionRelation::HigherThan,
    }
}

/// The version a telnet or heartbeat response carries: its body as an integer (Kotlin
/// `bodyAsText().toIntOrNull()`), compared with this device's.
pub fn parse_version_relation(body: &[u8]) -> Option<VersionRelation> {
    let version = std::str::from_utf8(body).ok()?.parse::<i32>().ok()?;
    Some(compare_version(version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_version_orders_this_device_against_the_peer() {
        assert_eq!(compare_version(VERSION), VersionRelation::EqualTo);
        assert_eq!(compare_version(VERSION + 1), VersionRelation::LowerThan);
        assert_eq!(compare_version(VERSION - 1), VersionRelation::HigherThan);
        assert_eq!(compare_version(i32::MAX), VersionRelation::LowerThan);
    }

    #[test]
    fn a_response_body_is_a_version_only_when_it_is_an_integer() {
        assert_eq!(parse_version_relation(b"3"), Some(VersionRelation::EqualTo));
        assert_eq!(
            parse_version_relation(b"2"),
            Some(VersionRelation::HigherThan)
        );
        assert_eq!(parse_version_relation(b"not-a-number"), None);
        assert_eq!(parse_version_relation(b""), None);
        assert_eq!(parse_version_relation(b"\"3\""), None);
    }
}
