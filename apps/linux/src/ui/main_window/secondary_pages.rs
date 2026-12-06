//! Shortcuts, Extensions (Proxy, MCP, OCR, CLI Tool, Plugins), Import/Export,
//! Notification Center, ChangeLog, About, and Share pages for the GTK4 Main Window.

use std::cell::RefCell;
use std::rc::Rc;

use crosspaste_ui_core::{
    CliSymlinkState, ExportRequest, ImportResult, NotificationMessageType, PasteKind,
    PluginEnableApproval, PluginItemViewModel, SettingsPatch, ShortcutAction, ShortcutKeyViewModel,
    current_platform_key_catalog, normalize_proxy_type,
};
use gtk4::gdk;
use gtk4::pango;
use gtk4::prelude::*;

use crate::color::format_css_u32;
use crate::icons::CrossPasteIcon;
use crate::main_window_model::{
    ChangelogInlineSegment, CrossPasteWebUrl, MainWindowRoute, McpExtensionConfig,
    ProxySettingsHelper, SHORTCUT_PASTE_ACTIONS, SHORTCUT_QUICK_ACTIONS, SHORTCUT_WINDOW_ACTIONS,
    SharePlatform, capture_shortcut_keys, is_valid_shortcut_combination, parse_changelog_inline,
    select_changelog_entries,
};
use crate::session::DisplayServer;
use crate::ui::animated_logo::build_animated_crosspaste_logo;
use crate::ui::icons::icon_image;
use crate::ui::main_window::MainWindowController;
use crate::ui::main_window::widgets::{
    DIVIDER_INSET_NORMAL, SettingRowOptions, apply_inline_css, keycap_row, keycap_row_with_error,
    open_file_chooser, open_folder_chooser, row_divider, section_header, setting_list_item,
    setting_list_item_with_options, setting_section_card, setting_switch_item, show_confirm_dialog,
    status_pill, wire_entry_commit_on_activate_and_blur,
};
use crate::ui::paste_card::sanitize_for_gtk_label;

// ============================================================================
// Shortcuts Page
// ============================================================================

pub fn build_shortcuts_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let snapshot = ctrl.shortcuts.borrow().clone();
    let conflicts = ctrl.hotkey_conflicts.borrow().clone();
    let is_wayland = ctrl.display_server == DisplayServer::Wayland;
    let wayland_state = ctrl.wayland_shortcuts.borrow().clone();
    let unassigned = ctrl.translate("unassigned");

    if is_wayland {
        let info_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        info_box.add_css_class("cp-alert-card-warn");
        let text = if wayland_state.portal_active {
            if wayland_state.supports_configure {
                "Global shortcuts on Wayland are managed by your desktop compositor (GlobalShortcuts portal). The bindings below show what the compositor currently assigns; the Paste chord remains editable in-app."
            } else {
                "Global shortcuts on Wayland are managed by your desktop compositor (GlobalShortcuts portal). Configure them in your desktop system settings; the Paste chord remains editable in-app."
            }
        } else {
            "This Wayland compositor does not expose the GlobalShortcuts portal. Configure global shortcuts in your desktop system settings or open CrossPaste from the tray/launcher; the Paste chord remains editable in-app."
        };
        let lbl = gtk4::Label::new(Some(text));
        lbl.set_wrap(true);
        lbl.set_xalign(0.0);
        info_box.append(&lbl);

        if wayland_state.portal_active && wayland_state.supports_configure {
            let cfg_btn = gtk4::Button::with_label("Configure System Shortcuts");
            cfg_btn.add_css_class("cp-tonal-btn");
            cfg_btn.set_halign(gtk4::Align::Start);
            let on_cfg = ctrl.callbacks.on_configure_wayland_shortcuts.clone();
            cfg_btn.connect_clicked(move |_| {
                let _ = on_cfg();
            });
            info_box.append(&cfg_btn);
        }
        if let Some(ref err_msg) = wayland_state.configure_error {
            let err_lbl = gtk4::Label::new(Some(err_msg));
            err_lbl.add_css_class("cp-error-text");
            err_lbl.set_wrap(true);
            err_lbl.set_xalign(0.0);
            info_box.append(&err_lbl);
        }
        root.append(&info_box);
    } else if !conflicts.is_empty() {
        let warn_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        warn_box.add_css_class("cp-alert-card-warn");
        let warn_lbl = gtk4::Label::new(Some(
            "One or more X11 global shortcuts could not be registered because another application or window manager already grabbed them.",
        ));
        warn_lbl.set_wrap(true);
        warn_lbl.set_xalign(0.0);
        warn_box.append(&warn_lbl);
        root.append(&warn_box);
    }

    let build_group = |actions: &[ShortcutAction]| -> gtk4::Box {
        let mut rows = Vec::with_capacity(actions.len());
        for &action in actions {
            if is_wayland && action != ShortcutAction::Paste {
                let trailing_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                trailing_box.set_valign(gtk4::Align::Center);
                let bound_text = if wayland_state.portal_active {
                    wayland_state
                        .bindings
                        .get(&action)
                        .map(String::as_str)
                        .filter(|s| !s.trim().is_empty())
                } else {
                    None
                };
                if let Some(trigger_desc) = bound_text {
                    let cap = gtk4::Label::new(Some(trigger_desc));
                    cap.add_css_class("cp-keycap");
                    trailing_box.append(&cap);
                } else {
                    let lbl = gtk4::Label::new(Some(&unassigned));
                    lbl.add_css_class("cp-muted");
                    trailing_box.append(&lbl);
                }
                let on_click: Option<Box<dyn Fn()>> =
                    if wayland_state.portal_active && wayland_state.supports_configure {
                        let on_cfg = ctrl.callbacks.on_configure_wayland_shortcuts.clone();
                        Some(Box::new(move || {
                            let _ = on_cfg();
                        }))
                    } else {
                        None
                    };
                rows.push(setting_list_item(
                    None,
                    &ctrl.translate(action.as_key()),
                    None,
                    Some(trailing_box.upcast()),
                    false,
                    on_click,
                ));
                continue;
            }

            let keys = snapshot
                .bindings
                .iter()
                .find(|b| b.action == action)
                .map(|b| b.keys.clone())
                .unwrap_or_default();
            let has_conflict = !is_wayland && conflicts.contains(&action);
            let trailing_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            trailing_box.set_valign(gtk4::Align::Center);
            if has_conflict {
                let badge = status_pill(&ctrl.translate("unavailable"), "cp-status-error");
                badge.set_tooltip_text(Some(
                    "Shortcut registration conflict: already grabbed by the window manager or another X11 application.",
                ));
                trailing_box.append(&badge);
            }
            trailing_box.append(&keycap_row_with_error(&keys, &unassigned, has_conflict));
            let c = ctrl.clone();
            let subtitle = has_conflict.then_some("Conflict with window manager or another app");
            rows.push(setting_list_item(
                None,
                &ctrl.translate(action.as_key()),
                subtitle,
                Some(trailing_box.upcast()),
                false,
                Some(Box::new(move || {
                    show_set_shortcut_dialog(&c, action, keys.clone())
                })),
            ));
        }
        setting_section_card(rows, 14)
    };

    root.append(&section_header(&ctrl.translate("paste_action"), 4, None));
    root.append(&build_group(&SHORTCUT_PASTE_ACTIONS));

    root.append(&section_header(&ctrl.translate("toggle_window"), 12, None));
    root.append(&build_group(&SHORTCUT_WINDOW_ACTIONS));

    root.append(&section_header(&ctrl.translate("quick_action"), 12, None));
    root.append(&build_group(&SHORTCUT_QUICK_ACTIONS));

    root.upcast()
}

