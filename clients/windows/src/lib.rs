//! LookPa client for Windows.
//!
//! The session, protocol, safety and privacy rules come from
//! `lookpa-client-core`. This crate adds the Windows backends:
//!
//! - capture: Windows.Graphics.Capture. Full screen (the default): one
//!   monitor item. Private mode (opt-in): one item per top-level window of
//!   the bound process (pid plus creation time), composited on black; no
//!   window, no frame ([`frame`], [`winlist`], `win::capture`).
//! - accessibility: UI Automation, one cache request on the target's own
//!   windows; password fields are never read ([`uia`], `win::ax`).
//! - input: UIA patterns (Invoke, Toggle, Select, Value, SetFocus) for
//!   element lines and posted window messages for raw lines in background
//!   mode, never moving the pointer ([`background`]); SendInput tagged with
//!   EVENT_TAG only in drive mode, refused while a modifier is held ([`keys`]).
//! - user monitor: low-level keyboard and mouse hooks; Esc twice stops
//!   everything, user input takes over ([`hooks`], `win::monitor`).
//! - overlay: a transparent click-through window per monitor for the brain's
//!   drawings, and an on-screen Stop button; both outside screen capture
//!   ([`raster`], `win::ink`, `win::stopbtn`). `draw` is advertised only if it started.
//! - Buddy ([`buddy`], `win::buddy`): a companion that follows the pointer
//!   beside the voice badge, outside screen capture unless asked for.
//! - hands-free (`--hands-free`) and Live (`--live`): the same microphone kept
//!   open, Ctrl+Shift+F9 to mute, Live's voice through WASAPI (`win::speaker`).
//! - push to talk (`--voice`): the talk key from the same hook ([`talk`]),
//!   the microphone through WASAPI only while it is held (`win::mic`).
//!
//! Everything that decides something is OS-neutral and tested on any OS.
//! The `win` module only calls the Windows APIs and is compiled on Windows
//! (checked from a Mac with `make check-windows`).

pub mod background;
pub mod bar;
pub mod brain;
pub mod buddy;
pub mod frame;
pub mod hooks;
pub mod keys;
pub mod raster;
pub mod talk;
pub mod uia;
pub mod winlist;

#[cfg(windows)]
pub mod win;

use lookpa_client_core::consent::{Consent, Gate};
use lookpa_client_core::fakes;
use lookpa_client_core::live;
use lookpa_client_core::runner::{self, Args, FAKE_TARGET, OpenMic, RunHooks};

pub const CLIENT_NAME: &str = concat!(
    "lookpa-windows/",
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR")
);

/// Shown before the first frame: what is shared, with whom, and how to stop.
pub fn disclosure(a: &Args) -> String {
    let what = match &a.private {
        Some(name) => format!("only the windows of {name} (Private mode)"),
        None => "your full screen (display 1)".into(),
    };
    let voice = if a.voice {
        let key = talk::parse(a.talk_key.as_deref()).map(|k| k.name).unwrap_or_default();
        format!(
            " While you hold {key}, and only then, the microphone records and your voice goes to the brain too; \
             the brain turns it into text with its speech-to-text setting (`lookpa serve --stt`), \
             on this PC or at a cloud service."
        )
    } else {
        open_mic_disclosure(a)
    };
    let voice = if a.mode == lookpa_client_core::protocol::Mode::Drive || a.open_mic.is_some() {
        let key = talk::parse(a.talk_key.as_deref()).map(|k| k.name).unwrap_or_default();
        format!(
            "{voice} It asks before risky steps: press {key} for yes or Esc for no. \
             Typing y in a window or saying yes does nothing, because the agent or a TV could do it too."
        )
    } else {
        voice
    };
    format!(
        "LookPa is sharing {what} with the brain at {} until this run ends.{voice} \
         Your last few requests and how they ended go with each new one until then. \
         Windows draws a yellow border around what is shared. Press Esc twice to stop everything. \
         Esc twice may not reach LookPa while a window running as administrator has focus; \
         click another window first, or close this terminal to stop.",
        a.brain
    )
}

