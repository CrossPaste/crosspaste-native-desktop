use crosspaste_app::SyncStartupState;
use crosspaste_core::paste::{PasteData, PasteItem, PasteType, paste_state, reader};
use crosspaste_storage::paste::files::get_file_paths;
use crosspaste_storage::paste::{PasteCursor, PasteSearch, SourceIcon};
use crosspaste_storage::path::UserDataPathProvider;

/// Default page/window size when a caller passes `limit == 0`.
pub const DEFAULT_HISTORY_LIMIT: u32 = 50;
/// Hard upper bound on a single history snapshot window so UI snapshots stay lightweight.
pub const MAX_HISTORY_LIMIT: u32 = 200;
/// Maximum number of Unicode scalar values included in [`PasteCardViewModel::preview`].
pub const MAX_PREVIEW_CHARS: usize = 240;

/// Sync listener status reported by [`crate::AppHost`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncStatus {
    Running { port: u16 },
    Unavailable { reason: String },
}

impl From<&SyncStartupState> for SyncStatus {
    fn from(state: &SyncStartupState) -> Self {
        match state {
            SyncStartupState::Running { port } => Self::Running { port: *port },
            SyncStartupState::Unavailable { reason } => Self::Unavailable {
                reason: reason.clone(),
            },
        }
    }
}

/// High-level paste kind exposed to native shells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PasteKind {
    Text,
    Html,
    Url,
    Rtf,
    Image,
    File,
    Color,
    Unknown,
}

impl PasteKind {
    pub fn from_paste_type(paste_type: PasteType) -> Self {
        match paste_type {
            PasteType::TEXT => Self::Text,
            PasteType::HTML => Self::Html,
            PasteType::URL => Self::Url,
            PasteType::RTF => Self::Rtf,
            PasteType::IMAGE => Self::Image,
            PasteType::FILE => Self::File,
            PasteType::COLOR => Self::Color,
            _ => Self::Unknown,
        }
    }

    pub fn to_paste_type_code(self) -> Option<i32> {
        match self {
            Self::Text => Some(PasteType::TEXT.code),
            Self::Html => Some(PasteType::HTML.code),
            Self::Url => Some(PasteType::URL.code),
            Self::Rtf => Some(PasteType::RTF.code),
            Self::Image => Some(PasteType::IMAGE.code),
            Self::File => Some(PasteType::FILE.code),
            Self::Color => Some(PasteType::COLOR.code),
            Self::Unknown => None,
        }
    }
}

/// Lightweight card row in a history snapshot.
///
/// Never embeds full text, HTML, RTF, or image byte payloads; full content is fetched on demand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteCardViewModel {
    pub id: i64,
    pub created_at_ms: i64,
    pub kind: PasteKind,
    pub preview: String,
    pub title: Option<String>,
    pub source_app: Option<String>,
    pub source_icon_path: Option<String>,
    pub thumbnail_path: Option<String>,
    pub color_argb: Option<i32>,
    pub file_count: Option<u32>,
    pub size_bytes: i64,
    pub favorite: bool,
    pub is_remote: bool,
    pub is_loading: bool,
}

impl PasteCardViewModel {
    pub fn from_paste_data(paste: &PasteData, paths: &UserDataPathProvider) -> Self {
        let kind = PasteKind::from_paste_type(paste.paste_type());
        let appear = paste.paste_appear_item.as_ref();

        let preview = appear
            .map(|item| bounded_preview(&reader::get_summary(item)))
            .unwrap_or_default();

        let title = appear
            .and_then(PasteItem::user_edit_name)
            .filter(|name| !name.trim().is_empty());

        let source_icon_path = paste.source.as_deref().and_then(|source| {
            SourceIcon::find_cached_path(paths, &paste.app_instance_id, source)
                .map(|path| path.to_string_lossy().into_owned())
        });

        let thumbnail_path = match appear {
            Some(item @ PasteItem::Images(_)) => get_file_paths(item, paths)
                .into_iter()
                .find(|path| path.is_file())
                .map(|path| path.to_string_lossy().into_owned()),
            _ => None,
        };

        let color_argb = match appear {
            Some(PasteItem::Color(color)) => Some(color.color),
            _ => None,
        };

        let file_count = match appear {
            Some(PasteItem::Files(files) | PasteItem::Images(files)) => {
                u32::try_from(files.count).ok()
            }
            _ => None,
        };

        Self {
            id: paste.id,
            created_at_ms: paste.create_time,
            kind,
            preview,
            title,
            source_app: paste.source.clone(),
            source_icon_path,
            thumbnail_path,
            color_argb,
            file_count,
            size_bytes: paste.size,
            favorite: paste.favorite,
            is_remote: paste.remote,
            is_loading: paste.paste_state == paste_state::LOADING,
        }
    }
}

/// Stable `(created_at_ms, id)` keyset cursor for history pagination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryCursor {
    pub created_at_ms: i64,
    pub id: i64,
}

