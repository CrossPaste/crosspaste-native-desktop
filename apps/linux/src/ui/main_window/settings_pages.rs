//! Settings Overview, Appearance, Pasteboard/Recording, Source Control, Network/Sync,
//! and Storage pages for the GTK4 Main Window (1:1 Kotlin parity).

use std::rc::Rc;

use crosspaste_ui_core::{
    MAX_SEARCH_WINDOW_HEIGHT, MIN_SEARCH_WINDOW_HEIGHT, NotificationMessageType,
    PastePanelButtonSize, SettingsPatch, SettingsSnapshot, ThemeMode, clean_time_options,
};
use gtk4::prelude::*;

use crate::icons::CrossPasteIcon;
use crate::main_window_model::{
    MainWindowRoute, compute_discovery_toggle, compute_network_interface_toggle,
    resolve_font_family_name,
};
use crate::ui::icons::icon_image;
use crate::ui::main_window::MainWindowController;
use crate::ui::main_window::widgets::{
    open_file_chooser_in_dir, open_folder_chooser, section_header, segmented_control,
    setting_list_item, setting_section_card, setting_switch_item, show_confirm_dialog, status_pill,
    wire_entry_commit_on_activate_and_blur,
};
use crate::ui::paste_card::sanitize_for_gtk_label;

pub fn build_settings_overview_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let palette = ctrl.palette.get();
    let settings = ctrl.settings.borrow().clone();
    let locales = ctrl.supported_locales();
    let current_locale = ctrl.locale_code.borrow().clone();

    // General section
    root.append(&section_header(&ctrl.translate("general"), 4, None));

    // Language dropdown
    let locale_labels: Vec<&str> = locales.iter().map(|l| l.display_name.as_str()).collect();
    let locale_dd = gtk4::DropDown::from_strings(&locale_labels);
    let selected_idx = locales
        .iter()
        .position(|l| l.code.eq_ignore_ascii_case(&current_locale))
        .unwrap_or(0);
    locale_dd.set_selected(selected_idx as u32);
    {
        let c = ctrl.clone();
        let locs = locales.clone();
        locale_dd.connect_selected_notify(move |dd| {
            let idx = dd.selected() as usize;
            if let Some(loc) = locs.get(idx)
                && !loc.code.eq_ignore_ascii_case(&c.locale_code.borrow())
            {
                c.set_locale(loc.code.clone());
            }
        });
    }

    let version_text = settings
        .as_ref()
        .map(|s| format!("v{}", s.app_version))
        .unwrap_or_default();

    let general_rows = vec![
        setting_list_item(
            Some((CrossPasteIcon::Language, palette.icon_colors.cyan)),
            &ctrl.translate("language"),
            None,
            Some(locale_dd.upcast()),
            false,
            None,
        ),
        {
            let c = ctrl.clone();
            setting_list_item(
                Some((CrossPasteIcon::Palette, palette.icon_colors.purple)),
                &ctrl.translate("appearance_settings"),
                Some(&ctrl.translate("appearance_settings_desc")),
                None,
                true,
                Some(Box::new(move || {
                    c.navigate(MainWindowRoute::AppearanceSettings, None)
                })),
            )
        },
        {
            let c = ctrl.clone();
            let auto_start = settings.as_ref().is_some_and(|s| s.enable_auto_start_up);
            setting_switch_item(
                Some((CrossPasteIcon::RocketLaunch, palette.icon_colors.rose)),
                &ctrl.translate("launch_at_startup"),
                None,
                auto_start,
                settings.is_some(),
                Box::new(move |checked| {
                    c.update_settings_patch(SettingsPatch {
                        enable_auto_start_up: Some(checked),
                        ..Default::default()
                    });
                }),
            )
        },
        {
            let c = ctrl.clone();
            setting_list_item(
                Some((CrossPasteIcon::Info, palette.icon_colors.blue)),
                &ctrl.translate("about"),
                Some(&version_text),
                None,
                true,
                Some(Box::new(move || c.navigate(MainWindowRoute::About, None))),
            )
        },
    ];
    root.append(&setting_section_card(general_rows, 50));

    // Clipboard section (Recording, Sync, Storage)
    root.append(&section_header(&ctrl.translate("pasteboard"), 14, None));
    let clipboard_rows = vec![
        {
            let c = ctrl.clone();
            setting_list_item(
                Some((CrossPasteIcon::ContentPaste, palette.icon_colors.indigo)),
                &ctrl.translate("pasteboard_settings"),
                Some(&ctrl.translate("pasteboard_settings_desc")),
                None,
                true,
                Some(Box::new(move || {
                    c.navigate(MainWindowRoute::PasteboardSettings, None)
                })),
            )
        },
        {
            let c = ctrl.clone();
            setting_list_item(
                Some((CrossPasteIcon::Sync, palette.icon_colors.green)),
                &ctrl.translate("network_settings"),
                Some(&ctrl.translate("network_settings_desc")),
                None,
                true,
                Some(Box::new(move || {
                    c.navigate(MainWindowRoute::NetworkSettings, None)
                })),
            )
        },
        {
            let c = ctrl.clone();
            setting_list_item(
                Some((CrossPasteIcon::Storage, palette.icon_colors.amber)),
                &ctrl.translate("storage_settings"),
                Some(&ctrl.translate("storage_settings_desc")),
                None,
                true,
                Some(Box::new(move || {
                    c.navigate(MainWindowRoute::StorageSettings, None)
                })),
            )
        },
    ];
    root.append(&setting_section_card(clipboard_rows, 50));

    root.upcast()
}

