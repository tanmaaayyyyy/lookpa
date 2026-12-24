//! The drawing overlay: one transparent, click-through, topmost window per
//! monitor, drawn with per-pixel alpha, never active, left out of screen
//! capture (the brain does not see its own marks: no `draw.visible`).
//!
//! It runs on a thread of its own with its own message loop. The scene (what
//! is shown, expiry, limits) is `lookpa_client_core::scene::Scene`; the
//! software rasteriser is [`crate::raster`]; this file only owns the windows,
//! the timer and GDI text. The process is per-monitor DPI aware, so monitor
//! rectangles and drawing coordinates are the same physical pixels.

use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use lookpa_client_core::draw::{Op, Overlay, Rect};
use lookpa_client_core::scene::{Scene, monitors_of};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS,
    DT_CALCRECT, DT_NOPREFIX, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, EnumDisplayMonitors, FF_DONTCARE, GetDC,
    GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, OUT_DEFAULT_PRECIS, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE, HWND_TOPMOST, MSG,
    PostMessageW, PostQuitMessage, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SetTimer, SetWindowDisplayAffinity, SetWindowPos, ShowWindow, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow,
    WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_CLOSE, WM_DESTROY, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use crate::hooks::{self, Pumped};
use crate::raster::{Canvas, Fonts, Mask, render};

const WM_REFRESH: u32 = WM_APP + 10;
const TICK_MS: u32 = 50;
const TIMER_ID: usize = 1;

/// What the overlay thread and its handle share.
struct Shared {
    scene: Mutex<Scene>,
    /// The control window (as an isize: HWND is not Send).
    ctrl: AtomicIsize,
    start: Instant,
    /// Keep the last canvas of each monitor for a live check (see [`Ink::snapshot`]).
    keep: bool,
    snaps: Mutex<Vec<Snapshot>>,
}

/// The last picture drawn on one monitor.
#[derive(Clone)]
pub struct Snapshot {
    /// The monitor's rectangle in global pixels.
    pub monitor: Rect,
    pub w: usize,
    pub h: usize,
    /// Premultiplied 0xAARRGGBB, `w * h`.
    pub px: Vec<u32>,
}

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

/// The last picture of the monitor at `index` (needs [`Ink::start_with_snapshots`]).
/// A free function because the session owns the [`Ink`] once it is given over.
pub fn snapshot(index: usize) -> Option<Snapshot> {
    shared()?.snaps.lock().ok()?.get(index).cloned()
}

fn shared() -> Option<&'static Arc<Shared>> {
    SHARED.get()
}

struct MonitorWindow {
    rect: Rect,
    dpi: u32,
    hwnd: HWND,
    shown: bool,
}

struct State {
    windows: Vec<MonitorWindow>,
    dirty: bool,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// The overlay for one run; the windows go away when it is dropped.
pub struct Ink {
    shared: Arc<Shared>,
}

impl Ink {
    /// Start the overlay thread. An error (no window can be made, no monitor)
    /// means the client must not advertise `draw`.
    pub fn start() -> Result<Ink, String> {
        Self::start_with(false)
    }

    /// [`Ink::start`] that keeps each monitor's last picture for [`Ink::snapshot`].
    pub fn start_with_snapshots() -> Result<Ink, String> {
        Self::start_with(true)
    }

    fn start_with(keep: bool) -> Result<Ink, String> {
        let shared = Arc::new(Shared {
            scene: Mutex::new(Scene::default()),
            ctrl: AtomicIsize::new(0),
            start: Instant::now(),
            keep,
            snaps: Mutex::new(Vec::new()),
        });
        SHARED
            .set(shared.clone())
            .map_err(|_| "overlay: one per process".to_string())?;
        let (tx, rx) = channel::<Result<(), String>>();
        std::thread::Builder::new()
            .name("lookpa-ink".into())
            .spawn(move || {
                // SAFETY: every window is created, pumped and destroyed on this thread.
                let r = unsafe { run(&tx) };
                if let Err(e) = r {
                    let _ = tx.send(Err(format!("overlay: {e}")));
                }
            })
            .map_err(|e| format!("overlay: {e}"))?;
        rx.recv_timeout(Duration::from_secs(5))
            .map_err(|_| "overlay: the window thread did not start".to_string())??;
        Ok(Ink { shared })
    }

