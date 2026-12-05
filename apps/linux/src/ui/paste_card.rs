//! 1:1 GTK4 port of Kotlin `SidePasteItemView.kt`, `SidePasteTitleView.kt`,
//! `PreSidePreviewView.kt`, all 7 `*SidePreviewView.kt`, `Top9IndexView.kt`,
//! and `DesktopPasteMenuService.kt` context menu.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use crosspaste_ui_core::{
    ConnectedDeviceViewModel, PasteCardViewModel, PasteDetailViewModel, PasteKind,
    PasteTagViewModel, PluginItemViewModel, ThemePalette, parse_html_to_rich_text,
};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;

use crate::card_helpers::{
    CARD_DRAG_PREVIEW_OPACITY, SmartImageDisplayStrategy, TitleEditDecision, compose_file_subtitle,
    compute_card_drag_hotspot, compute_card_drag_preview_size, decide_title_edit,
    format_count_badge, format_file_bytes, image_format_label, middle_ellipsis_url,
    parse_rtf_to_rich_text, url_char_budget,
};
use crate::color::ArgbColor;
use crate::icons::CrossPasteIcon;
use crate::layout_metrics::{MAX_SIDE_ICON_WIDTH_RATIO, SearchWindowMetrics, paste_kind_i18n_key};
use crate::source_icon_cropper::side_card_display_size;
use crate::ui::icons::icon_image;
use crate::ui::media_cache::{CachedCardImage, CachedSourceIcon, FileCardMeta};
use crate::ui::theme_css::bottom_gradient_css;
use crate::ui::top_bar::{apply_inline_css, kind_to_icon};

pub type TranslateArgFn = Rc<dyn Fn(&str, &str, &str) -> String>;

pub type RunPluginFn = Rc<dyn Fn(String, i64, Option<String>)>;

/// Callbacks invoked by a paste card widget.
#[derive(Clone)]
pub struct CardCallbacks {
    pub on_press: Rc<dyn Fn(i64, bool)>,
    pub on_double_tap: Rc<dyn Fn(i64, bool)>,
    pub on_copy: Rc<dyn Fn(i64)>,
    pub on_cut: Rc<dyn Fn(i64)>,
    pub on_edit: Rc<dyn Fn(i64)>,
    pub on_open: Rc<dyn Fn(i64)>,
    pub on_extract_text: Rc<dyn Fn(i64)>,
    pub on_run_plugin: RunPluginFn,
    pub on_delete: Rc<dyn Fn(i64)>,
    pub on_rename_title: Rc<dyn Fn(i64, String)>,
    pub on_toggle_paste_tag: Rc<dyn Fn(i64, i64)>,
    pub on_sync_to_device: Rc<dyn Fn(i64, String)>,
    pub get_paste_detail: Rc<dyn Fn(i64) -> Option<PasteDetailViewModel>>,
    pub get_paste_tags: Rc<dyn Fn(i64) -> Vec<i64>>,
    pub get_all_tags: Rc<dyn Fn() -> Vec<PasteTagViewModel>>,
    pub get_connected_devices: Rc<dyn Fn() -> Vec<ConnectedDeviceViewModel>>,
    pub get_runnable_plugins: Rc<dyn Fn(PasteKind) -> Vec<PluginItemViewModel>>,
    pub translate: Rc<dyn Fn(&str) -> String>,
    pub translate_arg: TranslateArgFn,
}

/// Render context snapshot passed into [`build_paste_card`].
pub struct CardRenderContext<'a> {
    pub card: &'a PasteCardViewModel,
    pub index: usize,
    pub is_selected: bool,
    pub show_top9: bool,
    pub window_visible: Rc<Cell<bool>>,
    pub metrics: SearchWindowMetrics,
    pub palette: ThemePalette,
    pub relative_time_text: Option<&'a str>,
    pub sync_progress: Option<f32>,
    pub cached_image: Option<Option<&'a CachedCardImage>>,
    pub cached_source_icon: Option<&'a CachedSourceIcon>,
    pub cached_file_meta: Option<&'a FileCardMeta>,
    pub cached_video_thumb: Option<Option<&'a CachedCardImage>>,
    pub callbacks: &'a CardCallbacks,
}

/// Handle returned for each rendered card so the strip can cheaply toggle selection border,
/// Top-9 badge visibility, and live sync progress without rebuilding the card widget tree.
pub struct RenderedCardHandle {
    pub paste_id: i64,
    pub root: gtk4::Box,
    pub top9_badge: Option<gtk4::Label>,
    pub progress_fill: Option<gtk4::Box>,
    pub progress_track: Option<gtk4::Box>,
    pub shimmer_bar: Option<gtk4::Box>,
    pub card_size: i32,
}

impl RenderedCardHandle {
    pub fn set_selected(&self, selected: bool) {
        if selected {
            self.root.add_css_class("cp-selected");
        } else {
            self.root.remove_css_class("cp-selected");
        }
    }

    pub fn set_top9_visible(&self, visible: bool) {
        if let Some(badge) = &self.top9_badge {
            badge.set_visible(visible);
        }
    }

    pub fn update_sync_progress(&self, progress: Option<f32>) {
        if let (Some(track), Some(fill), Some(shimmer)) =
            (&self.progress_track, &self.progress_fill, &self.shimmer_bar)
        {
            match progress {
                Some(p) => {
                    let frac = p.clamp(0.0, 1.0);
                    let width = ((self.card_size as f32) * frac).round() as i32;
                    fill.set_size_request(width.max(0), -1);
                    track.set_visible(true);
                    shimmer.set_visible(false);
                }
                None => {
                    track.set_visible(false);
                    shimmer.set_visible(true);
                }
            }
        }
    }
}

/// Builds a 1:1 square GTK4 Paste Card widget for `ctx.card`.
pub fn build_paste_card(ctx: &CardRenderContext<'_>) -> RenderedCardHandle {
    let card = ctx.card;
    let metrics = ctx.metrics;

    // Outer frame carries the 3px `importantColor` selection ring so border never shifts inner layout.
    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    outer.add_css_class("cp-paste-card-outer");
    outer.set_size_request(metrics.card_size, metrics.card_size);
    outer.set_valign(gtk4::Align::Center);
    outer.set_halign(gtk4::Align::Start);
    if ctx.is_selected {
        outer.add_css_class("cp-selected");
    }

    let inner_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    inner_card.add_css_class("cp-paste-card");
    inner_card.set_hexpand(true);
    inner_card.set_vexpand(true);
    inner_card.set_overflow(gtk4::Overflow::Hidden);

    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    // Use a bare spacer as the sole measured child of `overlay` and place the card content
    // as a non-measured, clipped overlay. In GTK4, `set_size_request` only sets a minimum size,
    // so without this guard any overflowing child (e.g., multi-paragraph text or HTML) would
    // inflate the card and propagate upward into the Search Window height.
    let card_spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card_spacer.set_hexpand(true);
    card_spacer.set_vexpand(true);
    overlay.set_child(Some(&card_spacer));

    let mut progress_fill = None;
    let mut progress_track = None;
    let mut shimmer_bar = None;

    if card.is_loading {
        let (loading_view, track, fill, shimmer) = build_loading_skeleton(ctx);
        loading_view.set_halign(gtk4::Align::Fill);
        loading_view.set_valign(gtk4::Align::Fill);
        overlay.add_overlay(&loading_view);
        overlay.set_measure_overlay(&loading_view, false);
        overlay.set_clip_overlay(&loading_view, true);
        progress_track = Some(track);
        progress_fill = Some(fill);
        shimmer_bar = Some(shimmer);
    } else {
        let card_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        card_col.set_hexpand(true);
        card_col.set_vexpand(true);
        card_col.set_halign(gtk4::Align::Fill);
        card_col.set_valign(gtk4::Align::Fill);

        let header = build_card_header(ctx);
        card_col.append(&header);

        let body = build_card_body(ctx);
        body.set_vexpand(true);
        body.set_hexpand(true);
        card_col.append(&body);

        overlay.add_overlay(&card_col);
        overlay.set_measure_overlay(&card_col, false);
        overlay.set_clip_overlay(&card_col, true);
    }

    // Top-9 quick paste badge (`#1..#9`, bottom-left overlay, 20x16, padding start=16 bottom=8).
    let top9_badge = if ctx.index < 9 {
        let badge = gtk4::Label::new(Some(&format!("#{}", ctx.index + 1)));
        badge.add_css_class("cp-top9-badge");
        badge.set_halign(gtk4::Align::Start);
        badge.set_valign(gtk4::Align::End);
        badge.set_margin_start(16);
        badge.set_margin_bottom(8);
        badge.set_visible(ctx.show_top9);
        badge.set_can_target(false);
        overlay.add_overlay(&badge);
        Some(badge)
    } else {
        None
    };

    inner_card.append(&overlay);
    outer.append(&inner_card);

    // Wire pointer interactions: single press (+ Shift multi-select), double-tap paste, right-click menu, Drag & Drop.
    wire_card_interactions(&outer, card, ctx.callbacks);

    RenderedCardHandle {
        paste_id: card.id,
        root: outer,
        top9_badge,
        progress_fill,
        progress_track,
        shimmer_bar,
        card_size: metrics.card_size,
    }
}

// ============================================================================
// Card Shell Interactions (Tap / Shift-Tap / Double-Tap / Context Menu / DnD)
// ============================================================================

fn wire_card_interactions(outer: &gtk4::Box, card: &PasteCardViewModel, callbacks: &CardCallbacks) {
    let paste_id = card.id;
    let kind = card.kind;
    let is_loading = card.is_loading;
    let is_ref_files = card.is_ref_files;
    let is_remote = card.is_remote;
    let primary_file_path = card.primary_file_path.clone();

    // Primary button press / double-tap
    {
        let on_press = callbacks.on_press.clone();
        let on_double = callbacks.on_double_tap.clone();
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        click.connect_pressed(move |gesture, n_press, _, _| {
            let state = gesture.current_event_state();
            let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
            if n_press == 1 {
                on_press(paste_id, shift);
            } else if n_press == 2 && !shift {
                on_double(paste_id, false);
            }
        });
        outer.add_controller(click);
    }

    // Secondary button (right-click) context menu (uses gesture.widget() to avoid reference cycle).
    {
        let cbs = callbacks.clone();
        let primary_file_path = primary_file_path.clone();
        let rclick = gtk4::GestureClick::new();
        rclick.set_button(3);
        rclick.connect_pressed(move |gesture, _, x, y| {
            (cbs.on_press)(paste_id, false);
            if let Some(anchor) = gesture.widget().and_downcast::<gtk4::Box>() {
                show_paste_context_menu(
                    &anchor,
                    x,
                    y,
                    paste_id,
                    kind,
                    is_loading,
                    is_ref_files,
                    is_remote,
                    primary_file_path.as_deref(),
                    &cbs,
                );
            }
        });
        outer.add_controller(rclick);
    }

    // Drag & Drop source to external apps (loads full detail payload; uses source.widget() to avoid cycle).
    if !card.is_loading {
        let drag_source = gtk4::DragSource::new();
        drag_source.set_actions(gdk::DragAction::COPY);
        let drag_card = card.clone();
        let get_detail = callbacks.get_paste_detail.clone();
        let drag_start_point: Rc<Cell<Option<(f64, f64)>>> = Rc::new(Cell::new(None));
        {
            let drag_start_point = drag_start_point.clone();
            drag_source.connect_prepare(move |_, x, y| {
                drag_start_point.set(Some((x, y)));
                let detail = get_detail(paste_id);
                build_drag_content_provider(&drag_card, detail.as_ref())
            });
        }
        {
            let drag_start_point = drag_start_point.clone();
            drag_source.connect_drag_begin(move |source, _| {
                if let Some(widget) = source.widget() {
                    let card_w = widget.width();
                    let card_h = widget.height();
                    if let Some((preview_w, preview_h)) =
                        compute_card_drag_preview_size(card_w, card_h)
                    {
                        let (grab_x, grab_y) = match drag_start_point.get() {
                            Some((x, y)) => (Some(x), Some(y)),
                            None => (None, None),
                        };
                        let (hot_x, hot_y) = compute_card_drag_hotspot(
                            grab_x, grab_y, card_w, card_h, preview_w, preview_h,
                        );
                        // Capture static snapshot before dimming the source card so the ghost
                        // stays at full preview opacity rather than inheriting `.cp-dragging`.
                        let preview = build_card_drag_preview_paintable(
                            &widget,
                            preview_w,
                            preview_h,
                            CARD_DRAG_PREVIEW_OPACITY,
                        );
                        source.set_icon(Some(&preview), hot_x, hot_y);
                    }
                    widget.add_css_class("cp-dragging");
                }
            });
        }
        {
            let drag_start_point = drag_start_point.clone();
            drag_source.connect_drag_end(move |source, _, _| {
                drag_start_point.set(None);
                source.set_icon(None::<&gdk::Paintable>, 0, 0);
                if let Some(widget) = source.widget() {
                    widget.remove_css_class("cp-dragging");
                }
            });
        }
        outer.connect_unmap(|widget| {
            widget.remove_css_class("cp-dragging");
        });
        outer.add_controller(drag_source);
    }
}

