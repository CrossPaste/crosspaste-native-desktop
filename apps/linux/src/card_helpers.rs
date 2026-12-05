//! Pure-Rust display helpers for the 7 Paste Card types and Tag reorder state:
//! - [`SmartImageDisplayStrategy`] (1:1 `SmartImageDisplayStrategy.kt`)
//! - [`middle_ellipsis_url`] (60% position ellipsis matching `UrlBottomSolid.kt`)
//! - File/video/animated-image classification and byte formatting (`FilesSidePreviewView.kt`)
//! - [`TitleEditDecision`] (`TitleEditCommitter.kt`)
//! - [`TagDragReorderState`] (`SearchTagsView.kt` center-crossed-center swap)

use std::collections::HashMap;
use std::path::Path;

use crosspaste_ui_core::{RichTextDocument, RichTextParagraph, RichTextRun, RichTextStyle};
use encoding_rs::Encoding;

/// How an image should be scaled and aligned inside a card content box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageScaleMode {
    /// Fill width, anchored to top-center (used for tall long screenshots).
    FillWidthTop,
    /// Center-crop filling the entire card content area.
    CropCenter,
    /// Aspect-fit centered inside the card content area.
    FitCenter,
}

/// 1:1 port of Kotlin `SmartImageDisplayStrategy.kt`.
#[derive(Debug, Clone, Copy)]
pub struct SmartImageDisplayStrategy {
    pub long_screenshot_threshold: f32,
    pub long_screenshot_min_height: f32,
    pub aspect_ratio_difference_threshold: f32,
}

impl Default for SmartImageDisplayStrategy {
    fn default() -> Self {
        Self {
            long_screenshot_threshold: 3.0,
            long_screenshot_min_height: 2000.0,
            aspect_ratio_difference_threshold: 0.3,
        }
    }
}

impl SmartImageDisplayStrategy {
    pub fn compute(self, src_w: f32, src_h: f32, dst_w: f32, dst_h: f32) -> ImageScaleMode {
        if src_w <= 0.0 || src_h <= 0.0 || dst_w <= 0.0 || dst_h <= 0.0 {
            return ImageScaleMode::FitCenter;
        }
        let aspect_ratio = src_h / src_w;
        if aspect_ratio > self.long_screenshot_threshold && src_h > self.long_screenshot_min_height
        {
            return ImageScaleMode::FillWidthTop;
        }
        let scale_x = dst_w / src_w;
        let scale_y = dst_h / src_h;
        let max_scale = scale_x.max(scale_y);
        let ratio_diff = (scale_x - scale_y).abs() / max_scale;
        if ratio_diff < self.aspect_ratio_difference_threshold {
            ImageScaleMode::CropCenter
        } else {
            ImageScaleMode::FitCenter
        }
    }

    /// Computes bounded target decode dimensions (in pixels) matching `computeRequestSize`.
    pub fn compute_request_size(
        self,
        src_w: f32,
        src_h: f32,
        dst_w: f32,
        dst_h: f32,
    ) -> (u32, u32) {
        if src_w <= 0.0 || src_h <= 0.0 || dst_w <= 0.0 || dst_h <= 0.0 {
            return (dst_w.max(1.0).round() as u32, dst_h.max(1.0).round() as u32);
        }
        let aspect_ratio = src_h / src_w;
        let scale = if aspect_ratio > self.long_screenshot_threshold
            && src_h > self.long_screenshot_min_height
        {
            dst_w / src_w
        } else {
            let scale_x = dst_w / src_w;
            let scale_y = dst_h / src_h;
            let max_scale = scale_x.max(scale_y);
            let ratio_diff = (scale_x - scale_y).abs() / max_scale;
            if ratio_diff < self.aspect_ratio_difference_threshold {
                max_scale
            } else {
                scale_x.min(scale_y)
            }
        };
        // Never upscale beyond source dimensions when decoding.
        let clamped_scale = scale.min(1.0);
        let out_w = (src_w * clamped_scale).round().max(1.0) as u32;
        let out_h = (src_h * clamped_scale).round().max(1.0) as u32;
        (out_w, out_h)
    }

    /// Computes the `(draw_x, draw_y, draw_w, draw_h)` placement inside `(dst_w, dst_h)`.
    pub fn compute_draw_rect(
        self,
        src_w: f32,
        src_h: f32,
        dst_w: f32,
        dst_h: f32,
    ) -> (f64, f64, f64, f64) {
        if src_w <= 0.0 || src_h <= 0.0 || dst_w <= 0.0 || dst_h <= 0.0 {
            return (0.0, 0.0, f64::from(dst_w), f64::from(dst_h));
        }
        let mode = self.compute(src_w, src_h, dst_w, dst_h);
        match mode {
            ImageScaleMode::FillWidthTop => {
                let scale = dst_w / src_w;
                let w = f64::from(dst_w);
                let h = f64::from(src_h * scale);
                (0.0, 0.0, w, h)
            }
            ImageScaleMode::CropCenter => {
                let scale = (dst_w / src_w).max(dst_h / src_h);
                let w = f64::from(src_w * scale);
                let h = f64::from(src_h * scale);
                let x = (f64::from(dst_w) - w) / 2.0;
                let y = (f64::from(dst_h) - h) / 2.0;
                (x, y, w, h)
            }
            ImageScaleMode::FitCenter => {
                let scale = (dst_w / src_w).min(dst_h / src_h);
                let w = f64::from(src_w * scale);
                let h = f64::from(src_h * scale);
                let x = (f64::from(dst_w) - w) / 2.0;
                let y = (f64::from(dst_h) - h) / 2.0;
                (x, y, w, h)
            }
        }
    }
}

