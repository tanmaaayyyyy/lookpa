//! The user-input monitor: WH_KEYBOARD_LL and WH_MOUSE_LL on a thread of its
//! own with a message loop. Every event is passed on (CallNextHookEx); a copy
//! goes to the session through a channel, via [`crate::hooks`]. Esc twice
//! stops everything; other user input while the agent works takes over.
//!
//! In voice mode the talk key ([`crate::talk`]) is the one exception: it goes
//! to a channel of its own, never to the session (holding it is no takeover),
//! and is swallowed so the focused app never sees it. So is the mute hotkey
//! of the open-microphone modes.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use freefall_client_core::safety::UserEvent;
use freefall_client_core::voice::{TalkEdge, TalkKey};
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED, MSG,
    MSLLHOOKSTRUCT, PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_QUIT,
};

use crate::hooks::{self, Pumped};
use crate::talk::{self, MuteHit};

static SINK: OnceLock<Mutex<Option<Sender<UserEvent>>>> = OnceLock::new();
/// The talk key's virtual-key code; 0 when not in voice mode.
static TALK_VK: AtomicU32 = AtomicU32::new(0);
/// The talk key's virtual-key code, 0 when not in voice mode.
pub fn talk_vk() -> u32 {
    TALK_VK.load(Ordering::Relaxed)
}

/// Talk key downs (true) and ups (false), auto-repeat included.
static TALK_SINK: OnceLock<Mutex<Option<Sender<bool>>>> = OnceLock::new();
/// The mute hotkey is watched (open-microphone modes), and its presses.
static MUTE_ON: AtomicBool = AtomicBool::new(false);
static MUTE_PRESSES: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// Only the hook thread uses it.
    static MUTE_KEY: RefCell<talk::MuteKey> = RefCell::default();
}

/// The mute hotkey's part of a keyboard event.
fn mute_hit(wparam: u32, k: &KBDLLHOOKSTRUCT, injected: bool) -> MuteHit {
    let Some(down) = talk::pressed(wparam).filter(|_| MUTE_ON.load(Ordering::Relaxed)) else {
        return MuteHit::Other;
    };
    MUTE_KEY.with_borrow_mut(|m| {
        let hit = m.on_key(k.vkCode, down, k.dwExtraInfo, injected);
        // SAFETY: no preconditions. The top bit says the key is down now.
        let is_down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(vk.0.into()) } < 0;
        if hit == MuteHit::Press && !(is_down(VK_CONTROL) && is_down(VK_SHIFT)) {
            m.reset();
            return MuteHit::Other;
        }
        hit
    })
}

/// Set when GetMessageW fails on the hook thread (the hooks are gone).
static LOST: AtomicBool = AtomicBool::new(false);
static CLOCK: OnceLock<Instant> = OnceLock::new();

fn now() -> f64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Key or button presses and scrolls by the user (not the agent's own
/// tagged input), counted on the hook thread. Drive mode reads it between
/// typed characters to stop a long line at once (`keys::TypingWatch`); the
/// events still go to the session, which decides Esc twice or a takeover.
static USER_INPUT: AtomicU64 = AtomicU64::new(0);

/// The user-input count; `u64::MAX` once the hooks are lost (Esc twice can
/// no longer be seen, so typing stops).
pub fn user_input_count() -> u64 {
    if LOST.load(Ordering::SeqCst) {
        return u64::MAX;
    }
    USER_INPUT.load(Ordering::SeqCst)
}

fn forward(e: Option<UserEvent>) {
    if let Some(e) = &e
        && hooks::counts_as_user_input(e)
    {
        USER_INPUT.fetch_add(1, Ordering::SeqCst);
    }
    if let (Some(e), Some(sink)) = (e, SINK.get())
        && let Ok(guard) = sink.lock()
        && let Some(tx) = guard.as_ref()
    {
        let _ = tx.send(e);
    }
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lparam points to a KBDLLHOOKSTRUCT.
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let injected = k.flags.0 & LLKHF_INJECTED.0 != 0;
        let mute = mute_hit(wparam.0 as u32, k, injected);
        if mute == MuteHit::Press {
            MUTE_PRESSES.fetch_add(1, Ordering::SeqCst);
        }
        if matches!(mute, MuteHit::Press | MuteHit::Swallow) {
            return LRESULT(1);
        }
        if talk::is_talk_key(k.vkCode, k.dwExtraInfo, injected, TALK_VK.load(Ordering::Relaxed)) {
            if let (Some(down), Some(sink)) = (talk::pressed(wparam.0 as u32), TALK_SINK.get())
                && let Ok(guard) = sink.lock()
                && let Some(tx) = guard.as_ref()
            {
                let _ = tx.send(down);
            }
            // Swallowed: the focused app never sees the talk key.
            return LRESULT(1);
        }
        if mute == MuteHit::Other {
            forward(hooks::keyboard(wparam.0 as u32, k.vkCode, k.dwExtraInfo, now()));
        }
    }
    // SAFETY: always pass the event on; the monitor never swallows input.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lparam points to an MSLLHOOKSTRUCT.
        let m = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        forward(hooks::mouse(wparam.0 as u32, m.dwExtraInfo, now()));
        // A real click on the on-screen Stop button stops everything at once;
        // one another program injected, or the agent's own, never does.
        let on_button = hooks::in_rect(super::stopbtn::rect(), m.pt.x, m.pt.y);
        forward(hooks::stop_click(
            wparam.0 as u32,
            m.flags & LLMHF_INJECTED != 0,
            m.dwExtraInfo,
            on_button,
            now(),
        ));
    }
    // SAFETY: as above.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

