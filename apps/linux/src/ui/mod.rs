//! Minimal GTK4 shell for CrossPaste on Linux.
//!
//! Uses a normal GTK4 `ApplicationWindow` (safe across X11, GNOME Wayland, and KDE Plasma
//! Wayland), bridges `crosspaste-ui-core` snapshots onto the GLib main context via
//! [`LatestValueMailbox`], and keeps all Rust host startup/shutdown/paste work off the GTK thread.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use crosspaste_ui_core::{
    AppHost, DEFAULT_HISTORY_LIMIT, HistorySnapshot, PasteCardViewModel, PasteKind, PasteWriteMode,
    SyncStatus, UiError,
};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use tracing::{info, warn};

use crate::color::ArgbColor;
use crate::history_store::{HistoryHost, HistoryStore};
use crate::launch::LaunchOptions;
use crate::lifecycle::{AppLifecycleController, HostLifecycleState};
use crate::paste_action::{PasteActionController, PasteDispatchResult};
use crate::session::SessionCapabilities;

const APPLICATION_ID: &str = "com.crosspaste.desktop";

const APP_CSS: &str = r#"
.cp-banner {
    padding: 8px 12px;
    border-radius: 6px;
    background-color: alpha(@accent_bg_color, 0.12);
    font-size: 12px;
}
.cp-banner-warn {
    padding: 8px 12px;
    border-radius: 6px;
    background-color: alpha(@warning_color, 0.16);
    font-size: 12px;
}
.cp-banner-error {
    padding: 8px 12px;
    border-radius: 6px;
    background-color: alpha(@error_color, 0.16);
    font-size: 12px;
}
.cp-kind-badge {
    padding: 2px 6px;
    border-radius: 4px;
    background-color: alpha(@window_fg_color, 0.10);
    font-size: 11px;
    font-weight: 600;
}
.cp-card-meta {
    font-size: 11px;
    opacity: 0.7;
}
.cp-card-title {
    font-weight: 600;
}
.cp-footer {
    font-size: 11px;
    opacity: 0.75;
}
"#;

enum UiEvent {
    Lifecycle(HostLifecycleState),
    LoadedMore {
        generation: u64,
        result: Result<HistorySnapshot, UiError>,
    },
    PasteFinished(PasteDispatchResult),
}

struct EventBridge {
    queue: Mutex<VecDeque<UiEvent>>,
}

impl EventBridge {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(VecDeque::new()),
        })
    }

    fn post(&self, event: UiEvent) {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(event);
        glib::MainContext::default().invoke(drain_ui_events_on_main_thread);
    }

    fn drain(&self) -> Vec<UiEvent> {
        let mut guard = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.drain(..).collect()
    }
}

thread_local! {
    static ACTIVE_SHELL: RefCell<Option<Rc<ShellController>>> = const { RefCell::new(None) };
}

fn drain_ui_events_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_events();
        }
    });
}

fn drain_history_mailbox_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_history_mailbox();
        }
    });
}

