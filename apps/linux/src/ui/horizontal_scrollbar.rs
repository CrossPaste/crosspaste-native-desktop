//! Bottom-docked overlay horizontal scrollbar for the Linux Search Window card strip.
//!
//! Uses a standalone native `gtk4::Scrollbar` bound to `scrolled.hadjustment()` and styled to
//! match macOS `HorizontalStripScrollbar.swift`, Windows `HorizontalStripScrollbar.cs`, and
//! Kotlin `SidePasteboardContentView.kt` 1:1 (`6 px` thick thumb, `3 px` corner radius, `2 px`
//! bottom inset, `4 px` horizontal inset, `10 px` hit strip, `0.36` idle / `0.62` active alpha,
//! hidden at rest and auto-hiding `1000 ms` after inactivity).
//!
//! Using a real `gtk4::Scrollbar` instead of a bare `DrawingArea` preserves native GTK4
//! accessibility (`AccessibleRole::Scrollbar` + GTK 4.14 `GtkAccessibleRange` AT-SPI value
//! adjustment), native track-click / thumb-drag / RTL / horizontal scroll handling, while an
//! attached capture-phase scroll controller translates vertical mouse wheel events identically
//! to the card strip.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;

use gtk4::gdk;
use gtk4::glib;
use gtk4::glib::translate::ToGlibPtr;
use gtk4::prelude::*;

/// Idle scrollbar thumb opacity matching macOS `HorizontalStripScrollbar.swift` and Windows
/// `HorizontalStripScrollbar.cs`.
pub const IDLE_THUMB_ALPHA: f64 = 0.36;
/// Hovered / actively dragged scrollbar thumb opacity matching macOS and Windows.
pub const ACTIVE_THUMB_ALPHA: f64 = 0.62;
/// Inactivity auto-hide delay matching Kotlin `SidePasteboardContentView.kt` (`1000 ms`).
const AUTO_HIDE_DELAY_MS: u64 = 1_000;
/// Vertical mouse wheel -> horizontal scroll delta multiplier matching Kotlin & `card_strip.rs`.
pub const VERTICAL_WHEEL_SCROLL_STEP_PX: f64 = 50.0;

/// Geometry constants for the bottom-docked horizontal card-strip scrollbar, matching macOS
/// `HorizontalScrollbarMetrics` and Windows `HorizontalScrollbarMetrics`.
pub struct HorizontalScrollbarMetrics;

impl HorizontalScrollbarMetrics {
    pub const THICKNESS: i32 = 6;
    pub const CORNER_RADIUS: i32 = 3;
    pub const MIN_THUMB_WIDTH: i32 = 16;
    pub const HIT_AREA_HEIGHT: i32 = 10;
    pub const BOTTOM_INSET: i32 = 2;
    pub const HORIZONTAL_INSET: i32 = 4;

    /// Returns whether `content_width` meaningfully overflows `viewport_width`.
    pub fn is_scrollable(viewport_width: f64, content_width: f64) -> bool {
        viewport_width > 0.0 && content_width > 0.0 && (content_width - viewport_width) > 1.0
    }
}

const GDK_SCROLL_UNIT_WHEEL: libc::c_int = 0;
const GDK_SCROLL_UNIT_SURFACE: libc::c_int = 1;

type GdkScrollEventGetUnitFn = unsafe extern "C" fn(*const libc::c_void) -> libc::c_int;

/// Resolves GTK 4.8+'s `gdk_scroll_event_get_unit` at runtime so `apps/linux` keeps its
/// `gdk4` `v4_6` link baseline while still accurately distinguishing `GDK_SCROLL_UNIT_WHEEL`
/// (X11 XInput2 touchpads & high-res wheels) from `GDK_SCROLL_UNIT_SURFACE` (Wayland touchpads)
/// on GTK 4.8+.
fn resolve_gdk_scroll_event_get_unit() -> Option<GdkScrollEventGetUnitFn> {
    static SYMBOL: OnceLock<Option<GdkScrollEventGetUnitFn>> = OnceLock::new();
    *SYMBOL.get_or_init(|| unsafe {
        let ptr = libc::dlsym(libc::RTLD_DEFAULT, c"gdk_scroll_event_get_unit".as_ptr());
        if ptr.is_null() {
            None
        } else {
            Some(std::mem::transmute::<
                *mut libc::c_void,
                GdkScrollEventGetUnitFn,
            >(ptr))
        }
    })
}

