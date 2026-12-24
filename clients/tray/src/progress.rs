//! Windows' own progress window, with a Cancel button.

use crate::shell::wide;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;
use windows::core::{GUID, PCWSTR};

/// CLSID_ProgressDialog (shlguid.h), which the `windows` crate does not name.
const PROGRESS_DIALOG: GUID = GUID::from_u128(0xf8383852_fcd3_11d1_a6b9_006097df5bd4);

/// Made and used on one thread. Without a window (COM failed) the work goes
/// on and only the picture is missing.
pub struct Progress(Option<IProgressDialog>);

impl Progress {
    pub fn open(title: &str, line: &str) -> Progress {
        // SAFETY: COM is initialised for this thread first; the strings outlive the calls.
        let dialog = unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            CoCreateInstance::<_, IProgressDialog>(&PROGRESS_DIALOG, None, CLSCTX_INPROC_SERVER)
                .and_then(|d| {
                    let (t, l) = (wide(title), wide(line));
                    d.SetTitle(PCWSTR(t.as_ptr()))?;
                    d.SetLine(1, PCWSTR(l.as_ptr()), false, None)?;
                    d.StartProgressDialog(None, None, PROGDLG_NORMAL | PROGDLG_AUTOTIME, None)?;
                    Ok(d)
                })
                .ok()
        };
        Progress(dialog)
    }

    pub fn set(&self, percent: u32) {
        if let Some(d) = &self.0 {
            let l = wide(&format!("{percent}% done"));
            // SAFETY: plain calls on a live dialog; the string outlives them.
            unsafe {
                let _ = d.SetProgress(percent, 100);
                let _ = d.SetLine(2, PCWSTR(l.as_ptr()), false, None);
            }
        }
    }

    pub fn cancelled(&self) -> bool {
        // SAFETY: plain call on a live dialog.
        self.0
            .as_ref()
            .is_some_and(|d| unsafe { d.HasUserCancelled() }.as_bool())
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if let Some(d) = &self.0 {
            // SAFETY: closes the window.
            unsafe {
                let _ = d.StopProgressDialog();
            }
        }
    }
}
