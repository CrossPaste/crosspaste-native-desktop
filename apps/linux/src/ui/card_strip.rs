//! 1:1 GTK4 port of Kotlin `SidePasteboardContentView.kt` and `ToStartView.kt`:
//! horizontal card strip, mouse vertical wheel -> horizontal scroll translation,
//! auto-pagination with trailing loading spinner, prepend anchoring, auto-scroll on
//! selection change, empty state, and `ToStartView` (>3 screens) return button.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;

use crate::icons::CrossPasteIcon;
use crate::layout_metrics::SearchWindowMetrics;
use crate::ui::icons::icon_image;
use crate::ui::paste_card::RenderedCardHandle;

/// Callbacks emitted by the horizontal card strip.
#[derive(Clone)]
pub struct CardStripCallbacks {
    pub on_need_load_more: Rc<dyn Fn()>,
    pub on_scrolled: Rc<dyn Fn()>,
    pub on_clear_filters: Rc<dyn Fn()>,
    pub translate: Rc<dyn Fn(&str) -> String>,
}

/// Horizontal card strip container with overlay empty state and `ToStartView` button.
pub struct HorizontalCardStrip {
    pub root: gtk4::Overlay,
    pub scrolled: gtk4::ScrolledWindow,
    cards_row: gtk4::Box,
    trailing_spinner_slot: gtk4::Box,
    empty_box: gtk4::Box,
    empty_label: gtk4::Label,
    clear_filters_button: gtk4::Button,
    to_start_button: gtk4::Button,
    callbacks: CardStripCallbacks,

    metrics: Cell<SearchWindowMetrics>,
    handles: RefCell<Vec<RenderedCardHandle>>,
    pending_scroll_anchor: RefCell<Option<(i64, f64)>>,
    scroll_restore_scheduled: Cell<bool>,
}

/// Total vertical border thickness of `.cp-paste-card-outer` (3px top + 3px bottom).
const CARD_OUTER_BORDER_PX: i32 = 6;

/// Pins a `gtk4::ScrolledWindow`'s min and max content height to `height` without
/// violating GTK4's `min_content_height <= max_content_height` invariant when growing
/// or shrinking.
fn set_fixed_content_height(scrolled: &gtk4::ScrolledWindow, height: i32) {
    let current_max = scrolled.max_content_height();
    if current_max >= 0 && height > current_max {
        scrolled.set_max_content_height(height);
        scrolled.set_min_content_height(height);
    } else {
        scrolled.set_min_content_height(height);
        scrolled.set_max_content_height(height);
    }
}

impl HorizontalCardStrip {
    pub fn new(metrics: SearchWindowMetrics, callbacks: CardStripCallbacks) -> Rc<Self> {
        let root = gtk4::Overlay::new();
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.set_margin_bottom((metrics.padding - CARD_OUTER_BORDER_PX).max(0));

        let cards_row = gtk4::Box::new(gtk4::Orientation::Horizontal, metrics.padding);
        cards_row.set_margin_start(metrics.padding);
        cards_row.set_margin_end(metrics.padding);
        cards_row.set_valign(gtk4::Align::Center);
        cards_row.set_vexpand(true);

        let trailing_spinner_slot = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        trailing_spinner_slot.set_size_request(metrics.card_size, metrics.card_size);
        trailing_spinner_slot.set_halign(gtk4::Align::Center);
        trailing_spinner_slot.set_valign(gtk4::Align::Center);
        let spinner = gtk4::Spinner::new();
        spinner.set_size_request(32, 32);
        spinner.set_halign(gtk4::Align::Center);
        spinner.set_valign(gtk4::Align::Center);
        spinner.set_vexpand(true);
        spinner.start();
        trailing_spinner_slot.append(&spinner);
        trailing_spinner_slot.set_visible(false);

        let strip_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        strip_inner.set_valign(gtk4::Align::Center);
        strip_inner.append(&cards_row);
        strip_inner.append(&trailing_spinner_slot);

        // `PolicyType::External` hides the vertical scrollbar while preventing child minimum
        // height from propagating up to the Search Window; `min/max_content_height` pins the
        // viewport strictly to the single-row card height.
        let strip_h = metrics.card_size + CARD_OUTER_BORDER_PX;
        let scrolled = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::External)
            .propagate_natural_height(false)
            .overlay_scrolling(true)
            .focusable(true)
            .hexpand(true)
            .vexpand(true)
            .child(&strip_inner)
            .build();
        set_fixed_content_height(&scrolled, strip_h);
        scrolled.add_css_class("cp-card-strip");
        root.set_child(Some(&scrolled));

