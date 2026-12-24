//! The tray app: window, icon, menu, hotkey and the start/stop flow.

use crate::cmdline;
use crate::hotkey;
use crate::launch::{self, Logs, Running, StartPlan};
use crate::settings::{self, Listen, Mode, Settings};
use crate::setup;
use crate::shell::{self, Menu};
use crate::state::{self, Event, TrayState};
use lookpa_client_core::consent::Consent;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const WM_TRAY: u32 = WM_APP + 1;
const WM_WORKER: u32 = WM_APP + 2;
const WM_POKE: u32 = WM_APP + 3;
const TIMER_ID: usize = 1;
const HOTKEY_ID: i32 = 1;

const ID_TOGGLE: u32 = 1;
const ID_SIGN_IN: u32 = 2;
const ID_LOG: u32 = 3;
const ID_QUIT: u32 = 4;
const ID_BUDDY_REC: u32 = 5;
const ID_DRIVE: u32 = 10;
const ID_GUIDE: u32 = 11;
const ID_PUSH: u32 = 20;
const ID_HANDS_FREE: u32 = 21;
const ID_LIVE: u32 = 22;
const ID_APP_BASE: u32 = 100;
const ID_PLANNER_BASE: u32 = 200;
const ID_HOTKEY_BASE: u32 = 300;

type Outcome = (u32, Result<Running, String>);

struct App {
    hwnd: HWND,
    settings: Settings,
    settings_path: PathBuf,
    logs: Logs,
    state: TrayState,
    running: Option<Running>,
    generation: u32,
    cancel: Arc<AtomicBool>,
    tx: Sender<Outcome>,
    rx: Receiver<Outcome>,
    icons: [HICON; 4],
    taskbar_created: u32,
    app_choices: Vec<shell::AppWindow>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

fn icon_index(s: &TrayState) -> usize {
    match s {
        TrayState::Idle => 0,
        TrayState::Starting => 1,
        TrayState::Running => 2,
        TrayState::Error(_) => 3,
    }
}

impl App {
    fn save(&self) {
        if let Err(e) = settings::save(&self.settings_path, &self.settings) {
            self.logs.note(&e);
        }
    }

    fn refresh(&self) {
        shell::tray_update(self.hwnd, self.icons[icon_index(&self.state)], &self.state.tooltip());
    }

    fn apply(&mut self, event: Event) {
        self.state = state::next(&self.state, &event);
        self.refresh();
        self.logs.note(&format!("{event:?} -> {:?}", self.state));
        if let TrayState::Error(why) = &self.state {
            shell::notify(self.hwnd, "LookPa", why, true);
        }
    }

    /// Show a consent text in a dialog; a yes is remembered the way the console one is.
    fn ask_consent(&self, consent: &Consent) -> bool {
        if consent.given() {
            return true;
        }
        let text = format!("{}\n\nAllow {}?", consent.screen, consent.name);
        if !shell::message_box(self.hwnd, &format!("LookPa: {}", consent.name), &text, true) {
            return false;
        }
        consent
            .ensure(consent.path().as_deref(), &mut || Some("yes".into()), &mut |_| {})
            .is_ok()
    }

    fn ask_drive_consent(&self) -> bool {
        self.ask_consent(&Consent::drive())
    }

    fn ask_listen_consent(&self, listen: Listen) -> bool {
        cmdline::listen_consent(listen).is_none_or(|c| self.ask_consent(&c))
    }