impl From<PasteCursor> for HistoryCursor {
    fn from(cursor: PasteCursor) -> Self {
        Self {
            created_at_ms: cursor.created_at_ms,
            id: cursor.id,
        }
    }
}

impl From<HistoryCursor> for PasteCursor {
    fn from(cursor: HistoryCursor) -> Self {
        Self {
            created_at_ms: cursor.created_at_ms,
            id: cursor.id,
        }
    }
}

/// Parameters for querying or subscribing to a bounded window of clipboard history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryQuery {
    /// Caller-owned monotonic generation number; stale responses with an older generation are
    /// discarded before reaching the UI.
    pub generation: u64,
    /// Free-text search query; whitespace splits into prefix-matched FTS terms.
    pub search_text: String,
    /// Optional paste kind filter; empty matches all kinds.
    pub kind_filter: Vec<PasteKind>,
    /// `Some(true)` for local pastes only, `Some(false)` for remote only, `None` for all.
    pub local_only: Option<bool>,
    /// Bounded window size (0 defaults to [`DEFAULT_HISTORY_LIMIT`]; capped at [`MAX_HISTORY_LIMIT`]).
    pub limit: u32,
    /// Optional `(created_at_ms, id)` cursor for fetching the next page.
    pub after: Option<HistoryCursor>,
}

impl Default for HistoryQuery {
    fn default() -> Self {
        Self {
            generation: 0,
            search_text: String::new(),
            kind_filter: Vec::new(),
            local_only: None,
            limit: DEFAULT_HISTORY_LIMIT,
            after: None,
        }
    }
}

impl HistoryQuery {
    /// Clamps `limit` to `1..=MAX_HISTORY_LIMIT`, substituting [`DEFAULT_HISTORY_LIMIT`] for 0.
    pub fn effective_limit(&self) -> i64 {
        let clamped = if self.limit == 0 {
            DEFAULT_HISTORY_LIMIT
        } else {
            self.limit.min(MAX_HISTORY_LIMIT)
        };
        i64::from(clamped)
    }

    pub fn is_unfiltered_recent(&self) -> bool {
        self.search_text.trim().is_empty()
            && self.kind_filter.is_empty()
            && self.local_only.is_none()
    }

    pub fn to_paste_search(&self) -> PasteSearch {
        let search_terms: Vec<String> = self
            .search_text
            .split_whitespace()
            .filter(|term| !term.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        let paste_type_list: Vec<i32> = self
            .kind_filter
            .iter()
            .filter_map(|kind| kind.to_paste_type_code())
            .collect();
        let include_unknown_paste_type = self.kind_filter.contains(&PasteKind::Unknown);
        PasteSearch {
            search_terms,
            local: self.local_only,
            paste_type_list,
            include_unknown_paste_type,
            sort: true,
            tag: None,
            limit: self.effective_limit(),
        }
    }
}

/// Self-contained, revisioned snapshot of the current bounded history window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySnapshot {
    /// Strictly increasing revision published by Rust.
    pub revision: u64,
    /// Echo of the [`HistoryQuery::generation`] that produced this snapshot.
    pub query_generation: u64,
    /// Bounded list of lightweight card view models in stable `(created_at_ms DESC, id DESC)` order.
    pub items: Vec<PasteCardViewModel>,
    /// Cursor of the last item in `items` when more rows exist after this page.
    pub next_cursor: Option<HistoryCursor>,
    /// Convenience flag matching `next_cursor.is_some()`.
    pub has_more: bool,
}

/// Controls which clipboard representations are written when copying or pasting a history item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PasteWriteMode {
    /// Use the application's configured write scope (`appConfig.json`).
    #[default]
    Default,
    /// Write only the primary representation (for example, plain text without rich flavors).
    PrimaryOnly,
}

/// Result of a clipboard write / paste command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteWriteOutcome {
    pub paste_id: i64,
    pub written_to_clipboard: bool,
    /// `true` when the clipboard write succeeded and the native shell may close the panel and
    /// dispatch a paste keystroke (or let the user paste manually if permission is unavailable).
    pub ready_to_paste: bool,
}

fn bounded_preview(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut chars = trimmed.chars();
    let preview: String = chars.by_ref().take(MAX_PREVIEW_CHARS).collect();
    if chars.next().is_some() {
        format!("{preview}…")
    } else {
        preview
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_preview_truncates_utf8_safely() {
        let long = "你".repeat(MAX_PREVIEW_CHARS + 10);
        let preview = bounded_preview(&long);
        assert_eq!(preview.chars().count(), MAX_PREVIEW_CHARS + 1);
        assert!(preview.ends_with('…'));
    }

    #[test]
    fn history_query_clamps_limit_bounds() {
        let zero = HistoryQuery {
            limit: 0,
            ..Default::default()
        };
        assert_eq!(zero.effective_limit(), i64::from(DEFAULT_HISTORY_LIMIT));

        let huge = HistoryQuery {
            limit: 10_000,
            ..Default::default()
        };
        assert_eq!(huge.effective_limit(), i64::from(MAX_HISTORY_LIMIT));
    }
}