    pub fn monitors(&self) -> Vec<Rect> {
        monitor_rects().into_iter().map(|(r, _)| r).collect()
    }

    fn post(&self) {
        let raw = self.shared.ctrl.load(Ordering::Acquire);
        if raw != 0 {
            // SAFETY: posting to our own window; a destroyed one fails harmlessly.
            let _ = unsafe { PostMessageW(Some(HWND(raw as *mut _)), WM_REFRESH, WPARAM(0), LPARAM(0)) };
        }
    }
}

impl Overlay for Ink {
    fn apply(&mut self, op: Op) -> Result<(), String> {
        let now = self.shared.start.elapsed().as_secs_f64();
        let changed = self
            .shared
            .scene
            .lock()
            .map_err(|_| "overlay: poisoned".to_string())?
            .apply(op, now)?;
        if changed {
            self.post();
        }
        Ok(())
    }

    /// Windows has no on-screen Stop button: Esc twice or the tray stops.
    fn set_busy(&mut self, _busy: bool) {}
}

impl Drop for Ink {
    fn drop(&mut self) {
        let raw = self.shared.ctrl.load(Ordering::Acquire);
        if raw != 0 {
            // SAFETY: as in `post`.
            let _ = unsafe { PostMessageW(Some(HWND(raw as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }
}

// ------------------------------------------------------------------ thread

unsafe extern "system" fn collect(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> windows::core::BOOL {
    // SAFETY: `data` is the Vec passed by `monitor_rects`, alive for the call.
    let out = unsafe { &mut *(data.0 as *mut Vec<(Rect, u32)>) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain Win32 calls with valid out-parameters.
    unsafe {
        if GetMonitorInfoW(h, &mut info).as_bool() {
            let r = info.rcMonitor;
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            out.push((
                Rect::new(
                    r.left as f64,
                    r.top as f64,
                    (r.right - r.left) as f64,
                    (r.bottom - r.top) as f64,
                ),
                dx,
            ));
        }
    }
    true.into()
}

/// Every monitor's rectangle in global (physical) pixels and its DPI.
fn monitor_rects() -> Vec<(Rect, u32)> {
    let mut out: Vec<(Rect, u32)> = Vec::new();
    // SAFETY: the callback only writes to `out`, which outlives the call.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

unsafe fn run(ready: &std::sync::mpsc::Sender<Result<(), String>>) -> windows::core::Result<()> {
    let Some(sh) = shared() else {
        return Ok(());
    };
    // SAFETY (whole body): plain Win32 calls on this thread's own windows.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let ctrl_class = w!("LookPaInkControl");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(ctrl_proc),
            hInstance: instance.into(),
            lpszClassName: ctrl_class,
            ..Default::default()
        });
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(ink_proc),
            hInstance: instance.into(),
            lpszClassName: w!("LookPaInk"),
            ..Default::default()
        });
        let ctrl = CreateWindowExW(
            Default::default(),
            ctrl_class,
            w!("LookPa ink"),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )?;
        let monitors = monitor_rects();
        if monitors.is_empty() {
            return Err(windows::core::Error::new(
                windows::core::HRESULT(-1),
                "no monitor found",
            ));
        }
        let windows = make_windows(&monitors)?;
        STATE.with(|s| *s.borrow_mut() = Some(State { windows, dirty: true }));
        SetTimer(Some(ctrl), TIMER_ID, TICK_MS, None);
        sh.ctrl.store(ctrl.0 as isize, Ordering::Release);
        let _ = ready.send(Ok(()));
        let mut msg = MSG::default();
        while hooks::pumped(GetMessageW(&mut msg, None, 0, 0).0) == Pumped::Message {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        sh.ctrl.store(0, Ordering::Release);
        STATE.with(|s| {
            if let Some(st) = s.borrow_mut().take() {
                for w in st.windows {
                    let _ = DestroyWindow(w.hwnd);
                }
            }
        });
    }
    Ok(())
}

unsafe fn make_windows(monitors: &[(Rect, u32)]) -> windows::core::Result<Vec<MonitorWindow>> {
    // SAFETY: plain Win32 calls; each window belongs to this thread.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        monitors
            .iter()
            .map(|(r, dpi)| {
                let hwnd = CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                    w!("LookPaInk"),
                    w!("LookPa drawings"),
                    WS_POPUP,
                    r.x as i32,
                    r.y as i32,
                    r.w as i32,
                    r.h as i32,
                    None,
                    None,
                    Some(instance.into()),
                    None,
                )?;
                // Older Windows without the flag: the drawings still show.
                let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
                Ok(MonitorWindow {
                    rect: *r,
                    dpi: *dpi,
                    hwnd,
                    shown: false,
                })
            })
            .collect()
    }
}

extern "system" fn ink_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: the default handling for a window that only shows what it was given.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

extern "system" fn ctrl_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: called by Windows on the overlay thread for the control window.
    unsafe {
        match msg {
            WM_REFRESH => {
                STATE.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        st.dirty = true;
                    }
                });
                refresh();
                LRESULT(0)
            }
            WM_TIMER => {
                refresh();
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

/// Bring the windows up to date: expire, follow display changes, redraw what
/// changed (or is fading).
fn refresh() {
    let Some(sh) = shared() else { return };
    let now = sh.start.elapsed().as_secs_f64();
    STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(st) = guard.as_mut() else { return };
        let (expired, fading) = match sh.scene.lock() {
            Ok(mut sc) => (sc.expire(now), sc.fading(now)),
            Err(_) => (false, false),
        };
        // SAFETY: Win32 calls on this thread's own windows.
        unsafe {
            let live = monitor_rects();
            let same = live.len() == st.windows.len()
                && live
                    .iter()
                    .zip(&st.windows)
                    .all(|((r, d), w)| *r == w.rect && *d == w.dpi);
            if !same && !live.is_empty() {
                for w in st.windows.drain(..) {
                    let _ = DestroyWindow(w.hwnd);
                }
                if let Ok(ws) = make_windows(&live) {
                    st.windows = ws;
                }
                st.dirty = true;
            }
            if st.dirty || expired || fading {
                st.dirty = false;
                redraw(sh, st, now);
            }
        }
    });
}

unsafe fn redraw(sh: &Shared, st: &mut State, now: f64) {
    let rects: Vec<Rect> = st.windows.iter().map(|w| w.rect).collect();
    let items: Vec<_> = sh.scene.lock().map(|s| s.items().to_vec()).unwrap_or_default();
    let mut snaps = Vec::new();
    for (i, w) in st.windows.iter_mut().enumerate() {
        let mine: Vec<_> = items
            .iter()
            .filter(|it| monitors_of(&it.drawing, &rects).contains(&i))
            .map(|it| (&it.drawing, it.alpha(now)))
            .collect();
        if mine.is_empty() {
            if w.shown {
                // SAFETY: this thread's own window.
                let _ = unsafe { ShowWindow(w.hwnd, SW_HIDE) };
                w.shown = false;
            }
            snaps.push(Snapshot {
                monitor: w.rect,
                w: 0,
                h: 0,
                px: Vec::new(),
            });
            continue;
        }
        let (cw, ch) = (w.rect.w as usize, w.rect.h as usize);
        let mut canvas = Canvas::new(cw, ch);
        render(&mut canvas, (w.rect.x, w.rect.y), &mine, &GdiFonts, w.dpi as f64 / 96.0);
        // SAFETY: this thread's own window and GDI objects, released below.
        unsafe { present(w, &canvas) };
        w.shown = true;
        if sh.keep {
            snaps.push(Snapshot {
                monitor: w.rect,
                w: cw,
                h: ch,
                px: canvas.px,
            });
        }
    }
    if sh.keep
        && let Ok(mut s) = sh.snaps.lock()
    {
        *s = snaps;
    }
}

unsafe fn present(w: &MonitorWindow, canvas: &Canvas) {
    // SAFETY: a DIB section is made, filled, shown with UpdateLayeredWindow and deleted.
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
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
            let pos = POINT {
                x: w.rect.x as i32,
                y: w.rect.y as i32,
            };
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
                w.hwnd,
                Some(screen),
                Some(&pos),
                Some(&size),
                Some(mem),
                Some(&src),
                Default::default(),
                Some(&blend),
                ULW_ALPHA,
            );
            let _ = SetWindowPos(
                w.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(w.hwnd, SW_SHOWNOACTIVATE);
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
        }
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
    }
}