fn show_set_shortcut_dialog(
    ctrl: &Rc<MainWindowController>,
    action: ShortcutAction,
    initial_keys: Vec<ShortcutKeyViewModel>,
) {
    // Pause X11 global hotkey grabs while the capture modal is open so already-assigned chords
    // reach GTK and trigger our duplicate-binding check instead of firing their global action.
    (ctrl.callbacks.on_set_hotkeys_paused)(true);
    let resumed = Rc::new(std::cell::Cell::new(false));
    let on_pause = ctrl.callbacks.on_set_hotkeys_paused.clone();
    let resume_once = {
        let resumed = resumed.clone();
        Rc::new(move || {
            if !resumed.replace(true) {
                on_pause(false);
            }
        })
    };

    let dialog = gtk4::Window::builder()
        .transient_for(&ctrl.window)
        .modal(true)
        .title(ctrl.translate("shortcut_setting_title"))
        .default_width(360)
        .resizable(false)
        .build();
    dialog.add_css_class("cp-main-window");
    {
        let r = resume_once.clone();
        dialog.connect_close_request(move |_| {
            r();
            gtk4::glib::Propagation::Proceed
        });
    }
    {
        let r = resume_once;
        dialog.connect_destroy(move |_| {
            r();
        });
    }

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    root.set_margin_top(18);
    root.set_margin_bottom(18);
    root.set_margin_start(18);
    root.set_margin_end(18);

    let title = gtk4::Label::new(Some(&ctrl.translate(action.as_key())));
    title.add_css_class("cp-row-title");
    title.set_xalign(0.0);
    root.append(&title);

    let desc = gtk4::Label::new(Some(&ctrl.translate("shortcut_setting_desc")));
    desc.add_css_class("cp-row-subtitle");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    root.append(&desc);

    let captured = Rc::new(RefCell::new(initial_keys));
    let preview_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    preview_box.add_css_class("cp-mono-box");
    preview_box.set_halign(gtk4::Align::Fill);
    preview_box.set_size_request(-1, 44);

    let err_lbl = gtk4::Label::new(None);
    err_lbl.add_css_class("cp-row-subtitle");
    err_lbl.add_css_class("cp-error-text");
    err_lbl.set_xalign(0.0);
    err_lbl.set_wrap(true);
    err_lbl.set_visible(false);

    let waiting_txt = ctrl.translate("press_shortcut_keys");
    let invalid_txt = ctrl.translate("shortcut_invalid_combination");

    let refresh_preview = {
        let pv = preview_box.clone();
        let cap = captured.clone();
        let wait = waiting_txt.clone();
        Rc::new(move || {
            while let Some(child) = pv.first_child() {
                pv.remove(&child);
            }
            let keys = cap.borrow();
            let row = keycap_row(&keys, &wait);
            row.set_halign(gtk4::Align::Center);
            row.set_hexpand(true);
            pv.append(&row);
        })
    };
    refresh_preview();

    root.append(&preview_box);
    root.append(&err_lbl);

    // Key capture controller on the modal window
    let catalog = ctrl
        .lifecycle
        .active_host()
        .map(|h| h.shortcut_key_catalog())
        .unwrap_or_else(current_platform_key_catalog);
    let key_ctrl = gtk4::EventControllerKey::new();
    {
        let cap = captured.clone();
        let refresh = refresh_preview.clone();
        let err = err_lbl.clone();
        let dlg_esc = dialog.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            if key == gdk::Key::Escape && mods.is_empty() {
                dlg_esc.close();
                return gtk4::glib::Propagation::Stop;
            }
            let next = capture_shortcut_keys(key, mods, &catalog);
            if !next.is_empty() {
                *cap.borrow_mut() = next;
                err.set_visible(false);
                refresh();
            }
            gtk4::glib::Propagation::Stop
        });
    }
    dialog.add_controller(key_ctrl);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let clear_btn = gtk4::Button::with_label(&ctrl.translate("clear_now"));
    clear_btn.add_css_class("cp-text-btn");
    {
        let cap = captured.clone();
        let refresh = refresh_preview.clone();
        let err = err_lbl.clone();
        clear_btn.connect_clicked(move |_| {
            cap.borrow_mut().clear();
            err.set_visible(false);
            refresh();
        });
    }
    btn_row.append(&clear_btn);

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    btn_row.append(&spacer);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-tonal-btn");
    let dlg_c = dialog.clone();
    cancel_btn.connect_clicked(move |_| dlg_c.close());
    btn_row.append(&cancel_btn);

    let confirm_btn = gtk4::Button::with_label(&ctrl.translate("confirm"));
    confirm_btn.add_css_class("cp-primary-btn");
    {
        let c = ctrl.clone();
        let cap = captured.clone();
        let err = err_lbl.clone();
        let dlg_ok = dialog.clone();
        confirm_btn.connect_clicked(move |_| {
            let keys = cap.borrow().clone();
            if !is_valid_shortcut_combination(&keys) {
                err.set_text(&invalid_txt);
                err.set_visible(true);
                return;
            }
            dlg_ok.close();
            c.spawn_update_shortcut(action, keys);
        });
    }
    btn_row.append(&confirm_btn);

    root.append(&btn_row);
    dialog.set_child(Some(&root));
    dialog.present();
}

// ============================================================================
// Extension Overview (Proxy + MCP / OCR / CLI / Plugins)
// ============================================================================

fn build_proxy_radio_row(label: &str, selected: bool) -> (gtk4::Button, gtk4::Box) {
    let ring = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    ring.add_css_class("cp-proxy-radio-ring");
    if selected {
        ring.add_css_class("cp-selected");
    }
    ring.set_hexpand(false);
    ring.set_vexpand(false);
    ring.set_halign(gtk4::Align::Center);
    ring.set_valign(gtk4::Align::Center);

    let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    dot.add_css_class("cp-proxy-radio-dot");
    dot.set_hexpand(true);
    dot.set_vexpand(true);
    dot.set_halign(gtk4::Align::Center);
    dot.set_valign(gtk4::Align::Center);
    ring.append(&dot);

    let text = gtk4::Label::new(Some(&sanitize_for_gtk_label(label)));
    text.add_css_class("cp-proxy-radio-label");
    text.set_xalign(0.0);
    text.set_hexpand(true);
    text.set_valign(gtk4::Align::Center);

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row.set_hexpand(true);
    row.set_valign(gtk4::Align::Center);
    row.append(&ring);
    row.append(&text);

    let btn = gtk4::Button::new();
    btn.add_css_class("cp-proxy-radio-row");
    btn.set_hexpand(true);
    btn.set_child(Some(&row));

    (btn, ring)
}

fn build_proxy_labeled_entry(
    label: &str,
    placeholder: &str,
    initial_text: &str,
    width_chars: i32,
    fixed_width: Option<i32>,
) -> (gtk4::Box, gtk4::Entry) {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    if let Some(w) = fixed_width {
        col.set_size_request(w, -1);
        col.set_hexpand(false);
    } else {
        col.set_hexpand(true);
    }

    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(label)));
    lbl.add_css_class("cp-dialog-field-label");
    lbl.set_xalign(0.0);
    col.append(&lbl);

    let entry = gtk4::Entry::new();
    entry.add_css_class("cp-dialog-entry");
    entry.add_css_class("cp-mono");
    entry.set_placeholder_text(Some(placeholder));
    entry.set_text(initial_text);
    entry.set_width_chars(width_chars);
    if fixed_width.is_some() {
        entry.set_max_width_chars(width_chars);
        entry.set_hexpand(false);
    } else {
        entry.set_hexpand(true);
    }
    col.append(&entry);

    (col, entry)
}