/// Truncates a URL with an ellipsis at `ellipsis_position` (default `0.6`, matching
/// `UrlBottomSolid.kt`) when its character length exceeds `max_chars`.
pub fn middle_ellipsis_url(url: &str, max_chars: usize, ellipsis_position: f32) -> String {
    let chars: Vec<char> = url.chars().collect();
    if max_chars <= 3 || chars.len() <= max_chars {
        return url.to_owned();
    }
    let pos = ellipsis_position.clamp(0.1, 0.9);
    let available = max_chars - 1; // 1 char for '…'
    let head_len = ((available as f32) * pos).round() as usize;
    let head_len = head_len.clamp(1, available.saturating_sub(1));
    let tail_len = available - head_len;

    let mut out = String::with_capacity(url.len().min(max_chars * 4));
    for &ch in &chars[..head_len] {
        out.push(ch);
    }
    out.push('…');
    for &ch in &chars[chars.len() - tail_len..] {
        out.push(ch);
    }
    out
}

/// Estimates character budget for URL bottom bar given `card_width` and `max_lines`.
pub fn url_char_budget(card_width: i32, max_lines: usize) -> usize {
    let inner_px = (card_width - 16).max(120) as usize;
    // Approx 6.8 px average glyph width for 12 pt URL text.
    let chars_per_line = (inner_px * 10 / 68).max(16);
    chars_per_line * max_lines.max(1)
}

/// Formats byte counts in human-readable units matching Kotlin `FileUtils.formatBytes`.
pub fn format_file_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else if b < TB {
        format!("{:.2} GB", b / GB)
    } else {
        format!("{:.2} TB", b / TB)
    }
}

/// Returns `true` for file extensions treated as animated images (GIF / WebP).
pub fn is_animated_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|ext| matches!(ext.as_str(), "gif" | "webp"))
}

/// Returns `true` for video file extensions matching Kotlin `isVideoFile`.
pub fn is_video_file_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|ext| {
            matches!(
                ext.as_str(),
                "mp4"
                    | "mov"
                    | "mkv"
                    | "avi"
                    | "webm"
                    | "m4v"
                    | "flv"
                    | "wmv"
                    | "mpg"
                    | "mpeg"
                    | "3gp"
                    | "ts"
            )
        })
}

/// Uppercase display format label for an image path (e.g., `"PNG"`, `"JPEG"`).
pub fn image_format_label(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.trim();
    if ext.is_empty() {
        return None;
    }
    Some(ext.to_ascii_uppercase())
}

/// Formats the count badge text (`"2"` .. `"99"`, `"99+"`) or `None` when count <= 1.
pub fn format_count_badge(count: u32) -> Option<String> {
    if count <= 1 {
        None
    } else if count > 99 {
        Some("99+".into())
    } else {
        Some(count.to_string())
    }
}

/// Composes the file card bottom subtitle (`"In <folder> · <detail>"`) matching `FilesSidePreviewView.kt`.
pub fn compose_file_subtitle(in_folder_label: Option<&str>, detail_subtitle: &str) -> String {
    let mut parts = Vec::with_capacity(2);
    if let Some(folder) = in_folder_label
        && !folder.trim().is_empty()
    {
        parts.push(folder.trim());
    }
    if !detail_subtitle.trim().is_empty() {
        parts.push(detail_subtitle.trim());
    }
    parts.join(" · ")
}

/// Decision produced by [`decide_title_edit`] (matching `TitleEditCommitter.kt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TitleEditDecision {
    /// Blank/whitespace input reverts to the original display name without writing to DB.
    Revert,
    /// Trimmed text equals the current title; close edit mode without a redundant write.
    Unchanged,
    /// Save the new trimmed title to the database.
    Commit(String),
}

pub fn decide_title_edit(original_title: &str, edited_text: &str) -> TitleEditDecision {
    let trimmed = edited_text.trim();
    if trimmed.is_empty() {
        return TitleEditDecision::Revert;
    }
    if trimmed == original_title.trim() {
        return TitleEditDecision::Unchanged;
    }
    TitleEditDecision::Commit(trimmed.to_owned())
}

/// Linear scale applied to the dragged clipboard card ghost (15% smaller, matching Windows).
pub const CARD_DRAG_PREVIEW_SCALE: f64 = 0.85;

/// Translucency applied to the dragged clipboard card ghost so drop targets remain visible.
pub const CARD_DRAG_PREVIEW_OPACITY: f64 = 0.70;

/// Computes the scaled logical preview dimensions `(width, height)` for a dragged clipboard card.
/// Returns `None` if either source dimension is non-positive.
pub fn compute_card_drag_preview_size(card_width: i32, card_height: i32) -> Option<(i32, i32)> {
    if card_width <= 0 || card_height <= 0 {
        return None;
    }
    let width = (f64::from(card_width) * CARD_DRAG_PREVIEW_SCALE)
        .round()
        .max(1.0) as i32;
    let height = (f64::from(card_height) * CARD_DRAG_PREVIEW_SCALE)
        .round()
        .max(1.0) as i32;
    Some((width, height))
}

