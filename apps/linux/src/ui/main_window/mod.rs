//! Native GTK4 Main Window (`CrossPaste`, `600×700`) matching Kotlin Desktop 1:1.
//!
//! Layout (`CrossPasteMainWindowContent.kt`, `MainMenuView.kt`, `WindowDecoration.kt`):
//! - Left `160 px` sidebar (primary top group + divider + secondary bottom group)
//! - `1 px` vertical divider
//! - Right `439 px` content pane with `64 px` top decoration bar (back + title + notification bell
//!   + always-on-top pin) and scrollable route content
//! - Overlays: `NotificationHost` toasts, Drag-and-Drop ingestion overlay, and Pairing v3 PIN modal.

pub mod devices_pages;
pub mod secondary_pages;
pub mod settings_pages;
pub mod widgets;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crosspaste_ui_core::{
    AddDeviceOutcome, AppHost, CliInstallResult, CliToolStatus, DevicesListener, DevicesSnapshot,
    DevicesSubscriptionHandle, DroppedPastePayload, ExportRequest, ExportResult, ImportResult,
    LocaleInfo, NetworkInterfacesListener, NetworkInterfacesSnapshot,
    NetworkInterfacesSubscriptionHandle, NotificationCenterListener, NotificationCenterSnapshot,
    NotificationCenterSubscriptionHandle, NotificationMessageType, PairingRole,
    PairingSessionState, PairingV3UiError, PairingV3UiResult, PluginEnableApproval,
    PluginListSnapshot, PluginsListener, PluginsSubscriptionHandle, SettingsPatch,
    SettingsSnapshot, ShortcutAction, ShortcutKeyViewModel, ShortcutUpdateResult,
    ShortcutsListener, ShortcutsSnapshot, ShortcutsSubscriptionHandle, StorageStatisticsViewModel,
    TextArg, ThemePalette, TransferProgressListener, UiError, UpdateCheckEvaluation,
    default_shortcuts_snapshot, inspect_cli_tool, install_cli_tool, translate_for_locale,
};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;

use crate::icons::CrossPasteIcon;
use crate::layout_metrics::{MonitorGeometry, select_active_monitor};
use crate::lifecycle::AppLifecycleController;
use crate::main_window_model::{
    CrossPasteWebUrl, MainWindowDropAction, MainWindowMetrics, MainWindowRoute, MainWindowRouter,
    MainWindowTrigger, StorageStatsRequestToken, StorageStatsRequestTracker,
    classify_dropped_paths, effective_usable_logical_height, should_wake_on_pairing_code_seq,
};
use crate::session::DisplayServer;
use crate::ui::icons::icon_image;
use crate::ui::paste_card::sanitize_for_gtk_label;
use crate::wayland_shortcuts::WaylandShortcutsSnapshot;
use crate::x11_window;

pub const MAIN_WINDOW_TITLE: &str = "CrossPaste";

/// Callbacks from the Main Window back into the top-level Linux `ShellController`.
pub struct MainWindowCallbacks {
    pub on_quit: Rc<dyn Fn()>,
    pub on_hidden: Rc<dyn Fn()>,
    pub on_open_external: Rc<dyn Fn(&str)>,
    pub on_preview_search_height: Rc<dyn Fn(u32)>,
    pub on_end_preview_search_height: Rc<dyn Fn()>,
    pub on_check_for_updates: Rc<dyn Fn()>,
    pub on_set_hotkeys_paused: Rc<dyn Fn(bool)>,
    pub on_configure_wayland_shortcuts: Rc<dyn Fn() -> bool>,
}

pub enum MainEvent {
    Devices(Box<DevicesSnapshot>),
    NetworkInterfaces(NetworkInterfacesSnapshot),
    Shortcuts(ShortcutsSnapshot),
    SavedNotifications(NotificationCenterSnapshot),
    Plugins(PluginListSnapshot),
    StorageStats {
        token: StorageStatsRequestToken,
        result: Box<Result<StorageStatisticsViewModel, UiError>>,
    },
    ClearUntaggedFinished(Result<u64, UiError>),
    ExportProgress(f32),
    ExportFinished(Result<ExportResult, UiError>),
    ImportProgress(f32),
    ImportFinished(Result<ImportResult, UiError>),
    CliStatus(CliToolStatus),
    CliInstallFinished(CliInstallResult),
    OcrEnv(crate::ocr::LinuxOcrEnvironment),
    AddDeviceFinished {
        ip: String,
        port: u16,
        result: Result<AddDeviceOutcome, UiError>,
    },
    PairingStartFinished {
        peer_app_instance_id: String,
        peer_name: String,
        result: Result<PairingV3UiResult, UiError>,
    },
    PairingStepFinished {
        session_id: String,
        result: Result<PairingV3UiResult, UiError>,
    },
    SourcesLoaded(Vec<String>),
    MigrateFinished(Result<(), UiError>),
    ShortcutUpdated {
        action: ShortcutAction,
        result: Result<ShortcutUpdateResult, UiError>,
    },
    ActionError(String),
    Toast {
        title: String,
        message: Option<String>,
        kind: NotificationMessageType,
        duration_ms: u64,
    },
}

struct MainEventBridge {
    queue: Mutex<VecDeque<MainEvent>>,
    notify: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

impl MainEventBridge {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(VecDeque::new()),
            notify: Mutex::new(None),
        })
    }

    fn set_notifier(&self, cb: Box<dyn Fn() + Send + Sync>) {
        *self
            .notify
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(cb);
    }

    fn post(&self, event: MainEvent) {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(event);
        if let Some(cb) = self
            .notify
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
        {
            cb();
        }
    }

    fn drain(&self) -> Vec<MainEvent> {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .drain(..)
            .collect()
    }
}

struct BridgeDevicesListener(Arc<MainEventBridge>);
impl DevicesListener for BridgeDevicesListener {
    fn on_devices_changed(&self, snapshot: DevicesSnapshot) {
        self.0.post(MainEvent::Devices(Box::new(snapshot)));
    }
}

struct BridgeNetInterfacesListener(Arc<MainEventBridge>);
impl NetworkInterfacesListener for BridgeNetInterfacesListener {
    fn on_snapshot(&self, snapshot: NetworkInterfacesSnapshot) {
        self.0.post(MainEvent::NetworkInterfaces(snapshot));
    }
}

struct BridgeShortcutsListener(Arc<MainEventBridge>);
impl ShortcutsListener for BridgeShortcutsListener {
    fn on_snapshot(&self, snapshot: ShortcutsSnapshot) {
        self.0.post(MainEvent::Shortcuts(snapshot));
    }
}

struct BridgeSavedNotificationsListener(Arc<MainEventBridge>);
impl NotificationCenterListener for BridgeSavedNotificationsListener {
    fn on_snapshot(&self, snapshot: NotificationCenterSnapshot) {
        self.0.post(MainEvent::SavedNotifications(snapshot));
    }
}

struct BridgePluginsListener(Arc<MainEventBridge>);
impl PluginsListener for BridgePluginsListener {
    fn on_plugins_changed(&self, snapshot: PluginListSnapshot) {
        self.0.post(MainEvent::Plugins(snapshot));
    }
}

struct BridgeTransferProgress {
    bridge: Arc<MainEventBridge>,
    is_export: bool,
}

impl TransferProgressListener for BridgeTransferProgress {
    fn on_progress(&self, progress: f32) {
        let ev = if self.is_export {
            MainEvent::ExportProgress(progress)
        } else {
            MainEvent::ImportProgress(progress)
        };
        self.bridge.post(ev);
    }
}

thread_local! {
    static ACTIVE_MAIN_WINDOW: RefCell<Option<Weak<MainWindowController>>> = const { RefCell::new(None) };
}

fn drain_main_events_on_main_thread() {
    ACTIVE_MAIN_WINDOW.with(|slot| {
        if let Some(ctrl) = slot.borrow().as_ref().and_then(Weak::upgrade) {
            ctrl.drain_events();
        }
    });
}

/// Active initiator Pairing v3 modal state.
#[derive(Debug, Clone)]
pub struct InitiatorPairingModalState {
    pub session_id: String,
    pub peer_app_instance_id: String,
    pub peer_name: String,
    pub fingerprint: String,
    pub pin_expires_at: i64,
    pub submitting: bool,
    pub error_message: Option<String>,
    pub recovery: crosspaste_ui_core::PairingV3Recovery,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenOverlayKey {
    Initiator {
        session_id: String,
        peer_name: String,
        fingerprint: String,
        submitting: bool,
        error_message: Option<String>,
        recovery: crosspaste_ui_core::PairingV3Recovery,
        locale: String,
    },
    Acceptor {
        session_id: String,
        peer_display_name: String,
        pin: Option<String>,
        state: PairingSessionState,
        fingerprint: String,
        locale: String,
    },
}

struct ActiveTokenOverlay {
    key: TokenOverlayKey,
    countdown_label: gtk4::Label,
    expires_at_ms: i64,
}

/// Owns the GTK4 Main Window, its navigation router, reactive subscriptions, and overlays.
pub struct MainWindowController {
    pub window: gtk4::Window,
    sidebar_box: gtk4::Box,
    decoration_bar: gtk4::Box,
    content_container: gtk4::Box,
    toast_stack: gtk4::Box,
    drop_overlay: gtk4::Box,
    drop_overlay_label: gtk4::Label,
    token_overlay_host: gtk4::Box,

    display_server: DisplayServer,
    pub lifecycle: Arc<AppLifecycleController<AppHost>>,
    pub callbacks: MainWindowCallbacks,
    events: Arc<MainEventBridge>,

    // Subscriptions owned by MainWindowController
    devices_sub: RefCell<Option<DevicesSubscriptionHandle>>,
    net_if_sub: RefCell<Option<NetworkInterfacesSubscriptionHandle>>,
    shortcuts_sub: RefCell<Option<ShortcutsSubscriptionHandle>>,
    saved_notif_sub: RefCell<Option<NotificationCenterSubscriptionHandle>>,
    plugins_sub: RefCell<Option<PluginsSubscriptionHandle>>,

    // State
    pub router: RefCell<MainWindowRouter>,
    pub palette: Cell<ThemePalette>,
    pub locale_code: RefCell<String>,
    pub settings: RefCell<Option<SettingsSnapshot>>,
    pub devices: RefCell<Option<DevicesSnapshot>>,
    pub network_interfaces: RefCell<Option<NetworkInterfacesSnapshot>>,
    pub shortcuts: RefCell<ShortcutsSnapshot>,
    pub hotkey_conflicts: RefCell<std::collections::HashSet<ShortcutAction>>,
    pub wayland_shortcuts: RefCell<WaylandShortcutsSnapshot>,
    pub saved_notifications: RefCell<Option<NotificationCenterSnapshot>>,
    pub plugins: RefCell<Option<PluginListSnapshot>>,
    pub storage_stats: RefCell<Option<StorageStatisticsViewModel>>,
    pub storage_stats_tagged_only: Cell<bool>,
    storage_stats_tracker: RefCell<StorageStatsRequestTracker>,
    active_storage_stats_table: RefCell<Option<settings_pages::ActiveStorageStatsTable>>,
    active_storage_counters: RefCell<Option<settings_pages::ActiveStorageCounters>>,
    active_network_counters: RefCell<Option<settings_pages::ActiveNetworkCounters>>,
    pub active_pairing_code_view: RefCell<Option<devices_pages::ActivePairingCodeView>>,
    pub cli_status: RefCell<Option<CliToolStatus>>,
    pub ocr_env: RefCell<Option<crate::ocr::LinuxOcrEnvironment>>,
    pub cli_installing: Cell<bool>,
    pub distinct_sources: RefCell<Vec<String>>,
    pub latest_update: RefCell<Option<UpdateCheckEvaluation>>,

