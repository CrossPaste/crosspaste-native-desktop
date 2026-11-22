//! Minimal GTK4 desktop shell prototype for CrossPaste on Linux.
//!
//! Only depends on `crosspaste-ui-core` among CrossPaste workspace crates, enforcing the same
//! query/command/subscription boundary as the macOS and Windows shells.

pub mod color;
pub mod history_store;
pub mod icons;
pub mod launch;
pub mod lifecycle;
pub mod mailbox;
pub mod paste_action;
pub mod session;
pub mod ui;
