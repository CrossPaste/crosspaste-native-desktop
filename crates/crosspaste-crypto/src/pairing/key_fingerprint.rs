//! Port of Kotlin `PairingKeyFingerprint`: the signing-key fingerprint.
//!
//! [`of`] is the full SHA-256 hex (64 chars), the canonical identity for session
//! deduplication and every security comparison. [`display`] is a short prefix for the UI only;
//! with 32 bits of collision resistance it must never gate a security decision.

use sha2::{Digest, Sha256};

pub const DISPLAY_LENGTH: usize = 8;

pub fn of(sign_public_key: &[u8]) -> String {
    Sha256::digest(sign_public_key)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn display(fingerprint: &str) -> &str {
    fingerprint.get(..DISPLAY_LENGTH).unwrap_or(fingerprint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_fingerprint_is_full_sha256() {
        let fingerprint = of(&[1; 32]);
        assert_eq!(fingerprint.len(), 64);
        assert!(
            fingerprint
                .bytes()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        );
        assert_eq!(fingerprint, of(&[1; 32]));
        assert_ne!(fingerprint, of(&[2; 32]));
    }

    #[test]
    fn display_is_short_prefix_of_canonical() {
        let fingerprint = of(&[1; 32]);
        let shown = display(&fingerprint);
        assert_eq!(shown.len(), DISPLAY_LENGTH);
        assert!(fingerprint.starts_with(shown));
    }
}