    // UI transient state
    pub always_on_top: Cell<bool>,
    pub show_offline_devices: Cell<bool>,
    pub proxy_expanded: Cell<bool>,
    pub changelog_expanded: Cell<bool>,
    pub first_launch_completed: Cell<bool>,
    pub export_running: Cell<bool>,
    pub export_progress: Cell<f32>,
    pub import_running: Cell<bool>,
    pub import_progress: Cell<f32>,
    pub is_migrating: Cell<bool>,
    pub last_import_result: RefCell<Option<ImportResult>>,
    pub initiator_modal: RefCell<Option<InitiatorPairingModalState>>,
    active_token_overlay: RefCell<Option<ActiveTokenOverlay>>,
    pub dismissed_acceptor_session_id: RefCell<Option<String>>,
    last_show_pairing_code_seq: Cell<Option<u64>>,
    pairing_code_active: Cell<bool>,
    pairing_countdown_source: RefCell<Option<glib::SourceId>>,
    storage_stats_refresh_source: RefCell<Option<glib::SourceId>>,
    height_preview_hide_source: RefCell<Option<glib::SourceId>>,
    height_commit_debounce: RefCell<Option<glib::SourceId>>,
    pending_search_height: Cell<Option<u32>>,
    previewing_search_height: Cell<bool>,
}

impl MainWindowController {
    pub fn new(
        app: &gtk4::Application,
        display_server: DisplayServer,
        lifecycle: Arc<AppLifecycleController<AppHost>>,
        initial_palette: ThemePalette,
        initial_locale: String,
        callbacks: MainWindowCallbacks,
    ) -> Rc<Self> {
        let usable_h = active_monitor_usable_height(display_server);
        let (win_w, win_h) = MainWindowMetrics::clamped_logical_size(usable_h);

        let window = gtk4::Window::builder()
            .application(app)
            .title(MAIN_WINDOW_TITLE)
            .default_width(win_w)
            .default_height(win_h)
            .resizable(false)
            .decorated(false)
            .hide_on_close(true)
            .build();
        window.add_css_class("cp-main-window");
        crate::wayland_layer_shell::apply_borderless_window_chrome(&window, display_server);
        window.set_size_request(win_w, win_h);

        let overlay = gtk4::Overlay::new();
        overlay.add_css_class("cp-main-surface");
        overlay.set_overflow(gtk4::Overflow::Hidden);
        overlay.set_hexpand(true);
        overlay.set_vexpand(true);

        let main_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        main_row.set_hexpand(true);
        main_row.set_vexpand(true);

        // Left 160px sidebar column: 64px top drag strip + scrollable menu below
        let sidebar_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        sidebar_col.add_css_class("cp-main-sidebar");
        sidebar_col.set_width_request(MainWindowMetrics::SIDEBAR_WIDTH);
        sidebar_col.set_hexpand(false);
        sidebar_col.set_vexpand(true);

        let sidebar_drag_fill = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        sidebar_drag_fill.set_size_request(
            MainWindowMetrics::SIDEBAR_WIDTH,
            MainWindowMetrics::WINDOW_DECORATION_HEIGHT,
        );
        sidebar_drag_fill.set_hexpand(true);
        let sidebar_drag_handle = gtk4::WindowHandle::new();
        sidebar_drag_handle.add_css_class("cp-main-sidebar-drag");
        sidebar_drag_handle.set_size_request(
            MainWindowMetrics::SIDEBAR_WIDTH,
            MainWindowMetrics::WINDOW_DECORATION_HEIGHT,
        );
        sidebar_drag_handle.set_child(Some(&sidebar_drag_fill));

        let sidebar_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .width_request(MainWindowMetrics::SIDEBAR_WIDTH)
            .hexpand(false)
            .vexpand(true)
            .build();
        sidebar_scroll.add_css_class("cp-main-sidebar-scroll");

        let sidebar_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        sidebar_box.set_vexpand(true);
        sidebar_box.set_width_request(MainWindowMetrics::SIDEBAR_WIDTH);
        sidebar_scroll.set_child(Some(&sidebar_box));

        sidebar_col.append(&sidebar_drag_handle);
        sidebar_col.append(&sidebar_scroll);

        // 1px vertical divider (spans full height including the 64px top bar)
        let divider = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        divider.add_css_class("cp-main-divider");
        divider.set_width_request(MainWindowMetrics::DIVIDER_WIDTH);
        divider.set_vexpand(true);

        // Right 439px content pane
        let right_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        right_col.add_css_class("cp-main-content-pane");
        right_col.set_hexpand(true);
        right_col.set_vexpand(true);
        right_col.set_width_request(MainWindowMetrics::CONTENT_WIDTH);

        let decoration_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        decoration_bar.add_css_class("cp-main-decoration");
        decoration_bar.set_size_request(-1, MainWindowMetrics::WINDOW_DECORATION_HEIGHT);
        decoration_bar.set_hexpand(true);
        decoration_bar.set_valign(gtk4::Align::Fill);

        let decoration_handle = gtk4::WindowHandle::new();
        decoration_handle.set_hexpand(true);
        decoration_handle.set_size_request(-1, MainWindowMetrics::WINDOW_DECORATION_HEIGHT);
        decoration_handle.set_child(Some(&decoration_bar));

        let content_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .build();
        content_scroll.add_css_class("cp-main-content-scroll");

        let content_container = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        content_container.set_margin_start(16);
        content_container.set_margin_end(16);
        content_container.set_margin_bottom(16);
        content_container.set_hexpand(true);
        content_container.set_vexpand(true);
        content_scroll.set_child(Some(&content_container));

        right_col.append(&decoration_handle);
        right_col.append(&content_scroll);

        main_row.append(&sidebar_col);
        main_row.append(&divider);
        main_row.append(&right_col);
        overlay.set_child(Some(&main_row));

        // Toast overlay (below 64px decoration bar, centered, 280..400px)
        let toast_stack = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        toast_stack.set_halign(gtk4::Align::Center);
        toast_stack.set_valign(gtk4::Align::Start);
        toast_stack.set_margin_top(MainWindowMetrics::WINDOW_DECORATION_HEIGHT + 6);
        toast_stack.set_can_target(false);
        overlay.add_overlay(&toast_stack);

        // Drag-and-drop overlay
        let drop_overlay = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        drop_overlay.add_css_class("cp-drop-overlay");
        drop_overlay.set_halign(gtk4::Align::Fill);
        drop_overlay.set_valign(gtk4::Align::Fill);
        drop_overlay.set_visible(false);
        drop_overlay.set_can_target(false);
        let drop_inner = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        drop_inner.set_halign(gtk4::Align::Center);
        drop_inner.set_valign(gtk4::Align::Center);
        drop_inner.set_vexpand(true);
        drop_inner.append(&icon_image(CrossPasteIcon::UploadFile, 36));
        let drop_overlay_label = gtk4::Label::new(None);
        drop_overlay_label.add_css_class("cp-row-title");
        drop_overlay_label.set_wrap(true);
        drop_overlay_label.set_justify(gtk4::Justification::Center);
        drop_inner.append(&drop_overlay_label);
        drop_overlay.append(&drop_inner);
        overlay.add_overlay(&drop_overlay);

        // Token / Pairing v3 modal overlay host
        let token_overlay_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        token_overlay_host.add_css_class("cp-modal-scrim");
        token_overlay_host.set_halign(gtk4::Align::Fill);
        token_overlay_host.set_valign(gtk4::Align::Fill);
        token_overlay_host.set_visible(false);
        overlay.add_overlay(&token_overlay_host);

        // Linux undecorated window 1px outline matching Kotlin `MainWindow.kt#mainWindowOutline`.
        let outline_frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        outline_frame.add_css_class("cp-main-outline");
        outline_frame.set_halign(gtk4::Align::Fill);
        outline_frame.set_valign(gtk4::Align::Fill);
        outline_frame.set_can_target(false);
        overlay.add_overlay(&outline_frame);

        window.set_child(Some(&overlay));

        let events = MainEventBridge::new();
        events.set_notifier(Box::new(|| {
            glib::MainContext::default().invoke(drain_main_events_on_main_thread);
        }));

        let controller = Rc::new(Self {
            window,
            sidebar_box,
            decoration_bar,
            content_container,
            toast_stack,
            drop_overlay,
            drop_overlay_label,
            token_overlay_host,
            display_server,
            lifecycle,
            callbacks,
            events,
            devices_sub: RefCell::new(None),
            net_if_sub: RefCell::new(None),
            shortcuts_sub: RefCell::new(None),
            saved_notif_sub: RefCell::new(None),
            plugins_sub: RefCell::new(None),
            router: RefCell::new(MainWindowRouter::new(MainWindowRoute::Devices)),
            palette: Cell::new(initial_palette),
            locale_code: RefCell::new(initial_locale),
            settings: RefCell::new(None),
            devices: RefCell::new(None),
            network_interfaces: RefCell::new(None),
            shortcuts: RefCell::new(default_shortcuts_snapshot()),
            hotkey_conflicts: RefCell::new(std::collections::HashSet::new()),
            wayland_shortcuts: RefCell::new(WaylandShortcutsSnapshot::default()),
            saved_notifications: RefCell::new(None),
            plugins: RefCell::new(None),
            storage_stats: RefCell::new(None),
            storage_stats_tagged_only: Cell::new(false),
            storage_stats_tracker: RefCell::new(StorageStatsRequestTracker::default()),
            active_storage_stats_table: RefCell::new(None),
            active_storage_counters: RefCell::new(None),
            active_network_counters: RefCell::new(None),
            active_pairing_code_view: RefCell::new(None),
            cli_status: RefCell::new(None),
            ocr_env: RefCell::new(None),
            cli_installing: Cell::new(false),
            distinct_sources: RefCell::new(Vec::new()),
            latest_update: RefCell::new(None),
            always_on_top: Cell::new(false),
            show_offline_devices: Cell::new(false),
            proxy_expanded: Cell::new(false),
            changelog_expanded: Cell::new(false),
            first_launch_completed: Cell::new(false),
            export_running: Cell::new(false),
            export_progress: Cell::new(0.0),
            import_running: Cell::new(false),
            import_progress: Cell::new(0.0),
            is_migrating: Cell::new(false),
            last_import_result: RefCell::new(None),
            initiator_modal: RefCell::new(None),
            active_token_overlay: RefCell::new(None),
            dismissed_acceptor_session_id: RefCell::new(None),
            last_show_pairing_code_seq: Cell::new(None),
            pairing_code_active: Cell::new(false),
            pairing_countdown_source: RefCell::new(None),
            storage_stats_refresh_source: RefCell::new(None),
            height_preview_hide_source: RefCell::new(None),
            height_commit_debounce: RefCell::new(None),
            pending_search_height: Cell::new(None),
            previewing_search_height: Cell::new(false),
        });

        ACTIVE_MAIN_WINDOW.with(|slot| {
            *slot.borrow_mut() = Some(Rc::downgrade(&controller));
        });

        controller.wire_window_events();
        controller.wire_drop_target();
        controller.render_all();
        controller
    }

