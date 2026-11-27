//! Client-side implementation of the `crosspaste` CLI binary (1:1 port of Kotlin `:cli`).

pub mod commands;
pub mod discovery;
pub mod format;
pub mod pick;
pub mod terminal;
pub mod terminal_image;
pub mod token;
pub mod transport;

pub use commands::run_from_args;
