//! The command line both client binaries share.
//!
//! ```text
//! freefall-windows --fake [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
//!                  [--mode dry-run|background|guide|drive [--drive-consent]]
//!                  [--private NAME] [--seconds N]
//!                  [--voice | --hands-free | --live --live-consent] [--talk-key KEY]
//! ```
//!
//! Dry-run is the default. `--fake` uses the fake backends (fixture frame,
//! scripted accessibility tree, input recorder): nothing on this machine is
//! captured or touched. Without `--fake` the OS backends are used once they
//! exist. Risky steps are asked about in the console (or by the OS
//! binary's own [`RunHooks::confirm`]); `--fake` runs deny them.

use std::time::{Duration, Instant};

use crate::backend::Backends;
use crate::fakes;
use crate::live::{self, LiveConfig, Speaker};
use crate::openmic::{self, OpenMicIo};
use crate::privacy::{CaptureScope, TargetBinding, private_display};
use crate::protocol::{BrainEvent, DEFAULT_BRAIN_URL, Mode};
use crate::session::{Client, ClientConfig, UserMonitor};
use crate::transport::{Transport, WsTransport};
use crate::voice::{self, VoiceIo};

/// An open microphone instead of push to talk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenMic {
    /// On-device speech-to-text, any planner.
    HandsFree,
    /// Voice and screen streamed to a realtime model (paid).
    Live(LiveConfig),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub brain: String,
    pub text: Option<String>,
    pub mode: Mode,
    pub private: Option<String>,
    pub fake: bool,
    pub seconds: u64,
    /// Push to talk: stay connected, one task per utterance, until Esc twice.
    pub voice: bool,
    /// `--hands-free` or `--live`: stay connected with an open microphone.
    pub open_mic: Option<OpenMic>,
    /// The talk key's name (`--talk-key`); each OS client parses it.
    pub talk_key: Option<String>,
    /// `--drive-consent`: the user asks for Drive mode (the first-run screen still follows).
    pub drive_consent: bool,
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        brain: DEFAULT_BRAIN_URL.into(),
        text: None,
        mode: Mode::DryRun,
        private: None,
        fake: false,
        seconds: 30,
        voice: false,
        open_mic: None,
        talk_key: None,
        drive_consent: false,
    };
    let mut live = LiveFlags::default();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--brain" => a.brain = value()?,
            "--text" => a.text = Some(value()?),
            "--mode" => a.mode = Mode::parse(&value()?).ok_or("mode is dry-run, background, guide or drive")?,
            "--private" => a.private = Some(value()?),
            "--seconds" => a.seconds = value()?.parse().map_err(|_| "seconds must be a number")?,
            "--fake" => a.fake = true,
            "--voice" => a.voice = true,
            "--hands-free" => a.open_mic = Some(OpenMic::HandsFree),
            "--live" => live.on = true,
            "--live-consent" => live.consent = true,
            "--live-provider" => live.provider = Some(value()?),
            "--live-idle" => live.idle = Some(seconds(flag, &value()?)?),
            "--live-max" => live.max = Some(seconds(flag, &value()?)?),
            "--live-silent" => live.silent = true,
            "--talk-key" => a.talk_key = Some(value()?),
            "--drive-consent" => a.drive_consent = true,
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    if live.on && a.open_mic.is_some() {
        return Err("pick one of --hands-free and --live".into());
    }
    if let Some(cfg) = live.config()? {
        a.open_mic = Some(OpenMic::Live(cfg));
    }
    if a.voice && a.open_mic.is_some() {
        return Err("--voice is push to talk; leave it out with --hands-free or --live".into());
    }
    // Drive moves the real mouse and keys: it needs the explicit flag here, and
    // the client binary shows the first-run consent screen (consent::ensure_console).
    if a.mode == Mode::Drive && !a.drive_consent {
        return Err("drive mode controls your real mouse and keyboard; add --drive-consent to allow it".into());
    }
    if a.drive_consent && a.mode != Mode::Drive {
        return Err("--drive-consent only goes with --mode drive".into());
    }
    if a.text.as_ref().is_some_and(|text| text.trim().is_empty()) {
        return Err("--text needs a non-empty request".into());
    }
    if (a.voice || a.open_mic.is_some()) && a.text.is_some() {
        return Err("--voice, --hands-free and --live take requests by voice; leave out --text".into());
    }
    if a.talk_key.is_some() && !a.voice && a.open_mic.is_none() {
        return Err("--talk-key needs --voice, --hands-free or --live".into());
    }
    Ok(a)
}

