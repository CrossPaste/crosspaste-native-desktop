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
pub mod transfer_pages;
pub mod widgets;

use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crosspaste_ui_core::{
    AddDeviceOutcome, AppHost, CliInstallResult, CliToolStatus, DeviceConnectState,
    DevicesListener, DevicesSnapshot, DevicesSubscriptionHandle, DroppedPastePayload,
    ExportRequest, ExportResult, ImportResult, LocaleInfo, NearbyDeviceViewModel,
    NetworkInterfacesListener, NetworkInterfacesSnapshot, NetworkInterfacesSubscriptionHandle,
    NotificationCenterListener, NotificationCenterSnapshot, NotificationCenterSubscriptionHandle,
    NotificationMessageType, PairedDeviceViewModel, PairingSessionState, PairingV3UiError,
    PairingV3UiResult, PasteKind, PluginEnableApproval, PluginItemViewModel, PluginListSnapshot,
    PluginsListener, PluginsSubscriptionHandle, SettingsPatch, SettingsSnapshot, ShortcutAction,
    ShortcutKeyViewModel, ShortcutUpdateResult, ShortcutsListener, ShortcutsSnapshot,
    ShortcutsSubscriptionHandle, StorageStatisticsViewModel, TextArg, ThemePalette,
    TransferProgressListener, UiError, UpdateCheckEvaluation, default_shortcuts_snapshot,
    inspect_cli_tool, install_cli_tool, translate_for_locale,
};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;

