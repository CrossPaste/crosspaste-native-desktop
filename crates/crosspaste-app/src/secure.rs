//! Port of Kotlin `GeneralSecureStore` (with its `SecureStore` interface, which has no other
//! implementation): this device's key pair plus the trusted peers' crypt public keys, which
//! live in the database (`crosspaste_storage::secure::SqlSecureDao`, Kotlin `SecureIO`), and a
//! cache of the per-peer message processors built from them.
//!
//! Not to be confused with [`crate::secure_store`], which loads the key pair from disk at startup.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use crosspaste_crypto::key_pair::decode_public_key;
use crosspaste_crypto::{SecureKeyPair, SecureMessageProcessor};
use crosspaste_storage::secure::SqlSecureDao;

use crate::pairing::lock;

/// Why [`SecureStore::get_message_processor`] has no processor for a peer. Kotlin throws
/// `ENCRYPT_FAIL` for a missing key; every case here is answered that way.
#[derive(Debug)]
pub enum MessageProcessorError {
    /// The peer is not trusted: no crypt public key is stored for it.
    NotFound,
    Storage(crosspaste_storage::Error),
    /// The stored key does not decode as a P-256 public key.
    InvalidKey(crosspaste_crypto::Error),
}

impl fmt::Display for MessageProcessorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("crypt public key not found"),
            Self::Storage(e) => write!(f, "crypt public key unreadable: {e}"),
            Self::InvalidKey(e) => write!(f, "crypt public key invalid: {e}"),
        }
    }
}

pub struct SecureStore {
    secure_key_pair: Arc<SecureKeyPair>,
    secure_io: Arc<SqlSecureDao>,
    /// Kotlin keeps a concurrent map plus a striped per-peer mutex; one lock held across the
    /// key read and the cache update gives the same guarantee: a processor is never cached
    /// for a key that a concurrent save or delete has already replaced.
    processors: Mutex<HashMap<String, Arc<SecureMessageProcessor>>>,
}

impl SecureStore {
    pub fn new(secure_key_pair: Arc<SecureKeyPair>, secure_io: Arc<SqlSecureDao>) -> Self {
        Self {
            secure_key_pair,
            secure_io,
            processors: Mutex::default(),
        }
    }

    pub fn secure_key_pair(&self) -> &Arc<SecureKeyPair> {
        &self.secure_key_pair
    }

    pub fn save_crypt_public_key(
        &self,
        app_instance_id: &str,
        crypt_public_key: &[u8],
    ) -> Result<(), crosspaste_storage::Error> {
        let mut processors = lock(&self.processors);
        processors.remove(app_instance_id);
        self.secure_io
            .save_crypt_public_key(app_instance_id, crypt_public_key)
    }

    pub fn exist_crypt_public_key(
        &self,
        app_instance_id: &str,
    ) -> Result<bool, crosspaste_storage::Error> {
        self.secure_io.exist_crypt_public_key(app_instance_id)
    }

    pub fn delete_crypt_public_key(
        &self,
        app_instance_id: &str,
    ) -> Result<(), crosspaste_storage::Error> {
        let mut processors = lock(&self.processors);
        processors.remove(app_instance_id);
        self.secure_io.delete_crypt_public_key(app_instance_id)
    }

    /// The processor that encrypts for and decrypts from a trusted peer, built once per key.
    pub fn get_message_processor(
        &self,
        app_instance_id: &str,
    ) -> Result<Arc<SecureMessageProcessor>, MessageProcessorError> {
        let mut processors = lock(&self.processors);
        if let Some(processor) = processors.get(app_instance_id) {
            return Ok(processor.clone());
        }
        let serialized = self
            .secure_io
            .serialized_public_key(app_instance_id)
            .map_err(MessageProcessorError::Storage)?
            .ok_or(MessageProcessorError::NotFound)?;
        let crypt_public_key =
            decode_public_key(&serialized).map_err(MessageProcessorError::InvalidKey)?;
        let processor = Arc::new(SecureMessageProcessor::new(
            &self.secure_key_pair.crypt.secret,
            &crypt_public_key,
        ));
        processors.insert(app_instance_id.to_owned(), processor.clone());
        Ok(processor)
    }
}

#[cfg(test)]
impl SecureStore {
    /// A store with a new key pair over an in-memory database.
    pub(crate) fn in_memory() -> Self {
        let database = crosspaste_storage::Database::open_in_memory().unwrap();
        Self::new(
            Arc::new(SecureKeyPair::generate()),
            Arc::new(SqlSecureDao::new(Arc::new(database))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEER: &str = "peer";

    fn store() -> SecureStore {
        SecureStore::in_memory()
    }

    /// A peer's view: what it decrypts with the processor built from this store's key.
    fn peer_processor(store: &SecureStore, peer: &SecureKeyPair) -> SecureMessageProcessor {
        SecureMessageProcessor::new(&peer.crypt.secret, &store.secure_key_pair().crypt.public)
    }

    #[test]
    fn processor_talks_to_the_trusted_peer() {
        let store = store();
        let peer = SecureKeyPair::generate();
        store
            .save_crypt_public_key(PEER, &peer.crypt_public_key_bytes())
            .unwrap();

        let processor = store.get_message_processor(PEER).unwrap();
        let encrypted = processor.encrypt(b"hello");
        assert_eq!(
            peer_processor(&store, &peer).decrypt(&encrypted).unwrap(),
            b"hello"
        );
        assert!(Arc::ptr_eq(
            &processor,
            &store.get_message_processor(PEER).unwrap()
        ));
    }

    #[test]
    fn unknown_or_broken_keys_have_no_processor() {
        let store = store();
        assert!(matches!(
            store.get_message_processor(PEER),
            Err(MessageProcessorError::NotFound)
        ));
        store.save_crypt_public_key(PEER, b"not a key").unwrap();
        assert!(matches!(
            store.get_message_processor(PEER),
            Err(MessageProcessorError::InvalidKey(_))
        ));
    }

    /// Kotlin `GeneralSecureStoreTest`: re-pairing or forgetting a peer drops its cached
    /// processor.
    #[test]
    fn saving_or_deleting_a_key_drops_the_cached_processor() {
        let store = store();
        let first = SecureKeyPair::generate();
        store
            .save_crypt_public_key(PEER, &first.crypt_public_key_bytes())
            .unwrap();
        let cached = store.get_message_processor(PEER).unwrap();

        let second = SecureKeyPair::generate();
        store
            .save_crypt_public_key(PEER, &second.crypt_public_key_bytes())
            .unwrap();
        let rebuilt = store.get_message_processor(PEER).unwrap();
        assert!(!Arc::ptr_eq(&cached, &rebuilt));
        let encrypted = rebuilt.encrypt(b"x");
        assert!(peer_processor(&store, &second).decrypt(&encrypted).is_ok());

        store.delete_crypt_public_key(PEER).unwrap();
        assert!(matches!(
            store.get_message_processor(PEER),
            Err(MessageProcessorError::NotFound)
        ));
    }
}