/// A whole number of seconds from 10 up to [`live::LONGEST_S`].
fn seconds(flag: &str, text: &str) -> Result<Duration, String> {
    match text.parse::<u64>() {
        Ok(s) if (10..=live::LONGEST_S).contains(&s) => Ok(Duration::from_secs(s)),
        _ => Err(format!("{flag} is a number of seconds from 10 to {}", live::LONGEST_S)),
    }
}

#[derive(Default)]
struct LiveFlags {
    on: bool,
    consent: bool,
    provider: Option<String>,
    idle: Option<Duration>,
    max: Option<Duration>,
    silent: bool,
}

impl LiveFlags {
    fn config(self) -> Result<Option<LiveConfig>, String> {
        let extra = self.consent || self.provider.is_some() || self.idle.is_some() || self.max.is_some() || self.silent;
        if !self.on {
            return if extra {
                Err("the --live-... options only go with --live".into())
            } else {
                Ok(None)
            };
        }
        let d = LiveConfig::default();
        let cfg = LiveConfig {
            provider: self.provider.unwrap_or(d.provider),
            speak: !self.silent,
            idle: self.idle.unwrap_or(d.idle),
            max: self.max.unwrap_or(d.max),
        };
        let (who, _) =
            live::company(&cfg.provider).ok_or("--live-provider is gemini-live:MODEL or openai-realtime:MODEL")?;
        // The binary shows the first-run screen as well (consent::Consent::live).
        if !self.consent {
            return Err(format!(
                "Live streams your voice and your screen to {who} and costs money; add --live-consent to allow it"
            ));
        }
        Ok(Some(cfg))
    }
}

pub const USAGE: &str = "usage: --fake [--brain URL] [--text TEXT] [--mode dry-run|background|guide|drive [--drive-consent]] [--private NAME] \
     [--seconds N] [--voice | --hands-free | --live --live-consent [--live-provider SPEC] [--live-idle S] [--live-max S] \
     [--live-silent]] [--talk-key KEY]";

/// The fake app instance `--private` binds to in fake runs.
pub const FAKE_TARGET: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const TASK_TIMEOUT: &str = "timed out before the task ended";

/// The binaries' exit code for a run: 0 when the task finished (or there was
/// no task, only a connection check), 1 with the reason on stderr otherwise.
/// Lines already went to stdout, so a failed task still shows its results.
pub fn exit_code(result: Result<(), String>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

pub fn main(client_name: &str, real: fn() -> Result<Backends, String>) -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let backends = if a.fake {
        fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0
    } else {
        match real() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        }
    };
    exit_code(run_with_output(client_name, &a, backends, RunHooks::fake(), |line| {
        println!("{line}")
    }))
}

/// What an OS binary adds to [`run`]: the real Private-mode target and the
/// user-input monitor (low-level hooks on Windows).
pub struct RunHooks {
    /// The app instance `--private NAME` binds to.
    pub target: TargetBinding,
    /// User input from the OS monitor. The session owns it and polls it
    /// between brain messages and before every command (Esc twice stops
    /// everything, other input takes over).
    pub user_events: UserMonitor,
    /// Asks the user before a risky step. None: every confirmation is refused.
    pub confirm: Option<crate::safety::Confirmer>,
    /// The open-microphone modes ask with this instead: it never blocks.
    pub asker: Option<Box<dyn crate::safety::Asker>>,
    /// Draws on screen and shows the Stop button. Only an overlay that
    /// started is given here: the session then advertises `draw`.
    pub overlay: Option<Box<dyn crate::draw::Overlay>>,
}

impl RunHooks {
    /// The hooks of a `--fake` run: the fake target and no user input.
    pub fn fake() -> Self {
        RunHooks {
            target: FAKE_TARGET,
            user_events: Box::new(Vec::new),
            confirm: None,
            asker: None,
            overlay: None,
        }
    }

