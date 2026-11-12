//! Read-only view of `appConfig.json` (Kotlin `DesktopAppConfig`).
//!
//! Only the fields the Rust app uses so far are read (storage location and server port). This phase never writes the file,
//! so a corrupt file is not quarantined yet and defaults are used; see "Known,
//! intentional divergences" in docs/REWRITE.md.

use serde::Deserialize;

use crate::persist::OneFilePersist;

pub const CONFIG_FILE_NAME: &str = "appConfig.json";

#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    #[serde(default = "default_true")]
    pub use_default_storage_path: bool,
    #[serde(default)]
    pub storage_path: String,
    /// The paste server port. An `Int` in Kotlin; checked when the server binds it.
    #[serde(default = "default_port")]
    pub port: i32,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            use_default_storage_path: true,
            storage_path: String::new(),
            port: DEFAULT_PORT.into(),
        }
    }
}

/// Kotlin `DesktopAppConfig.port` default.
pub const DEFAULT_PORT: u16 = 13129;

fn default_port() -> i32 {
    DEFAULT_PORT.into()
}

fn default_true() -> bool {
    true
}

pub fn load_app_config(persist: &OneFilePersist) -> AppConfig {
    match persist.read() {
        Ok(config) => config.unwrap_or_default(),
        Err(e) => {
            tracing::error!(
                "failed to read app config {} ({e:?}); using defaults",
                persist.path().display()
            );
            AppConfig::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(json: &[u8]) -> AppConfig {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join(CONFIG_FILE_NAME));
        persist.save_bytes(json).unwrap();
        load_app_config(&persist)
    }

    #[test]
    fn reads_the_used_fields_and_ignores_the_rest() {
        let config = load(
            br#"{"language":"en","port":13130,"useDefaultStoragePath":false,"storagePath":"/data/cp"}"#,
        );
        assert_eq!(
            config,
            AppConfig {
                use_default_storage_path: false,
                storage_path: "/data/cp".to_string(),
                port: 13130,
            }
        );
    }

    #[test]
    fn missing_fields_use_kotlin_defaults() {
        assert_eq!(load(br#"{"language":"en"}"#), AppConfig::default());
    }

    #[test]
    fn corrupt_or_missing_file_uses_defaults() {
        assert_eq!(load(b"{ broken"), AppConfig::default());
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join(CONFIG_FILE_NAME));
        assert_eq!(load_app_config(&persist), AppConfig::default());
    }
}
