//! Repeats the queries the Kotlin DAOs ran on a copy of a real database and compares the
//! results (the phase 4 gate). It needs local data, so it is ignored by default:
//!
//! 1. Copy the development database (see "Development database" in `docs/REWRITE.md`).
//! 2. Run the Kotlin `checkDevDatabase` test in `tools/fixture-gen` on the copy, with
//!    `CROSSPASTE_DEV_DB`, `CROSSPASTE_DEV_DB_CHECK_OUT`, and `CROSSPASTE_DEV_APP_INSTANCE_ID`.
//! 3. With the same `CROSSPASTE_DEV_DB` and `CROSSPASTE_DEV_DB_CHECK_OUT`, run
//!    `cargo test -p crosspaste-storage --test dev_database -- --ignored --nocapture`.

use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::paste::PasteItem;
use crosspaste_core::paste::search_content::{create_search_content, create_search_terms};
use crosspaste_storage::Database;
use crosspaste_storage::paste::{PasteSearch, SqlPasteDao, SqlPasteTagDao};
use serde_json::{Value, json};

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

/// Copies the database with its WAL, if it has one, so uncheckpointed writes come along.
fn copy_database(from: &str, to: &std::path::Path) {
    std::fs::copy(from, to).unwrap();
    let wal = format!("{from}-wal");
    if std::path::Path::new(&wal).exists() {
        std::fs::copy(&wal, format!("{}-wal", to.display())).unwrap();
    }
}

fn sorted_by_id(mut values: Vec<Value>) -> Vec<Value> {
    values.sort_by_key(|v| v["id"].as_i64());
    values
}

fn strings(value: &Value) -> Vec<String> {
    serde_json::from_value(value.clone()).unwrap()
}

#[test]
#[ignore = "needs a local copy of a real database and the Kotlin output"]
fn queries_match_kotlin_on_the_dev_database() {
    let kotlin: Value =
        serde_json::from_str(&std::fs::read_to_string(env("CROSSPASTE_DEV_DB_CHECK_OUT")).unwrap())
            .unwrap();
    // Work on a copy: opening must not change the input.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crosspaste.db");
    copy_database(&env("CROSSPASTE_DEV_DB"), &path);
    let database = Arc::new(Database::open(&path).unwrap());
    let app_info = AppInfo {
        app_instance_id: kotlin["appInstanceId"].as_str().unwrap().into(),
        app_version: "1.0.0".into(),
        app_revision: "Unknown".into(),
        user_name: "user".into(),
        pairing_version: None,
    };
    report_search_content(&database);
    let dao = SqlPasteDao::new(app_info, database.clone());
    let tag_dao = SqlPasteTagDao::new(database);

    let tags: Vec<Value> = tag_dao
        .get_all_tags()
        .unwrap()
        .iter()
        .map(|t| json!({"id": t.id, "name": t.name, "color": t.color, "sortOrder": t.sort_order}))
        .collect();
    // Neither side orders ties (tags) or sources at all, so compare them sorted.
    assert_eq!(
        sorted_by_id(tags),
        sorted_by_id(kotlin["tags"].as_array().unwrap().clone())
    );
    assert_eq!(dao.get_active_count().unwrap(), kotlin["activeCount"]);
    assert_eq!(dao.get_size(true).unwrap(), kotlin["size"]);
    assert_eq!(dao.get_size(false).unwrap(), kotlin["taggedSize"]);
    assert_eq!(
        dao.get_min_paste_data_create_time().unwrap(),
        kotlin["minCreateTime"].as_i64()
    );
    let mut sources = dao.get_distinct_sources().unwrap();
    let mut kotlin_sources = strings(&kotlin["distinctSources"]);
    sources.sort();
    kotlin_sources.sort();
    assert_eq!(sources, kotlin_sources);

    let (mut same_terms, mut term_divergences) = (0, Vec::new());
    for case in kotlin["searches"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let kotlin_terms = strings(&case["terms"]);
        let search = PasteSearch {
            search_terms: kotlin_terms.clone(),
            local: case["local"].as_bool(),
            paste_type_list: serde_json::from_value(case["types"].clone()).unwrap(),
            sort: case["sort"].as_bool().unwrap(),
            tag: case["tag"].as_i64(),
            limit: case["limit"].as_i64().unwrap(),
        };

        // The DAO itself: Kotlin's terms must give Kotlin's rows, in Kotlin's order.
        let results = dao.search_paste_data(&search).unwrap();
        let ids: Vec<i64> = results.iter().map(|p| p.id).collect();
        let kotlin_ids: Vec<i64> = serde_json::from_value(case["ids"].clone()).unwrap();
        assert_eq!(ids, kotlin_ids, "{name}");
        let tags_of_first: Vec<Vec<i64>> = results
            .iter()
            .take(20)
            .map(|p| tag_dao.get_paste_tags(p.id).unwrap())
            .collect();
        assert_eq!(
            Value::from(tags_of_first),
            case["tagsOfFirst"],
            "{name} tags"
        );

        // The terms a Rust search would use instead.
        if let Some(query) = case["query"].as_str() {
            let rust_terms = create_search_terms(query);
            if rust_terms == kotlin_terms {
                same_terms += 1;
            } else {
                let rust_ids: Vec<i64> = dao
                    .search_paste_data(&PasteSearch {
                        search_terms: rust_terms.clone(),
                        ..search
                    })
                    .unwrap()
                    .iter()
                    .map(|p| p.id)
                    .collect();
                term_divergences.push(format!(
                    "{name}: kotlin terms {kotlin_terms:?} -> {} rows, rust terms {rust_terms:?} -> {} rows",
                    kotlin_ids.len(),
                    rust_ids.len()
                ));
            }
        }
    }
    println!(
        "{} searches match; {same_terms} queries split the same way",
        kotlin["searches"].as_array().unwrap().len()
    );
    for divergence in &term_divergences {
        println!("search terms differ (CJK segmentation): {divergence}");
    }
}

/// How many stored text rows get the same search text from Rust as Kotlin wrote. Only
/// reported: CJK and Hangul segmentation differs by design. (URL rows also hold the page
/// title, which a later update adds.)
fn report_search_content(database: &Database) {
    let conn = database.connection();
    let mut statement = conn
        .prepare(
            "SELECT id, source, pasteAppearItem, pasteSearchContent FROM PasteDataEntity \
             WHERE pasteType = 0 AND pasteState = 1",
        )
        .unwrap();
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })
        .unwrap();
    let (mut same, mut differ) = (0, Vec::new());
    for row in rows {
        let (id, source, item, stored) = row.unwrap();
        let text = match item.as_deref().and_then(PasteItem::from_stored_json) {
            Some(PasteItem::Text(item)) => item.text.to_lowercase(),
            _ => continue,
        };
        if Some(create_search_content(source.as_deref(), [text.as_str()])) == stored {
            same += 1;
        } else {
            differ.push(id);
        }
    }
    println!(
        "search text: {same} rows as Kotlin wrote them, {} differ (ids {differ:?})",
        differ.len()
    );
}