/// What an open microphone means, in words; empty without one.
fn open_mic_disclosure(a: &Args) -> String {
    let mute = talk::MUTE_KEY_NAME;
    match &a.open_mic {
        None => String::new(),
        Some(OpenMic::HandsFree) => format!(
            " The microphone stays open: everything said near this PC is turned into text on this PC \
             and becomes a request. {mute} turns it off and on."
        ),
        Some(OpenMic::Live(cfg)) => format!(
            " LIVE: the brain streams your voice and about one picture of the screen a second to {}, \
             which bills your API key. It ends after {} s without activity and after {} s at the latest. \
             {mute} turns the microphone off and on.",
            live::company(&cfg.provider).map_or("the provider", |(who, _)| who),
            cfg.idle.as_secs(),
            cfg.max.as_secs()
        ),
    }
}

/// The first-run screen this open microphone needs.
fn open_mic_consent(kind: &OpenMic) -> Result<Consent, String> {
    match kind {
        OpenMic::HandsFree => Ok(Consent::hands_free()),
        OpenMic::Live(cfg) => live::company(&cfg.provider)
            .map(|(who, _)| Consent::live(who))
            .ok_or_else(|| "unknown Live provider".into()),
    }
}

/// The binary: `--fake` runs the fake backends on any OS; otherwise the real
/// Windows backends (Windows only).
pub fn main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match runner::parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    if (a.voice || a.open_mic.is_some()) && a.fake {
        eprintln!(
            "--voice, --hands-free and --live need the real microphone and talk key; they do not run with --fake"
        );
        return 2;
    }
    if let Err(e) = (a.voice || a.open_mic.is_some())
        .then(|| talk::parse(a.talk_key.as_deref()))
        .transpose()
    {
        eprintln!("{e}");
        return 2;
    }
    let print = |line: String| println!("{line}");
    let result = if a.fake {
        // --fake never starts a brain: it is the Start menu entry's check
        // for one that already answers.
        let backends = fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0;
        runner::run_with_output(CLIENT_NAME, &a, backends, RunHooks::fake(), print).map_err(explain)
    } else {
        // The one-time screens for Drive mode and an open microphone come
        // first; the recipients are asked before the first frame (Gate).
        if a.mode == lookpa_client_core::protocol::Mode::Drive || a.open_mic.is_some() {
            eprintln!("{}", disclosure(&a));
        }
        if a.mode == lookpa_client_core::protocol::Mode::Drive {
            if let Err(e) = lookpa_client_core::consent::ensure_console() {
                eprintln!("{e}");
                return 2;
            }
        }
        if let Some(kind) = &a.open_mic
            && let Err(e) = open_mic_consent(kind).and_then(|c| c.ensure_console())
        {
            eprintln!("{e}");
            return 2;
        }
        run_real(&a, print)
    };
    runner::exit_code(result)
}

/// A real run, with the bundled brain started first when none listens
/// (public #1213), before anything is shared.
fn run_real(a: &Args, print: impl FnMut(String)) -> Result<(), String> {
    let exe = std::env::current_exe().unwrap_or_default();
    let ensured = brain::ensure(&a.brain, &exe, brain::START_WAIT)?;
    let mut started = ensured.started;
    if let Some(b) = &started {
        for note in b.notes() {
            eprintln!("brain: {note}");
        }
    }
    // The brain may listen on the next free port (another program held the asked one).
    let a = &Args {
        brain: ensured.url,
        ..a.clone()
    };
    let owner_token = ensured.owner_token;
    // A run without --text only checks the connection: no capture backend,
    // no input hooks; the fake ones stand in and no frame is sent. It still
    // proves the token of the brain this run started.
    let result = if a.text.is_none() && !a.voice && a.open_mic.is_none() {
        let backends = fakes::backends(None).0;
        let hooks = RunHooks {
            owner_token,
            ..RunHooks::fake()
        };
        runner::run_with_output(CLIENT_NAME, a, backends, hooks, print)
    } else {
        real(a, owner_token, print)
    };
    match &mut started {
        // The brain this run started: if it died, its own output says why.
        Some(b) => result.map_err(|e| match b.exited() {
            Some(why) => format!("{e}\n{why}"),
            None => e,
        }),
        None => result.map_err(explain),
    }
}

/// The tray sets this on the client it starts: it has no console input, so the
/// recipients question is a dialog there. Anything else without a terminal is
/// still refused (never an implied yes).
pub const CONSENT_DIALOG_ENV: &str = "LOOKPA_CONSENT_DIALOG";

