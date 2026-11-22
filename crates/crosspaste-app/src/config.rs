//! Read-only view of `appConfig.json` (Kotlin `DesktopAppConfig`).
//!
//! Only the fields the Rust app uses so far are read, including the pull sender's sync
//! settings. This phase never writes the file,
//! so a corrupt file is not quarantined yet and defaults are used; see
//! `docs/rewrite/divergences/data-and-storage.md`.

use crosspaste_core::paste::{PasteData, PasteItem, PasteType};
use serde::Deserialize;

use crate::persist::OneFilePersist;

pub const CONFIG_FILE_NAME: &str = "appConfig.json";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    /// UI language code stored in `appConfig.json` (Kotlin legacy codes: `en`, `zh`, `zh_hant`, …).
    /// `None` when the user has not explicitly saved a language preference yet, allowing first-launch
    /// detection from the OS preferred locale.
    #[serde(default)]
    pub language: Option<String>,
    /// Whether the GUI app registers itself to launch at login (Kotlin `enableAutoStartUp`).
    #[serde(default = "default_true")]
    pub enable_auto_start_up: bool,
    #[serde(default = "default_true")]
    pub use_default_storage_path: bool,
    #[serde(default)]
    pub storage_path: String,
    /// The paste server port. An `Int` in Kotlin; checked when the server binds it.
    #[serde(default = "default_port")]
    pub port: i32,
    /// Whether this device is discoverable on the network at all.
    #[serde(default = "default_true")]
    pub enable_discovery: bool,
    /// The interface names the user chose, as a JSON array inside a string (Kotlin stores it
    /// so); `[]` lets the app pick one.
    #[serde(default = "default_empty_json_list")]
    pub use_network_interfaces: String,
    #[serde(default = "default_true")]
    pub enable_auto_paste_pull: bool,
    /// Whether the newest item from a history pull is written to the system clipboard.
    #[serde(default)]
    pub enable_auto_pull_write_clipboard: bool,
    #[serde(default)]
    pub enable_encrypt_sync: bool,
    #[serde(default)]
    pub enable_clipboard_relay: bool,
    /// Maximum size in MiB of an individual non-file flavor in a received paste.
    #[serde(default = "default_max_non_file_paste_size")]
    pub max_non_file_paste_size: i64,
    /// File items larger than this many MiB are received outside managed storage.
    #[serde(default = "default_max_backup_file_size")]
    pub max_backup_file_size: i64,
    #[serde(default)]
    pub large_file_destination_path: String,
    /// Whether a nearby device may ask this one to show its pairing PIN
    /// (`/sync/showPairingCode`), which opens the pairing v3 acceptance window.
    #[serde(default = "default_true")]
    pub enable_remote_show_pairing_code: bool,
    /// Whether the clipboard is captured at all.
    #[serde(default = "default_true")]
    pub enable_pasteboard_listening: bool,
    /// Whether the content already on the clipboard at launch is ignored.
    #[serde(default = "default_true")]
    pub enable_skip_pre_launch_pasteboard_content: bool,
    /// When true, clipboard writes include only items in the primary item's category (files vs
    /// non-file content); when false, every item is offered.
    #[serde(default = "default_true")]
    pub paste_primary_type_only: bool,
    /// The macOS change count when capture last stopped (Kotlin writes it; -1 before that).
    #[serde(default = "default_last_pasteboard_change_count")]
    pub last_pasteboard_change_count: i64,
    /// Applications never captured from: exact names, as a JSON array inside a string.
    #[serde(default = "default_empty_json_list")]
    pub source_exclusions: String,
    /// Case-insensitive substrings of excluded application names, as a JSON array inside a
    /// string.
    #[serde(default = "default_empty_json_list")]
    pub source_exclusion_patterns: String,
    /// Height in logical units (dp/pt) of the bottom horizontal search window (Kotlin default 332).
    #[serde(default = "default_search_window_height")]
    pub search_window_height: i32,
    #[serde(flatten)]
    pub paste_sync: PasteSyncConfig,
}

/// The sender-side paste settings from Kotlin `DesktopAppConfig`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PasteSyncConfig {
    pub enable_sync_text: bool,
    pub enable_sync_url: bool,
    pub enable_sync_html: bool,
    pub enable_sync_rtf: bool,
    pub enable_sync_image: bool,
    pub enable_sync_file: bool,
    pub enable_sync_color: bool,
    pub enabled_sync_file_size_limit: bool,
    /// MiB, as stored in `appConfig.json`.
    pub max_sync_file_size: i64,
}

