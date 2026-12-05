//! Bottom-docked overlay horizontal scrollbar for the Linux Search Window card strip.
//!
//! 1:1 port of macOS `HorizontalStripScrollbar.swift`, Windows `HorizontalStripScrollbar.cs`,
//! and Kotlin `SidePasteboardContentView.kt`: sits inside the 16 px bottom padding strip below
//! the square paste cards (`thickness = 6 px`, `corner_radius = 3 px`, `bottom_inset = 2 px`,
//! `horizontal_inset = 4 px`, `hit_area_height = 10 px`), stays hidden at rest, fades in on
//! scroll or hover/drag, auto-hides after 1000 ms of inactivity, and supports track clicks and
//! thumb dragging.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use crosspaste_ui_core::ThemePalette;
use gtk4::glib;
use gtk4::prelude::*;

use crate::color::ArgbColor;

/// Idle scrollbar thumb opacity matching macOS `HorizontalStripScrollbar.swift` and Windows
/// `HorizontalStripScrollbar.cs`.
pub const IDLE_THUMB_ALPHA: f64 = 0.36;
/// Hovered / actively dragged scrollbar thumb opacity matching macOS and Windows.
pub const ACTIVE_THUMB_ALPHA: f64 = 0.62;
/// Inactivity auto-hide delay matching Kotlin `SidePasteboardContentView.kt` (`1000 ms`).
const AUTO_HIDE_DELAY_MS: u64 = 1_000;

/// Pure geometry math for the bottom-docked horizontal card-strip scrollbar, matching macOS
/// `HorizontalScrollbarMetrics` and Windows `HorizontalScrollbarMetrics`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HorizontalScrollbarMetrics {
    pub is_scrollable: bool,
    pub max_scroll_offset: f64,
    pub thumb_width: f64,
    pub thumb_offset_x: f64,
}

impl HorizontalScrollbarMetrics {
    pub const THICKNESS: f64 = 6.0;
    pub const CORNER_RADIUS: f64 = 3.0;
    pub const MIN_THUMB_WIDTH: f64 = 16.0;
    pub const HIT_AREA_HEIGHT: i32 = 10;
    pub const BOTTOM_INSET: f64 = 2.0;
    pub const HORIZONTAL_INSET: f64 = 4.0;

    /// Computes scrollbar thumb width and leading offset along `track_width`.
    pub fn calculate(
        content_offset_x: f64,
        viewport_width: f64,
        content_width: f64,
        track_width: f64,
    ) -> Self {
        Self::calculate_with_min_thumb(
            content_offset_x,
            viewport_width,
            content_width,
            track_width,
            Self::MIN_THUMB_WIDTH,
        )
    }

    pub fn calculate_with_min_thumb(
        content_offset_x: f64,
        viewport_width: f64,
        content_width: f64,
        track_width: f64,
        min_thumb_width: f64,
    ) -> Self {
        let max_offset = (content_width - viewport_width).max(0.0);
        if max_offset <= 1.0 || content_width <= 0.0 || viewport_width <= 0.0 || track_width <= 0.0
        {
            return Self {
                is_scrollable: false,
                max_scroll_offset: max_offset,
                thumb_width: 0.0,
                thumb_offset_x: 0.0,
            };
        }

        let proportional_width = track_width * (viewport_width / content_width);
        let thumb_width = proportional_width.max(min_thumb_width).min(track_width);
        let progress = (content_offset_x / max_offset).clamp(0.0, 1.0);
        let thumb_offset_x = (track_width - thumb_width) * progress;

        Self {
            is_scrollable: true,
            max_scroll_offset: max_offset,
            thumb_width,
            thumb_offset_x,
        }
    }

    /// Maps a thumb leading position on the track back to a horizontal scroll offset.
    pub fn content_offset_x_for_thumb_offset(
        thumb_offset_x: f64,
        thumb_width: f64,
        track_width: f64,
        max_scroll_offset: f64,
    ) -> f64 {
        let max_thumb_offset = (track_width - thumb_width).max(0.0);
        if max_thumb_offset <= 0.0 || max_scroll_offset <= 0.0 {
            return 0.0;
        }
        let progress = (thumb_offset_x / max_thumb_offset).clamp(0.0, 1.0);
        progress * max_scroll_offset
    }
}