use crate::icons::CrossPasteIcon;
use crate::layout_metrics::{MonitorGeometry, select_active_monitor};
use crate::lifecycle::AppLifecycleController;
use crate::main_window_model::{
    ActiveDevicesDialog, CrossPasteWebUrl, ExportPageState, ImportPageState, MainWindowDropAction,
    MainWindowMetrics, MainWindowRoute, MainWindowRouter, MainWindowTrigger, McpExtensionConfig,
    OcrLanguageSaveQueue, PairingTokenCardLogic, SHARE_COPY_BEFORE_OPEN_DELAY_MS, SharePlatform,
    StorageStatsRequestToken, StorageStatsRequestTracker, TokenViewMetrics, classify_dropped_paths,
    effective_usable_logical_height, notification_relative_time_interval_ms,
    plugin_consent_still_valid, should_apply_notification_snapshot, should_apply_settings_snapshot,
    should_wake_on_pairing_code_seq,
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

/// Linux local-only clipboard MIME marker matching `crosspaste_platform::linux::mime::CROSSPASTE_ORIGIN_MIME`.
const CROSSPASTE_LOCAL_ONLY_MIME: &str = "application/x-crosspaste-origin";
const CROSSPASTE_LOCAL_ONLY_MARKER: &[u8] = b"crosspaste";

/// Confirmation payload for centered in-window confirmation modals (Storage clear/migration, etc.).
#[derive(Clone)]
pub struct PendingConfirmModal {
    pub title: String,
    pub body: String,
    pub cancel_label: String,
    pub confirm_label: String,
    pub destructive: bool,
    pub on_confirm: Rc<dyn Fn()>,
}

/// Active non-Devices centered in-window modal presented inside the Main Window scrim overlay.
#[derive(Clone)]
pub enum ActiveAppModal {
    EnablePlugin(PluginItemViewModel),
    ClearSavedNotifications,
    SetShortcut {
        action: ShortcutAction,
    },
    WaylandCliShortcut {
        action: ShortcutAction,
        portal_active: bool,
    },
    ExcludeAppPicker,
    Confirm(PendingConfirmModal),
}

pub enum MainEvent {
    Devices(Box<DevicesSnapshot>),
    NetworkInterfaces(NetworkInterfacesSnapshot),
    Shortcuts(ShortcutsSnapshot),
    SavedNotifications(NotificationCenterSnapshot),
    SavedNotificationsLoadResult(Result<NotificationCenterSnapshot, UiError>),
    SavedNotificationsClearResult(Result<NotificationCenterSnapshot, UiError>),
    Plugins(PluginListSnapshot),
    PluginsReloadFinished(Result<(), UiError>),
    McpSettingsUpdateFinished(Result<Box<SettingsSnapshot>, String>),
    OcrLanguageSaveFinished(Result<Box<SettingsSnapshot>, String>),
    StorageStats {
        token: StorageStatsRequestToken,
        result: Box<Result<StorageStatisticsViewModel, UiError>>,
    },
    ClearUntaggedFinished(Result<u64, UiError>),
    ExportProgress(f32),
    ExportFinished(Result<ExportResult, UiError>),
    ImportProgress(f32),
    ImportFinished {
        file_name: String,
        result: Result<ImportResult, UiError>,
    },
    CliStatus(CliToolStatus),
    CliInstallFinished(CliInstallResult),
    OcrEnv(crate::ocr::LinuxOcrEnvironment),
    AddDeviceFinished {
        dialog_seq: u64,
        ip: String,
        port: u16,
        result: Result<AddDeviceOutcome, UiError>,
    },
    DeviceRefreshFinished {
        app_instance_id: String,
        started_at_ms: i64,
    },
    PairingStartFinished {
        peer_app_instance_id: String,
        result: Result<PairingV3UiResult, UiError>,
    },
    PairingStepFinished {
        peer_app_instance_id: String,
        session_id: String,
        from_submit_pin: bool,
        result: Result<PairingV3UiResult, UiError>,
    },
    SourcesLoaded(Vec<String>),
    MigrateFinished(Result<(), UiError>),
    ShortcutUpdated {
        action: ShortcutAction,
        modal_seq: u64,
        result: Result<ShortcutUpdateResult, UiError>,
    },
    ActionError(String),
    ShareOpenFailed {
        platform: SharePlatform,
        target_url: String,
    },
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

/// Owns the GTK4 Main Window, its navigation router, reactive subscriptions, and overlays.
pub struct MainWindowController {
    pub window: gtk4::Window,
    main_row: gtk4::Box,
    sidebar_box: gtk4::Box,
    decoration_bar: gtk4::Box,
    content_container: gtk4::Box,
    content_bottom_bar_host: gtk4::Box,
    content_fab_host: gtk4::Box,
    toast_stack: gtk4::Box,
    drop_overlay: gtk4::Box,
    drop_overlay_label: gtk4::Label,
    devices_modal_host: gtk4::Box,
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
    pub notifications_loaded: Cell<bool>,
    pub notifications_load_failed: Cell<bool>,
    pub notifications_clear_failed: Cell<bool>,
    pub notifications_clearing: Cell<bool>,
    pub plugins: RefCell<Option<PluginListSnapshot>>,
    pub plugins_reloading: Cell<bool>,
    pub mcp_updating: Cell<bool>,
    in_flight_mcp_toggle: Cell<Option<bool>>,
    pending_mcp_toggle: Cell<Option<bool>>,
    pending_mcp_copy: Cell<bool>,
    ocr_save_queue: RefCell<OcrLanguageSaveQueue>,
    pub storage_stats: RefCell<Option<StorageStatisticsViewModel>>,
    pub storage_stats_tagged_only: Cell<bool>,
    storage_stats_tracker: RefCell<StorageStatsRequestTracker>,
    active_storage_stats_table: RefCell<Option<settings_pages::ActiveStorageStatsTable>>,
    active_storage_counters: RefCell<Option<settings_pages::ActiveStorageCounters>>,
    active_network_counters: RefCell<Option<settings_pages::ActiveNetworkCounters>>,
    active_mcp_page: RefCell<Option<secondary_pages::ActiveMcpPageHandle>>,
    active_notification_center: RefCell<Option<secondary_pages::ActiveNotificationCenterHandle>>,
    active_set_shortcut_modal: RefCell<Option<secondary_pages::ActiveSetShortcutModal>>,
    pub active_pairing_code_view: RefCell<Option<devices_pages::ActivePairingCodeView>>,
    active_transfer_bottom_bar: RefCell<Option<transfer_pages::TransferBottomBarHandle>>,
    active_export_chips: RefCell<Option<transfer_pages::ActiveExportChipsHandle>>,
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
    pub export_state: RefCell<ExportPageState>,
    pub import_state: RefCell<ImportPageState>,
    pub is_migrating: Cell<bool>,

    // Devices modal, generic in-window app modal, floating token popup, and single-device refresh state
    active_devices_dialog: RefCell<Option<ActiveDevicesDialog>>,
    rendered_devices_dialog: RefCell<Option<ActiveDevicesDialog>>,
    active_app_modal: RefCell<Option<ActiveAppModal>>,
    app_modal_seq: Cell<u64>,
    rendered_app_modal_seq: Cell<Option<u64>>,
    app_modal_cleanup: RefCell<Option<Rc<dyn Fn()>>>,
    active_add_device_modal: RefCell<Option<devices_pages::ActiveAddDeviceModal>>,
    add_device_dialog_seq: Cell<u64>,
    in_flight_add_device_seq: Cell<Option<u64>>,
    devices_modal_open: Cell<bool>,
    previously_focused_widget: RefCell<Option<glib::WeakRef<gtk4::Widget>>>,
    active_pairing_modal: RefCell<Option<Rc<devices_pages::ActivePairingV3Modal>>>,
    active_token_popup: RefCell<Option<devices_pages::ActiveTokenPopupStack>>,
    known_visible_acceptor_ids: RefCell<HashSet<String>>,
    dismissing_session_ids: RefCell<HashSet<String>>,
    has_observed_initial_devices: Cell<bool>,
    manual_refreshing_devices: RefCell<HashSet<String>>,
    last_show_pairing_code_seq: Cell<Option<u64>>,
    pairing_code_active: Cell<bool>,
    pairing_countdown_source: RefCell<Option<glib::SourceId>>,
    acceptance_renew_source: RefCell<Option<glib::SourceId>>,
    storage_stats_refresh_source: RefCell<Option<glib::SourceId>>,
    notification_time_refresh_source: RefCell<Option<glib::SourceId>>,
    share_pending_source: RefCell<Option<glib::SourceId>>,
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

        let content_overlay = gtk4::Overlay::new();
        content_overlay.set_hexpand(true);
        content_overlay.set_vexpand(true);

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

        content_overlay.set_child(Some(&content_scroll));

        let content_fab_host = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        content_fab_host.set_halign(gtk4::Align::End);
        content_fab_host.set_valign(gtk4::Align::End);
        content_fab_host.set_margin_end(16);
        content_fab_host.set_margin_bottom(16);
        content_fab_host.set_visible(false);
        content_overlay.add_overlay(&content_fab_host);

        let content_bottom_bar_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        content_bottom_bar_host.set_hexpand(true);
        content_bottom_bar_host.set_visible(false);

        right_col.append(&decoration_handle);
        right_col.append(&content_overlay);
        right_col.append(&content_bottom_bar_host);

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

        // Centered in-window Devices modal overlay (`DevicesModalOverlay`: scrim + 380px card)
        let devices_modal_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        devices_modal_host.add_css_class("cp-devices-modal-scrim");
        devices_modal_host.set_halign(gtk4::Align::Fill);
        devices_modal_host.set_valign(gtk4::Align::Fill);
        devices_modal_host.set_visible(false);
        overlay.add_overlay(&devices_modal_host);

        // Top-centered floating Acceptor PIN token card stack (`TokenPopupOverlay`, clicks outside pass through)
        let token_overlay_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        token_overlay_host.set_halign(gtk4::Align::Center);
        token_overlay_host.set_valign(gtk4::Align::Start);
        token_overlay_host.set_margin_top(TokenViewMetrics::TOP_OFFSET);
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
            main_row,
            sidebar_box,
            decoration_bar,
            content_container,
            content_bottom_bar_host,
            content_fab_host,
            toast_stack,
            drop_overlay,
            drop_overlay_label,
            devices_modal_host,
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
            notifications_loaded: Cell::new(false),
            notifications_load_failed: Cell::new(false),
            notifications_clear_failed: Cell::new(false),
            notifications_clearing: Cell::new(false),
            plugins: RefCell::new(None),
            plugins_reloading: Cell::new(false),
            mcp_updating: Cell::new(false),
            in_flight_mcp_toggle: Cell::new(None),
            pending_mcp_toggle: Cell::new(None),
            pending_mcp_copy: Cell::new(false),
            ocr_save_queue: RefCell::new(OcrLanguageSaveQueue::default()),
            storage_stats: RefCell::new(None),
            storage_stats_tagged_only: Cell::new(false),
            storage_stats_tracker: RefCell::new(StorageStatsRequestTracker::default()),
            active_storage_stats_table: RefCell::new(None),
            active_storage_counters: RefCell::new(None),
            active_network_counters: RefCell::new(None),
            active_mcp_page: RefCell::new(None),
            active_notification_center: RefCell::new(None),
            active_set_shortcut_modal: RefCell::new(None),
            active_pairing_code_view: RefCell::new(None),
            active_transfer_bottom_bar: RefCell::new(None),
            active_export_chips: RefCell::new(None),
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
            export_state: RefCell::new(ExportPageState::default()),
            import_state: RefCell::new(ImportPageState::default()),
            is_migrating: Cell::new(false),
            active_devices_dialog: RefCell::new(None),
            rendered_devices_dialog: RefCell::new(None),
            active_app_modal: RefCell::new(None),
            app_modal_seq: Cell::new(0),
            rendered_app_modal_seq: Cell::new(None),
            app_modal_cleanup: RefCell::new(None),
            active_add_device_modal: RefCell::new(None),
            add_device_dialog_seq: Cell::new(0),
            in_flight_add_device_seq: Cell::new(None),
            devices_modal_open: Cell::new(false),
            previously_focused_widget: RefCell::new(None),
            active_pairing_modal: RefCell::new(None),
            active_token_popup: RefCell::new(None),
            known_visible_acceptor_ids: RefCell::new(HashSet::new()),
            dismissing_session_ids: RefCell::new(HashSet::new()),
            has_observed_initial_devices: Cell::new(false),
            manual_refreshing_devices: RefCell::new(HashSet::new()),
            last_show_pairing_code_seq: Cell::new(None),
            pairing_code_active: Cell::new(false),
            pairing_countdown_source: RefCell::new(None),
            acceptance_renew_source: RefCell::new(None),
            storage_stats_refresh_source: RefCell::new(None),
            notification_time_refresh_source: RefCell::new(None),
            share_pending_source: RefCell::new(None),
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

        // Backdrop scrim click dismisses open in-window Devices modal (1:1 Kotlin/macOS/Windows).
        // Hit-test via `pick()` rather than claiming `pressed` on the modal card, so child
        // GtkButtons, GtkEntries, and selectable labels receive uninterrupted pointer events.
        {
            let ctrl = self.clone();
            let scrim_click = gtk4::GestureClick::new();
            scrim_click.set_button(1);
            let pressed_on_scrim = Rc::new(Cell::new(false));
            let host_weak = self.devices_modal_host.downgrade();
            {
                let pressed = pressed_on_scrim.clone();
                let host_w = host_weak.clone();
                scrim_click.connect_pressed(move |_, _, x, y| {
                    let on_scrim = host_w.upgrade().is_some_and(|host| {
                        let picked = host.pick(x, y, gtk4::PickFlags::DEFAULT);
                        !is_inside_devices_modal_card(picked, host.upcast_ref())
                    });
                    pressed.set(on_scrim);
                });
            }
            scrim_click.connect_released(move |_, _, x, y| {
                if !pressed_on_scrim.replace(false) {
                    return;
                }
                let released_on_scrim = host_weak.upgrade().is_some_and(|host| {
                    let picked = host.pick(x, y, gtk4::PickFlags::DEFAULT);
                    !is_inside_devices_modal_card(picked, host.upcast_ref())
                });
                if released_on_scrim {
                    ctrl.handle_devices_modal_backdrop_click();
                }
            });
            self.devices_modal_host.add_controller(scrim_click);
        }

        // Esc closes modal overlay or navigates back when on a sub-page.
        {
            let ctrl = self.clone();
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.connect_key_pressed(move |_, key, _, modifiers| {
                if key == gdk::Key::Escape {
                    if let Some(modal) = ctrl.active_pairing_modal.borrow().clone() {
                        modal.cancel_pairing(&ctrl);
                        return glib::Propagation::Stop;
                    }
                    if ctrl.active_devices_dialog.borrow().is_some() {
                        if !ctrl.is_add_device_busy() {
                            ctrl.close_devices_dialog();
                        }
                        return glib::Propagation::Stop;
                    }
                    if ctrl.active_app_modal.borrow().is_some() {
                        ctrl.close_app_modal();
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
                        ctrl.select_import_file(path);
                        ctrl.navigate_and_clear_stack(MainWindowRoute::ImportData, None);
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

    /// Brings the Main Window to the foreground on its current route without switching pages
    /// or re-arming local pairing acceptance (1:1 with macOS `show(route: nil, trigger: .system)`
    /// and Windows `OpenManagementWindow(route: null, trigger: MainWindowTrigger.System)`).
    pub fn present_current_route_for_system_wake(self: &Rc<Self>) {
        let was_visible = self.window.is_visible();
        if !was_visible {
            let usable_h = active_monitor_usable_height(self.display_server);
            let (win_w, win_h) = MainWindowMetrics::clamped_logical_size(usable_h);
            self.window.set_default_size(win_w, win_h);
            self.window.set_size_request(win_w, win_h);
        }

        if !was_visible && self.router.borrow().current_route() == MainWindowRoute::PairingCode {
            self.start_pairing_code_session(MainWindowTrigger::System);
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

        // Entering Devices refreshes all devices (1:1 Kotlin `DevicesContentView.kt`).
        if next == MainWindowRoute::Devices {
            self.spawn_refresh_all_devices();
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

        // Entering ExportData seeds default max file size limit once from settings.
        if next == MainWindowRoute::ExportData
            && let Some(s) = self.settings.borrow().as_ref()
        {
            self.export_state
                .borrow_mut()
                .sync_default_limit_if_unset(s.max_sync_file_size_mib);
        }

        // Leaving McpSettings discards any queued copy-after-save action.
        if prev == MainWindowRoute::McpSettings && next != MainWindowRoute::McpSettings {
            self.pending_mcp_copy.set(false);
        }

        // Leaving Share cancels any pending delayed share action (1:1 macOS/Windows).
        if prev == MainWindowRoute::Share && next != MainWindowRoute::Share {
            self.cancel_pending_share_action();
        }

        // Entering/leaving NotificationCenter manages async load + relative-time timer.
        if prev == MainWindowRoute::NotificationCenter
            && next != MainWindowRoute::NotificationCenter
        {
            self.stop_notification_time_refresh();
        }
        if next == MainWindowRoute::NotificationCenter {
            self.spawn_load_saved_notifications();
            self.reschedule_notification_time_refresh();
        }

        self.render_all();
    }

    fn on_window_hidden(&self) {
        self.stop_pairing_code_session();
        self.stop_storage_stats_refresh();
        self.stop_notification_time_refresh();
        self.pending_mcp_copy.set(false);
        self.cancel_pending_share_action();
        self.end_search_height_preview();
        if self.active_app_modal.borrow_mut().take().is_some() {
            self.run_app_modal_cleanup();
            self.active_set_shortcut_modal.borrow_mut().take();
            self.rendered_app_modal_seq.set(None);
            if self.active_pairing_modal.borrow().is_none()
                && self.active_devices_dialog.borrow().is_none()
            {
                clear_box(&self.devices_modal_host);
                self.devices_modal_open.set(false);
                self.devices_modal_host.set_visible(false);
                self.main_row.set_can_focus(true);
                self.main_row.set_can_target(true);
            }
        }
    }

    pub fn hide_window(&self) {
        self.on_window_hidden();
        self.window.set_visible(false);
        (self.callbacks.on_hidden)();
    }

    fn reschedule_notification_time_refresh(self: &Rc<Self>) {
        self.stop_notification_time_refresh();
        if self.router.borrow().current_route() != MainWindowRoute::NotificationCenter {
            return;
        }
        let newest_ms = self
            .saved_notifications
            .borrow()
            .as_ref()
            .and_then(|s| s.entries.first())
            .map(|e| e.created_at_ms);
        let Some(newest_ms) = newest_ms else {
            return;
        };
        let interval_ms = notification_relative_time_interval_ms(newest_ms, now_epoch_ms());
        let ctrl_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local_once(Duration::from_millis(interval_ms), move || {
            let Some(ctrl) = ctrl_weak.upgrade() else {
                return;
            };
            ctrl.notification_time_refresh_source.borrow_mut().take();
            if !ctrl.window.is_visible()
                || ctrl.router.borrow().current_route() != MainWindowRoute::NotificationCenter
            {
                return;
            }
            if let Some(host) = ctrl.lifecycle.active_host() {
                let refreshed = host.current_saved_notifications();
                if ctrl.apply_saved_notifications_snapshot(refreshed) {
                    // Update relative-time labels in place so keyboard focus on buttons (such as
                    // "Clear all") is preserved across 1s/30s ticks.
                    if !ctrl.sync_notification_relative_times_in_place() {
                        ctrl.render_content();
                    }
                }
            }
            ctrl.reschedule_notification_time_refresh();
        });
        *self.notification_time_refresh_source.borrow_mut() = Some(src);
    }

    /// Applies `snapshot` only if its revision does not regress behind the currently held snapshot.
    /// Returns `true` when `saved_notifications` was updated.
    pub fn apply_saved_notifications_snapshot(&self, snapshot: NotificationCenterSnapshot) -> bool {
        let should_apply = should_apply_notification_snapshot(
            self.saved_notifications.borrow().as_ref(),
            &snapshot,
        );
        if !should_apply {
            return false;
        }
        let loaded = snapshot.loaded;
        *self.saved_notifications.borrow_mut() = Some(snapshot);
        if loaded {
            self.notifications_loaded.set(true);
            self.notifications_load_failed.set(false);
        }
        true
    }

    pub fn sync_notification_relative_times_in_place(&self) -> bool {
        let snap = self.saved_notifications.borrow();
        let Some(entries) = snap.as_ref().map(|s| s.entries.as_slice()) else {
            return false;
        };
        self.active_notification_center
            .borrow()
            .as_ref()
            .is_some_and(|handle| handle.update_relative_times(entries))
    }

    pub fn apply_settings_snapshot(&self, snapshot: SettingsSnapshot) -> bool {
        if !should_apply_settings_snapshot(self.settings.borrow().as_ref(), &snapshot) {
            return false;
        }
        *self.settings.borrow_mut() = Some(snapshot);
        true
    }

    pub fn effective_mcp_server_enabled(&self, persisted: bool) -> bool {
        self.pending_mcp_toggle
            .get()
            .or_else(|| self.in_flight_mcp_toggle.get())
            .unwrap_or(persisted)
    }

    pub fn sync_mcp_page_in_place(&self, settings: &SettingsSnapshot, force_port: bool) -> bool {
        let updating = self.mcp_updating.get();
        let effective_enabled = self.effective_mcp_server_enabled(settings.enable_mcp_server);
        self.active_mcp_page
            .borrow()
            .as_ref()
            .is_some_and(|handle| handle.sync(settings, effective_enabled, updating, force_port))
    }

    fn stop_notification_time_refresh(&self) {
        if let Some(src) = self.notification_time_refresh_source.borrow_mut().take() {
            src.remove();
        }
    }

    pub fn cancel_pending_share_action(&self) {
        if let Some(src) = self.share_pending_source.borrow_mut().take() {
            src.remove();
        }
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
        if self.devices_modal_host.is_visible()
            || self.token_overlay_host.is_visible()
            || widgets::has_active_native_file_chooser()
        {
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
        if !self.apply_settings_snapshot(snapshot.clone()) {
            return;
        }
        let export_limit_synced = self
            .export_state
            .borrow_mut()
            .sync_default_limit_if_unset(snapshot.max_sync_file_size_mib);
        if prev.as_ref().is_none_or(|p| {
            p.show_changelog_badge != snapshot.show_changelog_badge
                || p.show_tutorial != snapshot.show_tutorial
        }) {
            self.render_sidebar();
        }
        let route = self.router.borrow().current_route();
        if route == MainWindowRoute::ExportData && export_limit_synced {
            self.render_content();
            return;
        }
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
        if route == MainWindowRoute::McpSettings && self.sync_mcp_page_in_place(&snapshot, false) {
            return;
        }
        if route == MainWindowRoute::OcrSettings && self.ocr_save_queue.borrow().is_busy() {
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
            self.start_acceptance_renew_timer();
        }
        self.ensure_pairing_countdown_timer();
    }

    fn start_acceptance_renew_timer(self: &Rc<Self>) {
        if let Some(src) = self.acceptance_renew_source.borrow_mut().take() {
            src.remove();
        }
        let ctrl_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local(
            Duration::from_secs(PairingTokenCardLogic::ACCEPTANCE_WINDOW_RENEW_INTERVAL_SECS),
            move || {
                let Some(ctrl) = ctrl_weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if !ctrl.pairing_code_active.get()
                    || !ctrl.window.is_visible()
                    || ctrl.router.borrow().current_route() != MainWindowRoute::PairingCode
                {
                    ctrl.acceptance_renew_source.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
                if let Some(h) = ctrl.lifecycle.active_host() {
                    std::thread::spawn(move || {
                        let _ = h.pairing_v3_renew_acceptance_window();
                    });
                }
                glib::ControlFlow::Continue
            },
        );
        *self.acceptance_renew_source.borrow_mut() = Some(src);
    }

    fn stop_pairing_code_session(&self) {
        if let Some(src) = self.acceptance_renew_source.borrow_mut().take() {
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
        let src = glib::timeout_add_local(Duration::from_millis(250), move || {
            let Some(ctrl) = ctrl_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let on_pairing = ctrl.router.borrow().current_route() == MainWindowRoute::PairingCode;
            let has_token_pin = ctrl
                .active_token_popup
                .borrow()
                .as_ref()
                .is_some_and(devices_pages::ActiveTokenPopupStack::has_any_active_pin);
            if !on_pairing && !has_token_pin {
                ctrl.pairing_countdown_source.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            if on_pairing {
                devices_pages::refresh_pairing_code_countdown(&ctrl);
            }
            if has_token_pin {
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
                    if self.apply_saved_notifications_snapshot(snapshot) {
                        self.render_decoration_bar();
                        if self.router.borrow().current_route()
                            == MainWindowRoute::NotificationCenter
                        {
                            if !self.sync_notification_relative_times_in_place() {
                                self.render_content();
                            }
                            self.reschedule_notification_time_refresh();
                        }
                    }
                }
                MainEvent::SavedNotificationsLoadResult(res) => match res {
                    Ok(snapshot) => {
                        let was_loaded = self.notifications_loaded.get();
                        let had_load_failed = self.notifications_load_failed.get();
                        let applied = self.apply_saved_notifications_snapshot(snapshot);
                        self.notifications_loaded.set(true);
                        self.notifications_load_failed.set(false);
                        if applied {
                            self.render_decoration_bar();
                        }
                        if self.router.borrow().current_route()
                            == MainWindowRoute::NotificationCenter
                        {
                            let needs_render = !was_loaded
                                || had_load_failed
                                || (applied && !self.sync_notification_relative_times_in_place());
                            if needs_render {
                                self.render_content();
                            }
                            self.reschedule_notification_time_refresh();
                        }
                    }
                    Err(_) => {
                        if !self.notifications_loaded.get() {
                            self.notifications_load_failed.set(true);
                        }
                        if self.router.borrow().current_route()
                            == MainWindowRoute::NotificationCenter
                        {
                            self.render_content();
                        }
                    }
                },
                MainEvent::SavedNotificationsClearResult(res) => {
                    self.notifications_clearing.set(false);
                    match res {
                        Ok(snapshot) => {
                            let applied = self.apply_saved_notifications_snapshot(snapshot);
                            self.notifications_loaded.set(true);
                            self.notifications_clear_failed.set(false);
                            if applied {
                                self.render_decoration_bar();
                            }
                        }
                        Err(_) => {
                            self.notifications_clear_failed.set(true);
                        }
                    }
                    if self.router.borrow().current_route() == MainWindowRoute::NotificationCenter {
                        self.render_content();
                        self.reschedule_notification_time_refresh();
                    }
                }
                MainEvent::Plugins(snapshot) => {
                    // Manifest drift guard: dismiss an open EnablePlugin consent modal if the
                    // plugin manifest or eligibility changed since the dialog was opened.
                    let should_dismiss_consent = matches!(
                        self.active_app_modal.borrow().as_ref(),
                        Some(ActiveAppModal::EnablePlugin(pending))
                            if !plugin_consent_still_valid(pending, &snapshot.plugins)
                    );
                    *self.plugins.borrow_mut() = Some(snapshot);
                    if should_dismiss_consent {
                        self.close_app_modal();
                    }
                    if self.router.borrow().current_route() == MainWindowRoute::Plugins {
                        self.render_content();
                    }
                }
                MainEvent::PluginsReloadFinished(res) => {
                    self.plugins_reloading.set(false);
                    if let Err(err) = res {
                        self.show_toast(
                            &err.to_string(),
                            None,
                            NotificationMessageType::Error,
                            4_000,
                        );
                    }
                    if self.router.borrow().current_route() == MainWindowRoute::Plugins {
                        self.render_content();
                    }
                }
                MainEvent::McpSettingsUpdateFinished(res) => {
                    self.mcp_updating.set(false);
                    self.in_flight_mcp_toggle.set(None);
                    let failed = res.is_err();
                    match res {
                        Err(err_msg) => {
                            self.pending_mcp_copy.set(false);
                            self.show_toast(
                                &self.translate("mcp_server_update_failed"),
                                Some(&err_msg),
                                NotificationMessageType::Error,
                                3_500,
                            );
                        }
                        Ok(updated_snapshot) => {
                            let _ = self.apply_settings_snapshot(*updated_snapshot);
                            if self.pending_mcp_copy.replace(false)
                                && self.window.is_visible()
                                && self.router.borrow().current_route()
                                    == MainWindowRoute::McpSettings
                            {
                                let port = self
                                    .settings
                                    .borrow()
                                    .as_ref()
                                    .map(|s| McpExtensionConfig::resolve_port(s.mcp_server_port))
                                    .unwrap_or(McpExtensionConfig::DEFAULT_PORT);
                                let cmd = McpExtensionConfig::claude_command(port);
                                let copied_title = self.translate("mcp_config_copied");
                                self.copy_text_to_clipboard_with_toast(&cmd, &copied_title);
                            }
                        }
                    }
                    let next_toggle = self.pending_mcp_toggle.take().filter(|&desired| {
                        !self
                            .settings
                            .borrow()
                            .as_ref()
                            .is_some_and(|s| s.enable_mcp_server == desired)
                    });
                    if let Some(next_enabled) = next_toggle {
                        self.spawn_update_mcp_settings(SettingsPatch {
                            enable_mcp_server: Some(next_enabled),
                            ..Default::default()
                        });
                    } else if self.router.borrow().current_route() == MainWindowRoute::McpSettings {
                        let synced = self
                            .settings
                            .borrow()
                            .as_ref()
                            .is_some_and(|s| self.sync_mcp_page_in_place(s, failed));
                        if !synced {
                            self.render_content();
                        }
                    }
                }
                MainEvent::OcrLanguageSaveFinished(res) => {
                    let succeeded = match res {
                        Ok(updated_snapshot) => {
                            let _ = self.apply_settings_snapshot(*updated_snapshot);
                            true
                        }
                        Err(err_msg) => {
                            self.show_toast(
                                &self.translate("failed_to_save_config"),
                                Some(&err_msg),
                                NotificationMessageType::Error,
                                4_000,
                            );
                            false
                        }
                    };
                    let next_to_save = self.ocr_save_queue.borrow_mut().finish(succeeded);
                    if let Some(next_lang) = next_to_save {
                        self.dispatch_ocr_language_save(next_lang);
                    } else if self.router.borrow().current_route() == MainWindowRoute::OcrSettings {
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
                    let (running, progress, can_export) = {
                        let mut st = self.export_state.borrow_mut();
                        st.set_progress(p);
                        (st.is_exporting, st.progress, st.can_export())
                    };
                    if self.router.borrow().current_route() == MainWindowRoute::ExportData {
                        let updated_in_place = self
                            .active_transfer_bottom_bar
                            .borrow()
                            .as_ref()
                            .filter(|h| h.mode() == transfer_pages::TransferBottomBarMode::Export)
                            .is_some_and(|h| h.sync(self, running, progress, can_export));
                        if !updated_in_place {
                            self.render_content();
                        }
                    }
                }
                MainEvent::ExportFinished(res) => {
                    self.export_state.borrow_mut().finish_export();
                    // `StorageTransferCoordinator::run_export` already posts localized
                    // success/partial/empty/failed notifications for `Ok(...)`; only surface
                    // host-level transport/concurrency errors locally (matching macOS/Windows).
                    if let Err(err) = res {
                        self.show_toast(
                            &err.to_string(),
                            None,
                            NotificationMessageType::Error,
                            4_500,
                        );
                    }
                    if self.router.borrow().current_route() == MainWindowRoute::ExportData {
                        self.render_content();
                    }
                }
                MainEvent::ImportProgress(p) => {
                    let (running, progress, can_import) = {
                        let mut st = self.import_state.borrow_mut();
                        st.set_progress(p);
                        (st.is_importing, st.progress, st.can_import())
                    };
                    if self.router.borrow().current_route() == MainWindowRoute::ImportData {
                        let updated_in_place = self
                            .active_transfer_bottom_bar
                            .borrow()
                            .as_ref()
                            .filter(|h| h.mode() == transfer_pages::TransferBottomBarMode::Import)
                            .is_some_and(|h| h.sync(self, running, progress, can_import));
                        if !updated_in_place {
                            self.render_content();
                        }
                    }
                }
                MainEvent::ImportFinished { file_name, result } => {
                    match result {
                        Ok(outcome) => {
                            self.import_state
                                .borrow_mut()
                                .finish_import(file_name, outcome);
                            self.spawn_load_storage_stats();
                        }
                        Err(err) => {
                            let message = err.to_string();
                            self.import_state.borrow_mut().finish_import(
                                file_name,
                                ImportResult::Failed {
                                    message: message.clone(),
                                },
                            );
                            self.show_toast(&message, None, NotificationMessageType::Error, 4_500);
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
                MainEvent::AddDeviceFinished {
                    dialog_seq,
                    ip,
                    port,
                    result,
                } => {
                    if self.in_flight_add_device_seq.get() == Some(dialog_seq) {
                        self.in_flight_add_device_seq.set(None);
                    }
                    let outcome_opt = result.as_ref().ok().copied();
                    match result {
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
                    }
                    let is_matching_add_dialog = self.add_device_dialog_seq.get() == dialog_seq
                        && self.active_devices_dialog.borrow().as_ref()
                            == Some(&ActiveDevicesDialog::AddDevice);
                    if is_matching_add_dialog {
                        if outcome_opt == Some(AddDeviceOutcome::Added) {
                            self.close_devices_dialog();
                        } else {
                            let modal = self.active_add_device_modal.borrow().clone();
                            if let Some(m) = modal {
                                m.set_loading(false);
                            }
                        }
                    }
                }
                MainEvent::DeviceRefreshFinished {
                    app_instance_id,
                    started_at_ms,
                } => {
                    let elapsed = now_epoch_ms().saturating_sub(started_at_ms);
                    let remaining = (1_000 - elapsed).max(0) as u64;
                    if remaining == 0 {
                        self.finish_device_manual_refresh(&app_instance_id);
                    } else {
                        let ctrl_weak = Rc::downgrade(self);
                        glib::timeout_add_local_once(Duration::from_millis(remaining), move || {
                            if let Some(ctrl) = ctrl_weak.upgrade() {
                                ctrl.finish_device_manual_refresh(&app_instance_id);
                            }
                        });
                    }
                }
                MainEvent::PairingStartFinished {
                    peer_app_instance_id,
                    result,
                } => {
                    let modal = self.active_pairing_modal.borrow().clone();
                    if let Some(m) = modal
                        && m.peer_app_instance_id == peer_app_instance_id
                    {
                        m.handle_start_result(self, result);
                    }
                }
                MainEvent::PairingStepFinished {
                    peer_app_instance_id,
                    session_id,
                    from_submit_pin,
                    result,
                } => {
                    let modal = self.active_pairing_modal.borrow().clone();
                    if let Some(m) = modal
                        && m.peer_app_instance_id == peer_app_instance_id
                    {
                        m.handle_step_result(self, &session_id, result, from_submit_pin);
                    }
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
                MainEvent::ShortcutUpdated {
                    modal_seq, result, ..
                } => {
                    let matches_current_modal = self.app_modal_seq.get() == modal_seq
                        && self
                            .active_set_shortcut_modal
                            .borrow()
                            .as_ref()
                            .is_some_and(|m| m.modal_seq == modal_seq);
                    match result {
                        Ok(ShortcutUpdateResult::Updated { snapshot }) => {
                            *self.shortcuts.borrow_mut() = snapshot;
                            if matches_current_modal {
                                self.close_app_modal();
                            }
                            if self.router.borrow().current_route() == MainWindowRoute::ShortcutKeys
                            {
                                self.render_content();
                            }
                        }
                        Ok(ShortcutUpdateResult::ReservedForPaste) => {
                            if matches_current_modal
                                && let Some(m) = self.active_set_shortcut_modal.borrow().as_ref()
                            {
                                m.set_submitting(false);
                            }
                            self.show_toast(
                                &self.translate("shortcut_reserved_for_paste"),
                                None,
                                NotificationMessageType::Error,
                                3_500,
                            );
                        }
                        Ok(ShortcutUpdateResult::AlreadyAssigned { conflicting_action }) => {
                            if matches_current_modal
                                && let Some(m) = self.active_set_shortcut_modal.borrow().as_ref()
                            {
                                m.set_submitting(false);
                            }
                            let action_name = self.translate(conflicting_action.as_key());
                            let msg = self.translate_arg(
                                "shortcut_already_assigned",
                                "action",
                                &action_name,
                            );
                            self.show_toast(&msg, None, NotificationMessageType::Warning, 3_500);
                        }
                        Err(err) => {
                            if matches_current_modal
                                && let Some(m) = self.active_set_shortcut_modal.borrow().as_ref()
                            {
                                m.set_submitting(false);
                            }
                            self.show_toast(
                                &self.translate("save_failed"),
                                Some(&err.to_string()),
                                NotificationMessageType::Error,
                                4_000,
                            );
                        }
                    }
                }
                MainEvent::ActionError(msg) => {
                    self.show_toast(&msg, None, NotificationMessageType::Error, 4_000);
                }
                MainEvent::ShareOpenFailed {
                    platform,
                    target_url,
                } => {
                    let (title_key, message) = platform.open_failure_notification(&target_url);
                    self.show_toast(
                        &self.translate(title_key),
                        message.as_deref(),
                        NotificationMessageType::Error,
                        4_000,
                    );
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

        let visible_acceptors =
            PairingTokenCardLogic::visible_token_card_sessions(&snapshot.pairing_sessions);
        let visible_acceptor_ids: HashSet<String> = visible_acceptors
            .iter()
            .map(|s| s.session_id.clone())
            .collect();
        let current_session_ids: HashSet<String> = snapshot
            .pairing_sessions
            .iter()
            .map(|s| s.session_id.clone())
            .collect();
        self.dismissing_session_ids
            .borrow_mut()
            .retain(|id| current_session_ids.contains(id));

        let has_new_visible_acceptor = if !self.has_observed_initial_devices.replace(true) {
            !visible_acceptor_ids.is_empty()
        } else {
            let known = self.known_visible_acceptor_ids.borrow();
            visible_acceptor_ids.iter().any(|id| !known.contains(id))
        };
        *self.known_visible_acceptor_ids.borrow_mut() = visible_acceptor_ids;

        // Auto-dismiss `TRUSTED` and `CANCELLED` acceptor sessions (Kotlin `PairingV3SelfDismissEffect`).
        let self_dismiss_ids =
            PairingTokenCardLogic::self_dismissing_session_ids(&snapshot.pairing_sessions);
        if !self_dismiss_ids.is_empty()
            && let Some(host) = self.lifecycle.active_host()
        {
            let mut dismissing = self.dismissing_session_ids.borrow_mut();
            for sid in self_dismiss_ids {
                if dismissing.insert(sid.clone()) {
                    let h = host.clone();
                    std::thread::spawn(move || {
                        let _ = h.pairing_v3_dismiss(&sid);
                    });
                }
            }
        }

        *self.devices.borrow_mut() = Some(snapshot);

        // Remote `/sync/showPairingCode` wakeup or incoming acceptor PIN token: bring Main Window
        // forward on its current route so `TokenPopupOverlay` displays over whichever page is open
        // without hijacking navigation to `PairingCode` (1:1 macOS/Windows).
        if should_wake_on_pairing_code_seq(prev_seq, next_seq) || has_new_visible_acceptor {
            self.present_current_route_for_system_wake();
        }

        self.render_devices_modal();
        self.render_token_overlay();
        if self
            .active_token_popup
            .borrow()
            .as_ref()
            .is_some_and(devices_pages::ActiveTokenPopupStack::has_any_active_pin)
        {
            self.ensure_pairing_countdown_timer();
        }

        // Auto-return to Devices when the device shown in a detail page disappears (1:1 Kotlin/macOS/Windows).
        let route = self.router.borrow().current_route();
        let param = self
            .router
            .borrow()
            .current_parameter()
            .map(ToOwned::to_owned);
        if route == MainWindowRoute::DeviceDetail
            && param
                .as_deref()
                .is_none_or(|id| self.paired_device(id).is_none())
        {
            self.navigate_and_clear_stack(MainWindowRoute::Devices, None);
            return;
        }
        if route == MainWindowRoute::NearbyDeviceDetail
            && param
                .as_deref()
                .is_none_or(|id| self.nearby_device(id).is_none())
        {
            self.navigate_and_clear_stack(MainWindowRoute::Devices, None);
            return;
        }

        if route == MainWindowRoute::PairingCode {
            if devices_pages::refresh_pairing_code_countdown(self) {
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
    // Rendering: Sidebar, Decoration Bar, Content, Devices Modal, Token Overlay
    // ========================================================================

    pub fn render_all(self: &Rc<Self>) {
        let active_sidebar_btn = self.render_sidebar();
        self.render_decoration_bar();
        self.render_content();
        self.rebuild_devices_modal_for_appearance();
        self.render_token_overlay();
        // When entering/rendering Share without an open modal, keep initial window focus on the
        // active sidebar navigation button so GTK4 never auto-focuses and highlights the entire
        // selectable preview label on open, while keeping the label focusable for mouse drag + Ctrl+C.
        if self.router.borrow().current_route() == MainWindowRoute::Share
            && !self.devices_modal_open.get()
            && let Some(btn) = active_sidebar_btn
        {
            let current_focus = gtk4::prelude::GtkWindowExt::focus(&self.window);
            let focus_is_preview = current_focus
                .as_ref()
                .is_some_and(|w| w.has_css_class("cp-share-preview-text"));
            if current_focus.is_none() || focus_is_preview {
                gtk4::prelude::GtkWindowExt::set_focus(&self.window, Some(&btn));
            }
        }
    }

    fn render_sidebar(self: &Rc<Self>) -> Option<gtk4::Button> {
        clear_box(&self.sidebar_box);
        let mut active_sidebar_btn: Option<gtk4::Button> = None;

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
            let is_active = active_root == route;
            let btn = build_sidebar_button(
                &self.translate(key),
                icon,
                is_active,
                true,
                false,
                false,
                Box::new(move || ctrl.navigate_and_clear_stack(route, None)),
            );
            if is_active {
                active_sidebar_btn = Some(btn.clone());
            }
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
        active_sidebar_btn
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
        self.active_mcp_page.borrow_mut().take();
        self.active_notification_center.borrow_mut().take();
        self.active_pairing_code_view.borrow_mut().take();
        self.active_transfer_bottom_bar.borrow_mut().take();
        self.active_export_chips.borrow_mut().take();
        clear_box(&self.content_container);
        clear_box(&self.content_bottom_bar_host);
        self.content_bottom_bar_host.set_visible(false);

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
            MainWindowRoute::McpSettings => {
                let (widget, handle) = secondary_pages::build_mcp_settings_page(self);
                *self.active_mcp_page.borrow_mut() = handle;
                widget
            }
            MainWindowRoute::OcrSettings => secondary_pages::build_ocr_settings_page(self),
            MainWindowRoute::CliTool => secondary_pages::build_cli_tool_page(self),
            MainWindowRoute::Plugins => secondary_pages::build_plugins_page(self),
            MainWindowRoute::ImportData => {
                let (body, bottom_bar, handle) = transfer_pages::build_import_page(self);
                self.content_bottom_bar_host.append(&bottom_bar);
                self.content_bottom_bar_host.set_visible(true);
                *self.active_transfer_bottom_bar.borrow_mut() = Some(handle);
                body
            }
            MainWindowRoute::ExportData => {
                let (body, bottom_bar, handle, chips_handle) =
                    transfer_pages::build_export_page(self);
                self.content_bottom_bar_host.append(&bottom_bar);
                self.content_bottom_bar_host.set_visible(true);
                *self.active_transfer_bottom_bar.borrow_mut() = Some(handle);
                *self.active_export_chips.borrow_mut() = Some(chips_handle);
                body
            }
            MainWindowRoute::NotificationCenter => {
                let (widget, handle) = secondary_pages::build_notification_center_page(self);
                *self.active_notification_center.borrow_mut() = handle;
                widget
            }
            MainWindowRoute::ChangeLog => secondary_pages::build_changelog_page(self),
            MainWindowRoute::About => secondary_pages::build_about_page(self),
            MainWindowRoute::Share => secondary_pages::build_share_page(self),
        };

        self.content_container.append(&page);

        // Floating `+ Add Device Manually` button is pinned bottom-right only on Devices root page.
        clear_box(&self.content_fab_host);
        if route == MainWindowRoute::Devices && self.devices.borrow().is_some() {
            self.content_fab_host
                .append(&devices_pages::build_add_device_fab(self));
            self.content_fab_host.set_visible(true);
        } else {
            self.content_fab_host.set_visible(false);
        }
    }

    pub fn paired_device(&self, app_instance_id: &str) -> Option<PairedDeviceViewModel> {
        let snap = self.devices.borrow();
        let s = snap.as_ref()?;
        s.online_devices
            .iter()
            .chain(s.offline_devices.iter())
            .find(|d| d.app_instance_id == app_instance_id)
            .cloned()
    }

    pub fn nearby_device(&self, app_instance_id: &str) -> Option<NearbyDeviceViewModel> {
        let snap = self.devices.borrow();
        let s = snap.as_ref()?;
        s.nearby_devices
            .iter()
            .find(|d| d.app_instance_id == app_instance_id)
            .cloned()
    }

    pub fn is_device_connecting_visual(&self, dev: &PairedDeviceViewModel) -> bool {
        dev.connect_state == DeviceConnectState::Connecting
            || self
                .manual_refreshing_devices
                .borrow()
                .contains(&dev.app_instance_id)
    }

    pub fn is_add_device_busy(&self) -> bool {
        self.in_flight_add_device_seq.get() == Some(self.add_device_dialog_seq.get())
            && self.active_devices_dialog.borrow().as_ref() == Some(&ActiveDevicesDialog::AddDevice)
    }

    pub fn open_devices_dialog(self: &Rc<Self>, dialog: ActiveDevicesDialog) {
        if matches!(dialog, ActiveDevicesDialog::AddDevice) {
            self.add_device_dialog_seq
                .set(self.add_device_dialog_seq.get().wrapping_add(1));
            self.in_flight_add_device_seq.set(None);
        }
        *self.active_devices_dialog.borrow_mut() = Some(dialog);
        self.render_devices_modal();
    }

    pub fn close_devices_dialog(self: &Rc<Self>) {
        *self.active_devices_dialog.borrow_mut() = None;
        self.render_devices_modal();
    }

    fn set_devices_modal_visible(self: &Rc<Self>, is_open: bool) {
        let was_open = self.devices_modal_open.replace(is_open);
        if is_open && !was_open {
            if let Some(focused) = gtk4::prelude::RootExt::focus(&self.window)
                && !focused.is_ancestor(&self.devices_modal_host)
            {
                *self.previously_focused_widget.borrow_mut() = Some(focused.downgrade());
            } else {
                *self.previously_focused_widget.borrow_mut() = None;
            }
            self.main_row.set_can_focus(false);
            self.main_row.set_can_target(false);
            self.devices_modal_host.set_visible(true);
        } else if !is_open && was_open {
            self.devices_modal_host.set_visible(false);
            self.main_row.set_can_focus(true);
            self.main_row.set_can_target(true);
            if let Some(prev_weak) = self.previously_focused_widget.borrow_mut().take() {
                let ctrl_weak = Rc::downgrade(self);
                glib::idle_add_local_once(move || {
                    if let Some(ctrl) = ctrl_weak.upgrade()
                        && !ctrl.devices_modal_open.get()
                        && let Some(prev) = prev_weak.upgrade()
                        && prev.is_visible()
                        && prev.is_sensitive()
                        && prev.is_focusable()
                    {
                        prev.grab_focus();
                    }
                });
            }
        } else {
            self.devices_modal_host.set_visible(is_open);
        }
    }

    pub fn open_app_modal(self: &Rc<Self>, modal: ActiveAppModal) {
        self.run_app_modal_cleanup();
        self.app_modal_seq
            .set(self.app_modal_seq.get().wrapping_add(1));
        *self.active_app_modal.borrow_mut() = Some(modal);
        self.render_devices_modal();
    }

    pub fn close_app_modal(self: &Rc<Self>) {
        self.run_app_modal_cleanup();
        self.active_set_shortcut_modal.borrow_mut().take();
        *self.active_app_modal.borrow_mut() = None;
        self.rendered_app_modal_seq.set(None);
        self.render_devices_modal();
    }

    pub fn open_confirm_modal(
        self: &Rc<Self>,
        title: String,
        body: String,
        cancel_label: String,
        confirm_label: String,
        destructive: bool,
        on_confirm: Rc<dyn Fn()>,
    ) {
        self.open_app_modal(ActiveAppModal::Confirm(PendingConfirmModal {
            title,
            body,
            cancel_label,
            confirm_label,
            destructive,
            on_confirm,
        }));
    }

    fn set_app_modal_cleanup(&self, cleanup: Option<Rc<dyn Fn()>>) {
        *self.app_modal_cleanup.borrow_mut() = cleanup;
    }

    fn run_app_modal_cleanup(&self) {
        if let Some(cb) = self.app_modal_cleanup.borrow_mut().take() {
            cb();
        }
    }

    fn handle_devices_modal_backdrop_click(self: &Rc<Self>) {
        if let Some(modal) = self.active_pairing_modal.borrow().clone() {
            modal.cancel_pairing(self);
            return;
        }
        if !self.is_add_device_busy() && self.active_devices_dialog.borrow().is_some() {
            self.close_devices_dialog();
            return;
        }
        if self.active_app_modal.borrow().is_some() {
            self.close_app_modal();
        }
    }

    fn teardown_pairing_modal(&self, cancel_active: bool) {
        if let Some(modal) = self.active_pairing_modal.borrow_mut().take() {
            modal.dispose(self, cancel_active);
        }
    }

    fn rebuild_devices_modal_for_appearance(self: &Rc<Self>) {
        // Never tear down an open Pairing v3 input, SetShortcut capture modal, or busy AddDevice dialog.
        if self.active_pairing_modal.borrow().is_some() {
            if let Some(unverified) = self
                .devices
                .borrow()
                .as_ref()
                .and_then(|s| s.unverified_device.clone())
                && let Some(modal) = self.active_pairing_modal.borrow().clone()
            {
                modal.update_from_snapshot(self, unverified);
            }
            return;
        }
        if self.is_add_device_busy() {
            return;
        }
        if matches!(
            self.active_app_modal.borrow().as_ref(),
            Some(ActiveAppModal::SetShortcut { .. })
        ) {
            return;
        }
        *self.rendered_devices_dialog.borrow_mut() = None;
        self.rendered_app_modal_seq.set(None);
        self.render_devices_modal();
    }

    pub fn render_devices_modal(self: &Rc<Self>) {
        let unverified = self
            .devices
            .borrow()
            .as_ref()
            .and_then(|s| s.unverified_device.clone());

        if let Some(dev) = unverified {
            // Preserve `active_devices_dialog` behind unverified overlay so an in-flight AddDevice
            // completion can still cleanly dismiss itself.
            *self.rendered_devices_dialog.borrow_mut() = None;
            self.rendered_app_modal_seq.set(None);
            self.run_app_modal_cleanup();
            self.active_set_shortcut_modal.borrow_mut().take();
            *self.active_add_device_modal.borrow_mut() = None;

            let existing = self.active_pairing_modal.borrow().clone();
            if let Some(modal) = existing
                && modal.peer_app_instance_id == dev.app_instance_id
            {
                modal.update_from_snapshot(self, dev);
                self.set_devices_modal_visible(true);
                return;
            }

            self.teardown_pairing_modal(true);
            clear_box(&self.devices_modal_host);
            let (widget, modal) = devices_pages::build_pairing_v3_trust_modal(self, &dev);
            self.devices_modal_host.append(&widget);
            *self.active_pairing_modal.borrow_mut() = Some(modal);
            self.set_devices_modal_visible(true);
            return;
        }

        // Unverified device cleared: tear down pairing modal cleanly.
        self.teardown_pairing_modal(true);

        if let Some(dialog) = self.active_devices_dialog.borrow().clone() {
            self.rendered_app_modal_seq.set(None);
            self.run_app_modal_cleanup();
            self.active_set_shortcut_modal.borrow_mut().take();
            if self.rendered_devices_dialog.borrow().as_ref() == Some(&dialog)
                && self.devices_modal_host.first_child().is_some()
            {
                self.set_devices_modal_visible(true);
                return;
            }

            *self.rendered_devices_dialog.borrow_mut() = Some(dialog.clone());
            *self.active_add_device_modal.borrow_mut() = None;
            clear_box(&self.devices_modal_host);

            let card_widget = match dialog {
                ActiveDevicesDialog::CurrentDevice => {
                    let Some(local) = self
                        .devices
                        .borrow()
                        .as_ref()
                        .map(|s| s.local_device.clone())
                    else {
                        self.set_devices_modal_visible(false);
                        return;
                    };
                    devices_pages::build_current_device_modal(self, &local)
                }
                ActiveDevicesDialog::AddDevice => {
                    let (w, handle) = devices_pages::build_add_device_modal(self);
                    *self.active_add_device_modal.borrow_mut() = Some(handle);
                    w
                }
                ActiveDevicesDialog::EditNote(ref dev) => {
                    devices_pages::build_edit_note_modal(self, dev)
                }
                ActiveDevicesDialog::RemoveDevice(ref dev) => {
                    devices_pages::build_remove_device_modal(self, dev)
                }
            };

            self.devices_modal_host.append(&card_widget);
            self.set_devices_modal_visible(true);
            return;
        }

        *self.rendered_devices_dialog.borrow_mut() = None;
        *self.active_add_device_modal.borrow_mut() = None;

        if let Some(app_modal) = self.active_app_modal.borrow().clone() {
            let seq = self.app_modal_seq.get();
            if self.rendered_app_modal_seq.get() == Some(seq)
                && self.devices_modal_host.first_child().is_some()
            {
                self.set_devices_modal_visible(true);
                return;
            }

            self.run_app_modal_cleanup();
            self.active_set_shortcut_modal.borrow_mut().take();
            self.rendered_app_modal_seq.set(Some(seq));
            clear_box(&self.devices_modal_host);

            let (card_widget, cleanup): (gtk4::Widget, Option<Rc<dyn Fn()>>) = match app_modal {
                ActiveAppModal::EnablePlugin(plugin) => (
                    secondary_pages::build_enable_plugin_consent_modal(self, &plugin),
                    None,
                ),
                ActiveAppModal::ClearSavedNotifications => {
                    (secondary_pages::build_clear_notifications_modal(self), None)
                }
                ActiveAppModal::SetShortcut { action } => {
                    let (widget, cleanup, handle) =
                        secondary_pages::build_set_shortcut_modal(self, action, seq);
                    *self.active_set_shortcut_modal.borrow_mut() = Some(handle);
                    (widget, Some(cleanup))
                }
                ActiveAppModal::WaylandCliShortcut {
                    action,
                    portal_active,
                } => (
                    secondary_pages::build_wayland_cli_shortcut_modal(self, action, portal_active),
                    None,
                ),
                ActiveAppModal::ExcludeAppPicker => {
                    (settings_pages::build_exclude_app_picker_modal(self), None)
                }
                ActiveAppModal::Confirm(pending) => {
                    (widgets::build_in_window_confirm_modal(self, pending), None)
                }
            };
            self.set_app_modal_cleanup(cleanup);
            self.devices_modal_host.append(&card_widget);
            self.set_devices_modal_visible(true);
            return;
        }

        self.run_app_modal_cleanup();
        self.active_set_shortcut_modal.borrow_mut().take();
        self.rendered_app_modal_seq.set(None);
        clear_box(&self.devices_modal_host);
        self.set_devices_modal_visible(false);
    }

    pub fn render_token_overlay(self: &Rc<Self>) {
        let locale = self.locale_code.borrow().clone();
        let visible = self
            .devices
            .borrow()
            .as_ref()
            .map(|s| PairingTokenCardLogic::visible_token_card_sessions(&s.pairing_sessions))
            .unwrap_or_default();

        if visible.is_empty() {
            clear_box(&self.token_overlay_host);
            *self.active_token_popup.borrow_mut() = None;
            self.token_overlay_host.set_visible(false);
            return;
        }

        let signature = devices_pages::token_popup_signature(&visible, &locale);
        if let Some(active) = self.active_token_popup.borrow().as_ref()
            && active.signature == signature
        {
            active.update_countdowns(self);
            self.token_overlay_host.set_visible(true);
            return;
        }

        clear_box(&self.token_overlay_host);
        let (widget, active) = devices_pages::build_token_popup_stack(self, &visible, signature);
        let has_pin = active.has_any_active_pin();
        self.token_overlay_host.append(&widget);
        *self.active_token_popup.borrow_mut() = Some(active);
        self.token_overlay_host.set_visible(true);
        if has_pin {
            self.ensure_pairing_countdown_timer();
        }
    }

    fn refresh_token_overlay_countdown(&self) {
        if let Some(active) = self.active_token_popup.borrow().as_ref() {
            active.update_countdowns(self);
        }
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
        self.translate_args(key, &arg)
    }

    pub fn translate_args(&self, key: &str, args: &[TextArg]) -> String {
        if let Some(host) = self.lifecycle.active_host() {
            host.translate(key, args)
        } else {
            translate_for_locale(&self.locale_code.borrow(), key, args)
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

    pub fn spawn_update_mcp_settings(self: &Rc<Self>, patch: SettingsPatch) {
        if self.mcp_updating.replace(true) {
            if let Some(enabled) = patch.enable_mcp_server {
                self.pending_mcp_toggle.set(Some(enabled));
            }
            return;
        }
        self.in_flight_mcp_toggle.set(patch.enable_mcp_server);
        // Update MCP controls in place without rebuilding the page so pointer release on a
        // sibling button (switch or Copy) after port Entry focus-leave is never swallowed.
        if let Some(ref settings) = *self.settings.borrow() {
            let _ = self.sync_mcp_page_in_place(settings, false);
        }
        let Some(host) = self.lifecycle.active_host() else {
            self.mcp_updating.set(false);
            self.in_flight_mcp_toggle.set(None);
            if let Some(ref settings) = *self.settings.borrow() {
                let _ = self.sync_mcp_page_in_place(settings, false);
            }
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let res = host
                .update_settings(patch)
                .map(Box::new)
                .map_err(|e| e.to_string());
            events.post(MainEvent::McpSettingsUpdateFinished(res));
        });
    }

    pub fn request_toggle_mcp_server(self: &Rc<Self>, enabled: bool) {
        if self.mcp_updating.get() {
            self.pending_mcp_toggle.set(Some(enabled));
            if let Some(ref settings) = *self.settings.borrow() {
                let _ = self.sync_mcp_page_in_place(settings, false);
            }
            return;
        }
        self.spawn_update_mcp_settings(SettingsPatch {
            enable_mcp_server: Some(enabled),
            ..Default::default()
        });
    }

    pub fn request_copy_mcp_config(&self) {
        if self.mcp_updating.get() {
            self.pending_mcp_copy.set(true);
            return;
        }
        let port = self
            .settings
            .borrow()
            .as_ref()
            .map(|s| McpExtensionConfig::resolve_port(s.mcp_server_port))
            .unwrap_or(McpExtensionConfig::DEFAULT_PORT);
        let cmd = McpExtensionConfig::claude_command(port);
        let copied_title = self.translate("mcp_config_copied");
        self.copy_text_to_clipboard_with_toast(&cmd, &copied_title);
    }

    /// Returns the effective OCR language string (latest queued/in-flight edit if any, else persisted).
    pub fn effective_ocr_language(&self) -> String {
        let persisted = self
            .settings
            .borrow()
            .as_ref()
            .map(|s| s.ocr_language.clone())
            .unwrap_or_default();
        self.ocr_save_queue
            .borrow()
            .effective_language(&persisted)
            .to_owned()
    }

    /// Applies an OCR language list mutation sequentially onto the latest draft and serializes
    /// background persistence so rapid consecutive edits never overwrite each other.
    pub fn mutate_ocr_languages(self: &Rc<Self>, transform: impl FnOnce(&[String]) -> Vec<String>) {
        let persisted = self
            .settings
            .borrow()
            .as_ref()
            .map(|s| s.ocr_language.clone())
            .unwrap_or_default();
        let current_effective = self
            .ocr_save_queue
            .borrow()
            .effective_language(&persisted)
            .to_owned();
        let current_langs = crate::ocr::split_ocr_languages(&current_effective);
        let next_langs = transform(&current_langs);
        let next_str = crate::ocr::join_ocr_languages(&next_langs);
        if next_str == current_effective {
            return;
        }
        let to_dispatch = self
            .ocr_save_queue
            .borrow_mut()
            .enqueue(next_str, &persisted);
        if self.router.borrow().current_route() == MainWindowRoute::OcrSettings {
            self.render_content();
        }
        if let Some(val) = to_dispatch {
            self.dispatch_ocr_language_save(val);
        }
    }

    fn dispatch_ocr_language_save(&self, ocr_language: String) {
        let Some(host) = self.lifecycle.active_host() else {
            self.ocr_save_queue.borrow_mut().finish(false);
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let res = host
                .update_settings(SettingsPatch {
                    ocr_language: Some(ocr_language),
                    ..Default::default()
                })
                .map(Box::new)
                .map_err(|e| e.to_string());
            events.post(MainEvent::OcrLanguageSaveFinished(res));
        });
    }

    pub fn copy_text_to_clipboard(&self, text: &str) {
        self.copy_text_to_clipboard_with_toast(text, &self.translate("copy_successful"));
    }

    pub fn copy_text_to_clipboard_with_toast(&self, text: &str, success_title: &str) {
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(text);
            self.show_toast(success_title, None, NotificationMessageType::Success, 2_500);
        } else {
            self.show_toast(
                &self.translate("copy_failed"),
                None,
                NotificationMessageType::Error,
                3_000,
            );
        }
    }

    /// Writes `text` to the system clipboard with CrossPaste's local-only MIME marker so
    /// CrossPaste's own pasteboard listener ignores the self-write (1:1 macOS `com.crosspaste`
    /// and Windows `"CrossPaste"` local-only writes).
    pub fn copy_text_local_only(&self, text: &str) -> bool {
        let Some(display) = gdk::Display::default() else {
            return false;
        };
        let text_bytes = glib::Bytes::from(text.as_bytes());
        let marker_bytes = glib::Bytes::from_static(CROSSPASTE_LOCAL_ONLY_MARKER);
        let text_provider =
            gdk::ContentProvider::for_bytes("text/plain;charset=utf-8", &text_bytes);
        let plain_provider = gdk::ContentProvider::for_bytes("text/plain", &text_bytes);
        let marker_provider =
            gdk::ContentProvider::for_bytes(CROSSPASTE_LOCAL_ONLY_MIME, &marker_bytes);
        let union =
            gdk::ContentProvider::new_union(&[text_provider, plain_provider, marker_provider]);
        display.clipboard().set_content(Some(&union)).is_ok()
    }

    /// Executes the Kotlin/macOS/Windows-parity Share action for `platform`:
    /// - For `Facebook` / `LinkedIn` / `Mail` / `Clipboard`: copies `share_text` locally (no
    ///   self-capture), emits `copy_successful` toast, and opens the target URL after 2s (unless
    ///   cancelled by route exit, window hide, or another click).
    /// - For `X` / `Weibo` / `Reddit` / `Telegram`: opens the target URL immediately.
    pub fn trigger_share_platform(
        self: &Rc<Self>,
        platform: SharePlatform,
        title: String,
        content: String,
        download_url: String,
    ) {
        self.cancel_pending_share_action();
        let share_text = format!("{content}\n{download_url}");
        let mut did_copy = false;
        if platform.copies_before_opening() {
            did_copy = self.copy_text_local_only(&share_text);
            if did_copy {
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
        let Some(target_url) = platform.build_url(&title, &content, &download_url) else {
            return;
        };
        if did_copy {
            let ctrl_weak = Rc::downgrade(self);
            let src = glib::timeout_add_local_once(
                Duration::from_millis(SHARE_COPY_BEFORE_OPEN_DELAY_MS),
                move || {
                    let Some(ctrl) = ctrl_weak.upgrade() else {
                        return;
                    };
                    ctrl.share_pending_source.borrow_mut().take();
                    ctrl.spawn_open_share_target(platform, target_url);
                },
            );
            *self.share_pending_source.borrow_mut() = Some(src);
        } else {
            self.spawn_open_share_target(platform, target_url);
        }
    }

    fn spawn_open_share_target(&self, platform: SharePlatform, target_url: String) {
        self.spawn_open_share_target_with(
            platform,
            target_url,
            crate::portal_settings::open_external_target,
        );
    }

    fn spawn_open_share_target_with<F>(
        &self,
        platform: SharePlatform,
        target_url: String,
        opener: F,
    ) where
        F: FnOnce(&str) -> Result<(), String> + Send + 'static,
    {
        let events = self.events.clone();
        std::thread::spawn(move || {
            if opener(&target_url).is_err() {
                events.post(MainEvent::ShareOpenFailed {
                    platform,
                    target_url,
                });
            }
        });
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

    pub fn toggle_export_kind(self: &Rc<Self>, kind: PasteKind) {
        let updated = {
            let mut st = self.export_state.borrow_mut();
            if !st.toggle_kind(kind) {
                return;
            }
            (
                st.selected_kinds.clone(),
                st.is_exporting,
                st.progress,
                st.can_export(),
            )
        };
        if self.router.borrow().current_route() == MainWindowRoute::ExportData {
            let (selected_kinds, running, progress, can_export) = updated;
            let chips_ok = self
                .active_export_chips
                .borrow()
                .as_ref()
                .is_some_and(|h| h.sync_selected(&selected_kinds));
            let bar_ok = self
                .active_transfer_bottom_bar
                .borrow()
                .as_ref()
                .filter(|h| h.mode() == transfer_pages::TransferBottomBarMode::Export)
                .is_some_and(|h| h.sync(self, running, progress, can_export));
            if !(chips_ok && bar_ok) {
                self.render_content();
            }
        }
    }

    pub fn set_export_tagged_only(self: &Rc<Self>, enabled: bool) {
        let _ = self.export_state.borrow_mut().set_tagged_only(enabled);
    }

    pub fn set_export_size_filter_enabled(self: &Rc<Self>, enabled: bool) {
        if self
            .export_state
            .borrow_mut()
            .set_size_filter_enabled(enabled)
            && self.router.borrow().current_route() == MainWindowRoute::ExportData
        {
            self.render_content();
        }
    }

    pub fn set_export_max_file_size_mib(&self, value: i64) {
        let _ = self.export_state.borrow_mut().set_max_file_size_mib(value);
    }

    pub fn start_configured_export(self: &Rc<Self>, export_dir: String) {
        let Some(request) = self.export_state.borrow().build_request(export_dir) else {
            return;
        };
        self.spawn_export_pastes(request);
    }

    pub fn spawn_export_pastes(self: &Rc<Self>, request: ExportRequest) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        self.export_state.borrow_mut().begin_export();
        if self.router.borrow().current_route() == MainWindowRoute::ExportData {
            self.render_content();
        }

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

    pub fn select_import_file(self: &Rc<Self>, path: PathBuf) {
        if self.import_state.borrow_mut().select_file(path)
            && self.router.borrow().current_route() == MainWindowRoute::ImportData
        {
            self.render_content();
        }
    }

    pub fn clear_selected_import_file(self: &Rc<Self>) {
        if self.import_state.borrow_mut().clear_selected_file()
            && self.router.borrow().current_route() == MainWindowRoute::ImportData
        {
            self.render_content();
        }
    }

    pub fn dismiss_import_outcome(self: &Rc<Self>) {
        if self.import_state.borrow_mut().dismiss_outcome()
            && self.router.borrow().current_route() == MainWindowRoute::ImportData
        {
            self.render_content();
        }
    }

    pub fn start_selected_import(self: &Rc<Self>) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let Some((archive_path, file_name)) = self.import_state.borrow_mut().begin_import() else {
            return;
        };
        if self.router.borrow().current_route() == MainWindowRoute::ImportData {
            self.render_content();
        }

        let events = self.events.clone();
        let listener = Arc::new(BridgeTransferProgress {
            bridge: events.clone(),
            is_export: false,
        });
        std::thread::spawn(move || {
            let result = host.import_pastes(archive_path, Some(listener));
            events.post(MainEvent::ImportFinished { file_name, result });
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

    pub fn spawn_reload_plugins(self: &Rc<Self>) {
        if self.plugins_reloading.replace(true) {
            return;
        }
        if self.router.borrow().current_route() == MainWindowRoute::Plugins {
            self.render_content();
        }
        let Some(host) = self.lifecycle.active_host() else {
            self.plugins_reloading.set(false);
            if self.router.borrow().current_route() == MainWindowRoute::Plugins {
                self.render_content();
            }
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let res = host.reload_plugins().map(|_| ());
            events.post(MainEvent::PluginsReloadFinished(res));
        });
    }

    pub fn spawn_set_plugin_enabled(
        &self,
        directory_path: String,
        enabled: bool,
        approval: Option<PluginEnableApproval>,
    ) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Err(err) = host.set_plugin_enabled(directory_path, enabled, approval) {
                events.post(MainEvent::ActionError(err.to_string()));
            }
        });
    }

    pub fn spawn_refresh_all_devices(&self) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        std::thread::spawn(move || {
            let _ = host.refresh_all_devices();
        });
    }

    pub fn spawn_refresh_device(self: &Rc<Self>, app_instance_id: String) {
        if !self
            .manual_refreshing_devices
            .borrow_mut()
            .insert(app_instance_id.clone())
        {
            return;
        }
        self.render_content();
        let started_at_ms = now_epoch_ms();
        let Some(host) = self.lifecycle.active_host() else {
            self.finish_device_manual_refresh(&app_instance_id);
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let _ = host.refresh_device(&app_instance_id);
            events.post(MainEvent::DeviceRefreshFinished {
                app_instance_id,
                started_at_ms,
            });
        });
    }

    fn finish_device_manual_refresh(self: &Rc<Self>, app_instance_id: &str) {
        if self
            .manual_refreshing_devices
            .borrow_mut()
            .remove(app_instance_id)
            && matches!(
                self.router.borrow().current_route(),
                MainWindowRoute::Devices | MainWindowRoute::DeviceDetail
            )
        {
            self.render_content();
        }
    }

    pub fn spawn_add_device_manually(&self, ip: String, port: u16) {
        let dialog_seq = self.add_device_dialog_seq.get();
        self.in_flight_add_device_seq.set(Some(dialog_seq));
        let Some(host) = self.lifecycle.active_host() else {
            self.events.post(MainEvent::AddDeviceFinished {
                dialog_seq,
                ip,
                port,
                result: Err(UiError::HostStopped),
            });
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = host.add_device_manually(&ip, port);
            events.post(MainEvent::AddDeviceFinished {
                dialog_seq,
                ip,
                port,
                result,
            });
        });
    }

    pub fn spawn_pairing_v3_start(&self, peer_app_instance_id: String) {
        let Some(host) = self.lifecycle.active_host() else {
            self.events.post(MainEvent::PairingStartFinished {
                peer_app_instance_id,
                result: Err(UiError::HostStopped),
            });
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = host.pairing_v3_start(&peer_app_instance_id);
            events.post(MainEvent::PairingStartFinished {
                peer_app_instance_id,
                result,
            });
        });
    }

    pub fn spawn_pairing_v3_submit_pin(
        &self,
        peer_app_instance_id: String,
        session_id: String,
        pin: String,
    ) {
        let Some(host) = self.lifecycle.active_host() else {
            self.events.post(MainEvent::PairingStepFinished {
                peer_app_instance_id,
                session_id,
                from_submit_pin: true,
                result: Err(UiError::HostStopped),
            });
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = host.pairing_v3_submit_pin(&session_id, &pin);
            events.post(MainEvent::PairingStepFinished {
                peer_app_instance_id,
                session_id,
                from_submit_pin: true,
                result,
            });
        });
    }

    pub fn spawn_pairing_v3_recover(&self, peer_app_instance_id: String, session_id: String) {
        let Some(host) = self.lifecycle.active_host() else {
            self.events.post(MainEvent::PairingStepFinished {
                peer_app_instance_id,
                session_id,
                from_submit_pin: false,
                result: Err(UiError::HostStopped),
            });
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = host.pairing_v3_recover(&session_id);
            events.post(MainEvent::PairingStepFinished {
                peer_app_instance_id,
                session_id,
                from_submit_pin: false,
                result,
            });
        });
    }

    pub fn spawn_pairing_v3_restart(&self, peer_app_instance_id: String, session_id: String) {
        let Some(host) = self.lifecycle.active_host() else {
            self.events.post(MainEvent::PairingStepFinished {
                peer_app_instance_id,
                session_id,
                from_submit_pin: false,
                result: Err(UiError::HostStopped),
            });
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = host.pairing_v3_restart(&session_id, &peer_app_instance_id);
            events.post(MainEvent::PairingStepFinished {
                peer_app_instance_id,
                session_id,
                from_submit_pin: false,
                result,
            });
        });
    }

    pub fn spawn_update_shortcut(
        &self,
        action: ShortcutAction,
        keys: Vec<ShortcutKeyViewModel>,
        modal_seq: u64,
    ) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let codes: Vec<i32> = keys.into_iter().map(|k| k.code).collect();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = host.update_shortcut(action, codes);
            events.post(MainEvent::ShortcutUpdated {
                action,
                modal_seq,
                result,
            });
        });
    }

    pub fn spawn_load_saved_notifications(self: &Rc<Self>) {
        self.notifications_load_failed.set(false);
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let res = host.load_saved_notifications();
            events.post(MainEvent::SavedNotificationsLoadResult(res));
        });
    }

    pub fn spawn_clear_saved_notifications(self: &Rc<Self>) {
        if self.notifications_clearing.replace(true) {
            return;
        }
        self.notifications_clear_failed.set(false);
        if self.router.borrow().current_route() == MainWindowRoute::NotificationCenter {
            self.render_content();
        }
        let Some(host) = self.lifecycle.active_host() else {
            self.notifications_clearing.set(false);
            if self.router.borrow().current_route() == MainWindowRoute::NotificationCenter {
                self.render_content();
            }
            return;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let res = host.clear_saved_notifications();
            events.post(MainEvent::SavedNotificationsClearResult(res));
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

fn is_inside_devices_modal_card(widget: Option<gtk4::Widget>, stop_at: &gtk4::Widget) -> bool {
    let mut current = widget;
    while let Some(w) = current {
        if w == *stop_at {
            return false;
        }
        if w.has_css_class("cp-devices-modal-card") {
            return true;
        }
        current = w.parent();
    }
    false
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
            show_grant_accessibility: false,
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

        // Switch to Tagged -> resets generation, animates sliding segmented control, and preserves mounted counter entries
        let storage_thumb: gtk4::DrawingArea =
            find_first_widget(ctrl.content_container.upcast_ref())
                .expect("Storage All/Tagged toggle must use AnimatedSegmentedControl thumb");
        assert!(storage_thumb.has_css_class("cp-animated-segmented-thumb"));
        ctrl.set_storage_stats_tagged_only(true);
        assert!(
            second_weak.upgrade().is_some(),
            "All/Tagged toggle must preserve counter entry in place"
        );
        let mut storage_btns: Vec<gtk4::Button> = Vec::new();
        collect_widgets(ctrl.content_container.upcast_ref(), &mut storage_btns);
        let seg_btns: Vec<&gtk4::Button> = storage_btns
            .iter()
            .filter(|b| b.has_css_class("cp-animated-segmented-item"))
            .collect();
        assert_eq!(seg_btns.len(), 2);
        assert!(!seg_btns[0].has_css_class("cp-active"));
        assert!(seg_btns[1].has_css_class("cp-active"));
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

        // --- Devices page: 1:1 cards, FAB, in-window modals, Pairing v3 boxes & token popup ---
        {
            use crosspaste_ui_core::{DeviceVersionRelation, PairingRole, PairingSessionViewModel};

            let online_dev = PairedDeviceViewModel {
                app_instance_id: "peer-online".to_owned(),
                device_id: "dev-online".to_owned(),
                device_name: "MacBook Pro".to_owned(),
                note_name: None,
                display_name: "MacBook Pro".to_owned(),
                user_name: "alice".to_owned(),
                app_version: "3.0.0".to_owned(),
                platform_kind: DevicePlatformKind::Macos,
                platform_display_name: "macOS".to_owned(),
                platform_version: "15.0".to_owned(),
                arch: "aarch64".to_owned(),
                connect_host_address: Some("192.168.1.20".to_owned()),
                port: 13135,
                connect_state: DeviceConnectState::Connected,
                allow_send: true,
                allow_receive: true,
                version_relation: DeviceVersionRelation::EqualTo,
            };
            let offline_dev = PairedDeviceViewModel {
                app_instance_id: "peer-offline".to_owned(),
                device_id: "dev-offline".to_owned(),
                device_name: "Win Desktop".to_owned(),
                note_name: None,
                display_name: "Win Desktop".to_owned(),
                user_name: "bob".to_owned(),
                app_version: "3.0.0".to_owned(),
                platform_kind: DevicePlatformKind::Windows,
                platform_display_name: "Windows".to_owned(),
                platform_version: "11".to_owned(),
                arch: "x86_64".to_owned(),
                connect_host_address: None,
                port: 13135,
                connect_state: DeviceConnectState::Disconnected,
                allow_send: true,
                allow_receive: true,
                version_relation: DeviceVersionRelation::EqualTo,
            };
            let mut devices_snap = dummy_devices_snapshot(now + 30_000, now + 60_000);
            devices_snap.online_devices = vec![online_dev.clone()];
            devices_snap.offline_devices = vec![offline_dev];
            ctrl.handle_devices_snapshot(devices_snap.clone());
            ctrl.navigate_and_clear_stack(MainWindowRoute::Devices, None);

            // Individual device cards (Local + Online = 2) + NotFound card with StoreBadge
            let mut boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut boxes);
            let device_cards: Vec<&gtk4::Box> = boxes
                .iter()
                .filter(|b| b.has_css_class("cp-device-card"))
                .collect();
            assert_eq!(
                device_cards.len(),
                2,
                "expected 2 individual device cards (local + 1 online)"
            );
            let mut local_main_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(device_cards[0].upcast_ref(), &mut local_main_btns);
            let local_main_btn = local_main_btns
                .into_iter()
                .find(|b| b.has_css_class("cp-device-card-main"))
                .expect("local device card must wrap its primary action in a GtkButton");
            let mut paired_card_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(device_cards[1].upcast_ref(), &mut paired_card_btns);
            let paired_main_btn = paired_card_btns
                .iter()
                .find(|b| b.has_css_class("cp-device-card-main"))
                .cloned()
                .expect("paired device card must expose its primary action as a GtkButton");
            let paired_trailing_btn = paired_card_btns
                .iter()
                .find(|b| b.has_css_class("cp-device-circle-btn"))
                .cloned()
                .expect(
                    "paired device card must keep trailing circular buttons as sibling GtkButtons",
                );

            // Regression (P1): real GTK4 TabForward traversal across Devices page must visit
            // the local card button, the paired card primary button, AND its trailing button.
            // Also verify device cards never vertically expand to fill the viewport.
            let layout_deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
            while std::time::Instant::now() < layout_deadline {
                while ctx.iteration(false) {}
                if device_cards.iter().all(|c| c.height() > 0) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let mut initial_card_heights: Vec<i32> = Vec::new();
            for card in &device_cards {
                assert!(
                    !card.vexpands(),
                    "device cards must not propagate vexpand into the Devices list"
                );
                let h = card.height();
                assert!(
                    (64..=96).contains(&h),
                    "device card allocated height ({h}px) must stay at natural row height, not stretch"
                );
                initial_card_heights.push(h);
            }

            // Regression: clicking local device card opens CurrentDeviceDialog; the modal card
            // must NOT attach a GestureClick that steals presses from its close button.
            local_main_btn.emit_clicked();
            while ctx.iteration(false) {}
            assert!(
                ctrl.devices_modal_host.is_visible(),
                "clicking local device card must open CurrentDeviceDialog"
            );
            let mut current_modal_boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(
                ctrl.devices_modal_host.upcast_ref(),
                &mut current_modal_boxes,
            );
            let modal_card = current_modal_boxes
                .iter()
                .find(|b| b.has_css_class("cp-devices-modal-card"))
                .expect("expected CurrentDeviceDialog modal card");
            let modal_card_controllers = modal_card.observe_controllers();
            for i in 0..modal_card_controllers.n_items() {
                if let Some(obj) = modal_card_controllers.item(i) {
                    assert!(
                        !obj.is::<gtk4::GestureClick>(),
                        "modal card must not attach GestureClick that cancels child GtkButton clicks"
                    );
                }
            }
            let mut current_modal_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(modal_card.upcast_ref(), &mut current_modal_btns);
            let close_btn = current_modal_btns
                .into_iter()
                .find(|b| b.has_css_class("cp-dialog-close-btn"))
                .expect("CurrentDeviceDialog must render a close button");
            assert!(is_inside_devices_modal_card(
                Some(close_btn.clone().upcast()),
                ctrl.devices_modal_host.upcast_ref()
            ));
            assert!(!is_inside_devices_modal_card(
                Some(ctrl.devices_modal_host.clone().upcast()),
                ctrl.devices_modal_host.upcast_ref()
            ));
            close_btn.emit_clicked();
            while ctx.iteration(false) {}
            assert!(
                !ctrl.devices_modal_host.is_visible(),
                "clicking CurrentDeviceDialog close button must dismiss the modal"
            );

            assert!(local_main_btn.grab_focus());
            let mut reached_paired_main = false;
            let mut reached_paired_trailing = false;
            for _ in 0..24 {
                ctrl.window.child_focus(gtk4::DirectionType::TabForward);
                if let Some(focused) = gtk4::prelude::RootExt::focus(&ctrl.window) {
                    if focused == *paired_main_btn.upcast_ref::<gtk4::Widget>() {
                        reached_paired_main = true;
                    }
                    if focused == *paired_trailing_btn.upcast_ref::<gtk4::Widget>() {
                        reached_paired_trailing = true;
                    }
                }
                if reached_paired_main && reached_paired_trailing {
                    break;
                }
            }
            assert!(
                reached_paired_main,
                "TabForward traversal must reach the paired device card primary GtkButton"
            );
            assert!(
                reached_paired_trailing,
                "TabForward traversal must also reach the paired device card trailing action button"
            );
            assert!(
                boxes.iter().any(|b| b.has_css_class("cp-sync-tag-synced")),
                "expected synced state tag"
            );
            assert!(
                boxes
                    .iter()
                    .any(|b| b.has_css_class("cp-device-large-card")),
                "expected empty nearby card"
            );

            // Floating Add Device button pinned in content_fab_host
            assert!(ctrl.content_fab_host.is_visible());
            let fab: gtk4::Button = find_first_widget(ctrl.content_fab_host.upcast_ref())
                .expect("expected floating Add Device button");
            assert!(fab.has_css_class("cp-add-device-fab"));
            assert!(
                fab.grab_focus(),
                "FAB must accept focus before opening modal"
            );
            while ctx.iteration(false) {}

            // Open AddDeviceDialog -> focus traps strictly inside devices_modal_host
            fab.emit_clicked();
            while ctx.iteration(false) {}
            assert!(
                ctrl.devices_modal_host.is_visible(),
                "clicking FAB must open centered in-window AddDeviceDialog"
            );
            assert!(
                !ctrl.main_row.can_focus() && !ctrl.main_row.can_target(),
                "background main_row must be excluded from focus and pointer targeting while modal is open"
            );
            let initial_focus = gtk4::prelude::RootExt::focus(&ctrl.window)
                .expect("opening AddDeviceDialog must move focus into the modal");
            assert!(
                initial_focus.is_ancestor(&ctrl.devices_modal_host),
                "initial modal focus must be inside devices_modal_host"
            );
            for _ in 0..8 {
                ctrl.window.child_focus(gtk4::DirectionType::TabForward);
                let focused = gtk4::prelude::RootExt::focus(&ctrl.window)
                    .expect("TabForward inside modal must retain focus");
                assert!(
                    focused.is_ancestor(&ctrl.devices_modal_host),
                    "TabForward must not escape open devices modal into background widgets"
                );
            }
            for _ in 0..4 {
                ctrl.window.child_focus(gtk4::DirectionType::TabBackward);
                let focused = gtk4::prelude::RootExt::focus(&ctrl.window)
                    .expect("TabBackward inside modal must retain focus");
                assert!(
                    focused.is_ancestor(&ctrl.devices_modal_host),
                    "TabBackward must not escape open devices modal into background widgets"
                );
            }

            // Regression (P0): AddDeviceFinished(Added) while AddDeviceDialog is mounted must
            // close cleanly without panicking on a double RefCell borrow, and restore main_row focus.
            let seq_direct = ctrl.add_device_dialog_seq.get();
            ctrl.in_flight_add_device_seq.set(Some(seq_direct));
            ctrl.events.post(MainEvent::AddDeviceFinished {
                dialog_seq: seq_direct,
                ip: "192.168.1.99".to_owned(),
                port: 13135,
                result: Ok(AddDeviceOutcome::Added),
            });
            ctrl.drain_events();
            while ctx.iteration(false) {}
            assert!(
                !ctrl.devices_modal_host.is_visible(),
                "AddDeviceFinished(Added) must close the AddDevice modal"
            );
            assert!(ctrl.active_devices_dialog.borrow().is_none());
            assert!(ctrl.active_add_device_modal.borrow().is_none());
            assert!(!ctrl.is_add_device_busy());
            assert!(
                ctrl.main_row.can_focus() && ctrl.main_row.can_target(),
                "closing modal must restore main_row focusability and pointer targeting"
            );
            let restored_focus = gtk4::prelude::RootExt::focus(&ctrl.window)
                .expect("closing modal must restore focus to previously focused control");
            assert!(
                restored_focus.is_ancestor(&ctrl.main_row),
                "restored focus must return inside main_row"
            );

            // Regression (P1): unverified_device arriving before AddDeviceFinished(Added) must
            // still dismiss the underlying AddDevice dialog so it does not reappear after pairing.
            fab.emit_clicked();
            while ctx.iteration(false) {}
            let seq_raced = ctrl.add_device_dialog_seq.get();
            ctrl.in_flight_add_device_seq.set(Some(seq_raced));

            // Unverified device auto-opens PairingV3TrustDeviceDialog with 6 PIN boxes in place
            let mut unverified_dev = online_dev.clone();
            unverified_dev.app_instance_id = "peer-unverified".to_owned();
            unverified_dev.connect_state = DeviceConnectState::Unverified;
            let mut snap_unverified = devices_snap.clone();
            snap_unverified.unverified_device = Some(unverified_dev.clone());
            ctrl.handle_devices_snapshot(snap_unverified.clone());
            assert!(ctrl.devices_modal_host.is_visible());
            assert!(ctrl.active_add_device_modal.borrow().is_none());
            assert!(ctrl.active_pairing_modal.borrow().is_some());

            // In-flight AddDeviceFinished(Added) completes while pairing modal is on top
            ctrl.events.post(MainEvent::AddDeviceFinished {
                dialog_seq: seq_raced,
                ip: "192.168.1.100".to_owned(),
                port: 13135,
                result: Ok(AddDeviceOutcome::Added),
            });
            ctrl.drain_events();
            assert!(
                ctrl.active_devices_dialog.borrow().is_none(),
                "AddDeviceFinished(Added) must clear underlying AddDevice dialog even while pairing modal is active"
            );
            assert!(
                ctrl.active_pairing_modal.borrow().is_some()
                    && ctrl.devices_modal_host.is_visible(),
                "closing underlying AddDevice dialog must keep active pairing modal undisturbed"
            );

            let mut modal_boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.devices_modal_host.upcast_ref(), &mut modal_boxes);
            let pin_boxes: Vec<gtk4::Box> = modal_boxes
                .into_iter()
                .filter(|b| b.has_css_class("cp-pin-digit-box"))
                .collect();
            assert_eq!(pin_boxes.len(), 6, "expected 6 PIN input boxes");
            let first_pin_weak = pin_boxes[0].downgrade();

            // Background snapshot update preserves the Pairing v3 modal widgets in place
            snap_unverified.revision += 1;
            ctrl.handle_devices_snapshot(snap_unverified);
            assert!(
                first_pin_weak.upgrade().is_some(),
                "DevicesSnapshot update must update Pairing v3 modal in place"
            );

            // Clearing unverified_device must close the modal overlay completely (no stale AddDevice form).
            // Also verify remote `show_pairing_code_seq` + incoming acceptor token keeps the current
            // route (even a non-Devices page such as Settings) instead of jumping to PairingCode,
            // while displaying TokenPopupOverlay over it (1:1 macOS/Windows).
            ctrl.navigate_and_clear_stack(MainWindowRoute::Settings, None);
            assert_eq!(
                ctrl.router.borrow().current_route(),
                MainWindowRoute::Settings
            );
            let mut snap_token = devices_snap.clone();
            snap_token.revision += 2;
            snap_token.show_pairing_code_seq += 1;
            snap_token.pairing_sessions = vec![PairingSessionViewModel {
                session_id: "acc-1".to_owned(),
                role: PairingRole::Acceptor,
                peer_display_name: "iPhone".to_owned(),
                peer_app_instance_id: "iphone-1".to_owned(),
                peer_key_fingerprint_display: "11:22:33:44".to_owned(),
                pin: Some("654321".to_owned()),
                pin_expires_at: now + 25_000,
                token_generation: 1,
                state: PairingSessionState::PinAvailable,
                created_at: now,
            }];
            ctrl.handle_devices_snapshot(snap_token);
            assert_eq!(
                ctrl.router.borrow().current_route(),
                MainWindowRoute::Settings,
                "remote showPairingCode + incoming acceptor token must keep current route instead of jumping to PairingCode"
            );
            assert!(
                !ctrl.devices_modal_host.is_visible(),
                "clearing unverified_device must not resurface a stale AddDevice form"
            );
            assert!(ctrl.active_add_device_modal.borrow().is_none());
            assert!(ctrl.token_overlay_host.is_visible());
            let mut token_boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.token_overlay_host.upcast_ref(), &mut token_boxes);
            assert_eq!(
                token_boxes
                    .iter()
                    .filter(|b| b.has_css_class("cp-token-display"))
                    .count(),
                6,
                "expected 6 OTP display boxes in TokenPopupOverlay"
            );
            assert!(
                token_boxes
                    .iter()
                    .any(|b| b.has_css_class("cp-token-progress-fill")),
                "expected draining progress bar in TokenPopupOverlay"
            );
            ctrl.navigate_and_clear_stack(MainWindowRoute::Devices, None);

            // Regression (P1): Tab traversal + keyboard activation (GtkWidget::activate, bound to
            // Return/Space on GtkButton) opens NearbyDeviceDetail and DeviceDetail cleanly.
            let nearby_dev = crosspaste_ui_core::NearbyDeviceViewModel {
                app_instance_id: "nearby-1".to_owned(),
                device_id: "dev-nearby-1".to_owned(),
                device_name: "Pixel Phone".to_owned(),
                user_name: "carol".to_owned(),
                app_version: "3.0.0".to_owned(),
                platform_kind: DevicePlatformKind::Android,
                platform_display_name: "Android".to_owned(),
                platform_version: "15".to_owned(),
                arch: "arm64".to_owned(),
                host_addresses: vec!["192.168.1.55".to_owned()],
                port: 13135,
            };
            let mut snap_with_nearby = devices_snap.clone();
            snap_with_nearby.revision += 3;
            snap_with_nearby.nearby_devices = vec![nearby_dev];
            ctrl.handle_devices_snapshot(snap_with_nearby.clone());
            while ctx.iteration(false) {}

            let mut all_card_boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut all_card_boxes);
            let all_cards: Vec<&gtk4::Box> = all_card_boxes
                .iter()
                .filter(|b| b.has_css_class("cp-device-card"))
                .collect();
            assert_eq!(all_cards.len(), 3, "expected local + online + nearby cards");
            let layout_deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
            while std::time::Instant::now() < layout_deadline {
                while ctx.iteration(false) {}
                if all_cards.iter().all(|c| c.height() > 0) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(
                all_cards[0].height(),
                initial_card_heights[0],
                "local device card height must stay constant when nearby devices appear"
            );
            assert_eq!(
                all_cards[1].height(),
                initial_card_heights[1],
                "paired device card height must stay constant when nearby devices appear"
            );
            assert!(
                !all_cards[2].vexpands() && (64..=96).contains(&all_cards[2].height()),
                "nearby device card must stay at natural row height (got {}px)",
                all_cards[2].height()
            );

            let mut nearby_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(all_cards[2].upcast_ref(), &mut nearby_btns);
            let nearby_main_btn = nearby_btns
                .iter()
                .find(|b| b.has_css_class("cp-device-card-main"))
                .cloned()
                .expect("nearby device card must expose primary GtkButton");
            let nearby_trailing_count = nearby_btns
                .iter()
                .filter(|b| b.has_css_class("cp-device-circle-btn"))
                .count();
            assert_eq!(
                nearby_trailing_count, 2,
                "nearby card must have Block + Pair buttons"
            );

            let mut online_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(all_cards[1].upcast_ref(), &mut online_btns);
            let online_main_btn = online_btns
                .iter()
                .find(|b| b.has_css_class("cp-device-card-main"))
                .cloned()
                .expect("online device card must expose primary GtkButton");

            assert!(online_main_btn.grab_focus());
            let mut reached_nearby_main = false;
            for _ in 0..24 {
                ctrl.window.child_focus(gtk4::DirectionType::TabForward);
                if gtk4::prelude::RootExt::focus(&ctrl.window)
                    .is_some_and(|w| w == *nearby_main_btn.upcast_ref::<gtk4::Widget>())
                {
                    reached_nearby_main = true;
                    break;
                }
            }
            assert!(
                reached_nearby_main,
                "TabForward traversal must reach nearby device card primary GtkButton"
            );
            assert!(
                nearby_main_btn.activate(),
                "activating focused nearby card button (Enter/Space) must trigger primary action"
            );
            let activate_deadline =
                std::time::Instant::now() + std::time::Duration::from_millis(600);
            while ctrl.router.borrow().current_route() != MainWindowRoute::NearbyDeviceDetail
                && std::time::Instant::now() < activate_deadline
            {
                while ctx.iteration(false) {}
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(
                ctrl.router.borrow().current_route(),
                MainWindowRoute::NearbyDeviceDetail
            );
            ctrl.navigate_back();
            assert_eq!(
                ctrl.router.borrow().current_route(),
                MainWindowRoute::Devices
            );
            while ctx.iteration(false) {}

            // Re-locate paired card primary button after returning to Devices, Tab to it, and activate
            let mut back_boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut back_boxes);
            let back_cards: Vec<&gtk4::Box> = back_boxes
                .iter()
                .filter(|b| b.has_css_class("cp-device-card"))
                .collect();
            let mut back_local_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(back_cards[0].upcast_ref(), &mut back_local_btns);
            let back_local_main = back_local_btns
                .into_iter()
                .find(|b| b.has_css_class("cp-device-card-main"))
                .expect("local card main button");
            let mut back_paired_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(back_cards[1].upcast_ref(), &mut back_paired_btns);
            let back_paired_main = back_paired_btns
                .into_iter()
                .find(|b| b.has_css_class("cp-device-card-main"))
                .expect("paired card main button");

            assert!(back_local_main.grab_focus());
            let mut tabbed_to_paired_main = false;
            for _ in 0..16 {
                ctrl.window.child_focus(gtk4::DirectionType::TabForward);
                if gtk4::prelude::RootExt::focus(&ctrl.window)
                    .is_some_and(|w| w == *back_paired_main.upcast_ref::<gtk4::Widget>())
                {
                    tabbed_to_paired_main = true;
                    break;
                }
            }
            assert!(
                tabbed_to_paired_main,
                "TabForward from local card must focus paired card primary GtkButton"
            );
            assert!(
                back_paired_main.activate(),
                "activating focused paired card button (Enter/Space) must open DeviceDetail"
            );
            let activate_deadline =
                std::time::Instant::now() + std::time::Duration::from_millis(600);
            while ctrl.router.borrow().current_route() != MainWindowRoute::DeviceDetail
                && std::time::Instant::now() < activate_deadline
            {
                while ctx.iteration(false) {}
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(
                ctrl.router.borrow().current_route(),
                MainWindowRoute::DeviceDetail
            );
            assert!(!ctrl.content_fab_host.is_visible());
            let mut detail_boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut detail_boxes);
            let detail_header = detail_boxes
                .iter()
                .find(|b| b.has_css_class("cp-device-card"))
                .expect("expected non-clickable device header card on DeviceDetail");
            assert!(
                !detail_header.is_focusable(),
                "non-clickable DeviceDetail header card must not be keyboard-focusable"
            );
            let mut detail_header_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(detail_header.upcast_ref(), &mut detail_header_btns);
            assert!(
                !detail_header_btns
                    .iter()
                    .any(|b| b.has_css_class("cp-device-card-main")),
                "non-clickable DeviceDetail header card must not wrap primary content in a GtkButton"
            );
            let mut snap_removed = snap_with_nearby;
            snap_removed.revision += 1;
            snap_removed.online_devices.clear();
            ctrl.handle_devices_snapshot(snap_removed);
            assert_eq!(
                ctrl.router.borrow().current_route(),
                MainWindowRoute::Devices,
                "removing the inspected device must return to Devices root"
            );
        }

        // --- PairingCode: white rounded QR card must stay 1:1 square (240x240 content + 1px border)
        //     with symmetric horizontal and vertical padding at default Main Window width ---
        {
            let now = now_epoch_ms();
            *ctrl.devices.borrow_mut() = Some(dummy_devices_snapshot(now + 30_000, now + 60_000));
            ctrl.navigate_and_clear_stack(MainWindowRoute::PairingCode, None);

            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
            let mut qr_box_size = (0, 0);
            while std::time::Instant::now() < deadline {
                while ctx.iteration(false) {}
                let mut boxes: Vec<gtk4::Box> = Vec::new();
                collect_widgets(ctrl.content_container.upcast_ref(), &mut boxes);
                if let Some(qr_box) = boxes.iter().find(|b| b.has_css_class("cp-pairing-qr-box"))
                    && qr_box.width() > 0
                    && qr_box.height() > 0
                {
                    qr_box_size = (qr_box.width(), qr_box.height());
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            for _ in 0..5 {
                while ctx.iteration(false) {}
            }

            let mut boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut boxes);
            let qr_box = boxes
                .iter()
                .find(|b| b.has_css_class("cp-pairing-qr-box"))
                .expect("expected .cp-pairing-qr-box on PairingCode page");
            let (qr_w, qr_h) = (qr_box.width(), qr_box.height());
            assert!(
                qr_w > 0 && qr_h > 0,
                "QR card must be laid out (initial={qr_box_size:?}, final=({qr_w}, {qr_h}))"
            );
            assert_eq!(
                qr_w, qr_h,
                "QR white rounded card must be strictly square so left/right padding matches top/bottom (got {qr_w}x{qr_h})"
            );
            assert_eq!(
                qr_w, 240,
                "QR white rounded card content box must be 240x240, got {qr_w}x{qr_h}"
            );
            let qr_canvas: gtk4::DrawingArea = find_first_widget(qr_box.upcast_ref())
                .expect("QR card should render via fixed-size DrawingArea");
            assert_eq!(qr_canvas.width(), 240);
            assert_eq!(qr_canvas.height(), 240);
        }

        // --- Extension Proxy section: macOS/Windows parity (no redundant header, radio rows,
        //     HTTP/SOCKS AnimatedSegmentedControl, labeled Host/Port entries, full-width Save pill) ---
        {
            ctrl.proxy_expanded.set(false);
            *ctrl.settings.borrow_mut() = Some(dummy_settings_snapshot());
            ctrl.navigate_and_clear_stack(MainWindowRoute::Extension, None);
            while ctx.iteration(false) {}

            // Only one section header (`extension`) should appear — no extra header above Proxy card.
            let mut ext_labels: Vec<gtk4::Label> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut ext_labels);
            let section_headers: Vec<&gtk4::Label> = ext_labels
                .iter()
                .filter(|l| l.has_css_class("cp-section-header"))
                .collect();
            assert_eq!(
                section_headers.len(),
                1,
                "Extension hub should not render a separate Proxy section header above the card"
            );

            let mut boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut boxes);
            let proxy_card = boxes
                .iter()
                .find(|b| b.has_css_class("cp-proxy-card"))
                .expect("expected .cp-proxy-card on Extension page");

            let revealer: gtk4::Revealer = find_first_widget(proxy_card.upcast_ref())
                .expect("Proxy card must use a Revealer for collapsible content");
            assert!(!revealer.reveals_child());

            let mut proxy_images: Vec<gtk4::Image> = Vec::new();
            collect_widgets(proxy_card.upcast_ref(), &mut proxy_images);
            let chevron = proxy_images
                .iter()
                .find(|img| img.has_css_class("cp-proxy-chevron"))
                .expect("expected ExpandMore .cp-proxy-chevron on Proxy header");
            assert!(!chevron.has_css_class("cp-expanded"));

            let mut proxy_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(proxy_card.upcast_ref(), &mut proxy_btns);
            let header_btn = proxy_btns
                .iter()
                .find(|b| b.has_css_class("cp-setting-row"))
                .expect("expected clickable Proxy header row");
            header_btn.emit_clicked();
            while ctx.iteration(false) {}

            assert!(ctrl.proxy_expanded.get());
            assert!(revealer.reveals_child());
            assert!(chevron.has_css_class("cp-expanded"));

            let radio_btns: Vec<&gtk4::Button> = proxy_btns
                .iter()
                .filter(|b| b.has_css_class("cp-proxy-radio-row"))
                .collect();
            assert_eq!(
                radio_btns.len(),
                2,
                "expected No proxy + Manual proxy radio rows"
            );

            let mut proxy_boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(proxy_card.upcast_ref(), &mut proxy_boxes);
            let radio_rings: Vec<&gtk4::Box> = proxy_boxes
                .iter()
                .filter(|b| b.has_css_class("cp-proxy-radio-ring"))
                .collect();
            assert_eq!(radio_rings.len(), 2);
            assert!(radio_rings[0].has_css_class("cp-selected"));
            assert!(!radio_rings[1].has_css_class("cp-selected"));

            let save_btn = proxy_btns
                .iter()
                .find(|b| b.has_css_class("cp-proxy-save-btn"))
                .expect("expected full-width .cp-proxy-save-btn");
            assert!(
                !save_btn.is_visible(),
                "manual proxy fields must remain hidden while No proxy is selected"
            );

            // Switch to Manual proxy configuration
            radio_btns[1].emit_clicked();
            while ctx.iteration(false) {}
            assert!(!radio_rings[0].has_css_class("cp-selected"));
            assert!(radio_rings[1].has_css_class("cp-selected"));
            assert!(save_btn.is_visible());

            // Verify HTTP / SOCKS AnimatedSegmentedControl has sliding thumb canvas & updates active class
            let thumb_canvas: gtk4::DrawingArea = find_first_widget(proxy_card.upcast_ref())
                .expect("expected sliding thumb DrawingArea in AnimatedSegmentedControl");
            assert!(thumb_canvas.has_css_class("cp-animated-segmented-thumb"));

            let proto_btns: Vec<&gtk4::Button> = proxy_btns
                .iter()
                .filter(|b| b.has_css_class("cp-animated-segmented-item"))
                .collect();
            assert_eq!(proto_btns.len(), 2);
            assert!(proto_btns[0].has_css_class("cp-active"));
            assert!(!proto_btns[1].has_css_class("cp-active"));

            // Wait for layout so thumb canvas has real dimensions before toggling SOCKS/HTTP
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
            while std::time::Instant::now() < deadline {
                while ctx.iteration(false) {}
                if thumb_canvas.width() > 0 && thumb_canvas.height() > 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(thumb_canvas.width() > 0 && thumb_canvas.height() > 0);

            proto_btns[1].emit_clicked();
            while ctx.iteration(false) {}
            assert!(!proto_btns[0].has_css_class("cp-active"));
            assert!(proto_btns[1].has_css_class("cp-active"));
            // Toggle back to HTTP so tick callback is actively mid-flight before page teardown check
            proto_btns[0].emit_clicked();
            while ctx.iteration(false) {}
            assert!(proto_btns[0].has_css_class("cp-active"));
            assert!(!proto_btns[1].has_css_class("cp-active"));

            // Verify labeled Host and Port dialog entries and centered radio indicator geometry
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
            while std::time::Instant::now() < deadline {
                while ctx.iteration(false) {}
                if radio_rings[1].width() > 0 && save_btn.width() > 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            for _ in 0..5 {
                while ctx.iteration(false) {}
            }
            // GTK4 `width()`/`height()` report the content box (`14x14` + `2px` border = `18x18` outer ring).
            assert_eq!(radio_rings[1].width(), 14);
            assert_eq!(radio_rings[1].height(), 14);
            let manual_dot: gtk4::Box = radio_rings[1]
                .first_child()
                .and_downcast()
                .expect("radio ring must contain centered inner dot");
            assert_eq!(manual_dot.width(), 10);
            assert_eq!(manual_dot.height(), 10);
            let dot_bounds = manual_dot
                .compute_bounds(radio_rings[1])
                .expect("dot bounds relative to ring");
            assert!(
                (dot_bounds.x() - 2.0).abs() <= 0.5 && (dot_bounds.y() - 2.0).abs() <= 0.5,
                "radio dot must be centered inside 14x14 ring content box (got x={}, y={})",
                dot_bounds.x(),
                dot_bounds.y()
            );

            let mut proxy_entries: Vec<gtk4::Entry> = Vec::new();
            collect_widgets(proxy_card.upcast_ref(), &mut proxy_entries);
            assert_eq!(proxy_entries.len(), 2);
            assert!(proxy_entries[0].has_css_class("cp-dialog-entry"));
            assert!(proxy_entries[1].has_css_class("cp-dialog-entry"));
            assert!(
                proxy_entries[0].width() > proxy_entries[1].width(),
                "Host entry ({}) should be wider than Port entry ({})",
                proxy_entries[0].width(),
                proxy_entries[1].width()
            );
            assert!(
                proxy_entries[1].width() <= 120,
                "Port entry width ({}) should stay compact (~110px)",
                proxy_entries[1].width()
            );

            // Switch back to No proxy
            radio_btns[0].emit_clicked();
            while ctx.iteration(false) {}
            assert!(radio_rings[0].has_css_class("cp-selected"));
            assert!(!radio_rings[1].has_css_class("cp-selected"));
            assert!(!save_btn.is_visible());

            // Verify navigating away releases the Proxy card, sliding thumb, protocol buttons, and Host/Port entries
            let proxy_card_weak = proxy_card.downgrade();
            let thumb_weak = thumb_canvas.downgrade();
            let http_btn_weak = proto_btns[0].downgrade();
            let socks_btn_weak = proto_btns[1].downgrade();
            let host_entry_weak = proxy_entries[0].downgrade();
            let port_entry_weak = proxy_entries[1].downgrade();
            drop(thumb_canvas);
            drop(manual_dot);
            drop(proxy_entries);
            drop(proxy_boxes);
            drop(proxy_btns);
            drop(proxy_images);
            drop(revealer);
            drop(boxes);
            drop(ext_labels);

            ctrl.navigate_and_clear_stack(MainWindowRoute::About, None);
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
            while std::time::Instant::now() < deadline {
                while ctx.iteration(false) {}
                if proxy_card_weak.upgrade().is_none()
                    && thumb_weak.upgrade().is_none()
                    && http_btn_weak.upgrade().is_none()
                    && socks_btn_weak.upgrade().is_none()
                    && host_entry_weak.upgrade().is_none()
                    && port_entry_weak.upgrade().is_none()
                {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(
                proxy_card_weak.upgrade().is_none(),
                "Proxy card must be dropped after leaving Extension page"
            );
            assert!(
                thumb_weak.upgrade().is_none(),
                "AnimatedSegmentedControl sliding thumb must not leak via tick/draw closures"
            );
            assert!(
                http_btn_weak.upgrade().is_none() && socks_btn_weak.upgrade().is_none(),
                "Proxy protocol buttons must not leak via signal reference cycles"
            );
            assert!(
                host_entry_weak.upgrade().is_none() && port_entry_weak.upgrade().is_none(),
                "Proxy Host/Port entries must not leak via save closure reference cycles"
            );
        }

        // Verify Export & Import UI parity: WrapFlowBox multi-row chips, advanced filtering
        // counter toggle, fixed bottom bar with in-place progress updates, selected file row,
        // persistent cross-route state, dismissible outcome banner, and clean widget teardown.
        {
            // 1. Export page
            ctrl.navigate_and_clear_stack(MainWindowRoute::ExportData, None);
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
            while std::time::Instant::now() < deadline {
                while ctx.iteration(false) {}
                if ctrl.content_bottom_bar_host.is_visible() && ctrl.content_container.width() > 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(
                ctrl.content_bottom_bar_host.is_visible(),
                "ExportData must mount fixed bottom bar"
            );

            let mut export_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut export_btns);
            let chips: Vec<gtk4::Button> = export_btns
                .iter()
                .filter(|b| b.has_css_class("cp-export-type-chip"))
                .cloned()
                .collect();
            assert_eq!(chips.len(), 7, "Export page must render all 7 type chips");
            assert!(
                chips.iter().all(|c| c.has_css_class("cp-selected")),
                "All 7 export type chips start selected"
            );

            // Wait until chips receive layout allocations and verify wrapping onto >= 2 rows.
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
            while std::time::Instant::now() < deadline {
                while ctx.iteration(false) {}
                if chips.iter().all(|c| c.width() > 0 && c.height() > 0) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let flow_parent = chips[0]
                .parent()
                .expect("Export chips must sit inside WrapFlowBox");
            let mut row_ys: Vec<i32> = chips
                .iter()
                .filter_map(|c| c.compute_bounds(&flow_parent).map(|r| r.y().round() as i32))
                .collect();
            row_ys.sort_unstable();
            row_ys.dedup();
            assert!(
                row_ys.len() >= 2,
                "7 export chips should wrap across at least 2 rows inside 439px pane (got y={row_ys:?})"
            );

            // Verify selected chip icon & label inherit the paste type's foreground color,
            // and unselected chip reverts to generic muted/onSurface foregrounds.
            let url_chip = &chips[1];
            assert!(url_chip.has_css_class("cp-export-kind-url"));
            let url_pair = palette.paste_type_icons.for_kind(PasteKind::Url);
            let expected_url_fg = crate::color::ArgbColor::from_u32(url_pair.color);
            let mut url_icons: Vec<gtk4::Image> = Vec::new();
            collect_widgets(url_chip.upcast_ref(), &mut url_icons);
            let mut url_labels: Vec<gtk4::Label> = Vec::new();
            collect_widgets(url_chip.upcast_ref(), &mut url_labels);
            assert_eq!(url_icons.len(), 1);
            assert_eq!(url_labels.len(), 1);
            let rgba_close = |actual: gdk::RGBA, exp: crate::color::ArgbColor| {
                let (er, eg, eb, ea) = (
                    f32::from(exp.r) / 255.0,
                    f32::from(exp.g) / 255.0,
                    f32::from(exp.b) / 255.0,
                    f32::from(exp.a) / 255.0,
                );
                (actual.red() - er).abs() < 0.02
                    && (actual.green() - eg).abs() < 0.02
                    && (actual.blue() - eb).abs() < 0.02
                    && (actual.alpha() - ea).abs() < 0.02
            };
            #[allow(deprecated)]
            let sel_icon_color = url_icons[0].style_context().color();
            #[allow(deprecated)]
            let sel_label_color = url_labels[0].style_context().color();
            assert!(
                rgba_close(sel_icon_color, expected_url_fg),
                "Selected Url chip icon must inherit type color {expected_url_fg:?}, got {sel_icon_color:?}"
            );
            assert!(
                rgba_close(sel_label_color, expected_url_fg),
                "Selected Url chip label must inherit type color {expected_url_fg:?}, got {sel_label_color:?}"
            );

            // Focus Url chip and toggle it via click (keyboard Space equivalent):
            // must update in place without rebuilding widgets or losing keyboard focus.
            assert!(
                url_chip.grab_focus(),
                "Url export chip should accept keyboard focus"
            );
            while ctx.iteration(false) {}
            assert_eq!(
                gtk4::prelude::GtkWindowExt::focus(&ctrl.window).as_ref(),
                Some(url_chip.upcast_ref::<gtk4::Widget>()),
                "Window focus must be on Url export chip before toggle"
            );
            url_chip.emit_clicked();
            while ctx.iteration(false) {}
            assert!(
                !url_chip.has_css_class("cp-selected"),
                "Clicking focused Url chip must deselect it in place"
            );
            assert_eq!(
                gtk4::prelude::GtkWindowExt::focus(&ctrl.window).as_ref(),
                Some(url_chip.upcast_ref::<gtk4::Widget>()),
                "Toggling an export chip must preserve keyboard focus on the same button"
            );
            #[allow(deprecated)]
            let unsel_icon_color = url_icons[0].style_context().color();
            #[allow(deprecated)]
            let unsel_label_color = url_labels[0].style_context().color();
            assert!(
                rgba_close(
                    unsel_icon_color,
                    crate::color::ArgbColor::from_u32(palette.scheme.on_surface_variant)
                ),
                "Unselected Url chip icon must revert to on_surface_variant, got {unsel_icon_color:?}"
            );
            assert!(
                rgba_close(
                    unsel_label_color,
                    crate::color::ArgbColor::from_u32(palette.scheme.on_surface)
                ),
                "Unselected Url chip label must revert to on_surface, got {unsel_label_color:?}"
            );
            // Toggle Url chip back to selected and confirm focus still stays on it.
            url_chip.emit_clicked();
            while ctx.iteration(false) {}
            assert!(url_chip.has_css_class("cp-selected"));
            assert_eq!(
                gtk4::prelude::GtkWindowExt::focus(&ctrl.window).as_ref(),
                Some(url_chip.upcast_ref::<gtk4::Widget>())
            );
            drop((url_icons, url_labels));

            // Toggle Max backup file size switch to reveal counter row.
            assert!(
                !ctrl.export_state.borrow().size_filter_enabled,
                "size filter starts disabled"
            );
            ctrl.set_export_size_filter_enabled(true);
            while ctx.iteration(false) {}
            let mut counters: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut counters);
            assert!(
                counters.iter().any(|b| b.has_css_class("cp-counter")),
                "Enabling size filter must reveal MB counter row"
            );

            // Deselecting all kinds disables the bottom Export action button.
            for kind in crate::main_window_model::EXPORTABLE_PASTE_KINDS {
                ctrl.toggle_export_kind(kind);
            }
            while ctx.iteration(false) {}
            let mut bottom_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(ctrl.content_bottom_bar_host.upcast_ref(), &mut bottom_btns);
            let export_action_btn = bottom_btns
                .iter()
                .find(|b| b.has_css_class("cp-transfer-action-btn"))
                .cloned()
                .expect("Export fixed bottom bar must contain action button");
            assert!(
                !export_action_btn.is_sensitive(),
                "Export button must disable when zero types are selected"
            );

            // Re-select Text, verify button re-enables, and verify in-place progress update.
            ctrl.toggle_export_kind(PasteKind::Text);
            while ctx.iteration(false) {}
            let mut bottom_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(ctrl.content_bottom_bar_host.upcast_ref(), &mut bottom_btns);
            let export_action_btn = bottom_btns
                .iter()
                .find(|b| b.has_css_class("cp-transfer-action-btn"))
                .cloned()
                .expect("Export bottom action button");
            assert!(export_action_btn.is_sensitive());

            ctrl.export_state.borrow_mut().begin_export();
            ctrl.render_content();
            while ctx.iteration(false) {}
            let mut bottom_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(ctrl.content_bottom_bar_host.upcast_ref(), &mut bottom_btns);
            let active_export_btn = bottom_btns
                .iter()
                .find(|b| b.has_css_class("cp-transfer-action-btn"))
                .cloned()
                .expect("Export action button during progress");
            let active_export_btn_weak = active_export_btn.downgrade();
            ctrl.events.post(MainEvent::ExportProgress(0.45));
            ctrl.drain_events();
            while ctx.iteration(false) {}
            assert!(
                active_export_btn_weak.upgrade().is_some(),
                "ExportProgress must update bottom bar in place without rebuilding widgets"
            );
            let export_lbl_text = active_export_btn
                .child()
                .and_downcast::<gtk4::Label>()
                .map(|l| l.text().to_string())
                .unwrap_or_default();
            assert_eq!(export_lbl_text, "45%");
            ctrl.events.post(MainEvent::ExportFinished(Ok(
                crosspaste_ui_core::ExportResult::Empty,
            )));
            ctrl.drain_events();
            while ctx.iteration(false) {}

            // Capture WeakRef before leaving ExportData to confirm clean teardown.
            let flow_weak = flow_parent.downgrade();
            drop(flow_parent);
            drop(chips);
            drop(export_btns);
            drop(counters);
            drop(bottom_btns);
            drop(export_action_btn);
            drop(active_export_btn);

            // 2. Import page: empty picker -> selected file row -> route persistence ->
            //    in-place progress -> dismissible outcome banner -> clean teardown.
            ctrl.navigate_and_clear_stack(MainWindowRoute::ImportData, None);
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
            while std::time::Instant::now() < deadline {
                while ctx.iteration(false) {}
                if flow_weak.upgrade().is_none() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(
                flow_weak.upgrade().is_none(),
                "WrapFlowBox must drop cleanly when leaving ExportData"
            );
            assert!(ctrl.content_bottom_bar_host.is_visible());

            let mut import_boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut import_boxes);
            let hero_badge = import_boxes
                .iter()
                .find(|b| b.has_css_class("cp-import-hero-badge"))
                .cloned()
                .expect("Empty import state must render hero UploadFile badge");
            let empty_card = import_boxes
                .iter()
                .find(|b| b.has_css_class("cp-setting-card"))
                .cloned()
                .expect("Empty import state must render setting card");
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
            while std::time::Instant::now() < deadline {
                while ctx.iteration(false) {}
                if hero_badge.height() > 0 && empty_card.height() > 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(hero_badge.width(), 64, "Hero badge must be 64px wide");
            assert_eq!(hero_badge.height(), 64, "Hero badge must be 64px tall");
            assert!(
                empty_card.height() > 160 && empty_card.height() <= 290,
                "Empty import card must stay compact instead of vertically stretching (got {}px)",
                empty_card.height()
            );
            drop((hero_badge, empty_card));
            assert!(
                import_boxes
                    .iter()
                    .any(|b| b.has_css_class("cp-inline-alert-info")),
                "Import page must render merge notice info banner"
            );
            let mut import_bottom_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(
                ctrl.content_bottom_bar_host.upcast_ref(),
                &mut import_bottom_btns,
            );
            let import_btn = import_bottom_btns
                .iter()
                .find(|b| b.has_css_class("cp-transfer-action-btn"))
                .cloned()
                .expect("Import bottom action button");
            assert!(
                !import_btn.is_sensitive(),
                "Import button must stay disabled before a .data file is chosen"
            );

            // Select a real temp .data file and verify SelectedFileRow + persistence across routes.
            let tmp_archive = std::env::temp_dir().join("crosspaste_xvfb_test_backup.data");
            let _ = std::fs::write(&tmp_archive, vec![0u8; 2048]);
            ctrl.select_import_file(tmp_archive.clone());
            while ctx.iteration(false) {}

            let mut selected_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut selected_btns);
            assert!(
                selected_btns
                    .iter()
                    .any(|b| b.has_css_class("cp-import-remove-btn")),
                "Selected file row must include remove icon button"
            );
            let mut selected_labels: Vec<gtk4::Label> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut selected_labels);
            assert!(
                selected_labels
                    .iter()
                    .any(|l| l.text() == "crosspaste_xvfb_test_backup.data"),
                "Selected file row must display chosen filename"
            );

            // Navigate away and back; selected archive must persist.
            ctrl.navigate_and_clear_stack(MainWindowRoute::About, None);
            while ctx.iteration(false) {}
            assert!(
                !ctrl.content_bottom_bar_host.is_visible(),
                "Leaving ImportData must hide fixed bottom bar"
            );
            ctrl.navigate_and_clear_stack(MainWindowRoute::ImportData, None);
            while ctx.iteration(false) {}
            assert_eq!(
                ctrl.import_state.borrow().selected_path.as_deref(),
                Some(tmp_archive.as_path())
            );

            // Simulate importing + in-place progress + partial outcome dismissal.
            let _ = ctrl.import_state.borrow_mut().begin_import();
            ctrl.render_content();
            while ctx.iteration(false) {}
            let mut active_imp_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(
                ctrl.content_bottom_bar_host.upcast_ref(),
                &mut active_imp_btns,
            );
            let active_imp_btn = active_imp_btns
                .iter()
                .find(|b| b.has_css_class("cp-transfer-action-btn"))
                .cloned()
                .expect("Import action button during progress");
            let active_imp_weak = active_imp_btn.downgrade();
            ctrl.events.post(MainEvent::ImportProgress(0.62));
            ctrl.drain_events();
            while ctx.iteration(false) {}
            assert!(
                active_imp_weak.upgrade().is_some(),
                "ImportProgress must update bottom bar in place"
            );
            let imp_lbl_text = active_imp_btn
                .child()
                .and_downcast::<gtk4::Label>()
                .map(|l| l.text().to_string())
                .unwrap_or_default();
            assert!(
                imp_lbl_text.contains("62%"),
                "Import button label should show 62% progress, got {imp_lbl_text:?}"
            );

            ctrl.events.post(MainEvent::ImportFinished {
                file_name: "crosspaste_xvfb_test_backup.data".into(),
                result: Ok(ImportResult::Completed {
                    success_count: 3,
                    total_count: 5,
                }),
            });
            ctrl.drain_events();
            while ctx.iteration(false) {}
            let mut outcome_boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut outcome_boxes);
            assert!(
                outcome_boxes
                    .iter()
                    .any(|b| b.has_css_class("cp-inline-alert-warn")),
                "Partial import must render warning outcome alert card"
            );
            let mut dismiss_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut dismiss_btns);
            let dismiss_btn = dismiss_btns
                .iter()
                .find(|b| b.has_css_class("cp-inline-alert-dismiss"))
                .cloned()
                .expect("Outcome alert card must have dismiss button");
            dismiss_btn.emit_clicked();
            while ctx.iteration(false) {}
            assert!(
                ctrl.import_state.borrow().outcome.is_none(),
                "Clicking outcome dismiss button must clear outcome card"
            );

            let _ = std::fs::remove_file(&tmp_archive);
            drop((
                import_boxes,
                import_bottom_btns,
                import_btn,
                selected_btns,
                selected_labels,
                active_imp_btns,
                active_imp_btn,
                outcome_boxes,
                dismiss_btns,
                dismiss_btn,
            ));

            ctrl.navigate_and_clear_stack(MainWindowRoute::About, None);
            while ctx.iteration(false) {}
            assert!(!ctrl.content_bottom_bar_host.is_visible());
        }

        // Verify Secondary Settings Sub-Pages parity (MCP, OCR, CLI Tool, Plugins + consent modal
        // & drift guard, Notification Center + clear modal, ChangeLog, Share, Shortcuts + modal).
        {
            // 1. MCP Settings (including in-place state sync without destroying sibling buttons)
            ctrl.navigate_and_clear_stack(MainWindowRoute::McpSettings, None);
            while ctx.iteration(false) {}
            let mut mcp_boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut mcp_boxes);
            assert!(
                mcp_boxes.iter().any(|b| b.has_css_class("cp-counter")),
                "MCP Settings must use unified numeric counter control for port"
            );
            let mut mcp_labels: Vec<gtk4::Label> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut mcp_labels);
            let mcp_cmd_lbl = mcp_labels
                .iter()
                .find(|l| l.has_css_class("cp-code-text") && l.text().contains("claude mcp add"))
                .cloned()
                .expect("MCP Settings must render selectable monospace Claude CLI command");
            let mut mcp_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut mcp_btns);
            let mcp_copy_btn = mcp_btns
                .iter()
                .find(|b| b.has_css_class("cp-dialog-filled-btn"))
                .cloned()
                .expect("MCP Settings must render Copy button");
            let mut updated_mcp_settings = ctrl.settings.borrow().clone().unwrap();
            updated_mcp_settings.revision = updated_mcp_settings.revision.saturating_add(1);
            updated_mcp_settings.mcp_server_port = 9123;
            ctrl.mcp_updating.set(true);
            assert!(
                ctrl.sync_mcp_page_in_place(&updated_mcp_settings, false),
                "MCP page must update in place while saving"
            );
            mcp_copy_btn.emit_clicked();
            while ctx.iteration(false) {}
            assert!(
                ctrl.pending_mcp_copy.get(),
                "Clicking Copy while MCP port save is in flight must queue copy instead of dropping"
            );
            ctrl.events
                .post(MainEvent::McpSettingsUpdateFinished(Ok(Box::new(
                    updated_mcp_settings.clone(),
                ))));
            ctrl.drain_events();
            assert!(
                mcp_copy_btn.parent().is_some(),
                "MCP in-place update must keep sibling Copy button mounted without rebuilding"
            );
            assert!(
                mcp_cmd_lbl.text().contains("9123"),
                "MCP command label must update in place to the newly saved port"
            );
            assert!(!ctrl.pending_mcp_copy.get());

            // Queued MCP copy must be cancelled on window hide and must not clobber clipboard.
            ctrl.mcp_updating.set(true);
            mcp_copy_btn.emit_clicked();
            assert!(ctrl.pending_mcp_copy.get());
            ctrl.on_window_hidden();
            assert!(
                !ctrl.pending_mcp_copy.get(),
                "Hiding the window must cancel any queued MCP copy action"
            );
            ctrl.mcp_updating.set(false);

            // Toggling MCP switch twice while an enable save is in flight must reverse to false.
            let mcp_switch_row = mcp_btns
                .iter()
                .find(|b| b.has_css_class("cp-setting-row"))
                .cloned()
                .expect("MCP Settings must render clickable switch row button");
            ctrl.mcp_updating.set(true);
            ctrl.in_flight_mcp_toggle.set(Some(true));
            assert!(
                ctrl.sync_mcp_page_in_place(&updated_mcp_settings, false),
                "In-flight MCP toggle must reflect optimistic target state"
            );
            mcp_switch_row.emit_clicked();
            while ctx.iteration(false) {}
            assert_eq!(
                ctrl.pending_mcp_toggle.get(),
                Some(false),
                "Second click while enable toggle is in flight must queue disabling (false)"
            );
            ctrl.mcp_updating.set(false);
            ctrl.in_flight_mcp_toggle.set(None);
            ctrl.pending_mcp_toggle.set(None);

            // Stale older-revision MCP/OCR save completions must not overwrite newer settings.
            let mut stale_settings = updated_mcp_settings.clone();
            stale_settings.revision = updated_mcp_settings.revision.saturating_sub(1);
            stale_settings.mcp_server_port = 13130;
            stale_settings.ocr_language = "stale_lang".into();
            ctrl.events
                .post(MainEvent::McpSettingsUpdateFinished(Ok(Box::new(
                    stale_settings.clone(),
                ))));
            ctrl.events
                .post(MainEvent::OcrLanguageSaveFinished(Ok(Box::new(
                    stale_settings,
                ))));
            ctrl.drain_events();
            assert_eq!(
                ctrl.settings
                    .borrow()
                    .as_ref()
                    .map(|s| (s.revision, s.mcp_server_port)),
                Some((updated_mcp_settings.revision, 9123)),
                "Stale older-revision save results must not regress cached settings"
            );

            // 2. OCR Settings + queued sequential edits
            if let Some(ref mut s) = *ctrl.settings.borrow_mut() {
                s.ocr_language = "chi_sim+eng".into();
            }
            ctrl.navigate_and_clear_stack(MainWindowRoute::OcrSettings, None);
            while ctx.iteration(false) {}
            *ctrl.ocr_env.borrow_mut() = Some(crate::ocr::LinuxOcrEnvironment {
                binary_path: Some(PathBuf::from("/usr/bin/tesseract")),
                version_line: Some("tesseract 5.3.0".into()),
                installed_languages: vec!["eng".into(), "chi_sim".into(), "jpn".into()],
                custom_tessdata_dir: None,
            });
            ctrl.render_content();
            let mut ocr_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut ocr_btns);
            assert!(
                ocr_btns.iter().any(|b| b.has_css_class("cp-ocr-move-btn")),
                "OCR Settings with 2+ languages must render reorder arrow buttons"
            );
            assert!(
                ocr_btns
                    .iter()
                    .any(|b| b.has_css_class("cp-ocr-pill-remove")),
                "OCR Settings must render Remove pills for loaded languages"
            );
            assert!(
                ocr_btns.iter().any(|b| b.has_css_class("cp-ocr-pill-add")),
                "OCR Settings must render Add pills for installed available languages"
            );
            // Simulate an in-flight OCR save and verify rapid consecutive mutations compose
            let _ = ctrl
                .ocr_save_queue
                .borrow_mut()
                .enqueue("eng+chi_sim".into(), "chi_sim+eng");
            ctrl.mutate_ocr_languages(|langs| {
                let mut next = langs.to_vec();
                next.push("jpn".into());
                next
            });
            assert_eq!(
                ctrl.effective_ocr_language(),
                "eng+chi_sim+jpn",
                "Subsequent OCR edit during an in-flight save must build on the latest draft"
            );
            ctrl.ocr_save_queue.borrow_mut().finish(false);

            // 3. CLI Tool
            ctrl.navigate_and_clear_stack(MainWindowRoute::CliTool, None);
            while ctx.iteration(false) {}
            *ctrl.cli_status.borrow_mut() = Some(CliToolStatus {
                state: crosspaste_ui_core::CliSymlinkState::NotInstalled,
                command_name: "crosspaste".into(),
                binary_path: Some("/usr/lib/crosspaste/crosspaste-cli".into()),
                link_path: "/usr/local/bin/crosspaste".into(),
                shells: vec![crosspaste_ui_core::ShellAvailability {
                    shell: "zsh".into(),
                    available: true,
                    resolved_path: Some("/usr/local/bin/crosspaste".into()),
                }],
            });
            ctrl.render_content();
            let mut cli_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut cli_btns);
            assert!(
                cli_btns
                    .iter()
                    .any(|b| b.has_css_class("cp-cli-action-btn")),
                "CLI Tool NotInstalled state must render inline action button inside status card"
            );
            let mut cli_labels: Vec<gtk4::Label> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut cli_labels);
            assert!(
                cli_labels.iter().any(|l| {
                    l.has_css_class("cp-code-text")
                        && l.text() == "/usr/lib/crosspaste/crosspaste-cli"
                }),
                "CLI Tool must render monospace executable path card"
            );
            assert!(
                cli_labels
                    .iter()
                    .any(|l| l.has_css_class("cp-cli-shell-name") && l.text() == "zsh"),
                "CLI Tool must render shell availability row"
            );

            // 4. Plugins + EnablePlugin in-window consent modal + manifest drift guard
            let sample_plugin = PluginItemViewModel {
                id: Some("com.crosspaste.translate".into()),
                directory_name: "translate".into(),
                directory_path: "/tmp/plugins/translate".into(),
                display_name: "Translate".into(),
                version: Some("1.0.0".into()),
                paste_types: vec!["text".into()],
                supported_kinds: vec![PasteKind::Text],
                hosts: vec!["api.example.com".into()],
                actions: Vec::new(),
                enabled: false,
                toggleable: true,
                runnable: false,
                status_text: "Ready".into(),
                has_error_status: false,
            };
            ctrl.events.post(MainEvent::Plugins(PluginListSnapshot {
                revision: 1,
                plugins_directory: "/tmp/plugins".into(),
                plugins: vec![sample_plugin.clone()],
            }));
            ctrl.drain_events();
            ctrl.navigate_and_clear_stack(MainWindowRoute::Plugins, None);
            while ctx.iteration(false) {}
            let mut plg_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut plg_btns);
            let plg_row = plg_btns
                .iter()
                .find(|b| b.has_css_class("cp-plugin-row"))
                .cloned()
                .expect("Toggleable plugin must render clickable cp-plugin-row");
            plg_row.emit_clicked();
            while ctx.iteration(false) {}
            assert!(
                ctrl.devices_modal_host.is_visible(),
                "Clicking disabled plugin row must open centered in-window consent modal"
            );
            let mut modal_labels: Vec<gtk4::Label> = Vec::new();
            collect_widgets(ctrl.devices_modal_host.upcast_ref(), &mut modal_labels);
            assert!(
                modal_labels
                    .iter()
                    .any(|l| l.text().contains("com.crosspaste.translate 1.0.0")),
                "EnablePlugin modal must display plugin metadata line"
            );
            // Trigger manifest drift -> modal must auto-dismiss
            let mut drifted = sample_plugin;
            drifted.hosts.push("changed.example.com".into());
            ctrl.events.post(MainEvent::Plugins(PluginListSnapshot {
                revision: 2,
                plugins_directory: "/tmp/plugins".into(),
                plugins: vec![drifted],
            }));
            ctrl.drain_events();
            while ctx.iteration(false) {}
            assert!(
                !ctrl.devices_modal_host.is_visible(),
                "Manifest drift must auto-dismiss open EnablePlugin consent modal"
            );

            // 5. Notification Center + Clear All modal
            ctrl.events
                .post(MainEvent::SavedNotifications(NotificationCenterSnapshot {
                    revision: 1,
                    loaded: true,
                    has_saved_notifications: true,
                    entries: vec![crosspaste_ui_core::SavedNotificationViewModel {
                        id: "n1".into(),
                        title_key: "sync_warning".into(),
                        title: "Sync warning".into(),
                        message: Some("File skipped".into()),
                        message_type: NotificationMessageType::Warning,
                        created_at_ms: now_epoch_ms(),
                        relative_time: "Just now".into(),
                    }],
                }));
            ctrl.drain_events();
            ctrl.navigate_and_clear_stack(MainWindowRoute::NotificationCenter, None);
            while ctx.iteration(false) {}
            let mut notif_boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut notif_boxes);
            assert!(
                notif_boxes
                    .iter()
                    .any(|b| b.has_css_class("cp-notif-entry-card")),
                "Notification Center must render card-based entry rows"
            );
            let mut notif_labels: Vec<gtk4::Label> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut notif_labels);
            assert!(
                notif_labels
                    .iter()
                    .any(|l| l.has_css_class("cp-notif-time-lbl") && l.text() == "Just now"),
                "Notification Center must render relative time label above each card"
            );
            let mut notif_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut notif_btns);
            let clear_notif_btn = notif_btns
                .iter()
                .find(|b| b.has_css_class("cp-notif-header-btn"))
                .cloned()
                .expect("Notification Center must render Clear all header button");
            let time_lbl = notif_labels
                .iter()
                .find(|l| l.has_css_class("cp-notif-time-lbl"))
                .cloned()
                .expect("Notification Center must have relative time label");
            // In-place relative-time update must preserve mounted header button & update label text.
            ctrl.events
                .post(MainEvent::SavedNotifications(NotificationCenterSnapshot {
                    revision: 2,
                    loaded: true,
                    has_saved_notifications: true,
                    entries: vec![crosspaste_ui_core::SavedNotificationViewModel {
                        id: "n1".into(),
                        title_key: "sync_warning".into(),
                        title: "Sync warning".into(),
                        message: Some("File skipped".into()),
                        message_type: NotificationMessageType::Warning,
                        created_at_ms: now_epoch_ms().saturating_sub(30_000),
                        relative_time: "30s ago".into(),
                    }],
                }));
            ctrl.drain_events();
            assert!(
                clear_notif_btn.parent().is_some(),
                "Relative-time update must not destroy/rebuild Clear all button"
            );
            assert_eq!(time_lbl.text().as_str(), "30s ago");
            // Re-localized snapshot with same entry IDs must rebuild cards with updated title/message.
            ctrl.events
                .post(MainEvent::SavedNotifications(NotificationCenterSnapshot {
                    revision: 2,
                    loaded: true,
                    has_saved_notifications: true,
                    entries: vec![crosspaste_ui_core::SavedNotificationViewModel {
                        id: "n1".into(),
                        title_key: "sync_warning".into(),
                        title: "同步警告".into(),
                        message: Some("文件已跳过".into()),
                        message_type: NotificationMessageType::Warning,
                        created_at_ms: now_epoch_ms().saturating_sub(30_000),
                        relative_time: "30 秒前".into(),
                    }],
                }));
            ctrl.drain_events();
            let mut relocalized_labels: Vec<gtk4::Label> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut relocalized_labels);
            assert!(
                relocalized_labels.iter().any(|l| l.text() == "同步警告"),
                "Re-localized notification title with unchanged entry ID must refresh in UI"
            );
            assert!(
                relocalized_labels.iter().any(|l| l.text() == "文件已跳过"),
                "Re-localized notification message with unchanged entry ID must refresh in UI"
            );
            // Stale older-revision clear result must not overwrite newer snapshot (rev 2).
            ctrl.events
                .post(MainEvent::SavedNotificationsClearResult(Ok(
                    NotificationCenterSnapshot {
                        revision: 1,
                        loaded: true,
                        has_saved_notifications: false,
                        entries: Vec::new(),
                    },
                )));
            ctrl.drain_events();
            assert_eq!(
                ctrl.saved_notifications
                    .borrow()
                    .as_ref()
                    .map(|s| (s.revision, s.entries.len())),
                Some((2, 1)),
                "Stale older-revision clear result must not regress newer notification snapshot"
            );
            // Re-collect Clear all button after clear-result render and open confirm modal.
            let mut notif_btns_after: Vec<gtk4::Button> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut notif_btns_after);
            let clear_notif_btn_after = notif_btns_after
                .iter()
                .find(|b| b.has_css_class("cp-notif-header-btn"))
                .cloned()
                .expect("Clear all button must remain visible for retained rev 2 notification");
            clear_notif_btn_after.emit_clicked();
            while ctx.iteration(false) {}
            assert!(
                ctrl.devices_modal_host.is_visible(),
                "Clear all button must open centered in-window confirmation modal"
            );
            ctrl.close_app_modal();
            while ctx.iteration(false) {}
            assert!(!ctrl.devices_modal_host.is_visible());

            // 6. ChangeLog
            ctrl.navigate_and_clear_stack(MainWindowRoute::ChangeLog, None);
            while ctx.iteration(false) {}
            let mut cl_labels: Vec<gtk4::Label> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut cl_labels);
            assert!(
                cl_labels
                    .iter()
                    .any(|l| l.has_css_class("cp-changelog-version")),
                "ChangeLog must render flat version header"
            );

            // 7. Share
            ctrl.navigate_and_clear_stack(MainWindowRoute::Share, None);
            while ctx.iteration(false) {}
            let mut share_btns: Vec<gtk4::Button> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut share_btns);
            let tile_btns: Vec<&gtk4::Button> = share_btns
                .iter()
                .filter(|b| b.has_css_class("cp-share-tile-btn"))
                .collect();
            assert_eq!(
                tile_btns.len(),
                8,
                "Share page must render 8 platform tiles"
            );
            assert!(
                tile_btns.iter().all(|b| b.tooltip_text().is_none()),
                "Share tiles must not duplicate visible platform names as tooltips"
            );
            let mut share_boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut share_boxes);
            let badge_boxes: Vec<&gtk4::Box> = share_boxes
                .iter()
                .filter(|b| b.has_css_class("cp-share-tile-badge"))
                .collect();
            assert_eq!(badge_boxes.len(), 8, "Share page must render 8 icon badges");
            assert!(
                badge_boxes.iter().all(|b| b.size_request() == (60, 60)),
                "Share icon badges must be 60x60 matching Kotlin/macOS/Windows"
            );
            assert!(
                badge_boxes.iter().all(|b| !b.vexpands()),
                "Share icon badges must not propagate vertical expansion to stretch the grid card"
            );
            let mut share_images: Vec<gtk4::Image> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut share_images);
            assert_eq!(
                share_images
                    .iter()
                    .filter(|img| img.pixel_size() == 32)
                    .count(),
                8,
                "Share platform icons must render at 32px matching Kotlin/macOS/Windows"
            );
            let mut share_labels: Vec<gtk4::Label> = Vec::new();
            collect_widgets(ctrl.content_container.upcast_ref(), &mut share_labels);
            let preview_lbl = share_labels
                .iter()
                .find(|l| l.has_css_class("cp-share-preview-text"))
                .expect("Share page must render preview text label");
            assert!(
                preview_lbl.is_selectable(),
                "Share preview text must remain selectable"
            );
            assert!(
                preview_lbl.is_focusable(),
                "Share preview text must remain focusable so Ctrl+C copies selected text"
            );
            assert_eq!(
                preview_lbl.selection_bounds(),
                None,
                "Share preview text must not be auto-selected when opening Share page"
            );
            assert!(
                !gtk4::prelude::GtkWindowExt::focus(&ctrl.window)
                    .is_some_and(|w| w.has_css_class("cp-share-preview-text")),
                "Initial Share page focus must stay on sidebar navigation rather than preview text"
            );
            // Selecting text in preview_lbl and invoking GTK's copy-clipboard signal (Ctrl+C)
            // must write the selected substring to the display clipboard.
            let expected_clip: String = preview_lbl.text().chars().take(10).collect();
            assert!(!expected_clip.is_empty());
            if let Some(display) = gdk::Display::default() {
                let clipboard = display.clipboard();
                clipboard.set_text("sentinel-before-share-copy");
                while ctx.iteration(false) {}
                assert!(
                    preview_lbl.grab_focus(),
                    "Share preview label must accept focus for keyboard Ctrl+C copy"
                );
                preview_lbl.select_region(0, 10);
                assert_eq!(preview_lbl.selection_bounds(), Some((0, 10)));
                preview_lbl.emit_by_name::<()>("copy-clipboard", &[]);
                let copied = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
                let copied_cb = copied.clone();
                clipboard.read_text_async(None::<&gtk4::gio::Cancellable>, move |res| {
                    if let Ok(Some(text)) = res {
                        *copied_cb.borrow_mut() = Some(text.to_string());
                    }
                });
                let copy_deadline = std::time::Instant::now() + Duration::from_secs(2);
                while copied.borrow().is_none() && std::time::Instant::now() < copy_deadline {
                    ctx.iteration(false);
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert_eq!(
                    copied.borrow().as_deref(),
                    Some(expected_clip.as_str()),
                    "Ctrl+C on focused Share preview selection must copy selected substring"
                );
            }
            assert!(
                tile_btns[0].grab_focus(),
                "Share tile buttons must remain keyboard-focusable"
            );
            // End-to-end Share launch failure: a real non-zero exiting launcher command (exit 3,
            // matching xdg-open missing handler) must post ShareOpenFailed and display localized
            // error toasts inside Main Window.
            ctrl.spawn_open_share_target_with(SharePlatform::Mail, "mailto:".into(), |_| {
                crate::portal_settings::spawn_command_and_verify_launch(
                    "sh",
                    &["-c", "exit 3"],
                    Duration::from_millis(500),
                )
            });
            ctrl.spawn_open_share_target_with(
                SharePlatform::X,
                "https://x.com/intent/post?text=test".into(),
                |_| {
                    crate::portal_settings::spawn_command_and_verify_launch(
                        "sh",
                        &["-c", "exit 3"],
                        Duration::from_millis(500),
                    )
                },
            );
            let toast_deadline = std::time::Instant::now() + Duration::from_secs(2);
            let mut toast_texts: Vec<String> = Vec::new();
            let expected_mail_err = ctrl.translate("failed_to_open_email_client");
            let expected_link_err = ctrl.translate("failed_to_open_link");
            while std::time::Instant::now() < toast_deadline {
                ctrl.drain_events();
                while ctx.iteration(false) {}
                let mut toast_labels: Vec<gtk4::Label> = Vec::new();
                collect_widgets(ctrl.toast_stack.upcast_ref(), &mut toast_labels);
                toast_texts = toast_labels.iter().map(|l| l.text().to_string()).collect();
                if toast_texts.iter().any(|t| t == &expected_mail_err)
                    && toast_texts.iter().any(|t| t == &expected_link_err)
                    && toast_texts
                        .iter()
                        .any(|t| t == "https://x.com/intent/post?text=test")
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                toast_texts.iter().any(|t| t == &expected_mail_err),
                "Mail open failure must show localized failed_to_open_email_client toast, got: {toast_texts:?}"
            );
            assert!(
                toast_texts.iter().any(|t| t == &expected_link_err),
                "Browser share open failure must show localized failed_to_open_link toast, got: {toast_texts:?}"
            );
            assert!(
                toast_texts
                    .iter()
                    .any(|t| t == "https://x.com/intent/post?text=test"),
                "Browser share open failure toast must include target URL body, got: {toast_texts:?}"
            );

            // 8. Shortcuts + SetShortcut in-window modal + modal_seq guard
            ctrl.navigate_and_clear_stack(MainWindowRoute::ShortcutKeys, None);
            while ctx.iteration(false) {}
            ctrl.open_app_modal(ActiveAppModal::SetShortcut {
                action: crate::main_window_model::SHORTCUT_WINDOW_ACTIONS[0],
            });
            while ctx.iteration(false) {}
            let first_modal_seq = ctrl.app_modal_seq.get();
            assert!(
                ctrl.devices_modal_host.is_visible(),
                "SetShortcut must open centered in-window modal"
            );
            let mut sc_boxes: Vec<gtk4::Box> = Vec::new();
            collect_widgets(ctrl.devices_modal_host.upcast_ref(), &mut sc_boxes);
            assert!(
                sc_boxes
                    .iter()
                    .any(|b| b.has_css_class("cp-shortcut-capture-box")),
                "SetShortcut modal must render bordered capture box"
            );
            // Open a second modal and post a stale ShortcutUpdated for the first modal_seq.
            ctrl.open_app_modal(ActiveAppModal::SetShortcut {
                action: crate::main_window_model::SHORTCUT_WINDOW_ACTIONS[1],
            });
            while ctx.iteration(false) {}
            let second_modal_seq = ctrl.app_modal_seq.get();
            assert_ne!(first_modal_seq, second_modal_seq);
            let current_shortcuts = ctrl.shortcuts.borrow().clone();
            ctrl.events.post(MainEvent::ShortcutUpdated {
                action: crate::main_window_model::SHORTCUT_WINDOW_ACTIONS[0],
                modal_seq: first_modal_seq,
                result: Ok(ShortcutUpdateResult::Updated {
                    snapshot: current_shortcuts.clone(),
                }),
            });
            ctrl.drain_events();
            assert!(
                ctrl.devices_modal_host.is_visible(),
                "Stale ShortcutUpdated from an older modal_seq must not close a newer modal"
            );
            ctrl.events.post(MainEvent::ShortcutUpdated {
                action: crate::main_window_model::SHORTCUT_WINDOW_ACTIONS[1],
                modal_seq: second_modal_seq,
                result: Ok(ShortcutUpdateResult::Updated {
                    snapshot: current_shortcuts,
                }),
            });
            ctrl.drain_events();
            while ctx.iteration(false) {}
            assert!(
                !ctrl.devices_modal_host.is_visible(),
                "Matching ShortcutUpdated modal_seq must close the active SetShortcut modal"
            );
        }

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
