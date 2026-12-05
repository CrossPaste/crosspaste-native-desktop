//! Devices, Device Detail, Nearby Device Detail, Pairing Code (QR + v3 acceptance window),
//! and Pairing v3 Initiator/Acceptor PIN modal overlays for the GTK4 Main Window.

use std::rc::Rc;

use crosspaste_ui_core::{
    DeviceVersionRelation, NotificationMessageType, PairingSessionViewModel, PairingV3Recovery,
    is_valid_ipv4, is_valid_port,
};
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::icons::CrossPasteIcon;
use crate::main_window_model::{CrossPasteWebUrl, MainWindowRoute, render_qr_code_rgba};
use crate::ui::icons::icon_image;
use crate::ui::main_window::widgets::{
    device_status_badge, icon_badge, platform_icon, section_header, setting_list_item,
    setting_section_card, setting_switch_item, show_confirm_dialog, status_pill,
};
use crate::ui::main_window::{InitiatorPairingModalState, MainWindowController, now_epoch_ms};
use crate::ui::paste_card::sanitize_for_gtk_label;

const QR_DISPLAY_SIZE: i32 = 224;
const QR_QUIET_ZONE: i32 = 4;

pub fn build_devices_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let palette = ctrl.palette.get();
    let devices_opt = ctrl.devices.borrow().clone();

    let Some(snapshot) = devices_opt else {
        let box_wait = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        box_wait.set_margin_top(48);
        box_wait.set_halign(gtk4::Align::Center);
        let spinner = gtk4::Spinner::new();
        spinner.start();
        box_wait.append(&spinner);
        let lbl = gtk4::Label::new(Some(&ctrl.translate("searching_for_nearby_devices")));
        lbl.add_css_class("cp-muted");
        box_wait.append(&lbl);
        root.append(&box_wait);
        return root.upcast();
    };

    // Optional unverified device banner
    if let Some(unverified) = &snapshot.unverified_device {
        let banner = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        banner.add_css_class("cp-alert-card-warn");
        let title = gtk4::Label::new(Some(&format!(
            "{}: {}",
            ctrl.translate("trust_device_title"),
            sanitize_for_gtk_label(&unverified.display_name)
        )));
        title.set_xalign(0.0);
        title.set_wrap(true);
        banner.append(&title);

        let desc = gtk4::Label::new(Some(&ctrl.translate("trust_this_device_desc")));
        desc.set_xalign(0.0);
        desc.set_wrap(true);
        banner.append(&desc);

        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        actions.set_halign(gtk4::Align::End);

        let ignore_btn = gtk4::Button::with_label(&ctrl.translate("later"));
        ignore_btn.add_css_class("cp-tonal-btn");
        {
            let host = ctrl.lifecycle.active_host();
            let id = unverified.app_instance_id.clone();
            ignore_btn.connect_clicked(move |_| {
                if let Some(h) = host.clone() {
                    let id_c = id.clone();
                    std::thread::spawn(move || {
                        let _ = h.ignore_verify_device(&id_c);
                    });
                }
            });
        }

        let verify_btn = gtk4::Button::with_label(&ctrl.translate("pair"));
        verify_btn.add_css_class("cp-primary-btn");
        {
            let c = ctrl.clone();
            let id = unverified.app_instance_id.clone();
            let name = unverified.display_name.clone();
            verify_btn.connect_clicked(move |_| {
                if let Some(h) = c.lifecycle.active_host() {
                    let id_c = id.clone();
                    std::thread::spawn(move || {
                        let _ = h.to_verify_device(&id_c);
                    });
                }
                c.spawn_start_pairing_v3(id.clone(), name.clone(), false);
            });
        }

        actions.append(&ignore_btn);
        actions.append(&verify_btn);
        banner.append(&actions);
        root.append(&banner);
    }

    // My Devices header + Refresh + Add manually
    let my_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let refresh_btn = gtk4::Button::new();
    refresh_btn.add_css_class("cp-main-icon-btn");
    refresh_btn.set_tooltip_text(Some(&ctrl.translate("refresh")));
    refresh_btn.set_child(Some(&icon_image(CrossPasteIcon::Refresh, 16)));
    {
        let host = ctrl.lifecycle.active_host();
        refresh_btn.connect_clicked(move |_| {
            if let Some(h) = host.clone() {
                std::thread::spawn(move || {
                    let _ = h.refresh_all_devices();
                });
            }
        });
    }
    let add_btn = gtk4::Button::new();
    add_btn.add_css_class("cp-main-icon-btn");
    add_btn.set_tooltip_text(Some(&ctrl.translate("add_device_manually")));
    add_btn.set_child(Some(&icon_image(CrossPasteIcon::Add, 16)));
    {
        let c = ctrl.clone();
        add_btn.connect_clicked(move |_| show_add_device_dialog(&c));
    }
    my_actions.append(&refresh_btn);
    my_actions.append(&add_btn);

    root.append(&section_header(
        &ctrl.translate("my_devices"),
        4,
        Some(my_actions.upcast_ref()),
    ));

    // My Devices card: Local device + Online devices + Collapsible Offline devices
    let mut my_rows: Vec<gtk4::Widget> = Vec::new();
    {
        let local = snapshot.local_device.clone();
        let subtitle = format!(
            "{} · {}:{}",
            ctrl.translate("this_device"),
            local.platform_display_name,
            local.port
        );
        let c = ctrl.clone();
        let local_for_dlg = local.clone();
        my_rows.push(setting_list_item(
            Some((platform_icon(local.platform_kind), palette.icon_colors.blue)),
            &local.device_name,
            Some(&subtitle),
            None,
            true,
            Some(Box::new(move || {
                show_current_device_dialog(&c, &local_for_dlg)
            })),
        ));
    }

    for dev in &snapshot.online_devices {
        let (status_key, status_css) =
            device_status_badge(dev.connect_state, dev.allow_send, dev.allow_receive);
        let pill = status_pill(&ctrl.translate(status_key), status_css);
        let sub = dev
            .connect_host_address
            .as_deref()
            .map(|h| format!("{h}:{}", dev.port))
            .unwrap_or_else(|| dev.platform_display_name.clone());
        let c = ctrl.clone();
        let id = dev.app_instance_id.clone();
        my_rows.push(setting_list_item(
            Some((platform_icon(dev.platform_kind), palette.icon_colors.green)),
            &dev.display_name,
            Some(&sub),
            Some(pill.upcast()),
            true,
            Some(Box::new(move || {
                c.navigate(MainWindowRoute::DeviceDetail, Some(id.clone()))
            })),
        ));
    }

    if !snapshot.offline_devices.is_empty() {
        let show_offline = ctrl.show_offline_devices.get();
        let toggle_key = if show_offline {
            "hide_offline"
        } else {
            "show_offline"
        };
        let label = format!(
            "{} ({})",
            ctrl.translate(toggle_key),
            snapshot.offline_devices.len()
        );
        let chev_icon = if show_offline {
            CrossPasteIcon::KeyboardArrowUp
        } else {
            CrossPasteIcon::KeyboardArrowDown
        };
        let c = ctrl.clone();
        my_rows.push(setting_list_item(
            None,
            &label,
            None,
            Some(icon_image(chev_icon, 16).upcast()),
            false,
            Some(Box::new(move || {
                c.show_offline_devices.set(!c.show_offline_devices.get());
                c.render_content();
            })),
        ));

        if show_offline {
            for dev in &snapshot.offline_devices {
                let (status_key, status_css) =
                    device_status_badge(dev.connect_state, dev.allow_send, dev.allow_receive);
                let pill = status_pill(&ctrl.translate(status_key), status_css);
                let sub = dev
                    .connect_host_address
                    .as_deref()
                    .map(|h| format!("{h}:{}", dev.port))
                    .unwrap_or_else(|| dev.platform_display_name.clone());
                let c = ctrl.clone();
                let id = dev.app_instance_id.clone();
                my_rows.push(setting_list_item(
                    Some((platform_icon(dev.platform_kind), palette.icon_colors.indigo)),
                    &dev.display_name,
                    Some(&sub),
                    Some(pill.upcast()),
                    true,
                    Some(Box::new(move || {
                        c.navigate(MainWindowRoute::DeviceDetail, Some(id.clone()))
                    })),
                ));
            }
        }
    }

    root.append(&setting_section_card(my_rows, 50));

    // Nearby Devices section
    let nearby_refresh = gtk4::Button::new();
    nearby_refresh.add_css_class("cp-main-icon-btn");
    nearby_refresh.set_tooltip_text(Some(&ctrl.translate("refresh")));
    nearby_refresh.set_child(Some(&icon_image(CrossPasteIcon::WifiFind, 16)));
    {
        let host = ctrl.lifecycle.active_host();
        nearby_refresh.connect_clicked(move |_| {
            if let Some(h) = host.clone() {
                std::thread::spawn(move || {
                    let _ = h.refresh_nearby_devices();
                });
            }
        });
    }
    root.append(&section_header(
        &ctrl.translate("nearby_devices"),
        14,
        Some(nearby_refresh.upcast_ref()),
    ));

    if snapshot.nearby_devices.is_empty() {
        let empty_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        empty_card.add_css_class("cp-setting-card");
        empty_card.set_margin_bottom(4);

        let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        inner.set_margin_top(16);
        inner.set_margin_bottom(16);
        inner.set_margin_start(16);
        inner.set_margin_end(16);
        inner.set_halign(gtk4::Align::Center);

        if snapshot.searching_nearby {
            let sp = gtk4::Spinner::new();
            sp.start();
            inner.append(&sp);
        }
        let title_key = if snapshot.searching_nearby {
            "searching_for_nearby_devices"
        } else {
            "nearby_devices_not_found"
        };
        let desc_key = if snapshot.searching_nearby {
            "searching_for_nearby_devices_desc"
        } else {
            "nearby_devices_not_found_desc"
        };
        let t = gtk4::Label::new(Some(&ctrl.translate(title_key)));
        t.add_css_class("cp-row-title");
        inner.append(&t);
        let d = gtk4::Label::new(Some(&ctrl.translate(desc_key)));
        d.add_css_class("cp-row-subtitle");
        d.set_wrap(true);
        d.set_justify(gtk4::Justification::Center);
        inner.append(&d);

        empty_card.append(&inner);
        root.append(&empty_card);
    } else {
        let mut nearby_rows: Vec<gtk4::Widget> = Vec::new();
        for dev in &snapshot.nearby_devices {
            let pair_btn = gtk4::Button::with_label(&ctrl.translate("pair"));
            pair_btn.add_css_class("cp-primary-btn");
            {
                let c = ctrl.clone();
                let id = dev.app_instance_id.clone();
                let name = dev.device_name.clone();
                pair_btn.connect_clicked(move |_| {
                    c.spawn_start_pairing_v3(id.clone(), name.clone(), true);
                });
            }

            let host_str = dev
                .host_addresses
                .first()
                .map(|h| format!("{h}:{}", dev.port))
                .unwrap_or_else(|| dev.platform_display_name.clone());
            let c = ctrl.clone();
            let id = dev.app_instance_id.clone();
            nearby_rows.push(setting_list_item(
                Some((platform_icon(dev.platform_kind), palette.icon_colors.cyan)),
                &dev.device_name,
                Some(&host_str),
                Some(pair_btn.upcast()),
                true,
                Some(Box::new(move || {
                    c.navigate(MainWindowRoute::NearbyDeviceDetail, Some(id.clone()))
                })),
            ));
        }
        root.append(&setting_section_card(nearby_rows, 50));
    }

    // Download other platforms link button
    let dl_btn = gtk4::Button::with_label(&ctrl.translate("get_other_platform_crosspaste"));
    dl_btn.add_css_class("cp-text-btn");
    dl_btn.set_halign(gtk4::Align::Center);
    dl_btn.set_margin_top(6);
    {
        let c = ctrl.clone();
        dl_btn.connect_clicked(move |_| {
            let url = CrossPasteWebUrl::download_url(&c.locale_code.borrow());
            (c.callbacks.on_open_external)(&url);
        });
    }
    root.append(&dl_btn);

    root.upcast()
}

