//! Port of Kotlin `SyncApi` (the protocol version so far; comparing versions comes with the
//! client side of the heartbeat).

/// The sync protocol version, answered by `/sync/telnet` and the heartbeats.
pub const VERSION: i32 = 3;