pub fn build_appearance_settings_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let palette = ctrl.palette.get();
    let Some(settings) = ctrl.settings.borrow().clone() else {
        return root.upcast();
    };

    // Theme + Font card
    let theme_labels = vec![
        ctrl.translate("light"),
        ctrl.translate("system"),
        ctrl.translate("dark"),
    ];
    let theme_idx = match settings.theme_mode {
        ThemeMode::Light => 0,
        ThemeMode::System => 1,
        ThemeMode::Dark => 2,
    };
    let theme_ctrl = {
        let c = ctrl.clone();
        segmented_control(
            &theme_labels,
            theme_idx,
            Rc::new(move |idx| {
                let mode = match idx {
                    0 => ThemeMode::Light,
                    2 => ThemeMode::Dark,
                    _ => ThemeMode::System,
                };
                c.update_settings_patch(SettingsPatch {
                    theme_mode: Some(mode),
                    ..Default::default()
                });
            }),
        )
    };

    let font_entry = gtk4::Entry::new();
    font_entry.set_width_chars(14);
    font_entry.set_placeholder_text(Some(&ctrl.translate("system")));
    let initial_font = resolve_font_family_name(&settings.font).unwrap_or_default();
    font_entry.set_text(&initial_font);
    {
        let c = ctrl.clone();
        wire_entry_commit_on_activate_and_blur(
            &font_entry,
            &initial_font,
            Box::new(move |text| {
                c.update_settings_patch(SettingsPatch {
                    font: Some(text),
                    ..Default::default()
                });
            }),
        );
    }

    let theme_font_rows = vec![
        setting_list_item(
            Some((CrossPasteIcon::Routine, palette.icon_colors.purple)),
            &ctrl.translate("theme"),
            None,
            Some(theme_ctrl.upcast()),
            false,
            None,
        ),
        setting_list_item(
            Some((CrossPasteIcon::FontDownload, palette.icon_colors.indigo)),
            &ctrl.translate("font"),
            None,
            Some(font_entry.upcast()),
            false,
            None,
        ),
    ];
    root.append(&setting_section_card(theme_font_rows, 50));

    // Search Window height slider with live preview
    root.append(&section_header(&ctrl.translate("search_window"), 12, None));
    let clamped_h = settings
        .search_window_height
        .clamp(MIN_SEARCH_WINDOW_HEIGHT, MAX_SEARCH_WINDOW_HEIGHT);
    let slider_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    slider_row.set_valign(gtk4::Align::Center);

    let scale = gtk4::Scale::with_range(
        gtk4::Orientation::Horizontal,
        f64::from(MIN_SEARCH_WINDOW_HEIGHT),
        f64::from(MAX_SEARCH_WINDOW_HEIGHT),
        1.0,
    );
    scale.set_value(f64::from(clamped_h));
    scale.set_draw_value(false);
    scale.set_size_request(140, -1);

    let val_lbl = gtk4::Label::new(Some(&clamped_h.to_string()));
    val_lbl.set_width_chars(4);
    val_lbl.set_xalign(1.0);

    {
        let c = ctrl.clone();
        let v_lbl = val_lbl.clone();
        scale.connect_value_changed(move |sc| {
            let h = sc.value().round() as u32;
            v_lbl.set_text(&h.to_string());
            c.preview_search_height(h);
        });
    }

    slider_row.append(&scale);
    slider_row.append(&val_lbl);

    let sw_rows = vec![setting_list_item(
        Some((CrossPasteIcon::Height, palette.icon_colors.blue)),
        &ctrl.translate("search_window_height"),
        None,
        Some(slider_row.upcast()),
        false,
        None,
    )];
    root.append(&setting_section_card(sw_rows, 50));

    // Paste Panel section
    root.append(&section_header(&ctrl.translate("paste_panel"), 12, None));
    let size_labels = vec![
        ctrl.translate("paste_panel_button_size_normal"),
        ctrl.translate("paste_panel_button_size_small"),
    ];
    let size_idx = match settings.paste_panel_button_size {
        PastePanelButtonSize::Normal => 0,
        PastePanelButtonSize::Small => 1,
    };
    let size_ctrl = {
        let c = ctrl.clone();
        segmented_control(
            &size_labels,
            size_idx,
            Rc::new(move |idx| {
                let sz = if idx == 1 {
                    PastePanelButtonSize::Small
                } else {
                    PastePanelButtonSize::Normal
                };
                c.update_settings_patch(SettingsPatch {
                    paste_panel_button_size: Some(sz),
                    ..Default::default()
                });
            }),
        )
    };

    let c_panel = ctrl.clone();
    let panel_rows = vec![
        setting_switch_item(
            Some((CrossPasteIcon::SmartButton, palette.icon_colors.indigo)),
            &ctrl.translate("show_paste_panel_button"),
            Some(&ctrl.translate("show_paste_panel_button_description")),
            settings.show_paste_panel_button,
            true,
            Box::new(move |checked| {
                c_panel.update_settings_patch(SettingsPatch {
                    show_paste_panel_button: Some(checked),
                    ..Default::default()
                });
            }),
        ),
        setting_list_item(
            Some((
                CrossPasteIcon::PhotoSizeSelectSmall,
                palette.icon_colors.amber,
            )),
            &ctrl.translate("paste_panel_button_size"),
            None,
            Some(size_ctrl.upcast()),
            false,
            None,
        ),
    ];
    root.append(&setting_section_card(panel_rows, 50));

    root.upcast()
}