/// Computes the drag icon hotspot `(hot_x, hot_y)` inside the scaled preview so the shrunk
/// card stays horizontally centered over the source card and moves by the exact pointer drag
/// displacement from its centered resting position rather than jumping to the bottom-right.
///
/// The hotspot is clamped to `[0, preview_width] x [0, preview_height]` so grabs within the
/// outer shrink margin keep the pointer attached to the preview surface.
pub fn compute_card_drag_hotspot(
    grab_x: Option<f64>,
    grab_y: Option<f64>,
    card_width: i32,
    card_height: i32,
    preview_width: i32,
    preview_height: i32,
) -> (i32, i32) {
    if preview_width <= 0 || preview_height <= 0 {
        return (0, 0);
    }
    let card_w = f64::from(card_width.max(1));
    let card_h = f64::from(card_height.max(1));
    let pw = f64::from(preview_width);
    let ph = f64::from(preview_height);

    let gx = grab_x
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, card_w))
        .unwrap_or(card_w / 2.0);
    let gy = grab_y
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, card_h))
        .unwrap_or(card_h / 2.0);

    let inset_x = (card_w - pw) / 2.0;
    let inset_y = (card_h - ph) / 2.0;

    let hot_x = (gx - inset_x).clamp(0.0, pw).round() as i32;
    let hot_y = (gy - inset_y).clamp(0.0, ph).round() as i32;
    (hot_x, hot_y)
}

/// Pure-Rust state machine for horizontal tag drag reordering (`SearchTagsView.kt`).
///
/// Uses the center-crossed-center swap rule so swaps have hysteresis ≈ half a chip width
/// and never oscillate on layout refresh.
#[derive(Debug, Clone)]
pub struct TagDragReorderState {
    display_ids: Vec<i64>,
    dragging_id: Option<i64>,
    drag_offset_x: f64,
}

impl TagDragReorderState {
    pub fn new(initial_ids: Vec<i64>) -> Self {
        Self {
            display_ids: initial_ids,
            dragging_id: None,
            drag_offset_x: 0.0,
        }
    }

    pub fn display_ids(&self) -> &[i64] {
        &self.display_ids
    }

    pub fn dragging_id(&self) -> Option<i64> {
        self.dragging_id
    }

    pub fn drag_offset_x(&self) -> f64 {
        self.drag_offset_x
    }

    pub fn sync_from_source(&mut self, source_ids: Vec<i64>) {
        if self.dragging_id.is_none() {
            self.display_ids = source_ids;
        }
    }

    pub fn start_drag(&mut self, tag_id: i64, initial_drift_x: f64) {
        self.dragging_id = Some(tag_id);
        self.drag_offset_x = initial_drift_x;
    }

    /// Updates drag offset and performs a center-crossed-center swap if needed.
    /// `slots` is a slice of `(tag_id, left_x, width)` in display order.
    /// Returns `true` if `display_ids` order changed.
    pub fn handle_drag_move(&mut self, delta_x: f64, slots: &[(i64, f64, f64)]) -> bool {
        self.drag_offset_x += delta_x;
        let Some(dragging_id) = self.dragging_id else {
            return false;
        };
        let Some(&(_, dragged_left, dragged_w)) =
            slots.iter().find(|(id, _, _)| *id == dragging_id)
        else {
            return false;
        };
        let dragged_center = dragged_left + dragged_w / 2.0 + self.drag_offset_x;

        let target = slots.iter().find(|&&(other_id, other_left, other_w)| {
            if other_id == dragging_id {
                return false;
            }
            let other_center = other_left + other_w / 2.0;
            if other_left > dragged_left {
                dragged_center > other_center
            } else if other_left < dragged_left {
                dragged_center < other_center
            } else {
                false
            }
        });

        let Some(&(target_id, target_left, _)) = target else {
            return false;
        };

        let Some(from) = self.display_ids.iter().position(|&id| id == dragging_id) else {
            return false;
        };
        let Some(to) = self.display_ids.iter().position(|&id| id == target_id) else {
            return false;
        };
        if from == to {
            return false;
        }

        self.drag_offset_x += dragged_left - target_left;
        let moved = self.display_ids.remove(from);
        self.display_ids.insert(to, moved);
        true
    }

    /// Ends the drag and returns the new ID order if it differs from `persisted_ids`.
    pub fn finalize_drag(&mut self, persisted_ids: &[i64]) -> Option<Vec<i64>> {
        self.dragging_id = None;
        self.drag_offset_x = 0.0;
        (self.display_ids != persisted_ids).then(|| self.display_ids.clone())
    }

    pub fn cancel_drag(&mut self, persisted_ids: Vec<i64>) {
        self.display_ids = persisted_ids;
        self.dragging_id = None;
        self.drag_offset_x = 0.0;
    }
}

/// Merges a priority-ordered slice of [`RichTextStyle`] overlays (lowest priority first, highest
/// priority last — matching `gtk4::TextIter::tags()` order) into a single [`RichTextStyle`].
pub fn merge_rich_text_styles(styles: &[RichTextStyle]) -> RichTextStyle {
    let mut out = RichTextStyle::default();
    for s in styles {
        if s.bold {
            out.bold = true;
        }
        if s.italic {
            out.italic = true;
        }
        if s.underline {
            out.underline = true;
        }
        if s.strikethrough {
            out.strikethrough = true;
        }
        if let Some(fg) = s.foreground_argb {
            out.foreground_argb = Some(fg);
        }
        if let Some(bg) = s.background_argb {
            out.background_argb = Some(bg);
        }
    }
    out
}