#[cfg(test)]
pub(crate) fn has_runtime_scroll_unit_symbol() -> bool {
    resolve_gdk_scroll_event_get_unit().is_some()
}

fn scroll_event_unit(scroll: &gdk::ScrollEvent) -> Option<libc::c_int> {
    let get_unit = resolve_gdk_scroll_event_get_unit()?;
    let raw_ptr: *mut gdk::ffi::GdkScrollEvent = scroll.to_glib_none().0;
    // SAFETY: `raw_ptr` is a live `GdkScrollEvent*` (`GdkEvent*`) for the duration of this call,
    // and `get_unit` was resolved from `libgtk-4`'s `gdk_scroll_event_get_unit` symbol.
    Some(unsafe { get_unit(raw_ptr.cast()) })
}

/// Distinguishes wheel-unit scroll events from surface-pixel scroll events so X11 XInput2
/// `Smooth + WHEEL` events keep full wheel-step scaling while Wayland `Smooth + SURFACE` touchpad
/// pixel deltas are never amplified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDeltaKind {
    /// Wheel-notch units (`GDK_SCROLL_UNIT_WHEEL` or discrete `Up`/`Down`/`Left`/`Right` clicks).
    Wheel,
    /// Continuous surface-pixel displacement (`GDK_SCROLL_UNIT_SURFACE` or synthetic `scroll`
    /// signal without a backing `GdkEvent`).
    Surface,
}

fn classify_scroll_event_from_parts(
    direction: gdk::ScrollDirection,
    unit: Option<libc::c_int>,
) -> ScrollDeltaKind {
    match direction {
        gdk::ScrollDirection::Up
        | gdk::ScrollDirection::Down
        | gdk::ScrollDirection::Left
        | gdk::ScrollDirection::Right => ScrollDeltaKind::Wheel,
        gdk::ScrollDirection::Smooth => match unit {
            Some(GDK_SCROLL_UNIT_SURFACE) => ScrollDeltaKind::Surface,
            // `GDK_SCROLL_UNIT_WHEEL` on GTK 4.8+ (X11 XInput2 touchpads & high-res wheels) and
            // GTK < 4.8 fallback (`None`, before `GDK_SCROLL_UNIT_SURFACE` existed).
            Some(GDK_SCROLL_UNIT_WHEEL) | None => ScrollDeltaKind::Wheel,
            _ => ScrollDeltaKind::Surface,
        },
        _ => ScrollDeltaKind::Surface,
    }
}

fn classify_scroll_event(ctrl: &gtk4::EventControllerScroll) -> ScrollDeltaKind {
    let Some(event) = ctrl.current_event() else {
        return ScrollDeltaKind::Surface;
    };
    let Ok(scroll) = event.downcast::<gdk::ScrollEvent>() else {
        return ScrollDeltaKind::Surface;
    };
    classify_scroll_event_from_parts(scroll.direction(), scroll_event_unit(&scroll))
}

