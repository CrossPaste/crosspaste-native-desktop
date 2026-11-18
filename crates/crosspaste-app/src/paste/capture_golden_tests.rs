//! Capture parity with the Kotlin desktop: every `pasteboards` case of
//! `kotlin_pasteboard_golden.json` is written to a private named pasteboard, read by the macOS
//! reader, and captured into an in-memory database; the released row must match the one Kotlin
//! released from the same native content, except the cases in [`DIVERGENCES`]. The general
//! pasteboard is never touched.

use std::sync::Arc;

use base64::Engine;
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::paste::paste_state;
use crosspaste_platform::macos::pasteboard::MacosPasteboard;
use crosspaste_platform::pasteboard::Pasteboard;
use crosspaste_storage::Database;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::path::UserDataPathProvider;
use serde_json::{Value, json};

use super::PasteSourceContext;
use super::paste_release_service::PasteReleaseService;
use super::plugin::process_plugin::process_plugins;
use super::plugin::type_plugin::type_plugins;
use super::transferable_consumer::TransferableConsumer;
use crate::sync::paste_receive::non_file_limit_bytes;

const GOLDEN: &str =
    include_str!("../../../crosspaste-core/tests/fixtures/kotlin_pasteboard_golden.json");

/// Cases whose released row differs from Kotlin's (see "Known, intentional divergences" in
/// docs/REWRITE.md), with the reason. The test fails if one starts to match.
const DIVERGENCES: &[(&str, &str)] = &[
    (
        "text_invalid_sequences",
        "Java's UTF-8 decoder replaces an encoded surrogate with one U+FFFD, Rust with three",
    ),
    ("html_crlf", "AWT turns the HTML's CRLF into LF"),
    ("html_nul", "AWT cuts the HTML at the first NUL"),
    (
        "html_ms_format",
        "Kotlin unwraps a CF_HTML header and re-serializes it with ksoup; on macOS the HTML is \
         kept as the pasteboard holds it (CF_HTML is unwrapped by the Windows reader)",
    ),
    (
        "url_file",
        "java.net.URL writes file:///tmp as file:/tmp; NSURL keeps the empty authority",
    ),
    (
        "rtf_only",
        "AppKit offers plain text for RTF-only content, which Rust records; AWT does not, and \
         Kotlin derives the text with Swing's RTF reader",
    ),
    (
        "rtf_non_ascii",
        "as rtf_only: AppKit's text from the RTF instead of Swing's",
    ),
];

/// What a case released: the stored row's fields Kotlin's fixture records, or null.
fn capture(items: &[Vec<(String, Vec<u8>)>], name: &str) -> Value {
    let pasteboard = MacosPasteboard::named(&format!(
        "com.crosspaste.golden.{name}.{}",
        std::process::id()
    ));
    pasteboard
        .set_items(items)
        .expect("set the named pasteboard");
    let contents = pasteboard.read();
    pasteboard.release();

    let database = Arc::new(Database::open_in_memory().unwrap());
    let app_info = AppInfo {
        app_instance_id: "fixture-instance".into(),
        app_version: "1.0.0".into(),
        app_revision: "fixture".into(),
        user_name: "fixture".into(),
        pairing_version: None,
    };
    let storage = Arc::new(UserDataPathProvider::new(
        std::env::temp_dir().join("crosspaste-test-unused-storage"),
    ));
    let dao = Arc::new(SqlPasteDao::new(app_info, database, storage));
    let release = Arc::new(PasteReleaseService::new(
        dao.clone(),
        process_plugins(non_file_limit_bytes(32)),
    ));
    let consumer = TransferableConsumer::new(
        "fixture-instance".into(),
        dao.clone(),
        release,
        type_plugins(),
    );
    if let Some(contents) = contents {
        consumer
            .consume(&contents, PasteSourceContext::default())
            .unwrap();
    }

    let rows = dao.get_paste_data_list(10).unwrap();
    let Some(row) = rows
        .into_iter()
        .find(|p| p.paste_state == paste_state::LOADED)
    else {
        return Value::Null;
    };
    json!({
        "pasteAppearItem": row.paste_appear_item.as_ref().unwrap().to_stored_json(),
        "pasteCollection": row.paste_collection.to_stored_json(),
        "pasteType": row.paste_type,
        "size": row.size,
        "hash": row.hash,
    })
}

