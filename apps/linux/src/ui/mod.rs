//! Minimal GTK4 shell for CrossPaste on Linux.
//!
//! Uses a normal GTK4 `ApplicationWindow` (safe across X11, GNOME Wayland, and KDE Plasma
//! Wayland), bridges `crosspaste-ui-core` snapshots onto the GLib main context via
//! [`LatestValueMailbox`], decodes bounded thumbnails off the GTK thread, and keeps all Rust host
//! startup/shutdown/paste work off the UI thread.

pub mod icons;
pub mod tray;

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};

use crosspaste_ui_core::{
    AppHost, DEFAULT_HISTORY_LIMIT, PasteCardViewModel, PasteKind, PasteWriteMode, SyncStatus,
    UiError,
};
use gtk4::gdk;
use gtk4::gdk_pixbuf;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use tracing::{info, warn};

use crate::color::ArgbColor;
use crate::history_store::{
    HistoryStore, LoadMoreAction, TailFetchRequest, TailFetchResult, execute_tail_fetch,
};
use crate::launch::LaunchOptions;
use crate::lifecycle::{AppLifecycleController, HostLifecycleState};
use crate::paste_action::{PasteActionController, PasteDispatchResult};
use crate::session::SessionCapabilities;

const APPLICATION_ID: &str = "com.crosspaste.desktop";
const THUMBNAIL_DECODE_PX: i32 = 96;
const THUMBNAIL_DISPLAY_PX: i32 = 48;
/// Maximum number of inactive (not currently rendered) thumbnails retained in memory.
/// Currently rendered rows always stay cached across snapshot refreshes.
const MAX_INACTIVE_CACHED_THUMBNAILS: usize = 128;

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

struct DecodedThumbnail {
    width: i32,
    height: i32,
    rowstride: usize,
    has_alpha: bool,
    pixels: Vec<u8>,
}

enum UiEvent {
    Lifecycle(HostLifecycleState),
    TailFetched {
        request_id: u64,
        generation: u64,
        result: Result<TailFetchResult, UiError>,
    },
    PasteFinished(PasteDispatchResult),
    ThumbnailDecoded {
        path: String,
        decoded: Option<DecodedThumbnail>,
    },
    Tray(tray::TrayAction),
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

struct ThumbnailWorker {
    tx: mpsc::Sender<String>,
}

impl ThumbnailWorker {
    fn spawn(events: Arc<EventBridge>) -> Self {
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::Builder::new()
            .name("crosspaste-thumb-decode".into())
            .spawn(move || {
                while let Ok(path) = rx.recv() {
                    let decoded = decode_bounded_thumbnail(&path);
                    events.post(UiEvent::ThumbnailDecoded { path, decoded });
                }
            })
            .expect("failed to spawn CrossPaste thumbnail decoder thread");
        Self { tx }
    }

