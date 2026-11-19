//! Query and command facade exposed by `crosspaste-app` to `crosspaste-ui`.
//!
//! `crosspaste-ui` never touches storage, networking, or platform pasteboards directly; all
//! clipboard reads, searches, and writebacks flow through [`UiService`].

use std::sync::Arc;

use crosspaste_core::paste::search_content::create_search_terms;
use crosspaste_core::paste::{PasteData, PasteType, paste_state, reader};
use crosspaste_storage::paste::{PasteSearch, SqlPasteDao};
use crosspaste_ui::{PasteRow, PasteUiBackend};
use tokio::sync::broadcast;

use crate::paste::macos_pasteboard_service::MacosPasteboardService;

const PREVIEW_MAX_CHARS: usize = 200;

/// Application-layer backend for the minimal Slint UI.
pub struct UiService {
    paste_dao: Arc<SqlPasteDao>,
    pasteboard_service: Option<Arc<MacosPasteboardService>>,
    runtime_handle: tokio::runtime::Handle,
    changes: broadcast::Sender<()>,
}

impl UiService {
    pub fn new(
        paste_dao: Arc<SqlPasteDao>,
        pasteboard_service: Option<Arc<MacosPasteboardService>>,
        runtime_handle: tokio::runtime::Handle,
        changes: broadcast::Sender<()>,
    ) -> Self {
        Self {
            paste_dao,
            pasteboard_service,
            runtime_handle,
            changes,
        }
    }
}

impl PasteUiBackend for UiService {
    fn search_pastes(&self, query: &str, limit: usize) -> Result<Vec<PasteRow>, String> {
        let search_terms = create_search_terms(query);
        let limit = i64::try_from(limit).unwrap_or(100).max(1);
        let search = PasteSearch::new(search_terms, limit);
        let pastes = self
            .paste_dao
            .search_paste_data(&search)
            .map_err(|error| error.to_string())?;
        Ok(pastes.iter().map(to_paste_row).collect())
    }

    fn select_paste(&self, id: i64) -> Result<bool, String> {
        let paste = self
            .paste_dao
            .get_loaded_paste_data(id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("paste #{id} is not available"))?;
        let Some(pasteboard) = &self.pasteboard_service else {
            return Err("clipboard write is not available on this platform yet".into());
        };
        Ok(self
            .runtime_handle
            .block_on(pasteboard.try_write_pasteboard(&paste, false, None)))
    }

    fn subscribe_changes(&self, on_change: Box<dyn Fn() + Send + Sync>) {
        let mut rx = self.changes.subscribe();
        self.runtime_handle.spawn(async move {
            while let Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) = rx.recv().await {
                on_change();
            }
        });
    }
}

fn to_paste_row(paste: &PasteData) -> PasteRow {
    let loading = paste.paste_state == paste_state::LOADING;
    let raw_preview = paste
        .paste_appear_item
        .as_ref()
        .map(reader::get_summary)
        .unwrap_or_default();
    let preview = format_preview(&raw_preview, loading);

    PasteRow {
        id: paste.id,
        preview,
        type_label: paste_type_label(paste.paste_type()).to_owned(),
        source: paste.source.clone().unwrap_or_default(),
        remote: paste.remote,
        loading,
    }
}

fn paste_type_label(paste_type: PasteType) -> &'static str {
    match paste_type {
        PasteType::TEXT => "Text",
        PasteType::URL => "URL",
        PasteType::HTML => "HTML",
        PasteType::RTF => "RTF",
        PasteType::IMAGE => "Image",
        PasteType::FILE => "File",
        PasteType::COLOR => "Color",
        _ => "Item",
    }
}

