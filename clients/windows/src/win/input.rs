//! Input. Background mode: window messages posted to the bound target only
//! (the window under the point, or the target's focused window), checked
//! against the target's pid and start time; the pointer never moves.
//! Drive mode: SendInput records tagged with EVENT_TAG in dwExtraInfo,
//! refused while the user holds a modifier (keys the agent holds aside), kept
//! on the target's window in Private mode; what the agent holds is tracked
//! and released (`keys::drive`, `Input::release_all`).

use std::time::Duration;

use lookpa_client_core::backend::Input;
use lookpa_client_core::plan::{Held, PlannedEvent};
use lookpa_client_core::privacy::TargetBinding;
use lookpa_client_core::protocol::Mode;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBD_EVENT_FLAGS, KEYBDINPUT, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEINPUT, MapVirtualKeyW, SendInput,
    ToUnicodeEx, VIRTUAL_KEY, VK_CAPITAL, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics, GetWindowThreadProcessId,
    PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WindowFromPoint,
};

use super::{monitor, probe};
use crate::background::{self, Msg};
use crate::keys::{self, EXTRA_INFO, Record};
use crate::paste;
use crate::winlist;

/// Holds what the agent holds down in drive mode, so the modifier guard
/// skips it and `release_all` lets go of it.
#[derive(Default)]
pub struct WinInput {
    held: Held,
    /// The layout the keys in `held` went down with (public #1561).
    held_layout: keys::HeldLayout<HKL>,
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("input: {what}: {e}")
}

/// The window is the bound instance's (same pid, same start time).
fn owned_by(h: HWND, target: TargetBinding) -> bool {
    !h.0.is_null() && probe::pid_of(h) == target.pid && probe::start_time(target.pid) == Some(target.start_time)
}

/// The target's control that takes keys: the thread's focus window; when
/// that is null (the app is in the background, so Windows reports no
/// focus), the caret's window, then the thread's active window, then the
/// one visible text control among its children, then the topmost window
/// ([`winlist::key_window`]). The result must belong to the target.
fn focus_window(target: TargetBinding) -> Result<HWND, String> {
    let windows = probe::windows();
    let top = winlist::paint_order(&windows, target)
        .last()
        .map(|(h, _)| probe::hwnd(*h))
        .ok_or("off_target_window")?;
    // A Store app's input thread is its CoreWindow's, not the frame host's.
    let top = probe::hwnd(probe::owner_of(top).1);
    // SAFETY: plain queries on a window of the target.
    unsafe {
        let thread = GetWindowThreadProcessId(top, None);
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let candidates = if GetGUIThreadInfo(thread, &mut gui).is_ok() {
            [gui.hwndFocus, gui.hwndCaret, gui.hwndActive].map(|h| h.0 as isize)
        } else {
            [0; 3]
        };
        let h = probe::hwnd(winlist::key_window(&candidates, &probe::children(top), top.0 as isize));
        if !owned_by(h, target) {
            return Err("off_target_window".into());
        }
        Ok(h)
    }
}

/// Edit and RichEdit controls: select the range wparam..lparam (0, -1 = all).
const EM_SETSEL: u32 = 0x00B1;

/// A select-all went to the target's text box and nothing else was posted
/// since: the next `type #N` replaces the field's text instead of appending
/// (`type #N` writes through UI Automation, which ignores the selection).
pub(super) static SELECTED_ALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn post(h: HWND, msg: u32, wparam: usize, lparam: isize) -> Result<(), String> {
    // SAFETY: PostMessageW copies the values; the window was checked to be the target's.
    unsafe { PostMessageW(Some(h), msg, WPARAM(wparam), LPARAM(lparam)) }.map_err(err("post"))
}