/// Computes the horizontal adjustment delta for a scroll event on the bottom overlay scrollbar:
///
/// - Wheel-unit vertical scroll (`Wheel`, `dy != 0`, `dx ≈ 0`): `dy * 50.0` (matching `card_strip.rs`).
/// - Wheel-unit horizontal scroll (`Wheel`, `dx != 0`): `dx * page_size^(2/3)` (matching GTK4's
///   `_gtk_scrolled_window_get_wheel_delta`).
/// - Surface-pixel input (`Surface`, e.g. Wayland touchpad or synthetic smooth scroll): applies
///   the delta directly in pixel units (`1.0x`) so small gestures never jump across multiple cards.
pub fn compute_scrollbar_scroll_delta(
    kind: ScrollDeltaKind,
    page_size: f64,
    dx: f64,
    dy: f64,
) -> Option<f64> {
    match kind {
        ScrollDeltaKind::Wheel => {
            if dy.abs() > 0.0 && dx.abs() < 0.01 {
                Some(dy * VERTICAL_WHEEL_SCROLL_STEP_PX)
            } else if dx.abs() > 0.0 {
                let step = page_size.max(1.0).powf(2.0 / 3.0);
                Some(dx * step)
            } else {
                None
            }
        }
        ScrollDeltaKind::Surface => {
            if dx.abs() > 0.0 {
                Some(dx)
            } else if dy.abs() > 0.0 {
                Some(dy)
            } else {
                None
            }
        }
    }
}

/// Translates scroll events on the standalone overlay scrollbar into `hadj` updates while
/// preserving separate scaling for discrete mouse wheel ticks vs. continuous touchpad input.
pub fn handle_scrollbar_scroll(
    ctrl: &gtk4::EventControllerScroll,
    hadj: &gtk4::Adjustment,
    dx: f64,
    dy: f64,
) -> glib::Propagation {
    let max_val = (hadj.upper() - hadj.page_size()).max(0.0);
    if max_val <= 0.0 {
        return glib::Propagation::Proceed;
    }
    let kind = classify_scroll_event(ctrl);
    let Some(delta) = compute_scrollbar_scroll_delta(kind, hadj.page_size(), dx, dy) else {
        return glib::Propagation::Proceed;
    };
    let next = (hadj.value() + delta).clamp(0.0, max_val);
    hadj.set_value(next);
    glib::Propagation::Stop
}

/// Translates a vertical-only mouse wheel event `(dx, dy)` into horizontal scroll on `hadj`,
/// leaving horizontal scroll / trackpad gestures (`dx != 0`) for GTK's native `ScrolledWindow`
/// handler.
pub fn handle_vertical_wheel_as_horizontal(
    hadj: &gtk4::Adjustment,
    dx: f64,
    dy: f64,
) -> glib::Propagation {
    if dy.abs() > 0.0 && dx.abs() < 0.01 {
        let max_val = (hadj.upper() - hadj.page_size()).max(0.0);
        let next = (hadj.value() + dy * VERTICAL_WHEEL_SCROLL_STEP_PX).clamp(0.0, max_val);
        hadj.set_value(next);
        glib::Propagation::Stop
    } else {
        glib::Propagation::Proceed
    }
}

/// Bottom-docked overlay horizontal scrollbar bound to a `gtk4::ScrolledWindow`'s `hadjustment`.
pub struct HorizontalStripScrollbar {
    pub widget: gtk4::Scrollbar,
    #[cfg(test)]
    pub(crate) scroll_ctrl: RefCell<Option<gtk4::EventControllerScroll>>,
    adjustment: gtk4::Adjustment,
    is_scrollable: Cell<bool>,
    last_content_offset_x: Cell<f64>,
    has_received_initial_metrics: Cell<bool>,
    is_visible: Cell<bool>,
    is_hovered: Cell<bool>,
    is_dragging: Cell<bool>,
    hide_timer: RefCell<Option<glib::SourceId>>,
}

