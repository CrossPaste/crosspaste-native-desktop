//! Reusable Kotlin-parity Material 3 widget builders for the GTK4 Main Window.

use std::rc::Rc;

use crosspaste_ui_core::{
    DeviceConnectState, DevicePlatformKind, IconColorPair, ShortcutKeyViewModel,
};
use gtk4::pango;
use gtk4::prelude::*;

use crate::color::format_css_u32;
use crate::icons::CrossPasteIcon;
use crate::ui::icons::icon_image;
use crate::ui::paste_card::sanitize_for_gtk_label;

/// Attaches a tiny per-widget CSS snippet at application priority.
pub fn apply_inline_css(widget: &impl IsA<gtk4::Widget>, css: &str) {
    let provider = gtk4::CssProvider::new();
    provider.load_from_data(css);
    #[allow(deprecated)]
    widget
        .style_context()
        .add_provider(&provider, gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
}

/// Builds a Kotlin-parity `SectionHeader` row with optional right-aligned trailing widget.
pub fn section_header(title: &str, top_margin: i32, trailing: Option<&gtk4::Widget>) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.set_margin_top(top_margin);
    row.set_margin_bottom(4);
    row.set_margin_start(4);
    row.set_margin_end(4);
    row.set_valign(gtk4::Align::Center);

    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
    lbl.add_css_class("cp-section-header");
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    row.append(&lbl);

    if let Some(t) = trailing {
        row.append(t);
    }
    row
}

/// Builds a rounded `SettingSectionCard` containing rows separated by inset horizontal dividers.
pub fn setting_section_card(rows: Vec<gtk4::Widget>, divider_start_margin: i32) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("cp-setting-card");
    card.set_overflow(gtk4::Overflow::Hidden);

    for (idx, child) in rows.into_iter().enumerate() {
        if idx > 0 {
            let sep = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            sep.add_css_class("cp-row-divider");
            sep.set_margin_start(divider_start_margin);
            card.append(&sep);
        }
        card.append(&child);
    }
    card
}

/// Builds a rounded colored square badge around a shared `CrossPasteIcon` (`IconData` parity).
pub fn icon_badge(icon: CrossPasteIcon, colors: IconColorPair) -> gtk4::Box {
    let badge = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    badge.add_css_class("cp-icon-badge");
    badge.set_halign(gtk4::Align::Center);
    badge.set_valign(gtk4::Align::Center);
    badge.set_size_request(28, 28);

    let bg = format_css_u32(colors.bg_color);
    let fg = format_css_u32(colors.color);
    apply_inline_css(
        &badge,
        &format!("box.cp-icon-badge {{ background-color: {bg}; color: {fg}; }}"),
    );

    let img = icon_image(icon, 16);
    img.set_halign(gtk4::Align::Center);
    img.set_valign(gtk4::Align::Center);
    img.set_hexpand(true);
    img.set_vexpand(true);
    badge.append(&img);
    badge
}

/// Builds a standard `SettingListItem` row (clickable if `on_click` is `Some`).
pub fn setting_list_item(
    icon: Option<(CrossPasteIcon, IconColorPair)>,
    title: &str,
    subtitle: Option<&str>,
    trailing: Option<gtk4::Widget>,
    show_chevron: bool,
    on_click: Option<Box<dyn Fn()>>,
) -> gtk4::Widget {
    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    inner.set_valign(gtk4::Align::Center);

    if let Some((ic, col)) = icon {
        inner.append(&icon_badge(ic, col));
    }

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    text_col.set_hexpand(true);
    text_col.set_valign(gtk4::Align::Center);

    let title_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
    title_lbl.add_css_class("cp-row-title");
    title_lbl.set_xalign(0.0);
    title_lbl.set_ellipsize(pango::EllipsizeMode::End);
    text_col.append(&title_lbl);

    if let Some(sub) = subtitle
        && !sub.is_empty()
    {
        let sub_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(sub)));
        sub_lbl.add_css_class("cp-row-subtitle");
        sub_lbl.set_xalign(0.0);
        sub_lbl.set_wrap(true);
        sub_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        text_col.append(&sub_lbl);
    }

    inner.append(&text_col);

    if let Some(t) = trailing {
        t.set_valign(gtk4::Align::Center);
        inner.append(&t);
    }

    if show_chevron {
        let chev = icon_image(CrossPasteIcon::ChevronRight, 16);
        chev.add_css_class("cp-muted");
        inner.append(&chev);
    }

    if let Some(cb) = on_click {
        let btn = gtk4::Button::new();
        btn.add_css_class("cp-setting-row");
        btn.set_child(Some(&inner));
        btn.connect_clicked(move |_| cb());
        btn.upcast()
    } else {
        inner.add_css_class("cp-setting-row");
        inner.upcast()
    }
}