fn format_preview(raw: &str, loading: bool) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return if loading {
            "Loading...".to_owned()
        } else {
            "(empty)".to_owned()
        };
    }
    let mut chars = collapsed.chars();
    let truncated: String = chars.by_ref().take(PREVIEW_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{truncated}...")
    } else {
        truncated
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use crosspaste_core::paste::create;
    use crosspaste_core::paste::{PasteCollection, PasteItem};
    use crosspaste_platform::pasteboard::{
        ActiveApp, Pasteboard, PasteboardChange, PasteboardContents, RemoteSource, Representation,
    };
    use crosspaste_storage::paste::SqlPasteDao;
    use crosspaste_storage::path::UserDataPathProvider;
    use crosspaste_storage::{DB_NAME, Database};

    use crate::app_info_factory::create_app_info;
    use crate::paste::macos_pasteboard_service::{MacosPasteboardService, PasteboardConfig};
    use crate::paste::paste_release_service::PasteReleaseService;
    use crate::paste::plugin::process_plugin::process_plugins;
    use crate::paste::plugin::type_plugin::{
        FilePluginDependencies, PasteWriteScope, type_plugins,
    };
    use crate::paste::source_exclusion::DesktopSourceExclusionService;
    use crate::paste::system_image_writer;
    use crate::paste::transferable_consumer::TransferableConsumer;
    use crate::paste::transferable_producer::TransferableProducer;

    use super::*;

    struct FakePasteboard {
        written: Mutex<Vec<(PasteboardContents, bool)>>,
        change_count: Mutex<i64>,
    }

    impl FakePasteboard {
        fn new() -> Self {
            Self {
                written: Mutex::new(Vec::new()),
                change_count: Mutex::new(1),
            }
        }
    }

    impl Pasteboard for FakePasteboard {
        fn change_count(&self) -> i64 {
            *self.change_count.lock().unwrap()
        }

        fn change(&self, _known: i64) -> PasteboardChange {
            PasteboardChange {
                change_count: self.change_count(),
                remote: RemoteSource::Local,
                from_crosspaste: false,
                concealed: false,
            }
        }

        fn read(&self) -> Option<PasteboardContents> {
            None
        }

        fn active_app(&self) -> Option<ActiveApp> {
            None
        }

        fn write(&self, contents: &PasteboardContents, local_only: bool) -> Option<i64> {
            self.written
                .lock()
                .unwrap()
                .push((contents.clone(), local_only));
            let mut count = self.change_count.lock().unwrap();
            *count += 1;
            Some(*count)
        }
    }

    fn setup_dao(dir: &std::path::Path) -> (Arc<SqlPasteDao>, Arc<UserDataPathProvider>) {
        let db = Arc::new(Database::open(&dir.join(DB_NAME)).unwrap());
        let paths = Arc::new(UserDataPathProvider::new(dir.to_path_buf()));
        let app_info = create_app_info("local-device".into());
        let dao = Arc::new(SqlPasteDao::new(app_info, db, paths.clone()));
        (dao, paths)
    }

    fn insert_text_paste(dao: &SqlPasteDao, text: &str, source: Option<&str>) -> i64 {
        let item = PasteItem::Text(create::text(Vec::new(), text.into(), None));
        let paste = PasteData {
            app_instance_id: "local-device".into(),
            paste_appear_item: Some(item.clone()),
            paste_collection: PasteCollection::default(),
            paste_type: PasteType::TEXT.code,
            source: source.map(str::to_owned),
            size: item.size(),
            hash: item.hash().to_owned(),
            paste_search_content: Some(create_search_content_for_test(source, text)),
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        };
        dao.create_paste_data(&paste, None).unwrap()
    }

    fn create_search_content_for_test(source: Option<&str>, text: &str) -> String {
        crosspaste_core::paste::search_content::create_search_content(
            source,
            std::iter::once(text.to_lowercase().as_str()),
        )
    }

    #[test]
    fn lists_and_searches_pastes_via_dao() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (dao, _paths) = setup_dao(dir.path());

        let first = insert_text_paste(&dao, "hello rust world", Some("Terminal"));
        let second = insert_text_paste(&dao, "second clipboard entry", Some("Safari"));

        let (tx, _) = broadcast::channel(8);
        let service = UiService::new(dao, None, rt.handle().clone(), tx);

        let all = service.search_pastes("", 20).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, second);
        assert_eq!(all[0].type_label, "Text");
        assert_eq!(all[0].source, "Safari");
        assert_eq!(all[0].preview, "second clipboard entry");
        assert_eq!(all[1].id, first);

        let filtered = service.search_pastes("rust", 20).unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, first);
        assert_eq!(filtered[0].source, "Terminal");
    }

    #[test]
    fn select_paste_writes_back_to_pasteboard() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (dao, paths) = setup_dao(dir.path());
        let id = insert_text_paste(&dao, "copy me back", Some("Notes"));

        let fake = Arc::new(FakePasteboard::new());
        let plugins = type_plugins(FilePluginDependencies {
            app_instance_id: "local-device".into(),
            max_backup_file_size: 100,
            user_data_path_provider: paths.clone(),
            image_writer: system_image_writer(),
        });
        let release = Arc::new(PasteReleaseService::new(
            dao.clone(),
            paths.clone(),
            process_plugins(1024 * 1024, paths),
        ));
        let consumer = Arc::new(TransferableConsumer::new(
            "local-device".into(),
            dao.clone(),
            release,
            plugins.clone(),
        ));
        let producer = Arc::new(TransferableProducer::new(plugins));
        let pasteboard_service = Arc::new(MacosPasteboardService::new(
            fake.clone(),
            consumer,
            producer,
            DesktopSourceExclusionService::new("[]", "[]"),
            PasteboardConfig {
                enable_pasteboard_listening: true,
                enable_skip_pre_launch_pasteboard_content: false,
                last_pasteboard_change_count: -1,
                paste_write_scope: PasteWriteScope::PrimaryCategory,
            },
        ));

        let (tx, _) = broadcast::channel(8);
        let service = UiService::new(dao, Some(pasteboard_service), rt.handle().clone(), tx);

        assert_eq!(service.select_paste(id), Ok(true));
        let written = fake.written.lock().unwrap();
        assert_eq!(written.len(), 1);
        assert!(!written[0].1);
        assert!(
            written[0]
                .0
                .representations
                .contains(&Representation::Text("copy me back".into()))
        );
    }

    #[test]
    fn select_paste_reports_missing_item_or_unavailable_pasteboard() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (dao, _paths) = setup_dao(dir.path());
        let id = insert_text_paste(&dao, "hello", None);

        let (tx, _) = broadcast::channel(8);
        let service = UiService::new(dao, None, rt.handle().clone(), tx);

        assert!(service.select_paste(999_999).is_err());
        assert!(service.select_paste(id).is_err());
    }

    #[test]
    fn subscribe_changes_notifies_listener() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (dao, _paths) = setup_dao(dir.path());
        let (tx, _) = broadcast::channel(8);
        let service = UiService::new(dao, None, rt.handle().clone(), tx.clone());

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        service.subscribe_changes(Box::new(move || {
            hits_clone.fetch_add(1, Ordering::SeqCst);
        }));

        // Give the spawned listener task a brief moment to poll, then emit.
        let _ = tx.send(());
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while hits.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(hits.load(Ordering::SeqCst) >= 1);
    }

    #[test]
    fn format_preview_collapses_whitespace_and_truncates() {
        assert_eq!(format_preview("  hello\n\tworld  ", false), "hello world");
        assert_eq!(format_preview("   ", true), "Loading...");
        assert_eq!(format_preview("", false), "(empty)");
        let long = "a".repeat(PREVIEW_MAX_CHARS + 10);
        let formatted = format_preview(&long, false);
        assert!(formatted.ends_with("..."));
        assert_eq!(formatted.chars().count(), PREVIEW_MAX_CHARS + 3);
    }
}