mod drag_preview_paintable_imp {
    use std::cell::{Cell, RefCell};

    use gtk4::gdk;
    use gtk4::gdk::subclass::prelude::*;
    use gtk4::glib;
    use gtk4::prelude::*;

    #[derive(Default)]
    pub(super) struct CardDragPreviewPaintable {
        pub(super) inner: RefCell<Option<gdk::Paintable>>,
        pub(super) width: Cell<i32>,
        pub(super) height: Cell<i32>,
        pub(super) opacity: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CardDragPreviewPaintable {
        const NAME: &'static str = "CrossPasteCardDragPreviewPaintable";
        type Type = super::CardDragPreviewPaintable;
        type Interfaces = (gdk::Paintable,);
    }

    impl ObjectImpl for CardDragPreviewPaintable {}

    impl PaintableImpl for CardDragPreviewPaintable {
        fn flags(&self) -> gdk::PaintableFlags {
            gdk::PaintableFlags::CONTENTS | gdk::PaintableFlags::SIZE
        }

        fn intrinsic_width(&self) -> i32 {
            self.width.get()
        }

        fn intrinsic_height(&self) -> i32 {
            self.height.get()
        }

        fn intrinsic_aspect_ratio(&self) -> f64 {
            let w = self.width.get();
            let h = self.height.get();
            if w > 0 && h > 0 {
                f64::from(w) / f64::from(h)
            } else {
                0.0
            }
        }

        fn snapshot(&self, snapshot: &gdk::Snapshot, width: f64, height: f64) {
            let Some(inner) = self.inner.borrow().clone() else {
                return;
            };
            if width <= 0.0 || height <= 0.0 {
                return;
            }
            let opacity = self.opacity.get().clamp(0.0, 1.0);
            if let Some(gtk_snap) = snapshot.downcast_ref::<gtk4::Snapshot>() {
                gtk_snap.push_opacity(opacity);
                inner.snapshot(snapshot, width, height);
                gtk_snap.pop();
            } else {
                inner.snapshot(snapshot, width, height);
            }
        }
    }
}

glib::wrapper! {
    /// Static, scaled, semi-transparent `gdk::Paintable` wrapper for clipboard card DND previews.
    ///
    /// Wrapping `WidgetPaintable::current_image()` keeps the drag ghost crisp on HiDPI displays
    /// (vector `GskRenderNode` scaling), reports the shrunk `(width, height)` as its intrinsic
    /// size so `GtkDragIcon` allocates the exact shrunk surface, composites the whole card as a
    /// single translucent group via `Snapshot::push_opacity`, and stays decoupled when the source
    /// card dims via `.cp-dragging`.
    struct CardDragPreviewPaintable(ObjectSubclass<drag_preview_paintable_imp::CardDragPreviewPaintable>)
        @implements gdk::Paintable;
}

impl CardDragPreviewPaintable {
    fn new(inner: gdk::Paintable, width: i32, height: i32, opacity: f64) -> Self {
        let obj: Self = glib::Object::new();
        let imp = obj.imp();
        *imp.inner.borrow_mut() = Some(inner);
        imp.width.set(width.max(1));
        imp.height.set(height.max(1));
        imp.opacity.set(opacity.clamp(0.0, 1.0));
        obj
    }
}

fn build_card_drag_preview_paintable(
    widget: &gtk4::Widget,
    preview_width: i32,
    preview_height: i32,
    opacity: f64,
) -> CardDragPreviewPaintable {
    let snapshot_paintable = gtk4::WidgetPaintable::new(Some(widget)).current_image();
    CardDragPreviewPaintable::new(snapshot_paintable, preview_width, preview_height, opacity)
}

fn build_drag_content_provider(
    card: &PasteCardViewModel,
    detail: Option<&PasteDetailViewModel>,
) -> Option<gdk::ContentProvider> {
    match card.kind {
        PasteKind::File | PasteKind::Image => {
            let paths: Vec<&str> = detail
                .map(|d| d.file_paths.iter().map(String::as_str).collect::<Vec<_>>())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| card.primary_file_path.as_deref().into_iter().collect());
            if paths.is_empty() {
                return None;
            }
            let mut uri_list = String::new();
            for path in paths {
                let file = gio::File::for_path(path);
                uri_list.push_str(&file.uri());
                uri_list.push_str("\r\n");
            }
            let bytes = glib::Bytes::from_owned(uri_list.into_bytes());
            Some(gdk::ContentProvider::for_bytes("text/uri-list", &bytes))
        }
        PasteKind::Html => {
            let mut providers = Vec::new();
            if let Some(html) = detail
                .and_then(|d| d.html.as_deref())
                .filter(|s| !s.is_empty())
            {
                let bytes = glib::Bytes::from_owned(html.as_bytes().to_vec());
                providers.push(gdk::ContentProvider::for_bytes("text/html", &bytes));
            }
            let plain = detail
                .and_then(|d| d.full_text.as_deref())
                .filter(|s| !s.is_empty())
                .unwrap_or(&card.preview);
            if !plain.is_empty() {
                providers.push(gdk::ContentProvider::for_value(&plain.to_value()));
            }
            combine_content_providers(providers)
        }
        PasteKind::Rtf => {
            let mut providers = Vec::new();
            if let Some(rtf) = detail
                .and_then(|d| d.rtf.as_deref())
                .filter(|s| !s.is_empty())
            {
                let bytes = glib::Bytes::from_owned(rtf.as_bytes().to_vec());
                providers.push(gdk::ContentProvider::for_bytes("text/rtf", &bytes));
            }
            let plain = detail
                .and_then(|d| d.full_text.as_deref())
                .filter(|s| !s.is_empty())
                .unwrap_or(&card.preview);
            if !plain.is_empty() {
                providers.push(gdk::ContentProvider::for_value(&plain.to_value()));
            }
            combine_content_providers(providers)
        }
        PasteKind::Url => {
            let text = detail
                .and_then(|d| d.url.as_deref())
                .or(card.url_raw.as_deref())
                .unwrap_or(&card.preview);
            (!text.is_empty()).then(|| gdk::ContentProvider::for_value(&text.to_value()))
        }
        _ => {
            let text = detail
                .and_then(|d| d.full_text.as_deref())
                .filter(|s| !s.is_empty())
                .unwrap_or(&card.preview);
            (!text.is_empty()).then(|| gdk::ContentProvider::for_value(&text.to_value()))
        }
    }
}

fn combine_content_providers(providers: Vec<gdk::ContentProvider>) -> Option<gdk::ContentProvider> {
    match providers.len() {
        0 => None,
        1 => providers.into_iter().next(),
        _ => Some(gdk::ContentProvider::new_union(&providers)),
    }
}

/// Hover grace period before closing an open cascading submenu when the pointer leaves
/// the trigger row or submenu surface, allowing diagonal cursor movement into the submenu.
const SUBMENU_CLOSE_DELAY_MS: u64 = 160;
const SUBMENU_MAX_SCROLL_HEIGHT: i32 = 260;

/// Coordinates cascading submenus inside a context [`gtk4::Popover`] so only one child
/// submenu is open at a time, hover transitions preserve diagonal-movement grace, and every
/// child popover is cleanly torn down when the root menu closes.
pub(super) struct ContextMenuCoordinator {
    submenus: RefCell<Vec<(gtk4::Button, gtk4::Popover)>>,
    pub(super) active_index: Cell<Option<usize>>,
    pending_timer: RefCell<Option<glib::SourceId>>,
    #[cfg(test)]
    pub(super) pending_target: Cell<Option<Option<usize>>>,
}

impl ContextMenuCoordinator {
    pub(super) fn new() -> Self {
        Self {
            submenus: RefCell::new(Vec::new()),
            active_index: Cell::new(None),
            pending_timer: RefCell::new(None),
            #[cfg(test)]
            pending_target: Cell::new(None),
        }
    }

    pub(super) fn register_submenu(
        &self,
        trigger: gtk4::Button,
        sub_popover: gtk4::Popover,
    ) -> usize {
        let mut submenus = self.submenus.borrow_mut();
        let idx = submenus.len();
        submenus.push((trigger, sub_popover));
        idx
    }

    pub(super) fn cancel_pending_transition(&self) {
        if let Some(id) = self.pending_timer.borrow_mut().take() {
            id.remove();
        }
        #[cfg(test)]
        self.pending_target.set(None);
    }

    /// Immediately opens submenu `idx` (used for initial hover when none is open, clicks,
    /// keyboard open, and deferred timer completion).
    pub(super) fn open_submenu(&self, idx: usize) {
        self.cancel_pending_transition();
        if self.active_index.get() == Some(idx) {
            if let Some((trigger, sub)) = self.submenus.borrow().get(idx) {
                trigger.add_css_class("cp-submenu-open");
                if !sub.is_visible() {
                    sub.popup();
                }
            }
            return;
        }
        self.close_active_submenu();
        if let Some((trigger, sub)) = self.submenus.borrow().get(idx) {
            trigger.add_css_class("cp-submenu-open");
            self.active_index.set(Some(idx));
            sub.popup();
        }
    }

    /// Immediately closes whichever submenu is currently open.
    pub(super) fn close_active_submenu(&self) {
        self.cancel_pending_transition();
        if let Some(prev) = self.active_index.take()
            && let Some((trigger, sub)) = self.submenus.borrow().get(prev)
        {
            trigger.remove_css_class("cp-submenu-open");
            if sub.is_visible() {
                sub.popdown();
            }
        }
    }

    fn schedule_transition(self: &Rc<Self>, target: Option<usize>) {
        self.cancel_pending_transition();
        #[cfg(test)]
        self.pending_target.set(Some(target));
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(
            Duration::from_millis(SUBMENU_CLOSE_DELAY_MS),
            move || {
                if let Some(coord) = weak.upgrade() {
                    coord.pending_timer.borrow_mut().take();
                    #[cfg(test)]
                    coord.pending_target.set(None);
                    match target {
                        Some(idx) => coord.open_submenu(idx),
                        None => coord.close_active_submenu(),
                    }
                }
            },
        );
        *self.pending_timer.borrow_mut() = Some(source);
    }

    /// Pointer entered a submenu trigger row: opens immediately if no submenu is active,
    /// cancels pending dismissal if re-entering the active row, or defers switching by the
    /// hover grace window so diagonal movement into the open submenu is never disrupted.
    pub(super) fn hover_enter_submenu(self: &Rc<Self>, idx: usize) {
        match self.active_index.get() {
            None => self.open_submenu(idx),
            Some(active) if active == idx => self.open_submenu(idx),
            Some(_) => self.schedule_transition(Some(idx)),
        }
    }

    /// Pointer left a submenu trigger row: schedules closing the active submenu after the
    /// grace period (also replacing any pending switch to `idx` so glancing across a sibling
    /// trigger never pops it open after the pointer moves away).
    pub(super) fn hover_leave_submenu(self: &Rc<Self>, _idx: usize) {
        if self.active_index.get().is_some() {
            self.schedule_transition(None);
        }
    }

    /// Pointer entered a non-submenu sibling row in the parent menu: defers closing any open
    /// submenu by the same hover grace window so diagonal paths across adjacent items keep
    /// the submenu alive until the pointer lands inside it.
    pub(super) fn hover_enter_non_submenu(self: &Rc<Self>) {
        if self.active_index.get().is_some() {
            self.schedule_transition(None);
        } else {
            self.cancel_pending_transition();
        }
    }

    /// Pointer entered the open submenu's own popover surface.
    pub(super) fn hover_enter_submenu_surface(&self, idx: usize) {
        if self.active_index.get() == Some(idx) {
            self.cancel_pending_transition();
        }
    }

    /// Pointer left the open submenu's own popover surface.
    pub(super) fn hover_leave_submenu_surface(self: &Rc<Self>, idx: usize) {
        if self.active_index.get() == Some(idx) {
            self.schedule_transition(None);
        }
    }

    /// Idempotent teardown invoked when the root popover closes.
    pub(super) fn dispose(&self) {
        self.cancel_pending_transition();
        self.active_index.set(None);
        let submenus = std::mem::take(&mut *self.submenus.borrow_mut());
        for (trigger, sub) in submenus {
            trigger.remove_css_class("cp-submenu-open");
            if sub.is_visible() {
                sub.popdown();
            }
            sub.unparent();
        }
    }
}

fn build_context_separator() -> gtk4::Separator {
    let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    sep.add_css_class("cp-context-separator");
    sep
}