/// Bottom-docked overlay horizontal scrollbar bound to a `gtk4::ScrolledWindow`'s `hadjustment`.
pub struct HorizontalStripScrollbar {
    pub widget: gtk4::DrawingArea,
    adjustment: gtk4::Adjustment,
    palette: Cell<ThemePalette>,
    metrics: Cell<HorizontalScrollbarMetrics>,
    last_track_width: Cell<f64>,
    last_content_offset_x: Cell<f64>,
    has_received_initial_metrics: Cell<bool>,
    is_visible: Cell<bool>,
    is_hovered: Cell<bool>,
    is_dragging: Cell<bool>,
    drag_start_thumb_offset: Cell<f64>,
    hide_timer: RefCell<Option<glib::SourceId>>,
}

impl HorizontalStripScrollbar {
    pub fn new(scrolled: &gtk4::ScrolledWindow, palette: ThemePalette) -> Rc<Self> {
        let widget = gtk4::DrawingArea::new();
        widget.add_css_class("cp-strip-scrollbar");
        widget.set_content_height(HorizontalScrollbarMetrics::HIT_AREA_HEIGHT);
        widget.set_size_request(-1, HorizontalScrollbarMetrics::HIT_AREA_HEIGHT);
        widget.set_hexpand(true);
        widget.set_vexpand(false);
        widget.set_halign(gtk4::Align::Fill);
        widget.set_valign(gtk4::Align::End);
        widget.set_focusable(false);
        widget.set_can_target(false);

        let bar = Rc::new(Self {
            widget: widget.clone(),
            adjustment: scrolled.hadjustment(),
            palette: Cell::new(palette),
            metrics: Cell::new(HorizontalScrollbarMetrics {
                is_scrollable: false,
                max_scroll_offset: 0.0,
                thumb_width: 0.0,
                thumb_offset_x: 0.0,
            }),
            last_track_width: Cell::new(0.0),
            last_content_offset_x: Cell::new(0.0),
            has_received_initial_metrics: Cell::new(false),
            is_visible: Cell::new(false),
            is_hovered: Cell::new(false),
            is_dragging: Cell::new(false),
            drag_start_thumb_offset: Cell::new(0.0),
            hide_timer: RefCell::new(None),
        });

        bar.wire();
        bar.sync_from_adjustment(false);
        bar
    }

    pub fn update_palette(&self, palette: ThemePalette) {
        self.palette.set(palette);
        self.widget.queue_draw();
    }

    pub fn reset_visibility(&self) {
        self.cancel_hide_timer();
        let viewport_width = self.adjustment.page_size().max(0.0);
        self.has_received_initial_metrics.set(viewport_width > 0.0);
        self.last_content_offset_x
            .set(self.adjustment.value().max(0.0));
        self.is_visible.set(false);
        self.is_hovered.set(false);
        self.is_dragging.set(false);
        self.update_visuals();
    }

    pub fn sync_from_adjustment(self: &Rc<Self>, reveal_if_offset_changed: bool) {
        let content_offset_x = self.adjustment.value().max(0.0);
        let viewport_width = self.adjustment.page_size().max(0.0);
        let content_width = self.adjustment.upper().max(0.0);

        let widget_w = f64::from(self.widget.width());
        let raw_width = if widget_w > 0.0 {
            widget_w
        } else {
            viewport_width
        };
        let track_width = (raw_width - HorizontalScrollbarMetrics::HORIZONTAL_INSET * 2.0).max(0.0);

        let had_initial = self.has_received_initial_metrics.get();
        let offset_changed =
            had_initial && (content_offset_x - self.last_content_offset_x.get()).abs() > 0.5;
        self.last_content_offset_x.set(content_offset_x);
        if !had_initial && viewport_width > 0.0 {
            self.has_received_initial_metrics.set(true);
        }

        self.last_track_width.set(track_width);
        let metrics = HorizontalScrollbarMetrics::calculate(
            content_offset_x,
            viewport_width,
            content_width,
            track_width,
        );
        self.metrics.set(metrics);

        if !metrics.is_scrollable {
            self.cancel_hide_timer();
            self.is_visible.set(false);
            self.is_dragging.set(false);
            self.widget.set_can_target(false);
            self.update_visuals();
            return;
        }

        self.widget.set_can_target(true);
        if offset_changed && reveal_if_offset_changed {
            self.reveal_temporarily();
        } else {
            self.update_visuals();
        }
    }

