//! Thin Win32 helpers for the tray: icons, notifications, menus, hotkey,
//! window list, single instance and the kill-on-close Job Object.

use std::ffi::c_void;
use windows::Win32::Foundation::*;
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, PWSTR};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn fill<const N: usize>(dst: &mut [u16; N], text: &str) {
    for (i, u) in text.encode_utf16().take(N - 1).enumerate() {
        dst[i] = u;
    }
}

/// Put this process in a Job Object that kills every member when the last
/// handle closes (the tray quitting or crashing). Children inherit membership.
pub fn kill_on_close_job() -> Result<(), String> {
    // SAFETY: plain Win32 calls with a correctly sized struct; the handle is kept open on purpose.
    unsafe {
        let job = CreateJobObjectW(None, PCWSTR::null()).map_err(|e| e.to_string())?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .map_err(|e| e.to_string())?;
        AssignProcessToJobObject(job, GetCurrentProcess()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Some(true) = first instance, Some(false) = another tray runs.
pub fn first_instance() -> bool {
    // SAFETY: the mutex handle lives for the whole process.
    unsafe {
        let r = CreateMutexW(None, true, windows::core::w!("Local\\LookPaTraySingleInstance"));
        r.is_ok() && GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// The icon build.rs put into this program (its resource 1); none in a test.
pub fn app_icon(program: HINSTANCE) -> HICON {
    // SAFETY: a resource id in place of a name; Windows owns a loaded icon.
    unsafe { LoadIconW(Some(program), PCWSTR(std::ptr::without_provenance(1))) }.unwrap_or_default()
}

/// A round icon of one colour (0xRRGGBB).
pub fn circle_icon(rgb: u32) -> Option<HICON> {
    const N: i32 = 32;
    let (r, g, b) = ((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
    let mut xor = vec![0u8; (N * N * 4) as usize];
    for y in 0..N {
        for x in 0..N {
            let (dx, dy) = (x as f32 - 15.5, y as f32 - 15.5);
            let d = (dx * dx + dy * dy).sqrt();
            let a = if d <= 13.0 {
                255
            } else if d <= 14.5 {
                ((14.5 - d) / 1.5 * 255.0) as u8
            } else {
                0
            };
            let i = ((y * N + x) * 4) as usize;
            xor[i..i + 4].copy_from_slice(&[b, g, r, a]);
        }
    }
    let and = vec![0u8; (N * N / 8) as usize];
    // SAFETY: both arrays are sized for a 32x32 icon (1 bit and 32 bits per pixel).
    unsafe { CreateIcon(None, N, N, 1, 32, and.as_ptr(), xor.as_ptr()).ok() }
}

fn nid(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}

pub fn tray_add(hwnd: HWND, icon: HICON, tip: &str, callback: u32) {
    let mut d = nid(hwnd);
    d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    d.uCallbackMessage = callback;
    d.hIcon = icon;
    fill(&mut d.szTip, tip);
    // SAFETY: d is fully initialised.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &d);
    }
}

pub fn tray_update(hwnd: HWND, icon: HICON, tip: &str) {
    let mut d = nid(hwnd);
    d.uFlags = NIF_ICON | NIF_TIP;
    d.hIcon = icon;
    fill(&mut d.szTip, tip);
    // SAFETY: d is fully initialised.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

pub fn tray_remove(hwnd: HWND) {
    let d = nid(hwnd);
    // SAFETY: d names our own icon.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &d);
    }
}

/// A balloon message next to the icon.
pub fn notify(hwnd: HWND, title: &str, text: &str, error: bool) {
    let mut d = nid(hwnd);
    d.uFlags = NIF_INFO;
    fill(&mut d.szInfoTitle, title);
    fill(&mut d.szInfo, text);
    d.dwInfoFlags = if error { NIIF_ERROR } else { NIIF_INFO };
    // SAFETY: d is fully initialised.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

pub struct Menu(pub HMENU);

impl Default for Menu {
    fn default() -> Self {
        Self::new()
    }
}

impl Menu {
    pub fn new() -> Menu {
        // SAFETY: creates an empty popup menu.
        Menu(unsafe { CreatePopupMenu().unwrap_or_default() })
    }
    pub fn item(&self, id: u32, text: &str, checked: bool, enabled: bool) {
        let mut flags = MF_STRING;
        if checked {
            flags |= MF_CHECKED;
        }
        if !enabled {
            flags |= MF_GRAYED;
        }
        let w = wide(text);
        // SAFETY: w outlives the call; the menu copies the text.
        unsafe {
            let _ = AppendMenuW(self.0, flags, id as usize, PCWSTR(w.as_ptr()));
        }
    }
    pub fn separator(&self) {
        // SAFETY: plain append.
        unsafe {
            let _ = AppendMenuW(self.0, MF_SEPARATOR, 0, PCWSTR::null());
        }
    }
    pub fn submenu(&self, text: &str, sub: Menu) {
        let w = wide(text);
        // SAFETY: the parent menu owns the submenu from here on.
        unsafe {
            let _ = AppendMenuW(self.0, MF_STRING | MF_POPUP, sub.0.0 as usize, PCWSTR(w.as_ptr()));
        }
    }
    /// Show at the cursor and return the chosen id (0 = none). Destroys the menu.
    pub fn run(self, hwnd: HWND) -> u32 {
        // SAFETY: standard tray-menu sequence.
        unsafe {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let _ = SetForegroundWindow(hwnd);
            let id = TrackPopupMenu(
                self.0,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                p.x,
                p.y,
                Some(0),
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(self.0);
            id.0 as u32
        }
    }
}

pub fn message_box(hwnd: HWND, title: &str, text: &str, yes_no: bool) -> bool {
    let (t, c) = (wide(text), wide(title));
    let style = if yes_no {
        MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST
    } else {
        MB_OK | MB_ICONINFORMATION | MB_TOPMOST
    };
    // SAFETY: both strings outlive the call.
    unsafe { MessageBoxW(Some(hwnd), PCWSTR(t.as_ptr()), PCWSTR(c.as_ptr()), style) == IDYES }
}

/// A yes/no question from any thread, with Yes as the default button.
pub fn ask(title: &str, text: &str) -> bool {
    dialog(title, text, MB_YESNO | MB_ICONQUESTION) == IDYES
}

/// A message from any thread.
pub fn tell(title: &str, text: &str) {
    dialog(title, text, MB_OK | MB_ICONINFORMATION);
}

fn dialog(title: &str, text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let (t, c) = (wide(text), wide(title));
    // SAFETY: both strings outlive the call; there is no owner window.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(t.as_ptr()),
            PCWSTR(c.as_ptr()),
            style | MB_TOPMOST | MB_SETFOREGROUND,
        )
    }
}

/// Register the global hotkey; Err says why in words.
pub fn register_hotkey(hwnd: HWND, id: i32, hk: crate::hotkey::Hotkey, text: &str) -> Result<(), String> {
    // SAFETY: plain registration on our own window.
    let r = unsafe { RegisterHotKey(Some(hwnd), id, HOT_KEY_MODIFIERS(hk.mods) | MOD_NOREPEAT, hk.vk) };
    r.map_err(|e| {
        if e.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult() {
            format!(
                "The hotkey {} is already used by another program. Pick another one in the Hotkey menu.",
                crate::hotkey::describe(text)
            )
        } else {
            format!("Could not register the hotkey {}: {e}", crate::hotkey::describe(text))
        }
    })
}

pub fn unregister_hotkey(hwnd: HWND, id: i32) {
    // SAFETY: plain call.
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), id);
    }
}

/// After killing a Drive client, make sure no modifier is left held down.
pub fn release_modifiers() {
    for vk in [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN] {
        // SAFETY: a key-up for a key that is not down does nothing.
        unsafe { keybd_event(vk.0 as u8, 0, KEYEVENTF_KEYUP, 0) };
    }
}

/// An open app window: program name (no .exe) and title.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppWindow {
    pub app: String,
    pub title: String,
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam is the Vec we passed to EnumWindows.
    let out = unsafe { &mut *(lparam.0 as *mut Vec<AppWindow>) };
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
            return TRUE;
        }
        if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
            return TRUE;
        }
        let mut buf = [0u16; 160];
        let n = GetWindowTextW(hwnd, &mut buf);
        if n <= 0 {
            return TRUE;
        }
        let title = String::from_utf16_lossy(&buf[..n as usize]);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return TRUE;
        };
        let mut path = vec![0u16; 1024];
        let mut len = path.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return TRUE;
        }
        let full = String::from_utf16_lossy(&path[..len as usize]);
        let file = full.rsplit('\\').next().unwrap_or("");
        let app = file
            .strip_suffix(".exe")
            .or(file.strip_suffix(".EXE"))
            .unwrap_or(file)
            .to_string();
        out.push(AppWindow { app, title });
    }
    TRUE
}

/// Open top-level app windows, one per program, without LookPa's own and the shell.
pub fn app_windows() -> Vec<AppWindow> {
    let mut all: Vec<AppWindow> = Vec::new();
    // SAFETY: the callback only runs during this call and gets our Vec.
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize));
    }
    let mut seen = std::collections::HashSet::new();
    all.retain(|w| {
        let lower = w.app.to_ascii_lowercase();
        crate::settings::valid_app(&w.app)
            && !lower.starts_with("lookpa")
            && !matches!(lower.as_str(), "explorer" | "textinputhost" | "searchhost")
            && seen.insert(lower)
    });
    all.truncate(15);
    all
}