pub fn build_pasteboard_settings_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let palette = ctrl.palette.get();
    let Some(settings) = ctrl.settings.borrow().clone() else {
        return root.upcast();
    };

    // Recording section
    root.append(&section_header(&ctrl.translate("recording"), 4, None));
    let c1 = ctrl.clone();
    let c2 = ctrl.clone();
    let c3 = ctrl.clone();
    let c4 = ctrl.clone();
    let recording_rows = vec![
        setting_switch_item(
            Some((CrossPasteIcon::ContentPaste, palette.icon_colors.indigo)),
            &ctrl.translate("clipboard_monitoring"),
            None,
            settings.enable_pasteboard_listening,
            true,
            Box::new(move |v| {
                let sound_enabled = c1
                    .settings
                    .borrow()
                    .as_ref()
                    .is_some_and(|s| s.enable_sound_effect);
                crate::sound::play_sound_if_enabled(
                    sound_enabled,
                    if v {
                        crate::sound::SoundEffect::EnablePasteboardListening
                    } else {
                        crate::sound::SoundEffect::DisablePasteboardListening
                    },
                );
                c1.update_settings_patch(SettingsPatch {
                    enable_pasteboard_listening: Some(v),
                    ..Default::default()
                });
            }),
        ),
        setting_switch_item(
            Some((CrossPasteIcon::Link, palette.icon_colors.blue)),
            &ctrl.translate("url_preview"),
            Some(&ctrl.translate("url_preview_desc")),
            settings.enable_url_preview,
            true,
            Box::new(move |v| {
                c2.update_settings_patch(SettingsPatch {
                    enable_url_preview: Some(v),
                    ..Default::default()
                });
            }),
        ),
        setting_switch_item(
            Some((CrossPasteIcon::MusicNote, palette.icon_colors.purple)),
            &ctrl.translate("sound_effect"),
            None,
            settings.enable_sound_effect,
            true,
            Box::new(move |v| {
                c3.update_settings_patch(SettingsPatch {
                    enable_sound_effect: Some(v),
                    ..Default::default()
                });
            }),
        ),
        setting_list_item(
            Some((CrossPasteIcon::Block, palette.icon_colors.red)),
            &ctrl.translate("source_control_settings"),
            Some(&ctrl.translate("source_control_settings_desc")),
            None,
            true,
            Some(Box::new(move || {
                c4.navigate(MainWindowRoute::SourceControl, None)
            })),
        ),
    ];
    root.append(&setting_section_card(recording_rows, 50));

    // Pasting section
    root.append(&section_header(&ctrl.translate("pasting"), 12, None));
    let c5 = ctrl.clone();
    let pasting_rows = vec![setting_switch_item(
        Some((CrossPasteIcon::Stacks, palette.icon_colors.cyan)),
        &ctrl.translate("paste_primary_type_only"),
        Some(&ctrl.translate("paste_primary_type_only_desc")),
        settings.paste_primary_type_only,
        true,
        Box::new(move |v| {
            c5.update_settings_patch(SettingsPatch {
                paste_primary_type_only: Some(v),
                ..Default::default()
            });
        }),
    )];
    root.append(&setting_section_card(pasting_rows, 50));

    // Size Limits section (shared helper)
    root.append(&build_size_limits_section(ctrl, &settings));

    root.upcast()
}

pub fn build_source_control_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let palette = ctrl.palette.get();
    let Some(settings) = ctrl.settings.borrow().clone() else {
        return root.upcast();
    };

    // Linux WM_CLASS note
    let note = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    note.add_css_class("cp-alert-card-info");
    let note_lbl = gtk4::Label::new(Some(&ctrl.translate("source_exclusion_linux_wmclass_note")));
    note_lbl.set_wrap(true);
    note_lbl.set_xalign(0.0);
    note.append(&note_lbl);
    root.append(&note);

    // Excluded apps header + Add app button
    let add_app_btn = gtk4::Button::with_label(&ctrl.translate("source_exclusion_add_app"));
    add_app_btn.add_css_class("cp-tonal-btn");
    {
        let c = ctrl.clone();
        add_app_btn.connect_clicked(move |_| show_exclude_app_dialog(&c));
    }
    root.append(&section_header(
        &ctrl.translate("source_control_settings"),
        8,
        Some(add_app_btn.upcast_ref()),
    ));

    if settings.source_exclusions.is_empty() {
        let empty = gtk4::Label::new(Some(&ctrl.translate("source_exclusion_empty")));
        empty.add_css_class("cp-muted");
        empty.set_xalign(0.0);
        empty.set_margin_start(6);
        root.append(&empty);
    } else {
        let mut rows = Vec::new();
        for app in &settings.source_exclusions {
            let rm_btn = gtk4::Button::new();
            rm_btn.add_css_class("cp-main-icon-btn");
            rm_btn.set_tooltip_text(Some(&ctrl.translate("source_exclusion_remove")));
            rm_btn.set_child(Some(&icon_image(CrossPasteIcon::Close, 16)));
            {
                let c = ctrl.clone();
                let current = settings.source_exclusions.clone();
                let target = app.clone();
                rm_btn.connect_clicked(move |_| {
                    let mut next = current.clone();
                    next.retain(|x| x != &target);
                    c.update_settings_patch(SettingsPatch {
                        source_exclusions: Some(next),
                        ..Default::default()
                    });
                });
            }
            rows.push(setting_list_item(
                Some((CrossPasteIcon::Block, palette.icon_colors.red)),
                app,
                None,
                Some(rm_btn.upcast()),
                false,
                None,
            ));
        }
        root.append(&setting_section_card(rows, 50));
    }

    // Match rules (patterns)
    root.append(&section_header(
        &ctrl.translate("source_exclusion_patterns"),
        14,
        None,
    ));
    let pat_desc = gtk4::Label::new(Some(&ctrl.translate("source_exclusion_patterns_desc")));
    pat_desc.add_css_class("cp-row-subtitle");
    pat_desc.set_xalign(0.0);
    pat_desc.set_margin_start(4);
    root.append(&pat_desc);

    let add_pat_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let pat_entry = gtk4::Entry::new();
    pat_entry.set_hexpand(true);
    pat_entry.set_placeholder_text(Some(&ctrl.translate("source_exclusion_pattern_hint")));
    let pat_add_btn = gtk4::Button::with_label(&ctrl.translate("add"));
    pat_add_btn.add_css_class("cp-primary-btn");
    {
        let c = ctrl.clone();
        let entry = pat_entry.clone();
        let existing = settings.source_exclusion_patterns.clone();
        pat_add_btn.connect_clicked(move |_| {
            let val = entry.text().trim().to_owned();
            if val.is_empty() {
                return;
            }
            let mut next = existing.clone();
            if !next.iter().any(|p| p.eq_ignore_ascii_case(&val)) {
                next.push(val);
                c.update_settings_patch(SettingsPatch {
                    source_exclusion_patterns: Some(next),
                    ..Default::default()
                });
            }
        });
    }
    add_pat_row.append(&pat_entry);
    add_pat_row.append(&pat_add_btn);
    root.append(&add_pat_row);

    if !settings.source_exclusion_patterns.is_empty() {
        let mut pat_rows = Vec::new();
        for pat in &settings.source_exclusion_patterns {
            let rm_btn = gtk4::Button::new();
            rm_btn.add_css_class("cp-main-icon-btn");
            rm_btn.set_child(Some(&icon_image(CrossPasteIcon::Close, 16)));
            {
                let c = ctrl.clone();
                let current = settings.source_exclusion_patterns.clone();
                let target = pat.clone();
                rm_btn.connect_clicked(move |_| {
                    let mut next = current.clone();
                    next.retain(|x| x != &target);
                    c.update_settings_patch(SettingsPatch {
                        source_exclusion_patterns: Some(next),
                        ..Default::default()
                    });
                });
            }
            pat_rows.push(setting_list_item(
                None,
                pat,
                None,
                Some(rm_btn.upcast()),
                false,
                None,
            ));
        }
        root.append(&setting_section_card(pat_rows, 14));
    }

    root.upcast()
}