/// Reconstructs a normalized [`RichTextDocument`] from contiguous `(text, style)` segments
/// (e.g. walked across tag toggles in a `gtk4::TextBuffer`).
pub fn rich_text_from_styled_segments<'a, I>(segments: I) -> RichTextDocument
where
    I: IntoIterator<Item = (&'a str, RichTextStyle)>,
{
    let runs = segments
        .into_iter()
        .filter(|(text, _)| !text.is_empty())
        .map(|(text, style)| RichTextRun::new(text, style))
        .collect();
    RichTextDocument {
        paragraphs: vec![RichTextParagraph::new(runs)],
    }
    .normalized()
}

/// Lightweight WebKit-free RTF -> [`RichTextDocument`] parser for RTF Paste Card previews.
///
/// Supports group-scoped formatting (`\b`, `\i`, `\ul`, `\strike`, `\plain`), `\colortbl`
/// foreground/background colors (`\cfN`, `\highlightN`, `\cbN`), paragraphs (`\par`, `\line`,
/// `\tab`), Unicode escapes (`\uN` including UTF-16 surrogate pairs), explicit code pages
/// (`\ansicpgN`, `\mac`, `\fonttbl` `\fcharsetM`/`\cpgM` + `\fN`) decoded via `encoding_rs`,
/// and skips non-text destinations (`fonttbl`, `colortbl`, `stylesheet`, `info`, `pict`, `\*`).
pub fn parse_rtf_to_rich_text(rtf: &str) -> Option<RichTextDocument> {
    let bytes = rtf.as_bytes();
    if bytes.is_empty() || !rtf.trim_start().starts_with('{') {
        return None;
    }

    let color_table = parse_rtf_color_table(rtf);
    let font_encodings = parse_rtf_font_encodings(rtf);

    #[derive(Clone, Copy)]
    struct RtfState {
        style: RichTextStyle,
        uc_skip: usize,
        skip_group: bool,
        font_encoding: Option<&'static Encoding>,
    }

    let mut stack: Vec<RtfState> = Vec::new();
    let mut state = RtfState {
        style: RichTextStyle::default(),
        uc_skip: 1,
        skip_group: false,
        font_encoding: None,
    };

    let mut paragraphs: Vec<RichTextParagraph> = Vec::new();
    let mut current_runs: Vec<RichTextRun> = Vec::new();
    let mut i = 0usize;
    let mut skip_chars_after_unicode = 0usize;
    let mut pending_high_surrogate: Option<u16> = None;
    let mut doc_encoding: Option<&'static Encoding> = Some(encoding_rs::WINDOWS_1252);
    let mut pending_hex_bytes: Vec<u8> = Vec::new();
    let mut pending_hex_style = RichTextStyle::default();
    let mut pending_hex_enc: Option<&'static Encoding> = Some(encoding_rs::WINDOWS_1252);

    let push_str = |runs: &mut Vec<RichTextRun>, text: &str, style: RichTextStyle| {
        if text.is_empty() {
            return;
        }
        if let Some(last) = runs.last_mut()
            && last.style == style
        {
            last.text.push_str(text);
        } else {
            runs.push(RichTextRun::new(text, style));
        }
    };

    let flush_hex = |hex_bytes: &mut Vec<u8>,
                     hex_style: RichTextStyle,
                     hex_enc: Option<&'static Encoding>,
                     runs: &mut Vec<RichTextRun>|
     -> bool {
        if hex_bytes.is_empty() {
            return true;
        }
        let Some(enc) = hex_enc else {
            // Unsupported code page with non-ASCII hex bytes: bail out cleanly to fallback.
            if hex_bytes.iter().any(|&b| b >= 0x80) {
                return false;
            }
            let ascii: String = hex_bytes.iter().map(|&b| char::from(b)).collect();
            push_str(runs, &ascii, hex_style);
            hex_bytes.clear();
            return true;
        };
        let (decoded, _) = enc.decode_without_bom_handling(hex_bytes);
        push_str(runs, &decoded, hex_style);
        hex_bytes.clear();
        true
    };

    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'{' => {
                if !flush_hex(
                    &mut pending_hex_bytes,
                    pending_hex_style,
                    pending_hex_enc,
                    &mut current_runs,
                ) {
                    return None;
                }
                stack.push(state);
                i += 1;
            }
            b'}' => {
                if !flush_hex(
                    &mut pending_hex_bytes,
                    pending_hex_style,
                    pending_hex_enc,
                    &mut current_runs,
                ) {
                    return None;
                }
                if let Some(prev) = stack.pop() {
                    state = prev;
                }
                i += 1;
            }
            b'\r' | b'\n' => {
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                let next = bytes[i];
                match next {
                    b'\\' | b'{' | b'}' => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        if !state.skip_group {
                            if skip_chars_after_unicode > 0 {
                                skip_chars_after_unicode -= 1;
                            } else {
                                pending_high_surrogate = None;
                                let ch = next as char;
                                push_str(&mut current_runs, &ch.to_string(), state.style);
                            }
                        }
                        i += 1;
                    }
                    b'*' => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        state.skip_group = true;
                        i += 1;
                    }
                    b'~' => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        if !state.skip_group {
                            pending_high_surrogate = None;
                            push_str(&mut current_runs, "\u{00A0}", state.style);
                        }
                        i += 1;
                    }
                    b'_' => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        if !state.skip_group {
                            pending_high_surrogate = None;
                            push_str(&mut current_runs, "-", state.style);
                        }
                        i += 1;
                    }
                    b'\'' => {
                        // \'hh hex escape — buffer consecutive bytes so multi-byte code pages
                        // (e.g. GBK / Big5 / Shift_JIS / EUC-KR / UTF-8) decode intact.
                        if i + 2 < bytes.len() {
                            if !state.skip_group {
                                if skip_chars_after_unicode > 0 {
                                    skip_chars_after_unicode -= 1;
                                } else if let Ok(hex_str) =
                                    std::str::from_utf8(&bytes[i + 1..i + 3])
                                    && let Ok(val) = u8::from_str_radix(hex_str, 16)
                                {
                                    pending_high_surrogate = None;
                                    let active_enc = state.font_encoding.or(doc_encoding);
                                    if !pending_hex_bytes.is_empty()
                                        && (pending_hex_style != state.style
                                            || pending_hex_enc != active_enc)
                                        && !flush_hex(
                                            &mut pending_hex_bytes,
                                            pending_hex_style,
                                            pending_hex_enc,
                                            &mut current_runs,
                                        )
                                    {
                                        return None;
                                    }
                                    if pending_hex_bytes.is_empty() {
                                        pending_hex_style = state.style;
                                        pending_hex_enc = active_enc;
                                    }
                                    pending_hex_bytes.push(val);
                                }
                            }
                            i += 3;
                        } else {
                            i += 1;
                        }
                    }
                    b if b.is_ascii_alphabetic() => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        let word_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        let word = std::str::from_utf8(&bytes[word_start..i]).unwrap_or("");

                        let mut neg = false;
                        if i < bytes.len() && bytes[i] == b'-' {
                            neg = true;
                            i += 1;
                        }
                        let num_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                        let param: Option<i32> = if i > num_start {
                            std::str::from_utf8(&bytes[num_start..i])
                                .ok()
                                .and_then(|s| s.parse::<i32>().ok())
                                .map(|v| if neg { -v } else { v })
                        } else {
                            None
                        };
                        // A single trailing space delimits a control word.
                        if i < bytes.len() && bytes[i] == b' ' {
                            i += 1;
                        }

                        if matches!(
                            word,
                            "fonttbl"
                                | "colortbl"
                                | "stylesheet"
                                | "info"
                                | "pict"
                                | "header"
                                | "footer"
                                | "listtable"
                                | "listoverridetable"
                                | "generator"
                        ) {
                            state.skip_group = true;
                            continue;
                        }
                        if state.skip_group {
                            continue;
                        }

                        match word {
                            "ansicpg" => {
                                if let Some(cp) = param {
                                    doc_encoding = rtf_codepage_to_encoding(cp);
                                }
                            }
                            "mac" => doc_encoding = Some(encoding_rs::MACINTOSH),
                            "ansi" => doc_encoding = Some(encoding_rs::WINDOWS_1252),
                            "deff" => {
                                if let Some(font_id) = param
                                    && state.font_encoding.is_none()
                                {
                                    state.font_encoding = font_encodings.get(&font_id).copied();
                                }
                            }
                            "f" => {
                                if let Some(font_id) = param {
                                    state.font_encoding = font_encodings.get(&font_id).copied();
                                }
                            }
                            "b" => state.style.bold = param != Some(0),
                            "i" => state.style.italic = param != Some(0),
                            "ul" => state.style.underline = param != Some(0),
                            "ulnone" => state.style.underline = false,
                            "strike" | "striked" => state.style.strikethrough = param != Some(0),
                            "plain" => state.style = RichTextStyle::default(),
                            "cf" => {
                                state.style.foreground_argb = param
                                    .and_then(|idx| usize::try_from(idx).ok())
                                    .and_then(|idx| color_table.get(idx).copied().flatten());
                            }
                            "highlight" | "cb" | "chcbpat" => {
                                state.style.background_argb = param
                                    .and_then(|idx| usize::try_from(idx).ok())
                                    .and_then(|idx| color_table.get(idx).copied().flatten());
                            }
                            "uc" => {
                                if let Some(n) = param
                                    && n >= 0
                                {
                                    state.uc_skip = n as usize;
                                }
                            }
                            "u" => {
                                if let Some(code) = param {
                                    let unit = if code < 0 {
                                        (code + 65536) as u16
                                    } else {
                                        (code & 0xFFFF) as u16
                                    };
                                    if (0xD800..=0xDBFF).contains(&unit) {
                                        pending_high_surrogate = Some(unit);
                                    } else if (0xDC00..=0xDFFF).contains(&unit) {
                                        if let Some(hi) = pending_high_surrogate.take() {
                                            let cp = 0x10000
                                                + ((u32::from(hi - 0xD800) << 10)
                                                    | u32::from(unit - 0xDC00));
                                            if let Some(ch) = char::from_u32(cp) {
                                                push_str(
                                                    &mut current_runs,
                                                    &ch.to_string(),
                                                    state.style,
                                                );
                                            }
                                        }
                                    } else {
                                        pending_high_surrogate = None;
                                        if let Some(ch) = char::from_u32(u32::from(unit)) {
                                            push_str(
                                                &mut current_runs,
                                                &ch.to_string(),
                                                state.style,
                                            );
                                        }
                                    }
                                    skip_chars_after_unicode = state.uc_skip;
                                }
                            }
                            "par" | "line" => {
                                pending_high_surrogate = None;
                                paragraphs.push(RichTextParagraph::new(std::mem::take(
                                    &mut current_runs,
                                )));
                            }
                            "tab" => {
                                pending_high_surrogate = None;
                                push_str(&mut current_runs, "\t", state.style);
                            }
                            _ => {}
                        }
                    }
                    _ => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        i += 1;
                    }
                }
            }
            _ => {
                if !flush_hex(
                    &mut pending_hex_bytes,
                    pending_hex_style,
                    pending_hex_enc,
                    &mut current_runs,
                ) {
                    return None;
                }
                // Decode UTF-8 scalar or Latin-1 byte.
                let ch = if let Ok(s) = std::str::from_utf8(&bytes[i..])
                    && let Some(c) = s.chars().next()
                {
                    i += c.len_utf8();
                    c
                } else {
                    i += 1;
                    char::from(b)
                };
                if !state.skip_group {
                    if skip_chars_after_unicode > 0 {
                        skip_chars_after_unicode -= 1;
                    } else {
                        pending_high_surrogate = None;
                        push_str(&mut current_runs, &ch.to_string(), state.style);
                    }
                }
            }
        }
    }

    if !flush_hex(
        &mut pending_hex_bytes,
        pending_hex_style,
        pending_hex_enc,
        &mut current_runs,
    ) {
        return None;
    }

    if !current_runs.is_empty() || paragraphs.is_empty() {
        paragraphs.push(RichTextParagraph::new(current_runs));
    }

    let doc = RichTextDocument { paragraphs }.normalized();
    if doc.plain_text().trim().is_empty() {
        None
    } else {
        Some(doc)
    }
}