fn background(events: &[PlannedEvent], target: TargetBinding) -> Result<&'static str, String> {
    let msgs = background::messages(events)?;
    if msgs.iter().any(|m| !matches!(m, Msg::Sleep { .. })) && !msgs.contains(&Msg::SelectAll) {
        SELECTED_ALL.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    let mut focus: Option<HWND> = None;
    for m in msgs {
        match m {
            Msg::Mouse { msg, x, y, wparam } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: plain queries; the result is checked before use.
                let h = unsafe { WindowFromPoint(screen) };
                if !owned_by(h, target) {
                    return Err("off_target_window".into());
                }
                let mut client = screen;
                // SAFETY: valid window and out pointer.
                unsafe {
                    let _ = ScreenToClient(h, &mut client);
                }
                post(h, msg, wparam, background::point_lparam(client.x, client.y))?;
            }
            Msg::Wheel { msg, x, y, delta } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: as above.
                let h = unsafe { WindowFromPoint(screen) };
                if !owned_by(h, target) {
                    return Err("off_target_window".into());
                }
                post(
                    h,
                    msg,
                    ((delta as u16) as usize) << 16,
                    background::point_lparam(screen.x, screen.y),
                )?;
            }
            Msg::Key { msg, vk } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                // SAFETY: a pure mapping call.
                let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) };
                let extended = keys::EXTENDED_VKS.contains(&vk);
                post(h, msg, vk as usize, background::key_lparam(msg, scan, extended))?;
            }
            Msg::Char { unit } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                post(h, background::WM_CHAR, unit as usize, 1)?;
            }
            Msg::SelectAll => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                if !winlist::is_text_class(&probe::class_name(h)) {
                    return Err("background_shortcut: select all works only in a text box".into());
                }
                post(h, EM_SETSEL, 0, -1)?;
                SELECTED_ALL.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            Msg::Sleep { ms } => std::thread::sleep(Duration::from_millis(ms)),
        }
    }
    Ok("pid-events")
}

fn input(r: &Record) -> Option<INPUT> {
    Some(match *r {
        Record::Mouse { dx, dy, data, flags } => INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as u32,
                    dwFlags: MOUSE_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Key { vk, scan, flags } => INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: KEYBD_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Sleep { .. } => return None,
    })
}

/// One SendInput call; returns how many records Windows accepted.
fn send(records: &[Record]) -> usize {
    let inputs: Vec<INPUT> = records.iter().filter_map(input).collect();
    if inputs.is_empty() {
        return records.len();
    }
    // SAFETY: a slice of fully initialized INPUT records.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize }
}

/// The virtual screen and the foreground thread's keyboard layout.
fn screen_and_layout() -> (keys::VirtualScreen, HKL) {
    // SAFETY: system metrics and the foreground thread's layout are plain reads.
    unsafe {
        let screen = [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ];
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        (screen, GetKeyboardLayout(thread))
    }
}

fn layout_fn(layout: HKL) -> impl Fn(char) -> Option<i16> {
    move |c| {
        let mut units = [0u16; 2];
        // SAFETY: VkKeyScanExW is a pure lookup in the layout.
        (c.encode_utf16(&mut units).len() == 1).then(|| unsafe { VkKeyScanExW(units[0], layout) })
    }
}

/// Caps Lock now. Read on a fresh thread: `GetKeyState` answers from the
/// calling thread's own queue, which this thread may not have pumped lately.
fn caps_lock() -> bool {
    std::thread::spawn(|| {
        // SAFETY: a plain read.
        unsafe { GetKeyState(i32::from(VK_CAPITAL.0)) & 1 != 0 }
    })
    .join()
    .unwrap_or(false)
}

/// The key, and whether Shift goes with it, that types exactly `c` in
/// `layout`; None when none does alone (AltGr, a dead key, no key).
fn key_for(c: char, layout: HKL, caps: bool) -> Option<(u16, bool)> {
    const KEEP_KEYBOARD_STATE: u32 = 4;
    let [low, high] = layout_fn(layout)(c)?.to_le_bytes();
    if high > 1 {
        return None;
    }
    [high == 1, high == 0].into_iter().find_map(|shift| {
        let mut state = [0u8; 256];
        state[0x10] = if shift { 0x80 } else { 0 };
        state[usize::from(VK_CAPITAL.0)] = u8::from(caps);
        let mut out = [0u16; 8];
        // SAFETY: a lookup in the layout; the flag keeps the keyboard state (dead keys) as it was.
        let n = unsafe { ToUnicodeEx(u32::from(low), 0, &state, &mut out, KEEP_KEYBOARD_STATE, Some(layout)) };
        (n == 1 && u32::from(out[0]) == u32::from(c)).then_some((u16::from(low), shift))
    })
}

