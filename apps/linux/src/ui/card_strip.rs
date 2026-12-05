//! 1:1 GTK4 port of Kotlin `SidePasteboardContentView.kt` and `ToStartView.kt`:
//! horizontal card strip, mouse vertical wheel -> horizontal scroll translation,
//! auto-pagination with trailing loading spinner, prepend anchoring, auto-scroll on
//! selection change, empty state, and `ToStartView` (>3 screens) return button.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::card_helpers::{
    CARD_DRAG_PREVIEW_OPACITY, compute_card_drag_hotspot, compute_card_drag_preview_size,
};
use crate::icons::CrossPasteIcon;
use crate::layout_metrics::SearchWindowMetrics;
use crate::ui::icons::icon_image;
use crate::ui::paste_card::{
    CardCallbacks, RenderedCardHandle, build_card_drag_preview_paintable,
    build_drag_content_provider, show_paste_context_menu,
};

/// Callbacks emitted by the horizontal card strip.
#[derive(Clone)]
pub struct CardStripCallbacks {
    pub on_need_load_more: Rc<dyn Fn()>,
    pub on_scrolled: Rc<dyn Fn()>,
    pub on_clear_filters: Rc<dyn Fn()>,
    pub translate: Rc<dyn Fn(&str) -> String>,
}