pub fn build_device_detail_page(
    ctrl: &Rc<MainWindowController>,
    app_instance_id: &str,
) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let palette = ctrl.palette.get();
    let device = ctrl.devices.borrow().as_ref().and_then(|snap| {
        snap.online_devices
            .iter()
            .chain(snap.offline_devices.iter())
            .find(|d| d.app_instance_id == app_instance_id)
            .cloned()
    });

    let Some(dev) = device else {
        let lbl = gtk4::Label::new(Some(&ctrl.translate("unknown")));
        lbl.add_css_class("cp-muted");
        lbl.set_margin_top(32);
        root.append(&lbl);
        return root.upcast();
    };

    // Version compatibility alert if needed
    match dev.version_relation {
        DeviceVersionRelation::LowerThan => {
            let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            card.add_css_class("cp-alert-card-warn");
            let lbl = gtk4::Label::new(Some(&ctrl.translate("local_version_low_desc")));
            lbl.set_wrap(true);
            lbl.set_xalign(0.0);
            card.append(&lbl);
            root.append(&card);
        }
        DeviceVersionRelation::HigherThan => {
            let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            card.add_css_class("cp-alert-card-warn");
            let lbl = gtk4::Label::new(Some(&ctrl.translate("remote_version_low_desc")));
            lbl.set_wrap(true);
            lbl.set_xalign(0.0);
            card.append(&lbl);
            root.append(&card);
        }
        DeviceVersionRelation::EqualTo => {}
    }

    // Device Info section
    root.append(&section_header(&ctrl.translate("device_info"), 4, None));
    let (status_key, status_css) =
        device_status_badge(dev.connect_state, dev.allow_send, dev.allow_receive);
    let nickname_display = dev
        .note_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| ctrl.translate("add_nickname"));

    let mut info_rows = vec![
        setting_list_item(
            Some((platform_icon(dev.platform_kind), palette.icon_colors.blue)),
            &ctrl.translate("device_name"),
            Some(&dev.device_name),
            Some(status_pill(&ctrl.translate(status_key), status_css).upcast()),
            false,
            None,
        ),
        {
            let c = ctrl.clone();
            let id = dev.app_instance_id.clone();
            let cur = dev.note_name.clone().unwrap_or_default();
            setting_list_item(
                Some((CrossPasteIcon::Edit, palette.icon_colors.purple)),
                &ctrl.translate("nickname"),
                Some(&nickname_display),
                None,
                true,
                Some(Box::new(move || {
                    show_edit_nickname_dialog(&c, id.clone(), cur.clone())
                })),
            )
        },
        info_kv_row(&ctrl.translate("user_name"), &dev.user_name),
        info_kv_row(
            &ctrl.translate("os"),
            &format!("{} {}", dev.platform_display_name, dev.platform_version),
        ),
        info_kv_row(&ctrl.translate("arch"), &dev.arch),
        info_kv_row(&ctrl.translate("app_version"), &dev.app_version),
    ];
    if let Some(host_addr) = &dev.connect_host_address {
        info_rows.push(info_kv_row(
            &ctrl.translate("connect_host"),
            &format!("{host_addr}:{}", dev.port),
        ));
    }
    root.append(&setting_section_card(info_rows, 14));

    // Sync Control section
    root.append(&section_header(&ctrl.translate("sync_control"), 12, None));
    let send_id = dev.app_instance_id.clone();
    let recv_id = dev.app_instance_id.clone();
    let host_send = ctrl.lifecycle.active_host();
    let host_recv = ctrl.lifecycle.active_host();
    let sync_rows = vec![
        setting_switch_item(
            Some((CrossPasteIcon::Upload, palette.icon_colors.green)),
            &ctrl.translate("allow_send_to"),
            None,
            dev.allow_send,
            true,
            Box::new(move |val| {
                if let Some(h) = host_send.clone() {
                    let id = send_id.clone();
                    std::thread::spawn(move || {
                        let _ = h.update_device_allow_send(&id, val);
                    });
                }
            }),
        ),
        setting_switch_item(
            Some((CrossPasteIcon::Download, palette.icon_colors.cyan)),
            &ctrl.translate("allow_receive_from"),
            None,
            dev.allow_receive,
            true,
            Box::new(move |val| {
                if let Some(h) = host_recv.clone() {
                    let id = recv_id.clone();
                    std::thread::spawn(move || {
                        let _ = h.update_device_allow_receive(&id, val);
                    });
                }
            }),
        ),
    ];
    root.append(&setting_section_card(sync_rows, 50));

    // Actions section
    root.append(&section_header(&ctrl.translate("action"), 12, None));
    let actions_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions_row.set_margin_top(4);

    let refresh_btn = gtk4::Button::with_label(&ctrl.translate("refresh"));
    refresh_btn.add_css_class("cp-tonal-btn");
    refresh_btn.set_hexpand(true);
    {
        let host = ctrl.lifecycle.active_host();
        let id = dev.app_instance_id.clone();
        refresh_btn.connect_clicked(move |_| {
            if let Some(h) = host.clone() {
                let id_c = id.clone();
                std::thread::spawn(move || {
                    let _ = h.refresh_device(&id_c);
                });
            }
        });
    }

    let remove_btn = gtk4::Button::with_label(&ctrl.translate("remove_device"));
    remove_btn.add_css_class("cp-destructive-btn");
    remove_btn.set_hexpand(true);
    {
        let c = ctrl.clone();
        let id = dev.app_instance_id.clone();
        remove_btn.connect_clicked(move |_| {
            let c2 = c.clone();
            let id2 = id.clone();
            show_confirm_dialog(
                &c.window,
                &c.translate("remove_device"),
                &c.translate("remove_device_confirm_desc"),
                &c.translate("cancel"),
                &c.translate("remove"),
                true,
                Box::new(move || {
                    if let Some(h) = c2.lifecycle.active_host() {
                        std::thread::spawn(move || {
                            let _ = h.remove_device(&id2);
                        });
                    }
                    c2.navigate_back();
                }),
            );
        });
    }

    actions_row.append(&refresh_btn);
    actions_row.append(&remove_btn);
    root.append(&actions_row);

    root.upcast()
}