// ------------------------------------------------------------------ text

/// GDI text: measured and drawn white on black into a DIB, the green channel
/// is the coverage.
pub(crate) struct GdiFonts;

impl GdiFonts {
    unsafe fn font(size: f64, bold: bool) -> windows::Win32::Graphics::Gdi::HFONT {
        // SAFETY: plain GDI call; the caller deletes the font.
        unsafe {
            CreateFontW(
                -(size.round() as i32),
                0,
                0,
                0,
                if bold { 700 } else { 400 },
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                FF_DONTCARE.0 as u32,
                w!("Segoe UI"),
            )
        }
    }

    fn layout(text: &str, size: f64, max_w: f64, bold: bool) -> (i32, i32) {
        // DrawTextW reads the text even at length 0, and an empty Vec points nowhere.
        if text.is_empty() {
            return (0, 0);
        }
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: a throwaway memory DC with one font selected, all released below.
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let font = Self::font(size, bold);
            let old = SelectObject(dc, font.into());
            let mut r = RECT {
                left: 0,
                top: 0,
                right: max_w.max(1.0) as i32,
                bottom: 0,
            };
            DrawTextW(dc, &mut wide, &mut r, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
            (r.right - r.left, r.bottom - r.top)
        }
    }
}

impl Fonts for GdiFonts {
    fn measure(&self, text: &str, size: f64, max_w: f64) -> (f64, f64) {
        let (w, h) = Self::layout(text, size, max_w, true);
        (w as f64, h as f64)
    }

