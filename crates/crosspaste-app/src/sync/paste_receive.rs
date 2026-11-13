//! Content policy shared by live HTTP delivery and history pulls.

use crosspaste_core::paste::{PasteData, PasteItem};

#[derive(Debug, PartialEq, Eq)]
pub enum PasteDisposition {
    Store,
    Discard,
    NeedsDownload,
}

pub fn non_file_limit_bytes(mebibytes: i64) -> i64 {
    mebibytes.max(0).saturating_mul(1024 * 1024)
}

pub fn classify(paste: &PasteData, max_non_file_bytes: i64) -> PasteDisposition {
    let mut files = paste
        .appear_items()
        .filter(|item| is_file_item(item))
        .peekable();
    let requires_download = paste.is_file_type() || files.peek().is_some();
    if !paste.has_valid_content() || files.any(|item| !item.is_valid()) {
        tracing::debug!(peer = %paste.app_instance_id, remote_paste_id = paste.id,
            "Discarding received paste with invalid content");
        PasteDisposition::Discard
    } else if paste
        .appear_items()
        .any(|item| !is_file_item(item) && item.size() > max_non_file_bytes)
    {
        tracing::debug!(peer = %paste.app_instance_id, remote_paste_id = paste.id, max_non_file_bytes,
            "Discarding received paste with an oversized non-file item");
        PasteDisposition::Discard
    } else if requires_download {
        PasteDisposition::NeedsDownload
    } else {
        PasteDisposition::Store
    }
}

fn is_file_item(item: &PasteItem) -> bool {
    matches!(item, PasteItem::Files(_) | PasteItem::Images(_))
}