fn show_exclude_app_dialog(ctrl: &Rc<MainWindowController>) {
    let dialog = gtk4::Window::builder()
        .transient_for(&ctrl.window)
        .modal(true)
        .title(ctrl.translate("source_exclusion_pick_title"))
        .default_width(380)
        .default_height(380)
        .resizable(false)
        .build();
    dialog.add_css_class("cp-main-window");

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.set_margin_top(16);
    root.set_margin_bottom(16);
    root.set_margin_start(16);
    root.set_margin_end(16);

    let desc = gtk4::Label::new(Some(&ctrl.translate("source_exclusion_pick_desc")));
    desc.add_css_class("cp-row-subtitle");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    root.append(&desc);

    let existing = ctrl
        .settings
        .borrow()
        .as_ref()
        .map(|s| s.source_exclusions.clone())
        .unwrap_or_default();
    let mut candidate_set = std::collections::BTreeSet::new();
    for s in ctrl.distinct_sources.borrow().iter() {
        candidate_set.insert(s.clone());
    }
    for s in crate::x11_window::list_running_x11_app_names(std::process::id()) {
        candidate_set.insert(s);
    }
    if let Some(host) = ctrl.lifecycle.active_host() {
        for s in host.list_running_app_names() {
            candidate_set.insert(s);
        }
    }
    let candidates: Vec<String> = candidate_set
        .into_iter()
        .filter(|s| !existing.iter().any(|e| e == s))
        .collect();

    let scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .build();
    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);

    if candidates.is_empty() {
        let lbl = gtk4::Label::new(Some(&ctrl.translate("source_exclusion_no_candidates")));
        lbl.add_css_class("cp-muted");
        lbl.set_margin_top(20);
        list_box.append(&lbl);
    } else {
        let mut rows = Vec::new();
        for cand in candidates {
            let c = ctrl.clone();
            let dlg_c = dialog.clone();
            let existing_c = existing.clone();
            let cand_c = cand.clone();
            rows.push(setting_list_item(
                None,
                &cand,
                None,
                None,
                false,
                Some(Box::new(move || {
                    let mut next = existing_c.clone();
                    next.push(cand_c.clone());
                    c.update_settings_patch(SettingsPatch {
                        source_exclusions: Some(next),
                        ..Default::default()
                    });
                    dlg_c.close();
                })),
            ));
        }
        list_box.append(&setting_section_card(rows, 14));
    }
    scroll.set_child(Some(&list_box));
    root.append(&scroll);

    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let browse_btn = gtk4::Button::with_label(&ctrl.translate("source_exclusion_browse"));
    browse_btn.add_css_class("cp-tonal-btn");
    {
        let c = ctrl.clone();
        let dlg_c = dialog.clone();
        let existing_c = existing.clone();
        browse_btn.connect_clicked(move |_| {
            let c2 = c.clone();
            let dlg2 = dlg_c.clone();
            let mut next = existing_c.clone();
            open_file_chooser_in_dir(
                &dlg_c,
                &c.translate("source_exclusion_add_app"),
                &c.translate("confirm"),
                &c.translate("cancel"),
                Some(("Desktop Entry (*.desktop)", "*.desktop")),
                Some(std::path::Path::new("/usr/share/applications")),
                Box::new(move |path| {
                    let path_ref = std::path::Path::new(&path);
                    let resolved = c2
                        .lifecycle
                        .active_host()
                        .and_then(|host| host.resolve_linux_desktop_source(path_ref))
                        .or_else(|| {
                            let file_name = path_ref.file_name()?.to_str()?;
                            let content = std::fs::read_to_string(path_ref).ok()?;
                            let name = crosspaste_ui_core::parse_linux_desktop_source_name(
                                &content, file_name,
                            );
                            (!name.trim().is_empty()).then_some(name)
                        });
                    if let Some(app_name) = resolved {
                        if !next.iter().any(|x| x == &app_name) {
                            next.push(app_name);
                            c2.update_settings_patch(SettingsPatch {
                                source_exclusions: Some(next),
                                ..Default::default()
                            });
                        }
                        dlg2.close();
                    } else {
                        c2.show_toast(
                            &c2.translate("source_exclusion_add_app_invalid"),
                            Some(&c2.translate("source_exclusion_add_app_invalid_desc")),
                            NotificationMessageType::Warning,
                            3_500,
                        );
                    }
                }),
            );
        });
    }

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);

    let close_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    close_btn.add_css_class("cp-tonal-btn");
    let dlg_close = dialog.clone();
    close_btn.connect_clicked(move |_| dlg_close.close());

    footer.append(&browse_btn);
    footer.append(&spacer);
    footer.append(&close_btn);
    root.append(&footer);

    dialog.set_child(Some(&root));
    dialog.present();
}