    fn request(&self, path: String) {
        let _ = self.tx.send(path);
    }
}

fn decode_bounded_thumbnail(path: &str) -> Option<DecodedThumbnail> {
    if !Path::new(path).is_file() {
        return None;
    }
    let pixbuf = gdk_pixbuf::Pixbuf::from_file_at_scale(
        path,
        THUMBNAIL_DECODE_PX,
        THUMBNAIL_DECODE_PX,
        true,
    )
    .ok()?;
    let width = pixbuf.width();
    let height = pixbuf.height();
    let rowstride = usize::try_from(pixbuf.rowstride()).ok()?;
    let has_alpha = pixbuf.has_alpha();
    let pixels = pixbuf.read_pixel_bytes().to_vec();
    Some(DecodedThumbnail {
        width,
        height,
        rowstride,
        has_alpha,
        pixels,
    })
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
///
/// Uses `HANDLES_COMMAND_LINE` with a unique application ID so launching the desktop entry while
/// an instance is running under `--minimize` reopens the existing window instead of exiting with
/// `AlreadyRunning`, while headless-vs-GUI single-instance contention remains enforced by
/// `crosspaste-app`'s `app.lock`.
pub fn run(raw_args: &[String], capabilities: SessionCapabilities) -> glib::ExitCode {
    let app = gtk4::Application::builder()
        .application_id(APPLICATION_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    let capabilities = Rc::new(capabilities);
    let lifecycle = Arc::new(AppLifecycleController::<AppHost>::new());
    let hold_guard: Rc<RefCell<Option<gio::ApplicationHoldGuard>>> = Rc::new(RefCell::new(None));

    let caps_for_cmd = capabilities.clone();
    let lifecycle_for_cmd = lifecycle.clone();
    let hold_for_cmd = hold_guard.clone();
    app.connect_command_line(move |app, cmd_line| {
        let arg_strings: Vec<String> = cmd_line
            .arguments()
            .into_iter()
            .map(|os| os.to_string_lossy().into_owned())
            .collect();
        let options = LaunchOptions::parse(&arg_strings);

        let existing = ACTIVE_SHELL.with(|slot| slot.borrow().clone());
        if let Some(shell) = existing {
            if !options.start_minimized {
                shell.reopen_window();
            } else {
                info!("CrossPaste is already running in the background");
            }
            return glib::ExitCode::SUCCESS.into();
        }

        install_css();
        let shell = ShellController::new(
            app,
            (*caps_for_cmd).clone(),
            lifecycle_for_cmd.clone(),
            hold_for_cmd.clone(),
            options.start_minimized,
        );
        ACTIVE_SHELL.with(|slot| {
            *slot.borrow_mut() = Some(shell.clone());
        });

        if options.start_minimized {
            *hold_for_cmd.borrow_mut() = Some(app.hold());
            info!(
                session = %caps_for_cmd.short_badge(),
                "Started minimized; service host running without an open history window"
            );
        } else {
            shell.present();
        }

        shell.start_host();
        glib::ExitCode::SUCCESS.into()
    });

    let lifecycle_for_shutdown = lifecycle.clone();
    let hold_for_shutdown = hold_guard.clone();
    app.connect_shutdown(move |_| {
        ACTIVE_SHELL.with(|slot| {
            if let Some(shell) = slot.borrow_mut().take() {
                shell.shutdown_tray();
                shell.detach_history();
            }
        });
        hold_for_shutdown.borrow_mut().take();
        lifecycle_for_shutdown.shutdown_synchronously();
    });

    app.run_with_args(raw_args)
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
    scrolled: gtk4::ScrolledWindow,
    list_box: gtk4::ListBox,
    empty_label: gtk4::Label,
    load_more_button: gtk4::Button,
    status_label: gtk4::Label,
    capabilities: SessionCapabilities,
    lifecycle: Arc<AppLifecycleController<AppHost>>,
    hold_guard: Rc<RefCell<Option<gio::ApplicationHoldGuard>>>,
    tray_handle: RefCell<Option<tray::TrayHandle>>,
    paste_controller: Arc<PasteActionController>,
    events: Arc<EventBridge>,
    thumbnail_worker: ThumbnailWorker,
    thumbnail_cache: RefCell<HashMap<String, Option<gdk::Texture>>>,
    thumbnail_order: RefCell<VecDeque<String>>,
    active_thumbnail_paths: RefCell<HashSet<String>>,
    thumbnail_in_flight: RefCell<HashSet<String>>,
    pending_pictures: RefCell<HashMap<String, Vec<gtk4::Picture>>>,
    store: RefCell<HistoryStore>,
    row_ids: RefCell<Vec<i64>>,
    syncing_selection: Cell<bool>,
    pending_scroll_anchor: RefCell<Option<(i64, f64)>>,
    scroll_restore_scheduled: Cell<bool>,
    start_minimized: bool,
}

impl ShellController {
    fn new(
        app: &gtk4::Application,
        capabilities: SessionCapabilities,
        lifecycle: Arc<AppLifecycleController<AppHost>>,
        hold_guard: Rc<RefCell<Option<gio::ApplicationHoldGuard>>>,
        start_minimized: bool,
    ) -> Rc<Self> {
        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("CrossPaste")
            .icon_name(APPLICATION_ID)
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
        banner_label.set_visible(!capabilities.background_capture.is_available());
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

        let events = EventBridge::new();
        let thumbnail_worker = ThumbnailWorker::spawn(events.clone());

        let events_for_tray = events.clone();
        let tray_handle = tray::spawn_tray(Arc::new(move |action| {
            events_for_tray.post(UiEvent::Tray(action));
        }));
        if tray_handle.is_some() && hold_guard.borrow().is_none() {
            *hold_guard.borrow_mut() = Some(app.hold());
        }

        let controller = Rc::new(Self {
            app: app.clone(),
            window: window.clone(),
            search_entry: search_entry.clone(),
            sync_badge,
            banner_label,
            scrolled,
            list_box: list_box.clone(),
            empty_label,
            load_more_button: load_more_button.clone(),
            status_label,
            capabilities,
            lifecycle,
            hold_guard,
            tray_handle: RefCell::new(tray_handle),
            paste_controller: Arc::new(PasteActionController::new()),
            events,
            thumbnail_worker,
            thumbnail_cache: RefCell::new(HashMap::new()),
            thumbnail_order: RefCell::new(VecDeque::new()),
            active_thumbnail_paths: RefCell::new(HashSet::new()),
            thumbnail_in_flight: RefCell::new(HashSet::new()),
            pending_pictures: RefCell::new(HashMap::new()),
            store: RefCell::new(HistoryStore::new(DEFAULT_HISTORY_LIMIT)),
            row_ids: RefCell::new(Vec::new()),
            syncing_selection: Cell::new(false),
            pending_scroll_anchor: RefCell::new(None),
            scroll_restore_scheduled: Cell::new(false),
            start_minimized,
        });

        // Wire immediate `changed` (fires before GtkSearchEntry's 150 ms `search-changed` debounce)
        // so paste and Load more are blocked as soon as the visible text diverges from displayed
        // results, then wire debounced `search-changed`, Enter (`activate`), and Escape (`stop-search`).
        {
            let shell = controller.clone();
            search_entry.connect_changed(move |entry| {
                let text = entry.text().to_string();
                shell.store.borrow_mut().set_pending_search_text(text);
                shell.sync_load_more_button();
            });
        }
        {
            let shell = controller.clone();
            search_entry.connect_search_changed(move |entry| {
                let text = entry.text().to_string();
                shell.pending_scroll_anchor.borrow_mut().take();
                shell.store.borrow_mut().set_search_text(text);
                shell.sync_load_more_button();
                shell.refresh_empty_state();
            });
        }
        {
            let shell = controller.clone();
            search_entry.connect_activate(move |_| {
                shell.trigger_paste(PasteWriteMode::Default);
            });
        }
        {
            let shell = controller.clone();
            search_entry.connect_stop_search(move |_| {
                shell.close_or_hide_window();
            });
        }

        // Wire kind filter toggles.
        for (btn, kind) in filter_buttons {
            let shell = controller.clone();
            btn.connect_toggled(move |button| {
                if button.is_active() {
                    shell.pending_scroll_anchor.borrow_mut().take();
                    shell.store.borrow_mut().set_kind_filter(kind);
                    shell.sync_load_more_button();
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

        // Wire window close request: detach subscriptions, hide if background-held, else quit.
        {
            let shell = controller.clone();
            window.connect_close_request(move |_| {
                shell.detach_history();
                if shell.hold_guard.borrow().is_some() {
                    shell.window.set_visible(false);
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
        }

        controller
    }

    fn present(&self) {
        self.window.present();
        self.search_entry.grab_focus();
    }

    fn reopen_window(&self) {
        self.present();
        if self.lifecycle.active_host().is_some() && !self.store.borrow().is_attached() {
            self.attach_history();
        }
    }

    fn toggle_window(&self, activation_token: Option<String>) {
        if self.window.is_visible() {
            self.close_or_hide_window();
        } else {
            if let Some(token) = activation_token {
                self.window.set_startup_id(&token);
            }
            self.reopen_window();
        }
    }

    fn shutdown_tray(&self) {
        if let Some(handle) = self.tray_handle.borrow_mut().take() {
            handle.shutdown();
        }
    }

    fn close_or_hide_window(&self) {
        self.detach_history();
        if self.hold_guard.borrow().is_some() {
            self.window.set_visible(false);
        } else {
            self.window.close();
        }
    }

    fn quit_application(&self) {
        self.detach_history();
        self.hold_guard.borrow_mut().take();
        self.app.quit();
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
                UiEvent::TailFetched {
                    request_id,
                    generation,
                    result,
                } => {
                    let (changed, follow_up) = {
                        let mut store = self.store.borrow_mut();
                        let changed = store.apply_tail_fetch(request_id, result, generation);
                        let follow_up = store.take_tail_fetch_request();
                        (changed, follow_up)
                    };
                    if let Some(req) = follow_up
                        && let Some(host) = self.lifecycle.active_host()
                    {
                        self.spawn_tail_fetch(host, req);
                    }
                    if changed {
                        self.render_history();
                    }
                }
                UiEvent::PasteFinished(result) => self.handle_paste_result(result),
                UiEvent::ThumbnailDecoded { path, decoded } => {
                    self.handle_thumbnail_decoded(path, decoded);
                }
                UiEvent::Tray(action) => match action {
                    tray::TrayAction::ToggleWindow { activation_token } => {
                        self.toggle_window(activation_token);
                    }
                    tray::TrayAction::OpenWindow { activation_token } => {
                        if let Some(token) = activation_token {
                            self.window.set_startup_id(&token);
                        }
                        self.reopen_window();
                    }
                    tray::TrayAction::Quit => {
                        self.quit_application();
                    }
                },
            }
        }
    }

    fn drain_history_mailbox(&self) {
        let (changed, tail_fetch) = {
            let mut store = self.store.borrow_mut();
            let changed = store.drain_mailbox();
            let tail_fetch = store.take_tail_fetch_request();
            (changed, tail_fetch)
        };
        if let Some(req) = tail_fetch
            && let Some(host) = self.lifecycle.active_host()
        {
            self.spawn_tail_fetch(host, req);
        }
        if changed {
            self.render_history();
        }
    }

    fn spawn_tail_fetch(&self, host: Arc<AppHost>, req: TailFetchRequest) {
        let events = self.events.clone();
        std::thread::Builder::new()
            .name("crosspaste-tail-fetch".into())
            .spawn(move || {
                let result = execute_tail_fetch(host.as_ref(), &req);
                events.post(UiEvent::TailFetched {
                    request_id: req.request_id,
                    generation: req.generation,
                    result,
                });
            })
            .expect("failed to spawn CrossPaste tail-fetch thread");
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
                        if let Some(handle) = self.tray_handle.borrow().as_ref() {
                            handle.update_sync_status(format!("Sync: listening on port {port}"));
                        }
                    }
                    SyncStatus::Unavailable { reason } => {
                        self.sync_badge.set_text("Sync unavailable");
                        self.sync_badge.set_tooltip_text(Some(reason));
                        if let Some(handle) = self.tray_handle.borrow().as_ref() {
                            handle.update_sync_status("Sync: unavailable".into());
                        }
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
                self.quit_application();
            }
            HostLifecycleState::Failed(message) => {
                warn!(error = %message, "CrossPaste host failed to start");
                eprintln!("CrossPaste failed to start: {message}");
                self.set_banner(&format!("Startup failed: {message}"), "cp-banner-error");
                self.sync_badge.set_text("Error");
                self.empty_label
                    .set_text("Failed to start CrossPaste host.");
                if !self.window.is_visible() {
                    // Release background hold and exit so a failed `--minimize` launch can be retried.
                    self.quit_application();
                }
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
        self.sync_load_more_button();
        self.refresh_empty_state();
    }

    fn trigger_load_more(&self) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let action = self.store.borrow_mut().request_load_more();
        match action {
            LoadMoreAction::None => {}
            LoadMoreAction::SubscriptionExpanded | LoadMoreAction::QueuedForNextTailFetch => {
                self.sync_load_more_button();
            }
            LoadMoreAction::FetchTail(req) => {
                self.sync_load_more_button();
                self.spawn_tail_fetch(host, req);
            }
        }
    }

    fn trigger_paste(&self, mode: PasteWriteMode) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let Some(paste_id) = self.store.borrow().selected_paste_id_for_action() else {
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

    fn handle_thumbnail_decoded(&self, path: String, decoded: Option<DecodedThumbnail>) {
        self.thumbnail_in_flight.borrow_mut().remove(&path);
        let texture = decoded.map(|img| {
            let format = if img.has_alpha {
                gdk::MemoryFormat::R8g8b8a8
            } else {
                gdk::MemoryFormat::R8g8b8
            };
            let bytes = glib::Bytes::from_owned(img.pixels);
            gdk::MemoryTexture::new(img.width, img.height, format, &bytes, img.rowstride)
                .upcast::<gdk::Texture>()
        });

        {
            let mut cache = self.thumbnail_cache.borrow_mut();
            let is_new = !cache.contains_key(&path);
            cache.insert(path.clone(), texture.clone());
            if is_new {
                self.thumbnail_order.borrow_mut().push_back(path.clone());
            }
        }
        self.evict_inactive_thumbnails();

        if let Some(pictures) = self.pending_pictures.borrow_mut().remove(&path)
            && let Some(tex) = texture.as_ref()
        {
            for pic in pictures {
                pic.set_paintable(Some(tex));
            }
        }
    }

    /// Bounds cached thumbnails for inactive (off-screen/removed) rows while keeping every
    /// thumbnail referenced by the currently rendered list cached across snapshot refreshes.
    fn evict_inactive_thumbnails(&self) {
        let active = self.active_thumbnail_paths.borrow();
        let mut cache = self.thumbnail_cache.borrow_mut();
        let mut order = self.thumbnail_order.borrow_mut();

        let mut inactive_count = cache
            .keys()
            .filter(|key| !active.contains(key.as_str()))
            .count();
        if inactive_count <= MAX_INACTIVE_CACHED_THUMBNAILS {
            return;
        }

        let mut retained_order = VecDeque::with_capacity(order.len());
        while let Some(key) = order.pop_front() {
            if inactive_count > MAX_INACTIVE_CACHED_THUMBNAILS && !active.contains(key.as_str()) {
                if cache.remove(&key).is_some() {
                    inactive_count -= 1;
                }
            } else if cache.contains_key(&key) {
                retained_order.push_back(key);
            }
        }
        *order = retained_order;
    }

    fn handle_key_pressed(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> glib::Propagation {
        if modifiers.contains(gdk::ModifierType::CONTROL_MASK)
            && (key == gdk::Key::q || key == gdk::Key::Q)
        {
            self.quit_application();
            return glib::Propagation::Stop;
        }

        match key {
            gdk::Key::Down => {
                if self.store.borrow_mut().move_selection(1) {
                    self.sync_listbox_selection(true);
                }
                glib::Propagation::Stop
            }
            gdk::Key::Up => {
                if self.store.borrow_mut().move_selection(-1) {
                    self.sync_listbox_selection(true);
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
                self.close_or_hide_window();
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
        self.banner_label.set_visible(!text.is_empty());
    }

    fn sync_load_more_button(&self) {
        let store = self.store.borrow();
        let visible = store.has_more();
        let loading_more = store.is_loading_more();
        self.load_more_button.set_visible(visible);
        self.load_more_button
            .set_sensitive(visible && !loading_more);
        self.load_more_button.set_label(if loading_more {
            "Loading…"
        } else {
            "Load more"
        });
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

    fn capture_scroll_anchor(&self) -> Option<(i64, f64)> {
        let view_top = self.scrolled.vadjustment().value();
        if view_top <= 0.0 {
            return None;
        }
        let ids = self.row_ids.borrow();
        for (idx, &paste_id) in ids.iter().enumerate() {
            let Some(row) = self.list_box.row_at_index(idx as i32) else {
                break;
            };
            if let Some(bounds) = row.compute_bounds(&self.list_box) {
                let row_bottom = f64::from(bounds.y() + bounds.height());
                if row_bottom > view_top {
                    let offset_in_row = view_top - f64::from(bounds.y());
                    return Some((paste_id, offset_in_row));
                }
            }
        }
        None
    }

    fn schedule_scroll_anchor_restore(&self) {
        if self.pending_scroll_anchor.borrow().is_none() || self.scroll_restore_scheduled.get() {
            return;
        }
        self.scroll_restore_scheduled.set(true);
        glib::idle_add_local_once(move || {
            ACTIVE_SHELL.with(|slot| {
                if let Some(shell) = slot.borrow().as_ref().cloned() {
                    shell.apply_pending_scroll_anchor();
                }
            });
        });
    }

    fn apply_pending_scroll_anchor(&self) {
        self.scroll_restore_scheduled.set(false);
        let Some((anchor_id, offset_in_row)) = self.pending_scroll_anchor.borrow_mut().take()
        else {
            return;
        };
        let Some(new_idx) = self
            .row_ids
            .borrow()
            .iter()
            .position(|&candidate| candidate == anchor_id)
        else {
            return;
        };
        if let Some(row) = self.list_box.row_at_index(new_idx as i32)
            && let Some(bounds) = row.compute_bounds(&self.list_box)
        {
            let vadj = self.scrolled.vadjustment();
            let max_scroll = (vadj.upper() - vadj.page_size()).max(0.0);
            let target = (f64::from(bounds.y()) + offset_in_row).clamp(0.0, max_scroll);
            vadj.set_value(target);
        }
    }

    fn render_history(&self) {
        // Retain an already-captured scroll anchor across consecutive rebuilds before GTK lays out
        // and runs the single idle restore callback, so back-to-back snapshots resolve the anchor
        // by stable ID against the final row list.
        if self.pending_scroll_anchor.borrow().is_none() {
            *self.pending_scroll_anchor.borrow_mut() = self.capture_scroll_anchor();
        }

        // Remove only ListBoxRows so the installed empty-state placeholder widget stays attached.
        while let Some(row) = self.list_box.row_at_index(0) {
            self.list_box.remove(&row);
        }
        self.pending_pictures.borrow_mut().clear();

        let items = self.store.borrow().items().to_vec();

        {
            let mut active = self.active_thumbnail_paths.borrow_mut();
            active.clear();
            for item in &items {
                if let Some(path) = item.thumbnail_path.as_deref() {
                    active.insert(path.to_owned());
                }
            }
        }

        {
            let mut ids = self.row_ids.borrow_mut();
            ids.clear();
            ids.extend(items.iter().map(|item| item.id));
        }

        for card in &items {
            let row = self.build_paste_row(card);
            self.list_box.append(&row);
        }
        self.evict_inactive_thumbnails();

        self.sync_load_more_button();
        self.refresh_empty_state();
        self.sync_listbox_selection(false);
        self.schedule_scroll_anchor_restore();

        if !self.capabilities.background_capture.is_available()
            && self.store.borrow().error_message().is_none()
        {
            self.set_banner(
                self.capabilities.background_capture.reason(),
                "cp-banner-warn",
            );
        }
    }

    fn sync_listbox_selection(&self, scroll_into_view: bool) {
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
                if scroll_into_view {
                    self.scroll_row_into_view(&row);
                }
            }
        } else {
            self.list_box.unselect_all();
        }
        self.syncing_selection.set(false);
    }

    fn scroll_row_into_view(&self, row: &gtk4::ListBoxRow) {
        self.pending_scroll_anchor.borrow_mut().take();
        if let Some(bounds) = row.compute_bounds(&self.list_box) {
            let vadj = self.scrolled.vadjustment();
            let row_top = f64::from(bounds.y());
            let row_bottom = f64::from(bounds.y() + bounds.height());
            let view_top = vadj.value();
            let page_size = vadj.page_size();
            let view_bottom = view_top + page_size;
            if row_top < view_top {
                vadj.set_value(row_top);
            } else if row_bottom > view_bottom && page_size > 0.0 {
                vadj.set_value((row_bottom - page_size).max(0.0));
            }
        }
    }

    fn build_paste_row(&self, card: &PasteCardViewModel) -> gtk4::ListBoxRow {
        let row = gtk4::ListBoxRow::new();
        let container = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        container.set_margin_top(8);
        container.set_margin_bottom(8);
        container.set_margin_start(10);
        container.set_margin_end(10);

        // Bounded, cached thumbnail decoded off the GTK main thread.
        if let Some(thumb_path) = card.thumbnail_path.as_deref() {
            let picture = gtk4::Picture::new();
            picture.set_can_shrink(true);
            picture.set_size_request(THUMBNAIL_DISPLAY_PX, THUMBNAIL_DISPLAY_PX);

            let cached = self.thumbnail_cache.borrow().get(thumb_path).cloned();
            match cached {
                Some(Some(texture)) => {
                    picture.set_paintable(Some(&texture));
                }
                Some(None) => {}
                None => {
                    self.pending_pictures
                        .borrow_mut()
                        .entry(thumb_path.to_owned())
                        .or_default()
                        .push(picture.clone());
                    if self
                        .thumbnail_in_flight
                        .borrow_mut()
                        .insert(thumb_path.to_owned())
                    {
                        self.thumbnail_worker.request(thumb_path.to_owned());
                    }
                }
            }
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
            let safe_title = sanitize_for_gtk_label(title);
            let title_lbl = gtk4::Label::new(Some(safe_title.as_ref()));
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

        let safe_body = sanitize_for_gtk_label(&body_text);
        let preview_lbl = gtk4::Label::new(Some(safe_body.as_ref()));
        preview_lbl.set_xalign(0.0);
        preview_lbl.set_wrap(true);
        preview_lbl.set_lines(2);
        preview_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        text_col.append(&preview_lbl);

        // Metadata line.
        let mut meta_parts = Vec::new();
        if let Some(source) = card.source_app.as_deref() {
            meta_parts.push(sanitize_for_gtk_label(source).into_owned());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_for_gtk_label_replaces_embedded_nuls_and_borrows_clean_text() {
        let clean = sanitize_for_gtk_label("hello world");
        assert!(matches!(clean, Cow::Borrowed("hello world")));

        let with_nul = sanitize_for_gtk_label("abc\0def\0");
        assert_eq!(with_nul.as_ref(), "abc\u{FFFD}def\u{FFFD}");
        assert!(!with_nul.contains('\0'));
    }
}