pub fn build_nearby_device_detail_page(
    ctrl: &Rc<MainWindowController>,
    app_instance_id: &str,
) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let palette = ctrl.palette.get();
    let device = ctrl.devices.borrow().as_ref().and_then(|snap| {
        snap.nearby_devices
            .iter()
            .find(|d| d.app_instance_id == app_instance_id)
            .cloned()
    });

    let Some(dev) = device else {
        let lbl = gtk4::Label::new(Some(&ctrl.translate("nearby_devices_not_found")));
        lbl.add_css_class("cp-muted");
        lbl.set_margin_top(32);
        root.append(&lbl);
        return root.upcast();
    };

    root.append(&section_header(&ctrl.translate("device_info"), 4, None));
    let rows = vec![
        setting_list_item(
            Some((platform_icon(dev.platform_kind), palette.icon_colors.cyan)),
            &ctrl.translate("device_name"),
            Some(&dev.device_name),
            None,
            false,
            None,
        ),
        info_kv_row(&ctrl.translate("user_name"), &dev.user_name),
        info_kv_row(
            &ctrl.translate("os"),
            &format!("{} {}", dev.platform_display_name, dev.platform_version),
        ),
        info_kv_row(&ctrl.translate("arch"), &dev.arch),
        info_kv_row(&ctrl.translate("app_version"), &dev.app_version),
        info_kv_row(
            &ctrl.translate("connect_host"),
            &dev.host_addresses.join(", "),
        ),
        info_kv_row(&ctrl.translate("port"), &dev.port.to_string()),
    ];
    root.append(&setting_section_card(rows, 14));

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_margin_top(8);

    let pair_btn = gtk4::Button::with_label(&ctrl.translate("pair"));
    pair_btn.add_css_class("cp-primary-btn");
    pair_btn.set_hexpand(true);
    {
        let c = ctrl.clone();
        let id = dev.app_instance_id.clone();
        let name = dev.device_name.clone();
        pair_btn.connect_clicked(move |_| {
            c.spawn_start_pairing_v3(id.clone(), name.clone(), true);
        });
    }

    let block_btn = gtk4::Button::with_label(&ctrl.translate("block"));
    block_btn.add_css_class("cp-destructive-btn");
    block_btn.set_hexpand(true);
    {
        let c = ctrl.clone();
        let id = dev.app_instance_id.clone();
        block_btn.connect_clicked(move |_| {
            if let Some(h) = c.lifecycle.active_host() {
                let id_c = id.clone();
                std::thread::spawn(move || {
                    let _ = h.block_nearby_device(&id_c);
                });
            }
            c.navigate_back();
        });
    }

    actions.append(&pair_btn);
    actions.append(&block_btn);
    root.append(&actions);

    root.upcast()
}

