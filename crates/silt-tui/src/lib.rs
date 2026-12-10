//! Silt's terminal UI, `silt tui`: threads and chat over the daemon's
//! socket (ADR 0171).
//!
//! The core is [`app`], [`keymap`], [`config`] and [`view`], without I/O; the
//! shell, [`run`], owns the terminal and the daemon's connections.

pub mod app;
pub mod config;
pub mod keymap;
pub mod palette;
mod shell;
#[cfg(test)]
mod testing;
pub mod view;

pub use shell::{TuiError, run};