        // Empty state overlay (`PasteEmptyScreenView.kt`)
        let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        empty_box.set_halign(gtk4::Align::Center);
        empty_box.set_valign(gtk4::Align::Center);
        empty_box.set_can_target(false);
        let empty_label = gtk4::Label::new(Some(&(callbacks.translate)(
            "no_pasteboard_activity_detected_yet",
        )));
        empty_label.add_css_class("cp-empty-tips");
        empty_label.set_wrap(true);
        empty_label.set_justify(gtk4::Justification::Center);
        empty_label.set_max_width_chars(64);
        empty_box.append(&empty_label);

        let clear_filters_button =
            gtk4::Button::with_label(&(callbacks.translate)("clear_filters"));
        clear_filters_button.add_css_class("cp-empty-clear-btn");
        clear_filters_button.set_halign(gtk4::Align::Center);
        clear_filters_button.set_focusable(false);
        clear_filters_button.set_visible(false);
        {
            let cb = callbacks.on_clear_filters.clone();
            clear_filters_button.connect_clicked(move |_| cb());
        }
        empty_box.append(&clear_filters_button);

        empty_box.set_visible(false);
        root.add_overlay(&empty_box);

        // `ToStartView`: 36x36 circular button at bottom-end (padding end=32, bottom=16 inside bottom-padded strip).
        let to_start_button = gtk4::Button::new();
        to_start_button.add_css_class("cp-to-start-btn");
        to_start_button.set_child(Some(&icon_image(CrossPasteIcon::ArrowLeftAlt, 24)));
        to_start_button.set_tooltip_text(Some(&(callbacks.translate)("scroll_to_top")));
        to_start_button.set_focusable(false);
        to_start_button.set_halign(gtk4::Align::End);
        to_start_button.set_valign(gtk4::Align::End);
        to_start_button.set_margin_end(32);
        to_start_button.set_margin_bottom(16);
        to_start_button.set_visible(false);
        root.add_overlay(&to_start_button);

        let strip = Rc::new(Self {
            root,
            scrolled: scrolled.clone(),
            cards_row,
            trailing_spinner_slot,
            empty_box,
            empty_label,
            clear_filters_button,
            to_start_button: to_start_button.clone(),
            callbacks,
            metrics: Cell::new(metrics),
            handles: RefCell::new(Vec::new()),
            pending_scroll_anchor: RefCell::new(None),
            scroll_restore_scheduled: Cell::new(false),
        });