impl PasteSyncConfig {
    pub(crate) fn allows_paste(&self, paste: &PasteData) -> bool {
        let type_enabled = match paste.paste_type() {
            PasteType::TEXT => self.enable_sync_text,
            PasteType::URL => self.enable_sync_url,
            PasteType::HTML => self.enable_sync_html,
            PasteType::RTF => self.enable_sync_rtf,
            PasteType::IMAGE => self.enable_sync_image,
            PasteType::FILE => self.enable_sync_file,
            PasteType::COLOR => self.enable_sync_color,
            _ => true,
        };
        if !type_enabled || !self.enabled_sync_file_size_limit {
            return type_enabled;
        }
        let max_file_size = paste
            .appear_items()
            .filter_map(|item| match item {
                PasteItem::Files(files) | PasteItem::Images(files) => Some(files.size),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        // Kotlin stores the threshold in MiB and treats equality as over the limit.
        max_file_size < self.max_sync_file_size.wrapping_mul(1024 * 1024)
    }
}

impl Default for PasteSyncConfig {
    fn default() -> Self {
        Self {
            enable_sync_text: true,
            enable_sync_url: true,
            enable_sync_html: true,
            enable_sync_rtf: true,
            enable_sync_image: true,
            enable_sync_file: true,
            enable_sync_color: true,
            enabled_sync_file_size_limit: true,
            max_sync_file_size: 512,
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            language: None,
            enable_auto_start_up: true,
            use_default_storage_path: true,
            storage_path: String::new(),
            port: DEFAULT_PORT.into(),
            enable_discovery: true,
            use_network_interfaces: default_empty_json_list(),
            enable_auto_paste_pull: true,
            enable_auto_pull_write_clipboard: false,
            enable_encrypt_sync: false,
            enable_clipboard_relay: false,
            max_non_file_paste_size: default_max_non_file_paste_size(),
            max_backup_file_size: default_max_backup_file_size(),
            large_file_destination_path: String::new(),
            enable_remote_show_pairing_code: true,
            enable_pasteboard_listening: true,
            enable_skip_pre_launch_pasteboard_content: true,
            paste_primary_type_only: true,
            last_pasteboard_change_count: default_last_pasteboard_change_count(),
            source_exclusions: default_empty_json_list(),
            source_exclusion_patterns: default_empty_json_list(),
            search_window_height: default_search_window_height(),
            paste_sync: PasteSyncConfig::default(),
        }
    }
}

fn default_empty_json_list() -> String {
    "[]".into()
}

/// Kotlin `DesktopAppConfig.port` default.
pub const DEFAULT_PORT: u16 = 13129;

fn default_port() -> i32 {
    DEFAULT_PORT.into()
}

fn default_true() -> bool {
    true
}

fn default_last_pasteboard_change_count() -> i64 {
    -1
}

fn default_max_non_file_paste_size() -> i64 {
    8
}

fn default_max_backup_file_size() -> i64 {
    32
}

/// Kotlin `DesktopAppConfig.searchWindowHeight` default.
pub const DEFAULT_SEARCH_WINDOW_HEIGHT: i32 = 332;

fn default_search_window_height() -> i32 {
    DEFAULT_SEARCH_WINDOW_HEIGHT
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

/// Updates a single string field in `appConfig.json` while preserving all other fields
/// (including Kotlin-only settings that Rust does not model yet).
pub fn update_app_config_string_field(
    persist: &OneFilePersist,
    key: &str,
    value: &str,
) -> std::io::Result<()> {
    let mut map = match persist.read::<serde_json::Map<String, serde_json::Value>>() {
        Ok(Some(existing)) => existing,
        Ok(None) => serde_json::Map::new(),
        Err(crate::persist::ReadError::Io(e)) => return Err(e),
        Err(crate::persist::ReadError::Corrupt(e)) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("corrupt app config {}: {e}", persist.path().display()),
            ));
        }
    };
    map.insert(key.to_owned(), serde_json::Value::String(value.to_owned()));
    persist.save(&map)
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
            br#"{"language":"en","port":13130,"useDefaultStoragePath":false,"storagePath":"/data/cp",
                "enableDiscovery":false,"useNetworkInterfaces":"[\"en0\"]","enableClipboardRelay":true,
                "maxBackupFileSize":48,"largeFileDestinationPath":"/data/downloads"}"#,
        );
        assert_eq!(
            config,
            AppConfig {
                language: Some("en".to_string()),
                use_default_storage_path: false,
                storage_path: "/data/cp".to_string(),
                port: 13130,
                enable_discovery: false,
                use_network_interfaces: r#"["en0"]"#.into(),
                enable_clipboard_relay: true,
                max_backup_file_size: 48,
                large_file_destination_path: "/data/downloads".into(),
                ..AppConfig::default()
            }
        );
    }

    /// The capture settings under Kotlin's names, and Kotlin's defaults when absent.
    #[test]
    fn reads_the_capture_settings() {
        let config = load(
            br#"{"enablePasteboardListening":false,"enableSkipPreLaunchPasteboardContent":false,
                "lastPasteboardChangeCount":4711,"sourceExclusions":"[\"Bitwarden\"]",
                "sourceExclusionPatterns":"[\"pass\"]"}"#,
        );
        assert!(!config.enable_pasteboard_listening);
        assert!(!config.enable_skip_pre_launch_pasteboard_content);
        assert_eq!(config.last_pasteboard_change_count, 4711);
        assert_eq!(config.source_exclusions, r#"["Bitwarden"]"#);
        assert_eq!(config.source_exclusion_patterns, r#"["pass"]"#);

        let defaults = AppConfig::default();
        assert!(defaults.enable_pasteboard_listening);
        assert!(defaults.enable_skip_pre_launch_pasteboard_content);
        assert_eq!(defaults.last_pasteboard_change_count, -1);
        assert_eq!(defaults.source_exclusions, "[]");
        assert_eq!(defaults.source_exclusion_patterns, "[]");
    }

    #[test]
    fn missing_fields_use_kotlin_defaults() {
        assert_eq!(load(br#"{}"#), AppConfig::default());
        assert_eq!(
            load(br#"{"language":"en"}"#),
            AppConfig {
                language: Some("en".to_string()),
                ..AppConfig::default()
            }
        );
        assert!(!AppConfig::default().enable_clipboard_relay);
    }

    #[test]
    fn reads_the_flat_kotlin_paste_sync_settings() {
        let config = load(
            br#"{"enableSyncText":false,"enableSyncUrl":false,"enableSyncHtml":false,
                "enableSyncRtf":false,"enableSyncImage":false,"enableSyncFile":false,
                "enableSyncColor":false,"enabledSyncFileSizeLimit":false,"maxSyncFileSize":8}"#,
        );
        assert_eq!(
            config.paste_sync,
            PasteSyncConfig {
                enable_sync_text: false,
                enable_sync_url: false,
                enable_sync_html: false,
                enable_sync_rtf: false,
                enable_sync_image: false,
                enable_sync_file: false,
                enable_sync_color: false,
                enabled_sync_file_size_limit: false,
                max_sync_file_size: 8,
            }
        );
    }

    #[test]
    fn reads_kotlin_pull_client_settings() {
        let config = load(
            br#"{"enableAutoPastePull":false,"enableAutoPullWriteClipboard":true,"enableEncryptSync":true,"maxNonFilePasteSize":4}"#,
        );
        assert!(!config.enable_auto_paste_pull);
        assert!(config.enable_auto_pull_write_clipboard);
        assert!(config.enable_encrypt_sync);
        assert_eq!(config.max_non_file_paste_size, 4);
        assert!(!AppConfig::default().enable_auto_pull_write_clipboard);
    }

    #[test]
    fn reads_the_remote_show_pairing_code_switch() {
        assert!(AppConfig::default().enable_remote_show_pairing_code);
        assert!(!load(br#"{"enableRemoteShowPairingCode":false}"#).enable_remote_show_pairing_code);
    }

    #[test]
    fn reads_the_auto_startup_switch() {
        assert!(AppConfig::default().enable_auto_start_up);
        assert!(!load(br#"{"enableAutoStartUp":false}"#).enable_auto_start_up);
    }

    #[test]
    fn corrupt_or_missing_file_uses_defaults() {
        assert_eq!(load(b"{ broken"), AppConfig::default());
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join(CONFIG_FILE_NAME));
        assert_eq!(load_app_config(&persist), AppConfig::default());
    }

    #[test]
    fn update_string_field_preserves_unknown_kotlin_fields() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join(CONFIG_FILE_NAME));
        persist
            .save_bytes(br#"{"language":"en","customKotlinKey":123,"port":13130}"#)
            .unwrap();

        update_app_config_string_field(&persist, "language", "zh_hant").unwrap();

        let raw: serde_json::Value = persist.read().unwrap().unwrap();
        assert_eq!(raw["language"], "zh_hant");
        assert_eq!(raw["customKotlinKey"], 123);
        assert_eq!(raw["port"], 13130);
        assert_eq!(
            load_app_config(&persist).language.as_deref(),
            Some("zh_hant")
        );
    }
}