/// Pastes `text` into the window in front and puts the clipboard back. False
/// when it must be typed instead: nothing was sent and the clipboard is as it
/// was. `check` is asked right before the paste and after it.
fn paste_text(text: &str, check: &mut dyn FnMut() -> Result<(), String>) -> Result<bool, String> {
    /// A click just before must reach its field first.
    const SETTLE: Duration = Duration::from_millis(60);
    /// Windows does not say when an app has read the clipboard. Too early and
    /// it would paste the user's own copied text.
    const READ_TIME: Duration = Duration::from_millis(1000);
    const VK_CONTROL: u16 = 0x11;
    const VK_V: u16 = 0x56;
    std::thread::sleep(SETTLE);
    check()?;
    // SAFETY: a plain read.
    if !paste::window_takes_paste(&probe::class_name(unsafe { GetForegroundWindow() })) {
        return Ok(false);
    }
    let Some(borrowed) = super::paste::borrow(text) else {
        return Ok(false);
    };
    check()?;
    let key = |vk, flags| Record::Key { vk, scan: 0, flags };
    let up = keys::KEYEVENTF_KEYUP;
    let records = [key(VK_CONTROL, 0), key(VK_V, 0), key(VK_V, up), key(VK_CONTROL, up)];
    let sent = send(&records);
    if sent < records.len() {
        let release = keys::ups_for(&records[..sent]);
        if !release.is_empty() {
            send(&release);
        }
        return Err("input: SendInput was blocked part way (UIPI or a secure desktop); held keys released".into());
    }
    std::thread::sleep(READ_TIME);
    drop(borrowed);
    check()?;
    Ok(true)
}

impl WinInput {
    fn drive(&mut self, events: &[PlannedEvent], target: Option<TargetBinding>) -> Result<&'static str, String> {
        // SAFETY: GetAsyncKeyState only reads key state.
        // The push-to-talk key is held while the agent acts: wait (bounded)
        // for its release instead of refusing; other modifiers are refused.
        keys::wait_for_talk_release(
            &|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0,
            &keys::held_vks(&self.held),
            super::monitor::talk_vk(),
            keys::TALK_RELEASE_WAIT_MS,
            &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
        )?;
        if let Some(target) = target {
            // Private mode: the pointer and the keys stay on the bound app,
            // as in background mode. Checked before anything is sent.
            let mut cursor = POINT::default();
            // SAFETY: plain reads; results are checked before use.
            let (cursor, front) = unsafe {
                let _ = GetCursorPos(&mut cursor);
                (cursor, GetForegroundWindow())
            };
            let on_target = |x: f64, y: f64| {
                // SAFETY: a plain query; the window is checked against the target.
                owned_by(
                    unsafe {
                        WindowFromPoint(POINT {
                            x: x.floor() as i32,
                            y: y.floor() as i32,
                        })
                    },
                    target,
                )
            };
            keys::require_on_target(
                events,
                (cursor.x as f64, cursor.y as f64),
                &on_target,
                owned_by(front, target),
            )?;
        }
        let (screen, front_layout) = screen_and_layout();
        let layout = self.held_layout.for_batch(front_layout);
        // Checked again before each typed character after the first (#939
        // review): Esc, a takeover, a held modifier or another window in
        // front stops the line within one pause.
        let user_input = monitor::user_input_count;
        // SAFETY: GetAsyncKeyState only reads key state.
        let modifiers =
            |held: &Held| keys::modifier_guard(&|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0, &keys::held_vks(held));
        // SAFETY: a plain read.
        let front = || unsafe { GetForegroundWindow() }.0 as isize;
        let on_target = |w: isize| target.is_none_or(|t| owned_by(HWND(w as *mut _), t));
        // Text goes as real key presses (`keys::real_keys`), but not while the
        // agent holds a key: Ctrl held and a real "a" would be a shortcut.
        let with_keys = self.held.is_empty()
            && !events.iter().any(|e| matches!(e, PlannedEvent::KeyDown { .. }))
            && events.iter().any(|e| matches!(e, PlannedEvent::Unicode { .. }))
            && keys::types_with_keys(layout.0 as usize as u16);
        let caps = with_keys && caps_lock();
        let mut send_typed = |batch: &[Record]| {
            if !with_keys {
                return send(batch);
            }
            let real = keys::real_keys(batch, &|c| key_for(c, layout, caps));
            let sent = send(&real);
            if sent >= real.len() {
                return batch.len();
            }
            // Cut short: let go of what went down, and report none of it sent.
            let release = keys::ups_for(&real[..sent]);
            if !release.is_empty() {
                send(&release);
            }
            0
        };
        let mut watch = keys::TypingWatch::new(&user_input, &modifiers, &front, &on_target);
        let can_paste = self.held.is_empty() && !events.iter().any(|e| matches!(e, PlannedEvent::KeyDown { .. }));
        let mut run = |events: &[PlannedEvent], held: &mut Held, watch: &mut keys::TypingWatch| {
            keys::drive(
                events,
                screen,
                &layout_fn(layout),
                held,
                &mut send_typed,
                &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
                &mut |ms, held| {
                    std::thread::sleep(Duration::from_millis(ms));
                    watch.check(held)
                },
            )
        };
        // Longer text is pasted where that is safe; everything around it, and
        // any text that is not, is sent as events in order.
        let mut driven = Ok(());
        let mut from = 0;
        for (i, e) in events.iter().enumerate() {
            let PlannedEvent::Unicode { text } = e else { continue };
            let Some(plan) = paste::plan(text).filter(|_| can_paste) else {
                continue;
            };
            driven = run(&events[from..i], &mut self.held, &mut watch);
            from = i;
            if driven.is_err() {
                break;
            }
            match paste_text(&plan.body, &mut || watch.check(&Held::default())) {
                Ok(false) => {} // typed with the events that follow
                Ok(true) => {
                    from = i + 1;
                    if plan.returns > 0 {
                        let returns = PlannedEvent::Unicode {
                            text: "\n".repeat(plan.returns),
                        };
                        driven = run(&[returns], &mut self.held, &mut watch);
                    }
                }
                Err(e) => driven = Err(e),
            }
            if driven.is_err() {
                break;
            }
        }
        if driven.is_ok() {
            driven = run(&events[from..], &mut self.held, &mut watch);
        }
        self.held_layout.after_batch(&self.held, layout);
        driven?;
        Ok("hid-events")
    }
}