pub fn build_extension_overview_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let settings = ctrl.settings.borrow().clone();

    // Collapsible Proxy section card (`ProxySection.kt` / macOS `ProxySectionCard` / Windows `BuildProxySectionCard`)
    if let Some(s) = settings {
        let expanded = ctrl.proxy_expanded.get();

        let proxy_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        proxy_card.add_css_class("cp-setting-card");
        proxy_card.add_css_class("cp-proxy-card");
        proxy_card.set_overflow(gtk4::Overflow::Hidden);

        let chevron = icon_image(CrossPasteIcon::ExpandMore, 20);
        chevron.add_css_class("cp-muted");
        chevron.add_css_class("cp-proxy-chevron");
        if expanded {
            chevron.add_css_class("cp-expanded");
        }

        let revealer = gtk4::Revealer::new();
        revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
        revealer.set_transition_duration(0);
        revealer.set_reveal_child(expanded);
        revealer.set_transition_duration(200);

        let header_row = {
            let c = ctrl.clone();
            let rev = revealer.clone();
            let chev = chevron.clone();
            setting_list_item(
                Some((CrossPasteIcon::DeviceHub, palette.icon_colors.cyan)),
                &ctrl.translate("proxy"),
                Some(&ctrl.translate("proxy_extension_network_requests")),
                Some(chevron.upcast()),
                false,
                Some(Box::new(move || {
                    let next = !c.proxy_expanded.get();
                    c.proxy_expanded.set(next);
                    rev.set_reveal_child(next);
                    if next {
                        chev.add_css_class("cp-expanded");
                    } else {
                        chev.remove_css_class("cp-expanded");
                    }
                })),
            )
        };
        proxy_card.append(&header_row);

        let expanded_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        expanded_box.set_margin_start(16);
        expanded_box.set_margin_end(16);
        expanded_box.set_margin_bottom(16);

        expanded_box.append(&row_divider(0));

        let manual_ref = Rc::new(std::cell::Cell::new(s.use_manual_proxy));
        let proto_ref = Rc::new(RefCell::new(normalize_proxy_type(&s.proxy_type).to_owned()));

        let manual_fields = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        manual_fields.set_margin_start(8);
        manual_fields.set_visible(s.use_manual_proxy);

        // Mode radio rows (`No proxy` / `Manual proxy`)
        let radio_stack = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let (no_proxy_btn, no_proxy_ring) =
            build_proxy_radio_row(&ctrl.translate("no_proxy"), !s.use_manual_proxy);
        let (manual_btn, manual_ring) = build_proxy_radio_row(
            &ctrl.translate("manual_proxy_configuration"),
            s.use_manual_proxy,
        );

        {
            let mf = manual_fields.clone();
            let mref = manual_ref.clone();
            let n_ring = no_proxy_ring.clone();
            let m_ring = manual_ring.clone();
            let c = ctrl.clone();
            no_proxy_btn.connect_clicked(move |_| {
                mref.set(false);
                n_ring.add_css_class("cp-selected");
                m_ring.remove_css_class("cp-selected");
                mf.set_visible(false);
                c.update_settings_patch(SettingsPatch {
                    use_manual_proxy: Some(false),
                    ..Default::default()
                });
            });
        }
        {
            let mf = manual_fields.clone();
            let mref = manual_ref.clone();
            let n_ring = no_proxy_ring.clone();
            let m_ring = manual_ring.clone();
            manual_btn.connect_clicked(move |_| {
                if !mref.get() {
                    mref.set(true);
                    n_ring.remove_css_class("cp-selected");
                    m_ring.add_css_class("cp-selected");
                    mf.set_visible(true);
                }
            });
        }

        radio_stack.append(&no_proxy_btn);
        radio_stack.append(&manual_btn);
        expanded_box.append(&radio_stack);

        // Protocol AnimatedSegmentedControl (`HTTP` | `SOCKS`)
        let proto_track = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        proto_track.add_css_class("cp-animated-segmented");
        proto_track.set_halign(gtk4::Align::Start);
        proto_track.set_hexpand(false);

        let is_socks = proto_ref.borrow().eq_ignore_ascii_case("SOCKS");
        let http_btn = gtk4::Button::with_label("HTTP");
        http_btn.add_css_class("cp-animated-segmented-item");
        if !is_socks {
            http_btn.add_css_class("cp-active");
        }
        let socks_btn = gtk4::Button::with_label("SOCKS");
        socks_btn.add_css_class("cp-animated-segmented-item");
        if is_socks {
            socks_btn.add_css_class("cp-active");
        }
        {
            let pref = proto_ref.clone();
            let sb = socks_btn.downgrade();
            http_btn.connect_clicked(move |btn| {
                *pref.borrow_mut() = "HTTP".to_owned();
                btn.add_css_class("cp-active");
                if let Some(sb) = sb.upgrade() {
                    sb.remove_css_class("cp-active");
                }
            });
        }
        {
            let pref = proto_ref.clone();
            let hb = http_btn.downgrade();
            socks_btn.connect_clicked(move |btn| {
                *pref.borrow_mut() = "SOCKS".to_owned();
                btn.add_css_class("cp-active");
                if let Some(hb) = hb.upgrade() {
                    hb.remove_css_class("cp-active");
                }
            });
        }
        proto_track.append(&http_btn);
        proto_track.append(&socks_btn);
        manual_fields.append(&proto_track);

        // Host & Port labeled inputs (2:1 / Host flexible + Port 110px)
        let hp_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let (host_col, host_entry) =
            build_proxy_labeled_entry("Host", "127.0.0.1", &s.proxy_host, 10, None);
        let (port_col, port_entry) =
            build_proxy_labeled_entry("Port", "7890", &s.proxy_port, 6, Some(110));
        hp_row.append(&host_col);
        hp_row.append(&port_col);
        manual_fields.append(&hp_row);

        // Full-width pill primary save button
        let save_action: Rc<dyn Fn()> = {
            let c = ctrl.clone();
            let he = host_entry.downgrade();
            let pe = port_entry.downgrade();
            let pref = proto_ref.clone();
            Rc::new(move || {
                let (Some(he), Some(pe)) = (he.upgrade(), pe.upgrade()) else {
                    return;
                };
                let Some((host, port)) =
                    ProxySettingsHelper::validate_manual_proxy(&he.text(), &pe.text())
                else {
                    c.show_toast(
                        &c.translate("add_device_check_address"),
                        None,
                        NotificationMessageType::Error,
                        3_000,
                    );
                    return;
                };
                let proto = normalize_proxy_type(&pref.borrow()).to_owned();
                c.update_settings_patch(SettingsPatch {
                    use_manual_proxy: Some(true),
                    proxy_type: Some(proto.clone()),
                    proxy_host: Some(host.clone()),
                    proxy_port: Some(port.clone()),
                    ..Default::default()
                });
                c.show_toast(
                    &c.translate("save_proxy_settings"),
                    Some(&format!("{proto} {host}:{port}")),
                    NotificationMessageType::Success,
                    2_500,
                );
            })
        };

        {
            let save = save_action.clone();
            host_entry.connect_activate(move |_| save());
        }
        {
            let save = save_action.clone();
            port_entry.connect_activate(move |_| save());
        }

        let save_btn = gtk4::Button::with_label(&ctrl.translate("save_proxy_settings"));
        save_btn.add_css_class("cp-proxy-save-btn");
        save_btn.set_hexpand(true);
        save_btn.set_halign(gtk4::Align::Fill);
        {
            let save = save_action.clone();
            save_btn.connect_clicked(move |_| save());
        }
        manual_fields.append(&save_btn);

        expanded_box.append(&manual_fields);
        revealer.set_child(Some(&expanded_box));
        proxy_card.append(&revealer);

        root.append(&proxy_card);
    }

    // Extension entries card (MCP, OCR, Command line, Plugins)
    root.append(&section_header(&ctrl.translate("extension"), 16, None));
    let c_mcp = ctrl.clone();
    let c_ocr = ctrl.clone();
    let c_cli = ctrl.clone();
    let c_plg = ctrl.clone();
    let ext_rows = vec![
        setting_list_item(
            Some((CrossPasteIcon::Code, palette.icon_colors.indigo)),
            &ctrl.translate("mcp_settings"),
            Some(&ctrl.translate("mcp_settings_desc")),
            None,
            true,
            Some(Box::new(move || {
                c_mcp.navigate(MainWindowRoute::McpSettings, None)
            })),
        ),
        setting_list_item(
            Some((CrossPasteIcon::DocumentScanner, palette.icon_colors.violet)),
            &ctrl.translate("ocr_settings"),
            Some(&ctrl.translate("language_module_settings")),
            None,
            true,
            Some(Box::new(move || {
                c_ocr.navigate(MainWindowRoute::OcrSettings, None)
            })),
        ),
        setting_list_item(
            Some((CrossPasteIcon::Terminal, palette.icon_colors.green)),
            &ctrl.translate("command_line"),
            Some(&ctrl.translate("install_cli_tool_desc")),
            None,
            true,
            Some(Box::new(move || {
                c_cli.navigate(MainWindowRoute::CliTool, None)
            })),
        ),
        setting_list_item(
            Some((CrossPasteIcon::Extension, palette.icon_colors.purple)),
            &ctrl.translate("plugins"),
            Some(&ctrl.translate("plugins_desc")),
            None,
            true,
            Some(Box::new(move || {
                c_plg.navigate(MainWindowRoute::Plugins, None)
            })),
        ),
    ];
    root.append(&setting_section_card(ext_rows, DIVIDER_INSET_NORMAL));

    root.upcast()
}

