//! Buddy's window: a click-through, never-focused picture that follows the
//! pointer, on a thread of its own. What it shows is [`crate::buddy`].
//!
//! It is left out of screen capture like the text badge, so the brain never
//! sees it. With [`IN_RECORDINGS_ENV`] it is visible to screen recorders, and
//! then [`hide_for_capture`] takes it off the screen for each of our own
//! captures.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmFlush, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromPoint, ReleaseDC, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, HWND_TOPMOST,
    IsWindowVisible, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SetTimer, SetWindowDisplayAffinity, SetWindowPos, ShowWindow, TranslateMessage, ULW_ALPHA,
    UpdateLayeredWindow, WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_CLOSE, WM_DESTROY, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, w};

use crate::buddy::{self, Base, IN_RECORDINGS_ENV, Look, Mood};
use crate::hooks::{self, Pumped};
use crate::raster::Canvas;
use crate::win::ink::GdiFonts;

const TICK_MS: u32 = 16;
const TIMER_ID: usize = 1;
/// Pictures a second while it moves on its own.
const FPS: f64 = 30.0;
const WM_HIDE_FOR_CAPTURE: u32 = WM_APP + 20;
const WM_BACK: u32 = WM_APP + 21;
const HIDE_WAIT: Duration = Duration::from_secs(1);

/// The window, as an isize (HWND is not Send); 0 when there is none.
static HWND_RAW: AtomicIsize = AtomicIsize::new(0);
/// A screen capture would include the window: in recordings, or a Windows
/// that refused to leave it out.
static CAPTURABLE: AtomicBool = AtomicBool::new(false);
static MOOD: OnceLock<Mutex<Mood>> = OnceLock::new();
static CLOCK: OnceLock<Instant> = OnceLock::new();

fn now() -> f64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_secs_f64()
}

fn mood() -> &'static Mutex<Mood> {
    MOOD.get_or_init(Mutex::default)
}

pub fn set_base(base: Base) {
    if let Ok(mut m) = mood().lock() {
        m.set_base(base, now());
    }
}

/// A console line of the client (task endings and brain errors).
pub fn note(line: &str) {
    if let Ok(mut m) = mood().lock() {
        m.note(line, now());
    }
}

/// Buddy for one run; it goes away when dropped.
pub struct Buddy;

impl Buddy {
    /// Start its thread and wait until the window exists, so that no capture
    /// can run before [`hide_for_capture`] knows about it. A Buddy that cannot
    /// be made is no error.
    pub fn start() -> Buddy {
        if let Ok(mut m) = mood().lock() {
            *m = Mood::default();
        }
        let record = buddy::in_recordings(std::env::var_os(IN_RECORDINGS_ENV).as_deref());
        let (ready, wait) = channel::<()>();
        let spawned = std::thread::Builder::new().name("lookpa-buddy".into()).spawn(move || {
            // SAFETY: the window is created, pumped and destroyed on this thread.
            if let Err(e) = unsafe { run(record, &ready) } {
                eprintln!("buddy unavailable: {e}");
            }
        });
        if spawned.is_ok() {
            // An error here means the thread ended without a window.
            let _ = wait.recv_timeout(Duration::from_secs(5));
        }
        Buddy
    }
}