/// Builds a Kotlin-parity `SettingListSwitchItem`.
pub fn setting_switch_item(
    icon: Option<(CrossPasteIcon, IconColorPair)>,
    title: &str,
    subtitle: Option<&str>,
    checked: bool,
    sensitive: bool,
    on_toggle: Box<dyn Fn(bool)>,
) -> gtk4::Widget {
    let sw = gtk4::Switch::new();
    sw.set_active(checked);
    sw.set_sensitive(sensitive);
    sw.set_valign(gtk4::Align::Center);
    sw.connect_state_set(move |_, state| {
        on_toggle(state);
        gtk4::glib::Propagation::Proceed
    });

    setting_list_item(icon, title, subtitle, Some(sw.upcast()), false, None)
}

/// Builds a horizontal segmented pill control matching Kotlin `SegmentedControlSettingsRow`.
pub fn segmented_control(
    labels: &[String],
    selected_index: usize,
    on_select: std::rc::Rc<dyn Fn(usize)>,
) -> gtk4::Box {
    let container = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    container.add_css_class("cp-segmented");
    container.set_valign(gtk4::Align::Center);

    for (idx, label) in labels.iter().enumerate() {
        let btn = gtk4::Button::with_label(&sanitize_for_gtk_label(label));
        btn.add_css_class("cp-segmented-item");
        if idx == selected_index {
            btn.add_css_class("cp-active");
        }
        let cb = on_select.clone();
        btn.connect_clicked(move |_| cb(idx));
        container.append(&btn);
    }
    container
}

/// Builds a row of shortcut keycap pills (or an `unassigned` muted label when empty).
pub fn keycap_row(keys: &[ShortcutKeyViewModel], unassigned_label: &str) -> gtk4::Box {
    keycap_row_with_error(keys, unassigned_label, false)
}

/// Builds a row of shortcut keycap pills, tinting keycaps in error colors when `is_error` is true
/// (e.g. X11 `GrabKey` registration conflict).
pub fn keycap_row_with_error(
    keys: &[ShortcutKeyViewModel],
    unassigned_label: &str,
    is_error: bool,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    row.set_valign(gtk4::Align::Center);

    if keys.is_empty() {
        let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(unassigned_label)));
        lbl.add_css_class("cp-muted");
        row.append(&lbl);
    } else {
        for key in keys {
            let cap = gtk4::Label::new(Some(&sanitize_for_gtk_label(&key.label)));
            cap.add_css_class("cp-keycap");
            if is_error {
                cap.add_css_class("cp-keycap-error");
            }
            row.append(&cap);
        }
    }
    row
}

/// Commits an editable text `Entry` both on `Enter` (`activate`) and when focus leaves,
/// skipping duplicate commits when the text has not changed since the last committed value.
pub fn wire_entry_commit_on_activate_and_blur(
    entry: &gtk4::Entry,
    initial_text: &str,
    on_commit: Box<dyn Fn(String)>,
) {
    let last_committed = Rc::new(std::cell::RefCell::new(initial_text.trim().to_owned()));
    let on_commit = Rc::new(on_commit);

    let commit_if_changed = {
        let last = last_committed.clone();
        let cb = on_commit.clone();
        Rc::new(move |entry: &gtk4::Entry, force: bool| {
            let text = entry.text().trim().to_owned();
            if !force && *last.borrow() == text {
                return;
            }
            *last.borrow_mut() = text.clone();
            cb(text);
        })
    };

    {
        let commit = commit_if_changed.clone();
        entry.connect_activate(move |e| commit(e, true));
    }
    {
        let commit = commit_if_changed;
        let entry_weak = entry.downgrade();
        let focus = gtk4::EventControllerFocus::new();
        focus.connect_leave(move |_| {
            if let Some(e) = entry_weak.upgrade() {
                commit(&e, false);
            }
        });
        entry.add_controller(focus);
    }
}

