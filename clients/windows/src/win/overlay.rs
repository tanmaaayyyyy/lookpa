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
use std::time::Instant;

use lookpa_client_core::openmic::OpenMicState;
use lookpa_client_core::voice::VoiceState;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetSystemMetrics, HWND_TOPMOST,
    KillTimer, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetTimer, SetWindowDisplayAffinity, SetWindowPos, ShowWindow,
    TranslateMessage, WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_CLOSE, WM_DESTROY, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use super::buddy::{self, Buddy};
use super::ink::GdiFonts;
use crate::bar::{self, Bar, Chip};
use crate::buddy::{open_base, voice_base};
use crate::hooks::{self, Pumped};

const TOP: f64 = 12.0;
/// Posted to the badge window: show what BAR holds now.
const WM_UPDATE: u32 = WM_APP + 1;
const TIMER_ID: usize = 1;
/// Between redraws while something in the bar moves.
const TICK_MS: u32 = 33;

/// The badge window, as an isize (HWND is not Send); 0 until it exists.
static HWND_RAW: AtomicIsize = AtomicIsize::new(0);
/// What the brain understood for the current task, shown while it works.
static HEARD: OnceLock<Mutex<String>> = OnceLock::new();

fn heard() -> &'static Mutex<String> {
    HEARD.get_or_init(|| Mutex::new(String::new()))
}

/// What the bar shows; None hides it.
static BAR: OnceLock<Mutex<Option<Bar>>> = OnceLock::new();

fn current() -> &'static Mutex<Option<Bar>> {
    BAR.get_or_init(|| Mutex::new(None))
}

fn set(next: Option<Bar>) {
    if let Ok(mut slot) = current().lock() {
        *slot = next;
    }
    post(WM_UPDATE);
}

/// The badge for one run; it goes away when dropped.
pub struct Badge {
    key_name: String,
    /// The microphone badge of the open-microphone modes: questions keep it.
    open: RefCell<Option<Chip>>,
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
        let heard = heard().lock().map(|h| h.clone()).unwrap_or_default();
        set(bar::voice_bar(state, &self.key_name, &heard));
    }

    /// The open-microphone modes: the bar always says whether the mic is on.
    pub fn show_open(&self, state: &OpenMicState, mute_key: &str) {
        buddy::set_base(open_base(state));
        let next = bar::open_bar(state, mute_key);
        *self.open.borrow_mut() = next.chips.first().copied();
        set(Some(next));
    }

    /// A question for the user (a confirmation), until the next state.
    pub fn ask(&self, label: &str) {
        set(Some(bar::ask_bar(*self.open.borrow(), label)));
    }
}

impl Drop for Badge {
    fn drop(&mut self) {
        if let Ok(mut slot) = current().lock() {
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
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            class,
            w!("LookPa voice"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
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
                if show(hwnd) {
                    SetTimer(Some(hwnd), TIMER_ID, TICK_MS, None);
                } else {
                    let _ = KillTimer(Some(hwnd), TIMER_ID);
                }
                LRESULT(0)
            }
            WM_TIMER => {
                show(hwnd);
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

/// Draw what BAR holds, at the top centre of the main screen, or hide the
/// window. True when it moves on its own.
fn show(hwnd: HWND) -> bool {
    static CLOCK: OnceLock<Instant> = OnceLock::new();
    let shown = current().lock().ok().and_then(|b| b.clone());
    // SAFETY: plain Win32 calls on the badge thread for the badge window.
    unsafe {
        let Some(shown) = shown else {
            let _ = ShowWindow(hwnd, SW_HIDE);
            return false;
        };
        let k = f64::from(GetDpiForSystem().max(96)) / 96.0;
        let screen = GetSystemMetrics(SM_CXSCREEN);
        let time = CLOCK.get_or_init(Instant::now).elapsed().as_secs_f64();
        let picture = bar::draw(&shown, time, &GdiFonts, k, f64::from(screen) - 24.0 * k);
        let at = ((screen - picture.w as i32) / 2, (TOP * k).round() as i32);
        buddy::present(hwnd, &picture, at);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        shown.animated()
    }
}

/// Where the bar is, `[left, top, right, bottom]`, for the live check.
#[cfg(test)]
pub fn rect() -> Option<[i32; 4]> {
    let raw = HWND_RAW.load(Ordering::Acquire);
    let mut r = windows::Win32::Foundation::RECT::default();
    // SAFETY: a valid out-parameter for our own window.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(HWND(raw as *mut _), &mut r) }.ok()?;
    Some([r.left, r.top, r.right, r.bottom])
}