    fn wire_window_events(self: &Rc<Self>) {
        // Hide cleanly on close and stop PairingCode/height-preview sessions.
        {
            let ctrl = self.clone();
            self.window.connect_close_request(move |_| {
                ctrl.on_window_hidden();
                ctrl.window.set_visible(false);
                (ctrl.callbacks.on_hidden)();
                glib::Propagation::Stop
            });
        }

        // Esc closes modal overlay or navigates back when on a sub-page.
        {
            let ctrl = self.clone();
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.connect_key_pressed(move |_, key, _, modifiers| {
                if key == gdk::Key::Escape {
                    if ctrl.initiator_modal.borrow().is_some() {
                        ctrl.close_initiator_modal();
                        return glib::Propagation::Stop;
                    }
                    if ctrl.router.borrow().can_navigate_back() {
                        ctrl.navigate_back();
                        return glib::Propagation::Stop;
                    }
                }
                if modifiers.contains(gdk::ModifierType::CONTROL_MASK)
                    && matches!(key, gdk::Key::q | gdk::Key::Q)
                {
                    (ctrl.callbacks.on_quit)();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            self.window.add_controller(key_ctrl);
        }

        // Reapply X11 always-on-top when mapped.
        {
            let ctrl = self.clone();
            self.window.connect_map(move |_| {
                if ctrl.always_on_top.get() {
                    ctrl.apply_x11_always_on_top();
                }
            });
        }

        // Capture pointer/touch release at the window level so releasing a Scale drag (even when
        // the pointer moved outside the Scale widget) commits any pending Search Window height
        // immediately without fighting GtkScale's internal GestureDrag claim.
        {
            let ctrl = self.clone();
            let legacy = gtk4::EventControllerLegacy::new();
            legacy.set_propagation_phase(gtk4::PropagationPhase::Capture);
            legacy.connect_event(move |_, event| {
                if matches!(
                    event.event_type(),
                    gdk::EventType::ButtonRelease | gdk::EventType::TouchEnd
                ) && let Some(h) = ctrl.pending_search_height.get()
                {
                    ctrl.commit_search_height(h);
                }
                glib::Propagation::Proceed
            });
            self.window.add_controller(legacy);
        }
    }

    fn wire_drop_target(self: &Rc<Self>) {
        let drop_target = gtk4::DropTarget::builder()
            .actions(gdk::DragAction::COPY)
            .build();
        drop_target.set_types(&[gdk::FileList::static_type(), gio::File::static_type()]);
        {
            let ctrl = self.clone();
            drop_target.connect_enter(move |_, _, _| {
                let on_import = ctrl.router.borrow().current_route() == MainWindowRoute::ImportData;
                let key = if on_import {
                    "drop_to_import"
                } else {
                    "drop_to_clipboard_and_sync"
                };
                ctrl.drop_overlay_label.set_text(&ctrl.translate(key));
                ctrl.drop_overlay.set_visible(true);
                gdk::DragAction::COPY
            });
        }
        {
            let ctrl = self.clone();
            drop_target.connect_leave(move |_| {
                ctrl.drop_overlay.set_visible(false);
            });
        }
        {
            let ctrl = self.clone();
            drop_target.connect_drop(move |_, value, _, _| {
                ctrl.drop_overlay.set_visible(false);
                let paths: Vec<PathBuf> = if let Ok(list) = value.get::<gdk::FileList>() {
                    list.files().into_iter().filter_map(|f| f.path()).collect()
                } else if let Ok(file) = value.get::<gio::File>() {
                    file.path().into_iter().collect()
                } else {
                    return false;
                };
                let on_import = ctrl.router.borrow().current_route() == MainWindowRoute::ImportData;
                let Some(action) = classify_dropped_paths(paths, on_import) else {
                    return false;
                };
                match action {
                    MainWindowDropAction::ImportSingle(path) => {
                        ctrl.navigate_and_clear_stack(MainWindowRoute::ImportData, None);
                        ctrl.spawn_import_pastes(path.to_string_lossy().into_owned());
                    }
                    MainWindowDropAction::RejectImport => {
                        ctrl.show_toast(
                            &ctrl.translate("import_fail"),
                            Some(&ctrl.translate("drop_import_hint")),
                            NotificationMessageType::Warning,
                            3_500,
                        );
                    }
                    MainWindowDropAction::SyncFiles(file_paths) => {
                        ctrl.spawn_consume_dropped_files(file_paths);
                    }
                }
                true
            });
        }
        self.window.add_controller(drop_target);
    }

    // ========================================================================
    // Lifecycle & External Coordination
    // ========================================================================

    pub fn attach_host_subscriptions(self: &Rc<Self>) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };

        // Seed changelog baseline once matching Kotlin `MainMenuView.kt`.
        let _ = host.seed_changelog_version_if_needed();
        let _ = host.load_saved_notifications();

        if let Ok(sub) =
            host.subscribe_devices(Arc::new(BridgeDevicesListener(self.events.clone())))
        {
            *self.devices_sub.borrow_mut() = Some(sub);
        }
        if let Ok(sub) = host.subscribe_network_interfaces(Arc::new(BridgeNetInterfacesListener(
            self.events.clone(),
        ))) {
            *self.net_if_sub.borrow_mut() = Some(sub);
        }
        if let Ok(sub) =
            host.subscribe_shortcuts(Arc::new(BridgeShortcutsListener(self.events.clone())))
        {
            *self.shortcuts_sub.borrow_mut() = Some(sub);
        }
        if let Ok(sub) = host.subscribe_saved_notifications(Arc::new(
            BridgeSavedNotificationsListener(self.events.clone()),
        )) {
            *self.saved_notif_sub.borrow_mut() = Some(sub);
        }
        if let Ok(sub) =
            host.subscribe_plugins(Arc::new(BridgePluginsListener(self.events.clone())))
        {
            *self.plugins_sub.borrow_mut() = Some(sub);
        }
    }

    pub fn detach_subscriptions(&self) {
        self.on_window_hidden();
        self.devices_sub.borrow_mut().take();
        self.net_if_sub.borrow_mut().take();
        self.shortcuts_sub.borrow_mut().take();
        self.saved_notif_sub.borrow_mut().take();
        self.plugins_sub.borrow_mut().take();
    }

    /// Shows the Main Window at `route` (clearing stack if `clear_stack`).
    pub fn show_route(
        self: &Rc<Self>,
        route: MainWindowRoute,
        trigger: MainWindowTrigger,
        activation_token: Option<String>,
    ) {
        let usable_h = active_monitor_usable_height(self.display_server);
        let (win_w, win_h) = MainWindowMetrics::clamped_logical_size(usable_h);
        self.window.set_default_size(win_w, win_h);
        self.window.set_size_request(win_w, win_h);

        let prev_route = self.router.borrow().current_route();
        self.router
            .borrow_mut()
            .navigate_and_clear_stack(route, None);
        self.on_route_changed(prev_route, route, trigger);

        if let Some(token) = activation_token {
            self.window.set_startup_id(&token);
        }
        self.window.set_visible(true);
        self.window.present();
        if self.always_on_top.get() {
            self.apply_x11_always_on_top();
        }
    }

    pub fn navigate(self: &Rc<Self>, route: MainWindowRoute, parameter: Option<String>) {
        let prev = self.router.borrow().current_route();
        if self.router.borrow_mut().navigate(route, parameter) {
            self.on_route_changed(prev, route, MainWindowTrigger::User);
        }
    }

    pub fn navigate_and_clear_stack(
        self: &Rc<Self>,
        route: MainWindowRoute,
        parameter: Option<String>,
    ) {
        let prev = self.router.borrow().current_route();
        if self
            .router
            .borrow_mut()
            .navigate_and_clear_stack(route, parameter)
        {
            self.on_route_changed(prev, route, MainWindowTrigger::User);
        }
    }

    pub fn navigate_back(self: &Rc<Self>) {
        let prev = self.router.borrow().current_route();
        if self.router.borrow_mut().navigate_back() {
            let next = self.router.borrow().current_route();
            self.on_route_changed(prev, next, MainWindowTrigger::User);
        }
    }

    fn on_route_changed(
        self: &Rc<Self>,
        prev: MainWindowRoute,
        next: MainWindowRoute,
        trigger: MainWindowTrigger,
    ) {
        // Leaving Appearance page cancels any active Search Window height preview.
        if prev == MainWindowRoute::AppearanceSettings
            && next != MainWindowRoute::AppearanceSettings
        {
            self.end_search_height_preview();
        }

        // Entering/leaving PairingCode manages QR rotation & local Pairing v3 acceptance window.
        if prev == MainWindowRoute::PairingCode && next != MainWindowRoute::PairingCode {
            self.stop_pairing_code_session();
        }
        if next == MainWindowRoute::PairingCode {
            self.start_pairing_code_session(trigger);
        }

        // Entering/leaving StorageSettings manages 5s statistics refresh (matches Kotlin/macOS/Windows).
        if prev == MainWindowRoute::StorageSettings && next != MainWindowRoute::StorageSettings {
            self.stop_storage_stats_refresh();
        }
        if next == MainWindowRoute::StorageSettings {
            self.spawn_load_storage_stats();
            self.start_storage_stats_refresh();
        }

        // Entering SourceControl refreshes distinct paste sources.
        if next == MainWindowRoute::SourceControl {
            self.spawn_load_distinct_sources();
        }

        // Entering CliTool probes CLI availability off-thread.
        if next == MainWindowRoute::CliTool {
            self.spawn_inspect_cli_tool();
        }

        // Entering OcrSettings probes local Tesseract binary & language packs off-thread.
        if next == MainWindowRoute::OcrSettings {
            self.spawn_probe_ocr();
        }

        // Entering Plugins refreshes installed plugins off-thread (matches macOS/Windows parity).
        if next == MainWindowRoute::Plugins {
            self.spawn_reload_plugins();
        }

        // Entering ChangeLog clears the unread badge by recording current app version.
        if next == MainWindowRoute::ChangeLog {
            self.mark_changelog_seen();
        }

        // Entering NotificationCenter refreshes saved notifications.
        if next == MainWindowRoute::NotificationCenter
            && let Some(host) = self.lifecycle.active_host()
        {
            let _ = host.load_saved_notifications();
        }

        self.render_all();
    }

    fn on_window_hidden(&self) {
        self.stop_pairing_code_session();
        self.stop_storage_stats_refresh();
        self.end_search_height_preview();
    }

    pub fn hide_window(&self) {
        self.on_window_hidden();
        self.window.set_visible(false);
        (self.callbacks.on_hidden)();
    }

    fn start_storage_stats_refresh(self: &Rc<Self>) {
        if self.storage_stats_refresh_source.borrow().is_some() {
            return;
        }
        let ctrl_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local(Duration::from_secs(5), move || {
            let Some(ctrl) = ctrl_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !ctrl.window.is_visible()
                || ctrl.router.borrow().current_route() != MainWindowRoute::StorageSettings
            {
                ctrl.storage_stats_refresh_source.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            ctrl.spawn_load_storage_stats_periodic();
            glib::ControlFlow::Continue
        });
        *self.storage_stats_refresh_source.borrow_mut() = Some(src);
    }

    fn stop_storage_stats_refresh(&self) {
        if let Some(src) = self.storage_stats_refresh_source.borrow_mut().take() {
            src.remove();
        }
        self.storage_stats_tracker.borrow_mut().reset_generation();
    }

    pub fn register_storage_stats_table(&self, table: settings_pages::ActiveStorageStatsTable) {
        *self.active_storage_stats_table.borrow_mut() = Some(table);
    }

    pub fn register_storage_counters(&self, counters: settings_pages::ActiveStorageCounters) {
        *self.active_storage_counters.borrow_mut() = Some(counters);
    }

    pub fn register_network_counters(&self, counters: settings_pages::ActiveNetworkCounters) {
        *self.active_network_counters.borrow_mut() = Some(counters);
    }

    pub fn register_pairing_code_view(&self, view: devices_pages::ActivePairingCodeView) {
        *self.active_pairing_code_view.borrow_mut() = Some(view);
    }

    fn sync_storage_counters_in_place(&self, settings: &SettingsSnapshot) -> bool {
        let counters = self.active_storage_counters.borrow().clone();
        if let Some(counters) = counters {
            if counters.sync_from_settings(settings) {
                return true;
            }
            self.active_storage_counters.borrow_mut().take();
        }
        false
    }

    fn sync_network_counters_in_place(&self, settings: &SettingsSnapshot) -> bool {
        let counters = self.active_network_counters.borrow().clone();
        if let Some(counters) = counters {
            if counters.sync_from_settings(settings) {
                return true;
            }
            self.active_network_counters.borrow_mut().take();
        }
        false
    }

    fn refresh_storage_stats_table(&self) -> bool {
        let table = self.active_storage_stats_table.borrow().clone();
        if let Some(table) = table {
            let stats = self.storage_stats.borrow();
            let updated = table.update_stats(stats.as_ref());
            drop(stats);
            if updated {
                return true;
            }
            self.active_storage_stats_table.borrow_mut().take();
        }
        false
    }

    pub fn set_storage_stats_tagged_only(self: &Rc<Self>, tagged_only: bool) {
        if self.storage_stats_tagged_only.replace(tagged_only) != tagged_only {
            self.storage_stats_tracker.borrow_mut().reset_generation();
            *self.storage_stats.borrow_mut() = None;
            let updated_in_place = {
                let table = self.active_storage_stats_table.borrow().clone();
                table.is_some_and(|t| t.set_tagged_only(tagged_only) && t.update_stats(None))
            };
            if !updated_in_place {
                self.active_storage_stats_table.borrow_mut().take();
                self.render_content();
            }
            self.spawn_load_storage_stats();
        }
    }

    /// Updates the set of global shortcuts that failed X11 `GrabKey` (e.g. `BadAccess` conflict
    /// with the window manager or another client) and refreshes the Shortcuts page if visible.
    pub fn on_hotkey_conflicts_updated(
        self: &Rc<Self>,
        conflicts: std::collections::HashSet<ShortcutAction>,
    ) {
        if *self.hotkey_conflicts.borrow() == conflicts {
            return;
        }
        *self.hotkey_conflicts.borrow_mut() = conflicts;
        if self.window.is_visible()
            && self.router.borrow().current_route() == MainWindowRoute::ShortcutKeys
        {
            self.render_content();
        }
    }

    /// Updates compositor-reported Wayland `GlobalShortcuts` portal state and refreshes the
    /// Shortcuts page if currently visible.
    pub fn on_wayland_shortcuts_updated(self: &Rc<Self>, state: WaylandShortcutsSnapshot) {
        if *self.wayland_shortcuts.borrow() == state {
            return;
        }
        *self.wayland_shortcuts.borrow_mut() = state;
        if self.window.is_visible()
            && self.router.borrow().current_route() == MainWindowRoute::ShortcutKeys
        {
            self.render_content();
        }
    }

    /// Hides the Main Window when it is visible and has no active modal dialog (such as a file
    /// chooser, shortcut capture dialog, confirmation dialog, or pairing PIN overlay).
    /// Matches Kotlin `DesktopShortKeysAction.hideWindow()`.
    pub fn hide_if_visible_without_modal(&self) -> bool {
        if !self.window.is_visible() {
            return false;
        }
        if self.token_overlay_host.is_visible() || widgets::has_active_native_file_chooser() {
            return false;
        }
        // Check all GTK toplevel windows (not just `app.windows()`), because modal child dialogs
        // built with `transient_for` + `modal(true)` without `.application(...)` are not listed
        // in `GtkApplication::windows()`.
        let toplevels = gtk4::Window::toplevels();
        for idx in 0..toplevels.n_items() {
            if let Some(win) = toplevels
                .item(idx)
                .and_then(|obj| obj.downcast::<gtk4::Window>().ok())
                && win != self.window
                && win.is_visible()
                && win.transient_for().as_ref() == Some(&self.window)
            {
                return false;
            }
        }
        self.window.set_visible(false);
        self.on_window_hidden();
        (self.callbacks.on_hidden)();
        true
    }

    pub fn set_first_launch_completed(self: &Rc<Self>, completed: bool) {
        if self.first_launch_completed.replace(completed) != completed {
            self.render_sidebar();
        }
    }

    pub fn on_settings_updated(self: &Rc<Self>, snapshot: SettingsSnapshot) {
        let prev = self.settings.borrow().clone();
        *self.settings.borrow_mut() = Some(snapshot.clone());
        if prev.as_ref().is_none_or(|p| {
            p.show_changelog_badge != snapshot.show_changelog_badge
                || p.show_tutorial != snapshot.show_tutorial
        }) {
            self.render_sidebar();
        }
        let route = self.router.borrow().current_route();
        // Do not destroy the active Appearance height slider mid-preview when an echoed
        // height-only snapshot arrives.
        if route == MainWindowRoute::AppearanceSettings
            && self.previewing_search_height.get()
            && prev.as_ref().is_some_and(|p| {
                p.theme_mode == snapshot.theme_mode
                    && p.font == snapshot.font
                    && p.show_paste_panel_button == snapshot.show_paste_panel_button
                    && p.paste_panel_button_size == snapshot.paste_panel_button_size
            })
        {
            return;
        }
        // Sync numeric counters in place on Storage/Network pages so saving one counter on blur
        // never tears down a sibling counter's focus or uncommitted draft.
        if route == MainWindowRoute::StorageSettings
            && prev.as_ref().is_some_and(|p| {
                settings_pages::storage_settings_only_counters_changed(p, &snapshot)
            })
            && self.sync_storage_counters_in_place(&snapshot)
        {
            return;
        }
        if route == MainWindowRoute::NetworkSettings
            && prev.as_ref().is_some_and(|p| {
                settings_pages::network_settings_only_counters_changed(p, &snapshot)
            })
            && self.sync_network_counters_in_place(&snapshot)
        {
            return;
        }
        if matches!(
            route,
            MainWindowRoute::PairingCode
                | MainWindowRoute::Settings
                | MainWindowRoute::AppearanceSettings
                | MainWindowRoute::PasteboardSettings
                | MainWindowRoute::SourceControl
                | MainWindowRoute::NetworkSettings
                | MainWindowRoute::StorageSettings
                | MainWindowRoute::Extension
                | MainWindowRoute::McpSettings
                | MainWindowRoute::OcrSettings
                | MainWindowRoute::About
        ) {
            self.render_content();
        }
    }

    pub fn on_theme_updated(self: &Rc<Self>, palette: ThemePalette) {
        self.palette.set(palette);
        self.render_all();
    }

    pub fn on_locale_updated(self: &Rc<Self>, locale_code: String) {
        *self.locale_code.borrow_mut() = locale_code;
        self.render_all();
    }

    pub fn show_toast(
        &self,
        title: &str,
        message: Option<&str>,
        kind: NotificationMessageType,
        duration_ms: u64,
    ) {
        if !self.window.is_visible() {
            return;
        }
        let css_class = match kind {
            NotificationMessageType::Info => "cp-toast-info",
            NotificationMessageType::Success => "cp-toast-success",
            NotificationMessageType::Warning => "cp-toast-warn",
            NotificationMessageType::Error => "cp-toast-error",
        };
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        card.add_css_class(css_class);
        card.set_size_request(280, -1);

        let title_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
        title_lbl.set_xalign(0.0);
        title_lbl.set_wrap(true);
        title_lbl.set_max_width_chars(48);
        card.append(&title_lbl);

        if let Some(msg) = message
            && !msg.is_empty()
        {
            let msg_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(msg)));
            msg_lbl.set_xalign(0.0);
            msg_lbl.set_wrap(true);
            msg_lbl.set_max_width_chars(48);
            card.append(&msg_lbl);
        }

        self.toast_stack.append(&card);

        let stack_weak = self.toast_stack.downgrade();
        let card_weak = card.downgrade();
        glib::timeout_add_local_once(Duration::from_millis(duration_ms.max(1_500)), move || {
            if let (Some(stack), Some(c)) = (stack_weak.upgrade(), card_weak.upgrade()) {
                stack.remove(&c);
            }
        });
    }

