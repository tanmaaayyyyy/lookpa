//! Freefall tray app (Windows): a notification-area icon that starts and stops
//! the brain (`freefall serve`) and the voice client (`freefall-windows --voice`)
//! as hidden child processes.
//!
//! The pure parts (settings, command lines, state changes, hotkey parsing, log
//! reading) build and test everywhere; the Win32 shell is Windows only.

pub mod cmdline;
pub mod hotkey;
pub mod logs;
pub mod settings;
pub mod state;

#[cfg(windows)]
pub mod app;
#[cfg(windows)]
pub mod launch;
#[cfg(windows)]
pub mod shell;