impl HorizontalStripScrollbar {
    pub fn new(scrolled: &gtk4::ScrolledWindow) -> Rc<Self> {
        let adjustment = scrolled.hadjustment();
        let widget = gtk4::Scrollbar::new(gtk4::Orientation::Horizontal, Some(&adjustment));
        widget.add_css_class("cp-strip-scrollbar");
        widget.set_size_request(-1, HorizontalScrollbarMetrics::HIT_AREA_HEIGHT);
        widget.set_hexpand(true);
        widget.set_vexpand(false);
        widget.set_halign(gtk4::Align::Fill);
        widget.set_valign(gtk4::Align::End);
        widget.set_focusable(false);
        widget.set_focus_on_click(false);
        widget.set_visible(false);

        let bar = Rc::new(Self {
            widget: widget.clone(),
            #[cfg(test)]
            scroll_ctrl: RefCell::new(None),
            adjustment,
            is_scrollable: Cell::new(false),
            last_content_offset_x: Cell::new(0.0),
            has_received_initial_metrics: Cell::new(false),
            is_visible: Cell::new(false),
            is_hovered: Cell::new(false),
            is_dragging: Cell::new(false),
            hide_timer: RefCell::new(None),
        });

        bar.wire();
        bar.sync_from_adjustment(false);
        bar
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

        let had_initial = self.has_received_initial_metrics.get();
        let offset_changed =
            had_initial && (content_offset_x - self.last_content_offset_x.get()).abs() > 0.5;
        self.last_content_offset_x.set(content_offset_x);
        if !had_initial && viewport_width > 0.0 {
            self.has_received_initial_metrics.set(true);
        }

        let scrollable = HorizontalScrollbarMetrics::is_scrollable(viewport_width, content_width);
        self.is_scrollable.set(scrollable);

        if !scrollable {
            self.cancel_hide_timer();
            self.is_visible.set(false);
            self.is_dragging.set(false);
            self.widget.set_visible(false);
            self.update_visuals();
            return;
        }

        self.widget.set_visible(true);
        if offset_changed && reveal_if_offset_changed {
            self.reveal_temporarily();
        } else {
            self.update_visuals();
        }
    }