pub fn build_mcp_settings_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let palette = ctrl.palette.get();
    let Some(settings) = ctrl.settings.borrow().clone() else {
        return root.upcast();
    };
    let port = McpExtensionConfig::resolve_port(settings.mcp_server_port);

    let port_entry = gtk4::Entry::new();
    port_entry.set_width_chars(7);
    let initial_mcp_port = port.to_string();
    port_entry.set_text(&initial_mcp_port);
    {
        let c = ctrl.clone();
        wire_entry_commit_on_activate_and_blur(
            &port_entry,
            &initial_mcp_port,
            Box::new(move |text| {
                if let Some(valid_port) = McpExtensionConfig::parse_valid_port(&text) {
                    c.update_settings_patch(SettingsPatch {
                        mcp_server_port: Some(valid_port),
                        ..Default::default()
                    });
                } else {
                    c.show_toast(
                        &c.translate("mcp_server_update_failed"),
                        None,
                        NotificationMessageType::Warning,
                        3_000,
                    );
                }
            }),
        );
    }

    let c_en = ctrl.clone();
    let rows = vec![
        setting_switch_item(
            Some((CrossPasteIcon::Code, palette.icon_colors.indigo)),
            &ctrl.translate("mcp_server"),
            Some(&McpExtensionConfig::endpoint_url(port)),
            settings.enable_mcp_server,
            true,
            Box::new(move |v| {
                c_en.update_settings_patch(SettingsPatch {
                    enable_mcp_server: Some(v),
                    ..Default::default()
                });
            }),
        ),
        setting_list_item(
            None,
            &ctrl.translate("mcp_server_port"),
            None,
            Some(port_entry.upcast()),
            false,
            None,
        ),
    ];
    root.append(&setting_section_card(rows, 50));

    // Claude Code CLI command box
    let cmd_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    cmd_card.add_css_class("cp-setting-card");
    let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    inner.set_margin_top(14);
    inner.set_margin_bottom(14);
    inner.set_margin_start(14);
    inner.set_margin_end(14);

    let hint = gtk4::Label::new(Some(&ctrl.translate("mcp_claude_config_hint")));
    hint.add_css_class("cp-row-subtitle");
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    inner.append(&hint);

    let claude_cmd = McpExtensionConfig::claude_command(port);
    let cmd_lbl = gtk4::Label::new(Some(&claude_cmd));
    cmd_lbl.add_css_class("cp-mono-box");
    cmd_lbl.set_xalign(0.0);
    cmd_lbl.set_wrap(true);
    cmd_lbl.set_selectable(true);
    inner.append(&cmd_lbl);

    let copy_btn = gtk4::Button::with_label(&ctrl.translate("mcp_copy_config"));
    copy_btn.add_css_class("cp-primary-btn");
    copy_btn.set_halign(gtk4::Align::End);
    {
        let c = ctrl.clone();
        let cmd_c = claude_cmd.clone();
        copy_btn.connect_clicked(move |_| {
            c.copy_text_to_clipboard(&cmd_c);
        });
    }
    inner.append(&copy_btn);
    cmd_card.append(&inner);
    root.append(&cmd_card);

    root.upcast()
}

pub fn build_ocr_settings_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    use crate::ocr::{KNOWN_OCR_LANGUAGES, join_ocr_languages, split_ocr_languages};

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let palette = ctrl.palette.get();
    let current_lang = ctrl
        .settings
        .borrow()
        .as_ref()
        .map(|s| s.ocr_language.clone())
        .unwrap_or_default();
    let active_langs = split_ocr_languages(&current_lang);
    let ocr_env = ctrl.ocr_env.borrow().clone();

    // 1. Local Tesseract engine probe card + refresh button
    let refresh_btn = gtk4::Button::new();
    refresh_btn.add_css_class("cp-main-icon-btn");
    refresh_btn.set_child(Some(&icon_image(CrossPasteIcon::Refresh, 16)));
    refresh_btn.set_tooltip_text(Some(&ctrl.translate("refresh")));
    {
        let c = ctrl.clone();
        refresh_btn.connect_clicked(move |_| c.spawn_probe_ocr());
    }

    let (engine_title, engine_sub, status_badge) = match ocr_env.as_ref() {
        None => (
            "Tesseract OCR".to_owned(),
            Some("Checking system installation…".to_owned()),
            status_pill("...", "cp-status-info"),
        ),
        Some(env) if env.is_available() => {
            let ver = env
                .version_line
                .clone()
                .unwrap_or_else(|| "tesseract".to_owned());
            let sub = format!("{ver} ({} packs)", env.installed_languages.len());
            (
                "Tesseract OCR".to_owned(),
                Some(sub),
                status_pill(&ctrl.translate("available"), "cp-status-success"),
            )
        }
        Some(_) => (
            "Tesseract OCR".to_owned(),
            Some("Install `tesseract-ocr` and language packs via your package manager".to_owned()),
            status_pill(&ctrl.translate("unavailable"), "cp-status-error"),
        ),
    };

    let trailing_engine = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    trailing_engine.set_valign(gtk4::Align::Center);
    trailing_engine.append(&status_badge);
    trailing_engine.append(&refresh_btn);

    let lang_entry = gtk4::Entry::new();
    lang_entry.set_width_chars(14);
    lang_entry.set_placeholder_text(Some("eng+chi_sim"));
    lang_entry.set_text(&current_lang);
    {
        let c = ctrl.clone();
        wire_entry_commit_on_activate_and_blur(
            &lang_entry,
            &current_lang,
            Box::new(move |text| {
                let normalized = join_ocr_languages(&split_ocr_languages(&text));
                c.update_settings_patch(SettingsPatch {
                    ocr_language: Some(normalized),
                    ..Default::default()
                });
                c.show_toast(
                    &c.translate("save_successful"),
                    None,
                    NotificationMessageType::Success,
                    2_500,
                );
            }),
        );
    }

    let header_rows = vec![
        setting_list_item(
            Some((CrossPasteIcon::DocumentScanner, palette.icon_colors.violet)),
            &engine_title,
            engine_sub.as_deref(),
            Some(trailing_engine.upcast()),
            false,
            None,
        ),
        setting_list_item(
            Some((CrossPasteIcon::Language, palette.icon_colors.blue)),
            &ctrl.translate("ocr_recognition_language"),
            Some(&ctrl.translate("language_module_settings")),
            Some(lang_entry.upcast()),
            false,
            None,
        ),
    ];
    root.append(&setting_section_card(header_rows, 50));

    if active_langs.is_empty() {
        let warn = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        warn.add_css_class("cp-alert-card-warn");
        let wlbl = gtk4::Label::new(Some(&ctrl.translate("ocr_no_language_loaded")));
        wlbl.set_wrap(true);
        wlbl.set_xalign(0.0);
        warn.append(&wlbl);
        root.append(&warn);
    }

    // 2. Toggleable language list for the 10 Kotlin-supported Tesseract language packs
    root.append(&section_header(
        &ctrl.translate("ocr_available_languages"),
        8,
        None,
    ));
    let mut lang_rows = Vec::with_capacity(KNOWN_OCR_LANGUAGES.len());
    for lang in KNOWN_OCR_LANGUAGES {
        let installed = ocr_env
            .as_ref()
            .is_some_and(|env| env.has_language(lang.tess_code));
        let enabled = active_langs.iter().any(|code| code == lang.tess_code);
        let subtitle = if installed {
            format!("{} · {}", lang.tess_code, ctrl.translate("available"))
        } else {
            format!("{} · {}", lang.tess_code, ctrl.translate("unavailable"))
        };
        if installed || enabled {
            let c = ctrl.clone();
            let code = lang.tess_code.to_owned();
            lang_rows.push(setting_switch_item(
                None,
                lang.display_name,
                Some(&subtitle),
                enabled,
                true,
                Box::new(move |checked| {
                    let current = c
                        .settings
                        .borrow()
                        .as_ref()
                        .map(|s| s.ocr_language.clone())
                        .unwrap_or_default();
                    let mut list = split_ocr_languages(&current);
                    if checked {
                        if !list.iter().any(|x| x == &code) {
                            list.push(code.clone());
                        }
                    } else {
                        list.retain(|x| x != &code);
                    }
                    c.update_settings_patch(SettingsPatch {
                        ocr_language: Some(join_ocr_languages(&list)),
                        ..Default::default()
                    });
                }),
            ));
        } else {
            let pill = status_pill(lang.tess_code, "cp-status-neutral");
            lang_rows.push(setting_list_item(
                None,
                lang.display_name,
                Some(&subtitle),
                Some(pill.upcast()),
                false,
                None,
            ));
        }
    }
    root.append(&setting_section_card(lang_rows, 44));

    let notice = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    notice.add_css_class("cp-alert-card-info");
    let lbl = gtk4::Label::new(Some(&ctrl.translate("ocr_language_module_order_notice")));
    lbl.set_wrap(true);
    lbl.set_xalign(0.0);
    notice.append(&lbl);
    root.append(&notice);

    root.upcast()
}

