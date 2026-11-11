//! Port of desktop `SecureMessageProcessor` (with core `SecureMessageCipher` and
//! `PeerAuthenticator`): per-peer encryption and authentication keyed by the long-term ECDH
//! secret between this device's crypt key and the peer's crypt public key.
//!
//! - Encryption: the raw ECDH secret (the shared point's x coordinate) is used directly as an
//!   AES-256-CBC key; output is `IV ‖ ciphertext`.
//! - Authentication: HMAC-SHA256 keyed by an HKDF-style derivation of the same secret, over a
//!   domain prefix followed by the message.

use hmac::{Hmac, KeyInit, Mac};
use p256::{PublicKey, SecretKey};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::{Error, aes_cbc};

const HKDF_SALT: &[u8] = b"crosspaste-peer-auth-hkdf-v1";
const HKDF_INFO: &[u8] = b"crosspaste-peer-auth-key-v1";
const AUTHENTICATION_DOMAIN: &[u8] = b"crosspaste-peer-auth-message-v1";

type HmacSha256 = Hmac<Sha256>;

pub struct SecureMessageProcessor {
    cipher_key: [u8; aes_cbc::KEY_LEN],
    authentication_key: [u8; 32],
}

impl SecureMessageProcessor {
    pub fn new(private_key: &SecretKey, peer_public_key: &PublicKey) -> Self {
        // `SharedSecret` zeroizes itself on drop; `extracted` is zeroized like Kotlin's `fill(0)`.
        let shared = private_key.diffie_hellman(peer_public_key);
        let secret = shared.raw_secret_bytes().as_slice();
        let extracted = Zeroizing::new(hmac_sha256(HKDF_SALT, &[secret]));
        let authentication_key = hmac_sha256(extracted.as_slice(), &[HKDF_INFO, &[1]]);
        Self {
            cipher_key: secret.try_into().expect("P-256 shared secret is 32 bytes"),
            authentication_key,
        }
    }

    pub fn encrypt(&self, data: &[u8]) -> Vec<u8> {
        aes_cbc::encrypt(&self.cipher_key, data)
    }

    pub fn decrypt(&self, data: &[u8]) -> Result<Vec<u8>, Error> {
        aes_cbc::decrypt(&self.cipher_key, data)
    }

    pub fn authentication_code(&self, data: &[u8]) -> [u8; 32] {
        hmac_sha256(&self.authentication_key, &[AUTHENTICATION_DOMAIN, data])
    }

    /// Constant-time comparison.
    pub fn verify_authentication(&self, data: &[u8], expected_code: &[u8]) -> bool {
        new_mac(&self.authentication_key, &[AUTHENTICATION_DOMAIN, data])
            .verify_slice(expected_code)
            .is_ok()
    }

    #[cfg(test)]
    pub(crate) fn encrypt_with_iv(&self, iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
        aes_cbc::encrypt_with_iv(&self.cipher_key, iv, data)
    }
}

fn new_mac(key: &[u8], parts: &[&[u8]]) -> HmacSha256 {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    for part in parts {
        mac.update(part);
    }
    mac
}

fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    new_mac(key, parts).finalize().into_bytes().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EcKeyPair;

    fn pair() -> (SecureMessageProcessor, SecureMessageProcessor) {
        let a = EcKeyPair::generate();
        let b = EcKeyPair::generate();
        (
            SecureMessageProcessor::new(&a.secret, &b.public),
            SecureMessageProcessor::new(&b.secret, &a.public),
        )
    }

    #[test]
    fn both_peers_share_cipher_and_authentication() {
        let (a, b) = pair();
        let message = b"encrypted ws paste push";
        assert_eq!(b.decrypt(&a.encrypt(message)).unwrap(), message);
        assert_eq!(a.decrypt(&b.encrypt(message)).unwrap(), message);

        let code = a.authentication_code(b"authenticated payload");
        assert!(b.verify_authentication(b"authenticated payload", &code));
        assert!(!b.verify_authentication(b"tampered payload", &code));
        assert!(!b.verify_authentication(b"authenticated payload", &code[..31]));
    }

    #[test]
    fn fixed_iv_output_is_deterministic() {
        let (a, b) = pair();
        let iv = [3u8; 16];
        let data = a.encrypt_with_iv(&iv, b"x");
        assert_eq!(data, b.encrypt_with_iv(&iv, b"x"));
    }
}