fn build_empty_context_row(text: &str) -> gtk4::Label {
    let empty = gtk4::Label::new(Some(&sanitize_for_gtk_label(text)));
    empty.add_css_class("cp-context-empty");
    empty.set_xalign(0.0);
    empty.set_ellipsize(pango::EllipsizeMode::End);
    empty.set_max_width_chars(24);
    empty
}

fn wrap_submenu_content(content: &gtk4::Box, item_count: usize) -> gtk4::Widget {
    if item_count <= 8 {
        return content.clone().upcast();
    }
    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .propagate_natural_width(true)
        .propagate_natural_height(true)
        .max_content_height(SUBMENU_MAX_SCROLL_HEIGHT)
        .child(content)
        .build();
    scrolled.add_css_class("cp-context-submenu-scroll");
    scrolled.upcast()
}

#[allow(clippy::too_many_arguments)]
fn show_paste_context_menu(
    anchor: &gtk4::Box,
    x: f64,
    y: f64,
    paste_id: i64,
    kind: PasteKind,
    is_loading: bool,
    is_ref_files: bool,
    is_remote: bool,
    primary_file_path: Option<&str>,
    callbacks: &CardCallbacks,
) {
    let is_rtl = anchor.direction() == gtk4::TextDirection::Rtl;

    let popover = gtk4::Popover::new();
    popover.add_css_class("cp-context-popover");
    popover.set_has_arrow(false);
    popover.set_autohide(true);
    popover.set_cascade_popdown(true);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    popover.set_parent(anchor);

    let coordinator = Rc::new(ContextMenuCoordinator::new());

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    root.set_size_request(192, -1);

    let add_action = |container: &gtk4::Box,
                      icon: CrossPasteIcon,
                      label: String,
                      destructive: bool,
                      close_submenu_on_hover: bool,
                      action: Box<dyn Fn()>| {
        let btn = gtk4::Button::new();
        btn.add_css_class("flat");
        btn.add_css_class("cp-context-item");
        if destructive {
            btn.add_css_class("cp-destructive");
        }
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.set_hexpand(true);
        row.set_halign(gtk4::Align::Fill);
        let leading = icon_image(icon, 16);
        leading.add_css_class("cp-context-item-icon");
        row.append(&leading);
        let text = gtk4::Label::new(Some(&sanitize_for_gtk_label(&label)));
        text.set_hexpand(true);
        text.set_xalign(0.0);
        text.set_ellipsize(pango::EllipsizeMode::End);
        text.set_max_width_chars(24);
        row.append(&text);
        btn.set_child(Some(&row));

        if close_submenu_on_hover {
            let coord_weak = Rc::downgrade(&coordinator);
            let motion = gtk4::EventControllerMotion::new();
            motion.connect_enter(move |_, _, _| {
                if let Some(coord) = coord_weak.upgrade() {
                    coord.hover_enter_non_submenu();
                }
            });
            btn.add_controller(motion);
        }

        let pop_weak = popover.downgrade();
        let coord_weak = Rc::downgrade(&coordinator);
        btn.connect_clicked(move |_| {
            if let Some(coord) = coord_weak.upgrade() {
                coord.close_active_submenu();
            }
            if let Some(pop) = pop_weak.upgrade() {
                pop.popdown();
            }
            action();
        });
        container.append(&btn);
    };

    let add_submenu = |container: &gtk4::Box,
                       icon: CrossPasteIcon,
                       label: String,
                       sub_items: gtk4::Box,
                       item_count: usize| {
        let trigger = gtk4::Button::new();
        trigger.add_css_class("flat");
        trigger.add_css_class("cp-context-item");
        trigger.add_css_class("cp-context-submenu-row");

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.set_hexpand(true);
        row.set_halign(gtk4::Align::Fill);
        let leading = icon_image(icon, 16);
        leading.add_css_class("cp-context-item-icon");
        row.append(&leading);
        let text = gtk4::Label::new(Some(&sanitize_for_gtk_label(&label)));
        text.set_hexpand(true);
        text.set_xalign(0.0);
        text.set_ellipsize(pango::EllipsizeMode::End);
        text.set_max_width_chars(22);
        row.append(&text);
        let chevron = icon_image(
            if is_rtl {
                CrossPasteIcon::ChevronLeft
            } else {
                CrossPasteIcon::ChevronRight
            },
            14,
        );
        chevron.add_css_class("cp-context-submenu-arrow");
        row.append(&chevron);
        trigger.set_child(Some(&row));

        let sub_popover = gtk4::Popover::new();
        sub_popover.add_css_class("cp-context-popover");
        sub_popover.add_css_class("cp-context-subpopover");
        sub_popover.set_has_arrow(false);
        // Keep `autohide = false` so pointer motion over sibling items in the parent menu
        // is never swallowed by a nested grab; the parent popover handles outside-click dismissal.
        sub_popover.set_autohide(false);
        sub_popover.set_cascade_popdown(true);
        sub_popover.set_position(if is_rtl {
            gtk4::PositionType::Left
        } else {
            gtk4::PositionType::Right
        });
        sub_popover.set_valign(gtk4::Align::Start);
        sub_popover.set_offset(if is_rtl { -2 } else { 2 }, -5);
        sub_popover.set_parent(&trigger);

        sub_items.set_size_request(172, -1);
        let wrapped = wrap_submenu_content(&sub_items, item_count);
        sub_popover.set_child(Some(&wrapped));

        let idx = coordinator.register_submenu(trigger.clone(), sub_popover.clone());

        // Hovering the trigger opens immediately if no submenu is active, or uses the shared
        // grace window when another submenu is already open so diagonal movement stays intact.
        {
            let coord_enter = Rc::downgrade(&coordinator);
            let coord_leave = Rc::downgrade(&coordinator);
            let motion = gtk4::EventControllerMotion::new();
            motion.connect_enter(move |_, _, _| {
                if let Some(coord) = coord_enter.upgrade() {
                    coord.hover_enter_submenu(idx);
                }
            });
            motion.connect_leave(move |_| {
                if let Some(coord) = coord_leave.upgrade() {
                    coord.hover_leave_submenu(idx);
                }
            });
            trigger.add_controller(motion);
        }

        // Clicking the trigger row keeps/opens the submenu immediately.
        {
            let coord_click = Rc::downgrade(&coordinator);
            trigger.connect_clicked(move |_| {
                if let Some(coord) = coord_click.upgrade() {
                    coord.open_submenu(idx);
                }
            });
        }

        // Keyboard open/close on the focused submenu trigger row.
        let open_key = if is_rtl {
            gdk::Key::Left
        } else {
            gdk::Key::Right
        };
        let close_key = if is_rtl {
            gdk::Key::Right
        } else {
            gdk::Key::Left
        };
        {
            let coord_key = Rc::downgrade(&coordinator);
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == open_key {
                    if let Some(coord) = coord_key.upgrade() {
                        coord.open_submenu(idx);
                    }
                    return glib::Propagation::Stop;
                }
                if key == close_key {
                    if let Some(coord) = coord_key.upgrade() {
                        coord.close_active_submenu();
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            trigger.add_controller(key_ctrl);
        }

        // Capture the back-arrow key inside the submenu popover so pressing Left (or Right in
        // RTL) from a focused submenu child closes the submenu in one keystroke and restores
        // focus to its parent trigger row instead of merely moving focus back first.
        {
            let coord_key = Rc::downgrade(&coordinator);
            let trigger_weak = trigger.downgrade();
            let sub_key_ctrl = gtk4::EventControllerKey::new();
            sub_key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            sub_key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == close_key {
                    if let Some(coord) = coord_key.upgrade() {
                        coord.close_active_submenu();
                    }
                    if let Some(trig) = trigger_weak.upgrade() {
                        trig.grab_focus();
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            sub_popover.add_controller(sub_key_ctrl);
        }

        // Pointer entering anywhere on the submenu popover (including its outer padding)
        // cancels any pending close or sibling-switch timer.
        {
            let coord_enter = Rc::downgrade(&coordinator);
            let coord_leave = Rc::downgrade(&coordinator);
            let sub_motion = gtk4::EventControllerMotion::new();
            sub_motion.connect_enter(move |_, _, _| {
                if let Some(coord) = coord_enter.upgrade() {
                    coord.hover_enter_submenu_surface(idx);
                }
            });
            sub_motion.connect_leave(move |_| {
                if let Some(coord) = coord_leave.upgrade() {
                    coord.hover_leave_submenu_surface(idx);
                }
            });
            sub_popover.add_controller(sub_motion);
        }

        container.append(&trigger);
    };

    // 1. Primary actions per Kotlin `DesktopPasteMenuService.kt`
    {
        let on_copy = callbacks.on_copy.clone();
        add_action(
            &root,
            CrossPasteIcon::ContentPaste,
            (callbacks.translate)("copy"),
            false,
            true,
            Box::new(move || on_copy(paste_id)),
        );
    }

    if is_loading {
        root.append(&build_context_separator());
        let on_delete = callbacks.on_delete.clone();
        add_action(
            &root,
            CrossPasteIcon::Delete,
            (callbacks.translate)("delete"),
            true,
            true,
            Box::new(move || on_delete(paste_id)),
        );
    } else {
        match kind {
            PasteKind::Text | PasteKind::Html | PasteKind::Unknown => {
                let on_edit = callbacks.on_edit.clone();
                add_action(
                    &root,
                    CrossPasteIcon::Edit,
                    (callbacks.translate)("edit"),
                    false,
                    true,
                    Box::new(move || on_edit(paste_id)),
                );
            }
            PasteKind::Color | PasteKind::Url | PasteKind::Rtf => {
                let on_open = callbacks.on_open.clone();
                add_action(
                    &root,
                    CrossPasteIcon::ExitToApp,
                    (callbacks.translate)("open"),
                    false,
                    true,
                    Box::new(move || on_open(paste_id)),
                );
            }
            PasteKind::Image => {
                if !is_ref_files {
                    let on_cut = callbacks.on_cut.clone();
                    add_action(
                        &root,
                        CrossPasteIcon::Backspace,
                        (callbacks.translate)("cut"),
                        false,
                        true,
                        Box::new(move || on_cut(paste_id)),
                    );
                }
                let on_edit = callbacks.on_edit.clone();
                add_action(
                    &root,
                    CrossPasteIcon::Edit,
                    (callbacks.translate)("edit"),
                    false,
                    true,
                    Box::new(move || on_edit(paste_id)),
                );
            }
            PasteKind::File => {
                if !is_ref_files {
                    let on_cut = callbacks.on_cut.clone();
                    add_action(
                        &root,
                        CrossPasteIcon::Backspace,
                        (callbacks.translate)("cut"),
                        false,
                        true,
                        Box::new(move || on_cut(paste_id)),
                    );
                }
                let on_open = callbacks.on_open.clone();
                add_action(
                    &root,
                    CrossPasteIcon::ExitToApp,
                    (callbacks.translate)("open"),
                    false,
                    true,
                    Box::new(move || on_open(paste_id)),
                );
            }
        }

        // 1b. Contributed actions (Kotlin `DesktopPasteComponentModule`: OCR then Plugins)
        if kind == PasteKind::Image
            && crate::ocr::can_extract_text_from_image_path(primary_file_path)
        {
            let on_extract = callbacks.on_extract_text.clone();
            add_action(
                &root,
                CrossPasteIcon::DocumentScanner,
                (callbacks.translate)("extract_text"),
                false,
                true,
                Box::new(move || on_extract(paste_id)),
            );
        }

        let contributed_plugins = (callbacks.get_runnable_plugins)(kind);
        for plugin in contributed_plugins {
            if plugin.actions.is_empty() {
                let on_run = callbacks.on_run_plugin.clone();
                let dir_path = plugin.directory_path.clone();
                add_action(
                    &root,
                    CrossPasteIcon::Extension,
                    plugin.display_name.clone(),
                    false,
                    true,
                    Box::new(move || on_run(dir_path.clone(), paste_id, None)),
                );
            } else {
                let actions_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                let action_count = plugin.actions.len();
                for action in &plugin.actions {
                    let on_run = callbacks.on_run_plugin.clone();
                    let dir_path = plugin.directory_path.clone();
                    let action_id = action.id.clone();
                    add_action(
                        &actions_box,
                        CrossPasteIcon::Extension,
                        action.label.clone(),
                        false,
                        false,
                        Box::new(move || {
                            on_run(dir_path.clone(), paste_id, Some(action_id.clone()))
                        }),
                    );
                }
                add_submenu(
                    &root,
                    CrossPasteIcon::Extension,
                    plugin.display_name,
                    actions_box,
                    action_count,
                );
            }
        }

        // 2. Tags cascading submenu
        root.append(&build_context_separator());
        let all_tags = (callbacks.get_all_tags)();
        let linked_tags = (callbacks.get_paste_tags)(paste_id);
        let tags_list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let tag_count = all_tags.len();
        if all_tags.is_empty() {
            tags_list.append(&build_empty_context_row(&(callbacks.translate)("no_tags")));
        } else {
            for tag in all_tags {
                let is_linked = linked_tags.contains(&tag.id);
                let btn = gtk4::Button::new();
                btn.add_css_class("flat");
                btn.add_css_class("cp-context-item");
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.set_hexpand(true);
                row.set_halign(gtk4::Align::Fill);
                let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                dot.add_css_class("cp-context-tag-dot");
                dot.set_size_request(10, 10);
                dot.set_halign(gtk4::Align::Center);
                dot.set_valign(gtk4::Align::Center);
                apply_inline_css(
                    &dot,
                    &format!(
                        "box.cp-context-tag-dot {{ border-radius: 999px; background-image: none; background-color: {}; }}",
                        ArgbColor::from_argb_i64(tag.color).to_css_rgba()
                    ),
                );
                row.append(&dot);
                let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&tag.name)));
                lbl.set_hexpand(true);
                lbl.set_xalign(0.0);
                lbl.set_ellipsize(pango::EllipsizeMode::End);
                lbl.set_max_width_chars(22);
                row.append(&lbl);
                if is_linked {
                    let check = icon_image(CrossPasteIcon::Check, 15);
                    check.add_css_class("cp-context-check-icon");
                    row.append(&check);
                }
                btn.set_child(Some(&row));
                let on_toggle = callbacks.on_toggle_paste_tag.clone();
                let pop_weak = popover.downgrade();
                let coord_weak = Rc::downgrade(&coordinator);
                let tid = tag.id;
                btn.connect_clicked(move |_| {
                    if let Some(coord) = coord_weak.upgrade() {
                        coord.close_active_submenu();
                    }
                    if let Some(pop) = pop_weak.upgrade() {
                        pop.popdown();
                    }
                    on_toggle(paste_id, tid);
                });
                tags_list.append(&btn);
            }
        }
        add_submenu(
            &root,
            CrossPasteIcon::Tag,
            (callbacks.translate)("tags"),
            tags_list,
            tag_count,
        );

        // 3. Sync to cascading submenu (hidden on remote cards because `sync_paste_to_device`
        // rejects remote pastes, matching macOS and Windows)
        if !is_remote {
            let devices = (callbacks.get_connected_devices)();
            let devices_list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            let device_count = devices.len();
            if devices.is_empty() {
                devices_list.append(&build_empty_context_row(&(callbacks.translate)(
                    "no_connected_devices",
                )));
            } else {
                for dev in devices {
                    let btn = gtk4::Button::new();
                    btn.add_css_class("flat");
                    btn.add_css_class("cp-context-item");
                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                    row.set_hexpand(true);
                    row.set_halign(gtk4::Align::Fill);
                    let leading = icon_image(CrossPasteIcon::Devices, 16);
                    leading.add_css_class("cp-context-item-icon");
                    row.append(&leading);
                    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&dev.display_name)));
                    lbl.set_hexpand(true);
                    lbl.set_xalign(0.0);
                    lbl.set_ellipsize(pango::EllipsizeMode::End);
                    lbl.set_max_width_chars(24);
                    row.append(&lbl);
                    btn.set_child(Some(&row));
                    let on_sync = callbacks.on_sync_to_device.clone();
                    let pop_weak = popover.downgrade();
                    let coord_weak = Rc::downgrade(&coordinator);
                    let target_id = dev.app_instance_id;
                    btn.connect_clicked(move |_| {
                        if let Some(coord) = coord_weak.upgrade() {
                            coord.close_active_submenu();
                        }
                        if let Some(pop) = pop_weak.upgrade() {
                            pop.popdown();
                        }
                        on_sync(paste_id, target_id.clone());
                    });
                    devices_list.append(&btn);
                }
            }
            add_submenu(
                &root,
                CrossPasteIcon::Sync,
                (callbacks.translate)("sync_to"),
                devices_list,
                device_count,
            );
        }

        // 4. Divider + Delete
        root.append(&build_context_separator());
        {
            let on_delete = callbacks.on_delete.clone();
            add_action(
                &root,
                CrossPasteIcon::Delete,
                (callbacks.translate)("delete"),
                true,
                true,
                Box::new(move || on_delete(paste_id)),
            );
        }
    }

    popover.set_child(Some(&root));
    popover.connect_closed(move |p| {
        coordinator.dispose();
        p.unparent();
    });
    popover.popup();
}