/// Weak widget handles for the mounted `PairingCode` page so the 1s countdown timer updates
/// expiry labels and acceptance-window visibility in place without rebuilding the page or
/// clearing keyboard focus on the `allow_remote_show_pairing_code` switch.
#[derive(Clone)]
pub struct ActivePairingCodeView {
    qr_expiry_label: glib::WeakRef<gtk4::Label>,
    acceptance_banner: glib::WeakRef<gtk4::Box>,
    acceptance_expiry_label: glib::WeakRef<gtk4::Label>,
}

impl ActivePairingCodeView {
    fn apply_countdown(
        &self,
        ctrl: &MainWindowController,
        snapshot: Option<&crosspaste_ui_core::DevicesSnapshot>,
        now_ms: i64,
    ) -> bool {
        let (Some(qr_lbl), Some(acc_banner), Some(acc_lbl)) = (
            self.qr_expiry_label.upgrade(),
            self.acceptance_banner.upgrade(),
            self.acceptance_expiry_label.upgrade(),
        ) else {
            return false;
        };

        if let Some(snap) = snapshot
            && snap.qr_code_expires_at > now_ms
        {
            let secs = ((snap.qr_code_expires_at - now_ms + 999) / 1000).max(0);
            qr_lbl.set_text(&ctrl.translate_arg("qr_expiry_info", "seconds", &secs.to_string()));
            qr_lbl.set_visible(true);
        } else {
            qr_lbl.set_visible(false);
        }

        if let Some(snap) = snapshot
            && !snap.acceptance_locked
            && snap.acceptance_open_until > now_ms
        {
            let secs = ((snap.acceptance_open_until - now_ms + 999) / 1000).max(0);
            acc_lbl.set_text(&ctrl.translate_arg(
                "pairing_v3_expires_in",
                "seconds",
                &secs.to_string(),
            ));
            acc_banner.set_visible(true);
        } else {
            acc_banner.set_visible(false);
        }

        true
    }
}