pub fn build_cli_tool_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let palette = ctrl.palette.get();

    let Some(status) = ctrl.cli_status.borrow().clone() else {
        let sp = gtk4::Spinner::new();
        sp.start();
        sp.set_margin_top(32);
        sp.set_halign(gtk4::Align::Center);
        root.append(&sp);
        return root.upcast();
    };

    let (badge_text, badge_css, detail_desc) = match status.state {
        CliSymlinkState::Installed => (
            ctrl.translate("cli_tool_installed"),
            "cp-status-success",
            None,
        ),
        CliSymlinkState::ExternallyManaged => (
            ctrl.translate("available"),
            "cp-status-info",
            Some(ctrl.translate("cli_tool_external_desc")),
        ),
        CliSymlinkState::NotInstalled => (
            ctrl.translate("unavailable"),
            "cp-status-warn",
            Some(ctrl.translate("install_cli_tool_desc")),
        ),
        CliSymlinkState::NeedsRepair => (
            ctrl.translate("repair"),
            "cp-status-warn",
            Some(ctrl.translate("install_cli_tool_desc")),
        ),
        CliSymlinkState::Conflict => (
            ctrl.translate("unavailable"),
            "cp-status-error",
            Some(ctrl.translate("cli_tool_conflict_desc")),
        ),
        CliSymlinkState::Translocated => (
            ctrl.translate("unavailable"),
            "cp-status-warn",
            Some(ctrl.translate("cli_tool_translocated_desc")),
        ),
        CliSymlinkState::BinaryMissing => (
            ctrl.translate("cli_binary_missing"),
            "cp-status-error",
            Some(ctrl.translate("cli_binary_missing_desc")),
        ),
        CliSymlinkState::Probing => (ctrl.translate("refresh"), "cp-status-neutral", None),
    };

    let mut rows = vec![setting_list_item(
        Some((CrossPasteIcon::Terminal, palette.icon_colors.green)),
        &status.command_name,
        detail_desc.as_deref(),
        Some(status_pill(&badge_text, badge_css).upcast()),
        false,
        None,
    )];

    if let Some(bin) = &status.binary_path {
        rows.push(setting_list_item(
            None,
            &ctrl.translate("executable_path"),
            Some(bin),
            None,
            false,
            None,
        ));
    }
    root.append(&setting_section_card(rows, 14));

    if matches!(
        status.state,
        CliSymlinkState::NotInstalled | CliSymlinkState::NeedsRepair
    ) {
        let btn_label = if ctrl.cli_installing.get() {
            ctrl.translate("installing")
        } else if status.state == CliSymlinkState::NeedsRepair {
            ctrl.translate("repair")
        } else {
            ctrl.translate("install")
        };
        let install_btn = gtk4::Button::with_label(&btn_label);
        install_btn.add_css_class("cp-primary-btn");
        install_btn.set_sensitive(!ctrl.cli_installing.get());
        install_btn.set_halign(gtk4::Align::End);
        let c = ctrl.clone();
        install_btn.connect_clicked(move |_| c.spawn_install_cli_tool());
        root.append(&install_btn);
    }

    if !status.shells.is_empty() {
        root.append(&section_header(
            &ctrl.translate("shell_availability"),
            12,
            None,
        ));
        let mut sh_rows = Vec::new();
        for sh in status.shells {
            let pill = if sh.available {
                status_pill(&ctrl.translate("available"), "cp-status-success")
            } else {
                status_pill(&ctrl.translate("unavailable"), "cp-status-neutral")
            };
            sh_rows.push(setting_list_item(
                None,
                &sh.shell,
                sh.resolved_path.as_deref(),
                Some(pill.upcast()),
                false,
                None,
            ));
        }
        root.append(&setting_section_card(sh_rows, 14));
    }

    root.upcast()
}

pub fn build_plugins_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let palette = ctrl.palette.get();
    let snapshot = ctrl.plugins.borrow().clone();

    let dir_path = snapshot
        .as_ref()
        .map(|s| s.plugins_directory.clone())
        .or_else(|| {
            ctrl.lifecycle
                .active_host()
                .and_then(|h| h.plugins_directory().ok())
        })
        .unwrap_or_default();

    // Plugin folder + Reload controls
    let open_btn = gtk4::Button::with_label(&ctrl.translate("open"));
    open_btn.add_css_class("cp-tonal-btn");
    {
        let open_ext = ctrl.callbacks.on_open_external.clone();
        let dir_c = dir_path.clone();
        open_btn.connect_clicked(move |_| {
            if !dir_c.is_empty() {
                open_ext(&dir_c);
            }
        });
    }

    let reload_btn = gtk4::Button::with_label(&ctrl.translate("refresh"));
    reload_btn.add_css_class("cp-tonal-btn");
    {
        let c = ctrl.clone();
        reload_btn.connect_clicked(move |_| c.spawn_reload_plugins());
    }

    let hdr_rows = vec![
        setting_list_item(
            Some((CrossPasteIcon::Folder, palette.icon_colors.amber)),
            &ctrl.translate("plugin_directory"),
            Some(&dir_path),
            Some(open_btn.upcast()),
            false,
            None,
        ),
        setting_list_item(
            Some((CrossPasteIcon::Refresh, palette.icon_colors.blue)),
            &ctrl.translate("plugin_reload"),
            Some(&ctrl.translate("plugin_reload_desc")),
            Some(reload_btn.upcast()),
            false,
            None,
        ),
    ];
    root.append(&setting_section_card(hdr_rows, 50));

    // Installed plugins list
    root.append(&section_header(
        &ctrl.translate("installed_plugins"),
        12,
        None,
    ));
    let plugins = snapshot.map(|s| s.plugins).unwrap_or_default();
    if plugins.is_empty() {
        let lbl = gtk4::Label::new(Some(&ctrl.translate("no_plugins_found")));
        lbl.add_css_class("cp-muted");
        lbl.set_wrap(true);
        lbl.set_xalign(0.0);
        lbl.set_margin_start(6);
        root.append(&lbl);
    } else {
        let mut rows = Vec::new();
        for plugin in plugins {
            rows.push(build_plugin_row(ctrl, plugin));
        }
        root.append(&setting_section_card(rows, 50));
    }

    root.upcast()
}

fn build_plugin_row(ctrl: &Rc<MainWindowController>, plugin: PluginItemViewModel) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("cp-setting-row");
    row.set_valign(gtk4::Align::Center);

    row.append(&crate::ui::main_window::widgets::icon_badge(
        CrossPasteIcon::Extension,
        palette.icon_colors.purple,
    ));

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_hexpand(true);

    let title = gtk4::Label::new(Some(&sanitize_for_gtk_label(&plugin.display_name)));
    title.add_css_class("cp-row-title");
    title.set_xalign(0.0);
    title.set_ellipsize(pango::EllipsizeMode::End);
    col.append(&title);

    let sub = gtk4::Label::new(Some(&sanitize_for_gtk_label(&plugin.status_text)));
    sub.add_css_class("cp-row-subtitle");
    if plugin.has_error_status {
        sub.add_css_class("cp-error-text");
    }
    sub.set_xalign(0.0);
    sub.set_wrap(true);
    col.append(&sub);
    row.append(&col);

    let sw = gtk4::Switch::new();
    sw.set_active(plugin.enabled);
    sw.set_sensitive(plugin.toggleable && plugin.id.is_some());
    sw.set_valign(gtk4::Align::Center);
    {
        let c = ctrl.clone();
        let plg = plugin.clone();
        sw.connect_state_set(move |switch, next_state| {
            let Some(pid) = plg.id.clone() else {
                return gtk4::glib::Propagation::Stop;
            };
            if !next_state {
                c.spawn_set_plugin_enabled(pid, false, None);
                return gtk4::glib::Propagation::Proceed;
            }
            // Enabling a plugin requires explicit user consent matching Kotlin `PluginsContentView.kt`.
            switch.set_active(false);
            show_enable_plugin_consent_dialog(&c, &plg);
            gtk4::glib::Propagation::Stop
        });
    }
    row.append(&sw);
    row.upcast()
}

fn show_enable_plugin_consent_dialog(
    ctrl: &Rc<MainWindowController>,
    plugin: &PluginItemViewModel,
) {
    let Some(plugin_id) = plugin.id.clone() else {
        return;
    };
    let title = ctrl.translate_arg("enable_plugin_title", "name", &plugin.display_name);
    let hosts_line = if plugin.hosts.is_empty() {
        ctrl.translate("plugin_no_declared_hosts")
    } else {
        ctrl.translate_arg("plugin_declared_hosts", "hosts", &plugin.hosts.join(", "))
    };
    let body = format!(
        "{}\n\n{}",
        ctrl.translate("enable_plugin_warning"),
        hosts_line
    );
    let approval = PluginEnableApproval {
        id: plugin_id.clone(),
        version: plugin.version.clone().unwrap_or_default(),
        paste_types: plugin.paste_types.clone(),
        hosts: plugin.hosts.clone(),
    };
    let c = ctrl.clone();
    show_confirm_dialog(
        &ctrl.window,
        &title,
        &body,
        &ctrl.translate("cancel"),
        &ctrl.translate("enable"),
        false,
        Box::new(move || {
            c.spawn_set_plugin_enabled(plugin_id, true, Some(approval));
        }),
    );
}