// ============================================================================
// LOADING Skeleton + Live Progress Bar (PreSidePreviewView.kt)
// ============================================================================

fn build_loading_skeleton(
    ctx: &CardRenderContext<'_>,
) -> (gtk4::Box, gtk4::Box, gtk4::Box, gtk4::Box) {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root.set_hexpand(true);
    root.set_vexpand(true);

    // Top bar slot (card_title_height): switches between shimmer and #C3FF93 progress bar.
    let top_slot = gtk4::Overlay::new();
    top_slot.set_size_request(-1, ctx.metrics.card_title_height);
    top_slot.set_vexpand(false);

    let shimmer_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    shimmer_bar.add_css_class("cp-shimmer-bar");
    shimmer_bar.set_size_request(-1, ctx.metrics.card_title_height);
    shimmer_bar.set_hexpand(true);
    top_slot.set_child(Some(&shimmer_bar));

    let progress_track = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    progress_track.add_css_class("cp-sync-progress-track");
    progress_track.set_size_request(-1, ctx.metrics.card_title_height);
    progress_track.set_hexpand(true);

    let progress_fill = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    progress_fill.add_css_class("cp-sync-progress-fill");
    progress_fill.set_vexpand(true);
    progress_track.append(&progress_fill);

    if let Some(p) = ctx.sync_progress {
        let width = ((ctx.metrics.card_size as f32) * p.clamp(0.0, 1.0)).round() as i32;
        progress_fill.set_size_request(width.max(0), -1);
        progress_track.set_visible(true);
        shimmer_bar.set_visible(false);
    } else {
        progress_track.set_visible(false);
        shimmer_bar.set_visible(true);
    }
    top_slot.add_overlay(&progress_track);

    // Bottom 16px-inset, 16px-radius shimmer body block.
    let body_block = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    body_block.add_css_class("cp-shimmer-body");
    body_block.set_hexpand(true);
    body_block.set_vexpand(true);
    body_block.set_margin_top(16);
    body_block.set_margin_bottom(16);
    body_block.set_margin_start(16);
    body_block.set_margin_end(16);

    root.append(&top_slot);
    root.append(&body_block);

    (root, progress_track, progress_fill, shimmer_bar)
}

// ============================================================================
// Card Header (SidePasteTitleView.kt + SidePasteTypeIconView.kt)
// ============================================================================

fn build_card_header(ctx: &CardRenderContext<'_>) -> gtk4::Box {
    let card = ctx.card;
    let palette = ctx.palette;
    let default_bg = ArgbColor::from_u32(palette.header_background_for_kind(card.kind));
    let header_bg = ctx
        .cached_source_icon
        .and_then(|icon| icon.dominant_color)
        .unwrap_or(default_bg);
    let fg = header_bg.best_text_color();

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    header.add_css_class("cp-card-header");
    header.set_size_request(-1, ctx.metrics.card_title_height);
    header.set_hexpand(true);
    // Prevent `icon_box.set_vexpand(true)` from propagating upward and expanding the
    // header to half the card height on cards using the default type icon badge.
    header.set_vexpand(false);
    // Clip flush top-right source icons cleanly to the header's top-right corner radius.
    header.set_overflow(gtk4::Overflow::Hidden);
    apply_inline_css(
        &header,
        &format!(
            "box.cp-card-header {{ background-color: {}; color: {}; padding-left: 16px; }}",
            header_bg.to_css_rgba(),
            fg.to_css_rgba()
        ),
    );

    // Left column: inline-editable Title + Relative Time
    let left_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    left_col.set_hexpand(true);
    left_col.set_valign(gtk4::Align::Center);

    let display_title = card
        .title
        .clone()
        .unwrap_or_else(|| (ctx.callbacks.translate)(paste_kind_i18n_key(Some(card.kind))));
    let safe_title = sanitize_for_gtk_label(&display_title).into_owned();

    let title_stack = gtk4::Stack::new();
    title_stack.set_hhomogeneous(false);
    title_stack.set_vhomogeneous(false);

    let title_label = gtk4::Label::new(Some(&safe_title));
    title_label.add_css_class("cp-card-header-title");
    title_label.set_xalign(0.0);
    title_label.set_ellipsize(pango::EllipsizeMode::End);
    title_label.set_max_width_chars(16);
    title_label.set_tooltip_text(Some(&safe_title));

    let title_entry = gtk4::Entry::new();
    title_entry.add_css_class("cp-card-title-entry");
    title_entry.set_text(&safe_title);
    apply_inline_css(
        &title_entry,
        &format!(
            "entry.cp-card-title-entry {{ color: {}; }}",
            fg.to_css_rgba()
        ),
    );

    title_stack.add_named(&title_label, Some("view"));
    title_stack.add_named(&title_entry, Some("edit"));
    title_stack.set_visible_child_name("view");

    // Click title to enter inline editing (CAS committer pattern; uses WeakRefs to avoid GTK cycles).
    let committed = Rc::new(Cell::new(false));
    let original_title = Rc::new(RefCell::new(safe_title));
    {
        let stack_weak = title_stack.downgrade();
        let entry_weak = title_entry.downgrade();
        let orig_ref = original_title.clone();
        let comm_ref = committed.clone();
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        click.connect_released(move |gesture, n_press, _, _| {
            if n_press == 1
                && !gesture
                    .current_event_state()
                    .contains(gdk::ModifierType::SHIFT_MASK)
            {
                gesture.set_state(gtk4::EventSequenceState::Claimed);
                comm_ref.set(false);
                if let (Some(stack), Some(entry)) = (stack_weak.upgrade(), entry_weak.upgrade()) {
                    entry.set_text(&orig_ref.borrow());
                    stack.set_visible_child_name("edit");
                    entry.grab_focus();
                    entry.select_region(0, -1);
                }
            }
        });
        title_label.add_controller(click);
    }

    let finish_edit = {
        let stack_weak = title_stack.downgrade();
        let label_weak = title_label.downgrade();
        let entry_weak = title_entry.downgrade();
        let orig_ref = original_title.clone();
        let comm_ref = committed.clone();
        let on_rename = ctx.callbacks.on_rename_title.clone();
        let paste_id = card.id;
        Rc::new(move |cancel: bool| {
            if comm_ref.replace(true) {
                return;
            }
            let (Some(stack), Some(label), Some(entry)) = (
                stack_weak.upgrade(),
                label_weak.upgrade(),
                entry_weak.upgrade(),
            ) else {
                return;
            };
            if cancel {
                stack.set_visible_child_name("view");
                return;
            }
            let edited = entry.text().to_string();
            let prev = orig_ref.borrow().clone();
            match decide_title_edit(&prev, &edited) {
                TitleEditDecision::Revert | TitleEditDecision::Unchanged => {
                    entry.set_text(&prev);
                }
                TitleEditDecision::Commit(new_title) => {
                    label.set_text(&new_title);
                    label.set_tooltip_text(Some(&new_title));
                    *orig_ref.borrow_mut() = new_title.clone();
                    on_rename(paste_id, new_title);
                }
            }
            stack.set_visible_child_name("view");
        })
    };

    {
        let f = finish_edit.clone();
        title_entry.connect_activate(move |_| f(false));
    }
    {
        let f = finish_edit.clone();
        let focus = gtk4::EventControllerFocus::new();
        focus.connect_leave(move |_| f(false));
        title_entry.add_controller(focus);
    }
    {
        let f = finish_edit;
        let key = gtk4::EventControllerKey::new();
        key.connect_key_pressed(move |_, k, _, _| {
            if k == gdk::Key::Escape {
                f(true);
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        title_entry.add_controller(key);
    }

    left_col.append(&title_stack);

    if let Some(rel) = ctx.relative_time_text {
        let time_label = gtk4::Label::new(Some(rel));
        time_label.add_css_class("cp-card-header-time");
        time_label.set_xalign(0.0);
        time_label.set_ellipsize(pango::EllipsizeMode::End);
        left_col.append(&time_label);
    }

    header.append(&left_col);

    // Right: cropped source app icon flush to top-right (Kotlin `SideAppSourceIcon`),
    // else Kotlin `SideDefaultPasteTypeIcon` (rounded-left badge).
    if let Some(icon) = ctx.cached_source_icon
        && let Some(surface) = icon.surface.as_ref()
    {
        let canvas =
            build_source_icon_canvas(surface.clone(), icon.width, icon.height, ctx.metrics);
        header.append(&canvas);
    } else {
        let pair = palette.type_icon_for_kind(card.kind);
        let icon_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        icon_box.add_css_class("cp-card-type-icon-box");
        icon_box.set_vexpand(true);
        icon_box.set_valign(gtk4::Align::Fill);
        apply_inline_css(
            &icon_box,
            &format!(
                "box.cp-card-type-icon-box {{ background-color: {}; color: {}; }}",
                ArgbColor::from_u32(pair.bg_color).to_css_rgba(),
                ArgbColor::from_u32(pair.color).to_css_rgba(),
            ),
        );
        let glyph_px = (ctx.metrics.card_title_height - 16).clamp(28, 42);
        let glyph = icon_image(kind_to_icon(Some(card.kind)), glyph_px);
        glyph.set_valign(gtk4::Align::Center);
        icon_box.append(&glyph);
        header.append(&icon_box);
    }

    header
}

fn source_icon_slot_dimensions(
    image_width: i32,
    image_height: i32,
    metrics: SearchWindowMetrics,
) -> (i32, i32, f64, f64) {
    let title_h = f64::from(metrics.card_title_height.max(1));
    let max_icon_width = (f64::from(metrics.card_size) * MAX_SIDE_ICON_WIDTH_RATIO).max(36.0);
    let (display_w, display_h) = side_card_display_size(
        f64::from(image_width),
        f64::from(image_height),
        title_h,
        max_icon_width,
    );
    let slot_w = display_w.round().max(1.0) as i32;
    let slot_h = metrics.card_title_height.max(1);
    (slot_w, slot_h, display_w, display_h)
}

/// Renders a pre-cropped source app icon flush against the top-right edge of the card header,
/// matching Kotlin `SideAppSourceIcon`, macOS `PasteCardRowView`, and Windows `PasteCardControl`.
fn build_source_icon_canvas(
    surface: gtk4::cairo::ImageSurface,
    image_width: i32,
    image_height: i32,
    metrics: SearchWindowMetrics,
) -> gtk4::DrawingArea {
    let (slot_w, slot_h, _display_w, display_h) =
        source_icon_slot_dimensions(image_width, image_height, metrics);
    let fills_height = (display_h - f64::from(slot_h)).abs() < 0.5;

    let area = gtk4::DrawingArea::new();
    area.add_css_class("cp-card-source-icon");
    area.set_content_width(slot_w);
    area.set_content_height(slot_h);
    area.set_hexpand(false);
    area.set_vexpand(false);
    area.set_halign(gtk4::Align::End);
    area.set_valign(gtk4::Align::Fill);
    area.set_can_target(false);

    area.set_draw_func(move |_, cr, width, height| {
        let surf_w = f64::from(surface.width());
        let surf_h = f64::from(surface.height());
        if surf_w <= 0.0 || surf_h <= 0.0 || width <= 0 || height <= 0 {
            return;
        }
        let alloc_w = f64::from(width);
        let alloc_h = f64::from(height);
        let (draw_w, draw_h) = if fills_height {
            (alloc_w, alloc_h)
        } else {
            let h = (alloc_w * (surf_h / surf_w)).min(alloc_h);
            (alloc_w, h)
        };
        let draw_x = (alloc_w - draw_w).max(0.0);
        let draw_y = (alloc_h - draw_h) / 2.0;

        let _ = cr.save();
        cr.rectangle(0.0, 0.0, alloc_w, alloc_h);
        cr.clip();
        cr.translate(draw_x, draw_y);
        cr.scale(draw_w / surf_w, draw_h / surf_h);
        let _ = cr.set_source_surface(&surface, 0.0, 0.0);
        cr.source().set_filter(gtk4::cairo::Filter::Best);
        let _ = cr.paint();
        let _ = cr.restore();
    });

    area
}

// ============================================================================
// Card Body Dispatcher (All 7 Paste Types)
// ============================================================================

fn build_card_body(ctx: &CardRenderContext<'_>) -> gtk4::Widget {
    match ctx.card.kind {
        PasteKind::Text | PasteKind::Unknown => build_text_body(ctx),
        PasteKind::Html | PasteKind::Rtf => build_rich_text_body(ctx),
        PasteKind::Color => build_color_body(ctx),
        PasteKind::Url => build_url_body(ctx),
        PasteKind::Image => build_image_body(ctx),
        PasteKind::File => build_file_body(ctx),
    }
}

/// Maximum newline-separated paragraphs passed to a card preview `gtk4::Label`.
/// Pango's `gtk_label_set_lines()` caps lines *per paragraph*, not across `\n` breaks,
/// so bounding paragraphs prevents multi-line text/HTML cards from requesting thousands
/// of pixels of layout height or wasting Pango shaping work off-screen.
const MAX_CARD_PREVIEW_PARAGRAPHS: usize = 12;

/// Maximum Unicode scalar values rendered into a single rich-text card preview label.
const MAX_CARD_RICH_PREVIEW_CHARS: usize = 600;

/// Truncates `text` to at most `max_lines` newline-separated lines for card preview rendering.
fn truncate_card_preview_lines(text: &str, max_lines: usize) -> Cow<'_, str> {
    if max_lines == 0 {
        return Cow::Borrowed("");
    }
    let mut lines_seen = 0usize;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            lines_seen += 1;
            if lines_seen >= max_lines {
                let mut out = String::with_capacity(idx + '…'.len_utf8());
                out.push_str(&text[..idx]);
                if !out.ends_with('…') {
                    out.push('…');
                }
                return Cow::Owned(out);
            }
        }
    }
    Cow::Borrowed(text)
}