pub struct Monitor {
    rx: Receiver<UserEvent>,
    thread: u32,
    talk: Option<(Receiver<bool>, RefCell<TalkKey>)>,
}

impl Monitor {
    /// Install both hooks. One monitor per process.
    pub fn start() -> Result<Monitor, String> {
        Self::start_with_talk(None)
    }

    /// [`Monitor::start`] that also routes the talk key `vk` (voice mode).
    pub fn start_with_talk(vk: Option<u32>) -> Result<Monitor, String> {
        let talk = match vk {
            Some(vk) => {
                let (tx, rx) = channel();
                let sink = TALK_SINK.get_or_init(|| Mutex::new(None));
                *sink.lock().map_err(|_| "monitor: poisoned")? = Some(tx);
                TALK_VK.store(vk, Ordering::SeqCst);
                Some((rx, RefCell::new(TalkKey::default())))
            }
            None => None,
        };
        let (tx, rx) = channel();
        let sink = SINK.get_or_init(|| Mutex::new(None));
        *sink.lock().map_err(|_| "monitor: poisoned")? = Some(tx);
        now();
        let (ready_tx, ready_rx) = channel::<Result<u32, String>>();
        std::thread::Builder::new()
            .name("freefall-input-monitor".into())
            .spawn(move || {
                // SAFETY: hooks are installed and removed on this thread, which
                // runs the message loop they need.
                unsafe {
                    let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
                    let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), module, 0);
                    let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), module, 0);
                    let (kb, ms) = match (kb, ms) {
                        (Ok(kb), Ok(ms)) => (kb, ms),
                        (kb, ms) => {
                            if let Ok(h) = kb {
                                let _ = UnhookWindowsHookEx(h);
                            }
                            if let Ok(h) = ms {
                                let _ = UnhookWindowsHookEx(h);
                            }
                            let _ = ready_tx.send(Err("monitor: cannot install the low-level hooks".into()));
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(GetCurrentThreadId()));
                    let mut msg = MSG::default();
                    loop {
                        match hooks::pumped(GetMessageW(&mut msg, None, 0, 0).0) {
                            Pumped::Message => {
                                let _ = TranslateMessage(&msg);
                                DispatchMessageW(&msg);
                            }
                            Pumped::Quit => break,
                            Pumped::Failed => {
                                // Never spin on -1: end the loop and stop the session.
                                LOST.store(true, Ordering::SeqCst);
                                break;
                            }
                        }
                    }
                    let _ = UnhookWindowsHookEx(kb);
                    let _ = UnhookWindowsHookEx(ms);
                }
            })
            .map_err(|e| format!("monitor: {e}"))?;
        let thread = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "monitor: hook thread did not start")??;
        Ok(Monitor { rx, thread, talk })
    }

    /// Watch the mute hotkey from now on ([`talk::MUTE_KEY_NAME`]).
    pub fn watch_mute(&self) {
        MUTE_PRESSES.store(0, Ordering::SeqCst);
        MUTE_ON.store(true, Ordering::SeqCst);
    }

    /// Presses of the mute hotkey since the last call.
    pub fn mute_presses(&self) -> u32 {
        MUTE_PRESSES.swap(0, Ordering::SeqCst)
    }

    /// The talk key's presses and releases since the last call.
    pub fn drain_talk(&self) -> Vec<TalkEdge> {
        let Some((rx, key)) = &self.talk else {
            return Vec::new();
        };
        let mut key = key.borrow_mut();
        rx.try_iter().filter_map(|down| key.on_key(down)).collect()
    }

    /// Everything the user did since the last call. If the hook thread died,
    /// Esc twice can no longer be seen: report it as pressed (fail-safe).
    pub fn drain(&self) -> Vec<UserEvent> {
        let mut events: Vec<UserEvent> = self.rx.try_iter().collect();
        if LOST.swap(false, Ordering::SeqCst) {
            events.extend(hooks::hooks_lost(now()));
        }
        events
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        TALK_VK.store(0, Ordering::SeqCst);
        MUTE_ON.store(false, Ordering::SeqCst);
        if let Some(sink) = TALK_SINK.get()
            && let Ok(mut g) = sink.lock()
        {
            *g = None;
        }
        if let Some(sink) = SINK.get()
            && let Ok(mut g) = sink.lock()
        {
            *g = None;
        }
        // SAFETY: ends the hook thread's message loop; it unhooks itself.
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}