    /// Updates the cached latest-release evaluation from periodic or manual update checks,
    /// refreshing the sidebar indicator and ChangeLog update banner when visible.
    pub fn set_latest_update(self: &Rc<Self>, eval: Option<UpdateCheckEvaluation>) {
        let changed = *self.latest_update.borrow() != eval;
        *self.latest_update.borrow_mut() = eval;
        if changed {
            self.render_sidebar();
            if self.router.borrow().current_route() == MainWindowRoute::ChangeLog {
                self.render_content();
            }
        }
    }

    /// Shows the in-app Update Available dialog when a newer release is found.
    pub fn show_update_dialog(self: &Rc<Self>, eval: UpdateCheckEvaluation) {
        let dialog = gtk4::Window::builder()
            .transient_for(&self.window)
            .modal(true)
            .title(self.translate("update_available"))
            .default_width(380)
            .resizable(false)
            .build();
        dialog.add_css_class("cp-main-window");

        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        root.set_margin_top(18);
        root.set_margin_bottom(18);
        root.set_margin_start(18);
        root.set_margin_end(18);

        let title = gtk4::Label::new(Some(&format!(
            "{} (v{})",
            self.translate("update_available"),
            eval.latest_version
        )));
        title.add_css_class("cp-row-title");
        title.set_xalign(0.0);
        root.append(&title);

        let desc = gtk4::Label::new(Some(&self.translate("update_available_dialog_desc")));
        desc.add_css_class("cp-row-subtitle");
        desc.set_xalign(0.0);
        desc.set_wrap(true);
        root.append(&desc);

        let version_info = gtk4::Label::new(Some(&format!(
            "v{} → v{}",
            eval.current_version, eval.latest_version
        )));
        version_info.add_css_class("cp-muted");
        version_info.set_xalign(0.0);
        root.append(&version_info);

        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        actions.set_halign(gtk4::Align::End);
        actions.set_margin_top(6);

        let later_btn = gtk4::Button::with_label(&self.translate("later"));
        later_btn.add_css_class("cp-tonal-btn");
        let dlg_later = dialog.clone();
        later_btn.connect_clicked(move |_| dlg_later.close());

        let dl_btn = gtk4::Button::with_label(&self.translate("update_download"));
        dl_btn.add_css_class("cp-primary-btn");
        let dlg_dl = dialog.clone();
        let open_ext = self.callbacks.on_open_external.clone();
        let url = eval.release_url;
        dl_btn.connect_clicked(move |_| {
            dlg_dl.close();
            open_ext(&url);
        });

        actions.append(&later_btn);
        actions.append(&dl_btn);
        root.append(&actions);

        dialog.set_child(Some(&root));
        dialog.present();
    }

    // ========================================================================
    // Search Window Live Height Preview (Appearance Settings)
    // ========================================================================

    pub fn preview_search_height(self: &Rc<Self>, height: u32) {
        self.previewing_search_height.set(true);
        self.pending_search_height.set(Some(height));
        (self.callbacks.on_preview_search_height)(height);

        if let Some(src) = self.height_preview_hide_source.borrow_mut().take() {
            src.remove();
        }
        let ctrl_weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_secs(3), move || {
            if let Some(ctrl) = ctrl_weak.upgrade() {
                ctrl.height_preview_hide_source.borrow_mut().take();
                ctrl.end_search_height_preview();
            }
        });
        *self.height_preview_hide_source.borrow_mut() = Some(id);

        // Schedule a debounced persist so keyboard adjustments or drags without a matching
        // release event still persist reliably.
        if let Some(src) = self.height_commit_debounce.borrow_mut().take() {
            src.remove();
        }
        let ctrl_save = Rc::downgrade(self);
        let save_id = glib::timeout_add_local_once(Duration::from_millis(350), move || {
            if let Some(ctrl) = ctrl_save.upgrade() {
                ctrl.height_commit_debounce.borrow_mut().take();
                if let Some(pending) = ctrl.pending_search_height.get() {
                    ctrl.commit_search_height(pending);
                }
            }
        });
        *self.height_commit_debounce.borrow_mut() = Some(save_id);
    }

    pub fn commit_search_height(&self, height: u32) {
        self.pending_search_height.set(None);
        if let Some(src) = self.height_commit_debounce.borrow_mut().take() {
            src.remove();
        }
        if self
            .settings
            .borrow()
            .as_ref()
            .is_some_and(|s| s.search_window_height == height)
        {
            return;
        }
        self.update_settings_patch(SettingsPatch {
            search_window_height: Some(height),
            ..Default::default()
        });
    }

    fn end_search_height_preview(&self) {
        if let Some(pending) = self.pending_search_height.take() {
            self.commit_search_height(pending);
        }
        if let Some(src) = self.height_preview_hide_source.borrow_mut().take() {
            src.remove();
        }
        if self.previewing_search_height.replace(false) {
            (self.callbacks.on_end_preview_search_height)();
        }
    }

    // ========================================================================
    // Pairing Code Session & Countdown Timer
    // ========================================================================

