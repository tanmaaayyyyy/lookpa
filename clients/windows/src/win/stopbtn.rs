//! The on-screen Stop button: a small red window under the voice badge,
//! shown while a task runs. It never takes keyboard focus (WS_EX_NOACTIVATE,
//! MA_NOACTIVATE) and is left out of screen capture. It draws only; the click
//! is recognised by the mouse hook (`win::monitor`), which can tell a real
//! click from one another program injected. The hook reads the button's rectangle
//! from [`RECT`] below.

use std::sync::atomic::{AtomicI32, Ordering};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FillRect,
    PAINTSTRUCT, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, GetWindowRect, HWND_TOPMOST, RegisterClassW,
    SM_CXSCREEN, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowDisplayAffinity,
    SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WM_MOUSEACTIVATE, WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::w;

const WIDTH: i32 = 120;
const HEIGHT: i32 = 36;
const TOP: i32 = 58;
const MA_NOACTIVATE: isize = 3;

/// [left, top, right, bottom] in screen pixels while the button shows; zeros
/// (nothing is inside) while it is hidden.
static RECT: [AtomicI32; 4] = [
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
];

pub fn rect() -> [i32; 4] {
    [
        RECT[0].load(Ordering::Relaxed),
        RECT[1].load(Ordering::Relaxed),
        RECT[2].load(Ordering::Relaxed),
        RECT[3].load(Ordering::Relaxed),
    ]
}

fn set_rect(r: [i32; 4]) {
    for (slot, v) in RECT.iter().zip(r) {
        slot.store(v, Ordering::Relaxed);
    }
}

/// Create the button window (hidden). Call on the thread that pumps messages.
pub fn create() -> windows::core::Result<HWND> {
    // SAFETY: plain Win32 calls; the window belongs to the calling thread.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("FreefallStopButton");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let x = (GetSystemMetrics(SM_CXSCREEN) - WIDTH) / 2;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("Freefall stop"),
            WS_POPUP,
            x,
            TOP,
            WIDTH,
            HEIGHT,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        Ok(hwnd)
    }
}

/// Show (on top, without focus) or hide the button.
pub fn show(hwnd: HWND, visible: bool) {
    // SAFETY: calls on this thread's own window.
    unsafe {
        if visible {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r).is_ok() {
                set_rect([r.left, r.top, r.right, r.bottom]);
            }
        } else {
            set_rect([0; 4]);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

pub fn destroy(hwnd: HWND) {
    set_rect([0; 4]);
    // SAFETY: the window was created on this thread.
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: called by Windows on the owning thread for the button window.
    unsafe {
        match msg {
            // A click must not make this window the active one.
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut rect = RECT {
                    left: 0,
                    top: 0,
                    right: WIDTH,
                    bottom: HEIGHT,
                };
                let brush = CreateSolidBrush(COLORREF(0x002B_2BC6)); // 0xC62B2B as BGR: red
                FillRect(dc, &rect, brush);
                let _ = DeleteObject(brush.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0x00FF_FFFF));
                let mut text: Vec<u16> = "Stop".encode_utf16().collect();
                DrawTextW(dc, &mut text, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}