    fn start(&mut self) {
        if !matches!(self.state, TrayState::Idle | TrayState::Error(_)) {
            return;
        }
        let drive_ok = self.settings.mode != Mode::Drive || self.ask_drive_consent();
        if !drive_ok {
            self.apply(Event::StartRequested);
            self.apply(Event::StartFailed("Drive mode was not allowed.".into()));
            return;
        }
        let listen_ok = self.ask_listen_consent(self.settings.listen);
        if !listen_ok {
            self.apply(Event::StartRequested);
            self.apply(Event::StartFailed("An open microphone was not allowed.".into()));
            return;
        }
        self.apply(Event::StartRequested);
        self.generation += 1;
        self.cancel = Arc::new(AtomicBool::new(false));
        let (gen_id, cancel, tx, logs) = (self.generation, self.cancel.clone(), self.tx.clone(), self.logs.clone());
        let plan = StartPlan {
            settings: self.settings.clone(),
            drive_consent: drive_ok && self.settings.mode == Mode::Drive,
            listen_consent: listen_ok,
        };
        let hwnd = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            let result = launch::start(&plan, &logs, &cancel);
            let _ = tx.send((gen_id, result));
            // SAFETY: posts to our own window handle.
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_WORKER, WPARAM(0), LPARAM(0));
            }
        });
    }

    fn stop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.generation += 1;
        if let Some(mut r) = self.running.take() {
            r.stop();
        }
        if self.state.is_active() {
            self.apply(Event::StopRequested);
        }
    }

    fn worker_done(&mut self) {
        while let Ok((gen_id, result)) = self.rx.try_recv() {
            let current = gen_id == self.generation && self.state == TrayState::Starting;
            match result {
                Ok(r) if current => {
                    self.running = Some(r);
                    self.apply(Event::Launched);
                }
                Ok(mut r) => r.stop(),
                Err(e) if current => self.apply(Event::StartFailed(e)),
                Err(_) => {}
            }
        }
    }

    fn watch_children(&mut self) {
        let Some(r) = self.running.as_mut() else { return };
        if let Some(why) = r.exited(&self.logs) {
            if let Some(mut r) = self.running.take() {
                r.stop();
            }
            self.apply(Event::ChildExited(why));
        }
    }

    fn set_hotkey(&mut self, text: &str) {
        shell::unregister_hotkey(self.hwnd, HOTKEY_ID);
        self.settings.hotkey = text.into();
        self.save();
        self.register_hotkey();
    }

    fn register_hotkey(&self) {
        let outcome = hotkey::parse(&self.settings.hotkey)
            .and_then(|hk| shell::register_hotkey(self.hwnd, HOTKEY_ID, hk, &self.settings.hotkey));
        if let Err(e) = outcome {
            self.logs.note(&e);
            shell::notify(self.hwnd, "LookPa hotkey", &e, true);
        }
    }

    fn menu(&mut self) -> Menu {
        self.app_choices = shell::app_windows();
        let m = Menu::new();
        m.item(
            0,
            &format!("Status: {}", self.state.tooltip().trim_start_matches("LookPa: ")),
            false,
            false,
        );
        m.item(
            ID_TOGGLE,
            &format!(
                "{}    {}",
                self.state.menu_label(),
                hotkey::describe(&self.settings.hotkey)
            ),
            false,
            true,
        );
        m.separator();
        let mode = Menu::new();
        let s = &self.settings;
        for (i, w) in self.app_choices.iter().enumerate() {
            let title: String = w.title.chars().take(36).collect();
            let on = s.mode == Mode::Background && s.app.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(&w.app));
            mode.item(
                ID_APP_BASE + i as u32,
                &format!("Background: {} ({title})", w.app),
                on,
                true,
            );
        }
        if let Some(a) = s
            .app
            .as_deref()
            .filter(|a| !self.app_choices.iter().any(|w| w.app.eq_ignore_ascii_case(a)))
        {
            let on = s.mode == Mode::Background;
            mode.item(
                ID_APP_BASE + 99,
                &format!("Background: {a} (no window open now)"),
                on,
                true,
            );
        }
        mode.separator();
        mode.item(
            ID_GUIDE,
            "Guide: show me where to click (I do the clicking)",
            s.mode == Mode::Guide,
            true,
        );
        mode.item(
            ID_DRIVE,
            "Drive: use my real mouse and keyboard...",
            s.mode == Mode::Drive,
            true,
        );
        m.submenu("Mode", mode);
        let listen = Menu::new();
        for (id, label, style) in [
            (ID_PUSH, "Push to talk: hold Right Ctrl", Listen::PushToTalk),
            (
                ID_HANDS_FREE,
                "Hands-free: just speak (speech stays on this PC)...",
                Listen::HandsFree,
            ),
            (
                ID_LIVE,
                "Live: streams voice and screen to Google (paid)...",
                Listen::Live,
            ),
        ] {
            listen.item(id, label, s.listen == style, true);
        }
        m.submenu("Listening", listen);
        let planner = Menu::new();
        for (i, (label, spec)) in settings::PLANNERS.iter().enumerate() {
            planner.item(ID_PLANNER_BASE + i as u32, label, s.planner == *spec, true);
        }
        m.submenu("Planner", planner);
        let keys = Menu::new();
        for (i, k) in settings::HOTKEYS.iter().enumerate() {
            keys.item(ID_HOTKEY_BASE + i as u32, &hotkey::describe(k), s.hotkey == *k, true);
        }
        m.submenu("Start/stop hotkey", keys);
        m.item(
            ID_BUDDY_REC,
            "Show Buddy in recordings (for filming)",
            s.buddy_in_recordings,
            true,
        );
        m.separator();
        m.item(ID_SIGN_IN, "Sign in with Claude", false, true);
        m.item(ID_LOG, "Open log", false, true);
        m.separator();
        m.item(ID_QUIT, "Quit", false, true);
        m
    }

    /// Run a menu choice. A changed setting restarts a running LookPa, so the
    /// menu's tick never shows a mode that is not the one in use.
    fn command(&mut self, id: u32) {
        let before = self.settings.clone();
        self.choose(id);
        if self.state.is_active() && before.needs_restart(&self.settings) {
            self.stop();
            self.start();
        }
    }

    fn choose(&mut self, id: u32) {
        match id {
            0 => {}
            ID_TOGGLE => {
                let e = state::toggle(&self.state);
                if e == Event::StartRequested {
                    self.start()
                } else {
                    self.stop()
                }
            }
            ID_SIGN_IN => {
                if let Err(e) = launch::sign_in() {
                    shell::notify(self.hwnd, "LookPa", &e, true);
                }
            }
            ID_LOG => {
                let _ = std::fs::create_dir_all(&self.logs.dir);
                let _ = std::process::Command::new("explorer.exe").arg(&self.logs.dir).spawn();
            }
            ID_QUIT => {
                self.stop();
                // SAFETY: ends our own message loop.
                unsafe { PostQuitMessage(0) };
            }
            ID_BUDDY_REC => {
                self.settings.buddy_in_recordings = !self.settings.buddy_in_recordings;
                self.save();
            }
            ID_GUIDE => {
                self.settings.mode = Mode::Guide;
                self.save();
            }
            ID_DRIVE => {
                if self.ask_drive_consent() {
                    self.settings.mode = Mode::Drive;
                    self.save();
                }
            }
            ID_PUSH | ID_HANDS_FREE | ID_LIVE => {
                let listen = match id {
                    ID_HANDS_FREE => Listen::HandsFree,
                    ID_LIVE => Listen::Live,
                    _ => Listen::PushToTalk,
                };
                if self.ask_listen_consent(listen) {
                    self.settings.listen = listen;
                    self.save();
                }
            }
            n if (ID_APP_BASE..ID_APP_BASE + 99).contains(&n) => {
                if let Some(w) = self.app_choices.get((n - ID_APP_BASE) as usize) {
                    self.settings.app = Some(w.app.clone());
                    self.settings.mode = Mode::Background;
                    self.save();
                }
            }
            n if n == ID_APP_BASE + 99 => {
                self.settings.mode = Mode::Background;
                self.save();
            }
            n if (ID_PLANNER_BASE..ID_PLANNER_BASE + 50).contains(&n) => {
                if let Some((_, spec)) = settings::PLANNERS.get((n - ID_PLANNER_BASE) as usize) {
                    self.settings.planner = (*spec).into();
                    self.save();
                }
            }
            n if (ID_HOTKEY_BASE..ID_HOTKEY_BASE + 50).contains(&n) => {
                if let Some(k) = settings::HOTKEYS.get((n - ID_HOTKEY_BASE) as usize) {
                    self.set_hotkey(k);
                }
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            let click = (lp.0 as u32) & 0xFFFF;
            if click == WM_LBUTTONUP || click == WM_RBUTTONUP {
                // Build with the borrow released before the modal menu runs.
                if let Some(menu) = with_app(|a| a.menu()) {
                    let id = menu.run(hwnd);
                    with_app(|a| a.command(id));
                }
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            with_app(|a| if a.state.is_active() { a.stop() } else { a.start() });
            LRESULT(0)
        }
        WM_WORKER => {
            with_app(|a| a.worker_done());
            LRESULT(0)
        }
        WM_TIMER => {
            with_app(|a| a.watch_children());
            LRESULT(0)
        }
        WM_POKE => {
            with_app(|a| shell::notify(a.hwnd, "LookPa", "LookPa is already running here.", false));
            LRESULT(0)
        }
        WM_DESTROY => {
            with_app(|a| shell::tray_remove(a.hwnd));
            // SAFETY: ends the loop.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => {
            let again = with_app(|a| a.taskbar_created == msg && msg != 0).unwrap_or(false);
            if again {
                with_app(|a| {
                    shell::tray_add(a.hwnd, a.icons[icon_index(&a.state)], &a.state.tooltip(), WM_TRAY);
                });
                return LRESULT(0);
            }
            // SAFETY: default handling.
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
    }
}

const CLASS: PCWSTR = w!("LookPaTrayWindow");

pub fn main() -> i32 {
    if !shell::first_instance() {
        // SAFETY: look up the other tray's window and nudge it.
        unsafe {
            if let Ok(other) = FindWindowW(CLASS, PCWSTR::null()) {
                let _ = PostMessageW(Some(other), WM_POKE, WPARAM(0), LPARAM(0));
            }
        }
        return 0;
    }
    let Some(home) = settings::home_dir() else {
        shell::tell("LookPa", "LookPa has no place to keep its settings (set LOOKPA_HOME).");
        return 2;
    };
    let logs = Logs::new(&home);
    let settings_path = settings::settings_path(&home);
    let first_run = !settings_path.exists();
    let (loaded, note) = settings::load(&settings_path);
    if let Some(n) = &note {
        logs.note(n);
    }
    let job = shell::kill_on_close_job();
    if let Err(e) = &job {
        logs.note(&format!("no job object (children may outlive a crash): {e}"));
    }
    // SAFETY: standard window-class setup; the class and window live for the whole run.
    let hwnd = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&wc);
        match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("LookPa tray"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst.into()),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                shell::tell("LookPa", &format!("LookPa could not start: {e}"));
                return 2;
            }
        }
    };
    let make = |c| shell::circle_icon(c).unwrap_or_default();
    let icons = [make(0x8A8F98), make(0xE0A800), make(0x2FB344), make(0xD64545)];
    let (tx, rx) = channel();
    // SAFETY: registers a broadcast message name.
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let app = App {
        hwnd,
        settings: loaded,
        settings_path,
        logs,
        state: TrayState::Idle,
        running: None,
        generation: 0,
        cancel: Arc::new(AtomicBool::new(false)),
        tx,
        rx,
        icons,
        taskbar_created,
        app_choices: Vec::new(),
    };
    shell::tray_add(hwnd, app.icons[0], &app.state.tooltip(), WM_TRAY);
    app.register_hotkey();
    if let Some(n) = &note {
        shell::notify(hwnd, "LookPa", n, true);
    }
    let hotkey = hotkey::describe(&app.settings.hotkey);
    if first_run {
        app.save();
    } else if note.is_none() {
        let hint = format!("LookPa is here, next to the clock. Click the icon or press {hotkey} to start.");
        shell::notify(hwnd, "LookPa", &hint, false);
    }
    APP.with(|a| *a.borrow_mut() = Some(app));
    if first_run {
        // On its own thread: the icon and the hotkey work while it is open.
        std::thread::spawn(move || shell::tell("Welcome to LookPa", &setup::welcome(&hotkey)));
    }
    // SAFETY: standard message loop on the thread that owns the window.
    unsafe {
        SetTimer(Some(hwnd), TIMER_ID, 1000, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    with_app(|a| {
        a.stop();
        shell::unregister_hotkey(a.hwnd, HOTKEY_ID);
        shell::tray_remove(a.hwnd);
    });
    0
}