    /// Ask in this console: y + Enter approves, anything else in time refuses.
    pub fn console_confirm() -> crate::safety::Confirmer {
        let mut asker = crate::ask::LineAsker::stdin();
        Box::new(move |summary, wait| asker.ask(summary, wait, &mut |line| println!("{line}")))
    }
}

/// Connect, send one request, answer the brain until the task ends or time is up.
/// A timeout or a task the brain stopped is an error; its lines are dropped
/// (the binaries use [`run_with_output`], which prints them first).
pub fn run(client_name: &str, a: &Args, backends: Backends) -> Result<Vec<String>, String> {
    run_with(client_name, a, backends, RunHooks::fake())
}

/// [`run`] with a real target and a user-input monitor.
pub fn run_with(client_name: &str, a: &Args, backends: Backends, hooks: RunHooks) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    run_with_output(client_name, a, backends, hooks, |line| lines.push(line))?;
    Ok(lines)
}

/// [`run_with`] that hands each line to `output` as it comes, so command
/// results and replies stay visible even when the task fails.
pub fn run_with_output(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    mut output: impl FnMut(String),
) -> Result<(), String> {
    // Don't submit a task the client would abandon at once.
    if a.text.is_some() && a.seconds == 0 {
        return Err(TASK_TIMEOUT.into());
    }
    let mut c = open_session(client_name, a, backends, hooks, &mut output)?;
    let outcome = match &a.text {
        None => Ok(()), // a connection check
        Some(text) => {
            c.send_text(text)?;
            let start = Instant::now();
            wait_for_task(&mut c, Duration::from_secs(a.seconds), || start.elapsed())
        }
    };
    for r in &c.results {
        output(format!(
            "{} ok={} {}",
            r.cmd_id,
            r.ok,
            r.error.as_deref().unwrap_or_default()
        ));
    }
    for s in &c.said {
        output(format!("say: {s}"));
    }
    end_session(&mut c, &mut output);
    outcome
}

/// Push to talk (`--voice`): connect once, then one task per utterance until
/// Esc twice. Command results and replies are printed as they come.
pub fn run_voice_with_output(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    io: VoiceIo,
    mut output: impl FnMut(String),
) -> Result<(), String> {
    let mut c = open_session(client_name, a, backends, hooks, &mut output)?;
    let outcome = voice::run_voice(&mut c, io, || true, &mut output);
    end_session(&mut c, &mut output);
    outcome
}

/// Hands-free (`--hands-free`) or Live (`--live`): connect once and keep the
/// microphone open until Esc twice, or until Live reaches its limits.
/// `speaker` plays Live's voice.
pub fn run_open_mic_with_output(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    io: OpenMicIo,
    speaker: Option<Box<dyn Speaker>>,
    mut output: impl FnMut(String),
) -> Result<(), String> {
    let kind = a.open_mic.clone().ok_or("--hands-free or --live is missing")?;
    let mut c = open_session(client_name, a, backends, hooks, &mut output)?;
    let outcome = match kind {
        OpenMic::HandsFree => openmic::run_hands_free(&mut c, io, openmic::IDLE_MUTE, || true, &mut output),
        OpenMic::Live(cfg) => live::run_live(&mut c, io, speaker, &cfg, || true, &mut output),
    };
    end_session(&mut c, &mut output);
    outcome
}

/// Exit: let go of anything the agent still holds (the Drop does it too, for
/// error paths; this one reports what was released).
fn end_session<T: Transport>(c: &mut Client<T>, output: &mut impl FnMut(String)) {
    let released = c.release_input();
    if c.stopped() {
        output("stopped: Esc pressed twice".into());
    }
    if !released.is_empty() {
        output(format!("released: {}", released.join(", ")));
    }
}

