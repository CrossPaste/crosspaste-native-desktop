//! Read-only view of `appConfig.json` (Kotlin `DesktopAppConfig`).
//!
//! Only the fields the Rust app uses so far are read. This phase never writes the file,
//! so a corrupt file is not quarantined yet and defaults are used; see "Known,
//! intentional divergences" in docs/REWRITE.md.

use serde::Deserialize;

use crate::persist::OneFilePersist;

pub const CONFIG_FILE_NAME: &str = "appConfig.json";

#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageConfig {
    #[serde(default = "default_true")]
    pub use_default_storage_path: bool,
    #[serde(default)]
    pub storage_path: String,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            use_default_storage_path: true,
            storage_path: String::new(),
        }
    }
}

fn default_true() -> bool {
    true
}

pub fn load_storage_config(persist: &OneFilePersist) -> StorageConfig {
    match persist.read() {
        Ok(config) => config.unwrap_or_default(),
        Err(e) => {
            tracing::error!(
                "failed to read app config {} ({e:?}); using defaults",
                persist.path().display()
            );
            StorageConfig::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(json: &[u8]) -> StorageConfig {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join(CONFIG_FILE_NAME));
        persist.save_bytes(json).unwrap();
        load_storage_config(&persist)
    }

    #[test]
    fn reads_storage_fields_and_ignores_the_rest() {
        let config = load(
            br#"{"language":"en","port":13129,"useDefaultStoragePath":false,"storagePath":"/data/cp"}"#,
        );
        assert_eq!(
            config,
            StorageConfig {
                use_default_storage_path: false,
                storage_path: "/data/cp".to_string(),
            }
        );
    }

    #[test]
    fn missing_fields_use_kotlin_defaults() {
        assert_eq!(load(br#"{"language":"en"}"#), StorageConfig::default());
    }

    #[test]
    fn corrupt_or_missing_file_uses_defaults() {
        assert_eq!(load(b"{ broken"), StorageConfig::default());
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join(CONFIG_FILE_NAME));
        assert_eq!(load_storage_config(&persist), StorageConfig::default());
    }
}
