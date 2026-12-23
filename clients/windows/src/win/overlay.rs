//! The voice badge: a small bar at the top centre of the main screen that
//! says Listening (with a level meter), transcribing or working, and in the
//! open-microphone modes always whether the microphone is on, so the user can see the microphone is on without watching the console.
//!
//! It is click-through, never takes focus, and is excluded from screen
//! capture (WDA_EXCLUDEFROMCAPTURE), so the brain never sees it. It runs
//! on a thread of its own with its own message loop.
//!
//! The badge brings Buddy (`win::buddy`) with it and passes it the states.

use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};

use lookpa_client_core::openmic::{Doing, OpenMicState};
use lookpa_client_core::voice::VoiceState;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DT_CALCRECT, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, EndPaint,
    FillRect, GetDC, InvalidateRect, PAINTSTRUCT, ReleaseDC, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW, GetSystemMetrics,
    HWND_TOPMOST, LWA_ALPHA, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowPos, ShowWindow,
    TranslateMessage, WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_CLOSE, WM_DESTROY, WM_PAINT, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use super::buddy::{self, Buddy};
use crate::buddy::{open_base, voice_base};
use crate::hooks::{self, Pumped};

/// The narrowest bar; longer texts widen it.
const WIDTH: i32 = 460;
/// Widths go in steps, so a moving level meter does not make the bar jump.
const WIDTH_STEP: i32 = 60;
const HEIGHT: i32 = 40;
const TOP: i32 = 12;
/// Posted to the badge window: show what TEXT holds now.
const WM_UPDATE: u32 = WM_APP + 1;

/// The badge window, as an isize (HWND is not Send); 0 until it exists.
static HWND_RAW: AtomicIsize = AtomicIsize::new(0);
/// What the brain understood for the current task, shown while it works.
static HEARD: OnceLock<Mutex<String>> = OnceLock::new();

fn heard() -> &'static Mutex<String> {
    HEARD.get_or_init(|| Mutex::new(String::new()))
}

/// What the badge shows: text and fill colour; None hides it.
static TEXT: OnceLock<Mutex<Option<(String, COLORREF)>>> = OnceLock::new();

fn text() -> &'static Mutex<Option<(String, COLORREF)>> {
    TEXT.get_or_init(|| Mutex::new(None))
}

/// A Windows colour from 0xRRGGBB.
const fn rgb(hex: u32) -> COLORREF {
    COLORREF(((hex & 0xFF) << 16) | (hex & 0xFF00) | ((hex >> 16) & 0xFF))
}

fn colour(state: VoiceState) -> COLORREF {
    match state {
        VoiceState::Listening { .. } => rgb(0xC62828),
        VoiceState::Transcribing => rgb(0xB26A00),
        VoiceState::Working | VoiceState::Idle => rgb(0x1E4D8C),
    }
}

/// The badge for one run; it goes away when dropped.
pub struct Badge {
    key_name: String,
    /// "LIVE, MIC ON" in the open-microphone modes: questions keep saying it.
    open: RefCell<String>,
    _buddy: Buddy,
}

impl Badge {
    /// Start the badge thread. A badge that cannot be made is no error:
    /// the console still says everything.
    pub fn start(key_name: &str) -> Badge {
        let _ = std::thread::Builder::new().name("lookpa-badge".into()).spawn(|| {
            // SAFETY: the window is created, pumped and destroyed on this thread.
            if let Err(e) = unsafe { run() } {
                eprintln!("voice badge unavailable: {e}");
            }
        });
        Badge {
            key_name: key_name.to_string(),
            open: RefCell::default(),
            _buddy: Buddy::start(),
        }
    }

    /// Remember what was understood: the working state says it.
    pub fn heard(&self, title: &str) {
        if let Ok(mut h) = heard().lock() {
            *h = title.chars().take(60).collect();
        }
    }

    pub fn show(&self, state: VoiceState) {
        buddy::set_base(voice_base(state));
        let mut next = state.label(&self.key_name).map(|t| (t, colour(state)));
        if state == VoiceState::Working
            && let Ok(h) = heard().lock()
            && !h.is_empty()
        {
            next = Some((format!("Heard: \"{}\"  working...", *h), colour(state)));
        }
        if let Ok(mut slot) = text().lock() {
            *slot = next;
        }
        post(WM_UPDATE);
    }