/// Bind the Private-mode target, connect, create the session and send the
/// first frame.
fn open_session(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    output: &mut impl FnMut(String),
) -> Result<Client<WsTransport>, String> {
    let mut cfg = ClientConfig::new(client_name);
    cfg.mode = a.mode;
    cfg.drive_consent = a.mode == Mode::Drive && a.drive_consent;
    cfg.live = matches!(a.open_mic, Some(OpenMic::Live(_)));
    if let Some(name) = &a.private {
        // Select once. Capture still checks the bound instance on every frame.
        let display = if cfg.platform.as_deref() == Some("windows") {
            match backends.capture.displays().as_slice() {
                [] => return Err("no display".into()),
                [only] => only.id,
                displays => private_display(hooks.target, displays, &backends.capture.windows())
                    .ok_or_else(|| format!("no visible window of {name:?} on any display"))?,
            }
        } else {
            1
        };
        cfg.scope = CaptureScope::Private {
            display,
            binding: hooks.target,
            name: name.clone(),
        };
    }
    let t = WsTransport::connect(&a.brain, Duration::from_secs(5))?;
    let mut c = Client::new(cfg, t, backends);
    c.set_user_monitor(hooks.user_events);
    if let Some(confirm) = hooks.confirm {
        c.set_confirmer(confirm);
    }
    if let Some(asker) = hooks.asker {
        c.set_asker(asker);
    }
    if let Some(overlay) = hooks.overlay {
        c.set_overlay(overlay);
    }
    let created = c.start(Duration::from_secs(5))?;
    output(format!("session {} with {}", created.session, created.brain));
    c.capture_once()?;
    Ok(c)
}

/// Answer the brain until the task ends. `Ok` when it is done or the user
/// pressed Esc twice (their own stop, reported as a line); an error when the
/// brain stopped it or `budget` ran out. Polls take the remaining budget, so a
/// huge `--seconds` never overflows an `Instant`.
fn wait_for_task<T: Transport>(
    c: &mut Client<T>,
    budget: Duration,
    mut elapsed: impl FnMut() -> Duration,
) -> Result<(), String> {
    let mut last_frame = Duration::ZERO;
    loop {
        let remaining = budget.saturating_sub(elapsed());
        if remaining.is_zero() {
            break;
        }
        c.poll_user()?;
        if c.stopped() {
            return Ok(());
        }
        let event = c.pump(remaining.min(Duration::from_millis(100)))?;
        if c.stopped() {
            return Ok(()); // Esc twice while a batch ran
        }
        if let Some(BrainEvent::TaskUpdated(t)) = event {
            match t.state.as_str() {
                "done" => return Ok(()),
                "stopped" => return Err(stop_message(&c.log)),
                _ => {}
            }
        }
        // A read can cross both the refresh interval and the task timeout.
        let now = elapsed();
        if now >= budget {
            break;
        }
        if now.saturating_sub(last_frame) >= Duration::from_secs(1) {
            c.capture_once()?;
            last_frame = elapsed();
        }
    }
    Err(TASK_TIMEOUT.into())
}