/// 1. TEXT (`TextSidePreviewView.kt`)
fn build_text_body(ctx: &CardRenderContext<'_>) -> gtk4::Widget {
    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    // Host the wrapped label as a non-measured, clipped overlay inside a spacer-backed
    // Overlay so its preferred height never pushes `bottom_gradient` off-card or grows
    // the card beyond `metrics.card_size`.
    let pad = gtk4::Overlay::new();
    pad.set_margin_top(12);
    pad.set_margin_bottom(12);
    pad.set_margin_start(12);
    pad.set_margin_end(12);
    pad.set_hexpand(true);
    pad.set_vexpand(true);
    pad.set_overflow(gtk4::Overflow::Hidden);

    let pad_spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    pad_spacer.set_hexpand(true);
    pad_spacer.set_vexpand(true);
    pad.set_child(Some(&pad_spacer));

    let safe_text = sanitize_for_gtk_label(&ctx.card.preview);
    let bounded_text = truncate_card_preview_lines(safe_text.as_ref(), MAX_CARD_PREVIEW_PARAGRAPHS);
    let label = gtk4::Label::new(Some(bounded_text.as_ref()));
    // Auto-shrink 16px -> 15px for longer snippets (matching Kotlin `previewAutoSize`).
    if ctx.card.preview.chars().count() > 110 {
        label.add_css_class("cp-text-preview-compact");
    } else {
        label.add_css_class("cp-text-preview");
    }
    label.set_xalign(0.0);
    label.set_yalign(0.0);
    label.set_halign(gtk4::Align::Fill);
    label.set_valign(gtk4::Align::Start);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_lines(9);
    label.set_ellipsize(pango::EllipsizeMode::End);
    pad.add_overlay(&label);
    pad.set_measure_overlay(&label, false);
    pad.set_clip_overlay(&label, true);

    overlay.set_child(Some(&pad));

    let count = ctx
        .card
        .char_count
        .unwrap_or_else(|| ctx.card.preview.chars().count() as u32);
    let count_text = (ctx.callbacks.translate_arg)("character_count", "count", &count.to_string());
    let bg = ArgbColor::from_u32(ctx.palette.ui.paste_background);
    overlay.add_overlay(&build_bottom_gradient(&count_text, bg));
    overlay.upcast()
}

/// 2 & 3. HTML / RTF (`RichTextSidePreviewView.kt`)
fn build_rich_text_body(ctx: &CardRenderContext<'_>) -> gtk4::Widget {
    let theme_bg = ArgbColor::from_u32(ctx.palette.scheme.background);
    let item_bg = match ctx.card.rich_background_argb {
        Some(argb) => {
            let raw = ArgbColor::from_argb_i32(argb);
            if raw.a == 0 {
                theme_bg
            } else {
                raw.composite_over(theme_bg)
            }
        }
        None => theme_bg,
    };
    let text_color = if item_bg.is_dark() == ctx.palette.is_dark {
        ArgbColor::from_u32(ctx.palette.scheme.on_background)
    } else {
        ArgbColor::from_u32(ctx.palette.scheme.background)
    };

    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    let container = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    container.set_hexpand(true);
    container.set_vexpand(true);
    container.set_overflow(gtk4::Overflow::Hidden);
    apply_inline_css(
        &container,
        &format!(
            "box {{ background-color: {}; color: {}; padding: 12px; }}",
            item_bg.to_css_rgba(),
            text_color.to_css_rgba(),
        ),
    );

    let label_clip = gtk4::Overlay::new();
    label_clip.set_hexpand(true);
    label_clip.set_vexpand(true);
    label_clip.set_overflow(gtk4::Overflow::Hidden);
    let label_spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    label_spacer.set_hexpand(true);
    label_spacer.set_vexpand(true);
    label_clip.set_child(Some(&label_spacer));

    let label = gtk4::Label::new(None);
    label.add_css_class("cp-rich-preview");
    label.set_xalign(0.0);
    label.set_yalign(0.0);
    label.set_halign(gtk4::Align::Fill);
    label.set_valign(gtk4::Align::Start);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_lines(9);
    label.set_ellipsize(pango::EllipsizeMode::End);

    let rich_doc = ctx
        .card
        .rich_preview_html
        .as_deref()
        .map(parse_html_to_rich_text)
        .or_else(|| {
            ctx.card
                .rich_preview_rtf
                .as_deref()
                .and_then(parse_rtf_to_rich_text)
        });

    if let Some(doc) = rich_doc {
        let (text, attrs) = rich_text_doc_to_pango(&doc);
        let safe = sanitize_for_gtk_label(&text);
        if safe.trim().is_empty() {
            let fallback = sanitize_for_gtk_label(&ctx.card.preview);
            let bounded =
                truncate_card_preview_lines(fallback.as_ref(), MAX_CARD_PREVIEW_PARAGRAPHS);
            label.set_text(bounded.as_ref());
        } else {
            label.set_text(safe.as_ref());
            label.set_attributes(Some(&attrs));
        }
    } else {
        let fallback = sanitize_for_gtk_label(&ctx.card.preview);
        let bounded = truncate_card_preview_lines(fallback.as_ref(), MAX_CARD_PREVIEW_PARAGRAPHS);
        label.set_text(bounded.as_ref());
    }

    label_clip.add_overlay(&label);
    label_clip.set_measure_overlay(&label, false);
    label_clip.set_clip_overlay(&label, true);
    container.append(&label_clip);
    overlay.set_child(Some(&container));

    let count = ctx
        .card
        .char_count
        .unwrap_or_else(|| ctx.card.preview.chars().count() as u32);
    let count_text = (ctx.callbacks.translate_arg)("character_count", "count", &count.to_string());
    overlay.add_overlay(&build_bottom_gradient(&count_text, item_bg));
    overlay.upcast()
}

