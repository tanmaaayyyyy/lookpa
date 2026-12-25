//! A small question window with named buttons and, for an API key, a hidden
//! text field. MessageBox can only say Yes, No and OK.

use crate::shell::{app_icon, wide};
use std::cell::Cell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const WIDTH: i32 = 460;
const MARGIN: i32 = 20;
const ROW: i32 = 34;
const GAP: i32 = 8;
const FIELD: i32 = 26;
const FONT_PX: i32 = 16;
const BUTTON_BASE: usize = 100;
const EDIT_ID: usize = 50;
const CLASS: PCWSTR = w!("LookPaPanel");
/// EM_SETLIMITTEXT and the edit and button styles, which are plain numbers in winuser.h.
const EM_SETLIMITTEXT: u32 = 0x00C5;
const EDIT_STYLE: u32 = 0x0020 | 0x0080; // ES_PASSWORD | ES_AUTOHSCROLL
const DEFAULT_BUTTON: u32 = 0x0001;
const NO_PREFIX: u32 = 0x0080; // SS_NOPREFIX

pub struct Panel<'a> {
    pub title: &'a str,
    pub text: &'a str,
    /// Show a field for a secret; its text comes back with the answer.
    pub secret: bool,
    /// The first is the default one (Enter).
    pub buttons: &'a [&'a str],
}

pub struct Answer {
    pub button: usize,
    pub secret: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Outcome {
    Open,
    Closed,
    Button(usize),
}

thread_local! {
    // One panel at a time per thread: `ask` returns before the next one opens.
    static OUTCOME: Cell<Outcome> = const { Cell::new(Outcome::Open) };
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = wp.0 & 0xFFFF;
            // Enter arrives as IDOK: the button that has the focus, else the first.
            // SAFETY: plain queries.
            let id = if id == IDOK.0 as usize {
                (unsafe { GetDlgCtrlID(GetFocus()) } as usize).max(BUTTON_BASE)
            } else {
                id
            };
            if id >= BUTTON_BASE {
                OUTCOME.set(Outcome::Button(id - BUTTON_BASE));
            } else if id == IDCANCEL.0 as usize {
                OUTCOME.set(Outcome::Closed);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            OUTCOME.set(Outcome::Closed);
            LRESULT(0)
        }
        // White, like a message box.
        // SAFETY: a stock brush.
        WM_CTLCOLORSTATIC => LRESULT(unsafe { GetStockObject(WHITE_BRUSH) }.0 as isize),
        // SAFETY: default handling.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// Ask, and wait for the answer. None when it was closed (or could not open).
pub fn ask(panel: &Panel) -> Option<Answer> {
    // SAFETY: the window, its children and the font live until the end of this
    // function, on this thread; strings outlive the calls that copy them.
    unsafe {
        let font = CreateFontW(
            -FONT_PX,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        );
        let answer = open(panel, font).and_then(|(hwnd, edit)| {
            let answer = wait(hwnd, edit);
            let _ = DestroyWindow(hwnd);
            answer
        });
        let _ = DeleteObject(font.into());
        answer
    }
}

unsafe fn text_height(text: &str, font: HFONT) -> i32 {
    let mut t: Vec<u16> = text.encode_utf16().collect();
    if t.is_empty() {
        return 0;
    }
    let mut r = RECT {
        right: WIDTH - 2 * MARGIN,
        ..Default::default()
    };
    // SAFETY: the screen DC is released here with its old font back in place.
    unsafe {
        let dc = GetDC(None);
        let old = SelectObject(dc, font.into());
        DrawTextW(dc, &mut t, &mut r, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
        SelectObject(dc, old);
        ReleaseDC(None, dc);
    }
    r.bottom
}

unsafe fn open(panel: &Panel, font: HFONT) -> Option<(HWND, Option<HWND>)> {
    // SAFETY: see `ask`.
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).ok()?.into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hIcon: app_icon(hinst),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
            ..Default::default()
        });
        // One spare line: the label may wrap a little earlier than measured.
        let text_h = text_height(panel.text, font) + FONT_PX;
        let field_h = if panel.secret { FIELD + 2 * GAP } else { 0 };
        let client_h = MARGIN + text_h + field_h + panel.buttons.len() as i32 * (ROW + GAP) + MARGIN - GAP;
        let (style, ex) = (WS_POPUP | WS_CAPTION | WS_SYSMENU, WS_EX_TOPMOST | WS_EX_DLGMODALFRAME);
        let mut r = RECT {
            right: WIDTH,
            bottom: client_h,
            ..Default::default()
        };
        AdjustWindowRectEx(&mut r, style, false, ex).ok()?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let (x, y) = (
            (GetSystemMetrics(SM_CXSCREEN) - w) / 2,
            ((GetSystemMetrics(SM_CYSCREEN) - h) / 2).max(0),
        );
        let title = wide(panel.title);
        let title = PCWSTR(title.as_ptr());
        let hwnd = CreateWindowExW(ex, CLASS, title, style, x, y, w, h, None, None, Some(hinst), None).ok()?;
        OUTCOME.set(Outcome::Open);

