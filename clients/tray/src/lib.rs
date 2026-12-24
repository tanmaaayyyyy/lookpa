//! LookPa tray app (Windows): a notification-area icon that starts and stops
//! the brain (`lookpa serve`) and the voice client (`lookpa-windows --voice`)
//! as hidden child processes.
//!
//! The pure parts (settings, command lines, state changes, hotkey parsing, log
//! reading) build and test everywhere; the Win32 shell is Windows only.

pub mod account;
pub mod cmdline;
pub mod hotkey;
pub mod logs;
pub mod settings;
pub mod setup;
pub mod state;

#[cfg(windows)]
pub mod app;
#[cfg(windows)]
mod keys;
#[cfg(windows)]
pub mod launch;
#[cfg(windows)]
mod panel;
#[cfg(windows)]
mod progress;
#[cfg(windows)]
pub mod shell;
#[cfg(windows)]
mod signin;
#[cfg(windows)]
mod speech;
