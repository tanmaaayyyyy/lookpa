//! Borrows the clipboard for one paste and puts back what was there.

use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardFormatNameW,
    GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::core::{HSTRING, PCWSTR};

use crate::paste::{Keep, keep};

const CF_UNICODETEXT: u32 = 13;
/// More than this is not copied: the text is typed instead.
const MAX_KEPT_BYTES: usize = 128 * 1024 * 1024;

/// The clipboard, open until dropped.
struct Open;

impl Open {
    /// Another app may hold it for a moment.
    fn new() -> Option<Open> {
        for _ in 0..20 {
            // SAFETY: no window is needed; closed in Drop.
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Some(Open);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: this thread opened it.
        let _ = unsafe { CloseClipboard() };
    }
}

type Saved = Vec<(u32, Vec<u8>)>;

fn name_of(format: u32) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: a valid out buffer; Windows' own formats have no name (0).
    let n = unsafe { GetClipboardFormatNameW(format, &mut buf) };
    String::from_utf16_lossy(&buf[..usize::try_from(n).unwrap_or(0)])
}

fn read(_open: &Open, format: u32) -> Option<Vec<u8>> {
    // SAFETY: the clipboard is open, and `keep` lets through only formats held
    // in global memory; it is copied before the clipboard closes.
    unsafe {
        let mem = HGLOBAL(GetClipboardData(format).ok()?.0);
        let size = GlobalSize(mem);
        let from = GlobalLock(mem) as *const u8;
        if from.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(from, size).to_vec();
        let _ = GlobalUnlock(mem);
        Some(bytes)
    }
}

fn write(_open: &Open, format: u32, bytes: &[u8]) -> bool {
    // SAFETY: a fresh block of at least `bytes.len()`; Windows owns it once
    // SetClipboardData succeeds, else it is freed here.
    unsafe {
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) else {
            return false;
        };
        let to = GlobalLock(mem) as *mut u8;
        if to.is_null() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len());
        let _ = GlobalUnlock(mem);
        if SetClipboardData(format, Some(HANDLE(mem.0))).is_err() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        true
    }
}

/// Everything on the clipboard; None when it cannot all be put back.
fn save(open: &Open) -> Option<Saved> {
    let (mut saved, mut total, mut format) = (Saved::new(), 0, 0);
    loop {
        // SAFETY: the clipboard is open; 0 starts and ends the list.
        format = unsafe { EnumClipboardFormats(format) };
        if format == 0 {
            return Some(saved);
        }
        match keep(format, &name_of(format)) {
            Keep::Skip => {}
            Keep::Refuse => return None,
            Keep::Bytes => {
                let bytes = read(open, format)?;
                total += bytes.len();
                if total > MAX_KEPT_BYTES {
                    return None;
                }
                saved.push((format, bytes));
            }
        }
    }
}

fn put(open: &Open, formats: &[(u32, Vec<u8>)]) -> bool {
    // SAFETY: the clipboard is open.
    if unsafe { EmptyClipboard() }.is_err() {
        return false;
    }
    formats.iter().filter(|(f, b)| !write(open, *f, b)).count() == 0
}

/// `text`, marked so clipboard history, cloud sync and managers skip it.
fn formats_for(text: &str) -> Saved {
    let bytes = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let mut out = vec![(CF_UNICODETEXT, bytes)];
    for name in [
        "ExcludeClipboardContentFromMonitorProcessing",
        "CanIncludeInClipboardHistory",
        "CanUploadToCloudClipboard",
    ] {
        let name = HSTRING::from(name);
        // SAFETY: a NUL-terminated name that outlives the call.
        let format = unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) };
        if format != 0 {
            out.push((format, 0u32.to_le_bytes().to_vec()));
        }
    }
    out
}

/// The clipboard with LookPa's text on it; dropping it puts the old content
/// back, unless someone copied something else meanwhile.
pub struct Borrowed {
    saved: Saved,
    sequence: u32,
}

/// None, with the clipboard as it was, when it is busy or holds something
/// that could not be put back (files).
pub fn borrow(text: &str) -> Option<Borrowed> {
    let open = Open::new()?;
    let saved = save(&open)?;
    if !put(&open, &formats_for(text)) {
        put(&open, &saved);
        return None;
    }
    drop(open);
    // SAFETY: a plain read.
    let sequence = unsafe { GetClipboardSequenceNumber() };
    Some(Borrowed { saved, sequence })
}

impl Drop for Borrowed {
    fn drop(&mut self) {
        let Some(open) = Open::new() else {
            eprintln!("warning: another app holds the clipboard, so what you had copied was not put back");
            return;
        };
        // SAFETY: a plain read.
        if unsafe { GetClipboardSequenceNumber() } == self.sequence && !put(&open, &self.saved) {
            eprintln!("warning: what you had copied could not be put back on the clipboard");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uses the real clipboard for a moment and leaves it as it was.
    #[test]
    #[ignore = "uses this PC's clipboard"]
    fn the_clipboard_is_borrowed_and_put_back() {
        let before = save(&Open::new().unwrap()).expect("files are copied: copy some text first");
        let text = |s: &Saved| s.iter().find(|(f, _)| *f == CF_UNICODETEXT).map(|(_, b)| b.clone());
        {
            let _borrowed = borrow("LookPa\r\ntest").expect("borrowed");
            let now = save(&Open::new().unwrap()).unwrap();
            let bytes = text(&now).expect("text is on the clipboard");
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            assert!(String::from_utf16_lossy(&units).starts_with("LookPa\r\ntest\0"));
        }
        let after = save(&Open::new().unwrap()).unwrap();
        let kinds = |s: &Saved| s.iter().map(|(f, b)| (*f, b.len())).collect::<Vec<_>>();
        assert_eq!(kinds(&after), kinds(&before), "every format is back");
        assert!(after == before, "with the same content");
    }
}