        let child = |class: PCWSTR, text: &str, extra: WINDOW_STYLE, top: i32, height: i32, id: usize| {
            let t = wide(text);
            let made = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                PCWSTR(t.as_ptr()),
                WS_CHILD | WS_VISIBLE | extra,
                MARGIN,
                top,
                WIDTH - 2 * MARGIN,
                height,
                Some(hwnd),
                Some(HMENU(id as *mut _)),
                Some(hinst),
                None,
            )
            .ok();
            if let Some(c) = made {
                SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            }
            made
        };
        child(w!("STATIC"), panel.text, WINDOW_STYLE(NO_PREFIX), MARGIN, text_h, 0);
        let mut top = MARGIN + text_h;
        let edit = panel.secret.then(|| {
            let e = child(
                w!("EDIT"),
                "",
                WS_BORDER | WS_TABSTOP | WINDOW_STYLE(EDIT_STYLE),
                top,
                FIELD,
                EDIT_ID,
            );
            top += field_h;
            e
        });
        let edit = edit.flatten();
        let mut first = None;
        for (i, label) in panel.buttons.iter().enumerate() {
            let style = WS_TABSTOP | WINDOW_STYLE(if i == 0 { DEFAULT_BUTTON } else { 0 });
            let b = child(w!("BUTTON"), label, style, top, ROW, BUTTON_BASE + i);
            first = first.or(b);
            top += ROW + GAP;
        }
        if let Some(e) = edit {
            let limit = crate::account::KEY_MAX + 64;
            SendMessageW(e, EM_SETLIMITTEXT, Some(WPARAM(limit)), None);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(edit.or(first));
        Some((hwnd, edit))
    }
}

unsafe fn wait(hwnd: HWND, edit: Option<HWND>) -> Option<Answer> {
    // SAFETY: a standard modal loop on the thread that owns the window.
    unsafe {
        let mut msg = MSG::default();
        while OUTCOME.get() == Outcome::Open {
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                // The app is quitting: hand the message back to its own loop.
                PostQuitMessage(msg.wParam.0 as i32);
                return None;
            }
            if !IsDialogMessageW(hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let Outcome::Button(button) = OUTCOME.get() else {
            return None;
        };
        let secret = edit.map(|e| {
            let mut buf = vec![0u16; GetWindowTextLengthW(e) as usize + 1];
            let n = GetWindowTextW(e, &mut buf) as usize;
            let _ = SetWindowTextW(e, w!(""));
            String::from_utf16_lossy(&buf[..n])
        });
        Some(Answer {
            button,
            secret: secret.unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Opens the real window, lets `act` use it, and returns the answer.
    fn answer(title: &'static str, secret: bool, act: impl FnOnce(HWND)) -> Option<Answer> {
        let asked = std::thread::spawn(move || {
            ask(&Panel {
                title,
                text: "A question.\n\nWith two paragraphs.",
                secret,
                buttons: &["First", "Second"],
            })
        });
        let name = wide(title);
        let until = Instant::now() + Duration::from_secs(20);
        let hwnd = loop {
            // SAFETY: a lookup by class and title.
            if let Ok(h) = unsafe { FindWindowW(CLASS, PCWSTR(name.as_ptr())) }
                && unsafe { IsWindowVisible(h) }.as_bool()
            {
                break h;
            }
            assert!(
                Instant::now() < until && !asked.is_finished(),
                "the window did not open"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        act(hwnd);
        asked.join().unwrap()
    }

    fn post(hwnd: HWND, msg: u32, wp: usize) {
        // SAFETY: a message to our own test window.
        unsafe { PostMessageW(Some(hwnd), msg, WPARAM(wp), LPARAM(0)) }.unwrap();
    }

    #[test]
    fn the_chosen_button_and_the_pasted_secret_come_back() {
        let a = answer("LookPa test: key", true, |h| {
            let text = wide("not-a-real-key");
            // SAFETY: the field is a child of the live window; WM_SETTEXT copies.
            unsafe {
                let e = GetDlgItem(Some(h), EDIT_ID as i32).unwrap();
                assert!(GetWindowLongW(e, GWL_STYLE) as u32 & 0x20 != 0, "shown as dots");
                SendMessageW(e, WM_SETTEXT, None, Some(LPARAM(text.as_ptr() as isize)));
            }
            post(h, WM_COMMAND, BUTTON_BASE);
        })
        .unwrap();
        assert_eq!((a.button, a.secret.as_str()), (0, "not-a-real-key"));
        let b = answer("LookPa test: second", false, |h| post(h, WM_COMMAND, BUTTON_BASE + 1)).unwrap();
        assert_eq!((b.button, b.secret.as_str()), (1, ""));
    }

    #[test]
    fn closing_or_esc_is_no_answer() {
        assert!(answer("LookPa test: close", false, |h| post(h, WM_CLOSE, 0)).is_none());
        assert!(answer("LookPa test: esc", false, |h| post(h, WM_COMMAND, IDCANCEL.0 as usize)).is_none());
    }

    /// Look at the real windows: cargo test -p lookpa-tray -- --ignored panels_to_look_at
    #[test]
    #[ignore = "opens windows and waits for a person"]
    fn panels_to_look_at() {
        use crate::{account, settings::Listen, setup};
        let welcome = setup::welcome("Ctrl+Shift+F8", Listen::HandsFree);
        let key = account::ask_key(account::Vendor::OpenAi, None);
        for (text, secret, buttons) in [
            (welcome.as_str(), false, &setup::WELCOME_BUTTONS[..]),
            (account::ASK_ACCOUNT, false, &account::ACCOUNT_CHOICES[..]),
            (key.as_str(), true, &["Save key", "Cancel"][..]),
        ] {
            ask(&Panel {
                title: "LookPa look",
                text,
                secret,
                buttons,
            });
        }
    }
}