    fn mask(&self, text: &str, size: f64, max_w: f64, bold: bool) -> Mask {
        let (w, h) = Self::layout(text, size, max_w, bold);
        let (w, h) = (w.max(1) as usize + 2, h.max(1) as usize + 2);
        if text.is_empty() {
            return Mask {
                w,
                h,
                a: vec![0u8; w * h],
            };
        }
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut a = vec![0u8; w * h];
        // SAFETY: a DIB section in a memory DC; read back before it is deleted.
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            if let Ok(bmp) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
                && !bits.is_null()
            {
                let old_bmp = SelectObject(dc, bmp.into());
                let font = Self::font(size, bold);
                let old_font = SelectObject(dc, font.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, windows::Win32::Foundation::COLORREF(0x00FF_FFFF));
                let mut r = RECT {
                    left: 1,
                    top: 1,
                    right: w as i32 - 1,
                    bottom: h as i32 - 1,
                };
                DrawTextW(dc, &mut wide, &mut r, DT_WORDBREAK | DT_NOPREFIX);
                let src = std::slice::from_raw_parts(bits as *const u32, w * h);
                for (dst, px) in a.iter_mut().zip(src) {
                    *dst = ((px >> 8) & 0xFF) as u8;
                }
                SelectObject(dc, old_font);
                let _ = DeleteObject(font.into());
                SelectObject(dc, old_bmp);
                let _ = DeleteObject(bmp.into());
            }
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
        }
        Mask { w, h, a }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DrawTextW reads the text even when its length is 0, and an empty Vec
    /// points nowhere: turning the microphone off in the middle of a sentence
    /// crashed the client (user32.dll, 0xC0000005).
    #[test]
    fn empty_text_measures_and_draws_as_nothing() {
        for text in ["", "a", " "] {
            let (w, h) = GdiFonts.measure(text, 14.0, 300.0);
            assert!(w >= 0.0 && h >= 0.0);
            let mask = GdiFonts.mask(text, 14.0, 300.0, false);
            assert_eq!(mask.a.len(), mask.w * mask.h);
            if text.trim().is_empty() {
                assert!(mask.a.iter().all(|a| *a == 0), "{text:?} draws nothing");
            }
        }
    }
}