impl Drop for Buddy {
    fn drop(&mut self) {
        if let Some(hwnd) = window() {
            // SAFETY: posting to our own window; a destroyed one fails harmlessly.
            let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }
}

fn window() -> Option<HWND> {
    let raw = HWND_RAW.load(Ordering::Acquire);
    (raw != 0).then_some(HWND(raw as *mut _))
}

/// Would a capture of the screen include Buddy as things are?
pub fn capturable() -> bool {
    window().is_some() && CAPTURABLE.load(Ordering::Acquire)
}

/// Where the window is, `[left, top, right, bottom]`, for the live check.
#[cfg(test)]
pub fn rect() -> Option<[i32; 4]> {
    let mut r = windows::Win32::Foundation::RECT::default();
    // SAFETY: a valid out-parameter for our own window.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(window()?, &mut r) }.ok()?;
    Some([r.left, r.top, r.right, r.bottom])
}

/// Buddy is off the screen while this lives.
pub struct Hidden(HWND);

impl Drop for Hidden {
    fn drop(&mut self) {
        // SAFETY: posting to our own window.
        let _ = unsafe { PostMessageW(Some(self.0), WM_BACK, WPARAM(0), LPARAM(0)) };
    }
}

/// Call before reading the screen. None: a capture cannot see Buddy anyway.
/// Some: it is hidden and the screen has been composed without it; the caller
/// must use a frame taken from now on. An error means no capture.
pub fn hide_for_capture() -> Result<Option<Hidden>, String> {
    let Some(hwnd) = window().filter(|_| capturable()) else {
        return Ok(None);
    };
    const FAILED: &str = "capture: Buddy could not be hidden, so nothing was captured";
    // Posted, not sent: a sent message can arrive in the middle of a redraw,
    // which would then show the window again. A posted one waits its turn.
    let (ack, gone) = channel::<()>();
    let ack = Box::into_raw(Box::new(ack));
    // SAFETY: the box is taken back by the window's thread, or here if the
    // message was never posted.
    unsafe {
        if let Err(e) = PostMessageW(Some(hwnd), WM_HIDE_FOR_CAPTURE, WPARAM(0), LPARAM(ack as isize)) {
            drop(Box::from_raw(ack));
            return Err(format!("{FAILED}: {e}"));
        }
    }
    // Posted messages keep their order, so this also undoes a late hide.
    let hidden = Hidden(hwnd);
    if gone.recv_timeout(HIDE_WAIT).is_err() {
        return Err(FAILED.into());
    }
    // SAFETY: a query on our own window, then waits for the compositor.
    unsafe {
        if IsWindowVisible(hwnd).as_bool() {
            return Err(FAILED.into());
        }
        // Twice: the first may return for a frame already on its way.
        for _ in 0..2 {
            DwmFlush().map_err(|e| format!("{FAILED}: {e}"))?;
        }
    }
    Ok(Some(hidden))
}

struct Bubble {
    said: buddy::Trouble,
    dpi: u32,
    right: Canvas,
    left: Canvas,
}

struct State {
    bubble: Option<Bubble>,
    hidden_for_capture: bool,
    shown: bool,
    /// What is on screen: look, animation step, scale, bubble side.
    drawn: Option<(Look, i64, u32, Option<bool>)>,
    at: (i32, i32),
    ticks: u32,
}

thread_local! {
    static STATE: RefCell<State> = const {
        RefCell::new(State {
            bubble: None,
            hidden_for_capture: false,
            shown: false,
            drawn: None,
            at: (0, 0),
            ticks: 0,
        })
    };
}

unsafe fn run(record: bool, ready: &std::sync::mpsc::Sender<()>) -> windows::core::Result<()> {
    // SAFETY (whole body): plain Win32 calls on this thread's own window.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("LookPaBuddy");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            class,
            w!("LookPa Buddy"),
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
        // No fade when it hides: a capture follows at once.
        let off = BOOL(1);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            (&raw const off).cast(),
            size_of::<BOOL>() as u32,
        );
        let excluded = !record && SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok();
        CAPTURABLE.store(!excluded, Ordering::Release);
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.hidden_for_capture = false;
            s.shown = false;
            s.drawn = None;
        });
        HWND_RAW.store(hwnd.0 as isize, Ordering::Release);
        SetTimer(Some(hwnd), TIMER_ID, TICK_MS, None);
        let _ = ready.send(());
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
    // SAFETY: called by Windows on Buddy's thread for Buddy's window.
    unsafe {
        match msg {
            WM_TIMER => {
                STATE.with(|s| tick(hwnd, &mut s.borrow_mut()));
                LRESULT(0)
            }
            WM_HIDE_FOR_CAPTURE => {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.hidden_for_capture = true;
                    s.shown = false;
                });
                let _ = ShowWindow(hwnd, SW_HIDE);
                // SAFETY: the box `hide_for_capture` posted, taken back once.
                let _ = Box::from_raw(lparam.0 as *mut Sender<()>).send(());
                LRESULT(0)
            }
            WM_BACK => {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.hidden_for_capture = false;
                    tick(hwnd, &mut s);
                });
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

/// Follow the pointer and redraw when the picture changed.
fn tick(hwnd: HWND, s: &mut State) {
    if s.hidden_for_capture {
        return;
    }
    let clock = now();
    let Ok(((look, t), said)) = mood().lock().map(|m| (m.look(clock), m.bubble(clock))) else {
        return;
    };
    // SAFETY: plain Win32 calls with valid out-parameters, on this thread's window.
    unsafe {
        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor).is_err() {
            return; // the desktop is locked: stay put
        }
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return;
        }
        let (mut dpi, mut dpi_y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        let k = f64::from(dpi) / 96.0;
        let size = ((buddy::GRID_W * k).round() as i32, (buddy::GRID_H * k).round() as i32);
        let r = info.rcMonitor;
        let at = buddy::place((cursor.x, cursor.y), size, [r.left, r.top, r.right, r.bottom], k);
        // The bubble's text is drawn once, not on every tick.
        if said.map(|said| (said, dpi)) != s.bubble.as_ref().map(|b| (b.said, b.dpi)) {
            s.bubble = said.map(|said| Bubble {
                said,
                dpi,
                right: buddy::draw_bubble(said, &GdiFonts, k, false),
                left: buddy::draw_bubble(said, &GdiFonts, k, true),
            });
        }
        let mut at = at;
        let bubble = s.bubble.as_ref().map(|b| {
            let w = b.right.w as i32;
            let on_left = buddy::bubble_on_left(at.0, cursor.x, size.0, w, [r.left, r.top, r.right, r.bottom]);
            if on_left {
                at.0 -= w;
                (&b.left, true)
            } else {
                (&b.right, false)
            }
        });
        let key = (look, (clock * FPS) as i64, dpi, bubble.as_ref().map(|b| b.1));
        if s.drawn != Some(key) {
            let picture = buddy::draw(look, t, clock, k);
            let picture = match &bubble {
                Some((bubble, on_left)) => buddy::beside(&picture, bubble, *on_left),
                None => picture,
            };
            present(hwnd, &picture, at);
            s.drawn = Some(key);
        } else if at != s.at {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), at.0, at.1, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
        }
        s.at = at;
        s.ticks = s.ticks.wrapping_add(1);
        if !s.shown {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            s.shown = true;
        }
        // Stay above windows that became topmost since.
        if s.ticks % 60 == 0 {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

pub(super) unsafe fn present(hwnd: HWND, canvas: &Canvas, at: (i32, i32)) {
    // SAFETY: a DIB section is made, filled, shown with UpdateLayeredWindow and deleted.
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: canvas.w as i32,
                biHeight: -(canvas.h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        if let Ok(bmp) = CreateDIBSection(Some(mem), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            && !bits.is_null()
        {
            std::ptr::copy_nonoverlapping(canvas.px.as_ptr(), bits as *mut u32, canvas.px.len());
            let old = SelectObject(mem, bmp.into());
            let pos = POINT { x: at.0, y: at.1 };
            let size = SIZE {
                cx: canvas.w as i32,
                cy: canvas.h as i32,
            };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                Some(screen),
                Some(&pos),
                Some(&size),
                Some(mem),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
        }
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
    }
}