    fn wire(self: &Rc<Self>) {
        // Cairo pill draw function: draws a 6 px tall rounded thumb inset 2 px from the bottom
        // edge of the 10 px hit strip (flush with the bottom of the Search Window).
        {
            let weak = Rc::downgrade(self);
            self.widget.set_draw_func(move |_, cr, _width, height| {
                let Some(bar) = weak.upgrade() else {
                    return;
                };
                let metrics = bar.metrics.get();
                if !metrics.is_scrollable || metrics.thumb_width <= 0.0 {
                    return;
                }

                let x = HorizontalScrollbarMetrics::HORIZONTAL_INSET + metrics.thumb_offset_x;
                let h = HorizontalScrollbarMetrics::THICKNESS;
                let y = (f64::from(height) - HorizontalScrollbarMetrics::BOTTOM_INSET - h).max(0.0);
                let w = metrics.thumb_width;
                let r = HorizontalScrollbarMetrics::CORNER_RADIUS
                    .min(w / 2.0)
                    .min(h / 2.0);

                let active = bar.is_hovered.get() || bar.is_dragging.get();
                let alpha = if active {
                    ACTIVE_THUMB_ALPHA
                } else {
                    IDLE_THUMB_ALPHA
                };
                let color = ArgbColor::from_u32(bar.palette.get().scheme.on_surface);
                cr.set_source_rgba(
                    f64::from(color.r) / 255.0,
                    f64::from(color.g) / 255.0,
                    f64::from(color.b) / 255.0,
                    alpha,
                );
                draw_rounded_rect(cr, x, y, w, h, r);
                let _ = cr.fill();
            });
        }

        // Sync with `ScrolledWindow` horizontal adjustment value and extent changes.
        {
            let weak = Rc::downgrade(self);
            self.adjustment.connect_value_changed(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.sync_from_adjustment(true);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.adjustment.connect_changed(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.sync_from_adjustment(false);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.widget.connect_resize(move |_, _, _| {
                if let Some(bar) = weak.upgrade() {
                    bar.sync_from_adjustment(false);
                }
            });
        }

        // Hover tracking on the 10 px bottom strip.
        {
            let motion = gtk4::EventControllerMotion::new();
            let weak_enter = Rc::downgrade(self);
            motion.connect_enter(move |_, _, _| {
                if let Some(bar) = weak_enter.upgrade() {
                    bar.is_hovered.set(true);
                    if !bar.metrics.get().is_scrollable {
                        bar.is_visible.set(false);
                        bar.update_visuals();
                        return;
                    }
                    bar.cancel_hide_timer();
                    bar.is_visible.set(true);
                    bar.update_visuals();
                }
            });
            let weak_leave = Rc::downgrade(self);
            motion.connect_leave(move |_| {
                if let Some(bar) = weak_leave.upgrade() {
                    bar.is_hovered.set(false);
                    if !bar.metrics.get().is_scrollable {
                        bar.is_visible.set(false);
                        bar.update_visuals();
                        return;
                    }
                    if !bar.is_dragging.get() {
                        bar.schedule_hide();
                    }
                    bar.update_visuals();
                }
            });
            self.widget.add_controller(motion);
        }

        // Click-to-jump and drag-to-scrub on the scrollbar track.
        {
            let drag = gtk4::GestureDrag::new();
            drag.set_button(1);
            {
                let weak = Rc::downgrade(self);
                drag.connect_drag_begin(move |gesture, start_x, _start_y| {
                    let Some(bar) = weak.upgrade() else {
                        return;
                    };
                    let metrics = bar.metrics.get();
                    if !metrics.is_scrollable {
                        return;
                    }
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                    bar.is_dragging.set(true);
                    bar.is_visible.set(true);
                    bar.cancel_hide_timer();

                    let local_x = start_x - HorizontalScrollbarMetrics::HORIZONTAL_INSET;
                    let thumb_start = metrics.thumb_offset_x;
                    let thumb_end = metrics.thumb_offset_x + metrics.thumb_width;
                    if local_x >= thumb_start && local_x <= thumb_end {
                        bar.drag_start_thumb_offset.set(thumb_start);
                    } else {
                        let track_w = bar.last_track_width.get();
                        let centered = (local_x - metrics.thumb_width / 2.0)
                            .clamp(0.0, (track_w - metrics.thumb_width).max(0.0));
                        bar.drag_start_thumb_offset.set(centered);
                        bar.scroll_to_thumb_offset(centered);
                    }
                    bar.update_visuals();
                });
            }
            {
                let weak = Rc::downgrade(self);
                drag.connect_drag_update(move |_, offset_x, _offset_y| {
                    let Some(bar) = weak.upgrade() else {
                        return;
                    };
                    if !bar.is_dragging.get() || !bar.metrics.get().is_scrollable {
                        return;
                    }
                    let next_thumb = bar.drag_start_thumb_offset.get() + offset_x;
                    bar.scroll_to_thumb_offset(next_thumb);
                });
            }
            {
                let weak = Rc::downgrade(self);
                drag.connect_drag_end(move |_, _, _| {
                    if let Some(bar) = weak.upgrade() {
                        bar.end_drag();
                    }
                });
            }
            {
                let weak = Rc::downgrade(self);
                drag.connect_cancel(move |_, _| {
                    if let Some(bar) = weak.upgrade() {
                        bar.end_drag();
                    }
                });
            }
            self.widget.add_controller(drag);
        }

        // Clean up active hide timers and transient interaction flags when hidden/unmapped.
        {
            let weak = Rc::downgrade(self);
            self.widget.connect_unmap(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.cancel_hide_timer();
                    bar.is_hovered.set(false);
                    bar.is_dragging.set(false);
                    bar.is_visible.set(false);
                    bar.update_visuals();
                }
            });
        }
    }

