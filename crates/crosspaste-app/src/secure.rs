//! Port of Kotlin `GeneralSecureStore` (with its `SecureStore` interface, which has no other
//! implementation): this device's key pair plus the trusted peers' crypt public keys, which
//! live in the database (`crosspaste_storage::secure::SqlSecureDao`, Kotlin `SecureIO`).
//!
//! `get_message_processor` (the per-peer processor cache) comes with the sync engine.
//!
//! Not to be confused with [`crate::secure_store`], which loads the key pair from disk at startup.

use std::sync::Arc;

use crosspaste_crypto::SecureKeyPair;
use crosspaste_storage::secure::SqlSecureDao;

pub struct SecureStore {
    secure_key_pair: Arc<SecureKeyPair>,
    secure_io: Arc<SqlSecureDao>,
}

impl SecureStore {
    pub fn new(secure_key_pair: Arc<SecureKeyPair>, secure_io: Arc<SqlSecureDao>) -> Self {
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
    ) -> Result<(), crosspaste_storage::Error> {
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
        self.secure_io.delete_crypt_public_key(app_instance_id)
    }
}