#[test]
fn captures_release_what_kotlin_released() {
    let golden: Value = serde_json::from_str(GOLDEN).unwrap();
    let mut mismatches = Vec::new();
    for case in golden["pasteboards"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let items: Vec<Vec<(String, Vec<u8>)>> = case["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                item.as_array()
                    .unwrap()
                    .iter()
                    .map(|entry| {
                        let data = base64::engine::general_purpose::STANDARD
                            .decode(entry["data"].as_str().unwrap())
                            .unwrap();
                        (entry["type"].as_str().unwrap().to_owned(), data)
                    })
                    .collect()
            })
            .collect();
        let rust = capture(&items, name);
        let kotlin = &case["released"];
        let divergent = DIVERGENCES.iter().any(|(n, _)| *n == name);
        if divergent {
            assert_ne!(&rust, kotlin, "no longer divergent: {name}");
        } else if &rust != kotlin {
            mismatches.push(format!("{name}:\n  kotlin {kotlin}\n  rust   {rust}"));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// The polling service, on real AppKit from the runtime's threads: a write to a named
/// pasteboard after start is recorded within a few polls, and the content present at start is
/// skipped as pre-launch content.
#[tokio::test(flavor = "multi_thread")]
async fn the_polling_service_records_a_change_on_a_named_pasteboard() {
    use crosspaste_core::paste::PasteItem;

    use super::macos_pasteboard_service::{MacosPasteboardService, PasteboardConfig};
    use super::source_exclusion::DesktopSourceExclusionService;

    let pasteboard = MacosPasteboard::named(&format!(
        "com.crosspaste.golden.polling.{}",
        std::process::id()
    ));
    let text = |value: &str| {
        vec![vec![(
            "public.utf8-plain-text".to_owned(),
            value.as_bytes().to_vec(),
        )]]
    };
    pasteboard.set_items(&text("before start")).unwrap();

    let database = Arc::new(Database::open_in_memory().unwrap());
    let app_info = AppInfo {
        app_instance_id: "fixture-instance".into(),
        app_version: "1.0.0".into(),
        app_revision: "fixture".into(),
        user_name: "fixture".into(),
        pairing_version: None,
    };
    let storage = Arc::new(UserDataPathProvider::new(
        std::env::temp_dir().join("crosspaste-test-unused-storage"),
    ));
    let dao = Arc::new(SqlPasteDao::new(app_info, database, storage));
    let release = Arc::new(PasteReleaseService::new(
        dao.clone(),
        process_plugins(non_file_limit_bytes(32)),
    ));
    let consumer = Arc::new(TransferableConsumer::new(
        "fixture-instance".into(),
        dao.clone(),
        release,
        type_plugins(),
    ));
    let service = Arc::new(MacosPasteboardService::new(
        Arc::new(pasteboard.clone()),
        consumer,
        DesktopSourceExclusionService::new("[]", "[]"),
        PasteboardConfig {
            enable_skip_pre_launch_pasteboard_content: true,
            last_pasteboard_change_count: -1,
        },
    ));
    service.start();
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    pasteboard.set_items(&text("after start")).unwrap();

    let mut texts = Vec::new();
    for _ in 0..30 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        texts = dao
            .get_paste_data_list(10)
            .unwrap()
            .into_iter()
            .filter(|p| p.paste_state == paste_state::LOADED)
            .filter_map(|p| match p.paste_appear_item {
                Some(PasteItem::Text(t)) => Some(t.text),
                _ => None,
            })
            .collect();
        if !texts.is_empty() {
            break;
        }
    }
    service.stop();
    pasteboard.release();
    assert_eq!(texts, ["after start"]);
}