#[cfg(windows)]
fn recipients_gate(yes: bool) -> Gate {
    if std::env::var_os(CONSENT_DIALOG_ENV).is_none() {
        return Gate::terminal(yes);
    }
    Gate::new(
        lookpa_client_core::consent::default_path(),
        yes,
        Box::new(|question| {
            // The tray waits for as long as the dialog is open.
            println!("consent: waiting for your answer");
            let text = question.split(" Press Enter").next().unwrap_or(question);
            Some(if win::dialog::ask_yes("LookPa", &format!("{text}\n\nAllow this?")) {
                "yes".into()
            } else {
                "no".into()
            })
        }),
    )
}

/// "cannot reach the brain" alone does not say what to do: add how to start
/// one. Only for a brain this run did not start.
pub fn explain(error: String) -> String {
    if error.starts_with("cannot reach the brain:") {
        format!("{error}\n{}", brain::START_HINT)
    } else {
        error
    }
}

#[cfg(windows)]
fn real(a: &Args, owner_token: Option<String>, output: impl FnMut(String)) -> Result<(), String> {
    use std::cell::RefCell;
    use std::rc::Rc;

    win::init()?;
    let target = a.private.as_deref().map(win::find_target).transpose()?;
    let backends = win::backends(target, a.mode == lookpa_client_core::protocol::Mode::Background)?;
    // Drive: the agent can type into this console, so a typed y would approve
    // its own step. Questions are answered with a physical key instead (the
    // hook ignores keys the agent sends), also without --voice.
    let drive = a.mode == lookpa_client_core::protocol::Mode::Drive;
    let open_mic = a.open_mic.is_some();
    let key = (a.voice || drive || open_mic)
        .then(|| talk::parse(a.talk_key.as_deref()))
        .transpose()?;
    let monitor = Rc::new(win::monitor::Monitor::start_with_talk(key.as_ref().map(|k| k.vk))?);
    // Esc presses and Stop clicks a voice confirmation saw: Esc still counts toward Esc twice, Stop stops.
    let replay: Rc<RefCell<Vec<lookpa_client_core::safety::UserEvent>>> = Rc::default();
    let badge = key.as_ref().map(|k| Rc::new(win::overlay::Badge::start(&k.name)));
    let question: Rc<RefCell<talk::Question>> = Rc::default();
    let mut asker: Option<Box<dyn lookpa_client_core::safety::Asker>> = None;
    // Buddy learns how a task ended from the same lines the console shows.
    let mut output = output;
    let output = move |line: String| {
        win::buddy::note(&line);
        output(line)
    };
    let confirm = match (&key, &badge) {
        (Some(k), Some(b)) if open_mic => {
            monitor.watch_mute();
            asker = Some(Box::new(KeyAsker {
                monitor: monitor.clone(),
                question: question.clone(),
                badge: b.clone(),
                key_name: k.name.clone(),
            }));
            None
        }
        (Some(k), Some(b)) => Some(key_confirm(monitor.clone(), replay.clone(), b.clone(), k.name.clone())),
        _ => Some(RunHooks::console_confirm()),
    };
    let events = monitor.clone();
    // The drawing overlay and Stop button. If it cannot start the client says
    // so and does not advertise `draw`, so the brain never sends it a drawing.
    let overlay: Option<Box<dyn lookpa_client_core::draw::Overlay>> = match win::ink::Ink::start() {
        Ok(ink) => Some(Box::new(ink)),
        Err(e) => {
            eprintln!("drawing overlay unavailable: {e}");
            None
        }
    };
    let hooks = RunHooks {
        // Unused without --private (full screen binds nothing).
        target: target.unwrap_or(FAKE_TARGET),
        // The session owns the monitor; the hooks come off when it ends.
        user_events: Box::new(move || {
            if open_mic {
                let edges = events.drain_talk();
                return question.borrow_mut().feed(&edges, events.drain());
            }
            let mut all = replay.take();
            all.extend(events.drain());
            all
        }),
        confirm,
        asker,
        overlay,
        // What is shared, printed once the user said yes.
        consent: Some(recipients_gate(a.yes).sharing(disclosure(a))),
        owner_token,
    };
    match (key, badge) {
        (_, Some(badge)) if open_mic => {
            let speaker: Option<Box<dyn live::Speaker>> = match &a.open_mic {
                Some(OpenMic::Live(cfg)) if cfg.speak => Some(Box::new(win::speaker::WinSpeaker::start()?)),
                _ => None,
            };
            let io = lookpa_client_core::openmic::OpenMicIo {
                mic: Box::new(win::mic::WinMic::default()),
                mute_presses: Box::new(move || monitor.mute_presses()),
                mute_key: talk::MUTE_KEY_NAME.into(),
                show: Box::new(move |state| badge.show_open(state, talk::MUTE_KEY_NAME)),
                heard: Box::new(|_| {}),
            };
            runner::run_open_mic_with_output(CLIENT_NAME, a, backends, hooks, io, speaker, output)
        }
        (Some(key), Some(badge)) if a.voice => {
            let heard_badge = badge.clone();
            let io = lookpa_client_core::voice::VoiceIo {
                talk: Box::new(move || monitor.drain_talk()),
                mic: Box::new(win::mic::WinMic::default()),
                key_name: key.name,
                show: Box::new(move |state| badge.show(state)),
                heard: Box::new(move |title| heard_badge.heard(title)),
            };
            runner::run_voice_with_output(CLIENT_NAME, a, backends, hooks, io, output)
        }
        _ => runner::run_with_output(CLIENT_NAME, a, backends, hooks, output),
    }
}