pub fn build_network_settings_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let palette = ctrl.palette.get();
    let Some(settings) = ctrl.settings.borrow().clone() else {
        return root.upcast();
    };

    // Sync options card
    root.append(&section_header(&ctrl.translate("sync_settings"), 4, None));

    let port_entry = gtk4::Entry::new();
    port_entry.set_width_chars(7);
    let initial_port = settings.port.to_string();
    port_entry.set_text(&initial_port);
    {
        let c = ctrl.clone();
        wire_entry_commit_on_activate_and_blur(
            &port_entry,
            &initial_port,
            Box::new(move |text| {
                if let Ok(port) = text.parse::<u16>()
                    && port >= 1024
                {
                    c.update_settings_patch(SettingsPatch {
                        port: Some(port),
                        ..Default::default()
                    });
                }
            }),
        );
    }

    let ifaces = ctrl
        .network_interfaces
        .borrow()
        .as_ref()
        .map(|s| s.interfaces.clone())
        .unwrap_or_default();
    let available_iface_names: Vec<String> = ifaces.iter().map(|i| i.name.clone()).collect();

    let c_disc = ctrl.clone();
    let avail_for_disc = available_iface_names.clone();
    let c_rem = ctrl.clone();
    let c_enc = ctrl.clone();
    let c_rel = ctrl.clone();
    let c_pull = ctrl.clone();
    let c_write = ctrl.clone();

    let sync_rows = vec![
        setting_list_item(
            Some((CrossPasteIcon::DeviceHub, palette.icon_colors.blue)),
            &ctrl.translate("port"),
            None,
            Some(port_entry.upcast()),
            false,
            None,
        ),
        setting_switch_item(
            Some((CrossPasteIcon::WifiFind, palette.icon_colors.cyan)),
            &ctrl.translate("allow_discovery_by_new_devices"),
            None,
            settings.enable_discovery,
            true,
            Box::new(move |v| {
                let (next_ifaces, next_disc) = compute_discovery_toggle(&avail_for_disc, v);
                c_disc.update_settings_patch(SettingsPatch {
                    enable_discovery: Some(next_disc),
                    use_network_interfaces: Some(next_ifaces),
                    ..Default::default()
                });
            }),
        ),
        setting_switch_item(
            Some((CrossPasteIcon::VpnKey, palette.icon_colors.purple)),
            &ctrl.translate("allow_remote_show_pairing_code"),
            None,
            settings.enable_remote_show_pairing_code,
            true,
            Box::new(move |v| {
                c_rem.update_settings_patch(SettingsPatch {
                    enable_remote_show_pairing_code: Some(v),
                    ..Default::default()
                });
            }),
        ),
        setting_switch_item(
            Some((CrossPasteIcon::Shield, palette.icon_colors.green)),
            &ctrl.translate("encrypted_sync"),
            None,
            settings.enable_encrypt_sync,
            true,
            Box::new(move |v| {
                c_enc.update_settings_patch(SettingsPatch {
                    enable_encrypt_sync: Some(v),
                    ..Default::default()
                });
            }),
        ),
        setting_switch_item(
            Some((CrossPasteIcon::Share, palette.icon_colors.yellow)),
            &ctrl.translate("enable_clipboard_relay"),
            None,
            settings.enable_clipboard_relay,
            true,
            Box::new(move |v| {
                c_rel.update_settings_patch(SettingsPatch {
                    enable_clipboard_relay: Some(v),
                    ..Default::default()
                });
            }),
        ),
        setting_switch_item(
            Some((CrossPasteIcon::Sync, palette.icon_colors.indigo)),
            &ctrl.translate("auto_pull_missed_pastes"),
            None,
            settings.enable_auto_paste_pull,
            true,
            Box::new(move |v| {
                c_pull.update_settings_patch(SettingsPatch {
                    enable_auto_paste_pull: Some(v),
                    ..Default::default()
                });
            }),
        ),
        setting_switch_item(
            Some((CrossPasteIcon::ContentPaste, palette.icon_colors.amber)),
            &ctrl.translate("auto_pull_write_clipboard"),
            None,
            settings.enable_auto_pull_write_clipboard,
            settings.enable_auto_paste_pull,
            Box::new(move |v| {
                c_write.update_settings_patch(SettingsPatch {
                    enable_auto_pull_write_clipboard: Some(v),
                    ..Default::default()
                });
            }),
        ),
    ];
    root.append(&setting_section_card(sync_rows, 50));

    // Network interfaces picker
    root.append(&section_header(&ctrl.translate("local_devices"), 12, None));
    if ifaces.is_empty() {
        let lbl = gtk4::Label::new(Some(&ctrl.translate("no_network_interface_available")));
        lbl.add_css_class("cp-muted");
        lbl.set_xalign(0.0);
        lbl.set_margin_start(6);
        root.append(&lbl);
    } else {
        let mut iface_rows = Vec::new();
        for iface in ifaces {
            let selected = settings.use_network_interfaces.contains(&iface.name);
            let sub = format!("{}/{}", iface.host_address, iface.network_prefix_length);
            let check = gtk4::CheckButton::new();
            check.set_active(selected);
            {
                let c = ctrl.clone();
                let current_sel = settings.use_network_interfaces.clone();
                let name = iface.name.clone();
                check.connect_toggled(move |cb| {
                    let (next, enable_discovery) =
                        compute_network_interface_toggle(&current_sel, &name, cb.is_active());
                    c.update_settings_patch(SettingsPatch {
                        use_network_interfaces: Some(next),
                        enable_discovery: Some(enable_discovery),
                        ..Default::default()
                    });
                });
            }

            let trailing = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            if iface.is_likely_virtual {
                trailing.append(&status_pill(
                    &ctrl.translate("virtual"),
                    "cp-status-neutral",
                ));
            }
            trailing.append(&check);
            iface_rows.push(setting_list_item(
                None,
                &iface.name,
                Some(&sub),
                Some(trailing.upcast()),
                false,
                None,
            ));
        }
        root.append(&setting_section_card(iface_rows, 14));
    }

    // Content types to sync
    root.append(&section_header(
        &ctrl.translate("sync_content_types"),
        12,
        None,
    ));
    type SyncPatchBuilder = fn(bool) -> SettingsPatch;
    let type_switches: [(&str, bool, SyncPatchBuilder); 7] = [
        ("sync_text", settings.enable_sync_text, |v| SettingsPatch {
            enable_sync_text: Some(v),
            ..Default::default()
        }),
        ("sync_url", settings.enable_sync_url, |v| SettingsPatch {
            enable_sync_url: Some(v),
            ..Default::default()
        }),
        ("sync_html", settings.enable_sync_html, |v| SettingsPatch {
            enable_sync_html: Some(v),
            ..Default::default()
        }),
        ("sync_rtf", settings.enable_sync_rtf, |v| SettingsPatch {
            enable_sync_rtf: Some(v),
            ..Default::default()
        }),
        ("sync_image", settings.enable_sync_image, |v| {
            SettingsPatch {
                enable_sync_image: Some(v),
                ..Default::default()
            }
        }),
        ("sync_file", settings.enable_sync_file, |v| SettingsPatch {
            enable_sync_file: Some(v),
            ..Default::default()
        }),
        ("sync_color", settings.enable_sync_color, |v| {
            SettingsPatch {
                enable_sync_color: Some(v),
                ..Default::default()
            }
        }),
    ];
    let mut type_rows = Vec::new();
    for (key, checked, make_patch) in type_switches {
        let c = ctrl.clone();
        type_rows.push(setting_switch_item(
            None,
            &ctrl.translate(key),
            None,
            checked,
            true,
            Box::new(move |v| c.update_settings_patch(make_patch(v))),
        ));
    }

    // Max sync file size limit
    let c_lim = ctrl.clone();
    type_rows.push(setting_switch_item(
        None,
        &ctrl.translate("sync_file_size_limit"),
        None,
        settings.enabled_sync_file_size_limit,
        true,
        Box::new(move |v| {
            c_lim.update_settings_patch(SettingsPatch {
                enabled_sync_file_size_limit: Some(v),
                ..Default::default()
            });
        }),
    ));
    if settings.enabled_sync_file_size_limit {
        let spin = gtk4::SpinButton::with_range(0.0, 10240.0, 10.0);
        spin.set_value(settings.max_sync_file_size_mib.max(0) as f64);
        let c_sz = ctrl.clone();
        spin.connect_value_changed(move |sp| {
            c_sz.update_settings_patch(SettingsPatch {
                max_sync_file_size_mib: Some(sp.value_as_int() as i64),
                ..Default::default()
            });
        });
        let unit_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        unit_box.append(&spin);
        let mb = gtk4::Label::new(Some("MB"));
        mb.add_css_class("cp-muted");
        unit_box.append(&mb);
        type_rows.push(setting_list_item(
            None,
            &ctrl.translate("max_sync_file_size"),
            None,
            Some(unit_box.upcast()),
            false,
            None,
        ));
    }
    root.append(&setting_section_card(type_rows, 14));

    // Blocked devices section
    root.append(&section_header(&ctrl.translate("blacklist"), 12, None));
    let blocked = ctrl
        .devices
        .borrow()
        .as_ref()
        .map(|s| s.blocked_devices.clone())
        .unwrap_or_default();
    if blocked.is_empty() {
        let lbl = gtk4::Label::new(Some(&ctrl.translate("no_blocked_devices")));
        lbl.add_css_class("cp-muted");
        lbl.set_xalign(0.0);
        lbl.set_margin_start(6);
        root.append(&lbl);
    } else {
        let mut bl_rows = Vec::new();
        for dev in blocked {
            let unblock_btn = gtk4::Button::with_label(&ctrl.translate("remove_blacklist"));
            unblock_btn.add_css_class("cp-tonal-btn");
            let host = ctrl.lifecycle.active_host();
            let id = dev.app_instance_id.clone();
            unblock_btn.connect_clicked(move |_| {
                if let Some(h) = host.clone() {
                    let id_c = id.clone();
                    std::thread::spawn(move || {
                        let _ = h.unblock_device(&id_c);
                    });
                }
            });
            bl_rows.push(setting_list_item(
                Some((CrossPasteIcon::Block, palette.icon_colors.red)),
                &dev.device_name,
                Some(&dev.platform_display_name),
                Some(unblock_btn.upcast()),
                false,
                None,
            ));
        }
        root.append(&setting_section_card(bl_rows, 50));
    }

    root.upcast()
}