fn rtf_codepage_to_encoding(codepage: i32) -> Option<&'static Encoding> {
    Some(match codepage {
        874 => encoding_rs::WINDOWS_874,
        932 => encoding_rs::SHIFT_JIS,
        936 => encoding_rs::GBK,
        949 => encoding_rs::EUC_KR,
        950 => encoding_rs::BIG5,
        1250 => encoding_rs::WINDOWS_1250,
        1251 => encoding_rs::WINDOWS_1251,
        1252 | 28591 => encoding_rs::WINDOWS_1252,
        1253 => encoding_rs::WINDOWS_1253,
        1254 => encoding_rs::WINDOWS_1254,
        1255 => encoding_rs::WINDOWS_1255,
        1256 => encoding_rs::WINDOWS_1256,
        1257 => encoding_rs::WINDOWS_1257,
        1258 => encoding_rs::WINDOWS_1258,
        10000 => encoding_rs::MACINTOSH,
        54936 => encoding_rs::GB18030,
        65001 => encoding_rs::UTF_8,
        _ => return None,
    })
}

fn rtf_fcharset_to_encoding(fcharset: i32) -> Option<&'static Encoding> {
    Some(match fcharset {
        0 => encoding_rs::WINDOWS_1252,
        128 => encoding_rs::SHIFT_JIS,
        129 => encoding_rs::EUC_KR,
        134 => encoding_rs::GBK,
        136 => encoding_rs::BIG5,
        161 => encoding_rs::WINDOWS_1253,
        162 => encoding_rs::WINDOWS_1254,
        163 => encoding_rs::WINDOWS_1258,
        177 => encoding_rs::WINDOWS_1255,
        178 => encoding_rs::WINDOWS_1256,
        186 => encoding_rs::WINDOWS_1257,
        204 => encoding_rs::WINDOWS_1251,
        222 => encoding_rs::WINDOWS_874,
        238 => encoding_rs::WINDOWS_1250,
        _ => return None,
    })
}

