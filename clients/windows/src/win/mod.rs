//! The real Windows backends. Compiled on Windows only; every decision they
//! make lives in the OS-neutral modules next to this one, tested on any OS.

pub mod ax;
pub mod buddy;
pub mod capture;
pub mod dialog;
pub mod ink;
pub mod input;
pub mod jpeg;
pub mod mic;
pub mod monitor;
pub mod overlay;
pub mod probe;
pub mod speaker;
pub mod stopbtn;

use std::sync::OnceLock;

use lookpa_client_core::backend::Backends;
use lookpa_client_core::privacy::TargetBinding;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoIncrementMTAUsage, CoInitializeEx};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};

use crate::winlist;

/// Keeps the process's multithreaded apartment alive for the life of the
/// process, even when no thread is in it. Without this, the MTA is torn down
/// when the last session thread exits, Windows unloads the WinRT components,
/// and the activation factories windows-rs caches process-wide (e.g. for
/// `GraphicsCaptureSession::IsSupported`) dangle: the next session on a new
/// thread crashes with an access violation. The cookie is never released.
fn pin_mta() -> Result<(), String> {
    static PINNED: OnceLock<Result<(), String>> = OnceLock::new();
    PINNED
        .get_or_init(|| {
            // SAFETY: no preconditions; the usage cookie is deliberately leaked.
            unsafe { CoIncrementMTAUsage() }
                .map(|_cookie| ())
                .map_err(|e| format!("COM: keep the MTA alive: {e}"))
        })
        .clone()
}

/// On every thread that runs a session, before any window or COM object:
/// per-monitor DPI awareness (every coordinate is a physical pixel), the MTA
/// pinned for the process, and this thread joined to it.
pub fn init() -> Result<(), String> {
    pin_mta()?;
    // SAFETY: process-wide settings, called before any window or COM object.
    unsafe {
        // Fails when already set (by a manifest): fine either way.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr.is_err() {
            return Err(format!("COM: {}", windows::core::Error::from(hr)));
        }
    }
    Ok(())
}

/// The app instance for `--private NAME`: the process of the topmost visible
/// window whose executable is NAME.exe (a Store app's through its frame).
/// When none matches, the error lists the windows that were considered.
pub fn find_target(name: &str) -> Result<TargetBinding, String> {
    winlist::find_target_in(
        &probe::raw_windows(),
        name,
        &probe::memo_start_time(),
        &probe::image_path,
        &probe::title,
    )
}

/// Capture, UI Automation, input and the process probe. `target` is the
/// bound instance in Private mode; None for full screen.
pub fn backends(target: Option<TargetBinding>, background: bool) -> Result<Backends, String> {
    Ok(Backends {
        capture: Box::new(capture::WinCapture::new(target)?),
        ax: Box::new(ax::WinAx::new(background)?),
        input: Box::new(input::WinInput::default()),
        probe: Box::new(probe::WinProbe),
    })
}