struct PendingCardDrag {
    outer: glib::WeakRef<gtk4::Box>,
    inner_card: glib::WeakRef<gtk4::Box>,
    local_x: f64,
    local_y: f64,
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
    card_callbacks: RefCell<Option<CardCallbacks>>,
    last_click_paste_id: Cell<Option<i64>>,
    pending_drag: RefCell<Option<PendingCardDrag>>,
    active_drag_widget: RefCell<Option<glib::WeakRef<gtk4::Box>>>,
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
            card_callbacks: RefCell::new(None),
            last_click_paste_id: Cell::new(None),
            pending_drag: RefCell::new(None),
            active_drag_widget: RefCell::new(None),
            pending_scroll_anchor: RefCell::new(None),
            scroll_restore_scheduled: Cell::new(false),
        });

        strip.wire_card_strip_interactions();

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
    pub fn set_cards(
        self: &Rc<Self>,
        new_handles: Vec<RenderedCardHandle>,
        card_callbacks: CardCallbacks,
    ) {
        self.clear_dragging_visual();
        self.pending_drag.borrow_mut().take();
        *self.card_callbacks.borrow_mut() = Some(card_callbacks);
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

    /// Finds the card in `cards_row` whose allocated bounds contain `(x, y)` and returns
    /// `(index, local_x, local_y)` relative to `handle.root`.
    ///
    /// Hit-testing at the `cards_row` container level makes clicks and drags immune to GTK4
    /// Wayland's post-DND stale implicit-grab bug where the next button press is delivered to the
    /// previously dragged child widget with out-of-bounds `(x, y)` coordinates.
    fn hit_test_card(&self, x: f64, y: f64) -> Option<(usize, f64, f64)> {
        let handles = self.handles.borrow();
        for (idx, handle) in handles.iter().enumerate() {
            if let Some(bounds) = handle.root.compute_bounds(&self.cards_row) {
                let left = f64::from(bounds.x());
                let top = f64::from(bounds.y());
                let right = left + f64::from(bounds.width());
                let bottom = top + f64::from(bounds.height());
                if x >= left && x <= right && y >= top && y <= bottom {
                    return Some((idx, x - left, y - top));
                }
            }
        }
        None
    }

    /// Returns `true` when `(x, y)` in `cards_row` coordinates lies inside an inline title `Entry`
    /// so card drag does not hijack text selection during inline renaming.
    fn is_text_entry_at(&self, x: f64, y: f64) -> bool {
        let Some(mut widget) = self.cards_row.pick(x, y, gtk4::PickFlags::DEFAULT) else {
            return false;
        };
        loop {
            if widget.is::<gtk4::Entry>() || widget.is::<gtk4::Text>() {
                return true;
            }
            if widget == self.cards_row {
                return false;
            }
            match widget.parent() {
                Some(parent) => widget = parent,
                None => return false,
            }
        }
    }

    fn clear_dragging_visual(&self) {
        if let Some(weak) = self.active_drag_widget.borrow_mut().take()
            && let Some(widget) = weak.upgrade()
        {
            widget.remove_css_class("cp-dragging");
        }
    }

    fn wire_card_strip_interactions(self: &Rc<Self>) {
        // Primary button press / double-tap, hit-tested in `cards_row` space.
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        {
            let strip_weak = Rc::downgrade(self);
            click.connect_pressed(move |gesture, n_press, x, y| {
                let Some(strip) = strip_weak.upgrade() else {
                    return;
                };
                strip.clear_dragging_visual();
                let Some((idx, _, _)) = strip.hit_test_card(x, y) else {
                    strip.last_click_paste_id.set(None);
                    return;
                };
                let Some(cbs) = strip.card_callbacks.borrow().clone() else {
                    return;
                };
                let paste_id = {
                    let handles = strip.handles.borrow();
                    let Some(handle) = handles.get(idx) else {
                        return;
                    };
                    handle.paste_id
                };
                let state = gesture.current_event_state();
                let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
                if n_press == 1 {
                    strip.last_click_paste_id.set(Some(paste_id));
                    (cbs.on_press)(paste_id, shift);
                } else if n_press == 2 && !shift {
                    let same_card = strip.last_click_paste_id.get() == Some(paste_id);
                    strip.last_click_paste_id.set(Some(paste_id));
                    if same_card {
                        (cbs.on_double_tap)(paste_id, false);
                    } else {
                        (cbs.on_press)(paste_id, false);
                    }
                }
            });
        }
        self.cards_row.add_controller(click.clone());

        // Secondary button (right-click) context menu, hit-tested in `cards_row` space.
        {
            let strip_weak = Rc::downgrade(self);
            let rclick = gtk4::GestureClick::new();
            rclick.set_button(3);
            rclick.connect_pressed(move |_, _, x, y| {
                let Some(strip) = strip_weak.upgrade() else {
                    return;
                };
                strip.clear_dragging_visual();
                let Some((idx, local_x, local_y)) = strip.hit_test_card(x, y) else {
                    return;
                };
                let Some(cbs) = strip.card_callbacks.borrow().clone() else {
                    return;
                };
                let (anchor, card) = {
                    let handles = strip.handles.borrow();
                    let Some(handle) = handles.get(idx) else {
                        return;
                    };
                    (handle.root.clone(), handle.card.clone())
                };
                (cbs.on_press)(card.id, false);
                show_paste_context_menu(
                    &anchor,
                    local_x,
                    local_y,
                    card.id,
                    card.kind,
                    card.is_loading,
                    card.is_ref_files,
                    card.is_remote,
                    card.primary_file_path.as_deref(),
                    &cbs,
                );
            });
            self.cards_row.add_controller(rclick);
        }

        // Single strip-level Drag & Drop source, hit-tested in `cards_row` space.
        let drag_source = gtk4::DragSource::new();
        drag_source.set_actions(gdk::DragAction::COPY);
        {
            let strip_weak = Rc::downgrade(self);
            let click_weak = click.downgrade();
            drag_source.connect_prepare(move |_, x, y| {
                let strip = strip_weak.upgrade()?;
                strip.clear_dragging_visual();
                strip.pending_drag.borrow_mut().take();
                if strip.is_text_entry_at(x, y) {
                    return None;
                }
                let (idx, local_x, local_y) = strip.hit_test_card(x, y)?;
                let cbs = strip.card_callbacks.borrow().clone()?;
                let (card, outer, inner_card) = {
                    let handles = strip.handles.borrow();
                    let handle = handles.get(idx)?;
                    if handle.card.is_loading {
                        return None;
                    }
                    (
                        handle.card.clone(),
                        handle.root.clone(),
                        handle.inner_card.clone(),
                    )
                };
                if let Some(click_ctrl) = click_weak.upgrade() {
                    click_ctrl.reset();
                }
                // Ensure the dragged card is selected even if GTK4 Wayland skipped `GestureClick`
                // on a post-DND press, without collapsing an active Shift multi-selection.
                if !outer.has_css_class("cp-selected") {
                    (cbs.on_press)(card.id, false);
                }
                let detail = (cbs.get_paste_detail)(card.id);
                let provider = build_drag_content_provider(&card, detail.as_ref())?;
                *strip.pending_drag.borrow_mut() = Some(PendingCardDrag {
                    outer: outer.downgrade(),
                    inner_card: inner_card.downgrade(),
                    local_x,
                    local_y,
                });
                Some(provider)
            });
        }
        {
            let strip_weak = Rc::downgrade(self);
            drag_source.connect_drag_begin(move |source, drag| {
                let Some(strip) = strip_weak.upgrade() else {
                    return;
                };
                strip.clear_dragging_visual();
                let Some(pending) = strip.pending_drag.borrow_mut().take() else {
                    return;
                };
                let Some(outer) = pending.outer.upgrade() else {
                    return;
                };
                // Snapshot `inner_card` (without `.cp-selected` 3px border on `outer`),
                // matching Kotlin `SidePasteItemView`, macOS `dragSnapshotView`, and Windows `_cardContainer`.
                let preview_target: gtk4::Widget = pending
                    .inner_card
                    .upgrade()
                    .map(|w| w.upcast())
                    .unwrap_or_else(|| outer.clone().upcast());
                let card_w = preview_target.width();
                let card_h = preview_target.height();
                if let Some((preview_w, preview_h)) = compute_card_drag_preview_size(card_w, card_h)
                {
                    let (grab_x, grab_y) = outer
                        .translate_coordinates(&preview_target, pending.local_x, pending.local_y)
                        .map(|(ix, iy)| (Some(ix), Some(iy)))
                        .unwrap_or((Some(pending.local_x), Some(pending.local_y)));
                    let (hot_x, hot_y) = compute_card_drag_hotspot(
                        grab_x, grab_y, card_w, card_h, preview_w, preview_h,
                    );
                    // Capture static snapshot before dimming the source card so the ghost
                    // stays at full preview opacity rather than inheriting `.cp-dragging`.
                    let preview = build_card_drag_preview_paintable(
                        &preview_target,
                        preview_w,
                        preview_h,
                        CARD_DRAG_PREVIEW_OPACITY,
                    );
                    source.set_icon(Some(&preview), hot_x, hot_y);
                }

                outer.add_css_class("cp-dragging");
                let outer_weak = outer.downgrade();
                *strip.active_drag_widget.borrow_mut() = Some(outer_weak.clone());

                // Wayland / XWayland drop targets often emit `drop-performed` without ever
                // sending `dnd-finished`, in which case GTK4 never emits `GtkDragSource::drag-end`.
                // Restore `.cp-dragging` on every drag termination signal so the card never sticks dimmed.
                let restore_outer = {
                    let strip_weak = Rc::downgrade(&strip);
                    let outer_weak = outer_weak.clone();
                    Rc::new(move || {
                        if let Some(w) = outer_weak.upgrade() {
                            w.remove_css_class("cp-dragging");
                        }
                        if let Some(s) = strip_weak.upgrade() {
                            let mut slot = s.active_drag_widget.borrow_mut();
                            if slot.as_ref().and_then(glib::WeakRef::upgrade)
                                == outer_weak.upgrade()
                            {
                                *slot = None;
                            }
                        }
                    })
                };
                {
                    let restore = restore_outer.clone();
                    drag.connect_drop_performed(move |_| restore());
                }
                {
                    let restore = restore_outer.clone();
                    drag.connect_dnd_finished(move |_| restore());
                }
                {
                    let restore = restore_outer;
                    drag.connect_cancel(move |_, _| restore());
                }
            });
        }
        {
            let strip_weak = Rc::downgrade(self);
            drag_source.connect_drag_end(move |source, _, _| {
                source.set_icon(None::<&gdk::Paintable>, 0, 0);
                if let Some(strip) = strip_weak.upgrade() {
                    strip.pending_drag.borrow_mut().take();
                    strip.clear_dragging_visual();
                }
            });
        }
        {
            let strip_weak = Rc::downgrade(self);
            let motion = gtk4::EventControllerMotion::new();
            motion.connect_motion(move |ctrl, _, _| {
                if !ctrl
                    .current_event_state()
                    .contains(gdk::ModifierType::BUTTON1_MASK)
                    && let Some(strip) = strip_weak.upgrade()
                {
                    strip.clear_dragging_visual();
                }
            });
            self.cards_row.add_controller(motion);
        }
        {
            let strip_weak = Rc::downgrade(self);
            self.cards_row.connect_unmap(move |_| {
                if let Some(strip) = strip_weak.upgrade() {
                    strip.pending_drag.borrow_mut().take();
                    strip.clear_dragging_visual();
                }
            });
        }
        self.cards_row.add_controller(drag_source);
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