/// Refreshes the mounted `PairingCode` expiry labels and acceptance banner in place.
pub fn refresh_pairing_code_countdown(ctrl: &MainWindowController) -> bool {
    let view = ctrl.active_pairing_code_view.borrow().clone();
    if let Some(view) = view {
        let snapshot = ctrl.devices.borrow();
        if view.apply_countdown(ctrl, snapshot.as_ref(), now_epoch_ms()) {
            return true;
        }
        drop(snapshot);
        ctrl.active_pairing_code_view.borrow_mut().take();
    }
    false
}

pub fn build_pairing_code_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    let palette = ctrl.palette.get();
    let snapshot = ctrl.devices.borrow().clone();
    let now_ms = now_epoch_ms();

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    card.add_css_class("cp-setting-card");
    card.set_margin_top(8);

    let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    inner.set_margin_top(20);
    inner.set_margin_bottom(20);
    inner.set_margin_start(16);
    inner.set_margin_end(16);
    inner.set_halign(gtk4::Align::Center);

    let title = gtk4::Label::new(Some(&ctrl.translate("qr_scan_title")));
    title.add_css_class("cp-row-title");
    inner.append(&title);

    let desc = gtk4::Label::new(Some(&ctrl.translate("qr_scan_instruction")));
    desc.add_css_class("cp-row-subtitle");
    desc.set_wrap(true);
    desc.set_justify(gtk4::Justification::Center);
    inner.append(&desc);

    let qr_frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    qr_frame.add_css_class("cp-qr-frame");
    qr_frame.set_halign(gtk4::Align::Center);
    qr_frame.set_valign(gtk4::Align::Center);

    let payload = snapshot.as_ref().and_then(|s| s.qr_code_payload.as_deref());
    if let Some(text) = payload
        && let Some(qr_rgba) = render_qr_code_rgba(text, QR_DISPLAY_SIZE, QR_QUIET_ZONE)
    {
        let bytes = glib::Bytes::from_owned(qr_rgba.rgba);
        let tex = gdk::MemoryTexture::new(
            qr_rgba.width,
            qr_rgba.height,
            gdk::MemoryFormat::R8g8b8a8,
            &bytes,
            (qr_rgba.width * 4) as usize,
        );
        let pic = gtk4::Picture::for_paintable(&tex);
        pic.set_size_request(QR_DISPLAY_SIZE, QR_DISPLAY_SIZE);
        pic.set_can_shrink(false);
        qr_frame.append(&pic);
    } else {
        let placeholder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        placeholder.set_size_request(QR_DISPLAY_SIZE, QR_DISPLAY_SIZE);
        placeholder.set_halign(gtk4::Align::Center);
        placeholder.set_valign(gtk4::Align::Center);
        let sp = gtk4::Spinner::new();
        sp.set_halign(gtk4::Align::Center);
        sp.set_valign(gtk4::Align::Center);
        sp.set_vexpand(true);
        sp.start();
        placeholder.append(&sp);
        qr_frame.append(&placeholder);
    }
    inner.append(&qr_frame);

    let qr_expiry_label = gtk4::Label::new(None);
    qr_expiry_label.add_css_class("cp-muted");
    inner.append(&qr_expiry_label);

    let sec_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    sec_row.set_halign(gtk4::Align::Center);
    sec_row.append(&icon_badge(
        CrossPasteIcon::Shield,
        palette.icon_colors.green,
    ));
    let sec_lbl = gtk4::Label::new(Some(&ctrl.translate("qr_security_protection")));
    sec_lbl.add_css_class("cp-row-subtitle");
    sec_row.append(&sec_lbl);
    inner.append(&sec_row);

    card.append(&inner);
    root.append(&card);

    // Acceptance window lock warning (rebuilt only when `acceptance_locked` toggles)
    if let Some(snap) = &snapshot
        && snap.acceptance_locked
    {
        let warn_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        warn_box.add_css_class("cp-alert-card-error");
        let lbl = gtk4::Label::new(Some(&ctrl.translate("pairing_v3_window_locked")));
        lbl.set_wrap(true);
        lbl.set_xalign(0.0);
        warn_box.append(&lbl);
        root.append(&warn_box);
    }

    // Acceptance window active countdown banner (updated in place by the 1s timer)
    let acceptance_banner = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    acceptance_banner.add_css_class("cp-alert-card-info");
    let acceptance_expiry_label = gtk4::Label::new(None);
    acceptance_expiry_label.set_hexpand(true);
    acceptance_expiry_label.set_xalign(0.0);
    acceptance_banner.append(&acceptance_expiry_label);

    let renew_btn = gtk4::Button::with_label(&ctrl.translate("refresh"));
    renew_btn.add_css_class("cp-tonal-btn");
    let host = ctrl.lifecycle.active_host();
    renew_btn.connect_clicked(move |_| {
        if let Some(h) = host.clone() {
            std::thread::spawn(move || {
                let _ = h.pairing_v3_renew_acceptance_window();
            });
        }
    });
    acceptance_banner.append(&renew_btn);
    root.append(&acceptance_banner);

    let active_view = ActivePairingCodeView {
        qr_expiry_label: qr_expiry_label.downgrade(),
        acceptance_banner: acceptance_banner.downgrade(),
        acceptance_expiry_label: acceptance_expiry_label.downgrade(),
    };
    active_view.apply_countdown(ctrl, snapshot.as_ref(), now_ms);
    ctrl.register_pairing_code_view(active_view);

    // Allow remote devices to open the pairing screen (matches Kotlin/macOS/Windows PairingCode)
    if let Some(settings) = ctrl.settings.borrow().clone() {
        let c = ctrl.clone();
        root.append(&setting_section_card(
            vec![setting_switch_item(
                None,
                &ctrl.translate("allow_remote_show_pairing_code"),
                None,
                settings.enable_remote_show_pairing_code,
                true,
                Box::new(move |v| {
                    c.update_settings_patch(crosspaste_ui_core::SettingsPatch {
                        enable_remote_show_pairing_code: Some(v),
                        ..Default::default()
                    });
                }),
            )],
            0,
        ));
    }

    root.upcast()
}