pub fn build_storage_settings_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let palette = ctrl.palette.get();
    let Some(settings) = ctrl.settings.borrow().clone() else {
        return root.upcast();
    };

    // Storage directory + migration
    root.append(&section_header(
        &ctrl.translate("storage_directory"),
        4,
        None,
    ));
    let path_badge = if settings.use_default_storage_path {
        ctrl.translate("storage_path_default")
    } else {
        ctrl.translate("storage_path_custom")
    };
    let change_btn = gtk4::Button::with_label(&if ctrl.is_migrating.get() {
        ctrl.translate("loading")
    } else {
        ctrl.translate("change")
    });
    change_btn.add_css_class("cp-tonal-btn");
    change_btn.set_sensitive(!ctrl.is_migrating.get());
    {
        let c = ctrl.clone();
        change_btn.connect_clicked(move |_| {
            let c2 = c.clone();
            open_folder_chooser(
                &c.window,
                &c.translate("storage_migration_title"),
                &c.translate("confirm"),
                &c.translate("cancel"),
                Box::new(move |target_path| {
                    let check_err = c2
                        .lifecycle
                        .active_host()
                        .and_then(|h| h.check_storage_migration_path(target_path.clone()).ok())
                        .flatten();
                    if let Some(err_key) = check_err {
                        c2.show_toast(
                            &c2.translate(&err_key),
                            None,
                            NotificationMessageType::Warning,
                            3_500,
                        );
                        return;
                    }
                    let c3 = c2.clone();
                    let path_c = target_path.clone();
                    show_confirm_dialog(
                        &c2.window,
                        &c2.translate("storage_migration_title"),
                        &format!(
                            "{}\n{}: {}",
                            c2.translate("storage_migration_desc"),
                            c2.translate("storage_migration_path"),
                            target_path
                        ),
                        &c2.translate("cancel"),
                        &c2.translate("confirm"),
                        false,
                        Box::new(move || c3.spawn_migrate_storage(path_c)),
                    );
                }),
            );
        });
    }
    let dir_rows = vec![setting_list_item(
        Some((CrossPasteIcon::Folder, palette.icon_colors.amber)),
        &path_badge,
        Some(&settings.effective_storage_path),
        Some(change_btn.upcast()),
        false,
        None,
    )];
    root.append(&setting_section_card(dir_rows, 50));

    // Storage statistics + Clear untagged
    let clear_btn = gtk4::Button::with_label(&ctrl.translate("clear_now"));
    clear_btn.add_css_class("cp-destructive-btn");
    {
        let c = ctrl.clone();
        clear_btn.connect_clicked(move |_| {
            let c2 = c.clone();
            show_confirm_dialog(
                &c.window,
                &c.translate("clear_untagged_pasteboards"),
                &c.translate("clear_untagged_pasteboards_confirm_desc"),
                &c.translate("cancel"),
                &c.translate("clear_now"),
                true,
                Box::new(move || c2.spawn_clear_untagged()),
            );
        });
    }
    root.append(&section_header(
        &ctrl.translate("storage_statistics"),
        12,
        Some(clear_btn.upcast_ref()),
    ));

    if let Some(stats) = ctrl.storage_stats.borrow().clone() {
        let stat_rows = vec![
            stat_row(
                &ctrl.translate("all"),
                stats.paste_count,
                &stats.paste_size_formatted,
            ),
            stat_row(
                &ctrl.translate("text"),
                stats.text_count,
                &stats.text_size_formatted,
            ),
            stat_row(
                &ctrl.translate("link"),
                stats.url_count,
                &stats.url_size_formatted,
            ),
            stat_row(
                &ctrl.translate("html"),
                stats.html_count,
                &stats.html_size_formatted,
            ),
            stat_row(
                &ctrl.translate("rtf"),
                stats.rtf_count,
                &stats.rtf_size_formatted,
            ),
            stat_row(
                &ctrl.translate("image"),
                stats.image_count,
                &stats.image_size_formatted,
            ),
            stat_row(
                &ctrl.translate("file"),
                stats.file_count,
                &stats.file_size_formatted,
            ),
            stat_row(
                &ctrl.translate("color"),
                stats.color_count,
                &stats.color_size_formatted,
            ),
        ];
        root.append(&setting_section_card(stat_rows, 14));
    } else {
        let sp = gtk4::Spinner::new();
        sp.start();
        sp.set_halign(gtk4::Align::Center);
        root.append(&sp);
    }

    // Size limits section
    root.append(&build_size_limits_section(ctrl, &settings));

    // Automatic cleanup section
    root.append(&section_header(
        &ctrl.translate("auto_cleanup_settings"),
        12,
        None,
    ));
    let time_opts = clean_time_options();
    let time_labels: Vec<String> = time_opts
        .iter()
        .map(|opt| format!("{} {}", opt.quantity, ctrl.translate(&opt.unit_key)))
        .collect();
    let time_strs: Vec<&str> = time_labels.iter().map(String::as_str).collect();

    let mut clean_rows: Vec<gtk4::Widget> = Vec::new();
    {
        let c = ctrl.clone();
        clean_rows.push(setting_switch_item(
            Some((CrossPasteIcon::AutoDelete, palette.icon_colors.rose)),
            &ctrl.translate("expiration_cleanup"),
            None,
            settings.enable_expiration_cleanup,
            true,
            Box::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    enable_expiration_cleanup: Some(v),
                    ..Default::default()
                });
            }),
        ));
    }
    if settings.enable_expiration_cleanup {
        let img_dd = gtk4::DropDown::from_strings(&time_strs);
        let img_idx = time_opts
            .iter()
            .position(|o| o.index == settings.image_clean_time_index)
            .unwrap_or(0);
        img_dd.set_selected(img_idx as u32);
        {
            let c = ctrl.clone();
            let opts = time_opts.clone();
            img_dd.connect_selected_notify(move |dd| {
                if let Some(opt) = opts.get(dd.selected() as usize) {
                    c.update_settings_patch(SettingsPatch {
                        image_clean_time_index: Some(opt.index),
                        ..Default::default()
                    });
                }
            });
        }
        clean_rows.push(setting_list_item(
            None,
            &ctrl.translate("image_retention_period"),
            None,
            Some(img_dd.upcast()),
            false,
            None,
        ));

        let file_dd = gtk4::DropDown::from_strings(&time_strs);
        let file_idx = time_opts
            .iter()
            .position(|o| o.index == settings.file_clean_time_index)
            .unwrap_or(0);
        file_dd.set_selected(file_idx as u32);
        {
            let c = ctrl.clone();
            let opts = time_opts.clone();
            file_dd.connect_selected_notify(move |dd| {
                if let Some(opt) = opts.get(dd.selected() as usize) {
                    c.update_settings_patch(SettingsPatch {
                        file_clean_time_index: Some(opt.index),
                        ..Default::default()
                    });
                }
            });
        }
        clean_rows.push(setting_list_item(
            None,
            &ctrl.translate("file_retention_period"),
            None,
            Some(file_dd.upcast()),
            false,
            None,
        ));
    }

    {
        let c = ctrl.clone();
        clean_rows.push(setting_switch_item(
            Some((CrossPasteIcon::Percent, palette.icon_colors.amber)),
            &ctrl.translate("threshold_cleanup"),
            None,
            settings.enable_threshold_cleanup,
            true,
            Box::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    enable_threshold_cleanup: Some(v),
                    ..Default::default()
                });
            }),
        ));
    }
    if settings.enable_threshold_cleanup {
        let max_spin = gtk4::SpinButton::with_range(256.0, 100_000.0, 100.0);
        max_spin.set_value(settings.max_storage_mib.max(256) as f64);
        {
            let c = ctrl.clone();
            max_spin.connect_value_changed(move |sp| {
                c.update_settings_patch(SettingsPatch {
                    max_storage_mib: Some(sp.value_as_int() as i64),
                    ..Default::default()
                });
            });
        }
        let max_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        max_box.append(&max_spin);
        let mb = gtk4::Label::new(Some("MB"));
        mb.add_css_class("cp-muted");
        max_box.append(&mb);
        clean_rows.push(setting_list_item(
            None,
            &ctrl.translate("maximum_storage"),
            None,
            Some(max_box.upcast()),
            false,
            None,
        ));

        let pct_spin = gtk4::SpinButton::with_range(10.0, 50.0, 5.0);
        pct_spin.set_value(f64::from(settings.cleanup_percentage.clamp(10, 50)));
        {
            let c = ctrl.clone();
            pct_spin.connect_value_changed(move |sp| {
                c.update_settings_patch(SettingsPatch {
                    cleanup_percentage: Some(sp.value_as_int()),
                    ..Default::default()
                });
            });
        }
        let pct_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        pct_box.append(&pct_spin);
        let pct = gtk4::Label::new(Some("%"));
        pct.add_css_class("cp-muted");
        pct_box.append(&pct);
        clean_rows.push(setting_list_item(
            None,
            &ctrl.translate("cleanup_percentage"),
            None,
            Some(pct_box.upcast()),
            false,
            None,
        ));
    }

    root.append(&setting_section_card(clean_rows, 50));

    root.upcast()
}