fn parse_rtf_font_encodings(rtf: &str) -> HashMap<i32, &'static Encoding> {
    let mut map = HashMap::new();
    let Some(start) = rtf.find("{\\fonttbl") else {
        return map;
    };
    let bytes = &rtf.as_bytes()[start + "{\\fonttbl".len()..];
    let mut depth = 1usize;
    let mut i = 0usize;
    let mut current_font: Option<i32> = None;
    let mut current_enc: Option<&'static Encoding> = None;

    while i < bytes.len() && depth > 0 {
        match bytes[i] {
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                if let (Some(fid), Some(enc)) = (current_font, current_enc) {
                    map.insert(fid, enc);
                }
                if depth > 1 {
                    current_font = None;
                    current_enc = None;
                }
                depth -= 1;
                i += 1;
            }
            b';' => {
                if let (Some(fid), Some(enc)) = (current_font, current_enc) {
                    map.insert(fid, enc);
                }
                current_font = None;
                current_enc = None;
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                if bytes[i].is_ascii_alphabetic() {
                    let word_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let word = std::str::from_utf8(&bytes[word_start..i]).unwrap_or("");
                    let mut neg = false;
                    if i < bytes.len() && bytes[i] == b'-' {
                        neg = true;
                        i += 1;
                    }
                    let num_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    let param = if i > num_start {
                        std::str::from_utf8(&bytes[num_start..i])
                            .ok()
                            .and_then(|s| s.parse::<i32>().ok())
                            .map(|v| if neg { -v } else { v })
                    } else {
                        None
                    };
                    if i < bytes.len() && bytes[i] == b' ' {
                        i += 1;
                    }
                    match (word, param) {
                        ("f", Some(fid)) => current_font = Some(fid),
                        ("fcharset", Some(cs)) => {
                            if let Some(enc) = rtf_fcharset_to_encoding(cs) {
                                current_enc = Some(enc);
                            }
                        }
                        ("cpg", Some(cp)) => {
                            if let Some(enc) = rtf_codepage_to_encoding(cp) {
                                current_enc = Some(enc);
                            }
                        }
                        _ => {}
                    }
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    map
}

fn parse_rtf_color_table(rtf: &str) -> Vec<Option<i32>> {
    let Some(start) = rtf.find("{\\colortbl") else {
        return Vec::new();
    };
    let rest = &rtf[start + "{\\colortbl".len()..];
    let Some(end) = rest.find('}') else {
        return Vec::new();
    };
    let body = &rest[..end];
    let mut table = Vec::new();
    for entry in body.split(';') {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            table.push(None);
            continue;
        }
        let mut r: Option<u8> = None;
        let mut g: Option<u8> = None;
        let mut b: Option<u8> = None;
        for token in trimmed.split('\\') {
            if let Some(v) = token.strip_prefix("red") {
                r = v.trim().parse::<u8>().ok();
            } else if let Some(v) = token.strip_prefix("green") {
                g = v.trim().parse::<u8>().ok();
            } else if let Some(v) = token.strip_prefix("blue") {
                b = v.trim().parse::<u8>().ok();
            }
        }
        if let (Some(r), Some(g), Some(b)) = (r, g, b) {
            let argb = ((0xFFu32 << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
                as i32;
            table.push(Some(argb));
        } else {
            table.push(None);
        }
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_image_strategy_classifies_long_crop_and_fit() {
        let s = SmartImageDisplayStrategy::default();
        // Long screenshot: aspect > 3.0 and height > 2000
        assert_eq!(
            s.compute(800.0, 3200.0, 252.0, 192.0),
            ImageScaleMode::FillWidthTop
        );
        // Near-matching aspect ratio (4:3 into 252x192) -> CropCenter
        assert_eq!(
            s.compute(1200.0, 900.0, 252.0, 192.0),
            ImageScaleMode::CropCenter
        );
        // Ultra-wide panorama (4:1 into 252x192) -> FitCenter
        assert_eq!(
            s.compute(1600.0, 400.0, 252.0, 192.0),
            ImageScaleMode::FitCenter
        );
    }

    #[test]
    fn middle_ellipsis_places_ellipsis_at_60_percent() {
        let url = "https://github.com/CrossPaste/crosspaste-native-desktop/pull/138/files";
        let truncated = middle_ellipsis_url(url, 30, 0.6);
        assert_eq!(truncated.chars().count(), 30);
        // available = 29, round(29 * 0.6) = 17 head chars + '…' + 12 tail chars.
        assert_eq!(truncated, "https://github.co…ll/138/files");
    }

    #[test]
    fn title_edit_decision_handles_blank_unchanged_and_commit() {
        assert_eq!(decide_title_edit("Text", "   "), TitleEditDecision::Revert);
        assert_eq!(
            decide_title_edit("Notes", "  Notes "),
            TitleEditDecision::Unchanged
        );
        assert_eq!(
            decide_title_edit("Text", "  Snippet  "),
            TitleEditDecision::Commit("Snippet".into())
        );
    }

    #[test]
    fn tag_drag_reorder_swaps_when_center_crosses_neighbor_center() {
        let mut state = TagDragReorderState::new(vec![10, 20, 30]);
        state.start_drag(10, 0.0);
        let slots = [(10, 0.0, 80.0), (20, 88.0, 80.0), (30, 176.0, 80.0)];

        // Move slightly right (center at 40+50=90 <= 128) -> no swap yet
        assert!(!state.handle_drag_move(50.0, &slots));
        assert_eq!(state.display_ids(), &[10, 20, 30]);

        // Cross neighbor center (center at 40+95=135 > 128) -> swaps with 20
        assert!(state.handle_drag_move(45.0, &slots));
        assert_eq!(state.display_ids(), &[20, 10, 30]);

        let changed = state.finalize_drag(&[10, 20, 30]);
        assert_eq!(changed, Some(vec![20, 10, 30]));
    }

    #[test]
    fn file_helpers_format_bytes_and_badges() {
        assert_eq!(format_file_bytes(512), "512 B");
        assert_eq!(format_file_bytes(2048), "2.0 KB");
        assert_eq!(format_file_bytes(1_572_864), "1.5 MB");
        assert_eq!(format_count_badge(1), None);
        assert_eq!(format_count_badge(5), Some("5".into()));
        assert_eq!(format_count_badge(120), Some("99+".into()));
        assert_eq!(
            compose_file_subtitle(Some("In Downloads"), "1.5 MB"),
            "In Downloads · 1.5 MB"
        );
    }

    #[test]
    fn parses_rtf_bold_italic_colors_and_paragraphs() {
        let rtf =
            r#"{\rtf1\ansi{\colortbl;\red255\green0\blue0;}{\b Hello }{\i\cf1 World}\par Next}"#;
        let doc = parse_rtf_to_rich_text(rtf).expect("valid RTF document");
        assert_eq!(doc.paragraphs.len(), 2);
        assert_eq!(doc.plain_text(), "Hello World\nNext");
        assert!(doc.paragraphs[0].runs[0].style.bold);
        assert!(doc.paragraphs[0].runs[1].style.italic);
        assert_eq!(
            doc.paragraphs[0].runs[1].style.foreground_argb,
            Some(0xFFFF_0000u32 as i32)
        );
    }

    #[test]
    fn parses_rtf_utf16_surrogate_pairs_and_explicit_codepages() {
        // U+1F600 (😀) = 0xD83D (-10179) + 0xDE00 (-8704)
        let emoji_rtf = r#"{\rtf1\ansi\uc1 Hi \u-10179?\u-8704?!}"#;
        let doc = parse_rtf_to_rich_text(emoji_rtf).expect("emoji RTF should decode");
        assert_eq!(doc.plain_text(), "Hi 😀!");

        // Explicit \ansicpg936 (GBK) hex escape sequence must decode cleanly to "你好".
        let gbk_rtf = r#"{\rtf1\ansi\ansicpg936 \'c4\'e3\'ba\'c3}"#;
        let gbk_doc = parse_rtf_to_rich_text(gbk_rtf).expect("GBK ansicpg936 RTF should decode");
        assert_eq!(gbk_doc.plain_text(), "你好");

        // Font-table \fcharset134 (GBK) + \f0 must also decode cleanly to "你好".
        let fcharset_rtf =
            r#"{\rtf1\ansi{\fonttbl{\f0\fcharset134 SimSun;}}\f0{\b \'c4\'e3\'ba\'c3}}"#;
        let fcharset_doc =
            parse_rtf_to_rich_text(fcharset_rtf).expect("fcharset134 RTF should decode");
        assert_eq!(fcharset_doc.plain_text(), "你好");
        assert!(fcharset_doc.paragraphs[0].runs[0].style.bold);

        // Windows-1252 0x80..=0x9F bytes (Euro + curly quotes).
        let cp1252_rtf = r#"{\rtf1\ansi\ansicpg1252 \'80 \'93Hi\'94}"#;
        let cp1252_doc =
            parse_rtf_to_rich_text(cp1252_rtf).expect("Windows-1252 RTF should decode");
        assert_eq!(cp1252_doc.plain_text(), "€ \u{201C}Hi\u{201D}");

        // Unknown explicit code page with non-ASCII hex bytes falls back cleanly.
        let unknown_cp_rtf = r#"{\rtf1\ansi\ansicpg99999 \'c4\'e3}"#;
        assert!(parse_rtf_to_rich_text(unknown_cp_rtf).is_none());
    }

    #[test]
    fn rich_text_from_styled_segments_preserves_formatting_and_blank_paragraphs() {
        let bold = RichTextStyle {
            bold: true,
            ..Default::default()
        };
        let red_italic = RichTextStyle {
            italic: true,
            foreground_argb: Some(0xFFFF_0000u32 as i32),
            ..Default::default()
        };
        let merged = merge_rich_text_styles(&[bold, red_italic]);
        assert!(merged.bold && merged.italic);
        assert_eq!(merged.foreground_argb, Some(0xFFFF_0000u32 as i32));

        let doc = rich_text_from_styled_segments([
            ("before ", RichTextStyle::default()),
            ("bold words", bold),
            (" after\n\n", RichTextStyle::default()),
            ("red", red_italic),
        ]);
        assert_eq!(doc.paragraphs.len(), 3);
        assert_eq!(doc.paragraphs[0].runs.len(), 3);
        assert_eq!(doc.paragraphs[0].runs[1].text, "bold words");
        assert!(doc.paragraphs[0].runs[1].style.bold);
        assert!(doc.paragraphs[1].is_empty());
        assert_eq!(doc.paragraphs[2].runs[0].text, "red");
        assert_eq!(
            doc.paragraphs[2].runs[0].style.foreground_argb,
            Some(0xFFFF_0000u32 as i32)
        );
    }

    #[test]
    fn card_drag_preview_size_shrinks_by_fifteen_percent_and_rejects_empty() {
        assert_eq!(compute_card_drag_preview_size(258, 258), Some((219, 219)));
        assert_eq!(compute_card_drag_preview_size(252, 252), Some((214, 214)));
        assert_eq!(compute_card_drag_preview_size(340, 340), Some((289, 289)));
        assert_eq!(compute_card_drag_preview_size(1, 1), Some((1, 1)));
        assert_eq!(compute_card_drag_preview_size(0, 258), None);
        assert_eq!(compute_card_drag_preview_size(258, -10), None);
    }

    #[test]
    fn card_drag_hotspot_centers_shrunk_preview_on_card_and_clamps_rim_grabs() {
        let card_w = 258;
        let card_h = 258;
        let (pw, ph) = compute_card_drag_preview_size(card_w, card_h).expect("valid preview size");
        assert_eq!((pw, ph), (219, 219));

        // Grabbing anywhere inside the middle 85% keeps the shrunk preview horizontally centered
        // over the source card and lifts it upward by the exact drag distance `dy`.
        for (grab_x, grab_y) in [(129.0, 129.0), (60.0, 129.0), (195.0, 200.0), (80.0, 45.0)] {
            let (hot_x, hot_y) =
                compute_card_drag_hotspot(Some(grab_x), Some(grab_y), card_w, card_h, pw, ph);
            let drag_up_dy = 30.0;
            let cursor_x = grab_x;
            let cursor_y = grab_y - drag_up_dy;
            let preview_left = cursor_x - f64::from(hot_x);
            let preview_top = cursor_y - f64::from(hot_y);
            let preview_center_x = preview_left + f64::from(pw) / 2.0;
            let preview_center_y = preview_top + f64::from(ph) / 2.0;
            let card_center_x = f64::from(card_w) / 2.0;
            let card_center_y = f64::from(card_h) / 2.0;

            assert!(
                (preview_center_x - card_center_x).abs() <= 0.5,
                "grab ({grab_x}, {grab_y}) shifted preview center_x={preview_center_x} away from card center {card_center_x}"
            );
            assert!(
                (preview_center_y - (card_center_y - drag_up_dy)).abs() <= 0.5,
                "grab ({grab_x}, {grab_y}) shifted preview center_y={preview_center_y} away from expected {}",
                card_center_y - drag_up_dy
            );
        }

        // Fallback when grab coordinates are missing or non-finite centers on the preview.
        assert_eq!(
            compute_card_drag_hotspot(None, None, card_w, card_h, pw, ph),
            (110, 110)
        );
        assert_eq!(
            compute_card_drag_hotspot(Some(f64::NAN), Some(f64::INFINITY), card_w, card_h, pw, ph),
            (110, 110)
        );

        // Grabs within the outer shrink rim stay clamped to preview bounds.
        assert_eq!(
            compute_card_drag_hotspot(Some(5.0), Some(5.0), card_w, card_h, pw, ph),
            (0, 0)
        );
        assert_eq!(
            compute_card_drag_hotspot(Some(255.0), Some(255.0), card_w, card_h, pw, ph),
            (pw, ph)
        );
    }
}