/// Builds the Pairing v3 Initiator PIN input modal overlay and returns `(root, countdown_label)`.
pub fn build_initiator_pin_overlay(
    ctrl: &Rc<MainWindowController>,
    modal: &InitiatorPairingModalState,
) -> (gtk4::Widget, gtk4::Label) {
    let center = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    center.set_halign(gtk4::Align::Center);
    center.set_valign(gtk4::Align::Center);
    center.set_hexpand(true);
    center.set_vexpand(true);

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    card.add_css_class("cp-modal-card");
    card.set_size_request(340, -1);

    let title = gtk4::Label::new(Some(&ctrl.translate("pairing_v3_enter_pin_title")));
    title.add_css_class("cp-row-title");
    title.set_xalign(0.0);
    card.append(&title);

    let desc = gtk4::Label::new(Some(&ctrl.translate_arg(
        "pairing_v3_enter_pin_desc",
        "device",
        &modal.peer_name,
    )));
    desc.add_css_class("cp-row-subtitle");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    card.append(&desc);

    if !modal.fingerprint.is_empty() {
        let fp = gtk4::Label::new(Some(&ctrl.translate_arg(
            "pairing_v3_key_fingerprint",
            "fingerprint",
            &modal.fingerprint,
        )));
        fp.add_css_class("cp-mono-box");
        fp.set_xalign(0.0);
        card.append(&fp);
    }

    let countdown_lbl = gtk4::Label::new(None);
    countdown_lbl.add_css_class("cp-muted");
    countdown_lbl.set_xalign(0.0);
    update_pairing_countdown_label(ctrl, &countdown_lbl, modal.pin_expires_at);
    card.append(&countdown_lbl);

    let pin_entry = gtk4::Entry::new();
    pin_entry.set_placeholder_text(Some("000000"));
    pin_entry.set_max_length(6);
    pin_entry.set_sensitive(!modal.submitting);
    {
        let c = ctrl.clone();
        let sid = modal.session_id.clone();
        pin_entry.connect_activate(move |entry| {
            let pin = entry.text().trim().to_owned();
            if pin.len() == 6 {
                c.spawn_submit_pairing_pin(sid.clone(), pin);
            }
        });
    }
    card.append(&pin_entry);
    if !modal.submitting {
        let entry_weak = pin_entry.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(entry) = entry_weak.upgrade() {
                entry.grab_focus();
            }
        });
    }

    if let Some(err) = &modal.error_message {
        let err_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        err_box.add_css_class("cp-alert-card-error");
        let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(err)));
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        err_box.append(&lbl);
        card.append(&err_box);
    }

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    btn_row.set_halign(gtk4::Align::End);
    btn_row.set_margin_top(4);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-tonal-btn");
    {
        let c = ctrl.clone();
        cancel_btn.connect_clicked(move |_| c.close_initiator_modal());
    }
    btn_row.append(&cancel_btn);

    match modal.recovery {
        PairingV3Recovery::RefreshOffer | PairingV3Recovery::RetryCommit => {
            let retry_btn = gtk4::Button::with_label(&ctrl.translate("retry"));
            retry_btn.add_css_class("cp-tonal-btn");
            let c = ctrl.clone();
            let sid = modal.session_id.clone();
            retry_btn.connect_clicked(move |_| c.spawn_recover_pairing(sid.clone()));
            btn_row.append(&retry_btn);
        }
        PairingV3Recovery::Restart | PairingV3Recovery::RetryStart => {
            let restart_btn = gtk4::Button::with_label(&ctrl.translate("restart"));
            restart_btn.add_css_class("cp-tonal-btn");
            let c = ctrl.clone();
            let sid = modal.session_id.clone();
            let peer_id = modal.peer_app_instance_id.clone();
            restart_btn
                .connect_clicked(move |_| c.spawn_restart_pairing(sid.clone(), peer_id.clone()));
            btn_row.append(&restart_btn);
        }
        PairingV3Recovery::None => {}
    }

    let confirm_btn = gtk4::Button::with_label(&ctrl.translate("confirm"));
    confirm_btn.add_css_class("cp-primary-btn");
    confirm_btn.set_sensitive(!modal.submitting);
    {
        let c = ctrl.clone();
        let sid = modal.session_id.clone();
        let entry_c = pin_entry.clone();
        confirm_btn.connect_clicked(move |_| {
            let pin = entry_c.text().trim().to_owned();
            if pin.len() == 6 {
                c.spawn_submit_pairing_pin(sid.clone(), pin);
            } else {
                c.show_toast(
                    &c.translate("pairing_v3_incorrect_pin"),
                    None,
                    NotificationMessageType::Warning,
                    2_500,
                );
            }
        });
    }
    btn_row.append(&confirm_btn);

    card.append(&btn_row);
    center.append(&card);
    (center.upcast(), countdown_lbl)
}