// ============================================================================
// Import / Export Pages
// ============================================================================

pub fn build_import_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    let palette = ctrl.palette.get();
    let running = ctrl.import_running.get();

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    card.add_css_class("cp-setting-card");
    card.set_margin_top(6);

    let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    inner.set_margin_top(18);
    inner.set_margin_bottom(18);
    inner.set_margin_start(16);
    inner.set_margin_end(16);
    inner.set_halign(gtk4::Align::Center);

    inner.append(&crate::ui::main_window::widgets::icon_badge(
        CrossPasteIcon::Download,
        palette.icon_colors.blue,
    ));

    let hint = gtk4::Label::new(Some(&ctrl.translate("import_file_hint")));
    hint.add_css_class("cp-row-title");
    hint.set_wrap(true);
    hint.set_justify(gtk4::Justification::Center);
    inner.append(&hint);

    let merge_note = gtk4::Label::new(Some(&ctrl.translate("import_data_merge_notice")));
    merge_note.add_css_class("cp-row-subtitle");
    merge_note.set_wrap(true);
    merge_note.set_justify(gtk4::Justification::Center);
    inner.append(&merge_note);

    let pick_btn = gtk4::Button::with_label(&ctrl.translate("select_import_file"));
    pick_btn.add_css_class("cp-primary-btn");
    pick_btn.set_sensitive(!running);
    {
        let c = ctrl.clone();
        pick_btn.connect_clicked(move |_| {
            let c2 = c.clone();
            open_file_chooser(
                &c.window,
                &c.translate("select_import_file"),
                &c.translate("confirm"),
                &c.translate("cancel"),
                Some(("CrossPaste Archive (*.data)", "*.data")),
                Box::new(move |path| c2.spawn_import_pastes(path)),
            );
        });
    }
    inner.append(&pick_btn);

    if running {
        let pct = (ctrl.import_progress.get() * 100.0).round() as i32;
        let bar = gtk4::ProgressBar::new();
        bar.set_fraction(f64::from(ctrl.import_progress.get().clamp(0.0, 1.0)));
        bar.set_show_text(true);
        bar.set_text(Some(&ctrl.translate_arg(
            "importing_progress",
            "percent",
            &pct.to_string(),
        )));
        bar.set_size_request(280, -1);
        inner.append(&bar);
    }

    card.append(&inner);
    root.append(&card);

    if let Some(outcome) = ctrl.last_import_result.borrow().clone() {
        let (css, text) = match outcome {
            ImportResult::Completed {
                success_count: _,
                total_count: 0,
            } => ("cp-alert-card-info", ctrl.translate("nothing_to_import")),
            ImportResult::Completed {
                success_count,
                total_count,
            } if success_count == total_count => (
                "cp-alert-card-success",
                ctrl.translate_arg("import_result_all", "count", &success_count.to_string()),
            ),
            ImportResult::Completed {
                success_count,
                total_count,
            } => (
                "cp-alert-card-warn",
                format!(
                    "{}: {success_count}/{total_count}",
                    ctrl.translate("import_partial")
                ),
            ),
            ImportResult::Failed { message } => (
                "cp-alert-card-error",
                format!("{}: {message}", ctrl.translate("import_fail")),
            ),
        };
        let box_res = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        box_res.add_css_class(css);
        let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&text)));
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        box_res.append(&lbl);
        root.append(&box_res);
    }

    root.upcast()
}

pub fn build_export_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let running = ctrl.export_running.get();

    root.append(&section_header(
        &ctrl.translate("select_export_type"),
        4,
        None,
    ));

    let kind_specs: [(&str, PasteKind); 7] = [
        ("text", PasteKind::Text),
        ("link", PasteKind::Url),
        ("html", PasteKind::Html),
        ("rtf", PasteKind::Rtf),
        ("image", PasteKind::Image),
        ("file", PasteKind::File),
        ("color", PasteKind::Color),
    ];

    let checks: Rc<RefCell<Vec<(PasteKind, gtk4::CheckButton)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let mut type_rows = Vec::new();
    for (key, kind) in kind_specs {
        let cb = gtk4::CheckButton::new();
        cb.set_active(true);
        cb.set_sensitive(!running);
        checks.borrow_mut().push((kind, cb.clone()));
        type_rows.push(setting_list_item(
            None,
            &ctrl.translate(key),
            None,
            Some(cb.upcast()),
            false,
            None,
        ));
    }
    root.append(&setting_section_card(type_rows, 14));

    let tagged_only = Rc::new(std::cell::Cell::new(false));
    let tagged_ref = tagged_only.clone();
    let opt_rows = vec![setting_switch_item(
        None,
        &ctrl.translate("export_tagged_only"),
        None,
        false,
        !running,
        Box::new(move |v| tagged_ref.set(v)),
    )];
    root.append(&setting_section_card(opt_rows, 14));

    if running {
        let bar = gtk4::ProgressBar::new();
        bar.set_fraction(f64::from(ctrl.export_progress.get().clamp(0.0, 1.0)));
        root.append(&bar);
    }

    let export_btn = gtk4::Button::with_label(&ctrl.translate("export"));
    export_btn.add_css_class("cp-primary-btn");
    export_btn.set_halign(gtk4::Align::End);
    export_btn.set_sensitive(!running);
    {
        let c = ctrl.clone();
        let checks_c = checks.clone();
        let tagged_c = tagged_only.clone();
        export_btn.connect_clicked(move |_| {
            let kinds: Vec<PasteKind> = checks_c
                .borrow()
                .iter()
                .filter_map(|(k, cb)| cb.is_active().then_some(*k))
                .collect();
            if kinds.is_empty() {
                c.show_toast(
                    &c.translate("nothing_to_export"),
                    None,
                    NotificationMessageType::Info,
                    2_500,
                );
                return;
            }
            let c2 = c.clone();
            let only_tagged = tagged_c.get();
            open_folder_chooser(
                &c.window,
                &c.translate("export"),
                &c.translate("confirm"),
                &c.translate("cancel"),
                Box::new(move |export_dir| {
                    c2.spawn_export_pastes(ExportRequest {
                        kinds,
                        only_tagged,
                        max_file_size_mib: None,
                        export_dir,
                    });
                }),
            );
        });
    }
    root.append(&export_btn);

    root.upcast()
}

// ============================================================================
// Notification Center Page
// ============================================================================

pub fn build_notification_center_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let snap = ctrl.saved_notifications.borrow().clone();
    let entries = snap.as_ref().map(|s| s.entries.clone()).unwrap_or_default();

    let clear_btn = gtk4::Button::with_label(&ctrl.translate("notification_center_clear_all"));
    clear_btn.add_css_class("cp-text-btn");
    clear_btn.set_sensitive(!entries.is_empty());
    {
        let c = ctrl.clone();
        clear_btn.connect_clicked(move |_| {
            let c2 = c.clone();
            show_confirm_dialog(
                &c.window,
                &c.translate("notification_center_clear_all"),
                &c.translate("notification_center_clear_confirm"),
                &c.translate("cancel"),
                &c.translate("confirm"),
                true,
                Box::new(move || c2.spawn_clear_saved_notifications()),
            );
        });
    }
    root.append(&section_header(
        &ctrl.translate("notification_center"),
        4,
        Some(clear_btn.upcast_ref()),
    ));

    if entries.is_empty() {
        let lbl = gtk4::Label::new(Some(&ctrl.translate("notification_center_empty")));
        lbl.add_css_class("cp-muted");
        lbl.set_margin_top(24);
        lbl.set_halign(gtk4::Align::Center);
        root.append(&lbl);
        return root.upcast();
    }

    for entry in entries {
        let css = match entry.message_type {
            NotificationMessageType::Info => "cp-alert-card-info",
            NotificationMessageType::Success => "cp-alert-card-success",
            NotificationMessageType::Warning => "cp-alert-card-warn",
            NotificationMessageType::Error => "cp-alert-card-error",
        };
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        card.add_css_class(css);

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let t = gtk4::Label::new(Some(&sanitize_for_gtk_label(&entry.title)));
        t.add_css_class("cp-row-title");
        t.set_xalign(0.0);
        t.set_hexpand(true);
        t.set_wrap(true);
        top.append(&t);

        let rel = gtk4::Label::new(Some(&sanitize_for_gtk_label(&entry.relative_time)));
        rel.add_css_class("cp-muted");
        top.append(&rel);
        card.append(&top);

        if let Some(msg) = &entry.message
            && !msg.is_empty()
        {
            let m = gtk4::Label::new(Some(&sanitize_for_gtk_label(msg)));
            m.set_xalign(0.0);
            m.set_wrap(true);
            card.append(&m);
        }
        root.append(&card);
    }

    root.upcast()
}