    fn end_drag(self: &Rc<Self>) {
        if !self.is_dragging.replace(false) {
            return;
        }
        if !self.is_hovered.get() && self.metrics.get().is_scrollable {
            self.schedule_hide();
        }
        self.update_visuals();
    }

    fn scroll_to_thumb_offset(self: &Rc<Self>, next_thumb_offset: f64) {
        let metrics = self.metrics.get();
        if !metrics.is_scrollable {
            return;
        }
        let target = HorizontalScrollbarMetrics::content_offset_x_for_thumb_offset(
            next_thumb_offset,
            metrics.thumb_width,
            self.last_track_width.get(),
            metrics.max_scroll_offset,
        );
        self.adjustment.set_value(target);
        self.sync_from_adjustment(false);
    }

    fn reveal_temporarily(self: &Rc<Self>) {
        self.is_visible.set(true);
        self.update_visuals();
        if !self.is_hovered.get() && !self.is_dragging.get() {
            self.schedule_hide();
        }
    }

    fn schedule_hide(self: &Rc<Self>) {
        self.cancel_hide_timer();
        let weak = Rc::downgrade(self);
        let source =
            glib::timeout_add_local_once(Duration::from_millis(AUTO_HIDE_DELAY_MS), move || {
                if let Some(bar) = weak.upgrade() {
                    bar.hide_timer.borrow_mut().take();
                    if !bar.is_hovered.get() && !bar.is_dragging.get() {
                        bar.is_visible.set(false);
                        bar.update_visuals();
                    }
                }
            });
        *self.hide_timer.borrow_mut() = Some(source);
    }

    fn cancel_hide_timer(&self) {
        if let Some(source) = self.hide_timer.borrow_mut().take() {
            source.remove();
        }
    }