/// Builds the Pairing v3 Acceptor PIN display overlay and returns `(root, countdown_label)`.
pub fn build_acceptor_pin_overlay(
    ctrl: &Rc<MainWindowController>,
    session: &PairingSessionViewModel,
) -> (gtk4::Widget, gtk4::Label) {
    let center = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    center.set_halign(gtk4::Align::Center);
    center.set_valign(gtk4::Align::Center);
    center.set_hexpand(true);
    center.set_vexpand(true);

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    card.add_css_class("cp-modal-card");
    card.set_size_request(340, -1);

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title = gtk4::Label::new(Some(&sanitize_for_gtk_label(&session.peer_display_name)));
    title.add_css_class("cp-row-title");
    title.set_hexpand(true);
    title.set_xalign(0.0);
    header.append(&title);
    header.append(&status_pill(
        &ctrl.pairing_state_text(session.state),
        "cp-status-info",
    ));
    card.append(&header);

    if let Some(pin) = &session.pin {
        let pin_lbl = gtk4::Label::new(Some(pin));
        pin_lbl.add_css_class("cp-pin-display");
        pin_lbl.set_halign(gtk4::Align::Center);
        pin_lbl.set_selectable(true);
        card.append(&pin_lbl);
    }

    if !session.peer_key_fingerprint_display.is_empty() {
        let fp = gtk4::Label::new(Some(&ctrl.translate_arg(
            "pairing_v3_key_fingerprint",
            "fingerprint",
            &session.peer_key_fingerprint_display,
        )));
        fp.add_css_class("cp-mono-box");
        fp.set_xalign(0.0);
        card.append(&fp);
    }

    let countdown_lbl = gtk4::Label::new(None);
    countdown_lbl.add_css_class("cp-muted");
    countdown_lbl.set_halign(gtk4::Align::Center);
    update_pairing_countdown_label(ctrl, &countdown_lbl, session.pin_expires_at);
    card.append(&countdown_lbl);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    btn_row.set_halign(gtk4::Align::End);
    btn_row.set_margin_top(4);

    let reject_btn = gtk4::Button::with_label(&ctrl.translate("pairing_v3_reject"));
    reject_btn.add_css_class("cp-destructive-btn");
    {
        let c = ctrl.clone();
        let sid = session.session_id.clone();
        reject_btn.connect_clicked(move |_| {
            *c.dismissed_acceptor_session_id.borrow_mut() = Some(sid.clone());
            if let Some(h) = c.lifecycle.active_host() {
                let sid_c = sid.clone();
                std::thread::spawn(move || {
                    let _ = h.pairing_v3_reject(&sid_c);
                });
            }
            c.render_token_overlay();
        });
    }

    let dismiss_btn = gtk4::Button::with_label(&ctrl.translate("pairing_v3_dismiss"));
    dismiss_btn.add_css_class("cp-tonal-btn");
    {
        let c = ctrl.clone();
        let sid = session.session_id.clone();
        dismiss_btn.connect_clicked(move |_| {
            *c.dismissed_acceptor_session_id.borrow_mut() = Some(sid.clone());
            if let Some(h) = c.lifecycle.active_host() {
                let sid_c = sid.clone();
                std::thread::spawn(move || {
                    let _ = h.pairing_v3_dismiss(&sid_c);
                });
            }
            c.render_token_overlay();
        });
    }

    btn_row.append(&reject_btn);
    btn_row.append(&dismiss_btn);
    card.append(&btn_row);

    center.append(&card);
    (center.upcast(), countdown_lbl)
}

/// Updates a Pairing v3 countdown label in place without rebuilding the surrounding overlay.
pub fn update_pairing_countdown_label(
    ctrl: &MainWindowController,
    label: &gtk4::Label,
    expires_at_ms: i64,
) {
    let now_ms = now_epoch_ms();
    if expires_at_ms > now_ms {
        let secs = ((expires_at_ms - now_ms + 999) / 1000).max(0);
        label.set_text(&ctrl.translate_arg("pairing_v3_expires_in", "seconds", &secs.to_string()));
        label.set_visible(true);
    } else {
        label.set_visible(false);
    }
}

fn info_kv_row(label: &str, value: &str) -> gtk4::Widget {
    let val_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(value)));
    val_lbl.add_css_class("cp-row-subtitle");
    val_lbl.set_selectable(true);
    val_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
    val_lbl.set_max_width_chars(28);
    setting_list_item(None, label, None, Some(val_lbl.upcast()), false, None)
}

