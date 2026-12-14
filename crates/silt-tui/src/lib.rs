//! Silt's terminal UI, `silt tui`: threads and chat over the daemon's
//! socket (ADR 0171).
//!
//! The core is [`app`], [`thread`], [`keymap`], [`config`] and [`view`],
//! without I/O; the shell, [`run`], owns the terminal and the daemon's
//! connections.

pub mod app;
pub mod config;
pub mod dialog;
pub mod draft;
pub mod keymap;
pub mod palette;
mod shell;
#[cfg(test)]
mod testing;
pub mod thread;
pub mod transcript;
pub mod view;

pub use shell::{TuiError, run};