/// The open-microphone modes ask on the badge while the session goes on: the
/// talk key is yes, Esc is no, silence is no, and nothing spoken counts.
#[cfg(windows)]
struct KeyAsker {
    monitor: std::rc::Rc<win::monitor::Monitor>,
    question: std::rc::Rc<std::cell::RefCell<talk::Question>>,
    badge: std::rc::Rc<win::overlay::Badge>,
    key_name: String,
}

#[cfg(windows)]
impl lookpa_client_core::safety::Asker for KeyAsker {
    fn open(&mut self, summary: &str, wait: std::time::Duration) {
        // Say where the keys would go: the planner may have the wrong window in front.
        let front = win::probe::foreground_label();
        let short: String = front.chars().take(18).collect();
        println!(
            "{}",
            lookpa_client_core::ask::question(
                &format!("{summary} [in front: {front}]"),
                wait,
                &format!("press {} for yes, Esc for no", self.key_name)
            )
        );
        self.badge
            .ask(&talk::ask_label(&format!("{short}: {summary}"), &self.key_name));
        let _ = self.monitor.drain_talk(); // presses from before the question answer nothing
        self.question.borrow_mut().open();
    }

    fn answer(&mut self) -> Option<bool> {
        self.question.borrow().answer()
    }

    fn close(&mut self, approved: bool) {
        self.question.borrow_mut().close();
        println!("  {}", if approved { "allowed" } else { "refused" });
    }
}

/// Voice mode asks on the badge: the talk key is yes, Esc is no, silence is no.
#[cfg(windows)]
fn key_confirm(
    monitor: std::rc::Rc<win::monitor::Monitor>,
    replay: std::rc::Rc<std::cell::RefCell<Vec<lookpa_client_core::safety::UserEvent>>>,
    badge: std::rc::Rc<win::overlay::Badge>,
    key_name: String,
) -> lookpa_client_core::safety::Confirmer {
    use lookpa_client_core::safety::UserEventKind;
    use lookpa_client_core::voice::{TalkEdge, VoiceState};
    use std::time::{Duration, Instant};

    const POLL: Duration = Duration::from_millis(30);
    Box::new(move |summary, wait| {
        // Say where the keys would go: the planner may have the wrong window in front.
        let front = win::probe::foreground_label();
        let badge_text: String = format!("{}: {summary}", front.chars().take(18).collect::<String>());
        let summary = &format!("{summary} [in front: {front}]");
        println!(
            "{}",
            lookpa_client_core::ask::question(summary, wait, &format!("press {key_name} for yes, Esc for no"))
        );
        badge.ask(&talk::ask_label(&badge_text, &key_name));
        let _ = monitor.drain_talk(); // presses from before the question answer nothing
        let deadline = Instant::now() + wait;
        let answer = loop {
            let edges = monitor.drain_talk();
            let events = monitor.drain();
            replay.borrow_mut().extend(
                events
                    .iter()
                    .filter(|e| {
                        matches!(
                            e.kind,
                            UserEventKind::KeyDown { escape: true } | UserEventKind::StopButton
                        )
                    })
                    .copied(),
            );
            if let Some(yes) = talk::key_answer(&edges, &events) {
                break Some(yes);
            }
            if Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(POLL);
        };
        if answer == Some(true) {
            // Swallow the release too: it is no end of an utterance.
            let until = Instant::now() + Duration::from_secs(3);
            while !monitor.drain_talk().contains(&TalkEdge::Up) && Instant::now() < until {
                std::thread::sleep(POLL);
            }
        }
        println!(
            "  {}",
            match answer {
                Some(true) => "allowed",
                Some(false) => "refused",
                None => "no answer: refused",
            }
        );
        badge.show(VoiceState::Working);
        answer == Some(true)
    })
}

