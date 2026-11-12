//! Port of Kotlin `SqlSecureDao` (`SecureDatabase.sq`): trusted peers' crypt public keys, by
//! `appInstanceId`. Kotlin's `SecureIO` interface has no other production implementation, so
//! there is no trait.

use std::sync::Arc;

use rusqlite::{OptionalExtension, Result, params};

use crate::Database;

pub struct SqlSecureDao {
    database: Arc<Database>,
}

impl SqlSecureDao {
    pub fn new(database: Arc<Database>) -> Self {
        Self { database }
    }

    pub fn save_crypt_public_key(&self, app_instance_id: &str, serialized: &[u8]) -> Result<()> {
        self.database.connection().execute(
            "INSERT OR REPLACE INTO CryptPublicKey(appInstanceId, serialized)\nVALUES (?, ?)",
            params![app_instance_id, serialized],
        )?;
        Ok(())
    }

    pub fn exist_crypt_public_key(&self, app_instance_id: &str) -> Result<bool> {
        self.database.connection().query_row(
            "SELECT EXISTS(SELECT 1 FROM CryptPublicKey WHERE appInstanceId = ?) AS isExist",
            [app_instance_id],
            |row| row.get(0),
        )
    }

    pub fn delete_crypt_public_key(&self, app_instance_id: &str) -> Result<()> {
        self.database.connection().execute(
            "DELETE FROM CryptPublicKey WHERE appInstanceId = ?",
            [app_instance_id],
        )?;
        Ok(())
    }

    pub fn serialized_public_key(&self, app_instance_id: &str) -> Result<Option<Vec<u8>>> {
        self.database
            .connection()
            .query_row(
                "SELECT serialized FROM CryptPublicKey WHERE appInstanceId = ?",
                [app_instance_id],
                |row| row.get(0),
            )
            .optional()
    }
}

/// Port of Kotlin `SecureDaoTest`.
#[cfg(test)]
mod tests {
    use super::*;

    fn dao() -> SqlSecureDao {
        SqlSecureDao::new(Arc::new(Database::open_in_memory().unwrap()))
    }

    #[test]
    fn save_and_retrieve() {
        let dao = dao();
        dao.save_crypt_public_key("test-app-1", &[1, 2, 3, 4, 5])
            .unwrap();
        assert_eq!(
            dao.serialized_public_key("test-app-1").unwrap(),
            Some(vec![1, 2, 3, 4, 5])
        );
    }

    #[test]
    fn save_empty_and_large_keys() {
        let dao = dao();
        dao.save_crypt_public_key("test-empty", &[]).unwrap();
        assert_eq!(
            dao.serialized_public_key("test-empty").unwrap(),
            Some(vec![])
        );

        let large: Vec<u8> = (0..4096).map(|i| i as u8).collect();
        dao.save_crypt_public_key("test-large", &large).unwrap();
        assert_eq!(
            dao.serialized_public_key("test-large").unwrap(),
            Some(large)
        );
    }

    #[test]
    fn save_overwrites_existing_key() {
        let dao = dao();
        dao.save_crypt_public_key("test-overwrite", &[1, 2, 3])
            .unwrap();
        dao.save_crypt_public_key("test-overwrite", &[4, 5, 6, 7])
            .unwrap();
        assert_eq!(
            dao.serialized_public_key("test-overwrite").unwrap(),
            Some(vec![4, 5, 6, 7])
        );
    }

    /// What the database is for: a key saved by one run is read by the next, so a restart
    /// does not forget a paired peer.
    #[test]
    fn keys_survive_reopening_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(crate::DB_NAME);
        {
            let dao = SqlSecureDao::new(Arc::new(Database::open(&path).unwrap()));
            dao.save_crypt_public_key("peer", &[7; 91]).unwrap();
        }

        let dao = SqlSecureDao::new(Arc::new(Database::open(&path).unwrap()));
        assert!(dao.exist_crypt_public_key("peer").unwrap());
        assert_eq!(
            dao.serialized_public_key("peer").unwrap(),
            Some(vec![7; 91])
        );
    }

    #[test]
    fn exists_only_after_save() {
        let dao = dao();
        assert!(!dao.exist_crypt_public_key("test-exists").unwrap());
        dao.save_crypt_public_key("test-exists", &[1, 2, 3])
            .unwrap();
        assert!(dao.exist_crypt_public_key("test-exists").unwrap());
    }

    #[test]
    fn delete_removes_only_that_key() {
        let dao = dao();
        dao.save_crypt_public_key("app-a", &[10]).unwrap();
        dao.save_crypt_public_key("app-b", &[20]).unwrap();

        dao.delete_crypt_public_key("app-a").unwrap();
        // Deleting a missing key is not an error.
        dao.delete_crypt_public_key("non-existent-id").unwrap();

        assert!(!dao.exist_crypt_public_key("app-a").unwrap());
        assert_eq!(dao.serialized_public_key("app-a").unwrap(), None);
        assert_eq!(dao.serialized_public_key("app-b").unwrap(), Some(vec![20]));
    }
}