    fn start_pairing_code_session(self: &Rc<Self>, trigger: MainWindowTrigger) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        self.pairing_code_active.set(true);
        let _ = host.pairing_qr_start();
        if trigger == MainWindowTrigger::User {
            let _ = host.pairing_v3_open_acceptance_window();
        }
        self.ensure_pairing_countdown_timer();
    }

    fn stop_pairing_code_session(&self) {
        if let Some(src) = self.pairing_countdown_source.borrow_mut().take() {
            src.remove();
        }
        if !self.pairing_code_active.replace(false) {
            return;
        }
        if let Some(host) = self.lifecycle.active_host() {
            let _ = host.pairing_qr_stop();
            let _ = host.pairing_v3_close_acceptance_window();
        }
    }

    fn ensure_pairing_countdown_timer(self: &Rc<Self>) {
        if self.pairing_countdown_source.borrow().is_some() {
            return;
        }
        let ctrl_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local(Duration::from_secs(1), move || {
            let Some(ctrl) = ctrl_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let on_pairing = ctrl.router.borrow().current_route() == MainWindowRoute::PairingCode;
            let has_modal =
                ctrl.initiator_modal.borrow().is_some() || ctrl.active_acceptor_session().is_some();
            if !on_pairing && !has_modal {
                ctrl.pairing_countdown_source.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            if on_pairing {
                devices_pages::refresh_pairing_code_countdown(&ctrl);
            }
            if has_modal {
                ctrl.refresh_token_overlay_countdown();
            }
            glib::ControlFlow::Continue
        });
        *self.pairing_countdown_source.borrow_mut() = Some(src);
    }

    // ========================================================================
    // Event Drain
    // ========================================================================

    fn drain_events(self: &Rc<Self>) {
        for event in self.events.drain() {
            match event {
                MainEvent::Devices(snapshot) => self.handle_devices_snapshot(*snapshot),
                MainEvent::NetworkInterfaces(snapshot) => {
                    *self.network_interfaces.borrow_mut() = Some(snapshot);
                    if self.router.borrow().current_route() == MainWindowRoute::NetworkSettings {
                        self.render_content();
                    }
                }
                MainEvent::Shortcuts(snapshot) => {
                    *self.shortcuts.borrow_mut() = snapshot;
                    if self.router.borrow().current_route() == MainWindowRoute::ShortcutKeys {
                        self.render_content();
                    }
                }
                MainEvent::SavedNotifications(snapshot) => {
                    *self.saved_notifications.borrow_mut() = Some(snapshot);
                    self.render_decoration_bar();
                    if self.router.borrow().current_route() == MainWindowRoute::NotificationCenter {
                        self.render_content();
                    }
                }
                MainEvent::Plugins(snapshot) => {
                    *self.plugins.borrow_mut() = Some(snapshot);
                    if self.router.borrow().current_route() == MainWindowRoute::Plugins {
                        self.render_content();
                    }
                }
                MainEvent::StorageStats { token, result } => {
                    let should_apply = self.storage_stats_tracker.borrow_mut().complete_request(
                        token,
                        self.storage_stats_tagged_only.get(),
                        result.is_ok(),
                    );
                    if !should_apply {
                        continue;
                    }
                    if let Ok(stats) = *result {
                        *self.storage_stats.borrow_mut() = Some(stats);
                        if self.router.borrow().current_route() == MainWindowRoute::StorageSettings
                        {
                            self.refresh_storage_stats_table();
                        }
                    }
                }
                MainEvent::ClearUntaggedFinished(res) => match res {
                    Ok(_) => {
                        self.show_toast(
                            &self.translate("save_successful"),
                            None,
                            NotificationMessageType::Success,
                            3_000,
                        );
                        self.spawn_load_storage_stats();
                    }
                    Err(err) => {
                        self.show_toast(
                            &self.translate("save_failed"),
                            Some(&err.to_string()),
                            NotificationMessageType::Error,
                            4_000,
                        );
                    }
                },
                MainEvent::ExportProgress(p) => {
                    self.export_progress.set(p);
                    if self.router.borrow().current_route() == MainWindowRoute::ExportData {
                        self.render_content();
                    }
                }
                MainEvent::ExportFinished(res) => {
                    self.export_running.set(false);
                    match res {
                        Ok(ExportResult::Success { file_name, .. }) => {
                            self.show_toast(
                                &self.translate("export_successful"),
                                Some(&file_name),
                                NotificationMessageType::Success,
                                4_000,
                            );
                        }
                        Ok(ExportResult::Partial { file_name, .. }) => {
                            self.show_toast(
                                &self.translate("export_partial"),
                                Some(&file_name),
                                NotificationMessageType::Warning,
                                4_000,
                            );
                        }
                        Ok(ExportResult::Empty) => {
                            self.show_toast(
                                &self.translate("nothing_to_export"),
                                None,
                                NotificationMessageType::Info,
                                3_500,
                            );
                        }
                        Ok(ExportResult::Failed { message }) => {
                            self.show_toast(
                                &self.translate("export_fail"),
                                Some(&message),
                                NotificationMessageType::Error,
                                4_500,
                            );
                        }
                        Err(err) => {
                            self.show_toast(
                                &self.translate("export_fail"),
                                Some(&err.to_string()),
                                NotificationMessageType::Error,
                                4_500,
                            );
                        }
                    }
                    if self.router.borrow().current_route() == MainWindowRoute::ExportData {
                        self.render_content();
                    }
                }
                MainEvent::ImportProgress(p) => {
                    self.import_progress.set(p);
                    if self.router.borrow().current_route() == MainWindowRoute::ImportData {
                        self.render_content();
                    }
                }
                MainEvent::ImportFinished(res) => {
                    self.import_running.set(false);
                    match res {
                        Ok(outcome) => {
                            *self.last_import_result.borrow_mut() = Some(outcome);
                        }
                        Err(err) => {
                            *self.last_import_result.borrow_mut() = Some(ImportResult::Failed {
                                message: err.to_string(),
                            });
                        }
                    }
                    if self.router.borrow().current_route() == MainWindowRoute::ImportData {
                        self.render_content();
                    }
                }
                MainEvent::CliStatus(status) => {
                    *self.cli_status.borrow_mut() = Some(status);
                    if self.router.borrow().current_route() == MainWindowRoute::CliTool {
                        self.render_content();
                    }
                }
                MainEvent::OcrEnv(env) => {
                    *self.ocr_env.borrow_mut() = Some(env);
                    if self.router.borrow().current_route() == MainWindowRoute::OcrSettings {
                        self.render_content();
                    }
                }
                MainEvent::CliInstallFinished(res) => {
                    self.cli_installing.set(false);
                    match res {
                        CliInstallResult::Success => {
                            self.show_toast(
                                &self.translate("cli_tool_installed"),
                                None,
                                NotificationMessageType::Success,
                                3_500,
                            );
                        }
                        CliInstallResult::Cancelled => {}
                        CliInstallResult::Failure => {
                            self.show_toast(
                                &self.translate("install_cli_tool_failed"),
                                None,
                                NotificationMessageType::Error,
                                4_000,
                            );
                        }
                    }
                    self.spawn_inspect_cli_tool();
                }
                MainEvent::AddDeviceFinished { ip, port, result } => match result {
                    Ok(AddDeviceOutcome::Added) => {
                        self.show_toast(
                            &self.translate("save_successful"),
                            Some(&format!("{ip}:{port}")),
                            NotificationMessageType::Success,
                            3_000,
                        );
                    }
                    Ok(AddDeviceOutcome::NotDiscoverable) => {
                        self.show_toast(
                            &self.translate("add_device_failed"),
                            Some(&self.translate("add_device_check_discoverable")),
                            NotificationMessageType::Warning,
                            4_500,
                        );
                    }
                    Ok(AddDeviceOutcome::Unreachable) => {
                        self.show_toast(
                            &self.translate("add_device_failed"),
                            Some(&self.translate("add_device_check_address")),
                            NotificationMessageType::Error,
                            4_500,
                        );
                    }
                    Err(err) => {
                        self.show_toast(
                            &self.translate("add_device_failed"),
                            Some(&err.to_string()),
                            NotificationMessageType::Error,
                            4_500,
                        );
                    }
                },
                MainEvent::PairingStartFinished {
                    peer_app_instance_id,
                    peer_name,
                    result,
                } => match result {
                    Ok(PairingV3UiResult::SessionReady {
                        session_id,
                        pin_expires_at,
                        peer_key_fingerprint_display,
                        ..
                    }) => {
                        *self.initiator_modal.borrow_mut() = Some(InitiatorPairingModalState {
                            session_id,
                            peer_app_instance_id,
                            peer_name,
                            fingerprint: peer_key_fingerprint_display,
                            pin_expires_at,
                            submitting: false,
                            error_message: None,
                            recovery: crosspaste_ui_core::PairingV3Recovery::None,
                        });
                        self.ensure_pairing_countdown_timer();
                        self.render_token_overlay();
                    }
                    Ok(PairingV3UiResult::Paired) => {
                        self.close_initiator_modal();
                        self.show_toast(
                            &self.translate("pairing_v3_trusted"),
                            Some(&peer_name),
                            NotificationMessageType::Success,
                            3_500,
                        );
                    }
                    Ok(PairingV3UiResult::Error { reason, .. }) => {
                        self.show_toast(
                            &self.translate("pairing_v3_failed"),
                            Some(&self.pairing_error_text(reason)),
                            NotificationMessageType::Error,
                            4_500,
                        );
                    }
                    Err(err) => {
                        self.show_toast(
                            &self.translate("pairing_v3_failed"),
                            Some(&err.to_string()),
                            NotificationMessageType::Error,
                            4_500,
                        );
                    }
                },
                MainEvent::PairingStepFinished { session_id, result } => {
                    let mut modal = self.initiator_modal.borrow_mut();
                    let matches_modal = modal.as_ref().is_some_and(|m| m.session_id == session_id);
                    match result {
                        Ok(PairingV3UiResult::Paired) => {
                            let peer = modal
                                .as_ref()
                                .map(|m| m.peer_name.clone())
                                .unwrap_or_default();
                            *modal = None;
                            drop(modal);
                            self.show_toast(
                                &self.translate("pairing_v3_trusted"),
                                if peer.is_empty() { None } else { Some(&peer) },
                                NotificationMessageType::Success,
                                3_500,
                            );
                        }
                        Ok(PairingV3UiResult::SessionReady {
                            session_id: new_id,
                            pin_expires_at,
                            peer_key_fingerprint_display,
                            ..
                        }) => {
                            if let Some(m) = modal.as_mut() {
                                m.session_id = new_id;
                                m.pin_expires_at = pin_expires_at;
                                m.fingerprint = peer_key_fingerprint_display;
                                m.submitting = false;
                                m.error_message = None;
                                m.recovery = crosspaste_ui_core::PairingV3Recovery::None;
                            }
                            drop(modal);
                        }
                        Ok(PairingV3UiResult::Error { reason, recovery }) => {
                            if matches_modal && let Some(m) = modal.as_mut() {
                                m.submitting = false;
                                m.error_message = Some(self.pairing_error_text(reason));
                                m.recovery = recovery;
                            }
                            drop(modal);
                        }
                        Err(err) => {
                            if matches_modal && let Some(m) = modal.as_mut() {
                                m.submitting = false;
                                m.error_message = Some(err.to_string());
                            }
                            drop(modal);
                        }
                    }
                    self.render_token_overlay();
                }
                MainEvent::SourcesLoaded(sources) => {
                    *self.distinct_sources.borrow_mut() = sources;
                    if self.router.borrow().current_route() == MainWindowRoute::SourceControl {
                        self.render_content();
                    }
                }
                MainEvent::MigrateFinished(res) => {
                    self.is_migrating.set(false);
                    match res {
                        Ok(()) => {
                            if let Err(err) =
                                crate::launch::relaunch_current_executable_after_exit()
                            {
                                tracing::warn!(
                                    "Storage migration succeeded but auto-relaunch failed: {err}"
                                );
                            }
                            (self.callbacks.on_quit)();
                        }
                        Err(err) => {
                            self.render_sidebar();
                            self.render_content();
                            self.show_toast(
                                &self.translate("save_failed"),
                                Some(&err.to_string()),
                                NotificationMessageType::Error,
                                4_500,
                            );
                        }
                    }
                }
                MainEvent::ShortcutUpdated { result, .. } => match result {
                    Ok(ShortcutUpdateResult::Updated { snapshot }) => {
                        *self.shortcuts.borrow_mut() = snapshot;
                        if self.router.borrow().current_route() == MainWindowRoute::ShortcutKeys {
                            self.render_content();
                        }
                    }
                    Ok(ShortcutUpdateResult::ReservedForPaste) => {
                        self.show_toast(
                            &self.translate("shortcut_reserved_for_paste"),
                            None,
                            NotificationMessageType::Warning,
                            3_500,
                        );
                    }
                    Ok(ShortcutUpdateResult::AlreadyAssigned { conflicting_action }) => {
                        let action_name = self.translate(conflicting_action.as_key());
                        let msg =
                            self.translate_arg("shortcut_already_assigned", "action", &action_name);
                        self.show_toast(&msg, None, NotificationMessageType::Warning, 3_500);
                    }
                    Err(err) => {
                        self.show_toast(
                            &self.translate("save_failed"),
                            Some(&err.to_string()),
                            NotificationMessageType::Error,
                            4_000,
                        );
                    }
                },
                MainEvent::ActionError(msg) => {
                    self.show_toast(&msg, None, NotificationMessageType::Error, 4_000);
                }
                MainEvent::Toast {
                    title,
                    message,
                    kind,
                    duration_ms,
                } => {
                    self.show_toast(&title, message.as_deref(), kind, duration_ms);
                }
            }
        }
    }

    fn handle_devices_snapshot(self: &Rc<Self>, snapshot: DevicesSnapshot) {
        let next_seq = snapshot.show_pairing_code_seq;
        let prev_seq = self.last_show_pairing_code_seq.replace(Some(next_seq));

        let has_incoming_acceptor = snapshot.pairing_sessions.iter().any(|s| {
            s.role == PairingRole::Acceptor
                && !s.state.is_terminal()
                && self.dismissed_acceptor_session_id.borrow().as_deref()
                    != Some(s.session_id.as_str())
        });

        let prev_pairing_state = self
            .devices
            .borrow()
            .as_ref()
            .map(|d| (d.qr_code_payload.clone(), d.acceptance_locked));
        let next_pairing_state = (snapshot.qr_code_payload.clone(), snapshot.acceptance_locked);

        *self.devices.borrow_mut() = Some(snapshot);

        // Remote `/sync/showPairingCode` wakeup: open Main Window with `MainWindowTrigger::System`
        // so we do NOT falsely re-arm the local acceptance window.
        let mut routed = false;
        if should_wake_on_pairing_code_seq(prev_seq, next_seq) {
            self.show_route(
                MainWindowRoute::PairingCode,
                MainWindowTrigger::System,
                None,
            );
            routed = true;
        } else if has_incoming_acceptor && !self.window.is_visible() {
            self.show_route(MainWindowRoute::Devices, MainWindowTrigger::System, None);
            routed = true;
        }

        if has_incoming_acceptor {
            self.ensure_pairing_countdown_timer();
        }
        self.render_token_overlay();

        if routed {
            return;
        }

        let route = self.router.borrow().current_route();
        if route == MainWindowRoute::PairingCode {
            if prev_pairing_state.as_ref() == Some(&next_pairing_state)
                && devices_pages::refresh_pairing_code_countdown(self)
            {
                return;
            }
            self.render_content();
        } else if matches!(
            route,
            MainWindowRoute::Devices
                | MainWindowRoute::DeviceDetail
                | MainWindowRoute::NearbyDeviceDetail
                | MainWindowRoute::NetworkSettings
        ) {
            self.render_content();
        }
    }

    // ========================================================================
    // Rendering: Sidebar, Decoration Bar, Content, Token Overlay
    // ========================================================================

    pub fn render_all(self: &Rc<Self>) {
        self.render_sidebar();
        self.render_decoration_bar();
        self.render_content();
        self.render_token_overlay();
    }

    fn render_sidebar(self: &Rc<Self>) {
        clear_box(&self.sidebar_box);

        let active_root = self.router.borrow().highlighted_sidebar_root();
        let settings = self.settings.borrow();
        let show_changelog_badge = settings.as_ref().is_some_and(|s| s.show_changelog_badge);
        let show_tutorial =
            self.first_launch_completed.get() && settings.as_ref().is_some_and(|s| s.show_tutorial);
        drop(settings);

        // Top primary group (Devices, PairingCode, Settings, Extension)
        let top_group = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        top_group.set_margin_start(8);
        top_group.set_margin_end(8);

        let primary_items = [
            ("devices", MainWindowRoute::Devices, CrossPasteIcon::Devices),
            (
                "pairing_code",
                MainWindowRoute::PairingCode,
                CrossPasteIcon::VpnKey,
            ),
            (
                "settings",
                MainWindowRoute::Settings,
                CrossPasteIcon::Settings,
            ),
            (
                "extension",
                MainWindowRoute::Extension,
                CrossPasteIcon::Extension,
            ),
        ];

        for (key, route, icon) in primary_items {
            let ctrl = self.clone();
            let btn = build_sidebar_button(
                &self.translate(key),
                icon,
                active_root == route,
                false,
                false,
                false,
                Box::new(move || ctrl.navigate_and_clear_stack(route, None)),
            );
            top_group.append(&btn);
        }

        // Expanding middle spacer (SpaceBetween parity)
        let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        spacer.set_vexpand(true);

        // Bottom secondary group
        let bottom_group = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        bottom_group.set_margin_start(8);
        bottom_group.set_margin_end(8);
        bottom_group.set_margin_bottom(16);

        let sep = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        sep.add_css_class("cp-sidebar-divider");
        bottom_group.append(&sep);

        if show_tutorial {
            let tut_btn = gtk4::Button::new();
            tut_btn.add_css_class("cp-tutorial-btn");
            tut_btn.set_margin_top(4);
            tut_btn.set_margin_bottom(4);
            let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            inner.set_halign(gtk4::Align::Center);
            inner.append(&icon_image(CrossPasteIcon::School, 14));
            let lbl = gtk4::Label::new(Some(&self.translate("getting_started")));
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            inner.append(&lbl);
            tut_btn.set_child(Some(&inner));
            let ctrl = self.clone();
            tut_btn.connect_clicked(move |_| {
                let url = CrossPasteWebUrl::tutorial_url(&ctrl.locale_code.borrow());
                (ctrl.callbacks.on_open_external)(&url);
                ctrl.update_settings_patch(SettingsPatch {
                    show_tutorial: Some(false),
                    ..Default::default()
                });
            });
            bottom_group.append(&tut_btn);
        }

        let secondary_items = [
            (
                "import",
                MainWindowRoute::ImportData,
                CrossPasteIcon::Download,
            ),
            (
                "export",
                MainWindowRoute::ExportData,
                CrossPasteIcon::Upload,
            ),
            (
                "shortcut_keys",
                MainWindowRoute::ShortcutKeys,
                CrossPasteIcon::Keyboard,
            ),
            ("share", MainWindowRoute::Share, CrossPasteIcon::Share),
            ("about", MainWindowRoute::About, CrossPasteIcon::Info),
        ];

        for (key, route, icon) in secondary_items {
            let ctrl = self.clone();
            let btn = build_sidebar_button(
                &self.translate(key),
                icon,
                active_root == route,
                true,
                false,
                false,
                Box::new(move || ctrl.navigate_and_clear_stack(route, None)),
            );
            bottom_group.append(&btn);
        }

        // Change log with unread badge dot
        {
            let ctrl = self.clone();
            let btn = build_sidebar_button(
                &self.translate("change_log"),
                CrossPasteIcon::AutoAwesome,
                active_root == MainWindowRoute::ChangeLog,
                true,
                show_changelog_badge,
                false,
                Box::new(move || ctrl.navigate_and_clear_stack(MainWindowRoute::ChangeLog, None)),
            );
            bottom_group.append(&btn);
        }

        // Check for updates (red badge dot when a newer release is known)
        {
            let show_update_badge = self
                .latest_update
                .borrow()
                .as_ref()
                .is_some_and(|e| e.has_update);
            let cb = self.callbacks.on_check_for_updates.clone();
            let btn = build_sidebar_button(
                &self.translate("check_for_updates"),
                CrossPasteIcon::Refresh,
                false,
                true,
                show_update_badge,
                false,
                Box::new(move || cb()),
            );
            bottom_group.append(&btn);
        }

        // Quit (error tint; disabled while storage migration is in progress)
        {
            let cb = self.callbacks.on_quit.clone();
            let btn = build_sidebar_button(
                &self.translate("quit"),
                CrossPasteIcon::ExitToApp,
                false,
                true,
                false,
                true,
                Box::new(move || cb()),
            );
            btn.set_sensitive(!self.is_migrating.get());
            bottom_group.append(&btn);
        }

        self.sidebar_box.append(&top_group);
        self.sidebar_box.append(&spacer);
        self.sidebar_box.append(&bottom_group);
    }

    fn render_decoration_bar(self: &Rc<Self>) {
        clear_box(&self.decoration_bar);

        let route = self.router.borrow().current_route();
        let can_back = self.router.borrow().can_navigate_back();
        let title_text = self.translate(route.title_key());

        if can_back {
            let back_btn = gtk4::Button::new();
            back_btn.add_css_class("cp-main-back-btn");
            back_btn.set_valign(gtk4::Align::Center);
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
            row.set_valign(gtk4::Align::Center);
            row.append(&icon_image(CrossPasteIcon::ChevronLeft, 22));
            let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&title_text)));
            lbl.add_css_class("cp-main-title");
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            row.append(&lbl);
            back_btn.set_child(Some(&row));
            let ctrl = self.clone();
            back_btn.connect_clicked(move |_| ctrl.navigate_back());
            self.decoration_bar.append(&back_btn);
        } else {
            let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&title_text)));
            lbl.add_css_class("cp-main-title");
            lbl.set_xalign(0.0);
            lbl.set_valign(gtk4::Align::Center);
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            self.decoration_bar.append(&lbl);
        }

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        self.decoration_bar.append(&spacer);

        // Notification Center bell button (matches Kotlin `MainWindow.kt`: disabled & hides dot
        // while Notification Center is open; primary-colored unread indicator dot).
        let has_saved = self
            .saved_notifications
            .borrow()
            .as_ref()
            .is_some_and(|s| s.has_saved_notifications);
        let notif_open = route == MainWindowRoute::NotificationCenter;

        let bell_btn = gtk4::Button::new();
        bell_btn.add_css_class("cp-main-icon-btn");
        bell_btn.set_valign(gtk4::Align::Start);
        bell_btn.set_margin_top(16);
        bell_btn.set_margin_end(4);
        bell_btn.set_sensitive(!notif_open);
        bell_btn.set_tooltip_text(Some(&self.translate("notification_center")));

        let bell_overlay = gtk4::Overlay::new();
        let bell_icon = icon_image(CrossPasteIcon::Notifications, 20);
        bell_icon.set_halign(gtk4::Align::Center);
        bell_icon.set_valign(gtk4::Align::Center);
        bell_overlay.set_child(Some(&bell_icon));
        if has_saved && !notif_open {
            let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            dot.add_css_class("cp-notif-badge-dot");
            dot.set_halign(gtk4::Align::End);
            dot.set_valign(gtk4::Align::Start);
            dot.set_margin_top(2);
            dot.set_margin_end(2);
            bell_overlay.add_overlay(&dot);
        }
        bell_btn.set_child(Some(&bell_overlay));
        {
            let ctrl = self.clone();
            bell_btn.connect_clicked(move |_| {
                if ctrl.router.borrow().current_route() != MainWindowRoute::NotificationCenter {
                    ctrl.navigate(MainWindowRoute::NotificationCenter, None);
                }
            });
        }
        self.decoration_bar.append(&bell_btn);

        // Always-on-top pin toggle button (`pinEndPadding = 8`)
        let pinned = self.always_on_top.get();
        let pin_btn = gtk4::Button::new();
        pin_btn.add_css_class("cp-main-icon-btn");
        if pinned {
            pin_btn.add_css_class("cp-pin-active");
        }
        pin_btn.set_valign(gtk4::Align::Start);
        pin_btn.set_margin_top(16);
        pin_btn.set_margin_end(8);
        pin_btn.set_tooltip_text(Some(&self.translate("always_on_top")));
        pin_btn.set_child(Some(&icon_image(
            if pinned {
                CrossPasteIcon::PushPinFilled
            } else {
                CrossPasteIcon::PushPin
            },
            20,
        )));
        {
            let ctrl = self.clone();
            pin_btn.connect_clicked(move |_| {
                let next = !ctrl.always_on_top.get();
                ctrl.always_on_top.set(next);
                ctrl.apply_x11_always_on_top();
                ctrl.render_decoration_bar();
            });
        }
        self.decoration_bar.append(&pin_btn);

        // Undecorated full-height close (hide) button (`48 × 64`, matches Kotlin `TitleBarCloseButton`)
        let close_btn = gtk4::Button::new();
        close_btn.add_css_class("cp-main-close-btn");
        close_btn.set_size_request(48, MainWindowMetrics::WINDOW_DECORATION_HEIGHT);
        close_btn.set_valign(gtk4::Align::Fill);
        close_btn.set_tooltip_text(Some(&self.translate("hide_window")));
        close_btn.set_child(Some(&icon_image(CrossPasteIcon::Close, 20)));
        {
            let ctrl = self.clone();
            close_btn.connect_clicked(move |_| {
                ctrl.hide_window();
            });
        }
        self.decoration_bar.append(&close_btn);
    }

    fn apply_x11_always_on_top(&self) {
        if self.display_server != DisplayServer::X11 {
            return;
        }
        let pid = std::process::id();
        let pinned = self.always_on_top.get();
        glib::idle_add_local_once(move || {
            x11_window::set_x11_always_on_top(MAIN_WINDOW_TITLE, pid, pinned);
        });
    }

    pub fn render_content(self: &Rc<Self>) {
        self.active_storage_stats_table.borrow_mut().take();
        self.active_storage_counters.borrow_mut().take();
        self.active_network_counters.borrow_mut().take();
        self.active_pairing_code_view.borrow_mut().take();
        clear_box(&self.content_container);

        let route = self.router.borrow().current_route();
        let param = self
            .router
            .borrow()
            .current_parameter()
            .map(ToOwned::to_owned);

        let page: gtk4::Widget = match route {
            MainWindowRoute::Devices => devices_pages::build_devices_page(self),
            MainWindowRoute::DeviceDetail => {
                devices_pages::build_device_detail_page(self, param.as_deref().unwrap_or(""))
            }
            MainWindowRoute::NearbyDeviceDetail => {
                devices_pages::build_nearby_device_detail_page(self, param.as_deref().unwrap_or(""))
            }
            MainWindowRoute::PairingCode => devices_pages::build_pairing_code_page(self),
            MainWindowRoute::Settings => settings_pages::build_settings_overview_page(self),
            MainWindowRoute::AppearanceSettings => {
                settings_pages::build_appearance_settings_page(self)
            }
            MainWindowRoute::PasteboardSettings => {
                settings_pages::build_pasteboard_settings_page(self)
            }
            MainWindowRoute::SourceControl => settings_pages::build_source_control_page(self),
            MainWindowRoute::NetworkSettings => settings_pages::build_network_settings_page(self),
            MainWindowRoute::StorageSettings => settings_pages::build_storage_settings_page(self),
            MainWindowRoute::ShortcutKeys => secondary_pages::build_shortcuts_page(self),
            MainWindowRoute::Extension => secondary_pages::build_extension_overview_page(self),
            MainWindowRoute::McpSettings => secondary_pages::build_mcp_settings_page(self),
            MainWindowRoute::OcrSettings => secondary_pages::build_ocr_settings_page(self),
            MainWindowRoute::CliTool => secondary_pages::build_cli_tool_page(self),
            MainWindowRoute::Plugins => secondary_pages::build_plugins_page(self),
            MainWindowRoute::ImportData => secondary_pages::build_import_page(self),
            MainWindowRoute::ExportData => secondary_pages::build_export_page(self),
            MainWindowRoute::NotificationCenter => {
                secondary_pages::build_notification_center_page(self)
            }
            MainWindowRoute::ChangeLog => secondary_pages::build_changelog_page(self),
            MainWindowRoute::About => secondary_pages::build_about_page(self),
            MainWindowRoute::Share => secondary_pages::build_share_page(self),
        };

        self.content_container.append(&page);
    }

    pub fn active_acceptor_session(&self) -> Option<crosspaste_ui_core::PairingSessionViewModel> {
        let dismissed = self.dismissed_acceptor_session_id.borrow();
        let devices = self.devices.borrow();
        devices.as_ref()?.pairing_sessions.iter().find_map(|s| {
            if s.role == PairingRole::Acceptor
                && !s.state.is_terminal()
                && dismissed.as_deref() != Some(s.session_id.as_str())
            {
                Some(s.clone())
            } else {
                None
            }
        })
    }

    pub fn render_token_overlay(self: &Rc<Self>) {
        let locale = self.locale_code.borrow().clone();

        if let Some(modal) = self.initiator_modal.borrow().clone() {
            let key = TokenOverlayKey::Initiator {
                session_id: modal.session_id.clone(),
                peer_name: modal.peer_name.clone(),
                fingerprint: modal.fingerprint.clone(),
                submitting: modal.submitting,
                error_message: modal.error_message.clone(),
                recovery: modal.recovery,
                locale,
            };
            if let Some(active) = self.active_token_overlay.borrow_mut().as_mut()
                && active.key == key
            {
                active.expires_at_ms = modal.pin_expires_at;
                devices_pages::update_pairing_countdown_label(
                    self,
                    &active.countdown_label,
                    active.expires_at_ms,
                );
                self.token_overlay_host.set_visible(true);
                return;
            }
            clear_box(&self.token_overlay_host);
            let (widget, countdown_label) =
                devices_pages::build_initiator_pin_overlay(self, &modal);
            self.token_overlay_host.append(&widget);
            self.token_overlay_host.set_visible(true);
            *self.active_token_overlay.borrow_mut() = Some(ActiveTokenOverlay {
                key,
                countdown_label,
                expires_at_ms: modal.pin_expires_at,
            });
            return;
        }

        if let Some(session) = self.active_acceptor_session() {
            let key = TokenOverlayKey::Acceptor {
                session_id: session.session_id.clone(),
                peer_display_name: session.peer_display_name.clone(),
                pin: session.pin.clone(),
                state: session.state,
                fingerprint: session.peer_key_fingerprint_display.clone(),
                locale,
            };
            if let Some(active) = self.active_token_overlay.borrow_mut().as_mut()
                && active.key == key
            {
                active.expires_at_ms = session.pin_expires_at;
                devices_pages::update_pairing_countdown_label(
                    self,
                    &active.countdown_label,
                    active.expires_at_ms,
                );
                self.token_overlay_host.set_visible(true);
                return;
            }
            clear_box(&self.token_overlay_host);
            let (widget, countdown_label) =
                devices_pages::build_acceptor_pin_overlay(self, &session);
            self.token_overlay_host.append(&widget);
            self.token_overlay_host.set_visible(true);
            *self.active_token_overlay.borrow_mut() = Some(ActiveTokenOverlay {
                key,
                countdown_label,
                expires_at_ms: session.pin_expires_at,
            });
            return;
        }

        clear_box(&self.token_overlay_host);
        *self.active_token_overlay.borrow_mut() = None;
        self.token_overlay_host.set_visible(false);
    }

    fn refresh_token_overlay_countdown(&self) {
        if let Some(active) = self.active_token_overlay.borrow().as_ref() {
            devices_pages::update_pairing_countdown_label(
                self,
                &active.countdown_label,
                active.expires_at_ms,
            );
        }
    }

    pub fn close_initiator_modal(self: &Rc<Self>) {
        if let Some(modal) = self.initiator_modal.borrow_mut().take()
            && let Some(host) = self.lifecycle.active_host()
        {
            let sid = modal.session_id;
            std::thread::spawn(move || {
                let _ = host.pairing_v3_cancel(&sid);
            });
        }
        self.render_token_overlay();
    }

    // ========================================================================
    // Shared Host Commands & Helpers for Sub-pages
    // ========================================================================

    pub fn translate(&self, key: &str) -> String {
        if let Some(host) = self.lifecycle.active_host() {
            host.translate(key, &[])
        } else {
            translate_for_locale(&self.locale_code.borrow(), key, &[])
        }
    }

    pub fn translate_arg(&self, key: &str, name: &str, value: &str) -> String {
        let arg = [TextArg::new(name, value)];
        if let Some(host) = self.lifecycle.active_host() {
            host.translate(key, &arg)
        } else {
            translate_for_locale(&self.locale_code.borrow(), key, &arg)
        }
    }

    pub fn supported_locales(&self) -> Vec<LocaleInfo> {
        if let Some(host) = self.lifecycle.active_host() {
            host.supported_locales()
        } else {
            crosspaste_ui_core::supported_locales()
        }
    }

    pub fn set_locale(&self, locale: String) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Err(err) = host.set_locale(&locale) {
                events.post(MainEvent::ActionError(format!(
                    "Failed to switch language: {err}"
                )));
            }
        });
    }

    pub fn update_settings_patch(&self, patch: SettingsPatch) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        let err_title = self.translate("failed_to_save_config");
        std::thread::spawn(move || {
            if let Err(err) = host.update_settings(patch) {
                events.post(MainEvent::Toast {
                    title: err_title,
                    message: Some(err.to_string()),
                    kind: NotificationMessageType::Error,
                    duration_ms: 4_000,
                });
            }
        });
    }

    pub fn copy_text_to_clipboard(&self, text: &str) {
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(text);
            self.show_toast(
                &self.translate("copy_successful"),
                None,
                NotificationMessageType::Success,
                2_500,
            );
        } else {
            self.show_toast(
                &self.translate("copy_failed"),
                None,
                NotificationMessageType::Error,
                3_000,
            );
        }
    }

    fn mark_changelog_seen(&self) {
        let Some(settings) = self.settings.borrow().clone() else {
            return;
        };
        if settings.show_changelog_badge {
            self.update_settings_patch(SettingsPatch {
                last_seen_changelog_version: Some(settings.app_version),
                ..Default::default()
            });
        }
    }

    pub fn spawn_load_storage_stats(&self) {
        self.spawn_load_storage_stats_inner(false);
    }

    fn spawn_load_storage_stats_periodic(&self) {
        self.spawn_load_storage_stats_inner(true);
    }

    fn spawn_load_storage_stats_inner(&self, is_periodic: bool) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let tagged_only = self.storage_stats_tagged_only.get();
        let Some(token) = self
            .storage_stats_tracker
            .borrow_mut()
            .begin_request(tagged_only, is_periodic)
        else {
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            events.post(MainEvent::StorageStats {
                token,
                result: Box::new(host.get_storage_statistics(tagged_only)),
            });
        });
    }

    pub fn spawn_clear_untagged(&self) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            events.post(MainEvent::ClearUntaggedFinished(
                host.clear_untagged_pastes(),
            ));
        });
    }

    pub fn spawn_migrate_storage(self: &Rc<Self>, target_path: String) {
        if self.is_migrating.get() {
            return;
        }
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        self.is_migrating.set(true);
        self.render_sidebar();
        self.render_content();
        let events = self.events.clone();
        std::thread::spawn(move || {
            events.post(MainEvent::MigrateFinished(
                host.migrate_storage_and_shutdown(target_path),
            ));
        });
    }

    pub fn spawn_export_pastes(self: &Rc<Self>, request: ExportRequest) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        self.export_running.set(true);
        self.export_progress.set(0.0);
        self.render_content();

        let events = self.events.clone();
        let listener = Arc::new(BridgeTransferProgress {
            bridge: events.clone(),
            is_export: true,
        });
        std::thread::spawn(move || {
            let res = host.export_pastes(request, Some(listener));
            events.post(MainEvent::ExportFinished(res));
        });
    }

    pub fn spawn_import_pastes(self: &Rc<Self>, path: String) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        self.import_running.set(true);
        self.import_progress.set(0.0);
        *self.last_import_result.borrow_mut() = None;
        self.render_content();

        let events = self.events.clone();
        let listener = Arc::new(BridgeTransferProgress {
            bridge: events.clone(),
            is_export: false,
        });
        std::thread::spawn(move || {
            let res = host.import_pastes(path, Some(listener));
            events.post(MainEvent::ImportFinished(res));
        });
    }

    fn spawn_consume_dropped_files(&self, file_paths: Vec<PathBuf>) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        let ok_title = self.translate("copy_successful");
        std::thread::spawn(move || {
            let payload = DroppedPastePayload {
                file_paths,
                ..Default::default()
            };
            match host.consume_dropped_content(payload) {
                Ok(_) => events.post(MainEvent::Toast {
                    title: ok_title,
                    message: None,
                    kind: NotificationMessageType::Success,
                    duration_ms: 2_500,
                }),
                Err(err) => events.post(MainEvent::ActionError(err.to_string())),
            }
        });
    }

    pub fn spawn_load_distinct_sources(&self) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Ok(sources) = host.distinct_paste_sources() {
                events.post(MainEvent::SourcesLoaded(sources));
            }
        });
    }

    pub fn spawn_inspect_cli_tool(&self) {
        let events = self.events.clone();
        std::thread::spawn(move || {
            events.post(MainEvent::CliStatus(inspect_cli_tool(true)));
        });
    }

    pub fn spawn_probe_ocr(&self) {
        let events = self.events.clone();
        std::thread::spawn(move || {
            events.post(MainEvent::OcrEnv(crate::ocr::probe_linux_ocr()));
        });
    }

    pub fn spawn_install_cli_tool(self: &Rc<Self>) {
        if self.cli_installing.replace(true) {
            return;
        }
        self.render_content();
        let events = self.events.clone();
        std::thread::spawn(move || {
            events.post(MainEvent::CliInstallFinished(install_cli_tool()));
        });
    }

    pub fn spawn_reload_plugins(&self) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Err(err) = host.reload_plugins() {
                events.post(MainEvent::ActionError(err.to_string()));
            }
        });
    }

    pub fn spawn_set_plugin_enabled(
        &self,
        plugin_id: String,
        enabled: bool,
        approval: Option<PluginEnableApproval>,
    ) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Err(err) = host.set_plugin_enabled(plugin_id, enabled, approval) {
                events.post(MainEvent::ActionError(err.to_string()));
            }
        });
    }

    pub fn spawn_add_device_manually(&self, ip: String, port: u16) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = host.add_device_manually(&ip, port);
            events.post(MainEvent::AddDeviceFinished { ip, port, result });
        });
    }

    pub fn spawn_start_pairing_v3(
        &self,
        app_instance_id: String,
        peer_name: String,
        upsert_nearby_first: bool,
    ) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            if upsert_nearby_first {
                let _ = host.pair_nearby_device(&app_instance_id);
            }
            let result = host.pairing_v3_start(&app_instance_id);
            events.post(MainEvent::PairingStartFinished {
                peer_app_instance_id: app_instance_id,
                peer_name,
                result,
            });
        });
    }

    pub fn spawn_submit_pairing_pin(self: &Rc<Self>, session_id: String, pin: String) {
        if let Some(m) = self.initiator_modal.borrow_mut().as_mut() {
            m.submitting = true;
            m.error_message = None;
        }
        self.render_token_overlay();
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = host.pairing_v3_submit_pin(&session_id, &pin);
            events.post(MainEvent::PairingStepFinished { session_id, result });
        });
    }

    pub fn spawn_recover_pairing(self: &Rc<Self>, session_id: String) {
        if let Some(m) = self.initiator_modal.borrow_mut().as_mut() {
            m.submitting = true;
            m.error_message = None;
        }
        self.render_token_overlay();
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = host.pairing_v3_recover(&session_id);
            events.post(MainEvent::PairingStepFinished { session_id, result });
        });
    }

    pub fn spawn_restart_pairing(
        self: &Rc<Self>,
        session_id: String,
        peer_app_instance_id: String,
    ) {
        if let Some(m) = self.initiator_modal.borrow_mut().as_mut() {
            m.submitting = true;
            m.error_message = None;
        }
        self.render_token_overlay();
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = host.pairing_v3_restart(&session_id, &peer_app_instance_id);
            events.post(MainEvent::PairingStepFinished { session_id, result });
        });
    }

    pub fn spawn_update_shortcut(&self, action: ShortcutAction, keys: Vec<ShortcutKeyViewModel>) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let codes: Vec<i32> = keys.into_iter().map(|k| k.code).collect();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = host.update_shortcut(action, codes);
            events.post(MainEvent::ShortcutUpdated { action, result });
        });
    }

    pub fn spawn_clear_saved_notifications(&self) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        let fail_title = self.translate("notification_center_clear_failed");
        std::thread::spawn(move || {
            if let Err(err) = host.clear_saved_notifications() {
                events.post(MainEvent::Toast {
                    title: fail_title,
                    message: Some(err.to_string()),
                    kind: NotificationMessageType::Error,
                    duration_ms: 4_000,
                });
            }
        });
    }

    pub fn pairing_error_text(&self, err: PairingV3UiError) -> String {
        let key = match err {
            PairingV3UiError::PinExpired => "pairing_v3_pin_expired",
            PairingV3UiError::IncorrectPin => "pairing_v3_incorrect_pin",
            PairingV3UiError::NetworkFailure => "pairing_v3_network_failure",
            PairingV3UiError::NotAccepting => "pairing_v3_not_accepting",
            PairingV3UiError::Rejected => "pairing_v3_rejected",
            PairingV3UiError::Cancelled => "pairing_v3_cancelled",
            PairingV3UiError::SessionExpired => "pairing_v3_session_expired",
            PairingV3UiError::RateLimited => "pairing_v3_rate_limited",
            PairingV3UiError::CapacityExceeded => "pairing_v3_capacity_exceeded",
            PairingV3UiError::Unsupported => "pairing_v3_unsupported",
            PairingV3UiError::IdentityInvalid => "pairing_v3_identity_invalid",
            PairingV3UiError::Failed => "pairing_v3_failed",
        };
        self.translate(key)
    }

    pub fn pairing_state_text(&self, state: PairingSessionState) -> String {
        let key = match state {
            PairingSessionState::IntentReceived | PairingSessionState::PinAvailable => {
                "pairing_v3_waiting"
            }
            PairingSessionState::PakeNegotiating => "pairing_v3_negotiating",
            PairingSessionState::PeerConfirmed | PairingSessionState::Committing => {
                "pairing_v3_confirming"
            }
            PairingSessionState::Trusted => "pairing_v3_trusted",
            PairingSessionState::Rejected => "pairing_v3_rejected",
            PairingSessionState::Cancelled => "pairing_v3_cancelled",
            PairingSessionState::Expired => "pairing_v3_session_expired",
            PairingSessionState::Failed => "pairing_v3_failed",
        };
        self.translate(key)
    }
}