fn show_current_device_dialog(
    ctrl: &Rc<MainWindowController>,
    local: &crosspaste_ui_core::LocalDeviceViewModel,
) {
    let dialog = gtk4::Window::builder()
        .transient_for(&ctrl.window)
        .modal(true)
        .title(ctrl.translate("current_device"))
        .default_width(380)
        .resizable(false)
        .build();
    dialog.add_css_class("cp-main-window");

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.set_margin_top(16);
    root.set_margin_bottom(16);
    root.set_margin_start(16);
    root.set_margin_end(16);

    let rows = vec![
        info_kv_row(&ctrl.translate("device_name"), &local.device_name),
        info_kv_row(&ctrl.translate("user_name"), &local.user_name),
        info_kv_row(
            &ctrl.translate("os"),
            &format!("{} {}", local.platform_display_name, local.platform_version),
        ),
        info_kv_row(&ctrl.translate("arch"), &local.arch),
        info_kv_row(&ctrl.translate("app_version"), &local.app_version),
        info_kv_row(&ctrl.translate("port"), &local.port.to_string()),
        info_kv_row(&ctrl.translate("device_id"), &local.device_id),
    ];
    root.append(&setting_section_card(rows, 14));

    let close_btn = gtk4::Button::with_label(&ctrl.translate("confirm"));
    close_btn.add_css_class("cp-primary-btn");
    close_btn.set_halign(gtk4::Align::End);
    let dlg_c = dialog.clone();
    close_btn.connect_clicked(move |_| dlg_c.close());
    root.append(&close_btn);

    dialog.set_child(Some(&root));
    dialog.present();
}

fn show_add_device_dialog(ctrl: &Rc<MainWindowController>) {
    let dialog = gtk4::Window::builder()
        .transient_for(&ctrl.window)
        .modal(true)
        .title(ctrl.translate("add_device_manually"))
        .default_width(360)
        .resizable(false)
        .build();
    dialog.add_css_class("cp-main-window");

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.set_margin_top(18);
    root.set_margin_bottom(18);
    root.set_margin_start(18);
    root.set_margin_end(18);

    let desc = gtk4::Label::new(Some(&ctrl.translate("add_device_manually_desc")));
    desc.add_css_class("cp-row-subtitle");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    root.append(&desc);

    let ip_entry = gtk4::Entry::new();
    ip_entry.set_placeholder_text(Some("192.168.1.100"));
    root.append(&ip_entry);

    let port_entry = gtk4::Entry::new();
    port_entry.set_placeholder_text(Some("13129"));
    port_entry.set_text("13129");
    root.append(&port_entry);

    let err_lbl = gtk4::Label::new(None);
    err_lbl.add_css_class("cp-row-subtitle");
    err_lbl.add_css_class("cp-error-text");
    err_lbl.set_xalign(0.0);
    err_lbl.set_visible(false);
    root.append(&err_lbl);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-tonal-btn");
    let dlg_cancel = dialog.clone();
    cancel_btn.connect_clicked(move |_| dlg_cancel.close());

    let add_btn = gtk4::Button::with_label(&ctrl.translate("add"));
    add_btn.add_css_class("cp-primary-btn");
    {
        let c = ctrl.clone();
        let dlg_ok = dialog.clone();
        let ip_e = ip_entry.clone();
        let port_e = port_entry.clone();
        let err_c = err_lbl.clone();
        add_btn.connect_clicked(move |_| {
            let ip = ip_e.text().trim().to_owned();
            let port_str = port_e.text().trim().to_owned();
            if !is_valid_ipv4(&ip) || !is_valid_port(&port_str) {
                err_c.set_text(&c.translate("add_device_check_address"));
                err_c.set_visible(true);
                return;
            }
            if let Ok(port) = port_str.parse::<u16>() {
                dlg_ok.close();
                c.spawn_add_device_manually(ip, port);
            }
        });
    }

    actions.append(&cancel_btn);
    actions.append(&add_btn);
    root.append(&actions);

    dialog.set_child(Some(&root));
    dialog.present();
}

fn show_edit_nickname_dialog(
    ctrl: &Rc<MainWindowController>,
    app_instance_id: String,
    current_nickname: String,
) {
    let dialog = gtk4::Window::builder()
        .transient_for(&ctrl.window)
        .modal(true)
        .title(ctrl.translate("nickname"))
        .default_width(340)
        .resizable(false)
        .build();
    dialog.add_css_class("cp-main-window");

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.set_margin_top(18);
    root.set_margin_bottom(18);
    root.set_margin_start(18);
    root.set_margin_end(18);

    let desc = gtk4::Label::new(Some(&ctrl.translate("nickname_desc")));
    desc.add_css_class("cp-row-subtitle");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    root.append(&desc);

    let entry = gtk4::Entry::new();
    entry.set_placeholder_text(Some(&ctrl.translate("nickname_hint")));
    entry.set_text(&current_nickname);
    root.append(&entry);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-tonal-btn");
    let dlg_c = dialog.clone();
    cancel_btn.connect_clicked(move |_| dlg_c.close());

    let save_btn = gtk4::Button::with_label(&ctrl.translate("save"));
    save_btn.add_css_class("cp-primary-btn");
    {
        let host = ctrl.lifecycle.active_host();
        let dlg_ok = dialog.clone();
        let e = entry.clone();
        save_btn.connect_clicked(move |_| {
            let trimmed = e.text().trim().to_owned();
            dlg_ok.close();
            if let Some(h) = host.clone() {
                let id = app_instance_id.clone();
                std::thread::spawn(move || {
                    let _ = h.update_device_note_name(&id, &trimmed);
                });
            }
        });
    }

    actions.append(&cancel_btn);
    actions.append(&save_btn);
    root.append(&actions);

    dialog.set_child(Some(&root));
    dialog.present();
}