// ============================================================================
// Change Log Page
// ============================================================================

pub fn build_changelog_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);

    if let Some(eval) = ctrl.latest_update.borrow().clone()
        && eval.has_update
    {
        let banner = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        banner.add_css_class("cp-alert-card-info");

        let title = gtk4::Label::new(Some(&format!(
            "{} (v{})",
            ctrl.translate("update_available"),
            sanitize_for_gtk_label(&eval.latest_version)
        )));
        title.add_css_class("cp-row-title");
        title.set_xalign(0.0);
        title.set_wrap(true);
        banner.append(&title);

        let desc = gtk4::Label::new(Some(&ctrl.translate("update_available_dialog_desc")));
        desc.add_css_class("cp-row-subtitle");
        desc.set_xalign(0.0);
        desc.set_wrap(true);
        banner.append(&desc);

        let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let ver_lbl = gtk4::Label::new(Some(&format!(
            "v{} → v{}",
            sanitize_for_gtk_label(&eval.current_version),
            sanitize_for_gtk_label(&eval.latest_version)
        )));
        ver_lbl.add_css_class("cp-muted");
        ver_lbl.set_xalign(0.0);
        ver_lbl.set_hexpand(true);
        footer.append(&ver_lbl);

        let dl_btn = gtk4::Button::with_label(&ctrl.translate("update_download"));
        dl_btn.add_css_class("cp-primary-btn");
        let open_ext = ctrl.callbacks.on_open_external.clone();
        let url = eval.release_url;
        dl_btn.connect_clicked(move |_| open_ext(&url));
        footer.append(&dl_btn);

        banner.append(&footer);
        root.append(&banner);
    }

    let entries = ctrl
        .lifecycle
        .active_host()
        .map(|h| h.load_changelog_entries())
        .unwrap_or_else(|| crosspaste_ui_core::load_changelog_entries(&ctrl.locale_code.borrow()));
    let current_ver = ctrl
        .settings
        .borrow()
        .as_ref()
        .map(|s| s.app_version.clone())
        .unwrap_or_default();

    let (primary, remaining) = select_changelog_entries(&entries, &current_ver);
    if let Some(entry) = primary {
        root.append(&build_changelog_entry_card(ctrl, &entry));
    }

    if !remaining.is_empty() {
        let expanded = ctrl.changelog_expanded.get();
        let toggle_key = if expanded {
            "changelog_show_less"
        } else {
            "changelog_view_full"
        };
        let toggle_btn = gtk4::Button::with_label(&ctrl.translate(toggle_key));
        toggle_btn.add_css_class("cp-text-btn");
        toggle_btn.set_halign(gtk4::Align::Start);
        {
            let c = ctrl.clone();
            toggle_btn.connect_clicked(move |_| {
                c.changelog_expanded.set(!c.changelog_expanded.get());
                c.render_content();
            });
        }
        root.append(&toggle_btn);

        if expanded {
            for entry in &remaining {
                root.append(&build_changelog_entry_card(ctrl, entry));
            }
        }
    }

    root.upcast()
}

fn build_changelog_entry_card(
    ctrl: &Rc<MainWindowController>,
    entry: &crosspaste_ui_core::ChangelogEntry,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("cp-setting-card");

    let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    inner.set_margin_top(14);
    inner.set_margin_bottom(14);
    inner.set_margin_start(14);
    inner.set_margin_end(14);

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ver = gtk4::Label::new(Some(&format!(
        "v{}",
        sanitize_for_gtk_label(&entry.version)
    )));
    ver.add_css_class("cp-row-title");
    ver.set_xalign(0.0);
    ver.set_hexpand(true);
    header.append(&ver);

    let date = gtk4::Label::new(Some(&sanitize_for_gtk_label(&entry.date)));
    date.add_css_class("cp-muted");
    header.append(&date);
    inner.append(&header);

    for line in &entry.body {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let markup = build_changelog_pango_markup(trimmed);
        let lbl = gtk4::Label::new(None);
        lbl.set_markup(&markup);
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        lbl.set_wrap_mode(pango::WrapMode::WordChar);
        let open_ext = ctrl.callbacks.on_open_external.clone();
        lbl.connect_activate_link(move |_, uri| {
            open_ext(uri);
            gtk4::glib::Propagation::Stop
        });
        inner.append(&lbl);
    }

    card.append(&inner);
    card
}

fn build_changelog_pango_markup(line: &str) -> String {
    let mut out = String::new();
    for seg in parse_changelog_inline(line) {
        match seg {
            ChangelogInlineSegment::Text(t) => {
                out.push_str(&gtk4::glib::markup_escape_text(&sanitize_for_gtk_label(&t)));
            }
            ChangelogInlineSegment::Bold(b) => {
                out.push_str("<b>");
                out.push_str(&gtk4::glib::markup_escape_text(&sanitize_for_gtk_label(&b)));
                out.push_str("</b>");
            }
            ChangelogInlineSegment::Link { url, display } => {
                let u = gtk4::glib::markup_escape_text(&url);
                let d = gtk4::glib::markup_escape_text(&sanitize_for_gtk_label(&display));
                out.push_str(&format!("<a href=\"{u}\">{d}</a>"));
            }
        }
    }
    out
}

// ============================================================================
// About Page (1:1 Kotlin AboutContentView.kt / macOS / Windows parity)
// ============================================================================

