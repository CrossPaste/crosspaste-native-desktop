//! Capture parity with the Kotlin desktop: every `pasteboards` case of
//! `kotlin_pasteboard_golden.json` is written to a private named pasteboard, read by the macOS
//! reader, and captured into an in-memory database; the released row must match the one Kotlin
//! released from the same native content, except the cases in [`DIVERGENCES`]. The general
//! pasteboard is never touched.
//!
//! The content is written by `tools/fixture-gen/pasteboard.js` in a separate `osascript`
//! process, as the Kotlin fixture generator wrote it and as another application would. Written
//! from this process, AppKit would serve some types itself (plain text converted from RTF-only
//! content, requested synchronously from a background thread), which no capture sees.

use std::process::Command;
use std::sync::Arc;

use base64::Engine;
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::paste::{PasteItem, paste_state};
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

const PASTEBOARD_HELPER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tools/fixture-gen/pasteboard.js"
);

/// Kotlin `DesktopAppConfig.maxNonFilePasteSize`'s default, which the fixture generator used.
const MAX_NON_FILE_PASTE_SIZE: i64 = 8;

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
];

/// A named pasteboard for one test, unique to this process.
fn named_pasteboard(name: &str) -> MacosPasteboard {
    MacosPasteboard::named(&format!(
        "com.crosspaste.golden.{name}.{}",
        std::process::id()
    ))
}

/// Replaces the named pasteboard's content from another process. `items` is the fixture's
/// form: one array per item of `{"type", "data" (base64)}`.
fn write_from_another_process(name: &str, items: &Value) {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), json!({ "items": items }).to_string()).unwrap();
    let output = Command::new("osascript")
        .args(["-l", "JavaScript", PASTEBOARD_HELPER, "set"])
        .arg(file.path())
        .arg(format!(
            "com.crosspaste.golden.{name}.{}",
            std::process::id()
        ))
        .output()
        .expect("run osascript");
    assert!(
        output.status.success(),
        "pasteboard.js set failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn consumer() -> (Arc<SqlPasteDao>, Arc<TransferableConsumer>) {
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
        process_plugins(non_file_limit_bytes(MAX_NON_FILE_PASTE_SIZE)),
    ));
    let consumer = Arc::new(TransferableConsumer::new(
        "fixture-instance".into(),
        dao.clone(),
        release,
        type_plugins(),
    ));
    (dao, consumer)
}

/// What a case released: the stored row's fields Kotlin's fixture records, or null.
fn capture(items: &Value, name: &str) -> Value {
    let pasteboard = named_pasteboard(name);
    write_from_another_process(name, items);
    let contents = pasteboard.read();
    pasteboard.release();

    let (dao, consumer) = consumer();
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
        let rust = capture(&case["items"], name);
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

/// The polling service, on real AppKit from the runtime's threads: a write from another process
/// after start is recorded within a few polls. (The pre-launch skip depends on which poll sees
/// the content first, so it is tested deterministically against a fake pasteboard.)
#[tokio::test(flavor = "multi_thread")]
async fn the_polling_service_records_a_change_on_a_named_pasteboard() {
    use super::macos_pasteboard_service::{MacosPasteboardService, PasteboardConfig};
    use super::source_exclusion::DesktopSourceExclusionService;

    let name = "polling";
    let text = |value: &str| {
        let data = base64::engine::general_purpose::STANDARD.encode(value);
        json!([[{ "type": "public.utf8-plain-text", "data": data }]])
    };
    let pasteboard = named_pasteboard(name);

    let (dao, consumer) = consumer();
    let service = Arc::new(MacosPasteboardService::new(
        Arc::new(pasteboard.clone()),
        consumer,
        DesktopSourceExclusionService::new("[]", "[]"),
        PasteboardConfig {
            enable_skip_pre_launch_pasteboard_content: false,
            last_pasteboard_change_count: -1,
        },
    ));
    service.start();
    write_from_another_process(name, &text("after start"));

    let mut texts = Vec::new();
    for _ in 0..50 {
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