fn build_size_limits_section(
    ctrl: &Rc<MainWindowController>,
    settings: &SettingsSnapshot,
) -> gtk4::Box {
    let section = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    section.append(&section_header(&ctrl.translate("size_limits"), 12, None));

    let non_file_spin = gtk4::SpinButton::with_range(1.0, 64.0, 1.0);
    non_file_spin.set_value(settings.max_non_file_paste_size_mib.clamp(1, 64) as f64);
    {
        let c = ctrl.clone();
        non_file_spin.connect_value_changed(move |sp| {
            c.update_settings_patch(SettingsPatch {
                max_non_file_paste_size_mib: Some(sp.value_as_int() as i64),
                ..Default::default()
            });
        });
    }
    let nf_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    nf_box.append(&non_file_spin);
    let nf_mb = gtk4::Label::new(Some("MB"));
    nf_mb.add_css_class("cp-muted");
    nf_box.append(&nf_mb);

    let backup_spin = gtk4::SpinButton::with_range(0.0, 10240.0, 10.0);
    backup_spin.set_value(settings.max_backup_file_size_mib.max(0) as f64);
    {
        let c = ctrl.clone();
        backup_spin.connect_value_changed(move |sp| {
            c.update_settings_patch(SettingsPatch {
                max_backup_file_size_mib: Some(sp.value_as_int() as i64),
                ..Default::default()
            });
        });
    }
    let bf_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    bf_box.append(&backup_spin);
    let bf_mb = gtk4::Label::new(Some("MB"));
    bf_mb.add_css_class("cp-muted");
    bf_box.append(&bf_mb);

    let dest_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    if !settings.large_file_destination_path.is_empty() {
        let reset_btn = gtk4::Button::with_label(&ctrl.translate("use_default_folder"));
        reset_btn.add_css_class("cp-text-btn");
        let c = ctrl.clone();
        reset_btn.connect_clicked(move |_| {
            c.update_settings_patch(SettingsPatch {
                large_file_destination_path: Some(String::new()),
                ..Default::default()
            });
        });
        dest_actions.append(&reset_btn);
    }
    let pick_btn = gtk4::Button::with_label(&ctrl.translate("change"));
    pick_btn.add_css_class("cp-tonal-btn");
    {
        let c = ctrl.clone();
        pick_btn.connect_clicked(move |_| {
            let c2 = c.clone();
            open_folder_chooser(
                &c.window,
                &c.translate("large_file_destination"),
                &c.translate("confirm"),
                &c.translate("cancel"),
                Box::new(move |dir| {
                    let err = c2
                        .lifecycle
                        .active_host()
                        .and_then(|h| h.validate_large_file_destination(dir.clone()).ok())
                        .flatten();
                    if let Some(err_key) = err {
                        c2.show_toast(
                            &c2.translate(&err_key),
                            None,
                            NotificationMessageType::Warning,
                            3_500,
                        );
                    } else {
                        c2.update_settings_patch(SettingsPatch {
                            large_file_destination_path: Some(dir),
                            ..Default::default()
                        });
                    }
                }),
            );
        });
    }
    dest_actions.append(&pick_btn);

    let rows = vec![
        setting_list_item(
            None,
            &ctrl.translate("max_non_file_paste_size"),
            Some(&ctrl.translate("max_non_file_paste_size_desc")),
            Some(nf_box.upcast()),
            false,
            None,
        ),
        setting_list_item(
            None,
            &ctrl.translate("file_storage_limit"),
            Some(&ctrl.translate("file_storage_limit_desc")),
            Some(bf_box.upcast()),
            false,
            None,
        ),
        setting_list_item(
            None,
            &ctrl.translate("large_file_destination"),
            Some(&settings.resolved_large_file_destination_path),
            Some(dest_actions.upcast()),
            false,
            None,
        ),
    ];
    section.append(&setting_section_card(rows, 14));
    section
}

fn stat_row(label: &str, count: i64, size: &str) -> gtk4::Widget {
    let right = gtk4::Label::new(Some(&sanitize_for_gtk_label(&format!("{count} · {size}"))));
    right.add_css_class("cp-row-subtitle");
    setting_list_item(None, label, None, Some(right.upcast()), false, None)
}