#[cfg(not(windows))]
fn real(a: &Args, owner_token: Option<String>, _: impl FnMut(String)) -> Result<(), String> {
    let _ = RunHooks {
        target: FAKE_TARGET,
        user_events: Box::new(Vec::new),
        confirm: None,
        asker: None,
        overlay: None,
        consent: Some(Gate::terminal(a.yes)),
        owner_token,
    };
    Err("the real Windows backends run on Windows only; use --fake here".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_name_reports_the_package_release() {
        let release = CLIENT_NAME.strip_prefix("lookpa-windows/").unwrap();
        assert!(release.split('.').eq(env!("CARGO_PKG_VERSION").split('.').take(2)));
    }

    #[test]
    fn the_disclosure_names_what_is_shared() {
        let full = runner::parse_args(&["--fake".to_string()]).unwrap();
        assert!(disclosure(&full).contains("full screen"));
        assert!(disclosure(&full).contains("Esc twice"));
        assert!(
            disclosure(&full).contains("running as administrator has focus"),
            "the hooks' known gap is said"
        );
        let private = runner::parse_args(&["--private".to_string(), "notepad".to_string()]).unwrap();
        assert!(disclosure(&private).contains("only the windows of notepad"));
        assert!(!disclosure(&private).contains("microphone"), "no voice, no microphone");
        let voice = runner::parse_args(&["--voice".to_string(), "--talk-key".to_string(), "f9".to_string()]).unwrap();
        let said = disclosure(&voice);
        assert!(
            said.contains("While you hold F9, and only then, the microphone records"),
            "{said}"
        );
        assert!(
            said.contains("--stt") && said.contains("cloud service"),
            "where the voice may go is said"
        );
    }

    #[test]
    fn an_open_microphone_is_disclosed_with_who_hears_it() {
        let args = |list: &[&str]| runner::parse_args(&list.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        let free = disclosure(&args(&["--hands-free"]));
        assert!(free.contains("microphone stays open") && free.contains("Ctrl+Shift+F9"));
        assert!(free.contains("saying yes does nothing") && !free.contains("bills"));
        let live = args(&["--live", "--live-consent"]);
        let said = disclosure(&live);
        for want in [
            "LIVE",
            "Google",
            "bills your API key",
            "after 120 s",
            "900 s",
            "saying yes does nothing",
        ] {
            assert!(said.contains(want), "{want}: {said}");
        }
        let consent = open_mic_consent(live.open_mic.as_ref().unwrap()).unwrap();
        assert_eq!(consent, Consent::live("Google"));
    }

    #[test]
    fn a_refused_brain_says_how_to_start_one() {
        let refused = "cannot reach the brain: connection refused (os error 10061)".to_string();
        let explained = explain(refused.clone());
        assert!(explained.starts_with(&refused));
        assert!(explained.contains("lookpa-brain.cmd"), "{explained}");
        assert!(explained.contains("--port"), "{explained}");
        let other = "handshake failed: bad response".to_string();
        assert_eq!(explain(other.clone()), other);
    }

    #[test]
    fn real_backends_say_where_they_run() {
        #[cfg(not(windows))]
        assert!(
            real(&runner::parse_args(&[]).unwrap(), None, |_| {})
                .unwrap_err()
                .contains("Windows only")
        );
    }
}