/// Runs the GTK4 application event loop.
pub fn run(options: LaunchOptions, capabilities: SessionCapabilities) -> glib::ExitCode {
    let app = gtk4::Application::builder()
        .application_id(APPLICATION_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    let capabilities = Rc::new(capabilities);
    let lifecycle = Arc::new(AppLifecycleController::<AppHost>::new());
    let hold_guard: Rc<RefCell<Option<gio::ApplicationHoldGuard>>> = Rc::new(RefCell::new(None));

    let caps_for_activate = capabilities.clone();
    let lifecycle_for_activate = lifecycle.clone();
    let hold_for_activate = hold_guard.clone();
    app.connect_activate(move |app| {
        install_css();
        let shell = ShellController::new(
            app,
            (*caps_for_activate).clone(),
            lifecycle_for_activate.clone(),
            options.start_minimized,
        );
        ACTIVE_SHELL.with(|slot| {
            *slot.borrow_mut() = Some(shell.clone());
        });

        if options.start_minimized {
            *hold_for_activate.borrow_mut() = Some(app.hold());
            info!(
                session = %caps_for_activate.short_badge(),
                "Started minimized; service host running without an open history window"
            );
        } else {
            shell.present();
        }

        shell.start_host();
    });

    let lifecycle_for_shutdown = lifecycle.clone();
    let hold_for_shutdown = hold_guard.clone();
    app.connect_shutdown(move |_| {
        ACTIVE_SHELL.with(|slot| {
            if let Some(shell) = slot.borrow_mut().take() {
                shell.detach_history();
            }
        });
        hold_for_shutdown.borrow_mut().take();
        lifecycle_for_shutdown.shutdown_synchronously();
    });

    // Pass an empty argv slice so GApplication does not reject our custom CLI flags.
    app.run_with_args::<&str>(&[])
}

fn install_css() {
    if let Some(display) = gdk::Display::default() {
        let provider = gtk4::CssProvider::new();
        provider.load_from_data(APP_CSS);
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

struct ShellController {
    app: gtk4::Application,
    window: gtk4::ApplicationWindow,
    search_entry: gtk4::SearchEntry,
    sync_badge: gtk4::Label,
    banner_label: gtk4::Label,
    list_box: gtk4::ListBox,
    empty_label: gtk4::Label,
    load_more_button: gtk4::Button,
    status_label: gtk4::Label,
    capabilities: SessionCapabilities,
    lifecycle: Arc<AppLifecycleController<AppHost>>,
    paste_controller: Arc<PasteActionController>,
    events: Arc<EventBridge>,
    store: RefCell<HistoryStore>,
    row_ids: RefCell<Vec<i64>>,
    syncing_selection: Cell<bool>,
    start_minimized: bool,
}

impl ShellController {
    fn new(
        app: &gtk4::Application,
        capabilities: SessionCapabilities,
        lifecycle: Arc<AppLifecycleController<AppHost>>,
        start_minimized: bool,
    ) -> Rc<Self> {
        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("CrossPaste")
            .default_width(460)
            .default_height(600)
            .build();

        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        root.set_margin_top(12);
        root.set_margin_bottom(12);
        root.set_margin_start(12);
        root.set_margin_end(12);

        // Top header row: session badge + sync status.
        let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let title_label = gtk4::Label::new(Some("CrossPaste"));
        title_label.add_css_class("title-4");
        title_label.set_halign(gtk4::Align::Start);
        title_label.set_hexpand(true);

        let session_label = gtk4::Label::new(Some(&capabilities.short_badge()));
        session_label.add_css_class("cp-kind-badge");
        session_label.set_tooltip_text(Some(&capabilities.format_report()));

        let sync_badge = gtk4::Label::new(Some("Starting…"));
        sync_badge.add_css_class("cp-kind-badge");

        header_row.append(&title_label);
        header_row.append(&session_label);
        header_row.append(&sync_badge);
        root.append(&header_row);

        // Search entry.
        let search_entry = gtk4::SearchEntry::builder()
            .placeholder_text("Search clipboard history…")
            .hexpand(true)
            .build();
        root.append(&search_entry);

        // Kind filter buttons.
        let filter_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let filter_specs: [(&str, Option<PasteKind>); 6] = [
            ("All", None),
            ("Text", Some(PasteKind::Text)),
            ("Image", Some(PasteKind::Image)),
            ("File", Some(PasteKind::File)),
            ("URL", Some(PasteKind::Url)),
            ("Color", Some(PasteKind::Color)),
        ];
        let mut first_toggle: Option<gtk4::ToggleButton> = None;
        let mut filter_buttons = Vec::with_capacity(filter_specs.len());
        for (label, kind) in filter_specs {
            let btn = gtk4::ToggleButton::with_label(label);
            if let Some(group) = &first_toggle {
                btn.set_group(Some(group));
            } else {
                btn.set_active(true);
                first_toggle = Some(btn.clone());
            }
            filter_row.append(&btn);
            filter_buttons.push((btn, kind));
        }
        root.append(&filter_row);

        // Capability / error banner.
        let banner_label = gtk4::Label::new(Some(capabilities.background_capture.reason()));
        banner_label.set_wrap(true);
        banner_label.set_xalign(0.0);
        banner_label.add_css_class("cp-banner-warn");
        root.append(&banner_label);

        // History list inside ScrolledWindow.
        let list_box = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::Single)
            .activate_on_single_click(false)
            .build();
        list_box.add_css_class("boxed-list");

        let empty_label = gtk4::Label::new(Some("Loading clipboard history…"));
        empty_label.set_margin_top(24);
        empty_label.set_margin_bottom(24);
        empty_label.add_css_class("dim-label");
        list_box.set_placeholder(Some(&empty_label));

        let scrolled = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&list_box)
            .build();
        root.append(&scrolled);

        let load_more_button = gtk4::Button::with_label("Load more");
        load_more_button.set_visible(false);
        root.append(&load_more_button);

        // Footer with paste status & keyboard hints.
        let status_label = gtk4::Label::new(Some(
            "↑↓ Navigate · ↵ Paste · ⇧↵ Primary · Esc Close · Ctrl+Q Quit",
        ));
        status_label.set_wrap(true);
        status_label.set_xalign(0.0);
        status_label.add_css_class("cp-footer");
        root.append(&status_label);

        window.set_child(Some(&root));

        let controller = Rc::new(Self {
            app: app.clone(),
            window: window.clone(),
            search_entry: search_entry.clone(),
            sync_badge,
            banner_label,
            list_box: list_box.clone(),
            empty_label,
            load_more_button: load_more_button.clone(),
            status_label,
            capabilities,
            lifecycle,
            paste_controller: Arc::new(PasteActionController::new()),
            events: EventBridge::new(),
            store: RefCell::new(HistoryStore::new(DEFAULT_HISTORY_LIMIT)),
            row_ids: RefCell::new(Vec::new()),
            syncing_selection: Cell::new(false),
            start_minimized,
        });

        // Wire search changes.
        {
            let shell = controller.clone();
            search_entry.connect_search_changed(move |entry| {
                let text = entry.text().to_string();
                shell.store.borrow_mut().set_search_text(text);
                shell.refresh_empty_state();
            });
        }

        // Wire kind filter toggles.
        for (btn, kind) in filter_buttons {
            let shell = controller.clone();
            btn.connect_toggled(move |button| {
                if button.is_active() {
                    shell.store.borrow_mut().set_kind_filter(kind);
                    shell.refresh_empty_state();
                }
            });
        }

        // Wire row selection and double-click activation.
        {
            let shell = controller.clone();
            list_box.connect_row_selected(move |_, row| {
                if shell.syncing_selection.get() {
                    return;
                }
                if let Some(row) = row {
                    let idx = row.index();
                    if idx >= 0
                        && let Some(&paste_id) = shell.row_ids.borrow().get(idx as usize)
                    {
                        shell.store.borrow_mut().select_id(paste_id);
                    }
                }
            });
        }
        {
            let shell = controller.clone();
            list_box.connect_row_activated(move |_, row| {
                let idx = row.index();
                if idx >= 0
                    && let Some(&paste_id) = shell.row_ids.borrow().get(idx as usize)
                {
                    shell.store.borrow_mut().select_id(paste_id);
                    shell.trigger_paste(PasteWriteMode::Default);
                }
            });
        }

        // Wire Load More button.
        {
            let shell = controller.clone();
            load_more_button.connect_clicked(move |_| {
                shell.trigger_load_more();
            });
        }

        // Wire keyboard navigation in bubble phase so IME composition in SearchEntry handles
        // preedit keystrokes first.
        {
            let shell = controller.clone();
            let key_controller = gtk4::EventControllerKey::new();
            key_controller.set_propagation_phase(gtk4::PropagationPhase::Bubble);
            key_controller.connect_key_pressed(move |_, key, _, modifiers| {
                shell.handle_key_pressed(key, modifiers)
            });
            window.add_controller(key_controller);
        }

        // Wire window close request to detach subscriptions cleanly.
        {
            let shell = controller.clone();
            window.connect_close_request(move |_| {
                shell.detach_history();
                glib::Propagation::Proceed
            });
        }

        controller
    }

    fn present(&self) {
        self.window.present();
        self.search_entry.grab_focus();
    }

    fn start_host(&self) {
        let events = self.events.clone();
        self.lifecycle.start(move |state| {
            events.post(UiEvent::Lifecycle(state));
        });
    }

    fn detach_history(&self) {
        self.store.borrow_mut().detach();
    }

    fn drain_events(&self) {
        for event in self.events.drain() {
            match event {
                UiEvent::Lifecycle(state) => self.handle_lifecycle_state(state),
                UiEvent::LoadedMore { generation, result } => {
                    let changed = self
                        .store
                        .borrow_mut()
                        .apply_loaded_page(result, generation);
                    if changed {
                        self.render_history();
                    }
                }
                UiEvent::PasteFinished(result) => self.handle_paste_result(result),
            }
        }
    }

    fn drain_history_mailbox(&self) {
        let changed = self.store.borrow_mut().drain_mailbox();
        if changed {
            self.render_history();
        }
    }

    fn handle_lifecycle_state(&self, state: HostLifecycleState) {
        match state {
            HostLifecycleState::Idle | HostLifecycleState::Starting => {
                self.sync_badge.set_text("Starting…");
            }
            HostLifecycleState::Running { sync_status, .. } => {
                match &sync_status {
                    SyncStatus::Running { port } => {
                        self.sync_badge.set_text(&format!("Sync :{port}"));
                    }
                    SyncStatus::Unavailable { reason } => {
                        self.sync_badge.set_text("Sync unavailable");
                        self.sync_badge.set_tooltip_text(Some(reason));
                    }
                }
                if !self.start_minimized || self.window.is_visible() {
                    self.attach_history();
                }
            }
            HostLifecycleState::AlreadyRunning { running_pid } => {
                let message = match running_pid {
                    Some(pid) => format!(
                        "Another CrossPaste instance is already running (pid {pid}). Exiting."
                    ),
                    None => "Another CrossPaste instance is already running. Exiting.".into(),
                };
                warn!("{message}");
                eprintln!("{message}");
                self.set_banner(&message, "cp-banner-error");
                self.sync_badge.set_text("Already running");
                self.app.quit();
            }
            HostLifecycleState::Failed(message) => {
                warn!(error = %message, "CrossPaste host failed to start");
                eprintln!("CrossPaste failed to start: {message}");
                self.set_banner(&format!("Startup failed: {message}"), "cp-banner-error");
                self.sync_badge.set_text("Error");
                self.empty_label
                    .set_text("Failed to start CrossPaste host.");
            }
            HostLifecycleState::Stopped => {
                self.sync_badge.set_text("Stopped");
            }
        }
    }

    fn attach_history(&self) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let attach_result = self.store.borrow_mut().attach(host.as_ref(), || {
            glib::MainContext::default().invoke(drain_history_mailbox_on_main_thread);
        });
        if let Err(err) = attach_result {
            self.set_banner(
                &format!("History subscription error: {err}"),
                "cp-banner-error",
            );
        }
        self.refresh_empty_state();
    }

    fn trigger_load_more(&self) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let Some(query) = self.store.borrow_mut().prepare_load_more() else {
            return;
        };
        let generation = query.generation;
        self.load_more_button.set_sensitive(false);
        self.load_more_button.set_label("Loading…");

        let events = self.events.clone();
        std::thread::Builder::new()
            .name("crosspaste-load-more".into())
            .spawn(move || {
                let result = HistoryHost::query_history_page(host.as_ref(), query);
                events.post(UiEvent::LoadedMore { generation, result });
            })
            .expect("failed to spawn CrossPaste load-more thread");
    }

    fn trigger_paste(&self, mode: PasteWriteMode) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let Some(paste_id) = self.store.borrow().selected_id() else {
            return;
        };
        let events = self.events.clone();
        let started = self
            .paste_controller
            .perform_paste(host, paste_id, mode, move |result| {
                events.post(UiEvent::PasteFinished(result));
            });
        if started {
            self.status_label.set_text("Copying selected item…");
        }
    }

    fn handle_paste_result(&self, result: PasteDispatchResult) {
        match result {
            PasteDispatchResult::CopiedManualPasteRequired { .. } => {
                self.status_label
                    .set_text("Copied to clipboard — press Ctrl+V in your target application.");
            }
            PasteDispatchResult::PasteboardUnavailable { message } => {
                self.status_label.set_text(&message);
            }
            PasteDispatchResult::Failed { message } => {
                self.status_label
                    .set_text(&format!("Paste failed: {message}"));
            }
        }
    }

    fn handle_key_pressed(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> glib::Propagation {
        if modifiers.contains(gdk::ModifierType::CONTROL_MASK)
            && (key == gdk::Key::q || key == gdk::Key::Q)
        {
            self.detach_history();
            self.app.quit();
            return glib::Propagation::Stop;
        }

        match key {
            gdk::Key::Down => {
                if self.store.borrow_mut().move_selection(1) {
                    self.sync_listbox_selection();
                }
                glib::Propagation::Stop
            }
            gdk::Key::Up => {
                if self.store.borrow_mut().move_selection(-1) {
                    self.sync_listbox_selection();
                }
                glib::Propagation::Stop
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                let mode = if modifiers.contains(gdk::ModifierType::SHIFT_MASK) {
                    PasteWriteMode::PrimaryOnly
                } else {
                    PasteWriteMode::Default
                };
                self.trigger_paste(mode);
                glib::Propagation::Stop
            }
            gdk::Key::Escape => {
                self.detach_history();
                self.window.close();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    }

    fn set_banner(&self, text: &str, css_class: &str) {
        self.banner_label.remove_css_class("cp-banner");
        self.banner_label.remove_css_class("cp-banner-warn");
        self.banner_label.remove_css_class("cp-banner-error");
        self.banner_label.add_css_class(css_class);
        self.banner_label.set_text(text);
    }

    fn refresh_empty_state(&self) {
        let store = self.store.borrow();
        if let Some(err) = store.error_message() {
            self.empty_label.set_text(err);
        } else if store.is_loading() {
            self.empty_label.set_text("Loading clipboard history…");
        } else if !store.search_text().trim().is_empty() || store.kind_filter().is_some() {
            self.empty_label.set_text("No matching clipboard items.");
        } else {
            self.empty_label.set_text("Clipboard history is empty.");
        }
    }

    fn render_history(&self) {
        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }

        let (items, has_more, is_loading_more) = {
            let store = self.store.borrow();
            (
                store.items().to_vec(),
                store.has_more(),
                store.is_loading_more(),
            )
        };

        {
            let mut ids = self.row_ids.borrow_mut();
            ids.clear();
            ids.extend(items.iter().map(|item| item.id));
        }

        for card in &items {
            let row = build_paste_row(card);
            self.list_box.append(&row);
        }

        self.load_more_button.set_visible(has_more);
        self.load_more_button.set_sensitive(!is_loading_more);
        self.load_more_button.set_label(if is_loading_more {
            "Loading…"
        } else {
            "Load more"
        });

        self.refresh_empty_state();
        self.sync_listbox_selection();

        if !self.capabilities.background_capture.is_available()
            && self.store.borrow().error_message().is_none()
        {
            self.set_banner(
                self.capabilities.background_capture.reason(),
                "cp-banner-warn",
            );
        }
    }

    fn sync_listbox_selection(&self) {
        let selected_id = self.store.borrow().selected_id();
        let row_index = selected_id.and_then(|id| {
            self.row_ids
                .borrow()
                .iter()
                .position(|&candidate| candidate == id)
        });

        self.syncing_selection.set(true);
        if let Some(idx) = row_index {
            if let Some(row) = self.list_box.row_at_index(idx as i32) {
                self.list_box.select_row(Some(&row));
            }
        } else {
            self.list_box.unselect_all();
        }
        self.syncing_selection.set(false);
    }
}

fn build_paste_row(card: &PasteCardViewModel) -> gtk4::ListBoxRow {
    let row = gtk4::ListBoxRow::new();
    let container = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    container.set_margin_top(8);
    container.set_margin_bottom(8);
    container.set_margin_start(10);
    container.set_margin_end(10);

    // Optional thumbnail for image cards.
    if let Some(thumb_path) = card.thumbnail_path.as_deref()
        && Path::new(thumb_path).is_file()
    {
        let picture = gtk4::Picture::for_filename(thumb_path);
        picture.set_can_shrink(true);
        picture.set_size_request(48, 48);
        container.append(&picture);
    }

    // Optional color swatch for color cards.
    if let Some(argb) = card.color_argb {
        let color = ArgbColor::from_argb_i32(argb);
        let swatch = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        swatch.set_size_request(32, 32);
        swatch.set_valign(gtk4::Align::Center);
        let provider = gtk4::CssProvider::new();
        provider.load_from_data(&format!(
            "box {{ background-color: {}; border-radius: 6px; border: 1px solid alpha(@window_fg_color, 0.25); }}",
            color.to_css_rgba()
        ));
        #[allow(deprecated)]
        swatch
            .style_context()
            .add_provider(&provider, gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION);
        container.append(&swatch);
    }

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    text_col.set_hexpand(true);

    // Top row: kind badge + optional title.
    let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let badge = gtk4::Label::new(Some(kind_label(card.kind)));
    badge.add_css_class("cp-kind-badge");
    top_line.append(&badge);

    if let Some(title) = card.title.as_deref() {
        let title_lbl = gtk4::Label::new(Some(title));
        title_lbl.add_css_class("cp-card-title");
        title_lbl.set_xalign(0.0);
        title_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title_lbl.set_hexpand(true);
        top_line.append(&title_lbl);
    }
    text_col.append(&top_line);

    // Body preview text (or formatted hex for color cards).
    let body_text = if let Some(argb) = card.color_argb {
        let hex = ArgbColor::from_argb_i32(argb).to_hex_string();
        if card.preview.is_empty() {
            hex
        } else {
            format!("{hex} · {}", card.preview)
        }
    } else if card.preview.is_empty() {
        format!("({})", kind_label(card.kind))
    } else {
        card.preview.clone()
    };

    let preview_lbl = gtk4::Label::new(Some(&body_text));
    preview_lbl.set_xalign(0.0);
    preview_lbl.set_wrap(true);
    preview_lbl.set_lines(2);
    preview_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    text_col.append(&preview_lbl);

    // Metadata line.
    let mut meta_parts = Vec::new();
    if let Some(source) = card.source_app.as_deref() {
        meta_parts.push(source.to_owned());
    }
    if let Some(count) = card.file_count
        && count > 0
    {
        meta_parts.push(if count == 1 {
            "1 item".into()
        } else {
            format!("{count} items")
        });
    }
    if card.is_remote {
        meta_parts.push("Remote".into());
    }
    if card.favorite {
        meta_parts.push("★".into());
    }
    if card.is_loading {
        meta_parts.push("Syncing…".into());
    }
    if !meta_parts.is_empty() {
        let meta_lbl = gtk4::Label::new(Some(&meta_parts.join(" · ")));
        meta_lbl.set_xalign(0.0);
        meta_lbl.add_css_class("cp-card-meta");
        meta_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        text_col.append(&meta_lbl);
    }

    container.append(&text_col);
    row.set_child(Some(&container));
    row
}

fn kind_label(kind: PasteKind) -> &'static str {
    match kind {
        PasteKind::Text => "Text",
        PasteKind::Html => "HTML",
        PasteKind::Url => "URL",
        PasteKind::Rtf => "RTF",
        PasteKind::Image => "Image",
        PasteKind::File => "File",
        PasteKind::Color => "Color",
        PasteKind::Unknown => "Item",
    }
}