    fn update_visuals(&self) {
        let show = self.metrics.get().is_scrollable
            && (self.is_visible.get() || self.is_hovered.get() || self.is_dragging.get());
        if show {
            self.widget.add_css_class("cp-visible");
        } else {
            self.widget.remove_css_class("cp-visible");
        }
        self.widget.queue_draw();
    }
}

impl Drop for HorizontalStripScrollbar {
    fn drop(&mut self) {
        self.cancel_hide_timer();
    }
}

fn draw_rounded_rect(cr: &gtk4::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -pi / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, pi / 2.0);
    cr.arc(x + r, y + h - r, r, pi / 2.0, pi);
    cr.arc(x + r, y + r, r, pi, 3.0 * pi / 2.0);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_scrollable_when_content_fits_viewport() {
        let m = HorizontalScrollbarMetrics::calculate(0.0, 1200.0, 1000.0, 1192.0);
        assert!(!m.is_scrollable);
        assert_eq!(m.thumb_width, 0.0);
        assert_eq!(m.thumb_offset_x, 0.0);

        let exact = HorizontalScrollbarMetrics::calculate(0.0, 1200.0, 1200.5, 1192.0);
        assert!(!exact.is_scrollable);
    }

    #[test]
    fn computes_proportional_thumb_and_endpoints_matching_macos_and_windows() {
        let start = HorizontalScrollbarMetrics::calculate(0.0, 1000.0, 4000.0, 992.0);
        assert!(start.is_scrollable);
        assert!((start.max_scroll_offset - 3000.0).abs() < 1e-6);
        assert!((start.thumb_width - 248.0).abs() < 1e-6);
        assert!((start.thumb_offset_x - 0.0).abs() < 1e-6);

        let mid = HorizontalScrollbarMetrics::calculate(1500.0, 1000.0, 4000.0, 992.0);
        assert!((mid.thumb_offset_x - (992.0 - 248.0) / 2.0).abs() < 1e-6);

        let end = HorizontalScrollbarMetrics::calculate(3000.0, 1000.0, 4000.0, 992.0);
        assert!((end.thumb_offset_x - (992.0 - 248.0)).abs() < 1e-6);
    }

    #[test]
    fn enforces_minimum_thumb_width_for_very_long_strips() {
        let m = HorizontalScrollbarMetrics::calculate(0.0, 1000.0, 200_000.0, 992.0);
        assert!(m.is_scrollable);
        assert!((m.thumb_width - HorizontalScrollbarMetrics::MIN_THUMB_WIDTH).abs() < 1e-6);
    }

    #[test]
    fn round_trips_thumb_drag_offset_back_to_content_scroll_offset() {
        let m = HorizontalScrollbarMetrics::calculate(1200.0, 1000.0, 4000.0, 992.0);
        let mapped = HorizontalScrollbarMetrics::content_offset_x_for_thumb_offset(
            m.thumb_offset_x,
            m.thumb_width,
            992.0,
            m.max_scroll_offset,
        );
        assert!((mapped - 1200.0).abs() < 1e-6);

        // Clamps out-of-range drag positions safely.
        assert_eq!(
            HorizontalScrollbarMetrics::content_offset_x_for_thumb_offset(
                -50.0,
                m.thumb_width,
                992.0,
                m.max_scroll_offset
            ),
            0.0
        );
        assert_eq!(
            HorizontalScrollbarMetrics::content_offset_x_for_thumb_offset(
                9999.0,
                m.thumb_width,
                992.0,
                m.max_scroll_offset
            ),
            m.max_scroll_offset
        );
    }

    #[test]
    fn geometry_constants_match_macos_and_windows_parity() {
        assert_eq!(HorizontalScrollbarMetrics::THICKNESS, 6.0);
        assert_eq!(HorizontalScrollbarMetrics::CORNER_RADIUS, 3.0);
        assert_eq!(HorizontalScrollbarMetrics::MIN_THUMB_WIDTH, 16.0);
        assert_eq!(HorizontalScrollbarMetrics::HIT_AREA_HEIGHT, 10);
        assert_eq!(HorizontalScrollbarMetrics::BOTTOM_INSET, 2.0);
        assert_eq!(HorizontalScrollbarMetrics::HORIZONTAL_INSET, 4.0);
    }
}