    /// The open-microphone modes: red while Live streams, dark green while the
    /// microphone is open, grey when it is off.
    pub fn show_open(&self, state: &OpenMicState, mute_key: &str) {
        buddy::set_base(open_base(state));
        let fill = match (&state.live, state.mic_open()) {
            (Some(_), _) => rgb(0xB71C1C),
            (None, true) if state.doing == Doing::Working => rgb(0x1E4D8C),
            (None, true) => rgb(0x1B5E20),
            (None, false) => rgb(0x424242),
        };
        let live = if state.live.is_some() { "LIVE, " } else { "" };
        let mic = if state.mic_open() { "MIC ON" } else { "MIC OFF" };
        *self.open.borrow_mut() = format!("{live}{mic}   ");
        if let Ok(mut slot) = text().lock() {
            *slot = Some((state.label(mute_key), fill));
        }
        post(WM_UPDATE);
    }

    /// A question for the user (a confirmation), in purple until the next state.
    pub fn ask(&self, label: &str) {
        if let Ok(mut slot) = text().lock() {
            *slot = Some((format!("{}{label}", self.open.borrow()), rgb(0x6A1B9A)));
        }
        post(WM_UPDATE);
    }
}

impl Drop for Badge {
    fn drop(&mut self) {
        if let Ok(mut slot) = text().lock() {
            *slot = None;
        }
        post(WM_CLOSE);
    }
}

fn post(msg: u32) {
    let raw = HWND_RAW.load(Ordering::Acquire);
    if raw != 0 {
        // SAFETY: posting to our own window; a destroyed one fails harmlessly.
        let _ = unsafe { PostMessageW(Some(HWND(raw as *mut _)), msg, WPARAM(0), LPARAM(0)) };
    }
}

unsafe fn run() -> windows::core::Result<()> {
    // SAFETY (whole body): plain Win32 calls on this thread's own window.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("LookPaVoiceBadge");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let x = (GetSystemMetrics(SM_CXSCREEN) - WIDTH) / 2;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            class,
            w!("LookPa voice"),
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
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 235, LWA_ALPHA)?;
        // Older Windows without the flag: the badge still shows, and in
        // Private mode it is outside the shared windows anyway.
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        HWND_RAW.store(hwnd.0 as isize, Ordering::Release);
        // A state set before the window existed.
        let _ = PostMessageW(Some(hwnd), WM_UPDATE, WPARAM(0), LPARAM(0));
        let mut msg = MSG::default();
        while hooks::pumped(GetMessageW(&mut msg, None, 0, 0).0) == Pumped::Message {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        HWND_RAW.store(0, Ordering::Release);
    }
    Ok(())
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: called by Windows on the badge thread for the badge window.
    unsafe {
        match msg {
            WM_UPDATE => {
                let shown = text().lock().ok().and_then(|t| t.clone());
                if let Some((label, _)) = shown {
                    let screen = GetSystemMetrics(SM_CXSCREEN);
                    let width = bar_width(text_width(hwnd, &label), screen);
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        (screen - width) / 2,
                        TOP,
                        width,
                        HEIGHT,
                        SWP_NOACTIVATE,
                    );
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    let _ = InvalidateRect(Some(hwnd), None, true);
                } else {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                LRESULT(0)
            }
            WM_PAINT => {
                paint(hwnd);
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// The bar's width for a text this wide, in steps and never past the screen.
fn bar_width(text: i32, screen: i32) -> i32 {
    let steps = ((text + 32 - WIDTH).max(0) + WIDTH_STEP - 1) / WIDTH_STEP;
    (WIDTH + steps * WIDTH_STEP).min(screen)
}

unsafe fn text_width(hwnd: HWND, label: &str) -> i32 {
    let mut rect = RECT::default();
    let mut wide: Vec<u16> = label.encode_utf16().collect();
    // SAFETY: the DC is released after measuring on the badge thread.
    unsafe {
        let dc = GetDC(Some(hwnd));
        DrawTextW(dc, &mut wide, &mut rect, DT_CALCRECT | DT_SINGLELINE);
        ReleaseDC(Some(hwnd), dc);
    }
    rect.right - rect.left
}

unsafe fn paint(hwnd: HWND) {
    let Some((label, fill)) = text().lock().ok().and_then(|t| t.clone()) else {
        return;
    };
    // SAFETY: BeginPaint/EndPaint pair on the window being painted; the
    // brush is deleted after use.
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let mut rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut rect);
        let brush = CreateSolidBrush(fill);
        FillRect(dc, &rect, brush);
        let _ = DeleteObject(brush.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, rgb(0xFFFFFF));
        let mut wide: Vec<u16> = label.encode_utf16().collect();
        DrawTextW(dc, &mut wide, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        let _ = EndPaint(hwnd, &ps);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_grows_in_steps_and_stays_on_the_screen() {
        assert_eq!(bar_width(100, 1920), WIDTH);
        assert_eq!(bar_width(WIDTH - 32, 1920), WIDTH);
        assert_eq!(bar_width(WIDTH, 1920), WIDTH + WIDTH_STEP);
        assert_eq!(bar_width(5000, 1280), 1280);
    }
}