    fn wire(self: &Rc<Self>) {
        // Translate both vertical and horizontal wheel/trackpad scroll events on the bottom 10 px
        // overlay scrollbar strip into `hadjustment` updates so neither scroll axis is swallowed,
        // while keeping continuous touchpad deltas in pixel units rather than wheel-notch steps.
        {
            let hadj = self.adjustment.clone();
            let scroll_ctrl = gtk4::EventControllerScroll::new(
                gtk4::EventControllerScrollFlags::VERTICAL
                    | gtk4::EventControllerScrollFlags::HORIZONTAL,
            );
            scroll_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            scroll_ctrl
                .connect_scroll(move |ctrl, dx, dy| handle_scrollbar_scroll(ctrl, &hadj, dx, dy));
            #[cfg(test)]
            {
                *self.scroll_ctrl.borrow_mut() = Some(scroll_ctrl.clone());
            }
            self.widget.add_controller(scroll_ctrl);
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

        // Hover tracking on the 10 px bottom strip.
        {
            let motion = gtk4::EventControllerMotion::new();
            let weak_enter = Rc::downgrade(self);
            motion.connect_enter(move |_, _, _| {
                if let Some(bar) = weak_enter.upgrade() {
                    bar.is_hovered.set(true);
                    if !bar.is_scrollable.get() {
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
                    if !bar.is_scrollable.get() {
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

        // Observe primary press/drag lifecycle without claiming the gesture so `GtkScrollbar`
        // keeps its native track-click and thumb-drag behavior while preventing auto-hide
        // mid-drag.
        {
            let drag = gtk4::GestureDrag::new();
            drag.set_button(1);
            drag.set_propagation_phase(gtk4::PropagationPhase::Capture);
            {
                let weak = Rc::downgrade(self);
                drag.connect_drag_begin(move |_, _, _| {
                    if let Some(bar) = weak.upgrade()
                        && bar.is_scrollable.get()
                    {
                        bar.is_dragging.set(true);
                        bar.is_visible.set(true);
                        bar.cancel_hide_timer();
                        bar.update_visuals();
                    }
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
        if !self.is_hovered.get() && self.is_scrollable.get() {
            self.schedule_hide();
        }
        self.update_visuals();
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
        let show = self.is_scrollable.get()
            && (self.is_visible.get() || self.is_hovered.get() || self.is_dragging.get());
        if show {
            self.widget.add_css_class("cp-visible");
        } else {
            self.widget.remove_css_class("cp-visible");
        }
    }
}

impl Drop for HorizontalStripScrollbar {
    fn drop(&mut self) {
        self.cancel_hide_timer();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrollability_requires_meaningful_overflow() {
        assert!(!HorizontalScrollbarMetrics::is_scrollable(1200.0, 1000.0));
        assert!(!HorizontalScrollbarMetrics::is_scrollable(1200.0, 1200.5));
        assert!(!HorizontalScrollbarMetrics::is_scrollable(0.0, 4000.0));
        assert!(HorizontalScrollbarMetrics::is_scrollable(1200.0, 4000.0));
    }

    #[test]
    fn geometry_constants_match_macos_and_windows_parity() {
        assert_eq!(HorizontalScrollbarMetrics::THICKNESS, 6);
        assert_eq!(HorizontalScrollbarMetrics::CORNER_RADIUS, 3);
        assert_eq!(HorizontalScrollbarMetrics::MIN_THUMB_WIDTH, 16);
        assert_eq!(HorizontalScrollbarMetrics::HIT_AREA_HEIGHT, 10);
        assert_eq!(HorizontalScrollbarMetrics::BOTTOM_INSET, 2);
        assert_eq!(HorizontalScrollbarMetrics::HORIZONTAL_INSET, 4);
    }

    #[test]
    fn wheel_and_surface_scroll_units_map_correctly_for_x11_xi2_and_wayland() {
        // Discrete directions always classify as wheel units.
        for dir in [
            gdk::ScrollDirection::Up,
            gdk::ScrollDirection::Down,
            gdk::ScrollDirection::Left,
            gdk::ScrollDirection::Right,
        ] {
            assert_eq!(
                classify_scroll_event_from_parts(dir, Some(GDK_SCROLL_UNIT_SURFACE)),
                ScrollDeltaKind::Wheel
            );
        }

        // Smooth + WHEEL (X11 XInput2 touchpad / Wayland high-res wheel) and GTK < 4.8 fallback
        // (`None`) keep wheel-step scaling.
        assert_eq!(
            classify_scroll_event_from_parts(
                gdk::ScrollDirection::Smooth,
                Some(GDK_SCROLL_UNIT_WHEEL),
            ),
            ScrollDeltaKind::Wheel
        );
        assert_eq!(
            classify_scroll_event_from_parts(gdk::ScrollDirection::Smooth, None),
            ScrollDeltaKind::Wheel
        );

        // Smooth + SURFACE (Wayland touchpad pixels) stays 1:1 pixel scaling.
        assert_eq!(
            classify_scroll_event_from_parts(
                gdk::ScrollDirection::Smooth,
                Some(GDK_SCROLL_UNIT_SURFACE),
            ),
            ScrollDeltaKind::Surface
        );

        // Wheel vertical tick uses 50 px step; wheel horizontal tick uses page_size^(2/3).
        assert_eq!(
            compute_scrollbar_scroll_delta(ScrollDeltaKind::Wheel, 1280.0, 0.0, 1.0),
            Some(50.0)
        );
        let horiz_wheel = compute_scrollbar_scroll_delta(ScrollDeltaKind::Wheel, 1280.0, 1.0, 0.0)
            .expect("wheel horizontal delta");
        assert!((horiz_wheel - 1280.0_f64.powf(2.0 / 3.0)).abs() < 1e-6);

        // Surface pixel delta of 4 px stays 4 px (never 4 * 118 = 472 px).
        assert_eq!(
            compute_scrollbar_scroll_delta(ScrollDeltaKind::Surface, 1280.0, 4.0, 0.0),
            Some(4.0)
        );
        assert_eq!(
            compute_scrollbar_scroll_delta(ScrollDeltaKind::Surface, 1280.0, 0.0, 4.0),
            Some(4.0)
        );
        assert_eq!(
            compute_scrollbar_scroll_delta(ScrollDeltaKind::Surface, 1280.0, 0.0, 0.0),
            None
        );
    }
}