pub fn build_about_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    // Mirror macOS `AboutSettingsView` (`VStack(spacing: 0)`) and Windows `BuildAboutView`
    // compact spacing so all sections (brand, resources, support, footer) fit cleanly inside
    // the default 636 px content pane without vertical scrolling, while retaining the outer
    // `PolicyType::Automatic` ScrolledWindow fallback for clamped short screens.
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let palette = ctrl.palette.get();
    let settings = ctrl.settings.borrow().clone();
    let debug_mode = settings.as_ref().is_some_and(|s| s.enable_debug_mode);
    let version = settings
        .as_ref()
        .map(|s| s.app_version.clone())
        .or_else(|| {
            ctrl.lifecycle
                .active_host()
                .map(|h| h.app_version().to_owned())
        })
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());

    // Brand section
    let brand = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    brand.set_halign(gtk4::Align::Center);
    brand.set_margin_top(6);
    brand.set_margin_bottom(12);

    let on_debug_toggle: Rc<dyn Fn()> = {
        let c = ctrl.clone();
        Rc::new(move || {
            let next_debug = !c
                .settings
                .borrow()
                .as_ref()
                .is_some_and(|s| s.enable_debug_mode);
            c.update_settings_patch(SettingsPatch {
                enable_debug_mode: Some(next_debug),
                ..Default::default()
            });
        })
    };
    let logo = build_animated_crosspaste_logo(palette.brand_gradient, 64, Some(on_debug_toggle));
    brand.append(&logo);

    let name_lbl = gtk4::Label::new(Some(if debug_mode {
        "CrossPaste [Debug]"
    } else {
        "CrossPaste"
    }));
    name_lbl.add_css_class("cp-about-title");
    name_lbl.set_margin_top(8);
    brand.append(&name_lbl);

    let ver_lbl = gtk4::Label::new(Some(&format!("Version {version}")));
    ver_lbl.add_css_class("cp-about-version");
    ver_lbl.set_margin_top(2);
    brand.append(&ver_lbl);

    // Social circles (GitHub, X, Website) — sized & styled to match macOS/Windows.
    let social_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    social_row.set_halign(gtk4::Align::Center);
    social_row.set_margin_top(10);

    let web_url = CrossPasteWebUrl::web_url(&ctrl.locale_code.borrow(), "");
    let official_website_label = ctrl.translate("official_website");
    let socials = [
        (
            CrossPasteIcon::BrandGithub,
            18,
            "GitHub".to_owned(),
            CrossPasteWebUrl::GITHUB_URL.to_owned(),
        ),
        (
            CrossPasteIcon::BrandX,
            14,
            "X".to_owned(),
            CrossPasteWebUrl::TWITTER_URL.to_owned(),
        ),
        (
            CrossPasteIcon::Language,
            18,
            official_website_label.clone(),
            web_url.clone(),
        ),
    ];
    for (ic, icon_px, label, url) in socials {
        let btn = gtk4::Button::new();
        btn.add_css_class("cp-social-circle");
        btn.set_size_request(36, 36);
        btn.set_halign(gtk4::Align::Center);
        btn.set_valign(gtk4::Align::Center);
        btn.set_tooltip_text(Some(&label));
        btn.update_property(&[gtk4::accessible::Property::Label(&label)]);
        let img = icon_image(ic, icon_px);
        img.set_halign(gtk4::Align::Center);
        img.set_valign(gtk4::Align::Center);
        btn.set_child(Some(&img));
        let open_ext = ctrl.callbacks.on_open_external.clone();
        btn.connect_clicked(move |_| open_ext(&url));
        social_row.append(&btn);
    }
    brand.append(&social_row);
    root.append(&brand);

    // Resources section
    let res_header = section_header(&ctrl.translate("resources"), 0, None);
    res_header.set_margin_bottom(6);
    root.append(&res_header);

    let open_web = ctrl.callbacks.on_open_external.clone();
    let web_url_c = web_url;
    let open_tut = ctrl.callbacks.on_open_external.clone();
    let tut_url = CrossPasteWebUrl::tutorial_url(&ctrl.locale_code.borrow());
    let c_cl = ctrl.clone();
    let res_rows = vec![
        about_nav_row(
            CrossPasteIcon::Language,
            palette.icon_colors.blue,
            &official_website_label,
            &ctrl.translate("official_website_desc"),
            Box::new(move || open_web(&web_url_c)),
        ),
        about_nav_row(
            CrossPasteIcon::School,
            palette.icon_colors.green,
            &ctrl.translate("getting_started"),
            &ctrl.translate("getting_started_desc"),
            Box::new(move || open_tut(&tut_url)),
        ),
        about_nav_row(
            CrossPasteIcon::AutoAwesome,
            palette.icon_colors.purple,
            &ctrl.translate("change_log"),
            &ctrl.translate("change_log_desc"),
            Box::new(move || c_cl.navigate_and_clear_stack(MainWindowRoute::ChangeLog, None)),
        ),
    ];
    root.append(&setting_section_card(res_rows, DIVIDER_INSET_NORMAL));

    // Support section
    let sup_header = section_header(&ctrl.translate("support"), 12, None);
    sup_header.set_margin_bottom(6);
    root.append(&sup_header);

    let open_issue = ctrl.callbacks.on_open_external.clone();
    let open_mail = ctrl.callbacks.on_open_external.clone();
    let sup_rows = vec![
        about_nav_row(
            CrossPasteIcon::Feedback,
            palette.icon_colors.amber,
            &ctrl.translate("feedback"),
            &ctrl.translate("feedback_desc"),
            Box::new(move || open_issue(CrossPasteWebUrl::ISSUE_TRACKER_URL)),
        ),
        about_nav_row(
            CrossPasteIcon::Mail,
            palette.icon_colors.cyan,
            &ctrl.translate("contact_us"),
            &ctrl.translate("contact_us_desc"),
            Box::new(move || open_mail(&CrossPasteWebUrl::support_mailto_url())),
        ),
    ];
    root.append(&setting_section_card(sup_rows, DIVIDER_INSET_NORMAL));

    // Footer
    let footer = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    footer.set_halign(gtk4::Align::Center);
    footer.set_margin_top(12);
    footer.set_margin_bottom(0);

    let made_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    made_row.set_halign(gtk4::Align::Center);
    made_row.set_valign(gtk4::Align::Center);

    let made_prefix = gtk4::Label::new(Some("Made with"));
    made_prefix.add_css_class("cp-about-footer-text");
    let heart_icon = icon_image(CrossPasteIcon::Favorite, 12);
    heart_icon.add_css_class("cp-about-heart");
    heart_icon.set_valign(gtk4::Align::Center);
    let made_suffix = gtk4::Label::new(Some("by CrossPaste Team"));
    made_suffix.add_css_class("cp-about-footer-text");

    made_row.append(&made_prefix);
    made_row.append(&heart_icon);
    made_row.append(&made_suffix);
    footer.append(&made_row);

    let copy = gtk4::Label::new(Some("© 2024 Compile Future"));
    copy.add_css_class("cp-about-footer-text");
    footer.append(&copy);
    root.append(&footer);

    root.upcast()
}

fn about_nav_row(
    icon: CrossPasteIcon,
    icon_color: crosspaste_ui_core::IconColorPair,
    title: &str,
    subtitle: &str,
    on_click: Box<dyn Fn()>,
) -> gtk4::Widget {
    let row = setting_list_item_with_options(
        Some((icon, icon_color)),
        title,
        Some(subtitle),
        None,
        true,
        SettingRowOptions::single_line_subtitle(),
        Some(on_click),
    );
    row.add_css_class("cp-about-row");
    row
}

// ============================================================================
// Share Page (1:1 Kotlin ShareContentView.kt + 8 Platforms)
// ============================================================================

pub fn build_share_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    let locale = ctrl.locale_code.borrow().clone();
    let download_url = CrossPasteWebUrl::download_url(&locale);
    let share_title = ctrl.translate("share_title");
    let share_content = ctrl.translate("share_content");
    let share_text = format!("{share_content}\n{download_url}");

    // Share text preview card
    let text_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    text_card.add_css_class("cp-setting-card");
    text_card.set_margin_top(6);

    let text_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    text_inner.set_margin_top(14);
    text_inner.set_margin_bottom(14);
    text_inner.set_margin_start(14);
    text_inner.set_margin_end(14);
    text_inner.set_hexpand(true);

    let text_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&share_text)));
    text_lbl.add_css_class("cp-row-subtitle");
    text_lbl.set_xalign(0.0);
    text_lbl.set_wrap(true);
    text_lbl.set_hexpand(true);
    text_inner.append(&text_lbl);

    let copy_icon_btn = gtk4::Button::new();
    copy_icon_btn.add_css_class("cp-main-icon-btn");
    copy_icon_btn.set_valign(gtk4::Align::Start);
    copy_icon_btn.set_tooltip_text(Some(&ctrl.translate("copy")));
    copy_icon_btn.set_child(Some(&icon_image(CrossPasteIcon::Share, 20)));
    {
        let c = ctrl.clone();
        let txt = share_text.clone();
        copy_icon_btn.connect_clicked(move |_| c.copy_text_to_clipboard(&txt));
    }
    text_inner.append(&copy_icon_btn);
    text_card.append(&text_inner);
    root.append(&text_card);

    // 4x2 Share platforms grid
    let grid_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    grid_card.add_css_class("cp-setting-card");

    let grid = gtk4::Grid::new();
    grid.set_row_spacing(18);
    grid.set_column_spacing(12);
    grid.set_column_homogeneous(true);
    grid.set_margin_top(16);
    grid.set_margin_bottom(16);
    grid.set_margin_start(16);
    grid.set_margin_end(16);

    for (idx, platform) in SharePlatform::ALL.iter().enumerate() {
        let col = (idx % 4) as i32;
        let row = (idx / 4) as i32;
        let (bg_argb, fg_argb) = platform.colors();

        let btn = gtk4::Button::new();
        btn.add_css_class("cp-setting-row");

        let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        tile.set_halign(gtk4::Align::Center);

        let icon_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        icon_box.set_size_request(56, 56);
        icon_box.set_halign(gtk4::Align::Center);
        icon_box.set_valign(gtk4::Align::Center);
        let bg_css = format_css_u32(bg_argb);
        let fg_css = format_css_u32(fg_argb);
        apply_inline_css(
            &icon_box,
            &format!("box {{ background-color: {bg_css}; color: {fg_css}; border-radius: 14px; }}"),
        );
        let img = icon_image(platform.icon(), 26);
        img.set_halign(gtk4::Align::Center);
        img.set_valign(gtk4::Align::Center);
        img.set_hexpand(true);
        img.set_vexpand(true);
        icon_box.append(&img);
        tile.append(&icon_box);

        let lbl = gtk4::Label::new(Some(platform.name()));
        lbl.add_css_class("cp-muted");
        tile.append(&lbl);

        btn.set_child(Some(&tile));
        {
            let c = ctrl.clone();
            let plat = *platform;
            let title_c = share_title.clone();
            let text_c = share_text.clone();
            let url_c = download_url.clone();
            btn.connect_clicked(move |_| {
                if let Some(target_url) = plat.build_url(&title_c, &text_c, &url_c) {
                    (c.callbacks.on_open_external)(&target_url);
                } else {
                    c.copy_text_to_clipboard(&text_c);
                }
            });
        }
        grid.attach(&btn, col, row, 1, 1);
    }

    grid_card.append(&grid);
    root.append(&grid_card);

    root.upcast()
}