impl Input for WinInput {
    fn name(&self) -> &'static str {
        "win32"
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        match mode {
            Mode::Background => background(events, target.ok_or("no_target_app")?),
            Mode::Drive => self.drive(events, target),
            Mode::DryRun | Mode::Guide => Err("bad_command: nothing is posted in this mode".into()),
        }
    }

    fn key_focus(&mut self, target: TargetBinding) -> Option<(String, String)> {
        // Only a text control counts: the frame itself is no known target.
        let h = focus_window(target).ok()?;
        winlist::is_text_class(&probe::class_name(h)).then(|| ("field".to_string(), "text box".to_string()))
    }

    fn held(&self) -> Vec<String> {
        self.held.names()
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::release_records)
    }

    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::let_go_records)
    }
}

type Records = fn(&Held, keys::VirtualScreen, &dyn Fn(char) -> Option<i16>) -> Vec<keys::Record>;

impl WinInput {
    fn release_with(&mut self, records_for: Records) -> Result<Vec<String>, String> {
        if self.held.is_empty() {
            return Ok(Vec::new());
        }
        let names = self.held.names();
        let (screen, front_layout) = screen_and_layout();
        let layout = self.held_layout.for_release(front_layout);
        let records = records_for(&self.held, screen, &layout_fn(layout));
        // Forget them either way: retrying a blocked release would only repeat.
        self.held.clear();
        if send(&records) < records.len() {
            return Err(format!("input: Windows blocked releasing {}", names.join(", ")));
        }
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_have_a_real_key_with_and_without_caps_lock() {
        // SAFETY: a plain read.
        let layout = unsafe { GetKeyboardLayout(0) };
        if layout.0 as usize as u16 & 0x3FF != 0x09 {
            return; // only an English layout is known to have these keys
        }
        for caps in [false, true] {
            assert_eq!(key_for('a', layout, caps), Some((0x41, caps)));
            assert_eq!(key_for('A', layout, caps), Some((0x41, !caps)));
            assert_eq!(key_for(' ', layout, caps), Some((0x20, false)));
            assert_eq!(key_for('\u{1F600}', layout, caps), None);
            assert_eq!(key_for('\u{2014}', layout, caps), None);
        }
    }
}