/// Converts a shared [`crosspaste_ui_core::RichTextDocument`] into bounded UTF-8 text +
/// `pango::AttrList` (WebKit-free styled rich-text preview capped to card preview limits).
fn rich_text_doc_to_pango(doc: &crosspaste_ui_core::RichTextDocument) -> (String, pango::AttrList) {
    let attrs = pango::AttrList::new();
    let mut out = String::new();
    let mut chars_written = 0usize;
    let mut lines_written = 1usize;
    let mut truncated = false;

    'paras: for (p_idx, para) in doc.paragraphs.iter().enumerate() {
        if p_idx > 0 {
            if lines_written >= MAX_CARD_PREVIEW_PARAGRAPHS
                || chars_written >= MAX_CARD_RICH_PREVIEW_CHARS
            {
                truncated = true;
                break;
            }
            out.push('\n');
            chars_written += 1;
            lines_written += 1;
        }
        for run in &para.runs {
            if run.text.is_empty() {
                continue;
            }
            let remaining = MAX_CARD_RICH_PREVIEW_CHARS.saturating_sub(chars_written);
            if remaining == 0 {
                truncated = true;
                break 'paras;
            }
            let start = out.len() as u32;
            let sanitized = sanitize_for_gtk_label(&run.text);
            let mut run_chars = 0usize;
            for ch in sanitized.chars() {
                if run_chars >= remaining {
                    truncated = true;
                    break;
                }
                if ch == '\n' {
                    if lines_written >= MAX_CARD_PREVIEW_PARAGRAPHS {
                        truncated = true;
                        break;
                    }
                    lines_written += 1;
                }
                out.push(ch);
                run_chars += 1;
            }
            chars_written += run_chars;
            let end = out.len() as u32;
            if start >= end {
                if truncated {
                    break 'paras;
                }
                continue;
            }
            let st = run.style;
            if st.bold {
                let mut attr = pango::AttrInt::new_weight(pango::Weight::Bold);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if st.italic {
                let mut attr = pango::AttrInt::new_style(pango::Style::Italic);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if st.underline {
                let mut attr = pango::AttrInt::new_underline(pango::Underline::Single);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if st.strikethrough {
                let mut attr = pango::AttrInt::new_strikethrough(true);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if let Some(fg) = st.foreground_argb {
                let c = ArgbColor::from_argb_i32(fg);
                let mut attr = pango::AttrColor::new_foreground(
                    u16::from(c.r) * 257,
                    u16::from(c.g) * 257,
                    u16::from(c.b) * 257,
                );
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if let Some(bg) = st.background_argb {
                let c = ArgbColor::from_argb_i32(bg);
                let mut attr = pango::AttrColor::new_background(
                    u16::from(c.r) * 257,
                    u16::from(c.g) * 257,
                    u16::from(c.b) * 257,
                );
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if truncated {
                break 'paras;
            }
        }
    }
    if truncated && !out.ends_with('…') {
        out.push('…');
    }
    (out, attrs)
}

/// 4. COLOR (`ColorSidePreviewView.kt`)
fn build_color_body(ctx: &CardRenderContext<'_>) -> gtk4::Widget {
    let color = ctx
        .card
        .color_argb
        .map(ArgbColor::from_argb_i32)
        .unwrap_or(ArgbColor::BLACK);
    // Checkerboard tiles painted by `build_checkerboard_canvas()` are `#FFFFFF` and `#E2E2E2`.
    let text_style =
        color.resolve_checkerboard_text_style(ArgbColor::WHITE, ArgbColor::from_u32(0xFFE2_E2E2));

    let hex_text = if !ctx.card.preview.is_empty() && ctx.card.preview.starts_with('#') {
        ctx.card.preview.clone()
    } else {
        color.to_rrggbbaa_hex()
    };

    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    // Checkerboard visible behind translucent colors.
    if color.a < 0xFF {
        let checker = build_checkerboard_canvas();
        overlay.set_child(Some(&checker));
    }

    let swatch = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    swatch.set_hexpand(true);
    swatch.set_vexpand(true);
    swatch.set_halign(gtk4::Align::Fill);
    swatch.set_valign(gtk4::Align::Fill);
    apply_inline_css(
        &swatch,
        &format!(
            "box {{ background-color: {}; color: {}; }}",
            color.to_css_rgba(),
            text_style.text.to_css_rgba()
        ),
    );

    let label = gtk4::Label::new(Some(&hex_text));
    label.add_css_class("cp-color-hex-label");
    label.set_halign(gtk4::Align::Center);
    label.set_valign(gtk4::Align::Center);
    label.set_vexpand(true);
    label.set_hexpand(true);
    if let Some(pill) = text_style.backdrop_pill {
        label.set_vexpand(false);
        label.set_hexpand(false);
        let holder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        holder.set_halign(gtk4::Align::Center);
        holder.set_valign(gtk4::Align::Center);
        holder.set_vexpand(true);
        holder.set_hexpand(true);
        apply_inline_css(
            &label,
            &format!(
                "label.cp-color-hex-label {{ background-color: {}; color: {}; padding: 3px 10px; border-radius: 6px; }}",
                pill.to_css_rgba(),
                text_style.text.to_css_rgba()
            ),
        );
        holder.append(&label);
        swatch.append(&holder);
    } else {
        swatch.append(&label);
    }

    if color.a < 0xFF {
        overlay.add_overlay(&swatch);
    } else {
        overlay.set_child(Some(&swatch));
    }
    overlay.upcast()
}

/// 5. URL (`UrlSidePreviewView.kt` + `UrlBottomSolid.kt`)
fn build_url_body(ctx: &CardRenderContext<'_>) -> gtk4::Widget {
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    vbox.set_hexpand(true);
    vbox.set_vexpand(true);

    // Top OpenGraph preview area (leaves 60px bottom solid bar).
    let preview_slot = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    preview_slot.set_hexpand(true);
    preview_slot.set_vexpand(true);
    preview_slot.set_overflow(gtk4::Overflow::Hidden);

    if let Some(Some(cached_img)) = ctx.cached_image
        && cached_img.first_texture().is_some()
    {
        let canvas =
            build_smart_image_canvas(cached_img.clone(), false, ctx.window_visible.clone());
        preview_slot.append(&canvas);
    } else {
        let fallback_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        fallback_wrap.set_hexpand(true);
        fallback_wrap.set_vexpand(true);
        fallback_wrap.set_halign(gtk4::Align::Center);
        fallback_wrap.set_valign(gtk4::Align::Center);
        let pair = ctx.palette.paste_type_icons.for_kind(PasteKind::Url);
        let pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        pill.set_size_request(48, 48);
        pill.set_halign(gtk4::Align::Center);
        pill.set_valign(gtk4::Align::Center);
        apply_inline_css(
            &pill,
            &format!(
                "box {{ border-radius: 12px; background-color: {}; color: {}; }}",
                ArgbColor::from_u32(pair.bg_color).to_css_rgba(),
                ArgbColor::from_u32(pair.color).to_css_rgba()
            ),
        );
        let icon = icon_image(CrossPasteIcon::Link, 26);
        icon.set_hexpand(true);
        icon.set_vexpand(true);
        pill.append(&icon);
        fallback_wrap.append(&pill);
        preview_slot.append(&fallback_wrap);
    }
    vbox.append(&preview_slot);

    // Bottom solid 60px bar (`UrlBottomSolid.kt`).
    let bottom = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    bottom.add_css_class("cp-bottom-solid");
    bottom.set_size_request(-1, 60);
    bottom.set_vexpand(false);
    bottom.set_valign(gtk4::Align::End);

    let inner_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    inner_col.set_valign(gtk4::Align::Center);
    inner_col.set_vexpand(true);

    let has_title = ctx
        .card
        .url_title
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty());
    if let Some(title) = ctx
        .card
        .url_title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
    {
        let title_lbl = gtk4::Label::new(Some(sanitize_for_gtk_label(title).as_ref()));
        title_lbl.add_css_class("cp-bottom-solid-title");
        title_lbl.set_xalign(0.0);
        title_lbl.set_ellipsize(pango::EllipsizeMode::End);
        title_lbl.set_lines(1);
        inner_col.append(&title_lbl);
    }

    let raw_url = ctx.card.url_raw.as_deref().unwrap_or(&ctx.card.preview);
    let max_lines = if has_title { 1 } else { 2 };
    let budget = url_char_budget(ctx.metrics.card_size, max_lines);
    let formatted_url = middle_ellipsis_url(raw_url, budget, 0.6);
    let url_lbl = gtk4::Label::new(Some(sanitize_for_gtk_label(&formatted_url).as_ref()));
    url_lbl.add_css_class("cp-bottom-solid-sub");
    url_lbl.set_xalign(0.0);
    url_lbl.set_wrap(max_lines > 1);
    url_lbl.set_wrap_mode(pango::WrapMode::Char);
    url_lbl.set_lines(max_lines as i32);
    url_lbl.set_ellipsize(pango::EllipsizeMode::None);
    inner_col.append(&url_lbl);

    bottom.append(&inner_col);
    vbox.append(&bottom);
    vbox.upcast()
}

/// 6. IMAGE (`ImageSidePreviewView.kt` + `StaticImageSidePreview.kt` + `AnimatedImageSidePreview.kt`)
fn build_image_body(ctx: &CardRenderContext<'_>) -> gtk4::Widget {
    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);
    overlay.set_overflow(gtk4::Overflow::Hidden);

    match ctx.cached_image {
        Some(Some(cached_img)) if cached_img.first_texture().is_some() => {
            let canvas =
                build_smart_image_canvas(cached_img.clone(), true, ctx.window_visible.clone());
            overlay.set_child(Some(&canvas));
        }
        Some(None) => {
            // Broken image fallback icon (`Broken_image`).
            let err_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            err_box.set_hexpand(true);
            err_box.set_vexpand(true);
            err_box.set_halign(gtk4::Align::Center);
            err_box.set_valign(gtk4::Align::Center);
            err_box.append(&icon_image(CrossPasteIcon::BrokenImage, 48));
            overlay.set_child(Some(&err_box));
        }
        _ => {
            // Loading spinner while background worker decodes image.
            let spin_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spin_box.set_hexpand(true);
            spin_box.set_vexpand(true);
            spin_box.set_halign(gtk4::Align::Center);
            spin_box.set_valign(gtk4::Align::Center);
            let spinner = gtk4::Spinner::new();
            spinner.set_size_request(36, 36);
            spinner.start();
            spin_box.append(&spinner);
            overlay.set_child(Some(&spin_box));
        }
    }

    // Multi-image count badge (top-end, 16px margin, Material 3 `error`/`onError`).
    if let Some(count) = ctx.card.file_count
        && let Some(badge_text) = format_count_badge(count)
    {
        let badge = gtk4::Label::new(Some(&badge_text));
        badge.add_css_class("cp-count-badge");
        badge.set_halign(gtk4::Align::End);
        badge.set_valign(gtk4::Align::Start);
        badge.set_margin_top(16);
        badge.set_margin_end(16);
        badge.set_can_target(false);
        overlay.add_overlay(&badge);
    }

    // Bottom centered info pills (`ImageInfoLabels`: optional `in_folder` + format / resolution / size).
    let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    info_col.set_halign(gtk4::Align::Center);
    info_col.set_valign(gtk4::Align::End);
    info_col.set_margin_bottom(12);
    info_col.set_can_target(false);

    if let Some(folder) = ctx.card.external_folder_name.as_deref() {
        let folder_text = (ctx.callbacks.translate_arg)("in_folder", "folder", folder);
        let pill = gtk4::Label::new(Some(&folder_text));
        pill.add_css_class("cp-image-info-pill");
        pill.set_ellipsize(pango::EllipsizeMode::End);
        pill.set_max_width_chars(24);
        info_col.append(&pill);
    }

    let pills_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    pills_row.set_halign(gtk4::Align::Center);

    if let Some(path) = ctx.card.primary_file_path.as_deref()
        && let Some(fmt) = image_format_label(Path::new(path))
    {
        let pill = gtk4::Label::new(Some(&fmt));
        pill.add_css_class("cp-image-info-pill");
        pills_row.append(&pill);
    }

    let dims = ctx
        .cached_image
        .flatten()
        .map(|img| (img.intrinsic_width, img.intrinsic_height))
        .or_else(|| ctx.card.image_width.zip(ctx.card.image_height));
    if let Some((w, h)) = dims
        && w > 0
        && h > 0
    {
        let pill = gtk4::Label::new(Some(&format!("{w}×{h}")));
        pill.add_css_class("cp-image-info-pill");
        pills_row.append(&pill);
    }

    let bytes = ctx
        .cached_image
        .flatten()
        .map(|img| img.file_size_bytes)
        .filter(|&b| b > 0)
        .or_else(|| (ctx.card.size_bytes > 0).then_some(ctx.card.size_bytes as u64));
    if let Some(b) = bytes {
        let pill = gtk4::Label::new(Some(&format_file_bytes(b)));
        pill.add_css_class("cp-image-info-pill");
        pills_row.append(&pill);
    }

    if pills_row.first_child().is_some() {
        info_col.append(&pills_row);
    }
    if info_col.first_child().is_some() {
        overlay.add_overlay(&info_col);
    }

    overlay.upcast()
}

/// 7. FILE (`FilesSidePreviewView.kt` + `VideoFilePreviewContent.kt` + `FileBottomSolid.kt`)
fn build_file_body(ctx: &CardRenderContext<'_>) -> gtk4::Widget {
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    vbox.set_hexpand(true);
    vbox.set_vexpand(true);

    let file_count = ctx.card.file_count.unwrap_or(1);
    let is_single_video = ctx
        .cached_file_meta
        .is_some_and(|meta| meta.is_single_video);

    // Main top box (leaves 60px bottom solid bar).
    let main_overlay = gtk4::Overlay::new();
    main_overlay.set_hexpand(true);
    main_overlay.set_vexpand(true);
    main_overlay.set_overflow(gtk4::Overflow::Hidden);

    if is_single_video {
        if let Some(Some(thumb)) = ctx.cached_video_thumb
            && thumb.first_texture().is_some()
        {
            let canvas = build_smart_image_canvas(thumb.clone(), false, ctx.window_visible.clone());
            main_overlay.set_child(Some(&canvas));
        } else {
            let icon_holder = build_file_icon_widget(ctx, file_count);
            main_overlay.set_child(Some(&icon_holder));
        }

        // Persistent 60px translucent black circle + white Play_arrow (`VideoFilePreviewContent.kt`).
        let play_circle = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        play_circle.add_css_class("cp-video-play-circle");
        play_circle.set_size_request(60, 60);
        play_circle.set_halign(gtk4::Align::Center);
        play_circle.set_valign(gtk4::Align::Center);
        let play_icon = icon_image(CrossPasteIcon::PlayArrow, 36);
        play_icon.set_hexpand(true);
        play_icon.set_vexpand(true);
        play_circle.append(&play_icon);
        play_circle.set_can_target(false);
        main_overlay.add_overlay(&play_circle);
    } else {
        let icon_holder = build_file_icon_widget(ctx, file_count);
        main_overlay.set_child(Some(&icon_holder));
    }

    if let Some(badge_text) = format_count_badge(file_count) {
        let badge = gtk4::Label::new(Some(&badge_text));
        badge.add_css_class("cp-count-badge");
        badge.set_halign(gtk4::Align::End);
        badge.set_valign(gtk4::Align::Start);
        badge.set_margin_top(16);
        badge.set_margin_end(16);
        badge.set_can_target(false);
        main_overlay.add_overlay(&badge);
    }
    vbox.append(&main_overlay);

    // Bottom solid 60px bar (`FileBottomSolid.kt`).
    let bottom = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    bottom.add_css_class("cp-bottom-solid");
    bottom.set_size_request(-1, FILE_BOTTOM_BAR_HEIGHT);
    bottom.set_vexpand(false);
    bottom.set_valign(gtk4::Align::End);

    let inner_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    inner_col.set_valign(gtk4::Align::Center);
    inner_col.set_vexpand(true);

    let in_folder = ctx
        .card
        .external_folder_name
        .as_deref()
        .map(|f| (ctx.callbacks.translate_arg)("in_folder", "folder", f));

    let (title, detail_sub) = if file_count > 1 {
        let list_preview = if !ctx.card.preview.is_empty() {
            ctx.card.preview.clone()
        } else {
            ctx.card.primary_file_name.clone().unwrap_or_default()
        };
        (None, list_preview)
    } else {
        let title = ctx
            .card
            .primary_file_name
            .clone()
            .or_else(|| {
                ctx.card.primary_file_path.as_deref().and_then(|p| {
                    Path::new(p)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                })
            })
            .unwrap_or_else(|| ctx.card.preview.clone());
        let sub = if ctx.cached_file_meta.is_some_and(|m| m.is_dir) {
            (ctx.callbacks.translate)("folder")
        } else {
            let size = ctx
                .cached_file_meta
                .map(|m| m.file_size_bytes)
                .filter(|&b| b > 0)
                .or_else(|| (ctx.card.size_bytes > 0).then_some(ctx.card.size_bytes as u64));
            size.map(format_file_bytes).unwrap_or_default()
        };
        (Some(title), sub)
    };

    let subtitle = compose_file_subtitle(in_folder.as_deref(), &detail_sub);

    if let Some(t) = title.as_deref().filter(|s| !s.is_empty()) {
        let title_lbl = gtk4::Label::new(Some(sanitize_for_gtk_label(t).as_ref()));
        title_lbl.add_css_class("cp-bottom-solid-title");
        title_lbl.set_xalign(0.0);
        title_lbl.set_ellipsize(pango::EllipsizeMode::End);
        title_lbl.set_lines(1);
        inner_col.append(&title_lbl);
    }

    let sub_lbl = gtk4::Label::new(Some(sanitize_for_gtk_label(&subtitle).as_ref()));
    sub_lbl.add_css_class("cp-bottom-solid-sub");
    sub_lbl.set_xalign(0.0);
    let max_lines = if title.is_none() { 2 } else { 1 };
    sub_lbl.set_wrap(max_lines > 1);
    sub_lbl.set_lines(max_lines);
    sub_lbl.set_ellipsize(pango::EllipsizeMode::End);
    inner_col.append(&sub_lbl);

    bottom.append(&inner_col);
    vbox.append(&bottom);
    vbox.upcast()
}

/// Height of the solid bottom bar on URL and File cards (`FileBottomSolid.kt`).
const FILE_BOTTOM_BAR_HEIGHT: i32 = 60;
/// Safety margin reserved for inner card borders and taller header label metrics at small heights.
const FILE_ICON_VERTICAL_RESERVE: i32 = 16;
/// Vertical offsets used by the multi-file stacked icon (`MultiFileIcon`).
const MULTI_FILE_PRIMARY_MARGIN_TOP: i32 = 6;
const MULTI_FILE_BACK_MARGIN_BOTTOM: i32 = 10;

/// Computes `(primary_px, back_px)` for file preview icons so the icon slot never pushes
/// the 60 px `FileBottomSolid` bar past the bottom of the card even at minimum window height (250 px).
fn file_icon_pixel_sizes(metrics: SearchWindowMetrics, is_multi_file: bool) -> (i32, i32) {
    let available =
        (metrics.card_content_height - FILE_BOTTOM_BAR_HEIGHT - FILE_ICON_VERTICAL_RESERVE).max(24);
    if is_multi_file {
        let primary_px = (available - MULTI_FILE_PRIMARY_MARGIN_TOP).clamp(24, 84);
        let back_px = (available - MULTI_FILE_BACK_MARGIN_BOTTOM).clamp(20, 76);
        (primary_px, back_px)
    } else {
        let primary_px = available.clamp(24, 84);
        (primary_px, 76)
    }
}

fn build_file_icon_widget(ctx: &CardRenderContext<'_>, file_count: u32) -> gtk4::Box {
    let holder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    holder.set_hexpand(true);
    holder.set_vexpand(true);
    holder.set_halign(gtk4::Align::Center);
    holder.set_valign(gtk4::Align::Center);

    let is_multi_file = file_count > 1;
    let (primary_px, back_px) = file_icon_pixel_sizes(ctx.metrics, is_multi_file);
    let primary_icon = resolve_file_gtk_image(ctx, primary_px);
    if is_multi_file {
        // Multi-file stacked look matching Kotlin `MultiFileIcon`.
        let stack_overlay = gtk4::Overlay::new();
        let back_icon = resolve_file_gtk_image(ctx, back_px);
        back_icon.set_opacity(0.45);
        back_icon.set_margin_start(14);
        back_icon.set_margin_bottom(MULTI_FILE_BACK_MARGIN_BOTTOM);
        stack_overlay.set_child(Some(&back_icon));

        primary_icon.set_margin_end(8);
        primary_icon.set_margin_top(MULTI_FILE_PRIMARY_MARGIN_TOP);
        stack_overlay.add_overlay(&primary_icon);
        holder.append(&stack_overlay);
    } else {
        holder.append(&primary_icon);
    }
    holder
}

fn resolve_file_gtk_image(ctx: &CardRenderContext<'_>, pixel_size: i32) -> gtk4::Image {
    let is_dir = ctx.cached_file_meta.is_some_and(|m| m.is_dir);
    if is_dir {
        let img = icon_image(CrossPasteIcon::Folder, pixel_size);
        let pair = ctx.palette.paste_type_icons.for_kind(PasteKind::File);
        apply_inline_css(
            &img,
            &format!(
                "image {{ color: {}; }}",
                ArgbColor::from_u32(pair.color).to_css_rgba()
            ),
        );
        return img;
    }

    if let Some(path) = ctx.card.primary_file_path.as_deref() {
        let (mime, _) = gio::content_type_guess(Some(path), &[]);
        let gicon = gio::content_type_get_icon(&mime);
        let img = gtk4::Image::from_gicon(&gicon);
        img.set_pixel_size(pixel_size);
        return img;
    }

    let fallback = icon_image(CrossPasteIcon::Docs, pixel_size);
    let pair = ctx.palette.paste_type_icons.for_kind(PasteKind::File);
    apply_inline_css(
        &fallback,
        &format!(
            "image {{ color: {}; }}",
            ArgbColor::from_u32(pair.color).to_css_rgba()
        ),
    );
    fallback
}

// ============================================================================
// Shared Visual Helpers (BottomGradient, Checkerboard, SmartImage Canvas)
// ============================================================================

fn build_bottom_gradient(text: &str, background: ArgbColor) -> gtk4::Box {
    let gradient = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    gradient.set_halign(gtk4::Align::Fill);
    gradient.set_valign(gtk4::Align::End);
    gradient.set_hexpand(true);
    gradient.set_can_target(false);
    apply_inline_css(&gradient, &bottom_gradient_css(background));

    let label = gtk4::Label::new(Some(text));
    label.add_css_class("cp-bottom-gradient-label");
    label.set_halign(gtk4::Align::Center);
    label.set_valign(gtk4::Align::Center);
    label.set_hexpand(true);
    label.set_ellipsize(pango::EllipsizeMode::End);
    gradient.append(&label);
    gradient
}

/// 5px `#E2E2E2` / `#FFFFFF` checkerboard matching Kotlin `TransparentBackground`.
pub(crate) fn build_checkerboard_canvas() -> gtk4::DrawingArea {
    let area = gtk4::DrawingArea::new();
    area.set_hexpand(true);
    area.set_vexpand(true);
    area.set_draw_func(|_, cr, w, h| {
        draw_checkerboard_cairo(cr, w, h);
    });
    area
}

fn draw_checkerboard_cairo(cr: &gtk4::cairo::Context, width: i32, height: i32) {
    const CELL: i32 = 5;
    cr.set_source_rgb(1.0, 1.0, 1.0);
    let _ = cr.paint();

    cr.set_source_rgb(226.0 / 255.0, 226.0 / 255.0, 226.0 / 255.0);
    let mut y = 0;
    while y < height {
        let row_odd = (y / CELL) % 2;
        let mut x = row_odd * CELL;
        while x < width {
            cr.rectangle(f64::from(x), f64::from(y), f64::from(CELL), f64::from(CELL));
            x += CELL * 2;
        }
        y += CELL;
    }
    let _ = cr.fill();
}

/// Custom GTK4 snapshot-backed image view applying [`SmartImageDisplayStrategy`] (long screenshot
/// fill-width top, aspect crop, or aspect fit), optional 5px checkerboard transparent backdrop,
/// and pause-on-hide frame-by-frame GIF/WebP animation.
fn build_smart_image_canvas(
    cached: CachedCardImage,
    draw_checkerboard: bool,
    window_visible: Rc<Cell<bool>>,
) -> gtk4::DrawingArea {
    let area = gtk4::DrawingArea::new();
    area.set_hexpand(true);
    area.set_vexpand(true);

    let frame_idx = Rc::new(Cell::new(0usize));
    let cached_rc = Rc::new(cached);

    // Draw checkerboard + SmartImageDisplayStrategy-placed texture via GTK snapshot paintable or Cairo.
    // Note: DrawingArea gives us exact Cairo context; we render textures via GDK texture download
    // or a lightweight Picture inside an Overlay! Even better: use `gtk4::Fixed` / custom layout or
    // render directly via a small `gdk::Texture::download` cached ImageSurface for crisp GPU/CPU drawing.
    // Let's keep it zero-copy GPU-accelerated using `gtk4::Picture` for Fit/Crop OR Snapshot-backed
    // Cairo surface cache when `FillWidthTop`! Actually, rendering via Cairo ImageSurface for card-sized
    // (<= 340px) decoded frames is ~400 KB and instantaneous, and gives pixel-exact `SmartImageDisplayStrategy`
    // alignment (including `FillWidthTop` long screenshots + 5px checkerboard in one pass!).
    let surfaces: Rc<Vec<gtk4::cairo::ImageSurface>> = Rc::new(
        cached_rc
            .frames
            .iter()
            .filter_map(|(tex, _)| texture_to_cairo_surface(tex))
            .collect(),
    );

    {
        let surfaces_draw = surfaces.clone();
        let idx_draw = frame_idx.clone();
        let intrinsic_w = cached_rc.intrinsic_width as f32;
        let intrinsic_h = cached_rc.intrinsic_height as f32;
        area.set_draw_func(move |_, cr, width, height| {
            if draw_checkerboard {
                draw_checkerboard_cairo(cr, width, height);
            }
            let Some(surface) = surfaces_draw
                .get(idx_draw.get())
                .or_else(|| surfaces_draw.first())
            else {
                return;
            };
            let surf_w = surface.width() as f64;
            let surf_h = surface.height() as f64;
            if surf_w <= 0.0 || surf_h <= 0.0 || width <= 0 || height <= 0 {
                return;
            }
            let (dx, dy, dw, dh) = SmartImageDisplayStrategy::default().compute_draw_rect(
                if intrinsic_w > 0.0 {
                    intrinsic_w
                } else {
                    surf_w as f32
                },
                if intrinsic_h > 0.0 {
                    intrinsic_h
                } else {
                    surf_h as f32
                },
                width as f32,
                height as f32,
            );
            let _ = cr.save();
            cr.rectangle(0.0, 0.0, f64::from(width), f64::from(height));
            cr.clip();
            cr.translate(dx, dy);
            cr.scale(dw / surf_w, dh / surf_h);
            let _ = cr.set_source_surface(surface, 0.0, 0.0);
            let _ = cr.paint();
            let _ = cr.restore();
        });
    }

    // Pause-on-hide frame-by-frame animation timer for animated GIF/WebP (`frames.len() > 1`).
    if cached_rc.is_animated() && surfaces.len() > 1 {
        let weak_area = area.downgrade();
        let delays: Rc<Vec<std::time::Duration>> =
            Rc::new(cached_rc.frames.iter().map(|(_, d)| *d).collect());
        schedule_next_animation_frame(weak_area, frame_idx, delays, window_visible);
    }

    area
}

fn schedule_next_animation_frame(
    weak_area: glib::WeakRef<gtk4::DrawingArea>,
    frame_idx: Rc<Cell<usize>>,
    delays: Rc<Vec<std::time::Duration>>,
    window_visible: Rc<Cell<bool>>,
) {
    let current = frame_idx.get();
    let delay = delays
        .get(current)
        .copied()
        .unwrap_or(std::time::Duration::from_millis(100));
    glib::timeout_add_local_once(delay, move || {
        let Some(area) = weak_area.upgrade() else {
            return;
        };
        if window_visible.get() && area.is_mapped() {
            let next = (frame_idx.get() + 1) % delays.len().max(1);
            frame_idx.set(next);
            area.queue_draw();
        }
        schedule_next_animation_frame(weak_area, frame_idx, delays, window_visible);
    });
}

fn texture_to_cairo_surface(tex: &gdk::Texture) -> Option<gtk4::cairo::ImageSurface> {
    let w = tex.width();
    let h = tex.height();
    if w <= 0 || h <= 0 {
        return None;
    }
    let stride = gtk4::cairo::Format::ARgb32
        .stride_for_width(w as u32)
        .ok()? as usize;
    let mut argb32 = vec![0u8; stride * (h as usize)];
    // `gdk::Texture::download` writes native-endian premultiplied pixels matching `CAIRO_FORMAT_ARGB32` directly.
    tex.download(&mut argb32, stride);
    gtk4::cairo::ImageSurface::create_for_data(
        argb32,
        gtk4::cairo::Format::ARgb32,
        w,
        h,
        stride as i32,
    )
    .ok()
}

/// Replaces embedded NUL bytes with U+FFFD before passing strings to GLib/GTK C APIs,
/// preventing debug panics and C-string truncation while leaving stored clipboard payloads intact.
pub fn sanitize_for_gtk_label(text: &str) -> Cow<'_, str> {
    if text.contains('\0') {
        Cow::Owned(text.replace('\0', "\u{FFFD}"))
    } else {
        Cow::Borrowed(text)
    }
}

/// Helper invoked from the single-threaded Xvfb GTK4 test harness in `ui::tests`.
#[cfg(test)]
pub(super) fn assert_xvfb_source_icon_canvas_layout() {
    let metrics = SearchWindowMetrics::default();
    let stride = gtk4::cairo::Format::ARgb32
        .stride_for_width(88)
        .expect("stride") as usize;
    let data = vec![0xFFu8; stride * 76];
    let surface = gtk4::cairo::ImageSurface::create_for_data(
        data,
        gtk4::cairo::Format::ARgb32,
        88,
        76,
        stride as i32,
    )
    .expect("surface");

    let canvas = build_source_icon_canvas(surface, 88, 76, metrics);
    let expected_w = (60.0f64 * (88.0 / 76.0)).round() as i32;
    assert!(canvas.has_css_class("cp-card-source-icon"));
    assert_eq!(canvas.content_height(), metrics.card_title_height);
    assert_eq!(canvas.content_width(), expected_w);
    assert_eq!(canvas.margin_top(), 0);
    assert_eq!(canvas.margin_bottom(), 0);
    assert_eq!(canvas.margin_start(), 0);
    assert_eq!(canvas.margin_end(), 0);
    assert_eq!(canvas.halign(), gtk4::Align::End);
    assert_eq!(canvas.valign(), gtk4::Align::Fill);
    assert!(!canvas.can_target());

    // Measure inside a header box to verify GTK4 does not inflate height beyond `card_title_height`.
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    header.set_size_request(-1, metrics.card_title_height);
    header.set_vexpand(false);
    header.set_overflow(gtk4::Overflow::Hidden);
    header.append(&canvas);
    let (min_h, nat_h, _, _) = header.measure(gtk4::Orientation::Vertical, -1);
    assert_eq!(min_h, metrics.card_title_height);
    assert_eq!(nat_h, metrics.card_title_height);
    let (min_w, nat_w, _, _) = canvas.measure(gtk4::Orientation::Horizontal, -1);
    assert_eq!(min_w, expected_w);
    assert_eq!(nat_w, expected_w);
}

/// Validates under live Xvfb GTK4 that `CardDragPreviewPaintable` reports the shrunk intrinsic
/// size, snapshots non-empty content at the configured translucency, and remains unaffected when
/// `.cp-dragging` dims the source widget afterward.
#[cfg(test)]
pub(super) fn assert_xvfb_card_drag_preview_paintable() {
    let window = gtk4::Window::new();
    window.set_default_size(258, 258);

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("cp-paste-card-outer");
    card.set_size_request(258, 258);
    apply_inline_css(
        &card,
        ".cp-paste-card-outer { background-color: rgb(64, 128, 255); min-width: 258px; min-height: 258px; } \
         .cp-paste-card-outer.cp-dragging { opacity: 0.45; transform: scale(0.96); }",
    );
    window.set_child(Some(&card));
    window.present();

    let ctx = glib::MainContext::default();
    for _ in 0..40 {
        while ctx.iteration(false) {}
        if card.width() >= 258 && card.height() >= 258 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let card_w = card.width();
    let card_h = card.height();
    assert!(
        card_w > 0 && card_h > 0,
        "expected realized card dimensions, got {card_w}x{card_h}"
    );

    let (preview_w, preview_h) =
        compute_card_drag_preview_size(card_w, card_h).expect("preview size");
    assert!(preview_w < card_w && preview_h < card_h);

    let preview = build_card_drag_preview_paintable(
        card.upcast_ref::<gtk4::Widget>(),
        preview_w,
        preview_h,
        CARD_DRAG_PREVIEW_OPACITY,
    );
    assert_eq!(preview.intrinsic_width(), preview_w);
    assert_eq!(preview.intrinsic_height(), preview_h);
    assert_eq!(
        preview.flags(),
        gdk::PaintableFlags::CONTENTS | gdk::PaintableFlags::SIZE
    );

    // Dim the source card afterward and ensure our static preview keeps its 70% opacity.
    card.add_css_class("cp-dragging");
    while ctx.iteration(false) {}

    let snap = gtk4::Snapshot::new();
    preview.snapshot(&snap, f64::from(preview_w), f64::from(preview_h));
    let node = snap
        .to_node()
        .expect("drag preview should emit a non-empty render node");

    let renderer = gtk4::gsk::CairoRenderer::new();
    renderer
        .realize(None::<&gdk::Surface>)
        .expect("realize CairoRenderer");
    let bounds = gtk4::graphene::Rect::new(0.0, 0.0, preview_w as f32, preview_h as f32);
    let texture = renderer.render_texture(&node, Some(&bounds));
    assert_eq!(texture.width(), preview_w);
    assert_eq!(texture.height(), preview_h);

    let stride = (preview_w as usize) * 4;
    let mut pixels = vec![0u8; stride * (preview_h as usize)];
    texture.download(&mut pixels, stride);

    // Sample the center pixel: premultiplied BGRA8 should be non-transparent (~70% alpha ≈ 178).
    let cx = (preview_w as usize) / 2;
    let cy = (preview_h as usize) / 2;
    let offset = cy * stride + cx * 4;
    let alpha = pixels[offset + 3];
    let expected_alpha = (255.0 * CARD_DRAG_PREVIEW_OPACITY).round() as u8;
    assert!(
        alpha.abs_diff(expected_alpha) <= 4,
        "expected ~{expected_alpha} alpha for {CARD_DRAG_PREVIEW_OPACITY} translucent preview, got {alpha}"
    );
    // Blue channel in BGRA8 should be non-zero (from rgb(64, 128, 255)).
    assert!(
        pixels[offset] > 100,
        "expected non-empty rendered card pixels, got B={}",
        pixels[offset]
    );

    renderer.unrealize();
    window.close();
    while ctx.iteration(false) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_card_preview_lines_preserves_short_text_and_caps_many_paragraphs() {
        let short = "line1\nline2\nline3";
        assert_eq!(
            truncate_card_preview_lines(short, MAX_CARD_PREVIEW_PARAGRAPHS),
            short
        );

        let many: String = (1..=66)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let capped = truncate_card_preview_lines(&many, MAX_CARD_PREVIEW_PARAGRAPHS);
        assert!(capped.ends_with('…'));
        assert_eq!(capped.lines().count(), MAX_CARD_PREVIEW_PARAGRAPHS);
    }

    #[test]
    fn rich_text_doc_to_pango_caps_multi_break_html_and_long_runs() {
        let mut html = String::from("<pre>");
        for i in 1..=66 {
            html.push_str(&format!("<b>row {i}</b><br>"));
        }
        html.push_str("</pre>");
        let doc = parse_html_to_rich_text(&html);
        let (text, _attrs) = rich_text_doc_to_pango(&doc);
        assert!(text.ends_with('…'));
        assert!(
            text.lines().count() <= MAX_CARD_PREVIEW_PARAGRAPHS,
            "expected <= {MAX_CARD_PREVIEW_PARAGRAPHS} lines, got {}",
            text.lines().count()
        );

        let long_html = format!("<p>{}</p>", "汉".repeat(MAX_CARD_RICH_PREVIEW_CHARS + 100));
        let long_doc = parse_html_to_rich_text(&long_html);
        let (long_text, _) = rich_text_doc_to_pango(&long_doc);
        assert!(long_text.ends_with('…'));
        assert_eq!(long_text.chars().count(), MAX_CARD_RICH_PREVIEW_CHARS + 1);
    }

    #[test]
    fn file_icon_pixel_sizes_fit_within_card_budget_at_minimum_height() {
        let min_metrics = SearchWindowMetrics::from_height(250);
        let inner_card_budget = min_metrics.card_size - 2; // 1px top + 1px bottom inner card border

        let (single_px, _) = file_icon_pixel_sizes(min_metrics, false);
        assert!(
            min_metrics.card_title_height + single_px + FILE_BOTTOM_BAR_HEIGHT <= inner_card_budget,
            "single file card ({} + {} + {}) exceeds inner card budget {}",
            min_metrics.card_title_height,
            single_px,
            FILE_BOTTOM_BAR_HEIGHT,
            inner_card_budget
        );

        let (multi_primary, multi_back) = file_icon_pixel_sizes(min_metrics, true);
        let multi_slot_h = (multi_primary + MULTI_FILE_PRIMARY_MARGIN_TOP)
            .max(multi_back + MULTI_FILE_BACK_MARGIN_BOTTOM);
        assert!(
            min_metrics.card_title_height + multi_slot_h + FILE_BOTTOM_BAR_HEIGHT
                <= inner_card_budget,
            "multi-file card ({} + {} + {}) exceeds inner card budget {}",
            min_metrics.card_title_height,
            multi_slot_h,
            FILE_BOTTOM_BAR_HEIGHT,
            inner_card_budget
        );

        // At default (332) and max (420) heights, full 84/76 px icons are preserved.
        for h in [332, 420] {
            let m = SearchWindowMetrics::from_height(h);
            assert_eq!(file_icon_pixel_sizes(m, false).0, 84);
            assert_eq!(file_icon_pixel_sizes(m, true), (84, 76));
        }
    }

    #[test]
    fn source_icon_slot_fills_header_height_and_caps_wide_icons() {
        for height in [250u32, 332, 420] {
            let m = SearchWindowMetrics::from_height(height);
            // Standard cropped square icon (88x76, aspect ~1.158) fills full title height.
            let (slot_w, slot_h, display_w, display_h) = source_icon_slot_dimensions(88, 76, m);
            assert_eq!(slot_h, m.card_title_height);
            assert!((display_h - f64::from(m.card_title_height)).abs() < 1e-6);
            assert_eq!(slot_w, display_w.round() as i32);
            assert!(f64::from(slot_w) <= f64::from(m.card_size) * MAX_SIDE_ICON_WIDTH_RATIO + 1.0);

            // Wide panoramic icon (320x48) is capped at 45% of card_size and scaled down vertically.
            let (wide_w, wide_h, _, wide_display_h) = source_icon_slot_dimensions(320, 48, m);
            let max_w = (f64::from(m.card_size) * MAX_SIDE_ICON_WIDTH_RATIO).max(36.0);
            assert_eq!(wide_w, max_w.round() as i32);
            assert_eq!(wide_h, m.card_title_height);
            assert!(wide_display_h < f64::from(m.card_title_height));
        }
    }
}
