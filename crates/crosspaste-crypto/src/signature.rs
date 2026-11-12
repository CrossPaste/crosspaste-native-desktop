//! Port of Kotlin `CryptographyUtils.signData` / `verifyData`: ECDSA over P-256 with SHA-256,
//! DER-encoded signatures.
//!
//! Rust signs with RFC 6979 deterministic nonces where the JDK uses random ones; both produce
//! valid signatures for the other side. Verification accepts high-S signatures, as the JDK
//! does and emits.

use p256::ecdsa::signature::{Signer, Verifier};
use p256::ecdsa::{DerSignature, Signature, SigningKey, VerifyingKey};
use p256::{PublicKey, SecretKey};

pub fn sign_data(private_key: &SecretKey, data: &[u8]) -> Vec<u8> {
    let signature: Signature = SigningKey::from(private_key).sign(data);
    signature.to_der().as_bytes().to_vec()
}

/// False for a malformed signature as well as a wrong one.
pub fn verify_data(public_key: &PublicKey, signature: &[u8], data: &[u8]) -> bool {
    let Ok(signature) = DerSignature::try_from(signature) else {
        return false;
    };
    let Ok(signature) = Signature::try_from(signature) else {
        return false;
    };
    VerifyingKey::from(public_key)
        .verify(data, &signature)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EcKeyPair;

    #[test]
    fn signature_round_trips_and_binds_key_and_data() {
        let key = EcKeyPair::generate();
        let other = EcKeyPair::generate();
        let signature = sign_data(&key.secret, b"payload");
        assert_eq!(signature[0], 0x30, "DER sequence");
        assert!(verify_data(&key.public, &signature, b"payload"));
        assert!(!verify_data(&key.public, &signature, b"payload!"));
        assert!(!verify_data(&other.public, &signature, b"payload"));
    }

    #[test]
    fn malformed_signatures_are_rejected() {
        let key = EcKeyPair::generate();
        let mut signature = sign_data(&key.secret, b"payload");
        assert!(!verify_data(&key.public, &[], b"payload"));
        assert!(!verify_data(
            &key.public,
            &signature[..signature.len() - 1],
            b"payload"
        ));
        let last = signature.len() - 1;
        signature[last] ^= 1;
        assert!(!verify_data(&key.public, &signature, b"payload"));
    }

    #[test]
    fn structurally_malformed_signatures_are_rejected() {
        let key = EcKeyPair::generate();
        let raw: Signature = SigningKey::from(&key.secret).sign(b"payload");
        // A bare r||s (the P1363 form) is not DER.
        assert!(!verify_data(&key.public, &raw.to_bytes(), b"payload"));
        // r = 0 or s = 0, DER-encoded.
        for zeroed in [
            [0x30, 0x06, 0x02, 0x01, 0x00, 0x02, 0x01, 0x01],
            [0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x00],
        ] {
            assert!(!verify_data(&key.public, &zeroed, b"payload"));
        }
    }
}
