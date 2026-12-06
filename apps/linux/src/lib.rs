//! Native GTK4 desktop shell for CrossPaste on Linux.
//!
//! Only depends on `crosspaste-ui-core` among CrossPaste workspace crates, enforcing the same
//! query/command/subscription boundary as the macOS and Windows shells.

pub mod bubble_editor_model;
pub mod card_helpers;
pub mod color;
pub mod crosspaste_glyph;
pub mod history_store;
pub mod icons;
pub mod kde_shortcuts;
pub mod launch;
pub mod layout_metrics;
pub mod lifecycle;
pub mod mailbox;
pub mod main_window_model;
pub mod network_monitor;
pub mod ocr;
pub mod paste_action;
pub mod paste_panel_model;
pub mod portal_settings;
pub mod search_keys;
pub mod session;
pub mod sound;
pub mod source_icon_cropper;
pub mod ui;
pub mod update_check;
pub mod wayland_layer_shell;
pub mod wayland_portal;
pub mod wayland_shortcuts;
pub mod x11_hotkeys;
pub mod x11_window;
