//! Port of Kotlin `GeneralSecureStore` (with its `SecureStore` interface, which has no other
//! implementation) and `SecureIO`: this device's key pair plus the trusted peers' crypt public
//! keys.
//!
//! `get_message_processor` (the per-peer processor cache) comes with the sync engine.
//!
//! Not to be confused with [`crate::secure_store`], which loads the key pair from disk at startup.

use std::collections::HashMap;
use std::error::Error;
use std::sync::{Arc, Mutex};

use crosspaste_crypto::SecureKeyPair;

pub type SecureIoError = Box<dyn Error + Send + Sync>;

/// Storage of trusted peers' crypt public keys (Kotlin `SecureIO`). The database
/// implementation comes with the storage phase; until then [`MemorySecureIo`] keeps them for
/// the life of the process.
pub trait SecureIo: Send + Sync {
    fn save_crypt_public_key(
        &self,
        app_instance_id: &str,
        serialized: &[u8],
    ) -> Result<(), SecureIoError>;

    fn exist_crypt_public_key(&self, app_instance_id: &str) -> Result<bool, SecureIoError>;

    fn delete_crypt_public_key(&self, app_instance_id: &str) -> Result<(), SecureIoError>;

    fn serialized_public_key(
        &self,
        app_instance_id: &str,
    ) -> Result<Option<Vec<u8>>, SecureIoError>;
}

#[derive(Default)]
pub struct MemorySecureIo {
    keys: Mutex<HashMap<String, Vec<u8>>>,
}

impl SecureIo for MemorySecureIo {
    fn save_crypt_public_key(
        &self,
        app_instance_id: &str,
        serialized: &[u8],
    ) -> Result<(), SecureIoError> {
        self.keys
            .lock()
            .expect("secure IO lock poisoned")
            .insert(app_instance_id.to_owned(), serialized.to_vec());
        Ok(())
    }

    fn exist_crypt_public_key(&self, app_instance_id: &str) -> Result<bool, SecureIoError> {
        Ok(self.serialized_public_key(app_instance_id)?.is_some())
    }

    fn delete_crypt_public_key(&self, app_instance_id: &str) -> Result<(), SecureIoError> {
        self.keys
            .lock()
            .expect("secure IO lock poisoned")
            .remove(app_instance_id);
        Ok(())
    }

    fn serialized_public_key(
        &self,
        app_instance_id: &str,
    ) -> Result<Option<Vec<u8>>, SecureIoError> {
        Ok(self
            .keys
            .lock()
            .expect("secure IO lock poisoned")
            .get(app_instance_id)
            .cloned())
    }
}

pub struct SecureStore {
    secure_key_pair: Arc<SecureKeyPair>,
    secure_io: Arc<dyn SecureIo>,
}

impl SecureStore {
    pub fn new(secure_key_pair: Arc<SecureKeyPair>, secure_io: Arc<dyn SecureIo>) -> Self {
        Self {
            secure_key_pair,
            secure_io,
        }
    }

    pub fn secure_key_pair(&self) -> &Arc<SecureKeyPair> {
        &self.secure_key_pair
    }

    pub fn save_crypt_public_key(
        &self,
        app_instance_id: &str,
        crypt_public_key: &[u8],
    ) -> Result<(), SecureIoError> {
        self.secure_io
            .save_crypt_public_key(app_instance_id, crypt_public_key)
    }

    pub fn exist_crypt_public_key(&self, app_instance_id: &str) -> Result<bool, SecureIoError> {
        self.secure_io.exist_crypt_public_key(app_instance_id)
    }

    pub fn delete_crypt_public_key(&self, app_instance_id: &str) -> Result<(), SecureIoError> {
        self.secure_io.delete_crypt_public_key(app_instance_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_secure_io_saves_replaces_and_deletes() {
        let store = SecureStore::new(
            Arc::new(SecureKeyPair::generate()),
            Arc::new(MemorySecureIo::default()),
        );
        assert!(!store.exist_crypt_public_key("peer").unwrap());
        store.save_crypt_public_key("peer", &[1, 2]).unwrap();
        store.save_crypt_public_key("peer", &[3]).unwrap();
        assert!(store.exist_crypt_public_key("peer").unwrap());
        assert_eq!(
            store.secure_io.serialized_public_key("peer").unwrap(),
            Some(vec![3])
        );
        store.delete_crypt_public_key("peer").unwrap();
        assert!(!store.exist_crypt_public_key("peer").unwrap());
    }
}