/// Maps `DevicePlatformKind` to its bundled `CrossPasteIcon`.
pub const fn platform_icon(kind: DevicePlatformKind) -> CrossPasteIcon {
    match kind {
        DevicePlatformKind::Windows => CrossPasteIcon::DeviceWindows,
        DevicePlatformKind::Macos => CrossPasteIcon::DeviceMacos,
        DevicePlatformKind::Linux => CrossPasteIcon::DeviceLinux,
        DevicePlatformKind::Iphone => CrossPasteIcon::DeviceIphone,
        DevicePlatformKind::IphoneDuo => CrossPasteIcon::DeviceIphoneDuo,
        DevicePlatformKind::Ipad => CrossPasteIcon::DeviceIpad,
        DevicePlatformKind::Android => CrossPasteIcon::DeviceAndroid,
        DevicePlatformKind::Harmony => CrossPasteIcon::DeviceHarmony,
        DevicePlatformKind::ChromeExtension => CrossPasteIcon::ChromeExtension,
        DevicePlatformKind::Unknown => CrossPasteIcon::DesktopWindows,
    }
}

/// Returns `(status_i18n_key, css_class)` for a paired device's connection state & sync flags.
pub fn device_status_badge(
    state: DeviceConnectState,
    allow_send: bool,
    allow_receive: bool,
) -> (&'static str, &'static str) {
    match state {
        DeviceConnectState::Connected => match (allow_send, allow_receive) {
            (true, true) => ("sync_status_synced", "cp-status-success"),
            (true, false) => ("sync_status_outgoing_only", "cp-status-info"),
            (false, true) => ("sync_status_incoming_only", "cp-status-info"),
            (false, false) => ("sync_status_paused", "cp-status-neutral"),
        },
        DeviceConnectState::Connecting => ("sync_status_connecting", "cp-status-info"),
        DeviceConnectState::Disconnected => ("sync_status_disconnected", "cp-status-neutral"),
        DeviceConnectState::Unmatched => ("sync_status_unmatched", "cp-status-error"),
        DeviceConnectState::Unverified => ("sync_status_unverified", "cp-status-warn"),
        DeviceConnectState::Incompatible => ("sync_status_incompatible", "cp-status-error"),
    }
}

/// Builds a small semantic pill badge.
pub fn status_pill(text: &str, style_class: &str) -> gtk4::Label {
    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(text)));
    lbl.add_css_class("cp-status-pill");
    lbl.add_css_class(style_class);
    lbl.set_valign(gtk4::Align::Center);
    lbl
}

/// Builds a clean modal confirmation dialog parented to `transient_for`.
pub fn show_confirm_dialog(
    parent: &gtk4::Window,
    title: &str,
    body: &str,
    cancel_label: &str,
    confirm_label: &str,
    destructive: bool,
    on_confirm: Box<dyn FnOnce()>,
) {
    let dialog = gtk4::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(title)
        .default_width(360)
        .resizable(false)
        .build();
    dialog.add_css_class("cp-main-window");

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    root.set_margin_top(18);
    root.set_margin_bottom(18);
    root.set_margin_start(18);
    root.set_margin_end(18);

    let title_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
    title_lbl.add_css_class("cp-row-title");
    title_lbl.set_xalign(0.0);
    root.append(&title_lbl);

    let body_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(body)));
    body_lbl.add_css_class("cp-row-subtitle");
    body_lbl.set_xalign(0.0);
    body_lbl.set_wrap(true);
    body_lbl.set_max_width_chars(46);
    root.append(&body_lbl);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    btn_row.set_halign(gtk4::Align::End);
    btn_row.set_margin_top(6);

    let cancel_btn = gtk4::Button::with_label(cancel_label);
    cancel_btn.add_css_class("cp-tonal-btn");
    let dlg_cancel = dialog.clone();
    cancel_btn.connect_clicked(move |_| dlg_cancel.close());

    let confirm_btn = gtk4::Button::with_label(confirm_label);
    confirm_btn.add_css_class(if destructive {
        "cp-destructive-btn"
    } else {
        "cp-primary-btn"
    });
    let cb_cell = std::cell::RefCell::new(Some(on_confirm));
    let dlg_ok = dialog.clone();
    confirm_btn.connect_clicked(move |_| {
        dlg_ok.close();
        if let Some(cb) = cb_cell.borrow_mut().take() {
            cb();
        }
    });

    btn_row.append(&cancel_btn);
    btn_row.append(&confirm_btn);
    root.append(&btn_row);

    dialog.set_child(Some(&root));
    dialog.present();
}

