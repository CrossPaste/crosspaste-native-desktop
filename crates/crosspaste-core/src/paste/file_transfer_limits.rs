//! Port of Kotlin `FileTransferResourceLimits` (the constants the encrypted HTTP layer needs so
//! far; the file tree limits and `validateFileTransferMetadata` come with file sync).
//!
//! Deliberately conservative in Kotlin: they bound the write amplification a single
//! authenticated request can cause.

/// The largest file chunk one request or response carries.
pub const MAX_CHUNK_SIZE: i64 = 16 * 1024 * 1024;
pub const MAX_ICON_SIZE: i64 = 4 * 1024 * 1024;