/// "task stopped", plus the brain's own reason when it sent one (its last
/// `error` event, logged as "brain error <code>: <message>").
fn stop_message(log: &[String]) -> String {
    let reason = log
        .iter()
        .rev()
        .find_map(|l| l.strip_prefix("brain error "))
        .and_then(|l| l.split_once(": ").map(|(_, m)| m.trim()))
        .map(|m| m.strip_prefix("Task stopped: ").unwrap_or(m))
        .filter(|m| !m.is_empty() && *m != "Task stopped");
    match reason {
        Some(m) => format!("task stopped: {m}"),
        None => "task stopped".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_task_shows_the_brains_reason() {
        let log = vec![
            "brain error task: Task stopped: command failed or denied".to_string(),
            "other".to_string(),
        ];
        assert_eq!(stop_message(&log), "task stopped: command failed or denied");
        assert_eq!(stop_message(&[]), "task stopped");
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn refresh_only_while_the_task_is_pending() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let check = |states: &[&str], seconds, expected, frames| {
            let (transport, mut brain) = mem_pair();
            let (backends, h) = fakes::backends(Some(FAKE_TARGET));
            let mut cfg = ClientConfig::new("test");
            cfg.scope = CaptureScope::Private {
                display: 1,
                binding: FAKE_TARGET,
                name: "Fixture".into(),
            };
            let mut c = Client::new(cfg, transport, backends);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            c.capture_once().unwrap();
            for (i, state) in states.iter().enumerate() {
                let task = json!({"task_id": 1, "state": state, "title": "test"});
                brain
                    .send_text(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, i as u64 + 2, &task))
                    .unwrap();
            }
            // The first read reaches the one-second refresh boundary.
            let budget = Duration::from_secs(seconds);
            let mut clock = [0, 1, 1, 1].into_iter().map(Duration::from_secs);
            let outcome = wait_for_task(&mut c, budget, || clock.next().unwrap_or(budget));
            assert_eq!(outcome, expected);
            assert_eq!(*h.grabs.borrow(), frames);
            assert_eq!(h.ax_reads.borrow().len(), frames as usize);
        };
        check(&["done"], u64::MAX, Ok(()), 1);
        check(&["stopped"], 2, Err("task stopped".into()), 1);
        check(&["active"], 1, Err(TASK_TIMEOUT.into()), 1);
        check(&["active", "done"], 2, Ok(()), 2);
    }

    #[test]
    fn voice_takes_no_text_and_a_talk_key_needs_voice() {
        let a = parse_args(&s(&["--voice", "--mode", "background", "--private", "notepad"])).unwrap();
        assert!(a.voice && a.talk_key.is_none() && a.text.is_none());
        let a = parse_args(&s(&["--voice", "--talk-key", "f9"])).unwrap();
        assert_eq!(a.talk_key.as_deref(), Some("f9"));
        assert!(parse_args(&s(&["--voice", "--text", "type hello"])).is_err());
        assert!(parse_args(&s(&["--talk-key", "f9"])).is_err());
        assert!(parse_args(&s(&["--voice", "--talk-key"])).is_err());
        assert!(!parse_args(&s(&[])).unwrap().voice, "voice is opt-in");
    }

    #[test]
    fn live_needs_its_own_consent_and_has_limits() {
        let live = |extra: &[&str]| parse_args(&s(&[&["--live"], extra].concat()));
        assert!(live(&[]).unwrap_err().contains("Google and costs money"));
        assert!(
            live(&["--live-provider", "openai-realtime:x"])
                .unwrap_err()
                .contains("OpenAI")
        );
        let a = live(&["--live-consent"]).unwrap();
        assert_eq!(a.open_mic, Some(OpenMic::Live(LiveConfig::default())));
        assert!(!a.voice);
        assert!(live(&["--live-consent", "--live-provider", "qwen:x"]).is_err());
        for bad in ["0", "9", "3601", "x", "-5"] {
            assert!(live(&["--live-consent", "--live-max", bad]).is_err(), "{bad}");
        }
        assert!(live(&["--live-consent", "--hands-free"]).is_err());
        assert!(
            parse_args(&s(&["--live-consent"])).is_err(),
            "consent alone starts nothing"
        );
        // Drive keeps its own consent in Live.
        assert!(live(&["--live-consent", "--mode", "drive"]).is_err());
        assert!(live(&["--live-consent", "--mode", "drive", "--drive-consent"]).is_ok());
    }

    #[test]
    fn hands_free_is_an_open_microphone_without_push_to_talk() {
        let a = parse_args(&s(&["--hands-free", "--talk-key", "f9"])).unwrap();
        assert_eq!((a.open_mic, a.voice), (Some(OpenMic::HandsFree), false));
        assert!(parse_args(&s(&["--hands-free", "--voice"])).is_err());
        assert!(parse_args(&s(&["--hands-free", "--text", "x"])).is_err());
    }

    #[test]
    fn dry_run_is_the_default_and_drive_needs_its_flag() {
        let a = parse_args(&s(&["--fake", "--text", "hi"])).unwrap();
        assert_eq!(
            (a.mode, a.fake, a.brain.as_str()),
            (Mode::DryRun, true, DEFAULT_BRAIN_URL)
        );
        assert!(parse_args(&s(&["--text", "  "])).is_err());
        assert!(parse_args(&s(&["--mode", "drive"])).is_err());
        let d = parse_args(&s(&["--mode", "drive", "--drive-consent"])).unwrap();
        assert_eq!((d.mode, d.drive_consent), (Mode::Drive, true));
        assert!(parse_args(&s(&["--drive-consent"])).is_err());
        assert!(parse_args(&s(&["--mode"])).is_err());
        assert!(parse_args(&s(&["--bogus"])).is_err());
        assert_eq!(
            parse_args(&s(&["--mode", "background", "--private", "FixtureApp"]))
                .unwrap()
                .private
                .as_deref(),
            Some("FixtureApp")
        );
    }
}
