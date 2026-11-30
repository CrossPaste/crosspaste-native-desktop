//! Search window geometry, dynamic card metrics, and tag palette matching Kotlin `DesktopAppSize.kt`.

use crosspaste_ui_core::{
    DEFAULT_SEARCH_WINDOW_HEIGHT, MAX_SEARCH_WINDOW_HEIGHT, MIN_SEARCH_WINDOW_HEIGHT, PasteKind,
};

/// Top bar height (`AppUISize.enormous` = 64 dp).
pub const TOP_BAR_HEIGHT: i32 = 64;
/// Standard outer/inter-card spacing (`AppUISize.medium` = 16 dp).
pub const SEARCH_WINDOW_PADDING: i32 = 16;
/// Kotlin `DesktopAppSize.SIDE_TITLE_HEIGHT_RATIO` (60 / 252).
const SIDE_TITLE_HEIGHT_RATIO: f32 = 60.0 / 252.0;

/// Default pastel/accent tag colors matching macOS/Windows/Kotlin tag chips.
pub const DEFAULT_TAG_COLORS: [i64; 8] = [
    0xFFFF_3B30,
    0xFFFF_9500,
    0xFFFF_CC00,
    0xFF4C_D964,
    0xFF00_7AFF,
    0xFFAF_52DE,
    0xFFFF_2D55,
    0xFF8E_8E93,
];

/// Derived square card and search window dimensions in logical pixels (1 dp == 1 GTK logical px).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchWindowMetrics {
    pub window_height: i32,
    pub top_bar_height: i32,
    pub padding: i32,
    pub card_size: i32,
    pub card_title_height: i32,
    pub card_content_height: i32,
}

impl Default for SearchWindowMetrics {
    fn default() -> Self {
        Self::from_height(DEFAULT_SEARCH_WINDOW_HEIGHT)
    }
}

impl SearchWindowMetrics {
    /// Computes all derived card sizes from `search_window_height` clamped to `250..=420`.
    pub fn from_height(height: u32) -> Self {
        let clamped = height.clamp(MIN_SEARCH_WINDOW_HEIGHT, MAX_SEARCH_WINDOW_HEIGHT) as i32;
        let card_size = clamped - TOP_BAR_HEIGHT - SEARCH_WINDOW_PADDING;
        let card_title_height = ((card_size as f32) * SIDE_TITLE_HEIGHT_RATIO).round() as i32;
        let card_content_height = card_size - card_title_height;
        Self {
            window_height: clamped,
            top_bar_height: TOP_BAR_HEIGHT,
            padding: SEARCH_WINDOW_PADDING,
            card_size,
            card_title_height,
            card_content_height,
        }
    }

    /// Horizontal stride between consecutive cards (`card_size + padding`).
    pub fn card_stride(&self) -> i32 {
        self.card_size + self.padding
    }

    /// Number of cards visible in a viewport of `viewport_width` logical pixels.
    pub fn visible_card_count(&self, viewport_width: i32) -> usize {
        if viewport_width <= 0 || self.card_stride() <= 0 {
            return 1;
        }
        ((viewport_width + self.padding) / self.card_stride()).max(1) as usize
    }

    /// Computes bottom-docked full-width bounds for a display rectangle `(x, y, width, height)`.
    pub fn bottom_docked_bounds(
        &self,
        display_x: i32,
        display_y: i32,
        display_w: i32,
        display_h: i32,
    ) -> WindowBounds {
        let width = display_w.max(640);
        let height = self.window_height.min(display_h.max(self.window_height));
        let y = display_y + display_h - height;
        WindowBounds {
            x: display_x,
            y,
            width,
            height,
        }
    }
}

/// Logical window frame `(x, y, width, height)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Picks the next default tag color given the existing tag count/order.
pub fn next_default_tag_color(existing_count: usize) -> i64 {
    DEFAULT_TAG_COLORS[existing_count % DEFAULT_TAG_COLORS.len()]
}

/// Returns the Fluent i18n key for a [`PasteKind`] (used in type filter menu and card default title).
pub fn paste_kind_i18n_key(kind: Option<PasteKind>) -> &'static str {
    match kind {
        None => "all_types",
        Some(PasteKind::Text) => "text",
        Some(PasteKind::Html) => "html",
        Some(PasteKind::Rtf) => "rtf",
        Some(PasteKind::Url) => "link",
        Some(PasteKind::Image) => "image",
        Some(PasteKind::File) => "file",
        Some(PasteKind::Color) => "color",
        Some(PasteKind::Unknown) => "text",
    }
}

/// Canonical order of type filter choices matching Kotlin `PasteSelectionViewModel.pasteTypeChoices`.
pub const TYPE_FILTER_CHOICES: [Option<PasteKind>; 8] = [
    None,
    Some(PasteKind::Text),
    Some(PasteKind::Html),
    Some(PasteKind::Rtf),
    Some(PasteKind::Url),
    Some(PasteKind::Image),
    Some(PasteKind::File),
    Some(PasteKind::Color),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_metrics_match_kotlin_252_square_card() {
        let m = SearchWindowMetrics::default();
        assert_eq!(m.window_height, 332);
        assert_eq!(m.top_bar_height, 64);
        assert_eq!(m.padding, 16);
        assert_eq!(m.card_size, 252);
        assert_eq!(m.card_title_height, 60);
        assert_eq!(m.card_content_height, 192);
    }

    #[test]
    fn clamps_height_to_250_420_range() {
        let min_m = SearchWindowMetrics::from_height(100);
        assert_eq!(min_m.window_height, 250);
        assert_eq!(min_m.card_size, 170);
        assert_eq!(min_m.card_title_height + min_m.card_content_height, 170);

        let max_m = SearchWindowMetrics::from_height(999);
        assert_eq!(max_m.window_height, 420);
        assert_eq!(max_m.card_size, 340);
        assert_eq!(max_m.card_title_height + max_m.card_content_height, 340);
    }

    #[test]
    fn computes_bottom_docked_full_width_bounds() {
        let m = SearchWindowMetrics::default();
        let bounds = m.bottom_docked_bounds(1920, 0, 2560, 1440);
        assert_eq!(
            bounds,
            WindowBounds {
                x: 1920,
                y: 1108,
                width: 2560,
                height: 332,
            }
        );
    }

    #[test]
    fn type_filter_order_matches_kotlin_spec() {
        assert_eq!(TYPE_FILTER_CHOICES.len(), 8);
        assert_eq!(TYPE_FILTER_CHOICES[0], None);
        assert_eq!(TYPE_FILTER_CHOICES[1], Some(PasteKind::Text));
        assert_eq!(TYPE_FILTER_CHOICES[2], Some(PasteKind::Html));
        assert_eq!(TYPE_FILTER_CHOICES[3], Some(PasteKind::Rtf));
        assert_eq!(TYPE_FILTER_CHOICES[4], Some(PasteKind::Url));
        assert_eq!(TYPE_FILTER_CHOICES[5], Some(PasteKind::Image));
        assert_eq!(TYPE_FILTER_CHOICES[6], Some(PasteKind::File));
        assert_eq!(TYPE_FILTER_CHOICES[7], Some(PasteKind::Color));
    }
}