thread_local! {
    static ACTIVE_NATIVE_FILE_CHOOSERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Returns `true` while any native folder/file chooser opened from the Main Window is active.
pub fn has_active_native_file_chooser() -> bool {
    ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.get() > 0)
}

/// Opens a GTK 4.8-compatible native folder chooser dialog.
#[allow(deprecated)]
pub fn open_folder_chooser(
    parent: &gtk4::Window,
    title: &str,
    confirm_label: &str,
    cancel_label: &str,
    on_selected: Box<dyn FnOnce(String)>,
) {
    let chooser = gtk4::FileChooserNative::new(
        Some(title),
        Some(parent),
        gtk4::FileChooserAction::SelectFolder,
        Some(confirm_label),
        Some(cancel_label),
    );
    ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.set(c.get().saturating_add(1)));
    let released = std::cell::Cell::new(false);
    let cb_cell = std::cell::RefCell::new(Some(on_selected));
    let keep_alive = std::cell::RefCell::new(Some(chooser.clone()));
    chooser.connect_response(move |dlg, resp| {
        if !released.replace(true) {
            ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.set(c.get().saturating_sub(1)));
        }
        if resp == gtk4::ResponseType::Accept
            && let Some(file) = dlg.file()
            && let Some(path) = file.path()
            && let Some(cb) = cb_cell.borrow_mut().take()
        {
            cb(path.to_string_lossy().into_owned());
        }
        dlg.destroy();
        keep_alive.borrow_mut().take();
    });
    chooser.show();
}

/// Opens a GTK 4.8-compatible native file chooser dialog with optional extension filter.
#[allow(deprecated)]
pub fn open_file_chooser(
    parent: &gtk4::Window,
    title: &str,
    confirm_label: &str,
    cancel_label: &str,
    pattern: Option<(&str, &str)>,
    on_selected: Box<dyn FnOnce(String)>,
) {
    open_file_chooser_in_dir(
        parent,
        title,
        confirm_label,
        cancel_label,
        pattern,
        None,
        on_selected,
    );
}

/// Opens a GTK 4.8-compatible native file chooser dialog with optional extension filter and
/// initial directory (e.g. `/usr/share/applications` for `.desktop` app pickers).
#[allow(deprecated)]
pub fn open_file_chooser_in_dir(
    parent: &gtk4::Window,
    title: &str,
    confirm_label: &str,
    cancel_label: &str,
    pattern: Option<(&str, &str)>,
    initial_dir: Option<&std::path::Path>,
    on_selected: Box<dyn FnOnce(String)>,
) {
    let chooser = gtk4::FileChooserNative::new(
        Some(title),
        Some(parent),
        gtk4::FileChooserAction::Open,
        Some(confirm_label),
        Some(cancel_label),
    );
    if let Some(dir) = initial_dir
        && dir.is_dir()
    {
        let _ = chooser.set_current_folder(Some(&gtk4::gio::File::for_path(dir)));
    }
    if let Some((filter_name, glob)) = pattern {
        let filter = gtk4::FileFilter::new();
        filter.set_name(Some(filter_name));
        filter.add_pattern(glob);
        chooser.add_filter(&filter);
    }
    ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.set(c.get().saturating_add(1)));
    let released = std::cell::Cell::new(false);
    let cb_cell = std::cell::RefCell::new(Some(on_selected));
    let keep_alive = std::cell::RefCell::new(Some(chooser.clone()));
    chooser.connect_response(move |dlg, resp| {
        if !released.replace(true) {
            ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.set(c.get().saturating_sub(1)));
        }
        if resp == gtk4::ResponseType::Accept
            && let Some(file) = dlg.file()
            && let Some(path) = file.path()
            && let Some(cb) = cb_cell.borrow_mut().take()
        {
            cb(path.to_string_lossy().into_owned());
        }
        dlg.destroy();
        keep_alive.borrow_mut().take();
    });
    chooser.show();
}