fn build_sidebar_button(
    label: &str,
    icon: CrossPasteIcon,
    selected: bool,
    compact: bool,
    show_badge: bool,
    is_quit: bool,
    on_click: Box<dyn Fn()>,
) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("cp-sidebar-item");
    if compact {
        btn.add_css_class("cp-compact");
    }
    if selected {
        btn.add_css_class("cp-active");
    }
    if is_quit {
        btn.add_css_class("cp-quit");
    }

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.set_valign(gtk4::Align::Center);

    let icon_px = if compact { 16 } else { 18 };
    let img = icon_image(icon, icon_px);
    if show_badge {
        let ov = gtk4::Overlay::new();
        ov.set_child(Some(&img));
        let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        dot.add_css_class("cp-badge-dot");
        dot.set_halign(gtk4::Align::End);
        dot.set_valign(gtk4::Align::Start);
        ov.add_overlay(&dot);
        row.append(&ov);
    } else {
        row.append(&img);
    }

    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(label)));
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    row.append(&lbl);

    btn.set_child(Some(&row));
    btn.connect_clicked(move |_| on_click());
    btn
}

pub fn clear_box(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn active_monitor_usable_height(display_server: DisplayServer) -> i32 {
    let pointer = if display_server == DisplayServer::X11 {
        x11_window::query_x11_pointer_position()
    } else {
        None
    };

    let mut monitors_list = Vec::new();
    if let Some(display) = gdk::Display::default() {
        let monitors = display.monitors();
        for i in 0..monitors.n_items() {
            if let Some(obj) = monitors.item(i)
                && let Ok(mon) = obj.downcast::<gdk::Monitor>()
            {
                let g = mon.geometry();
                monitors_list.push(MonitorGeometry {
                    x: g.x(),
                    y: g.y(),
                    width: g.width(),
                    height: g.height(),
                    scale_factor: mon.scale_factor().max(1),
                });
            }
        }
    }

    if monitors_list.is_empty() {
        return MainWindowMetrics::DEFAULT_HEIGHT + MainWindowMetrics::CLAMP_MARGIN;
    }

    let active_mon = select_active_monitor(&monitors_list, pointer);
    let x11_workarea = if display_server == DisplayServer::X11 {
        x11_window::query_x11_workarea()
    } else {
        None
    };
    effective_usable_logical_height(active_mon, x11_workarea)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crosspaste_ui_core::{
        DevicePlatformKind, DevicesSnapshot, LocalDeviceViewModel, PastePanelButtonSize,
        SettingsSnapshot, ThemeMode, theme_palette,
    };

    fn dummy_settings_snapshot() -> SettingsSnapshot {
        SettingsSnapshot {
            revision: 1,
            app_version: "3.0.0".to_owned(),
            language_code: Some("en".to_owned()),
            font: String::new(),
            theme_mode: ThemeMode::System,
            enable_auto_start_up: false,
            auto_download_update: false,
            enable_debug_mode: false,
            search_window_height: 320,
            search_window_cover_taskbar: false,
            show_dock_icon: true,
            show_paste_panel_button: true,
            paste_panel_button_size: PastePanelButtonSize::Normal,
            enable_pasteboard_listening: true,
            paste_primary_type_only: false,
            legacy_software_compatibility: false,
            enable_url_preview: true,
            enable_sound_effect: true,
            source_exclusions: Vec::new(),
            source_exclusion_patterns: Vec::new(),
            max_non_file_paste_size_mib: 16,
            max_backup_file_size_mib: 64,
            large_file_destination_path: String::new(),
            resolved_large_file_destination_path: "/tmp".to_owned(),
            port: 13135,
            enable_discovery: true,
            use_network_interfaces: Vec::new(),
            unresolved_legacy_network_interfaces: Vec::new(),
            enable_encrypt_sync: true,
            enable_clipboard_relay: false,
            enable_auto_paste_pull: true,
            enable_auto_pull_write_clipboard: false,
            enable_remote_show_pairing_code: true,
            enable_sync_text: true,
            enable_sync_url: true,
            enable_sync_html: true,
            enable_sync_rtf: true,
            enable_sync_image: true,
            enable_sync_file: true,
            enable_sync_color: true,
            enabled_sync_file_size_limit: true,
            max_sync_file_size_mib: 128,
            use_default_storage_path: true,
            storage_path: String::new(),
            effective_storage_path: "/tmp/crosspaste".to_owned(),
            enable_expiration_cleanup: true,
            image_clean_time_index: 0,
            file_clean_time_index: 0,
            enable_threshold_cleanup: true,
            max_storage_mib: 1024,
            cleanup_percentage: 20,
            show_tutorial: false,
            last_seen_changelog_version: "3.0.0".to_owned(),
            show_changelog_badge: false,
            ocr_language: String::new(),
            use_manual_proxy: false,
            proxy_type: String::new(),
            proxy_host: String::new(),
            proxy_port: String::new(),
            show_install_cli_prompt: false,
            enable_mcp_server: false,
            mcp_server_port: 13130,
            linux_remote_desktop_restore_token: String::new(),
        }
    }

    fn dummy_devices_snapshot(qr_expires_at: i64, acceptance_open_until: i64) -> DevicesSnapshot {
        DevicesSnapshot {
            revision: 1,
            local_device: LocalDeviceViewModel {
                app_instance_id: "local".to_owned(),
                device_name: "Linux".to_owned(),
                user_name: "tester".to_owned(),
                app_version: "3.0.0".to_owned(),
                device_id: "dev-1".to_owned(),
                platform_kind: DevicePlatformKind::Linux,
                platform_display_name: "Linux".to_owned(),
                platform_version: "6.0".to_owned(),
                arch: "x86_64".to_owned(),
                port: 13135,
            },
            online_devices: Vec::new(),
            offline_devices: Vec::new(),
            nearby_devices: Vec::new(),
            blocked_devices: Vec::new(),
            searching_nearby: false,
            unverified_device: None,
            pairing_sessions: Vec::new(),
            acceptance_open_until,
            acceptance_locked: false,
            show_pairing_code_seq: 0,
            qr_code_payload: Some("crosspaste://test-payload".to_owned()),
            qr_code_expires_at: qr_expires_at,
        }
    }

    fn dummy_callbacks() -> MainWindowCallbacks {
        MainWindowCallbacks {
            on_quit: Rc::new(|| {}),
            on_hidden: Rc::new(|| {}),
            on_open_external: Rc::new(|_| {}),
            on_preview_search_height: Rc::new(|_| {}),
            on_end_preview_search_height: Rc::new(|| {}),
            on_check_for_updates: Rc::new(|| {}),
            on_set_hotkeys_paused: Rc::new(|_| {}),
            on_configure_wayland_shortcuts: Rc::new(|| false),
        }
    }

    fn find_first_widget<T: IsA<gtk4::Widget>>(root: &gtk4::Widget) -> Option<T> {
        if let Ok(found) = root.clone().downcast::<T>() {
            return Some(found);
        }
        let mut child = root.first_child();
        while let Some(c) = child {
            if let Some(found) = find_first_widget::<T>(&c) {
                return Some(found);
            }
            child = c.next_sibling();
        }
        None
    }

    fn collect_widgets<T: IsA<gtk4::Widget>>(root: &gtk4::Widget, out: &mut Vec<T>) {
        if let Ok(found) = root.clone().downcast::<T>() {
            out.push(found);
        }
        let mut child = root.first_child();
        while let Some(c) = child {
            collect_widgets(&c, out);
            child = c.next_sibling();
        }
    }

    fn collect_label_texts(root: &gtk4::Widget, out: &mut Vec<String>) {
        if let Ok(lbl) = root.clone().downcast::<gtk4::Label>() {
            out.push(lbl.text().to_string());
        }
        let mut child = root.first_child();
        while let Some(c) = child {
            collect_label_texts(&c, out);
            child = c.next_sibling();
        }
    }

    /// Invoked from the single GTK4 Xvfb test thread in `ui::tests::xvfb_gtk4_menus_css_and_submenus`.
    pub(crate) fn assert_xvfb_main_window_in_place_updates() {
        let app = gtk4::Application::builder()
            .application_id("com.crosspaste.linux.test.mainwindow")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE)
            .expect("register test gtk4::Application");
        let lifecycle = Arc::new(AppLifecycleController::<AppHost>::new());
        let ctrl = MainWindowController::new(
            &app,
            DisplayServer::X11,
            lifecycle,
            theme_palette(false),
            "en".to_owned(),
            dummy_callbacks(),
        );
        let initial_settings = dummy_settings_snapshot();
        *ctrl.settings.borrow_mut() = Some(initial_settings.clone());

        // --- StorageSettings: sibling counter draft preservation on blur writeback ---
        ctrl.navigate_and_clear_stack(MainWindowRoute::StorageSettings, None);
        let mut entries: Vec<gtk4::Entry> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut entries);
        assert!(entries.len() >= 2, "expected multiple storage counters");
        let first_entry = entries[0].clone();
        let second_entry = entries[1].clone();
        let first_weak = first_entry.downgrade();
        let second_weak = second_entry.downgrade();

        // Simulate editing counter 1 to 32, moving to counter 2 and typing draft "4", then
        // receiving the async SettingsSnapshot from counter 1's save.
        first_entry.set_text("32");
        second_entry.set_text("4");
        let mut after_first_save = initial_settings;
        after_first_save.max_non_file_paste_size_mib = 32;
        ctrl.on_settings_updated(after_first_save);

        assert!(
            first_weak.upgrade().is_some() && second_weak.upgrade().is_some(),
            "counter writeback must sync in place without destroying sibling entries"
        );
        assert_eq!(first_entry.text().as_str(), "32");
        assert_eq!(
            second_entry.text().as_str(),
            "4",
            "sibling counter draft must be preserved across first counter writeback"
        );

        // --- StorageSettings: in-place refresh, stale-filter guard & slow >5s query ---
        let stale_all_token = ctrl
            .storage_stats_tracker
            .borrow_mut()
            .begin_request(false, false)
            .expect("stale All request token");

        // Switch to Tagged -> resets generation and preserves mounted counter entries
        ctrl.set_storage_stats_tagged_only(true);
        assert!(
            second_weak.upgrade().is_some(),
            "All/Tagged toggle must preserve counter entry in place"
        );
        assert_eq!(second_entry.text().as_str(), "4");

        let slow_tagged_token = ctrl
            .storage_stats_tracker
            .borrow_mut()
            .begin_request(true, false)
            .expect("Tagged request token");
        // Periodic 5s tick while slow Tagged query is still running must be skipped
        assert_eq!(
            ctrl.storage_stats_tracker
                .borrow_mut()
                .begin_request(true, true),
            None,
            "periodic poll must skip while slow query is in flight"
        );

        // Stale All response arrives late -> must be ignored
        ctrl.events.post(MainEvent::StorageStats {
            token: stale_all_token,
            result: Box::new(Ok(StorageStatisticsViewModel {
                paste_count: 999,
                paste_size_formatted: "999 MB".to_owned(),
                ..Default::default()
            })),
        });
        ctrl.drain_events();
        assert!(
            ctrl.storage_stats.borrow().is_none(),
            "stale All response must be ignored"
        );

        // Slow Tagged query finally completes after skipped 5s tick -> must still update UI
        ctrl.events.post(MainEvent::StorageStats {
            token: slow_tagged_token,
            result: Box::new(Ok(StorageStatisticsViewModel {
                paste_count: 7,
                paste_size_formatted: "1.2 MB".to_owned(),
                ..Default::default()
            })),
        });
        ctrl.drain_events();

        assert!(
            second_weak.upgrade().is_some(),
            "StorageStats arrival must update table in place without destroying counter entry"
        );
        assert_eq!(second_entry.text().as_str(), "4");
        let mut labels = Vec::new();
        collect_label_texts(ctrl.content_container.upcast_ref(), &mut labels);
        assert!(labels.iter().any(|t| t == "7"));
        assert!(labels.iter().any(|t| t == "1.2 MB"));
        assert!(!labels.iter().any(|t| t == "999 MB"));

        // --- PairingCode: 1s countdown updates in place without rebuilding switch ---
        let now = now_epoch_ms();
        *ctrl.devices.borrow_mut() = Some(dummy_devices_snapshot(now + 30_000, now + 60_000));
        ctrl.navigate_and_clear_stack(MainWindowRoute::PairingCode, None);

        let switch_widget: gtk4::Switch =
            find_first_widget(ctrl.content_container.upcast_ref()).expect("remote pairing switch");
        let switch_weak = switch_widget.downgrade();

        // Advance expiry timestamps and trigger the 1s countdown refresh
        if let Some(snap) = ctrl.devices.borrow_mut().as_mut() {
            snap.qr_code_expires_at = now + 5_000;
            snap.acceptance_open_until = now + 10_000;
        }
        assert!(devices_pages::refresh_pairing_code_countdown(&ctrl));
        assert!(
            switch_weak.upgrade().is_some(),
            "1s countdown refresh must preserve remote pairing switch instance"
        );
        let mut pairing_labels = Vec::new();
        collect_label_texts(ctrl.content_container.upcast_ref(), &mut pairing_labels);
        assert!(
            pairing_labels
                .iter()
                .any(|t| t.contains('5') || t.contains('4')),
            "QR expiry label should reflect updated countdown: {pairing_labels:?}"
        );

        // --- About: animated brand logo, keyboard activation, social circles, heart icon,
        //            and zero vertical scroll range with real application CSS mounted ---
        let palette = theme_palette(false);
        let css_provider = gtk4::CssProvider::new();
        css_provider.load_from_data(&crate::ui::theme_css::build_search_window_css(
            &palette,
            crate::layout_metrics::SearchWindowMetrics::default(),
            "",
        ));
        let display = gdk::Display::default().expect("default display");
        gtk4::style_context_add_provider_for_display(
            &display,
            &css_provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

        ctrl.navigate_and_clear_stack(MainWindowRoute::About, None);

        let mut all_buttons: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut all_buttons);
        let logo_btn = all_buttons
            .iter()
            .find(|b| b.has_css_class("cp-about-logo-btn"))
            .expect("About page must wrap animated logo in a focusable GtkButton");
        assert!(
            logo_btn.is_focusable(),
            "About logo button must remain keyboard focusable"
        );
        let logo_canvas: gtk4::DrawingArea = find_first_widget(logo_btn.upcast_ref())
            .expect("About logo button must contain animated brand logo DrawingArea");
        assert!(logo_canvas.has_css_class("cp-about-logo"));
        assert_eq!(logo_canvas.content_width(), 64);
        assert_eq!(logo_canvas.content_height(), 64);

        // Verify shared GtkButton::clicked activation path (mouse + keyboard Enter/Space).
        let debug_toggles = Rc::new(Cell::new(0_u8));
        let debug_toggles_cb = Rc::clone(&debug_toggles);
        let standalone_logo = crate::ui::animated_logo::build_animated_crosspaste_logo(
            palette.brand_gradient,
            64,
            Some(Rc::new(move || {
                debug_toggles_cb.set(debug_toggles_cb.get() + 1);
            })),
        );
        let standalone_btn: gtk4::Button = standalone_logo
            .downcast()
            .expect("debug-enabled animated logo must be a GtkButton");
        assert!(standalone_btn.is_focusable());
        for _ in 0..4 {
            standalone_btn.emit_clicked();
        }
        assert_eq!(debug_toggles.get(), 0);
        standalone_btn.emit_clicked();
        assert_eq!(debug_toggles.get(), 1);

        let social_count = all_buttons
            .iter()
            .filter(|b| b.has_css_class("cp-social-circle"))
            .count();
        assert_eq!(social_count, 3, "expected 3 About social circle buttons");
        let about_row_count = all_buttons
            .iter()
            .filter(|b| b.has_css_class("cp-about-row"))
            .count();
        assert_eq!(
            about_row_count, 5,
            "expected 5 compact About navigation rows"
        );

        let mut all_images: Vec<gtk4::Image> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut all_images);
        assert!(
            all_images
                .iter()
                .any(|img| img.has_css_class("cp-about-heart")),
            "expected red heart Favorite icon in About footer"
        );

        // Layout at the default 600x700 Main Window size with real application CSS active,
        // then assert zero vertical scroll range on the ScrolledWindow.
        ctrl.window.set_default_size(
            MainWindowMetrics::DEFAULT_WIDTH,
            MainWindowMetrics::DEFAULT_HEIGHT,
        );
        ctrl.window.set_size_request(
            MainWindowMetrics::DEFAULT_WIDTH,
            MainWindowMetrics::DEFAULT_HEIGHT,
        );
        ctrl.window.present();

        let scrolled: gtk4::ScrolledWindow = ctrl
            .content_container
            .ancestor(gtk4::ScrolledWindow::static_type())
            .and_downcast()
            .expect("content_container must live inside a ScrolledWindow");
        let content_pane_height =
            MainWindowMetrics::DEFAULT_HEIGHT - MainWindowMetrics::WINDOW_DECORATION_HEIGHT;

        let ctx = glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
        while std::time::Instant::now() < deadline {
            while ctx.iteration(false) {}
            if scrolled.height() >= content_pane_height && scrolled.vadjustment().page_size() > 0.0
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        for _ in 0..5 {
            while ctx.iteration(false) {}
        }

        let (_min_h, nat_h, _, _) = ctrl.content_container.measure(
            gtk4::Orientation::Vertical,
            MainWindowMetrics::CONTENT_WIDTH,
        );
        assert!(
            nat_h <= content_pane_height,
            "About page natural height ({nat_h}px) with app CSS must fit in {content_pane_height}px content pane"
        );

        let vadj = scrolled.vadjustment();
        assert!(
            vadj.page_size() >= f64::from(content_pane_height) - 1.0,
            "expected default content pane page_size >= {} (got {})",
            content_pane_height,
            vadj.page_size()
        );
        assert!(
            vadj.upper() <= vadj.page_size() + 0.5,
            "About page must have zero vertical scroll range at default window size with app CSS (upper={}, page_size={}, nat_h={nat_h})",
            vadj.upper(),
            vadj.page_size()
        );

        // Verify rounded surface clipping on Main Window root overlay.
        let main_surface = ctrl
            .window
            .child()
            .expect("Main Window must have root surface overlay");
        assert!(main_surface.has_css_class("cp-main-surface"));
        assert_eq!(main_surface.overflow(), gtk4::Overflow::Hidden);

        // Verify X11 keeps decorated(false) while Wayland uses CSD with a hidden 0px titlebar
        // so compositors such as KDE KWin never attach a server-side titlebar.
        assert!(
            !ctrl.window.is_decorated(),
            "X11 Main Window must stay undecorated"
        );
        let wayland_ctrl = MainWindowController::new(
            &app,
            DisplayServer::Wayland,
            Arc::new(AppLifecycleController::<AppHost>::new()),
            palette,
            "en".to_owned(),
            dummy_callbacks(),
        );
        assert!(
            wayland_ctrl.window.is_decorated(),
            "Wayland xdg_toplevel Main Window must request CSD to suppress KWin SSD titlebar"
        );
        let hidden_titlebar = wayland_ctrl
            .window
            .titlebar()
            .expect("Wayland Main Window must attach an empty hidden titlebar");
        assert!(
            !hidden_titlebar.is_visible(),
            "Wayland Main Window empty titlebar must be hidden (0px)"
        );
        wayland_ctrl.window.destroy();

        ctrl.window.destroy();
        gtk4::style_context_remove_provider_for_display(&display, &css_provider);
        while ctx.iteration(false) {}
    }
}