        // Mouse vertical scroll wheel -> horizontal scroll (`dy * 50.0`), preserving native horizontal gestures.
        {
            let scrolled_ref = scrolled.clone();
            let scroll_ctrl = gtk4::EventControllerScroll::new(
                gtk4::EventControllerScrollFlags::VERTICAL
                    | gtk4::EventControllerScrollFlags::HORIZONTAL,
            );
            scroll_ctrl.connect_scroll(move |_, dx, dy| {
                if dy.abs() > 0.0 && dx.abs() < 0.01 {
                    let hadj = scrolled_ref.hadjustment();
                    let max_val = (hadj.upper() - hadj.page_size()).max(0.0);
                    let next = (hadj.value() + dy * 50.0).clamp(0.0, max_val);
                    hadj.set_value(next);
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            scrolled.add_controller(scroll_ctrl);
        }

        // Scroll value listener: auto-pagination + `ToStartView` visibility (>3 screens).
        {
            let strip_ref = strip.clone();
            scrolled.hadjustment().connect_value_changed(move |_| {
                strip_ref.on_scroll_changed();
            });
        }

        // `ToStartView` click -> smooth jump back to index 0.
        {
            let strip_ref = strip.clone();
            to_start_button.connect_clicked(move |_| {
                strip_ref.scroll_to_start();
            });
        }

        strip
    }

    pub fn update_metrics(&self, metrics: SearchWindowMetrics) {
        self.metrics.set(metrics);
        let strip_h = metrics.card_size + CARD_OUTER_BORDER_PX;
        set_fixed_content_height(&self.scrolled, strip_h);
        self.trailing_spinner_slot
            .set_size_request(metrics.card_size, metrics.card_size);
    }

    pub fn refresh_translations(&self) {
        self.to_start_button
            .set_tooltip_text(Some(&(self.callbacks.translate)("scroll_to_top")));
        self.clear_filters_button
            .set_label(&(self.callbacks.translate)("clear_filters"));
    }

    pub fn set_empty_state(&self, visible: bool, message: &str, show_clear_filters: bool) {
        self.empty_label.set_text(message);
        self.clear_filters_button
            .set_visible(visible && show_clear_filters);
        self.empty_box.set_can_target(visible && show_clear_filters);
        self.empty_box.set_visible(visible);
    }

    pub fn set_trailing_loading(&self, visible: bool) {
        self.trailing_spinner_slot.set_visible(visible);
    }

    pub fn scroll_to_start(&self) {
        self.pending_scroll_anchor.borrow_mut().take();
        self.scrolled.hadjustment().set_value(0.0);
        self.to_start_button.set_visible(false);
    }

    pub fn clear_scroll_anchor(&self) {
        self.pending_scroll_anchor.borrow_mut().take();
    }

    /// Captures the currently anchored card `(paste_id, offset_within_card)` when scrolled away
    /// from index 0, so prepending a newly copied item keeps the viewport steady (or stays pinned
    /// to index 0 when already at the start).
    pub fn capture_scroll_anchor_if_scrolled(&self) {
        if self.pending_scroll_anchor.borrow().is_some() {
            return;
        }
        let view_left = self.scrolled.hadjustment().value();
        if view_left <= 1.0 {
            return;
        }
        let handles = self.handles.borrow();
        for handle in handles.iter() {
            if let Some(bounds) = handle.root.compute_bounds(&self.cards_row) {
                let card_right = f64::from(bounds.x() + bounds.width());
                if card_right > view_left {
                    let offset = view_left - f64::from(bounds.x());
                    *self.pending_scroll_anchor.borrow_mut() = Some((handle.paste_id, offset));
                    return;
                }
            }
        }
    }

    /// Replaces the rendered card widgets in the horizontal row and schedules scroll-anchor restore.
    pub fn set_cards(self: &Rc<Self>, new_handles: Vec<RenderedCardHandle>) {
        while let Some(child) = self.cards_row.first_child() {
            self.cards_row.remove(&child);
        }
        for handle in &new_handles {
            self.cards_row.append(&handle.root);
        }
        *self.handles.borrow_mut() = new_handles;
        self.schedule_scroll_anchor_restore();
        self.on_scroll_changed();
    }

    /// Updates selection borders across rendered cards and optionally scrolls the primary selected
    /// card into view.
    pub fn sync_selection(&self, selected_ids: &[i64], scroll_target: Option<i64>) {
        let handles = self.handles.borrow();
        for handle in handles.iter() {
            handle.set_selected(selected_ids.contains(&handle.paste_id));
        }
        if let Some(target_id) = scroll_target
            && let Some(handle) = handles.iter().find(|h| h.paste_id == target_id)
        {
            self.scroll_card_into_view(&handle.root);
        }
    }

    /// Toggles Top-9 `#1..#9` badge visibility while `Ctrl` is held/released.
    pub fn set_top9_visible(&self, visible: bool) {
        for handle in self.handles.borrow().iter() {
            handle.set_top9_visible(visible);
        }
    }

    /// Updates live sync transfer progress bars on any visible `LOADING` cards without rebuilding.
    pub fn update_sync_progress(&self, progress_map: &HashMap<i64, f32>) {
        for handle in self.handles.borrow().iter() {
            if handle.progress_track.is_some() {
                handle.update_sync_progress(progress_map.get(&handle.paste_id).copied());
            }
        }
    }

    /// Returns the horizontal center X coordinate (in logical pixels relative to the Search Window
    /// viewport) of the card matching `paste_id` when it is at least partially visible, or `None`
    /// if scrolled completely out of view or absent.
    pub fn card_center_x_in_viewport(&self, paste_id: i64) -> Option<i32> {
        let handles = self.handles.borrow();
        let handle = handles.iter().find(|h| h.paste_id == paste_id)?;
        let bounds = handle.root.compute_bounds(&self.cards_row)?;
        let hadj = self.scrolled.hadjustment();
        let view_left = hadj.value();
        let page = hadj.page_size();
        let card_left = f64::from(bounds.x());
        let card_right = card_left + f64::from(bounds.width());
        if page > 0.0 && (card_right <= view_left || card_left >= view_left + page) {
            return None;
        }
        let center_in_view = (card_left + card_right) / 2.0 - view_left;
        Some(center_in_view.round() as i32)
    }

    fn scroll_card_into_view(&self, widget: &gtk4::Box) {
        self.pending_scroll_anchor.borrow_mut().take();
        if let Some(bounds) = widget.compute_bounds(&self.cards_row) {
            let hadj = self.scrolled.hadjustment();
            let card_left = f64::from(bounds.x());
            let card_right = f64::from(bounds.x() + bounds.width());
            let view_left = hadj.value();
            let page = hadj.page_size();
            let view_right = view_left + page;
            let margin = f64::from(self.metrics.get().padding);
            if card_left < view_left + margin {
                hadj.set_value((card_left - margin).max(0.0));
            } else if card_right + margin > view_right && page > 0.0 {
                let max_val = (hadj.upper() - page).max(0.0);
                hadj.set_value((card_right + margin - page).clamp(0.0, max_val));
            }
        }
    }

    fn schedule_scroll_anchor_restore(self: &Rc<Self>) {
        if self.pending_scroll_anchor.borrow().is_none() || self.scroll_restore_scheduled.get() {
            return;
        }
        self.scroll_restore_scheduled.set(true);
        let strip = self.clone();
        glib::idle_add_local_once(move || {
            strip.scroll_restore_scheduled.set(false);
            let Some((anchor_id, offset)) = strip.pending_scroll_anchor.borrow_mut().take() else {
                return;
            };
            let handles = strip.handles.borrow();
            if let Some(handle) = handles.iter().find(|h| h.paste_id == anchor_id)
                && let Some(bounds) = handle.root.compute_bounds(&strip.cards_row)
            {
                let hadj = strip.scrolled.hadjustment();
                let max_val = (hadj.upper() - hadj.page_size()).max(0.0);
                let target = (f64::from(bounds.x()) + offset).clamp(0.0, max_val);
                hadj.set_value(target);
            }
        });
    }

    fn on_scroll_changed(&self) {
        let hadj = self.scrolled.hadjustment();
        let view_left = hadj.value();
        let page = hadj.page_size();
        let metrics = self.metrics.get();
        let stride = f64::from(metrics.card_stride().max(1));

        let visible_count = metrics.visible_card_count(page as i32);
        let first_visible = (view_left / stride).floor().max(0.0) as usize;
        let last_visible = ((view_left + page) / stride).ceil().max(0.0) as usize;

        // `ToStartView` appears when scrolled past 3 screens (`firstVisibleItemIndex >= visibleSize * 3`).
        let show_to_start = visible_count > 0 && first_visible >= visible_count * 3;
        self.to_start_button.set_visible(show_to_start);

        // Auto-pagination: when `items.len() - last_visible < visible_count`, load next page.
        let total = self.handles.borrow().len();
        if total > 0 && total.saturating_sub(last_visible) < visible_count {
            (self.callbacks.on_need_load_more)();
        }

        (self.callbacks.on_scrolled)();
    }
}
